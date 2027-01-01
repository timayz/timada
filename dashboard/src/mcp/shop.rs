//! What a shop says of itself, read and proposed: its pages, how it
//! ships and takes things back, and its name. The steps of the launch
//! path an agent could only describe, field by field, for a person to
//! type ([`crate::shop_setup`]).

use serde_json::{Value, json};
use timada_core::format_amount;
use timada_proposals::{
    FIELD_META_DESCRIPTION, FIELD_META_TITLE, FIELD_NAME, KIND_NEW_PAGE, KIND_NEW_SHIPPING_METHOD,
    KIND_PAGE, KIND_PRICING_RULE, KIND_RETURNS, KIND_SHOP_NAME, SUBJECT_SHOP,
};

use super::tools::{is_given, needed, text};
use super::{Caller, Refused};
use crate::proposals::Draft;
use crate::shop_setup::{
    PAGE_BODY, PAGE_SLUG, PAGE_TITLE, PAID_BY_BUYER, PAID_BY_SHOP, PRICING_RULE, RETURN_DAYS,
    RETURN_PAID_BY, SHIPPING_COUNTRIES, SHIPPING_CURRENCY, SHIPPING_FREE_ABOVE, SHIPPING_PRICE,
};

/// The shop's pages, by title.
pub async fn pages(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    let pages: Vec<Value> = timada_pages::pages_of_tenant(caller.db, tenant_id)
        .await?
        .iter()
        .map(|page| {
            json!({
                "id": page.id,
                "title": page.title,
                "slug": page.slug,
                "published": page.published,
            })
        })
        .collect();
    Ok(json!({ "pages": pages }))
}

/// One page, whole.
pub async fn page(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let page_id = needed(arguments, "page_id")?;
    let Some(page) = timada_pages::Command::new(caller.store.clone(), tenant_id)
        .load_page(page_id)
        .await?
    else {
        return Err(Refused::Tool("No such page.".to_owned()));
    };
    Ok(json!({
        "id": page.id,
        "title": page.title,
        "slug": page.slug,
        "published": page.published,
        // Markdown.
        "body": page.body,
        "meta_title": page.meta_title,
        "meta_description": page.meta_description,
        "pictures": page.images.len(),
    }))
}

/// The fields of `named` the arguments give, each under the field a
/// proposal keeps it in.
fn given(arguments: &Value, named: &[(&str, &str)]) -> Vec<(String, String)> {
    named
        .iter()
        .filter_map(|(argument, field)| {
            Some(((*field).to_owned(), text(arguments, argument)?.to_owned()))
        })
        .collect()
}

/// The proposal that writes a new page as a draft, or changes the one
/// `page_id` names.
pub fn page_draft(arguments: &Value) -> Result<Draft, Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    let draft = match text(arguments, "page_id").map(str::trim) {
        Some(page_id) if !page_id.is_empty() => {
            if is_given(arguments, "slug") {
                return Err(Refused::Arguments(
                    "« slug » is for a new page: a page that exists keeps its address.".to_owned(),
                ));
            }
            Draft {
                kind: KIND_PAGE.to_owned(),
                subject_id: page_id.to_owned(),
                values: given(
                    arguments,
                    &[
                        ("title", PAGE_TITLE),
                        ("body", PAGE_BODY),
                        ("meta_title", FIELD_META_TITLE),
                        ("meta_description", FIELD_META_DESCRIPTION),
                    ],
                ),
                reason,
                ..Draft::default()
            }
        }
        _ => {
            needed(arguments, "title")?;
            if is_given(arguments, "meta_title") || is_given(arguments, "meta_description") {
                return Err(Refused::Arguments(
                    "What search engines show is proposed once the page exists: give « page_id »."
                        .to_owned(),
                ));
            }
            Draft {
                kind: KIND_NEW_PAGE.to_owned(),
                values: given(
                    arguments,
                    &[
                        ("title", PAGE_TITLE),
                        ("body", PAGE_BODY),
                        ("slug", PAGE_SLUG),
                    ],
                ),
                reason,
                name: text(arguments, "title").map(|title| title.trim().to_owned()),
                ..Draft::default()
            }
        }
    };
    if draft.values.is_empty() {
        return Err(Refused::Arguments(
            "Give at least one field to change.".to_owned(),
        ));
    }
    Ok(draft)
}

/// How the shop ships and takes things back.
pub async fn shipping(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    let orders = timada_orders::Command::new(caller.store.clone(), tenant_id);
    let methods: Vec<Value> = orders
        .shipping_methods()
        .await?
        .iter()
        .map(|method| {
            json!({
                "id": method.id,
                "name": method.name,
                "price": format_amount(method.price_cents),
                "currency": method.currency,
                // None named: every country.
                "countries": method.countries,
                "free_above": method.free_above_cents.map(format_amount),
            })
        })
        .collect();
    let returns = orders.return_policy().await?.map(|terms| {
        json!({
            "days": terms.days,
            "paid_by": if terms.free { PAID_BY_SHOP } else { PAID_BY_BUYER },
        })
    });
    Ok(json!({
        "shipping_methods": methods,
        "return_terms": returns,
        "note": "No shipping method: shipping is included in the prices, and the launch path asks for one. No return terms: the shop states none as data, and the launch path asks for them.",
    }))
}

/// The proposal that adds a way to ship.
pub fn shipping_method_draft(arguments: &Value) -> Result<Draft, Refused> {
    let name = needed(arguments, "name")?.to_owned();
    needed(arguments, "currency")?;
    let mut values = given(
        arguments,
        &[
            ("name", FIELD_NAME),
            ("price", SHIPPING_PRICE),
            ("currency", SHIPPING_CURRENCY),
            ("countries", SHIPPING_COUNTRIES),
            ("free_above", SHIPPING_FREE_ABOVE),
        ],
    );
    // Free when no price is given: said, so the proposal reads 0.00.
    if !is_given(arguments, "price") {
        values.push((SHIPPING_PRICE.to_owned(), "0".to_owned()));
    }
    Ok(Draft {
        kind: KIND_NEW_SHIPPING_METHOD.to_owned(),
        values,
        reason: needed(arguments, "reason")?.to_owned(),
        name: Some(name),
        ..Draft::default()
    })
}

/// The proposal that states the shop's return terms.
pub fn return_terms_draft(arguments: &Value) -> Result<Draft, Refused> {
    let days = match &arguments["days"] {
        Value::Number(days) => days.to_string(),
        Value::String(days) => days.trim().to_owned(),
        _ => {
            return Err(Refused::Arguments(
                "Give « days »: how long a buyer has to send something back.".to_owned(),
            ));
        }
    };
    Ok(Draft {
        kind: KIND_RETURNS.to_owned(),
        subject_id: SUBJECT_SHOP.to_owned(),
        values: vec![
            (RETURN_DAYS.to_owned(), days),
            (
                RETURN_PAID_BY.to_owned(),
                needed(arguments, "paid_by")?.to_owned(),
            ),
        ],
        reason: needed(arguments, "reason")?.to_owned(),
        ..Draft::default()
    })
}

/// A number or a text an argument gives, as typed.
fn typed(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        _ => None,
    }
}

/// One rule of the arguments, as a line of the proposal's field says it
/// after its colon ([`crate::shop_setup::pricing_of_text`] reads it back
/// and refuses what is no rule).
fn rule_line(rule: &Value, of: &str) -> Result<String, Refused> {
    let Some(multiplier) = typed(&rule["multiplier"]) else {
        return Err(Refused::Arguments(format!(
            "{of} needs a « multiplier »: what the cost is multiplied by, as 2.5."
        )));
    };
    let mut line = format!("x{multiplier}");
    if let Some(plus) = typed(&rule["plus"]) {
        line.push_str(&format!(" +{plus}"));
    }
    if let Some(rounding) = typed(&rule["rounding"]) {
        line.push_str(&format!(" round {rounding}"));
    }
    Ok(line)
}

/// The proposal that changes how the shop prices what it imports: the
/// whole rule, as `supplier_settings` answers it.
pub fn pricing_rule_draft(arguments: &Value) -> Result<Draft, Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    if !arguments["above"].is_object() {
        return Err(Refused::Arguments(
            "Give « above »: the rule for every cost past the bands, or for every cost when there is no band."
                .to_owned(),
        ));
    }
    let mut lines = Vec::new();
    if is_given(arguments, "bands") {
        let Some(bands) = arguments["bands"].as_array() else {
            return Err(Refused::Arguments(
                "« bands » is a list, each entry with « up_to_cost » and its rule.".to_owned(),
            ));
        };
        for band in bands {
            let Some(up_to) = typed(&band["up_to_cost"]) else {
                return Err(Refused::Arguments(
                    "A band needs « up_to_cost »: the highest cost it prices, as 10.00.".to_owned(),
                ));
            };
            lines.push(format!("up to {up_to}: {}", rule_line(band, "A band")?));
        }
    }
    lines.push(format!(
        "above: {}",
        rule_line(&arguments["above"], "« above »")?
    ));
    Ok(Draft {
        kind: KIND_PRICING_RULE.to_owned(),
        subject_id: SUBJECT_SHOP.to_owned(),
        values: vec![(PRICING_RULE.to_owned(), lines.join("\n"))],
        reason,
        ..Draft::default()
    })
}

/// The proposal that renames the shop.
pub fn name_draft(arguments: &Value) -> Result<Draft, Refused> {
    Ok(Draft {
        kind: KIND_SHOP_NAME.to_owned(),
        subject_id: SUBJECT_SHOP.to_owned(),
        values: vec![(FIELD_NAME.to_owned(), needed(arguments, "name")?.to_owned())],
        reason: needed(arguments, "reason")?.to_owned(),
        ..Draft::default()
    })
}

/// What `name` and `domain` (the shop's own when `None`) are read as in
/// each of `countries` (the ones the shop has a path for when `None`): a
/// line a country, with what [`crate::naming`] found there.
pub async fn read_abroad(
    caller: &Caller<'_>,
    shop: &timada_tenancy::TenantState,
    name: Option<&str>,
    domain: Option<&str>,
    countries: Option<Vec<String>>,
) -> Result<Vec<Value>, Refused> {
    let tenant_id = shop.id.as_str();
    let countries = match countries {
        Some(countries) => countries,
        None => crate::launch_path::country::countries(caller.store, caller.db, tenant_id).await?,
    };
    let address = match domain {
        Some(domain) => Some(domain.to_owned()),
        None => {
            timada_orders::Command::new(caller.store.clone(), tenant_id)
                .storefront_address()
                .await?
        }
    };
    let main = timada_pages::Command::new(caller.store.clone(), tenant_id)
        .languages()
        .await?
        .map(|languages| languages.main)
        .unwrap_or_default();
    let name = name.unwrap_or(&shop.name);
    Ok(countries
        .iter()
        .map(|country| {
            json!({
                "country": country,
                "found": crate::naming::abroad(name, address.as_deref(), country, &main),
            })
        })
        .collect())
}

/// `check_shop_name`: the shop's name and its storefront's domain, or the
/// ones given to try, as other countries read them.
pub async fn name_abroad(
    caller: &Caller<'_>,
    shop: &timada_tenancy::TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let name = text(arguments, "name")
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let domain = text(arguments, "domain")
        .map(str::trim)
        .filter(|domain| !domain.is_empty());
    let countries = match &arguments["countries"] {
        Value::Null => None,
        Value::Array(list) => Some(
            list.iter()
                .map(|entry| {
                    entry
                        .as_str()
                        .and_then(timada_launch::normalize_country)
                        .ok_or_else(|| {
                            Refused::Arguments(
                                "« countries » is a list of countries, each by its two letters, as DE."
                                    .to_owned(),
                            )
                        })
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        _ => {
            return Err(Refused::Arguments(
                "« countries » is a list of countries, each by its two letters, as DE.".to_owned(),
            ));
        }
    };
    let listed = countries.is_some();
    let abroad = read_abroad(caller, shop, name, domain, countries).await?;
    let own_address = timada_orders::Command::new(caller.store.clone(), shop.id.as_str())
        .storefront_address()
        .await?;
    let read = name.unwrap_or(&shop.name);
    let host = domain
        .map(crate::naming::host_of)
        .or(own_address.as_deref().map(crate::naming::host_of))
        .filter(|host| !host.is_empty());
    Ok(json!({
        "name": read,
        "domain": host,
        // Whatever country reads it.
        "tied": crate::naming::tied(read),
        "countries": abroad,
        "note": if abroad.is_empty() && !listed {
            "The shop has no path for another country yet: give « countries » to read the name in."
        } else {
            "Read from fixed lists of words, countries and endings: an empty « found » says nothing here ties the name there, not that it reads well. What is found is advice."
        },
    }))
}

/// What the storefront is read in and what it tells the crawlers of AI
/// companies: the two choices `propose_language` and `propose_crawlers`
/// prepare a change of.
pub async fn storefront(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    let pages = timada_pages::Command::new(caller.store.clone(), tenant_id);
    let languages = pages.languages().await?;
    let crawlers = pages.crawlers().await?;
    Ok(json!({
        "languages": languages.map(|languages| json!({
            "main": languages.main,
            "others": languages.others,
            "worded_for_a_country": languages.countries,
        })),
        "ai_crawlers": {
            "search_engines": crate::shop_setup::CRAWLERS_WELCOME,
            "assistants": crate::shop_setup::CRAWLERS_WELCOME,
            "training": if crawlers.training_refused {
                crate::shop_setup::CRAWLERS_KEPT_OUT
            } else {
                crate::shop_setup::CRAWLERS_WELCOME
            },
        },
        "note": "« languages » is null while the shop has said none: a person picks the main one on the dashboard first. « main » is what its things are written in, « others » what they are translated into, « worded_for_a_country » the wordings one country reads (en-gb): each says only what that country says differently, and reads its language for the rest. Search engines and the crawlers an AI assistant sends to answer its user are always welcome; « training » is the shop's choice for the crawlers that gather pages to train models.",
    }))
}

/// The proposal of what the shop tells the crawlers that train AI models.
pub fn crawlers_draft(arguments: &Value) -> Result<Draft, Refused> {
    Ok(Draft {
        kind: timada_proposals::KIND_CRAWLERS.to_owned(),
        subject_id: SUBJECT_SHOP.to_owned(),
        values: vec![(
            crate::shop_setup::CRAWLERS_TRAINING.to_owned(),
            needed(arguments, "training")?.to_owned(),
        )],
        reason: needed(arguments, "reason")?.to_owned(),
        ..Draft::default()
    })
}

/// The proposal that opens one more language on the storefront, or one
/// worded for a country (`en-gb`).
pub async fn language_draft(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    let Ok(code) = timada_pages::normalize_wording(needed(arguments, "language")?) else {
        return Err(Refused::Arguments(
            "« language » is a language's two letters, as de, or one worded for a country, as en-gb."
                .to_owned(),
        ));
    };
    let Some(languages) = timada_pages::Command::new(caller.store.clone(), tenant_id)
        .languages()
        .await?
    else {
        return Err(Refused::Tool(
            "The shop has not said its languages yet: a person picks the main one on the dashboard, under Languages, before another is opened."
                .to_owned(),
        ));
    };
    if languages.main == code {
        return Err(Refused::Tool(format!(
            "« {code} » is the shop's main language: its things are written in it already."
        )));
    }
    let mut facts = vec![(
        "Language".to_owned(),
        timada_core::languages::wording_name(&code),
    )];
    // What a country's wording reads where it says nothing itself.
    if let Some(language) = timada_core::languages::fallback_of(&code) {
        facts.push((
            "Reads, where it says nothing of its own".to_owned(),
            if languages.main == language || languages.others.iter().any(|other| other == language)
            {
                timada_core::languages::wording_name(language)
            } else {
                format!(
                    "{} once it is worded, the main language before",
                    timada_core::languages::wording_name(language)
                )
            },
        ));
    }
    Ok(Draft {
        kind: timada_proposals::KIND_LANGUAGE.to_owned(),
        subject_id: code,
        values: vec![(
            crate::shop_setup::LANGUAGE_SHOWN.to_owned(),
            timada_proposals::YES.to_owned(),
        )],
        reason,
        facts,
        ..Draft::default()
    })
}
