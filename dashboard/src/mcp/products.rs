//! What the shop holds of its products, read whole: `get_product` answers
//! everything a person sees on the product's page that says what the thing
//! is (its facts, its options and which variant takes which value, its
//! pictures, what each thing costs the shop), and `list_products` walks
//! the catalog a page at a time, with what each product lacks when asked.
//!
//! The list comes from the read model, which keeps no text beyond the
//! name. What a product lacks is therefore read from its own stream, a
//! bounded number of products a call ([`SCANNED`]): a call that asks for
//! the products missing something answers with those it found among the
//! ones it read and with where to go on from.

use serde_json::{Value, json};
use timada_catalog::{ProductFilter, ProductState, ProductStatus, ProductVariant};
use timada_core::format_amount;
use timada_core::page::{Cursor, PageFrom};
use timada_core::picture::Rendition;
use timada_tenancy::TenantState;

use super::tools::{is_given, needed, text};
use super::{Caller, Refused};
use crate::proposals::Costing;

/// How many products a page of the list holds at most.
const LISTED: usize = 100;
/// How many products one call reads from their streams at most, when it
/// is asked what they lack.
const SCANNED: usize = 300;
/// How much of a description the list says.
const EXCERPT: usize = 300;

/// What a product may lack, as `missing` names it.
const LACKS: [&str; 6] = [
    "description",
    "meta_title",
    "meta_description",
    "category",
    "picture",
    "attributes",
];

/// What `missing` names for a product still going by the title its
/// supplier gave it: imported, and never renamed since. Not among
/// [`LACKS`]: whether a product was imported is read beside its stream.
const OWN_NAME: &str = "own_name";

/// Whether `product` lacks `what`.
fn lacks(product: &ProductState, what: &str) -> bool {
    match what {
        "description" => product.description.trim().is_empty(),
        "meta_title" => product.meta_title.is_empty(),
        "meta_description" => product.meta_description.is_empty(),
        "category" => product.categories.is_empty(),
        "picture" => product.images.is_empty(),
        "attributes" => product.attributes.is_empty(),
        _ => false,
    }
}

fn amount(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    format!("{sign}{}", format_amount(cents.unsigned_abs()))
}

/// What the list says of a product beyond its row, from its stream.
fn details(product: &ProductState) -> Value {
    let description = product.description.trim();
    let excerpt: String = description.chars().take(EXCERPT).collect();
    json!({
        "description": excerpt,
        "description_chars": description.chars().count(),
        "meta_title": product.meta_title,
        "meta_description": product.meta_description,
        "category_ids": product.categories,
        "pictures": product.images.len(),
        "attributes": product.attributes.len(),
        "written_by_a_machine": { "name": product.ai_title, "description": product.ai_description },
        // Whether its name changed since it was created: an imported
        // product that was never renamed goes by its supplier's title.
        "renamed": product.renamed,
        "lacks": LACKS.iter().filter(|what| lacks(product, what)).collect::<Vec<_>>(),
    })
}

/// A page of the shop's products, the most recently changed first.
pub async fn list(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let status = match text(arguments, "status") {
        None => None,
        Some(status) => Some(ProductStatus::parse(status).ok_or_else(|| {
            Refused::Arguments("« status » is draft, published or archived.".to_owned())
        })?),
    };
    let missing = match text(arguments, "missing") {
        None => None,
        Some(what) if LACKS.contains(&what) || what == OWN_NAME => Some(what),
        Some(_) => {
            return Err(Refused::Arguments(format!(
                "« missing » is one of: {}, {OWN_NAME}.",
                LACKS.join(", ")
            )));
        }
    };
    let detailed = arguments["details"].as_bool().unwrap_or(false) || missing.is_some();
    let mut cursor = match text(arguments, "cursor") {
        None => None,
        Some(given) => Some(Cursor::parse(given).ok_or_else(|| {
            Refused::Arguments("« cursor » is what an earlier answer gave.".to_owned())
        })?),
    };
    let filter = ProductFilter::default()
        .search(text(arguments, "search"))
        .category(text(arguments, "category_id"))
        .status(status);
    let catalog = timada_catalog::Command::new(caller.store.clone(), tenant_id);
    let mut products: Vec<Value> = Vec::new();
    let mut read = 0;
    // Where the next call goes on from; `None` once the list is read.
    let mut next: Option<Cursor>;
    'pages: loop {
        let from = cursor.as_ref().map_or(PageFrom::First, PageFrom::Older);
        let page =
            timada_catalog::products_of_tenant(caller.db, tenant_id, &filter, from, LISTED as i64)
                .await?;
        next = page.older.clone();
        let rows = page.rows.len();
        for (at, row) in page.rows.iter().enumerate() {
            let mut listed = json!({
                "id": row.id,
                "name": row.name,
                "slug": row.slug,
                "status": row.status,
                "price_from": row.min_amount_cents.map(amount),
                "price_to": row.max_amount_cents.map(amount),
                "currency": row.currency,
                "variants": row.variant_count,
            });
            if detailed {
                read += 1;
                // Gone since the read model listed it: not a product to
                // work on.
                let Some(product) = catalog.load_product(&row.id).await? else {
                    continue;
                };
                let kept = match missing {
                    // Only what an import filled has a supplier's title.
                    Some(OWN_NAME) => {
                        !product.renamed
                            && timada_aliexpress::link_of_product(caller.db, tenant_id, &row.id)
                                .await?
                                .is_some()
                    }
                    Some(what) => lacks(&product, what),
                    None => true,
                };
                if !kept {
                    continue;
                }
                listed
                    .as_object_mut()
                    .expect("an object")
                    .extend(details(&product).as_object().expect("an object").clone());
            }
            products.push(listed);
            // Enough for one answer, or for one call: the next one goes on
            // from this very row.
            let stops = products.len() >= LISTED || read >= SCANNED;
            if stops && (at + 1 < rows || next.is_some()) {
                next = Some(Cursor {
                    at: row.updated_at,
                    id: row.id.clone(),
                });
                break 'pages;
            }
        }
        // Only a call that leaves products out reads on by itself.
        match (&next, missing) {
            (Some(older), Some(_)) if read < SCANNED => cursor = Some(older.clone()),
            _ => break,
        }
    }
    let mut answer = json!({
        "products": products,
        "more": next.is_some(),
        "cursor": next.as_ref().map(Cursor::param),
    });
    if let Some(what) = missing {
        answer["read"] = json!(read);
        let lacking = match what {
            OWN_NAME => "still going by their supplier's title".to_owned(),
            what => format!("without {what}"),
        };
        answer["note"] = json!(format!(
            "The products {lacking} among the {read} read. {}",
            if next.is_some() {
                "There are more to read: call again with the cursor."
            } else {
                "That is the whole list."
            }
        ));
    }
    Ok(answer)
}

/// One variant as the shop holds it.
fn variant(
    product: &ProductState,
    variant: &ProductVariant,
    cost: Option<u64>,
    on_hand: Option<u32>,
) -> Value {
    let selections: Vec<Value> = variant
        .selections
        .iter()
        .map(|selection| {
            let option = product.option(&selection.option_id);
            json!({
                "option": option.map_or(selection.option_id.as_str(), |option| option.name.as_str()),
                "value": selection.value,
            })
        })
        .collect();
    json!({
        "id": variant.id,
        "price": format_amount(variant.price.amount_cents),
        "selections": selections,
        // What a shopper reads for it.
        "label": product.variant_label(variant),
        "sku": variant.sku,
        "picture_id": variant.image_id,
        // Off sale while an option the merchant hid takes another value.
        "on_sale": product.sells(variant),
        "cost": cost.map(format_amount),
        "in_stock": on_hand.is_none_or(|on_hand| on_hand > 0),
        "on_hand": on_hand,
    })
}

/// One product, whole.
pub async fn get(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let (store, db, tenant_id) = (caller.store, caller.db, shop.id.as_str());
    let product_id = needed(arguments, "product_id")?;
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let Some(product) = catalog.load_product(product_id).await? else {
        return Err(Refused::Tool("No such product.".to_owned()));
    };
    let costs = catalog.load_product_costs(product_id).await?;
    let vat = crate::margins::PriceVat::of(store, shop).await?;
    let margin_of = |margin: Option<&timada_catalog::Margin>| match margin {
        Some(margin) => json!({
            "margin": amount(margin.margin_cents()),
            "break_even_return_on_ad_spend": margin
                .break_even_roas()
                .map(|even| even as f64 / 100.0),
        }),
        None => json!({ "margin": null, "note": "Its cost is not known." }),
    };
    // What each thing on sale leaves, from the feed's own row; for a
    // product the feed does not carry (a draft), worked out the same way
    // from its price as it stands.
    // Whether a supplier's item fills it: where its goods leave from, which
    // a company with the Import One-Stop Shop taxes apart, hangs on it.
    let supplied =
        crate::margins::is_supplied(db, tenant_id, vat.profile.ioss_registered, product_id).await?;
    let margins: Vec<Value> = match timada_catalog::feed_product(db, tenant_id, product_id).await? {
        Some(mut row) => {
            let shop_costs = timada_catalog::load_sale_costs(store, tenant_id).await?;
            // The row carries no cost: what the shop pays is the store's.
            row.costs = costs.clone();
            row.supplied = supplied;
            timada_catalog::item_margins(&row, &vat.in_prices(), shop_costs.costs.as_ref())
                .iter()
                .map(|margin| margin_of(margin.as_ref()))
                .collect()
        }
        None => match Costing::of(store, tenant_id, product_id).await? {
            Some(costing) if product.variants.is_empty() => product
                .price
                .iter()
                .map(|price| margin_of(costing.margin(None, price.amount_cents).as_ref()))
                .collect(),
            Some(costing) => product
                .sold_variants()
                .map(|variant| {
                    margin_of(
                        costing
                            .margin(Some(&variant.id), variant.price.amount_cents)
                            .as_ref(),
                    )
                })
                .collect(),
            None => Vec::new(),
        },
    };
    let by_country =
        margins_by_country(caller, shop, &catalog, &product, &costs, vat, supplied).await?;
    let mut variants = Vec::with_capacity(product.variants.len());
    for held in &product.variants {
        let on_hand = timada_catalog::on_hand(db, tenant_id, product_id, Some(&held.id)).await?;
        variants.push(variant(
            &product,
            held,
            costs.cost_of(Some(&held.id)),
            on_hand,
        ));
    }
    let own_stock = match product.variants.is_empty() {
        true => timada_catalog::on_hand(db, tenant_id, product_id, None).await?,
        false => None,
    };
    let images: Vec<Value> = product
        .images
        .iter()
        .map(|image| {
            json!({
                "id": image.id,
                // Where anyone can load it from; absent on a node that
                // was given no place for pictures.
                "url": caller.deps.media.map(|media| media.url(tenant_id, &image.id, Rendition::Page)),
                "alt": image.alt,
                "width": image.picture.width,
                "height": image.picture.height,
            })
        })
        .collect();
    let supplier = timada_aliexpress::link_of_product(db, tenant_id, product_id)
        .await?
        .map(|link| {
            json!({
                "aliexpress_item": link.ae_product_id,
                "address": format!("https://www.aliexpress.com/item/{}.html", link.ae_product_id),
                "no_longer_sold_there": link.offline,
                "priced_by_its_own_rule": link.own_pricing,
            })
        });
    Ok(json!({
        "id": product.id,
        "name": product.name,
        "slug": product.slug,
        "status": product.status.as_str(),
        "description": product.description,
        "meta_title": product.meta_title,
        "meta_description": product.meta_description,
        "written_by_a_machine": { "name": product.ai_title, "description": product.ai_description },
        "brand": product.brand,
        "category_ids": product.categories,
        "main_category_id": product.main_category,
        "price": product.price.as_ref().map(|price| format_amount(price.amount_cents)),
        "currency": product.currency(),
        // What the shop pays for one of a product sold as is.
        "cost": costs.cost_of(None).map(format_amount),
        "in_stock": product.variants.is_empty().then(|| own_stock.is_none_or(|on_hand| on_hand > 0)),
        "on_hand": own_stock,
        // The facts of its table, in the order the page shows them.
        "attributes": product.attributes.iter().map(|attribute| json!({
            "name": attribute.name,
            "value": attribute.value,
        })).collect::<Vec<_>>(),
        // The ways it varies; a variant takes one value of each.
        "options": product.options.iter().map(|option| json!({
            "name": option.name,
            "values": option.values,
            "shown_as": option.label,
            // Hidden from shoppers at this one value.
            "fixed_at": option.fixed_value,
        })).collect::<Vec<_>>(),
        "variants": variants,
        "images": images,
        "supplier": supplier,
        "kept_out_of_ads": product.out_of_ads,
        // One country at a time: that country's feeds alone mark it.
        "kept_out_of_ads_in": catalog.load_ads_countries(product_id).await?,
        // In the order of what it sells: itself, or its variants on sale.
        "margins": margins,
        // The countries read apart: those the shop prices apart and those
        // that said what a sale there costs.
        "margins_by_country": by_country,
        "margins_read_for": if vat.uk_only() {
            "A sale to Great Britain, the only place the shop's shipping methods deliver to, in a parcel worth 135 £ or less: the United Kingdom's VAT taken out of the price."
        } else if vat.exports_only() {
            "A sale outside the EU, the only kind the shop's shipping methods take: no VAT in the price."
        } else if vat.home_among_exports() {
            "A sale at home, VAT taken out of the price. The shop also ships outside the EU, where a sale carries no VAT and leaves more."
        } else {
            "A sale at home."
        },
    }))
}

/// What each thing the product sells leaves in each country read apart:
/// at the price a shopper there pays, less the VAT of a sale there and
/// what a sale there costs, in the product's own currency (a price paid in
/// another is read at the day's reference rate).
async fn margins_by_country(
    caller: &Caller<'_>,
    shop: &TenantState,
    catalog: &timada_catalog::Command<crate::cluster::Executor>,
    product: &ProductState,
    costs: &timada_catalog::ProductCosts,
    vat: crate::margins::PriceVat,
    supplied: bool,
) -> Result<Vec<Value>, Refused> {
    let Some(own_currency) = product.currency().map(str::to_owned) else {
        return Ok(Vec::new());
    };
    let sale_costs = timada_catalog::load_sale_costs(caller.store, &shop.id).await?;
    let markets = catalog.load_markets().await?;
    if markets.is_empty() && sale_costs.countries.is_empty() {
        return Ok(Vec::new());
    }
    // Without a source of rates, a country paid in another currency says
    // so and tells no margin.
    let no_rates = timada_invoicing::rates::RateTable::default();
    let rates = caller.deps.rates.unwrap_or(&no_rates);
    let day = timada_core::civil::format_date(crate::auth::now());
    let sales =
        crate::margins::sales_by_country(rates, &sale_costs, &markets, &own_currency, &day).await;
    let mut countries = Vec::with_capacity(sales.len());
    for sale in &sales {
        let held = match markets.iter().find(|market| market.country == sale.country) {
            Some(market) => catalog.load_market_price(&product.id, market).await?,
            None => None,
        };
        // What its supplier asks for it delivered there, where a read said.
        let there = catalog
            .load_supplier_costs(&product.id, &sale.country)
            .await?;
        let costs = there
            .as_ref()
            .map_or_else(|| costs.clone(), |there| costs.in_country(there));
        // The VAT of a sale there: goods sent from outside the EU carry
        // their own, by what each thing is worth.
        let outside = costs.leaves_from_outside(supplied);
        let vat_of = |price: u64| {
            vat.rate_of_in(
                &sale.country,
                product.tax_category(),
                outside,
                price,
                &sale.currency,
            )
        };
        let vat_bps = vat_of(0);
        let item = |variant_id: Option<&str>| {
            let price = if sale.priced_apart {
                held.as_ref()
                    .and_then(|held| held.amount_of(variant_id))
                    .map(|amount| amount.amount_cents)
            } else {
                product.amount_of(variant_id)
            };
            let margin = price.and_then(|price| {
                sale.margin(
                    price,
                    &own_currency,
                    vat_of(price),
                    costs.unit_costs(variant_id),
                )
            });
            json!({
                "variant_id": variant_id,
                "price": price.map(format_amount),
                // Its own when it is not the country's: goods sent from
                // outside the EU worth more than 150 € without VAT carry
                // none, taxed when they are imported.
                "vat_percent": price
                    .map(vat_of)
                    .filter(|own| *own != vat_bps)
                    .map(|own| f64::from(own) / 100.0),
                "margin": margin.map(|margin| amount(margin.margin_cents())),
                "break_even_return_on_ad_spend": margin
                    .and_then(|margin| margin.break_even_roas())
                    .map(|even| even as f64 / 100.0),
            })
        };
        let items: Vec<Value> = if product.variants.is_empty() {
            vec![item(None)]
        } else {
            product
                .sold_variants()
                .map(|variant| item(Some(&variant.id)))
                .collect()
        };
        let (rate, rate_day) = match &sale.turned {
            crate::margins::Turned::At { micros, day } => {
                (Some(*micros as f64 / 1_000_000.0), Some(day.clone()))
            }
            _ => (None, None),
        };
        countries.push(json!({
            "country": sale.country,
            "priced_apart": sale.priced_apart,
            // What `price` is in; `margin` is in the product's own.
            "paid_in": sale.currency,
            "margin_in": own_currency,
            // What one unit paid there is worth in the product's currency.
            "rate": rate,
            "rate_day": rate_day,
            "no_rate": sale.turned == crate::margins::Turned::NoRate,
            "vat_percent": f64::from(vat_bps) / 100.0,
            // Whether the cost counted is what the supplier asks for the
            // product delivered to that country.
            "supplier_cost_there": there.is_some(),
            "items": items,
        }));
    }
    Ok(countries)
}

/// What the shop buys for at the supplier and how it prices what it
/// imports.
pub fn supplier_settings(shop: &TenantState) -> Value {
    let settings = shop.aliexpress.as_ref();
    let currency = settings.map_or("EUR", |settings| settings.currency.as_str());
    let rule = |rule: &timada_tenancy::PricingRule| {
        json!({
            "multiplier": f64::from(rule.multiplier_bps) / 10_000.0,
            "plus": format_amount(rule.plus_cents),
            "rounding": rule.rounding.as_str(),
        })
    };
    let pricing = shop.aliexpress_pricing.as_ref();
    json!({
        "buys_for": settings.map(|settings| json!({
            "country": settings.ship_to_country,
            "currency": settings.currency,
            "language": settings.language,
        })),
        "pricing_rule": {
            "in_words": crate::app::t::slug::aliexpress::pricing_label(pricing, currency),
            // Lowest cost band first; a cost past the last band is priced
            // by « above ».
            "bands": pricing.map(|pricing| pricing.bands.iter().map(|band| json!({
                "up_to_cost": format_amount(band.up_to_cents),
                "rule": rule(&band.rule),
            })).collect::<Vec<_>>()),
            "above": pricing.map(|pricing| rule(&pricing.above)),
            "note": "price = cost × multiplier + plus, then rounded: « cent » as it is, « 90 » up to the next .90, « 99 » up to the next .99, « whole » up to the next whole amount. A dearer cost never sells for less than a cheaper one.",
        },
        // How far a price may sit from the rule's before a read of the
        // supplier changes it.
        "price_tolerance_percent": f64::from(shop.aliexpress_price_tolerance_bps) / 100.0,
        "charged_duty_paid": shop.aliexpress_duty_paid,
    })
}

/// The facts and the pictures' texts a call gives for one product, as the
/// fields a proposal changes.
pub fn facts_and_texts(arguments: &Value) -> Result<Vec<(String, String)>, Refused> {
    let mut values = Vec::new();
    if is_given(arguments, "attributes") {
        let named = arguments["attributes"].as_array().and_then(|list| {
            list.iter()
                .map(|entry| {
                    let name = text(entry, "name")?.trim();
                    // No value takes the fact off.
                    let value = text(entry, "value").unwrap_or_default();
                    (!name.is_empty()).then(|| (name.to_owned(), value.to_owned()))
                })
                .collect::<Option<Vec<_>>>()
        });
        let Some(named) = named else {
            return Err(Refused::Arguments(
                "« attributes » is a list, each entry with a « name » and its « value » (empty to remove it)."
                    .to_owned(),
            ));
        };
        for (name, value) in named {
            values.push((timada_proposals::attribute_field(&name), value));
        }
    }
    if is_given(arguments, "image_alts") {
        let named = arguments["image_alts"].as_array().and_then(|list| {
            list.iter()
                .map(|entry| {
                    let id = text(entry, "image_id")?.trim();
                    let alt = text(entry, "alt")?;
                    (!id.is_empty()).then(|| (id.to_owned(), alt.to_owned()))
                })
                .collect::<Option<Vec<_>>>()
        });
        let Some(named) = named else {
            return Err(Refused::Arguments(
                "« image_alts » is a list, each entry with an « image_id » and its « alt »."
                    .to_owned(),
            ));
        };
        for (image_id, alt) in named {
            values.push((timada_proposals::alt_field(&image_id), alt));
        }
    }
    Ok(values)
}
