//! What a shop holds of checkout offers and discount codes, and the tools
//! that prepare one to create or one to stop. What an agent prepares is
//! created, once approved, through the commands the offers and discounts
//! pages use ([`crate::promotions`]).

use serde_json::{Value, json};
use timada_catalog::parse_amount;
use timada_core::civil::format_date;
use timada_core::format_amount;
use timada_discounts::{DiscountValue, MAX_OFFERS, format_percent, normalize_code};
use timada_proposals::{KIND_DISCOUNT, KIND_NEW_DISCOUNT, KIND_NEW_OFFER, KIND_OFFER};

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::promotions::{
    DISCOUNT_AMOUNT, DISCOUNT_CURRENCY, DISCOUNT_MAX_USES, DISCOUNT_ONCE, DISCOUNT_PERCENT,
    Discounts, ENDS, INACTIVE, OFFER_MIN, OFFER_PRICE, OFFER_REQUIRES, OFFER_TITLE, OFFER_VARIANT,
    STARTS, STATE, YES,
};
use crate::proposals::{Costing, Draft};

const DAY_SECS: u64 = 86_400;

/// The last day of a window that ends (excluded) at `ends_at`.
fn last_day(ends_at: Option<u64>) -> Option<String> {
    ends_at.map(|end| format_date(end.saturating_sub(DAY_SECS)))
}

/// The shop's offers, with how many orders took each.
pub async fn offers(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    let offers = Discounts::new(caller.store.clone(), tenant_id)
        .offers()
        .await?;
    let catalog = timada_catalog::Command::new(caller.store.clone(), tenant_id);
    let markets = catalog.load_markets().await?;
    let taken = timada_orders::offer_take_counts(caller.db, tenant_id).await?;
    let mut listed = Vec::with_capacity(offers.len());
    for offer in &offers {
        let product = catalog.load_product(&offer.product_id).await?;
        // What it costs in each country the shop prices apart; a country
        // without a price is not offered it.
        let countries: Vec<Value> = markets
            .iter()
            .map(|market| {
                let held = offer.country(&market.country);
                json!({
                    "country": market.country,
                    "currency": market.currency,
                    "price": held
                        .and_then(|held| held.price_in(&market.currency))
                        .map(format_amount),
                    "min_subtotal": held
                        .and_then(|held| held.worked_in(&market.currency))
                        .and_then(|worked| worked.min_subtotal_cents)
                        .map(format_amount),
                    "typed": held.is_some_and(|held| held.by_hand_in(&market.currency).is_some()),
                })
            })
            .collect();
        listed.push(json!({
            "id": offer.id,
            "product_id": offer.product_id,
            "product": product.as_ref().map(|product| product.name.as_str()),
            "variant_id": offer.variant_id,
            "price": format_amount(offer.price_cents),
            "currency": offer.currency,
            "title": offer.title,
            "requires_product_id": offer.requires_product_id,
            "min_subtotal": offer.min_subtotal_cents.map(format_amount),
            "countries": countries,
            "starts": offer.starts_at.map(format_date),
            "ends": last_day(offer.ends_at),
            "active": offer.active,
            "offered_now": offer.is_live_at(caller.now),
            "orders": taken.get(&offer.id).copied().unwrap_or(0),
        }));
    }
    Ok(json!({ "offers": listed, "at_most": MAX_OFFERS }))
}

/// The shop's discount codes, with how many orders used each.
pub async fn discounts(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    let rows = timada_discounts::discounts_of_tenant(caller.db, tenant_id, false).await?;
    let used = timada_orders::discount_use_counts(caller.db, tenant_id).await?;
    let discounts = timada_discounts::Command::new(caller.store.clone(), tenant_id);
    // The currencies the shop sells in beside a discount's own.
    let mut sold_in: Vec<String> = Vec::new();
    for market in timada_catalog::Command::new(caller.store.clone(), tenant_id)
        .load_markets()
        .await?
    {
        if !sold_in.contains(&market.currency) {
            sold_in.push(market.currency);
        }
    }
    let mut listed = Vec::with_capacity(rows.len());
    for row in &rows {
        let (percent, amount, currency) = match row.value() {
            DiscountValue::Percent(bps) => (Some(format_percent(bps)), None, None),
            DiscountValue::Amount { cents, currency } => {
                (None, Some(format_amount(cents)), Some(currency))
            }
        };
        // What a fixed amount is worth elsewhere is kept by the
        // discount's own stream: the currencies of the shop's markets,
        // then those an amount is held for without a market left.
        let mut other_currencies: Vec<Value> = Vec::new();
        if let Some(own) = &currency
            && let Some(discount) = discounts.load_discount(&row.id).await?
        {
            let held = discount.amounts.iter().map(|held| &held.currency);
            let mut said: Vec<&String> = Vec::new();
            for other in sold_in.iter().chain(held) {
                if other == own || said.contains(&other) {
                    continue;
                }
                said.push(other);
                let held = discount.amount_in(other);
                other_currencies.push(json!({
                    "currency": other,
                    // None while it is worked out, or where no rate is
                    // published and nobody typed one.
                    "amount": held.and_then(|held| held.cents()).map(format_amount),
                    "typed": held.is_some_and(|held| held.by_hand.is_some()),
                }));
            }
        }
        listed.push(json!({
            "id": row.id,
            "code": row.code,
            "percent": percent,
            "amount": amount,
            "currency": currency,
            "other_currencies": other_currencies,
            "starts": row.starts_at.map(|at| format_date(at.max(0) as u64)),
            "ends": last_day(row.ends_at.map(|at| at.max(0) as u64)),
            "max_uses": row.max_uses,
            "once_per_email": row.once_per_email,
            "status": row.status,
            "orders_that_used_it": used.get(&row.id).copied().unwrap_or(0),
        }));
    }
    Ok(json!({ "discounts": listed }))
}

/// Refuses the arguments of something to create when one to stop is named.
fn alone(arguments: &Value, others: &[&str]) -> Result<(), Refused> {
    match others.iter().find(|name| !arguments[**name].is_null()) {
        Some(name) => Err(Refused::Arguments(format!(
            "Give « deactivate » alone, without « {name} »."
        ))),
        None => Ok(()),
    }
}

/// An offer to propose, or one to stop, and for a new one what it leaves
/// on the product where its cost is known.
pub async fn offer(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<(Draft, Option<Value>), Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    if let Some(offer_id) = text(arguments, "deactivate") {
        alone(arguments, &["product_id", "price", "ends"])?;
        let draft = Draft {
            kind: KIND_OFFER.to_owned(),
            subject_id: offer_id.trim().to_owned(),
            values: vec![(STATE.to_owned(), INACTIVE.to_owned())],
            reason,
            ..Draft::default()
        };
        return Ok((draft, None));
    }
    let product_id = needed(arguments, "product_id")?;
    let price = needed(arguments, "price")?;
    let Some(ends) = text(arguments, "ends").filter(|ends| !ends.trim().is_empty()) else {
        return Err(Refused::Tool(
            "Not prepared: an offer says its last day. Give « ends ».".to_owned(),
        ));
    };
    let variant_id = text(arguments, "variant_id")
        .map(str::trim)
        .filter(|id| !id.is_empty());
    // What it leaves, where the shop said what the product costs.
    let leaves = match (
        Costing::of(caller.store, tenant_id, product_id).await?,
        parse_amount(price),
    ) {
        (Some(costing), Ok(price_cents)) => costing
            .margin(variant_id, price_cents)
            .map(|margin| (margin, costing.currency)),
        _ => None,
    };
    let mut facts = Vec::new();
    let leaves = match leaves {
        Some((margin, currency)) if margin.margin_cents() < 0 => {
            return Err(Refused::Tool(format!(
                "Not prepared: at {price} {currency} a sale of it loses {} {currency} once its cost, its VAT, sending it and the payment fee are taken off. An offer does not sell below cost.",
                format_amount(margin.margin_cents().unsigned_abs())
            )));
        }
        Some((margin, currency)) => {
            let left = format_amount(margin.margin_cents().unsigned_abs());
            // Said to the person who answers, beside the offer.
            facts.push((
                "What the offer leaves on the product".to_owned(),
                format!("{left} {currency}"),
            ));
            json!({
                "margin": left,
                "currency": currency,
                "of_its_price": margin.rate_bps().map(|bps| bps as f64 / 100.0),
            })
        }
        None => json!({
            "margin": null,
            "note": "Its cost is not known: what the offer leaves could not be worked out.",
        }),
    };
    let mut values = vec![
        (OFFER_PRICE.to_owned(), price.to_owned()),
        (ENDS.to_owned(), ends.to_owned()),
    ];
    for (argument, field) in [
        ("variant_id", OFFER_VARIANT),
        ("title", OFFER_TITLE),
        ("requires_product_id", OFFER_REQUIRES),
        ("min_subtotal", OFFER_MIN),
        ("starts", STARTS),
    ] {
        if let Some(value) = text(arguments, argument) {
            values.push((field.to_owned(), value.to_owned()));
        }
    }
    let draft = Draft {
        kind: KIND_NEW_OFFER.to_owned(),
        subject_id: product_id.to_owned(),
        values,
        reason,
        facts,
        ..Draft::default()
    };
    Ok((draft, Some(leaves)))
}

/// A discount to propose, or one to stop.
pub async fn discount(
    _caller: &Caller<'_>,
    _tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    if let Some(discount_id) = text(arguments, "deactivate") {
        alone(arguments, &["code", "percent", "amount"])?;
        return Ok(Draft {
            kind: KIND_DISCOUNT.to_owned(),
            subject_id: discount_id.trim().to_owned(),
            values: vec![(STATE.to_owned(), INACTIVE.to_owned())],
            reason,
            ..Draft::default()
        });
    }
    let Ok(code) = normalize_code(needed(arguments, "code")?) else {
        return Err(Refused::Tool(
            "Not prepared: a code is 3 to 32 letters, digits, - and _.".to_owned(),
        ));
    };
    let mut values = Vec::new();
    for (argument, field) in [
        ("percent", DISCOUNT_PERCENT),
        ("amount", DISCOUNT_AMOUNT),
        ("currency", DISCOUNT_CURRENCY),
        ("starts", STARTS),
        ("ends", ENDS),
    ] {
        if let Some(value) = text(arguments, argument) {
            values.push((field.to_owned(), value.to_owned()));
        }
    }
    match &arguments["max_uses"] {
        Value::Null => {}
        Value::Number(max) => values.push((DISCOUNT_MAX_USES.to_owned(), max.to_string())),
        Value::String(max) => values.push((DISCOUNT_MAX_USES.to_owned(), max.clone())),
        _ => return Err(Refused::Arguments("« max_uses » is a number.".to_owned())),
    }
    if arguments["once_per_email"].as_bool() == Some(true) {
        values.push((DISCOUNT_ONCE.to_owned(), YES.to_owned()));
    }
    Ok(Draft {
        kind: KIND_NEW_DISCOUNT.to_owned(),
        subject_id: code,
        values,
        reason,
        ..Draft::default()
    })
}
