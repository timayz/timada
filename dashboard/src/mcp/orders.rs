//! The orders whose supplier cannot fill some of their goods, and the tool
//! that prepares what the shopper is offered in their place (#973). What
//! an agent prepares is offered, once a person approved, through the offer
//! the order's page makes ([`crate::replacements`]): the shopper is told
//! nothing before.

use serde_json::{Value, json};
use timada_core::civil::format_time;
use timada_core::format_amount;
use timada_orders::{MAX_REPLACEMENT_CHOICES, OrderState, orders_wanting_replacements};
use timada_proposals::KIND_ORDER_REPLACEMENT;

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::proposals::Draft;
use crate::replacements::proposed::{CHOICES, subject_id};
use crate::replacements::{Missing, Pick, candidates};

/// How many orders a listing answers with at most.
const LISTED: i64 = 25;

/// The goods of `order` its supplier cannot fill that nothing is offered
/// for yet.
fn wanting(order: &OrderState) -> Vec<Missing> {
    Missing::all(order)
        .into_iter()
        .filter(|missing| {
            order
                .replacement_offer(&missing.product_id, missing.variant_id.as_deref())
                .is_none()
        })
        .collect()
}

/// The shop's orders that hold goods their supplier cannot fill, nothing
/// offered for them yet, while goods may still be replaced: each with the
/// goods missing and what the shop could send in their place.
pub async fn unfilled(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    // Goods found missing a moment ago are among what the read model lists.
    caller.read_models_shown().await;
    let ids = orders_wanting_replacements(caller.db, tenant_id, LISTED).await?;
    let orders = timada_orders::Command::new(caller.store.clone(), tenant_id);
    let mut listed = Vec::with_capacity(ids.len());
    for id in &ids {
        // The read model trails its stream: the order itself says whether
        // it still wants anything.
        let Some(order) = orders.load_order(id).await? else {
            continue;
        };
        if !order.may_replace() {
            continue;
        }
        let mut goods = Vec::new();
        for missing in wanting(&order) {
            let found: Vec<Value> = candidates(caller.db, tenant_id, &order, &missing)
                .await?
                .iter()
                .map(|candidate| {
                    json!({
                        "product_id": candidate.product_id,
                        "variant_id": candidate.variant_id,
                        "name": candidate.name,
                        "variant": candidate.variant_label,
                        "price": format_amount(candidate.amount_cents),
                        // Not counted: the shop keeps no stock of it.
                        "on_hand": candidate.on_hand,
                    })
                })
                .collect();
            goods.push(json!({
                "product_id": missing.product_id,
                "variant_id": missing.variant_id,
                "name": missing.name,
                "variant": missing.variant_label,
                "quantity": missing.quantity,
                "unit_price": format_amount(missing.unit_cents),
                "reason": missing.reason,
                "candidates": found,
            }));
        }
        if goods.is_empty() {
            continue;
        }
        listed.push(json!({
            "order_id": order.id,
            "reference": order.reference,
            "ships_to": order.shipping.country,
            "currency": order.currency,
            // A paid order's hold is no deadline: the shopper has the
            // shop's days from the offer.
            "offer_before": if order.replaces_paid() {
                serde_json::Value::Null
            } else {
                json!(format_time(order.replacement_answer_before(0, 0)))
            },
            "paid": order.is_paid(),
            "missing": goods,
        }));
    }
    Ok(json!({
        "orders": listed,
        "note": "The oldest placed first, 25 at most. « candidates » are the shop's products nearest in price that could go in place of the goods, as last counted, at what the order's country pays for them: propose_order_replacement takes one to three of them. An offer is made and the shopper told only once a person approved, and no later than « offer_before »: past it the hold on the shopper's payment ends too soon. A « paid » order has no such limit (its money is taken): the shopper answers within the days the shop gives, and what they are owed back is refunded.",
    }))
}

/// The proposal of what the shopper of an order is offered in place of
/// goods of it: every place of the offer is said, the ones left empty too,
/// so what stood at a place the proposal leaves out is taken off.
pub fn replacement_draft(arguments: &Value) -> Result<Draft, Refused> {
    // An id holds no colon: a subject and a pick are told apart by theirs.
    let id = |name: &str, value: &str| {
        if value.contains(':') {
            return Err(Refused::Arguments(format!(
                "« {name} » is an id, as list_unfilled_orders gives it."
            )));
        }
        Ok(value.to_owned())
    };
    let variant = |entry: &Value| -> Result<Option<String>, Refused> {
        match text(entry, "variant_id").map(str::trim) {
            None | Some("") => Ok(None),
            Some(variant_id) => id("variant_id", variant_id).map(Some),
        }
    };
    let order_id = id("order_id", needed(arguments, "order_id")?)?;
    let product_id = id("product_id", needed(arguments, "product_id")?)?;
    let variant_id = variant(arguments)?;
    let reason = needed(arguments, "reason")?.to_owned();
    let choices = arguments["choices"]
        .as_array()
        .filter(|choices| (1..=MAX_REPLACEMENT_CHOICES).contains(&choices.len()))
        .ok_or_else(|| {
            Refused::Arguments(
                "Give « choices »: one to three products, each with its « product_id ».".to_owned(),
            )
        })?;
    let mut picks = Vec::with_capacity(choices.len());
    for choice in choices {
        let picked = id("product_id", needed(choice, "product_id")?)?;
        picks.push(Pick::key(&picked, variant(choice)?.as_deref()));
    }
    let values = CHOICES
        .iter()
        .enumerate()
        .map(|(place, field)| {
            (
                (*field).to_owned(),
                picks.get(place).cloned().unwrap_or_default(),
            )
        })
        .collect();
    Ok(Draft {
        kind: KIND_ORDER_REPLACEMENT.to_owned(),
        subject_id: subject_id(&order_id, &product_id, variant_id.as_deref()),
        values,
        reason,
        ..Draft::default()
    })
}
