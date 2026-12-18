//! A search of the supplier, from an agent (#804): the search a member
//! makes on the shop's AliExpress page, with its filters, read with the
//! company's account. Each result says where it stands in the shop, so an
//! agent proposes importing what the shop does not sell yet.
//!
//! A page is a call of the searches' lane of the app's day, and so is each
//! delivery read: an agent draws on what the members' own searches draw
//! on, and is told when to come back once it is spent.

use serde_json::{Value, json};
use timada_aliexpress::{SEARCH_PAGE_SIZE, SearchQuery, SearchSort, parse_amount};
use timada_core::format_amount;
use timada_tenancy::TenantState;

use super::tools::text;
use super::{Caller, Refused};
use crate::aliexpress::search::{Delivered, Filters, Held};

/// The longest keyword a search takes.
const MAX_KEYWORD: usize = 200;

/// The text argument `name`, trimmed; `None` when left out or empty.
fn given<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    text(arguments, name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// The whole number `name`, from 1; `None` when left out.
fn count(arguments: &Value, name: &str, at_most: u64) -> Result<Option<u64>, Refused> {
    match &arguments[name] {
        Value::Null => Ok(None),
        Value::Number(number) => number
            .as_u64()
            .filter(|count| (1..=at_most).contains(count))
            .map(Some)
            .ok_or_else(|| Refused::Arguments(format!("« {name} » is 1 to {at_most}."))),
        _ => Err(Refused::Arguments(format!("« {name} » is a number."))),
    }
}

/// The amount `name` (`12.50`), in minor units; `None` when left out.
fn price(arguments: &Value, name: &str) -> Result<Option<u64>, Refused> {
    match &arguments[name] {
        Value::Null => Ok(None),
        Value::String(typed) => parse_amount(typed).map(Some).ok_or_else(|| {
            Refused::Arguments(format!(
                "« {name} » is an amount, as 12.50: not « {typed} »."
            ))
        }),
        _ => Err(Refused::Arguments(format!(
            "« {name} » is an amount as text, as 12.50."
        ))),
    }
}

/// The country a call reads for in place of the one the shop buys for,
/// by its two letters; `None` when left out.
fn ships_to(arguments: &Value) -> Result<Option<String>, Refused> {
    match given(arguments, "ships_to") {
        None => Ok(None),
        Some(country) if country.len() == 2 && country.bytes().all(|b| b.is_ascii_alphabetic()) => {
            Ok(Some(country.to_ascii_uppercase()))
        }
        Some(country) => Err(Refused::Arguments(format!(
            "« ships_to » is a country's two letters, as BE: not « {country} »."
        ))),
    }
}

/// What the call asks of the page read.
fn filters(arguments: &Value) -> Result<Filters, Refused> {
    let (min_price_cents, max_price_cents) = (
        price(arguments, "min_price")?,
        price(arguments, "max_price")?,
    );
    if let (Some(min), Some(max)) = (min_price_cents, max_price_cents)
        && min > max
    {
        return Err(Refused::Arguments(
            "« min_price » is above « max_price ».".to_owned(),
        ));
    }
    let min_rating_tenths = match &arguments["min_rating"] {
        Value::Null => None,
        Value::String(typed) => Some(
            parse_amount(typed)
                .and_then(|hundredths| u16::try_from(hundredths / 10).ok())
                .filter(|tenths| (1..=50).contains(tenths))
                .ok_or_else(|| {
                    Refused::Arguments(format!(
                        "« min_rating » is stars, 0.1 to 5.0, as 4.5: not « {typed} »."
                    ))
                })?,
        ),
        _ => {
            return Err(Refused::Arguments(
                "« min_rating » is stars as text, as 4.5.".to_owned(),
            ));
        }
    };
    let ships_from = match given(arguments, "ships_from") {
        None => None,
        Some(country) if country.len() == 2 && country.bytes().all(|b| b.is_ascii_alphabetic()) => {
            Some(country.to_ascii_uppercase())
        }
        Some(country) => {
            return Err(Refused::Arguments(format!(
                "« ships_from » is a country's two letters, as CN: not « {country} »."
            )));
        }
    };
    Ok(Filters {
        min_price_cents,
        max_price_cents,
        min_rating_tenths,
        within_days: count(arguments, "within_days", u64::from(u16::MAX))?.map(|days| days as u16),
        ships_from,
        no_border: match &arguments["no_border"] {
            Value::Null => false,
            Value::Bool(asked) => *asked,
            _ => {
                return Err(Refused::Arguments(
                    "« no_border » is true or false.".to_owned(),
                ));
            }
        },
    })
}

/// The search the call asks of AliExpress.
fn query(arguments: &Value) -> Result<SearchQuery, Refused> {
    let keyword = given(arguments, "keyword").unwrap_or_default();
    if keyword.chars().count() > MAX_KEYWORD {
        return Err(Refused::Arguments(format!(
            "« keyword » is {MAX_KEYWORD} characters at most."
        )));
    }
    let category_id = match given(arguments, "ae_category") {
        None => None,
        Some(id) if id.bytes().all(|b| b.is_ascii_digit()) => Some(id.to_owned()),
        Some(id) => {
            return Err(Refused::Arguments(format!(
                "« ae_category » is one of AliExpress's categories, by its number as a result gives it: not « {id} »."
            )));
        }
    };
    if keyword.is_empty() && category_id.is_none() {
        return Err(Refused::Arguments("Give « keyword ».".to_owned()));
    }
    let sort = match given(arguments, "sort") {
        None => SearchSort::Relevance,
        Some("orders") => SearchSort::Orders,
        Some(sort) => {
            return Err(Refused::Arguments(format!(
                "« sort » is « orders », or left out for AliExpress's own order: not « {sort} »."
            )));
        }
    };
    Ok(SearchQuery {
        keyword: keyword.to_owned(),
        category_id,
        sort,
        page: count(arguments, "page", u64::from(u32::MAX))?.map_or(1, |page| page as u32),
    })
}

/// What delivering a result takes, as the agent reads it.
fn delivery(read: Option<&Delivered>) -> Value {
    match read {
        None => json!({ "read": false }),
        Some(Delivered::Nowhere) => json!({ "read": true, "offered": false }),
        Some(Delivered::Offered {
            fee_cents,
            days,
            ships_from,
        }) => json!({
            "read": true,
            "offered": true,
            "fee": format_amount(*fee_cents),
            "days_min": days.map(|days| days.min),
            "days_max": days.map(|days| days.max),
            "ships_from": ships_from,
        }),
    }
}

/// `4.7` for 47 tenths.
fn tenths(value: u16) -> String {
    format!("{}.{}", value / 10, value % 10)
}

/// Answers a page of what AliExpress finds, narrowed by the call's
/// filters, each result with where it stands in the shop.
pub async fn search(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let Some(aliexpress) = caller.deps.aliexpress else {
        return Err(Refused::Tool(
            "AliExpress is not set up on this platform.".to_owned(),
        ));
    };
    let search = query(arguments)?;
    let filters = filters(arguments)?;
    let read_delivery = match &arguments["delivery"] {
        Value::Null => false,
        Value::Bool(asked) => *asked,
        _ => {
            return Err(Refused::Arguments(
                "« delivery » is true or false.".to_owned(),
            ));
        }
    } || filters.asks_delivery();
    let elsewhere = ships_to(arguments)?;
    let searcher = aliexpress
        .searcher_for(caller.store, shop, elsewhere.as_deref())
        .await?
        .map_err(|why| Refused::Tool(why.message()))?;
    let listed = searcher
        .listed(&search, &filters, read_delivery)
        .await
        .map_err(|why| Refused::Tool(why.message()))?;

    let links = timada_aliexpress::Command::new(caller.store.clone(), shop.id.as_str());
    let mut results = Vec::with_capacity(listed.rows.len());
    let mut unread = 0;
    for (result, delivered) in &listed.rows {
        let held = Held::of(&links, &result.product_id).await?;
        let mut row = json!({
            "ae_product_id": result.product_id,
            "title": result.title,
            "address": format!("https://www.aliexpress.com/item/{}.html", result.product_id),
            "picture": result.picture,
            "price": result.price_cents.map(format_amount),
            "orders": (!result.orders.is_empty()).then_some(&result.orders),
            "rating": result.rating_tenths.map(tenths),
            "good_reviews_percent": result.praise_tenths.map(tenths),
            "ae_category": result.own_category(),
            "in_shop": held.as_str(),
        });
        match &held {
            Held::Linked(Some(product_id)) => row["product_id"] = json!(product_id),
            // Why its last import made nothing: whether to ask again.
            Held::Failed(reason) => row["import_failed"] = json!(reason),
            _ => {}
        }
        if read_delivery {
            unread += usize::from(delivered.is_none());
            row["delivery"] = delivery(delivered.as_ref());
        }
        results.push(row);
    }
    let market = searcher.market();
    let mut note = format!(
        "AliExpress answers {SEARCH_PAGE_SIZE} results a page: the price, the rating and the delivery narrow the page read, so ask the next page for more. in_shop says « linked » for what the shop sells already, « importing » for what is on its way in, and « failed » for what was asked for and not imported, with why under import_failed; propose_import takes the ae_product_id of the others, a failed one included."
    );
    if unread > 0 {
        note.push_str(match listed.wait {
            Some(_) => {
                " Some deliveries were not read: the searches used their part of the day's calls to AliExpress for now, see wait_seconds."
            }
            None => {
                " Some deliveries were not read: AliExpress answers them one at a time, and a result may name no combination to ask about. The same call again reads the rest."
            }
        });
    }
    Ok(json!({
        "keyword": search.keyword,
        "ae_category": search.category_id,
        "sort": match search.sort {
            SearchSort::Relevance => "relevance",
            SearchSort::Orders => "orders",
        },
        "page": search.page,
        "pages": listed.total.div_ceil(u64::from(SEARCH_PAGE_SIZE)),
        "total": listed.total,
        "read": listed.read,
        "currency": market.currency.to_ascii_uppercase(),
        "ships_to": market.ship_to_country.to_ascii_uppercase(),
        // Read for another country than the shop buys for: what an import
        // would bring is still read for the shop's own.
        "ships_to_is_the_shops": elsewhere.is_none(),
        "results": results,
        "delivery_unread": read_delivery.then_some(unread),
        "wait_seconds": listed.wait,
        "note": note,
    }))
}

/// One item of AliExpress's, read by its number or address: what it is,
/// what each combination costs and would sell at, and what delivering it
/// costs and takes. It writes nothing and prepares nothing.
pub async fn item(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let Some(aliexpress) = caller.deps.aliexpress.filter(|app| app.enabled()) else {
        return Err(Refused::Tool(
            "AliExpress is not set up on this platform.".to_owned(),
        ));
    };
    let typed = super::tools::needed(arguments, "product")?;
    let Some(ae_product_id) = timada_aliexpress::parse_product_id(typed) else {
        return Err(Refused::Arguments(format!(
            "« product » is an AliExpress product number or address: not « {typed} »."
        )));
    };
    let elsewhere = ships_to(arguments)?;
    // Two calls of the products' lane of the day, as an import's read is.
    if let Err(until) = aliexpress.budget().take(
        crate::aliexpress::budget::Lane::Products,
        aliexpress.share(),
    ) {
        return Err(Refused::Tool(format!(
            "The day's calls to AliExpress leave no room now: read it again in {} s.",
            until.as_secs().max(1)
        )));
    }
    let quote = crate::aliexpress::proposed::quote_for(
        aliexpress,
        caller.store,
        shop,
        &ae_product_id,
        elsewhere.as_deref(),
    )
    .await?
    .map_err(|why| Refused::Tool(format!("Not read: {why}.")))?;
    let links = timada_aliexpress::Command::new(caller.store.clone(), shop.id.as_str());
    let held = Held::of(&links, &ae_product_id).await?;
    let item = &quote.item;
    let combinations: Vec<Value> = item
        .skus
        .iter()
        .map(|sku| {
            json!({
                "sku_id": sku.id,
                "values": sku.values.iter().map(|(option, value, picture)| json!({
                    "option": option,
                    "value": value,
                    "picture": picture,
                })).collect::<Vec<_>>(),
                // What the supplier charges for one, delivery aside.
                "supplier_price": sku.charged_cents.map(format_amount),
                "available": sku.available,
                // Delivered, with what the border adds where it is
                // counted in the cost.
                "cost_delivered": sku.imported.map(|(cost, _)| format_amount(cost)),
                "shop_price_by_its_rule": sku.imported.map(|(_, price)| format_amount(price)),
                // Unpriced, or in another currency than the shop buys in.
                "would_be_imported": sku.imported.is_some(),
            })
        })
        .collect();
    let mut answer = json!({
        "ae_product_id": ae_product_id,
        "address": format!("https://www.aliexpress.com/item/{ae_product_id}.html"),
        "title": quote.name,
        "currency": item.currency,
        "ships_to": item.ships_to,
        "ships_to_is_the_shops": elsewhere.is_none(),
        "ships_from": item.ships_from,
        "delivery": item.delivery.map(|(fee_cents, days)| json!({
            "fee": format_amount(fee_cents),
            "days_min": days.map(|days| days.min),
            "days_max": days.map(|days| days.max),
        })),
        "pictures": item.pictures,
        // As the supplier wrote them: an import brings them as the
        // product's facts.
        "attributes": item.properties.iter().map(|(name, value)| json!({
            "name": name,
            "value": value,
        })).collect::<Vec<_>>(),
        "combinations": combinations,
        "left_out_by_an_import": item.warnings,
        "says": quote.facts.iter()
            .filter(|(label, _)| label != crate::aliexpress::proposed::FACT_PICTURE)
            .map(|(label, value)| json!({ "label": label, "value": value }))
            .collect::<Vec<_>>(),
        "in_shop": held.as_str(),
        "note": "Read, nothing prepared: propose_import takes the number, with the category the draft goes in.",
    });
    match &held {
        Held::Linked(Some(product_id)) => answer["product_id"] = json!(product_id),
        Held::Failed(reason) => answer["import_failed"] = json!(reason),
        _ => {}
    }
    Ok(answer)
}
