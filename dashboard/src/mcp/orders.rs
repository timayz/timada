//! The orders whose supplier cannot fill some of their goods, and the tool
//! that prepares what the shopper is offered in their place (#973). What
//! an agent prepares is offered, once a person approved, through the offer
//! the order's page makes ([`crate::replacements`]): the shopper is told
//! nothing before.
//!
//! A paid order does not wait for ever (#1096): goods told missing with
//! nothing offered for them are refunded on their own once the shop's days
//! are over, and a paid order its supplier holds no order for is cancelled
//! and refunded. The list says each of those days, and names the paid
//! orders nobody placed, which no offer is made for. An order whose money
//! all went back already wants neither: nothing is to be sent for it.

use serde_json::{Value, json};
use timada_core::civil::format_time;
use timada_core::format_amount;
use timada_orders::{
    MAX_REPLACEMENT_CHOICES, OrderState, SupplierOrder, Unsent, orders_not_placed,
    orders_wanting_replacements,
};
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

/// Whether the money of `order` was taken and has all gone back, by hand in
/// the provider's own dashboard say: sending goods for it, in place of
/// others or not, would give them away.
fn given_back(order: &OrderState) -> bool {
    order.is_paid() && order.outstanding_cents() == 0
}

/// The shop's orders that hold goods their supplier cannot fill, nothing
/// offered for them yet, while goods may still be replaced: each with the
/// goods missing, what the shop could send in their place, and for a paid
/// one the time each of the goods is refunded on its own if nothing is
/// offered for it. Beside them, the paid orders nobody placed with their
/// supplier, or that it refused, each with the time it is cancelled and
/// refunded on its own. An order whose money all went back is in neither
/// ([`given_back`]).
pub async fn unfilled(
    caller: &Caller<'_>,
    shop: &timada_tenancy::TenantState,
) -> Result<Value, Refused> {
    let tenant_id = shop.id.as_str();
    // What the shop gives before a paid order nobody sends is settled on
    // its own: the days its shoppers have to answer an offer.
    let days = shop.replacement_answer_days();
    let wait_secs = u64::from(days) * 86_400;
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
        if !order.may_replace() || given_back(&order) {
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
                // A paid order's goods nobody offers anything for are
                // refunded on their own, the shop's days over: each counted
                // from when it was found missing, or its offer taken back.
                "refund_after": order
                    .unfilled
                    .iter()
                    .find(|line| {
                        line.product_id == missing.product_id
                            && line.variant_id == missing.variant_id
                    })
                    .filter(|_| order.replaces_paid())
                    .map(|line| format_time(line.waiting_since.saturating_add(wait_secs))),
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
    let mut not_placed = Vec::new();
    for id in &orders_not_placed(caller.db, tenant_id, LISTED).await? {
        let Some(order) = orders.load_order(id).await? else {
            continue;
        };
        let Some((Unsent::Order, since)) = order.unsent().filter(|_| !given_back(&order)) else {
            continue;
        };
        // An order no supplier buys anything of is the shop's own to send:
        // nothing ends it.
        let links = timada_aliexpress::order_links(caller.store, tenant_id, &order.lines).await?;
        let supplied = !timada_aliexpress::forward_items(&order.lines, &links)
            .items
            .is_empty();
        not_placed.push(json!({
            "order_id": order.id,
            "reference": order.reference,
            "ships_to": order.shipping.country,
            "currency": order.currency,
            "total": format_amount(order.total_cents),
            // Given back already, by hand or for goods that left it.
            "refunded": format_amount(order.refunded_cents),
            "supplier": if order.supplier_order == SupplierOrder::Refused {
                "refused"
            } else {
                "not asked"
            },
            "waiting_since": format_time(since),
            "cancelled_after": if supplied {
                json!(format_time(since.saturating_add(wait_secs)))
            } else {
                serde_json::Value::Null
            },
        }));
    }
    Ok(json!({
        "orders": listed,
        "not_placed": not_placed,
        "days_before_a_refund": days,
        "note": "The oldest placed first, 25 at most in each list. « candidates » are the shop's products nearest in price that could go in place of the goods, as last counted, at what the order's country pays for them: propose_order_replacement takes one to three of them. An offer is made and the shopper told only once a person approved, and no later than « offer_before »: past it the hold on the shopper's payment ends too soon. A « paid » order has no hold to outlast (its money is taken), but it does not wait for ever: past the « refund_after » of each of the goods missing, those are refunded on their own if nothing was offered for them, and the shopper told (the order is cancelled when they are all it holds); an offer a person approved in time gives the shopper the shop's days to answer instead. « not_placed » are the paid orders their supplier holds no order for, never asked or « refused »: no offer is made for them, a member places them again on the order's page; past « cancelled_after » each is cancelled on its own and what was not given back yet (« total » less « refunded ») is refunded (null for an order no supplier buys anything of: the shop sends it itself). An order whose money all went back already is in neither list. « days_before_a_refund » is how long the shop gives, not how long is left.",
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
