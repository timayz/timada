//! The tools that prepare what a shop charges in a country it prices
//! apart: the country's rule, and a price typed for a product there. What
//! an agent prepares is made, once approved, through the commands the
//! Markets page and a product's "Prices by country" tab use
//! ([`crate::market_proposals`]).

use serde_json::Value;
use timada_catalog::{Market, format_money, normalize_country};
use timada_proposals::{FIELD_PRICE, KIND_COUNTRY_PRICE, KIND_MARKET, variant_price_field};

use super::tools::{is_given, needed, text};
use super::{Caller, Refused};
use crate::app::t::slug::markets::multiplier_label;
use crate::market_proposals::{
    MARKET_CURRENCY, MARKET_ENDING, MARKET_MULTIPLIER, country_price_subject,
};
use crate::proposals::Draft;

/// A number or a text of the arguments, as typed.
fn typed(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        _ => None,
    }
}

/// The country the arguments name, as its two letters.
fn country_of(arguments: &Value) -> Result<String, Refused> {
    normalize_country(needed(arguments, "country")?).map_err(|_| {
        Refused::Arguments("« country » is a country's two letters, as GB.".to_owned())
    })
}

/// Refuses the arguments that say something else than what a country is
/// asked about.
fn alone(arguments: &Value, others: &[&str], with: &str) -> Result<(), Refused> {
    match others.iter().find(|name| is_given(arguments, name)) {
        Some(name) => Err(Refused::Arguments(format!(
            "With « country », give {with}, without « {name} »."
        ))),
        None => Ok(()),
    }
}

async fn markets(caller: &Caller<'_>, tenant_id: &str) -> Result<Vec<Market>, Refused> {
    Ok(
        timada_catalog::Command::new(caller.store.clone(), tenant_id)
            .load_markets()
            .await?,
    )
}

/// The proposal that prices a country apart, or changes how: what is left
/// out stays as the market has it, and for a country that is no market
/// yet, is the country's own currency, the shop's price as it is, to the
/// cent.
pub async fn rule_draft(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    let country = country_of(arguments)?;
    alone(
        arguments,
        &["above", "bands"],
        "« currency », « multiplier » and « ending »",
    )?;
    let markets = markets(caller, tenant_id).await?;
    let held = markets.iter().find(|market| market.country == country);
    let currency = match (typed(&arguments["currency"]), held) {
        (Some(currency), _) => currency,
        (None, Some(market)) => market.currency.clone(),
        (None, None) => timada_core::currency_of_country(&country)
            .map(str::to_owned)
            .ok_or_else(|| {
                Refused::Arguments(format!(
                    "Give « currency »: the shop prices in none that is {country}'s own."
                ))
            })?,
    };
    let multiplier = typed(&arguments["multiplier"]).unwrap_or_else(|| {
        multiplier_label(held.map_or(timada_catalog::SAME_PRICE_BPS, |market| {
            market.multiplier_bps
        }))
    });
    let ending = typed(&arguments["ending"]).unwrap_or_else(|| {
        held.map(|market| market.ending)
            .unwrap_or_default()
            .as_str()
            .to_owned()
    });
    Ok(Draft {
        kind: KIND_MARKET.to_owned(),
        subject_id: country,
        values: vec![
            (MARKET_CURRENCY.to_owned(), currency),
            (MARKET_MULTIPLIER.to_owned(), multiplier),
            (MARKET_ENDING.to_owned(), ending),
        ],
        reason,
        ..Draft::default()
    })
}

/// The proposal that types what a product, or one of its variants, costs
/// in a country the shop prices apart; an empty price leaves it to the
/// country's rule again. It says beside the change what the shop charges
/// and what the rule gives there.
pub async fn price_draft(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    let country = country_of(arguments)?;
    let product_id = needed(arguments, "product_id")?;
    alone(
        arguments,
        &[
            "name",
            "description",
            "meta_title",
            "meta_description",
            "category_id",
            "attributes",
            "image_alts",
        ],
        "« price » alone (and « variant_id » for a variant)",
    )?;
    let Some(price) = text(arguments, "price") else {
        return Err(Refused::Arguments(
            "Give « price »: what it costs there, as 39.90, or empty to leave it to the country's rule."
                .to_owned(),
        ));
    };
    let markets = markets(caller, tenant_id).await?;
    let Some(market) = markets.iter().find(|market| market.country == country) else {
        return Err(Refused::Tool(format!(
            "The shop does not price {country} apart: its shoppers pay the shop's own price. propose_pricing_rule with « country » prepares pricing it apart."
        )));
    };
    let catalog = timada_catalog::Command::new(caller.store.clone(), tenant_id);
    let Some(product) = catalog
        .load_product(product_id)
        .await?
        .filter(|product| !product.is_archived() && !product.is_deleted())
    else {
        return Err(Refused::Tool("No such product in this shop.".to_owned()));
    };
    let variant_id = text(arguments, "variant_id")
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let shop = product.shop_amounts();
    let Some(thing) = shop
        .iter()
        .find(|thing| thing.variant_id.as_deref() == variant_id)
    else {
        return Err(Refused::Arguments(
            if product.variants.is_empty() {
                "This product is sold as is: leave « variant_id » out."
            } else {
                "Give « variant_id »: one of the variants get_product lists, each priced on its own."
            }
            .to_owned(),
        ));
    };
    let mut facts = Vec::new();
    if let Some(currency) = product.currency() {
        facts.push((
            "Shop's price".to_owned(),
            format_money(thing.amount_cents, currency),
        ));
    }
    let there = catalog.load_market_price(product_id, market).await?;
    if let Some(worked) = there.as_ref().and_then(|there| {
        there
            .worked
            .iter()
            .find(|amount| amount.variant_id.as_deref() == variant_id)
    }) {
        facts.push((
            "Price there by the country's rule".to_owned(),
            format_money(worked.amount_cents, &market.currency),
        ));
    }
    // What a sale at that price leaves there, as the shop's own price is
    // told of (#1114): a loss is a warning for whoever answers. Without a
    // source of rates, a country paid in another currency is told
    // nothing.
    let mut warnings = Vec::new();
    if let Ok(price_cents) = timada_catalog::parse_amount(price) {
        let no_rates = timada_invoicing::rates::RateTable::new();
        let rates = caller.deps.rates.unwrap_or(&no_rates);
        if let Some((left_cents, own_currency)) = Box::pin(crate::market_proposals::left_there(
            caller.store,
            tenant_id,
            &product.id,
            market,
            variant_id,
            price_cents,
            rates,
        ))
        .await?
        {
            let left = format_money(left_cents.unsigned_abs(), &own_currency);
            let there = format_money(price_cents, &market.currency);
            if left_cents < 0 {
                warnings.push(format!(
                    "Below break-even in {country}: at {there}, a sale loses {left} once its cost, the VAT of a sale there, sending it and the payment fee are taken off."
                ));
            } else {
                facts.push((format!("What a sale leaves there at {there}"), left));
            }
        }
    }
    let field = match variant_id {
        Some(variant_id) => variant_price_field(variant_id),
        None => FIELD_PRICE.to_owned(),
    };
    Ok(Draft {
        kind: KIND_COUNTRY_PRICE.to_owned(),
        subject_id: country_price_subject(&product.id, &country),
        values: vec![(field, price.to_owned())],
        reason,
        warnings,
        facts,
        ..Draft::default()
    })
}
