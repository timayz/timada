//! An import from the supplier, proposed: one or several AliExpress items,
//! by their number or address, into a category. Each is read from
//! AliExpress as the shop's import would read it, so the proposal says
//! what it costs and what it would leave; once approved it is imported as
//! a draft through the import a member's own goes through. Nothing an
//! agent imports is published.

use serde_json::{Value, json};
use timada_aliexpress::{LinkStatus, parse_product_id};
use timada_proposals::{KIND_IMPORT, new_batch_id};
use timada_tenancy::TenantState;

use super::tools::needed;
use super::{Caller, Refused};
use crate::aliexpress::budget::Lane;
use crate::aliexpress::proposed::{IMPORT_CATEGORY, quote};
use crate::proposals::{Draft, Refusal, prepare_marked};

/// How many items one call proposes at most: each is read from AliExpress,
/// two calls of the app's day.
pub const MAX_IMPORTS: usize = 10;

/// Prepares a proposal an item, all in one batch.
pub async fn import(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let Some(aliexpress) = caller.deps.aliexpress.filter(|app| app.enabled()) else {
        return Err(Refused::Tool(
            "AliExpress is not set up on this platform.".to_owned(),
        ));
    };
    let Some(products) = arguments["products"]
        .as_array()
        .filter(|list| !list.is_empty())
    else {
        return Err(Refused::Arguments(
            "Give « products »: a list of AliExpress product numbers or addresses.".to_owned(),
        ));
    };
    if products.len() > MAX_IMPORTS {
        return Err(Refused::Arguments(format!(
            "A call takes {MAX_IMPORTS} products at most: this one names {}.",
            products.len()
        )));
    }
    let category_id = needed(arguments, "category_id")?;
    let reason = needed(arguments, "reason")?.to_owned();
    let (store, tenant_id) = (caller.store, shop.id.as_str());
    let category = timada_catalog::Command::new(store.clone(), tenant_id)
        .load_category(category_id)
        .await?
        .filter(|category| !category.archived);
    let Some(category) = category else {
        return Err(Refused::Tool(
            "Not prepared: the shop has no such category. list_categories names them.".to_owned(),
        ));
    };
    let links = timada_aliexpress::Command::new(store.clone(), tenant_id);
    let batch_id = new_batch_id();
    let source = caller.source();
    let mut prepared = Vec::new();
    let mut left_out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    // Once the day's calls leave no room, nothing more is read.
    let mut wait = None;
    for product in products {
        let typed = product.as_str().unwrap_or_default();
        let mut leave = |why: String| left_out.push(json!({ "product": typed, "why": why }));
        let Some(ae_product_id) = parse_product_id(typed) else {
            leave("not an AliExpress product number or address".to_owned());
            continue;
        };
        if seen.contains(&ae_product_id) {
            continue;
        }
        seen.push(ae_product_id.clone());
        let link = links.load_link(&ae_product_id).await?;
        match link.as_ref().map(|link| link.status) {
            Some(LinkStatus::Linked) => {
                let held = link.and_then(|link| link.product_id).unwrap_or_default();
                leave(format!("the shop sells it already, as the product {held}"));
                continue;
            }
            Some(LinkStatus::Importing) => {
                leave("it is being imported".to_owned());
                continue;
            }
            _ => {}
        }
        if wait.is_none()
            && let Err(until) = aliexpress.budget().take(Lane::Products, aliexpress.share())
        {
            wait = Some(until.as_secs().max(1));
        }
        if let Some(secs) = wait {
            leave(format!(
                "the day's calls to AliExpress leave no room now: propose it again in {secs} s"
            ));
            continue;
        }
        let quote = match quote(aliexpress, store, shop, &ae_product_id).await? {
            Ok(quote) => quote,
            Err(why) => {
                leave(why);
                continue;
            }
        };
        let draft = Draft {
            kind: KIND_IMPORT.to_owned(),
            subject_id: ae_product_id.clone(),
            values: vec![(IMPORT_CATEGORY.to_owned(), category.id.clone())],
            reason: reason.clone(),
            source: source.clone(),
            batch_id: Some(batch_id.clone()),
            facts: quote.facts.clone(),
            name: Some(quote.name.clone()),
            ..Draft::default()
        };
        match prepare_marked(store, tenant_id, caller.user_id, draft, caller.now).await {
            Ok((id, _)) => prepared.push(json!({
                "ae_product_id": ae_product_id,
                "proposal_id": id,
                "name": quote.name,
                "says": quote.facts.iter().map(|(label, value)| json!({
                    "label": label,
                    "value": value,
                })).collect::<Vec<_>>(),
            })),
            Err(Refusal::Other(err)) => return Err(Refused::Fault(err)),
            Err(refusal) => leave(refusal.to_string()),
        }
    }
    let note = if prepared.is_empty() {
        "Nothing was prepared: left_out says why for each product."
    } else {
        "Prepared. Once a person approves one, it is imported as a draft in the category, priced by the shop's rule: nothing is published until a person publishes it."
    };
    Ok(json!({
        "batch_id": (!prepared.is_empty()).then_some(batch_id),
        "status": "waiting",
        "category": category.name,
        "prepared": prepared,
        "left_out": left_out,
        "note": note,
    }))
}
