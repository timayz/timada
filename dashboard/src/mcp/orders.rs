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

use futures_util::future::try_join_all;
use serde_json::{Value, json};
use timada_aliexpress::{ForwardState, ForwardStatus};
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
const LISTED: usize = 25;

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

/// What the rows of a listing are read with.
struct Listing<'a> {
    caller: &'a Caller<'a>,
    tenant_id: &'a str,
    /// What the shop gives before a paid order nobody sends is settled on
    /// its own, in seconds.
    wait_secs: u64,
    /// Whether the shop can have orders placed on AliExpress now.
    connected: bool,
}

/// What of `order` was bought from its supplier beside the goods missing;
/// `None` when they are all it holds.
fn rest_bought(
    order: &OrderState,
    forward: Option<&ForwardState>,
    missing: &[Missing],
) -> Option<&'static str> {
    let rest = order.lines.iter().any(|line| {
        !missing.iter().any(|missing| {
            missing.product_id == line.product_id && missing.variant_id == line.variant_id
        })
    });
    if !rest {
        return None;
    }
    let placed = forward.is_some_and(|forward| {
        matches!(forward.status, ForwardStatus::Placed | ForwardStatus::Done)
            && !forward.coming().is_empty()
    });
    Some(if placed {
        "bought"
    } else if order.supplier_uncertain {
        "may be bought"
    } else {
        "not bought"
    })
}

/// The order `id` of the goods missing with nothing offered for them;
/// `None` once it wants nothing any more.
async fn wanting_row(listing: &Listing<'_>, id: &str) -> Result<Option<Value>, Refused> {
    let Listing {
        caller, tenant_id, ..
    } = *listing;
    // The read model trails its stream: the order itself says whether it
    // still wants anything.
    let Some(order) = timada_orders::Command::new(caller.store.clone(), tenant_id)
        .load_order(id)
        .await?
    else {
        return Ok(None);
    };
    if !order.may_replace() || given_back(&order) {
        return Ok(None);
    }
    let missing = wanting(&order);
    if missing.is_empty() {
        return Ok(None);
    }
    let mut goods = Vec::with_capacity(missing.len());
    for missing in &missing {
        let found: Vec<Value> = candidates(caller.db, tenant_id, &order, missing)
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
            // A paid order's goods nobody offers anything for are refunded
            // on their own, the shop's days over: each counted from when it
            // was found missing, or its offer taken back.
            "refund_after": order
                .unfilled
                .iter()
                .find(|line| {
                    line.product_id == missing.product_id
                        && line.variant_id == missing.variant_id
                })
                .filter(|_| order.replaces_paid())
                .map(|line| {
                    format_time(order.missing_since(line).saturating_add(listing.wait_secs))
                }),
            "candidates": found,
        }));
    }
    let forward = timada_aliexpress::Command::new(caller.store.clone(), tenant_id)
        .load_forward(id)
        .await?;
    Ok(Some(json!({
        "order_id": order.id,
        "reference": order.reference,
        "ships_to": order.shipping.country,
        "currency": order.currency,
        // A paid order's hold is no deadline: the shopper has the shop's
        // days from the offer.
        "offer_before": if order.replaces_paid() {
            Value::Null
        } else {
            json!(format_time(order.replacement_answer_before(0, 0)))
        },
        "paid": order.is_paid(),
        "missing": goods,
        "rest_of_the_order": rest_bought(&order, forward.as_ref(), &Missing::all(&order)),
    })))
}

/// Where giving a paid order nobody placed to its supplier stands: in a
/// word, with what was said of the last attempt and when the next is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Asked {
    pub(super) word: &'static str,
    pub(super) said: Option<String>,
    /// Unix seconds.
    pub(super) again_at: Option<u64>,
    /// The dashboard places it with nobody doing anything.
    pub(super) on_its_own: bool,
}

impl Asked {
    pub(super) fn of(order: &OrderState, forward: Option<&ForwardState>) -> Self {
        let word = |word| Self {
            word,
            said: None,
            again_at: None,
            on_its_own: false,
        };
        match forward {
            Some(forward)
                if matches!(
                    forward.status,
                    ForwardStatus::Requested | ForwardStatus::Started
                ) =>
            {
                Self {
                    on_its_own: true,
                    ..word("being placed")
                }
            }
            // A member looked, and it is not there: nobody refused it.
            _ if order.supplier_order == SupplierOrder::Refused
                && order.supplier_refused_at.is_none() =>
            {
                word("not there")
            }
            Some(forward) if forward.status == ForwardStatus::Failed => match forward.retry_at() {
                Some(at) => Self {
                    said: forward.last_error.clone(),
                    again_at: Some(at),
                    on_its_own: true,
                    ..word("not placed yet")
                },
                // Turned down by AliExpress, or before it was asked.
                None => Self {
                    said: forward.last_error.clone(),
                    ..word("refused")
                },
            },
            _ if order.supplier_order == SupplierOrder::Refused => word("refused"),
            _ => word("not asked"),
        }
    }
}

/// The paid order `id` its supplier holds no order for; `None` once it
/// does, or the order waits for it no more.
async fn not_placed_row(listing: &Listing<'_>, id: &str) -> Result<Option<Value>, Refused> {
    let Listing {
        caller, tenant_id, ..
    } = *listing;
    let Some(order) = timada_orders::Command::new(caller.store.clone(), tenant_id)
        .load_order(id)
        .await?
    else {
        return Ok(None);
    };
    let Some((Unsent::Order, since)) = order.unsent().filter(|_| !given_back(&order)) else {
        return Ok(None);
    };
    let links = timada_aliexpress::order_links(caller.store, tenant_id, &order.lines).await?;
    let supplied = !timada_aliexpress::forward_items(&order.lines, &links)
        .items
        .is_empty();
    let supplier = timada_aliexpress::Command::new(caller.store.clone(), tenant_id);
    // What the supplier sells of it no more: nothing ends the order, and
    // nobody sends it unless the shop does.
    let mut unlinked = false;
    if !supplied {
        for line in &order.lines {
            unlinked = unlinked || supplier.was_imported(&line.product_id).await?;
        }
    }
    let asked = Asked::of(&order, supplier.load_forward(id).await?.as_ref());
    let to_do = if unlinked {
        "a member sends it or cancels it on the order's page: its goods were bought on AliExpress and are linked to nothing there any more, so nobody sends them and nothing ends the order"
    } else if !supplied {
        "the shop sends it itself: no supplier buys anything of it, and nothing ends the order"
    } else if !listing.connected {
        "a member connects AliExpress again, under AliExpress, then places it on the order's page"
    } else if asked.on_its_own {
        "nothing: it is placed on its own"
    } else {
        "a member places it on the order's page"
    };
    Ok(Some(json!({
        "order_id": order.id,
        "reference": order.reference,
        "ships_to": order.shipping.country,
        "currency": order.currency,
        "total": format_amount(order.total_cents),
        // Given back already, by hand or for goods that left it.
        "refunded": format_amount(order.refunded_cents),
        "supplier": asked.word,
        "supplier_said": asked.said,
        "placed_again_at": asked.again_at.map(format_time),
        "to_do": to_do,
        "waiting_since": format_time(since),
        "cancelled_after": supplied
            .then(|| format_time(since.saturating_add(listing.wait_secs))),
    })))
}

/// The shop's orders that hold goods their supplier cannot fill, nothing
/// offered for them yet, while goods may still be replaced: each with the
/// goods missing, what the shop could send in their place, whether the rest
/// was bought, and for a paid one the time each of the goods is refunded on
/// its own if nothing is offered for it. Beside them, the paid orders
/// nobody placed with their supplier, or that it refused, each with what is
/// to be done of it and the time it is cancelled and refunded on its own.
/// An order whose money all went back is in neither ([`given_back`]). The
/// one that ends soonest comes first, and each list says whether more wait.
pub async fn unfilled(
    caller: &Caller<'_>,
    shop: &timada_tenancy::TenantState,
) -> Result<Value, Refused> {
    let tenant_id = shop.id.as_str();
    let days = shop.replacement_answer_days();
    let listing = Listing {
        caller,
        tenant_id,
        wait_secs: u64::from(days) * 86_400,
        connected: match caller.deps.aliexpress {
            Some(aliexpress) => aliexpress.connected(caller.store, shop).await?,
            None => false,
        },
    };
    // Goods found missing a moment ago are among what the read model lists.
    caller.read_models_shown().await;
    // One more than is listed says that more wait.
    let limit = LISTED as i64 + 1;
    let mut wanting =
        orders_wanting_replacements(caller.db, tenant_id, listing.wait_secs as i64, limit).await?;
    let mut waiting = orders_not_placed(caller.db, tenant_id, limit).await?;
    let more = (wanting.len() > LISTED, waiting.len() > LISTED);
    wanting.truncate(LISTED);
    waiting.truncate(LISTED);
    // Each order is a few reads of the store, one after the other: read at
    // once, a full list waits for the slowest and not for all.
    let orders = try_join_all(wanting.iter().map(|id| wanting_row(&listing, id))).await?;
    let not_placed = try_join_all(waiting.iter().map(|id| not_placed_row(&listing, id))).await?;
    Ok(json!({
        "orders": orders.into_iter().flatten().collect::<Vec<_>>(),
        "more_orders": more.0,
        "not_placed": not_placed.into_iter().flatten().collect::<Vec<_>>(),
        "more_not_placed": more.1,
        "days_before_a_refund": days,
        "note": "The one that ends soonest first, 25 at most in each list: « more_orders » and « more_not_placed » say whether others wait past them. « candidates » are the shop's products nearest in price that could go in place of the goods, as last counted, at what the order's country pays for them: propose_order_replacement takes one to three of them. « rest_of_the_order » says whether what AliExpress sells of the other goods was bought there (null when the goods missing are all it holds). An offer is made and the shopper told only once a person approved, and no later than « offer_before »: past it the hold on the shopper's payment ends too soon. A « paid » order has no hold to outlast (its money is taken), but it does not wait for ever: past the « refund_after » of each of the goods missing, those are refunded on their own if nothing was offered for them, and the shopper told (the order is cancelled when they are all it holds); an offer a person approved in time gives the shopper the shop's days to answer instead. « not_placed » are the paid orders their supplier holds no order for: « supplier » says « not asked », « being placed » (on its way or waiting its turn), « not placed yet » (an attempt failed, and the next is made at « placed_again_at »), « refused » (by AliExpress, or before it was asked; « supplier_said » says why) or « not there » (a member looked on AliExpress). No offer is made for those; « to_do » says what each waits for. Nothing here knows of goods a member bought on AliExpress by hand: before telling anyone to place an order, say that one bought by hand is marked as sent instead, or it is bought twice. Past « cancelled_after » each is cancelled on its own and what was not given back yet (« total » less « refunded ») is refunded; null, nothing ends it. An order whose money all went back already is in neither list. « days_before_a_refund » is how long the shop gives, not how long is left.",
    }))
}

/// Unix seconds the offer a replacement `draft` prepares can no longer be
/// made at: for a paid order, when the goods are refunded on their own
/// (the shop's days, [`OrderState::missing_since`]); for one whose money is
/// held, when the hold ends too soon for an answer. The proposal is worth
/// approving until then, and ends with it. `None`, which leaves the usual
/// time, for goods the order does not hold (the proposal is refused
/// further on), and for a time already over or past the usual one.
pub async fn offer_deadline(
    caller: &Caller<'_>,
    shop: &timada_tenancy::TenantState,
    draft: &Draft,
) -> Result<Option<u64>, Refused> {
    let Some((order_id, goods)) = crate::replacements::proposed::goods_of(&draft.subject_id) else {
        return Ok(None);
    };
    let Some(order) = timada_orders::Command::new(caller.store.clone(), &shop.id)
        .load_order(order_id)
        .await?
    else {
        return Ok(None);
    };
    let wait_secs = u64::from(shop.replacement_answer_days()) * 86_400;
    let deadline = if order.replaces_paid() {
        order
            .unfilled
            .iter()
            .find(|line| line.product_id == goods.product_id && line.variant_id == goods.variant_id)
            .map(|line| order.missing_since(line).saturating_add(wait_secs))
    } else {
        Some(order.replacement_answer_before(0, 0))
    };
    let usual = caller.now + timada_proposals::DEFAULT_VALID_SECS;
    Ok(deadline.filter(|at| *at > caller.now && *at < usual))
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
