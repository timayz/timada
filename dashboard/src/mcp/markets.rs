//! The tools that prepare what a shop charges in a country it prices
//! apart: the country's rule, and a price typed for a product there. What
//! an agent prepares is made, once approved, through the commands the
//! Markets page and a product's "Prices by country" tab use
//! ([`crate::market_proposals`]).

use serde_json::{Value, json};
use timada_catalog::{Market, ProductState, format_money, normalize_country};
use timada_core::format_amount;
use timada_proposals::{
    FIELD_COMPARE_AT, FIELD_PRICE, KIND_COUNTRY_COSTS, KIND_COUNTRY_PRICE, KIND_MARKET,
    priced_variant, variant_compare_at_field, variant_price_field,
};

use super::bulk::{Drafted, asked_of, prepare_batch};
use super::tools::{is_given, needed, text};
use super::{Caller, Refused};
use crate::app::t::slug::markets::multiplier_label;
use crate::market_proposals::{
    BASIS_COST, BASIS_PRICE, COST_CONVERSION, COST_FEE_FIXED, COST_FEE_PERCENT, COST_IMPORT,
    COST_IMPORT_SHARE, COST_SHIPPING, MARKET_BASIS, MARKET_CURRENCY, MARKET_ENDING,
    MARKET_MULTIPLIER, country_price_subject,
};
use crate::proposals::Draft;
use crate::sales_report::countries::country_name;

/// A number or a text of the arguments, as typed.
fn typed(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        _ => None,
    }
}

/// The country the arguments name, as its two letters: one of the
/// standard's, or what is recorded under it would count for no sale.
fn country_of(arguments: &Value) -> Result<String, Refused> {
    let given = normalize_country(needed(arguments, "country")?);
    match given {
        Ok(country) if rust_iso3166::from_alpha2(&country).is_some() => Ok(country),
        Ok(country) if country == "UK" => Err(Refused::Arguments(
            "« UK » is no country's two letters: the United Kingdom is GB.".to_owned(),
        )),
        _ => Err(Refused::Arguments(
            "« country » is a country's two letters, as GB.".to_owned(),
        )),
    }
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
    // Closing it: the three values empty, and nothing its imports start
    // from. Marked, so a person answers it by itself.
    if arguments["close"].as_bool().unwrap_or(false) {
        alone(
            arguments,
            &["currency", "multiplier", "ending", "basis"],
            "« close » alone",
        )?;
        if held.is_none() {
            return Err(Refused::Tool(format!(
                "The shop does not price {country} apart: there is nothing to close."
            )));
        }
        return Ok(Draft {
            kind: KIND_MARKET.to_owned(),
            subject_id: country.clone(),
            values: [
                MARKET_CURRENCY,
                MARKET_MULTIPLIER,
                MARKET_ENDING,
                MARKET_BASIS,
            ]
            .into_iter()
            .map(|field| (field.to_owned(), String::new()))
            .collect(),
            reason,
            warnings: vec![format!(
                "Closes {}: its shoppers pay the shop's own price again, in the shop's currency.",
                country_name(&country)
            )],
            ..Draft::default()
        });
    }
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
    let mut values = vec![
        (MARKET_CURRENCY.to_owned(), currency),
        (MARKET_MULTIPLIER.to_owned(), multiplier),
        (MARKET_ENDING.to_owned(), ending),
    ];
    // What its imported products start from: left as it is when not said.
    if let Some(basis) = typed(&arguments["basis"]) {
        values.push((MARKET_BASIS.to_owned(), basis));
    }
    Ok(Draft {
        kind: KIND_MARKET.to_owned(),
        subject_id: country,
        values,
        reason,
        ..Draft::default()
    })
}

/// What the shop holds of its countries: the ones it prices apart, each
/// with its rule and what its imported products start from, and what a
/// sale costs it, usually and in the countries that say otherwise.
pub async fn settings(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    let catalog = timada_catalog::Command::new(caller.store.clone(), tenant_id);
    let markets = catalog.load_markets().await?;
    let cost_based = catalog.load_cost_based_markets().await?;
    let said = catalog.load_sale_costs().await?;
    let amount = |cents: Option<u64>| cents.map(format_amount);
    let share = |bps: Option<u32>| bps.map(|bps| format_amount(u64::from(bps)));
    let markets: Vec<Value> = markets
        .iter()
        .map(|market| {
            json!({
                "country": market.country,
                "name": country_name(&market.country),
                "currency": market.currency,
                "multiplier": multiplier_label(market.multiplier_bps),
                "ending": market.ending.as_str(),
                "basis": if cost_based.contains(&market.country) { BASIS_COST } else { BASIS_PRICE },
            })
        })
        .collect();
    let countries: Vec<Value> = said
        .countries
        .iter()
        .map(|(country, costs)| {
            json!({
                "country": country,
                "name": country_name(country),
                "shipping": amount(costs.shipping_cents),
                "import": amount(costs.import_cents),
                "import_share": share(costs.import_bps),
                "fee_percent": share(costs.payment_fee_bps),
                "fee_fixed": amount(costs.payment_fee_cents),
                "conversion": share(Some(costs.conversion_bps).filter(|bps| *bps > 0)),
            })
        })
        .collect();
    let usual = said.costs.as_ref().map(|costs| {
        json!({
            "currency": costs.currency,
            "shipping": format_amount(costs.shipping_cents),
            "import": format_amount(costs.import_cents),
            "import_share": format_amount(u64::from(costs.import_bps)),
            "fee_percent": format_amount(u64::from(costs.payment_fee_bps)),
            "fee_fixed": format_amount(costs.payment_fee_cents),
            "supplier_tax": format_amount(u64::from(costs.supplier_tax_bps)),
            "fixed": format_amount(costs.fixed_cents),
        })
    });
    Ok(json!({
        "markets": markets,
        "costs": { "usual": usual, "countries": countries },
        "note": "« markets » are the countries the shop prices apart: a price nobody typed there is the shop's price in « currency » × « multiplier », moved up to « ending »; « basis » is what the products linked to a supplier's item start from there, the shop's price or what the supplier asks delivered there (cost). Every other country pays the shop's own price. « costs » are what a sale costs the shop beyond the goods, in the currency of « usual »: a country says only what differs, null being the shop's usual; shares are percentages. But its border is one thing: a country with one of « import » and « import_share » has nothing of the other, and the shop's usual counts only where both are null. « supplier_tax » (what the supplier adds as tax on goods it ships from inside the country they go to, in place of the border) and « fixed » (the share of the shop's fixed costs a sale carries) are the same in every country. propose_pricing_rule with « country » changes a market or closes it, propose_country_costs a country's costs.",
    }))
}

/// The proposal that says what a sale to a country costs the shop where
/// that is not its usual: what is left out stays as the country has it,
/// and an empty value is the shop's usual again.
pub async fn costs_draft(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    let country = country_of(arguments)?;
    let values: Vec<(String, String)> = [
        ("shipping", COST_SHIPPING),
        ("import", COST_IMPORT),
        ("import_share", COST_IMPORT_SHARE),
        ("fee_percent", COST_FEE_PERCENT),
        ("fee_fixed", COST_FEE_FIXED),
        ("conversion", COST_CONVERSION),
    ]
    .into_iter()
    .filter(|(argument, _)| !arguments[*argument].is_null())
    .map(|(argument, field)| {
        (
            field.to_owned(),
            typed(&arguments[argument]).unwrap_or_default(),
        )
    })
    .collect();
    if values.is_empty() {
        return Err(Refused::Arguments(
            "Give at least one of « shipping », « import », « import_share », « fee_percent », « fee_fixed » and « conversion »."
                .to_owned(),
        ));
    }
    // A country says its costs beside the shop's usual, which come first.
    let said = timada_catalog::Command::new(caller.store.clone(), tenant_id)
        .load_sale_costs()
        .await?;
    if said.costs.is_none() {
        return Err(Refused::Tool(
            "The shop has not said what a sale usually costs it: a person says so on the dashboard, under Costs, before a country says what differs."
                .to_owned(),
        ));
    }
    Ok(Draft {
        kind: KIND_COUNTRY_COSTS.to_owned(),
        subject_id: country,
        values,
        reason,
        ..Draft::default()
    })
}

/// The proposal that types what a product, or one of its variants, costs
/// in a country the shop prices apart; an empty price leaves it to the
/// country's rule again. With « compare_at », or with it alone, the price
/// a reduction is shown against there. It says beside the change what the shop charges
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
        "« price », « compare_at » or both (and « variant_id » for a variant)",
    )?;
    let (price, compare_at) = (text(arguments, "price"), text(arguments, "compare_at"));
    if price.is_none() && compare_at.is_none() {
        return Err(Refused::Arguments(
            "Give « price »: what it costs there, as 39.90, or empty to leave it to the country's rule; or « compare_at », the price a reduction there is shown against."
                .to_owned(),
        ));
    }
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
    if !product
        .shop_amounts()
        .iter()
        .any(|thing| thing.variant_id.as_deref() == variant_id)
    {
        return Err(Refused::Arguments(
            if product.variants.is_empty() {
                "This product is sold as is: leave « variant_id » out."
            } else {
                "Give « variant_id »: one of the variants get_product lists, each priced on its own."
            }
            .to_owned(),
        ));
    }
    let mut values = Vec::new();
    let (mut facts, mut warnings) = (Vec::new(), Vec::new());
    if let Some(price) = price {
        let (said, marked) = Box::pin(said_there(
            caller, tenant_id, &product, market, variant_id, price,
        ))
        .await?;
        facts.extend(said);
        warnings.extend(marked);
        values.push((
            match variant_id {
                Some(variant_id) => variant_price_field(variant_id),
                None => FIELD_PRICE.to_owned(),
            },
            price.to_owned(),
        ));
    }
    if let Some(compare_at) = compare_at {
        values.push((
            match variant_id {
                Some(variant_id) => variant_compare_at_field(variant_id),
                None => FIELD_COMPARE_AT.to_owned(),
            },
            compare_at.to_owned(),
        ));
    }
    Ok(Draft {
        kind: KIND_COUNTRY_PRICE.to_owned(),
        subject_id: country_price_subject(&product.id, &country),
        values,
        reason,
        warnings,
        facts,
        ..Draft::default()
    })
}

/// What is said beside a price typed for a thing of `product` in the
/// country of `market`: what the shop charges and what the country's rule
/// gives, as facts, and what a sale at that price leaves there (#1114), a
/// fact, or a warning when it loses money. Without a source of rates, a
/// country paid in another currency is told nothing of what is left.
async fn said_there(
    caller: &Caller<'_>,
    tenant_id: &str,
    product: &ProductState,
    market: &Market,
    variant_id: Option<&str>,
    price: &str,
) -> Result<(Vec<(String, String)>, Vec<String>), Refused> {
    let catalog = timada_catalog::Command::new(caller.store.clone(), tenant_id);
    let country = market.country.as_str();
    let what = match variant_id {
        Some(variant_id) => format!(" of the variant {variant_id}"),
        None => String::new(),
    };
    let (mut facts, mut warnings) = (Vec::new(), Vec::new());
    if let (Some(currency), Some(thing)) = (
        product.currency(),
        product
            .shop_amounts()
            .iter()
            .find(|thing| thing.variant_id.as_deref() == variant_id),
    ) {
        facts.push((
            format!("Shop's price{what}"),
            format_money(thing.amount_cents, currency),
        ));
    }
    let there = catalog.load_market_price(&product.id, market).await?;
    if let Some(worked) = there.as_ref().and_then(|there| {
        there
            .worked
            .iter()
            .find(|amount| amount.variant_id.as_deref() == variant_id)
    }) {
        facts.push((
            format!("Price there{what} by the country's rule"),
            format_money(worked.amount_cents, &market.currency),
        ));
    }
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
                    "Below break-even in {country}: at {there}, a sale{what} loses {left} once its cost, the VAT of a sale there, sending it and the payment fee are taken off."
                ));
            } else {
                facts.push((format!("What a sale{what} leaves there at {there}"), left));
            }
        }
    }
    Ok((facts, warnings))
}

/// The prices typed for many products in one country the shop prices
/// apart, a proposal a product, all in one batch: what `changes` say of
/// each, a price (a variant's under its id), the one a reduction is shown
/// against, or both. A price at which a sale there loses money is
/// prepared but marked, as a single one is.
pub async fn prices_batch(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
    changes: &[Value],
    reason: &str,
) -> Result<Value, Refused> {
    let country = country_of(arguments)?;
    let markets = markets(caller, tenant_id).await?;
    let Some(market) = markets.iter().find(|market| market.country == country) else {
        return Err(Refused::Tool(format!(
            "The shop does not price {country} apart: its shoppers pay the shop's own price. propose_pricing_rule with « country » prepares pricing it apart."
        )));
    };
    let catalog = timada_catalog::Command::new(caller.store.clone(), tenant_id);
    let mut drafted: Vec<Drafted> = Vec::new();
    for asked in asked_of(changes, true)? {
        if let Some(why) = asked.left_out {
            drafted.push((asked.product_id, Err(why.to_owned())));
            continue;
        }
        let Some(product) = catalog
            .load_product(&asked.product_id)
            .await?
            .filter(|product| !product.is_archived() && !product.is_deleted())
        else {
            drafted.push((
                asked.product_id,
                Err("no such product in this shop".to_owned()),
            ));
            continue;
        };
        let (mut facts, mut warnings) = (Vec::new(), Vec::new());
        for (field, value) in &asked.values {
            let variant_id = priced_variant(field);
            if variant_id.is_none() && field != FIELD_PRICE {
                continue;
            }
            // A proposal says so many facts and marks: the first things'.
            let (said, marked) = Box::pin(said_there(
                caller, tenant_id, &product, market, variant_id, value,
            ))
            .await?;
            facts.extend(said);
            warnings.extend(marked);
        }
        facts.truncate(timada_proposals::MAX_FACTS);
        warnings.truncate(timada_proposals::MAX_WARNINGS);
        let draft = Draft {
            kind: KIND_COUNTRY_PRICE.to_owned(),
            subject_id: country_price_subject(&product.id, &country),
            values: asked.values,
            reason: reason.to_owned(),
            warnings,
            facts,
            ..Draft::default()
        };
        drafted.push((asked.product_id, Ok(draft)));
    }
    Box::pin(prepare_batch(caller, tenant_id, drafted)).await
}
