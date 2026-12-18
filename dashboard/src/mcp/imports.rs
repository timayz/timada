//! An import from the supplier, proposed: one or several AliExpress items,
//! by their number or address, into a category. Each is read from
//! AliExpress as the shop's import would read it, so the proposal says
//! what it costs and what it would leave; once approved it is imported as
//! a draft through the import a member's own goes through. Nothing an
//! agent imports is published.
//!
//! An approved import may still make nothing (AliExpress sells the item
//! nowhere the shop buys for, or does not answer for a day): [`listed`]
//! says which did, and why, and such an item may be proposed again (#923).

use serde_json::{Value, json};
use timada_aliexpress::{
    LinkRow, LinkStatus, links_of_tenant, links_of_tenant_standing, parse_product_id,
};
use timada_core::civil::format_time;
use timada_proposals::{KIND_IMPORT, new_batch_id};
use timada_tenancy::TenantState;

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::aliexpress::budget::Lane;
use crate::aliexpress::proposed::{IMPORT_CATEGORY, quote};
use crate::proposals::{Draft, Refusal, prepare_marked};

/// How many items one call proposes at most: each is read from AliExpress,
/// two calls of the app's day.
pub const MAX_IMPORTS: usize = 10;

/// How many imports a listing answers with at most.
const LISTED: i64 = 100;

/// The words `list_imports` takes for where an import stands.
const STANDINGS: [LinkStatus; 4] = [
    LinkStatus::Failed,
    LinkStatus::Importing,
    LinkStatus::Linked,
    LinkStatus::Unlinked,
];

/// One import as an agent reads it.
fn row(link: &LinkRow) -> Value {
    let mut row = json!({
        "ae_product_id": link.ae_product_id,
        "status": link.status,
        "asked_at": format_time(link.requested_at.max(0) as u64),
    });
    if let Some(product_id) = link
        .product_id
        .as_deref()
        .filter(|_| link.status != "failed")
    {
        row["product_id"] = json!(product_id);
    }
    match (link.status.as_str(), link.last_error.as_deref()) {
        ("failed", why) => row["why"] = json!(why.unwrap_or_default()),
        // Put off: the last try made nothing, the next is made on its own.
        ("importing", Some(why)) => {
            row["last_try"] = json!(why);
            row["next_try_at"] = json!(link.retry_at.map(|at| format_time(at.max(0) as u64)));
        }
        // A read of a linked item that failed: the product stays as it is.
        ("linked", Some(why)) => row["last_read_failed"] = json!(why),
        _ => {}
    }
    if link.status == "linked" && link.offline {
        row["no_longer_sold"] = json!(true);
    }
    row
}

/// The shop's imports, the latest asked for first: all of them, or those
/// that stand as `status`.
pub async fn listed(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let standing = match text(arguments, "status").map(str::trim) {
        None | Some("") => None,
        Some(asked) => Some(
            STANDINGS
                .iter()
                .find(|standing| standing.as_str() == asked)
                .ok_or_else(|| {
                    Refused::Arguments(
                        "« status » is failed, importing, linked or unlinked.".to_owned(),
                    )
                })?,
        ),
    };
    let links = match standing {
        Some(standing) => {
            links_of_tenant_standing(caller.db, tenant_id, standing.as_str(), LISTED).await?
        }
        None => links_of_tenant(caller.db, tenant_id, LISTED).await?,
    };
    Ok(json!({
        "imports": links.iter().map(row).collect::<Vec<_>>(),
        "note": "A failed import made no product: « why » says what AliExpress or the shop answered, and propose_import takes the item again. One still importing with « last_try » is tried again on its own, a few times over a day, before it fails.",
    }))
}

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
                leave(
                    match link.as_ref().and_then(|link| link.last_error.as_deref()) {
                        Some(why) => format!(
                            "it is being imported: the last try made nothing ({why}) and it is tried again on its own"
                        ),
                        None => "it is being imported".to_owned(),
                    },
                );
                continue;
            }
            _ => {}
        }
        // Why its last import made nothing, for one proposed again.
        let failed_before = link
            .as_ref()
            .and_then(|link| link.import_failure())
            .map(str::to_owned);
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
            Ok((id, _)) => {
                let mut row = json!({
                    "ae_product_id": ae_product_id,
                    "proposal_id": id,
                    "name": quote.name,
                    "says": quote.facts.iter().map(|(label, value)| json!({
                        "label": label,
                        "value": value,
                    })).collect::<Vec<_>>(),
                });
                if let Some(why) = failed_before {
                    row["failed_before"] = json!(why);
                }
                prepared.push(row);
            }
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
