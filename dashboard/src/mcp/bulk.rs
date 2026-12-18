//! The same kind of change for many products in one call: prices, what
//! search engines show, and the category a product moves to. One proposal a product, so each is approved,
//! edited, refused and found out of date alone; the proposals of a call
//! share a batch, which the waiting list shows and answers together with
//! the agent's reason said once.

use serde_json::{Value, json};
use timada_proposals::{
    FIELD_CATEGORIES, FIELD_META_DESCRIPTION, FIELD_META_TITLE, FIELD_PRICE, KIND_PRODUCT,
    MAX_BATCH, new_batch_id, variant_price_field,
};

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::proposals::{Draft, Refusal, prepare_marked};

/// The changes asked for one product, in the order they came.
struct Asked {
    product_id: String,
    values: Vec<(String, String)>,
    /// Why it is left out before the shop is even asked.
    left_out: Option<&'static str>,
}

/// Prepares a proposal a product for the changes the call lists, all in
/// one batch. A product the shop would refuse is named in the answer and
/// left out; the others are prepared.
pub async fn product_changes(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let Some(changes) = arguments["changes"]
        .as_array()
        .filter(|list| !list.is_empty())
    else {
        return Err(Refused::Arguments(
            "Give « changes »: a list with one entry a product, or a variant.".to_owned(),
        ));
    };
    let reason = needed(arguments, "reason")?.to_owned();
    let mut asked: Vec<Asked> = Vec::new();
    for change in changes {
        let product_id = needed(change, "product_id")?;
        let at = match asked
            .iter()
            .position(|asked| asked.product_id == product_id)
        {
            Some(at) => at,
            None => {
                asked.push(Asked {
                    product_id: product_id.to_owned(),
                    values: Vec::new(),
                    left_out: None,
                });
                asked.len() - 1
            }
        };
        let product = &mut asked[at];
        let variant = text(change, "variant_id")
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let mut given = Vec::new();
        if let Some(price) = text(change, "price") {
            let field = match variant {
                Some(variant) => variant_price_field(variant),
                None => FIELD_PRICE.to_owned(),
            };
            given.push((field, price.to_owned()));
        } else if variant.is_some() {
            product.left_out = Some("a variant is named for its price: give « price »");
        }
        for field in [FIELD_META_TITLE, FIELD_META_DESCRIPTION] {
            if let Some(value) = text(change, field) {
                given.push((field.to_owned(), value.to_owned()));
            }
        }
        if let Some(category_id) = text(change, "category_id") {
            given.push((FIELD_CATEGORIES.to_owned(), category_id.to_owned()));
        }
        if let Some(name) = text(change, "attribute").map(str::trim) {
            let value = text(change, "attribute_value").unwrap_or_default();
            given.push((timada_proposals::attribute_field(name), value.to_owned()));
        }
        if given.is_empty() && product.left_out.is_none() {
            product.left_out = Some(
                "give a price, a meta_title, a meta_description, a category_id or an attribute",
            );
        }
        for (field, value) in given {
            if product.values.iter().any(|(held, _)| held == &field) {
                product.left_out = Some("a field is given twice for it");
            }
            product.values.push((field, value));
        }
    }
    if asked.len() > MAX_BATCH {
        return Err(Refused::Arguments(format!(
            "A call takes {MAX_BATCH} products at most: this one names {}.",
            asked.len()
        )));
    }
    let batch_id = new_batch_id();
    let source = caller.source();
    let mut prepared = Vec::new();
    let mut left_out = Vec::new();
    let mut marked = 0;
    // What each category a product moves to is called, read once.
    let mut names: std::collections::BTreeMap<String, Option<String>> = Default::default();
    for product in asked {
        if let Some(why) = product.left_out {
            left_out.push(json!({ "product_id": product.product_id, "why": why }));
            continue;
        }
        let mut facts = Vec::new();
        if let Some((_, category_id)) = product
            .values
            .iter()
            .find(|(field, _)| field == FIELD_CATEGORIES)
        {
            if !names.contains_key(category_id) {
                let name = super::catalog::category_name(caller, tenant_id, category_id).await?;
                names.insert(category_id.clone(), name);
            }
            if let Some(Some(name)) = names.get(category_id) {
                facts.push(("Moves to".to_owned(), name.clone()));
            }
        }
        let draft = Draft {
            kind: KIND_PRODUCT.to_owned(),
            subject_id: product.product_id.clone(),
            values: product.values,
            facts,
            reason: reason.clone(),
            source: source.clone(),
            batch_id: Some(batch_id.clone()),
            ..Draft::default()
        };
        // What this key prepared before about the same fields of it.
        let earlier = match super::proposals::earlier(caller, tenant_id, &draft).await {
            Ok(earlier) => earlier,
            Err(why) => {
                left_out.push(json!({ "product_id": product.product_id, "why": why }));
                continue;
            }
        };
        match prepare_marked(caller.store, tenant_id, caller.user_id, draft, caller.now).await {
            Ok((id, warnings)) => {
                let mut row = json!({ "product_id": product.product_id, "proposal_id": id });
                let replaced = super::proposals::replace(caller, tenant_id, &earlier, &id).await?;
                if !replaced.is_empty() {
                    row["replaced"] = json!(replaced);
                }
                if !warnings.is_empty() {
                    marked += 1;
                    row["marked"] = json!(warnings);
                }
                prepared.push(row);
            }
            // The store failed: what was prepared so far waits under the
            // batch, and the call says it failed.
            Err(Refusal::Other(err)) => return Err(Refused::Fault(err)),
            Err(refusal) => left_out.push(json!({
                "product_id": product.product_id,
                "why": refusal.to_string(),
            })),
        }
    }
    let note = match (prepared.len(), marked) {
        (0, _) => "Nothing was prepared: left_out says why for each product.".to_owned(),
        (_, 0) => "Prepared. Nothing changes until a person approves them on the dashboard, one by one or the batch together.".to_owned(),
        (_, marked) => format!(
            "Prepared. {marked} would sell below break-even and are marked: a person approves those one by one."
        ),
    };
    Ok(json!({
        "batch_id": (!prepared.is_empty()).then_some(batch_id),
        "status": "waiting",
        "prepared": prepared,
        "left_out": left_out,
        "note": note,
    }))
}
