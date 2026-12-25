//! `/t/{slug}/offers`: the checkout offers of a tenant, for members with
//! `discounts:read`; those with `discounts:manage` create, deactivate and
//! archive them. An offer prices one unit of a product (or of one variant)
//! below its price while the cart meets its conditions. Read from the
//! tenant's own stream, so a change shows at once.

pub mod create;
pub mod offer_id;

use std::collections::HashMap;

use timada_catalog::{Market, ProductFilter, ProductStatus, format_money, products_of_tenant};
use timada_core::format_amount;
use timada_core::page::PageFrom;
use timada_discounts::{MAX_OFFER_TITLE_LEN, Offer, unix_now};
use timada_tenancy::{PERMISSION_DISCOUNTS_MANAGE, PERMISSION_DISCOUNTS_READ};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::discounts::{describe_window, discounts};
use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::auth::Flash;
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::field::{field, field_description, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::sales_report::countries::country_name;
use crate::ui::{
    LINK, Shell, Tone, document, empty_row, jump_link, notice, page_header, section_card,
    status_badge,
};

/// How many products the pickers list, most recently changed first.
const PICKER_PRODUCTS: i64 = 200;

#[topcoat::router::query_params(error = bad_request)]
struct OffersQuery {
    error: Option<String>,
    message: Option<String>,
}

pub fn offers_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

/// The value of an item in the picker: `product` or `product:variant`.
pub fn item_value(product_id: &str, variant_id: Option<&str>) -> String {
    match variant_id {
        Some(variant_id) => format!("{product_id}:{variant_id}"),
        None => product_id.to_owned(),
    }
}

/// One thing an offer can be for, as the picker lists it.
struct Item {
    value: String,
    label: String,
}

/// The items the tenant sells (each variant of a product that has some),
/// and the products by id, for the pickers and the list.
async fn catalog_items(
    cx: &Cx,
    access: &TenantAccess,
) -> Result<(Vec<Item>, Vec<(String, String)>, HashMap<String, String>)> {
    let pool = context::<Db>(cx);
    let rows = products_of_tenant(
        pool,
        &access.tenant.id,
        &ProductFilter::default(),
        PageFrom::First,
        PICKER_PRODUCTS,
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?
    .rows;
    let catalog = timada_catalog::Command::new(access.executor()?.clone(), access.tenant_id());
    let mut items = Vec::new();
    let mut products = Vec::new();
    let mut labels = HashMap::new();
    for row in rows
        .iter()
        .filter(|row| row.status() != ProductStatus::Archived)
    {
        products.push((row.id.clone(), row.name.clone()));
        if row.variant_count == 0 {
            let price = row.price_label().unwrap_or_else(|| "no price".to_owned());
            let label = format!("{} ({price})", row.name);
            labels.insert(item_value(&row.id, None), row.name.clone());
            items.push(Item {
                value: item_value(&row.id, None),
                label,
            });
            continue;
        }
        let Some(product) = catalog
            .load_product(&row.id)
            .await
            .map_err(topcoat::Error::from_anyhow)?
        else {
            continue;
        };
        for variant in product.sold_variants() {
            let values: Vec<&str> = variant
                .selections
                .iter()
                .map(|selection| selection.value.as_str())
                .collect();
            let name = format!("{} — {}", product.name, values.join(" / "));
            let value = item_value(&product.id, Some(&variant.id));
            labels.insert(value.clone(), name.clone());
            items.push(Item {
                label: format!("{name} ({})", variant.price),
                value,
            });
        }
    }
    Ok((items, products, labels))
}

/// What has to hold for an offer to apply, in words.
fn describe_conditions(offer: &Offer, products: &[(String, String)]) -> String {
    let mut parts = Vec::new();
    if let Some(required) = &offer.requires_product_id {
        let name = products
            .iter()
            .find(|(id, _)| id == required)
            .map_or("a product no longer sold", |(_, name)| name.as_str());
        parts.push(format!("Cart holds {name}"));
    }
    if let Some(min) = offer.min_subtotal_cents {
        parts.push(format!(
            "Rest of the cart from {}",
            format_money(min, &offer.currency)
        ));
    }
    if parts.is_empty() {
        "Anything else in the cart".to_owned()
    } else {
        parts.join(", ")
    }
}

/// What an offer costs in one country the shop prices apart, as its row
/// shows.
#[derive(Debug, PartialEq, Eq)]
struct CountryRow {
    offer_id: String,
    /// The item the offer is for.
    item: String,
    country: String,
    /// The country's name.
    name: String,
    currency: String,
    /// What the one unit costs there; `None` while it is worked out, or
    /// where no rate is published and nobody typed one.
    price: Option<String>,
    /// The minimum for the rest of the cart there, for an offer with one.
    min: Option<String>,
    /// Where the price comes from, in words.
    set: &'static str,
    /// The price typed, to fill its field again.
    typed: String,
}

/// The rows of an offer: one a market, in the order the shop opened them.
fn country_rows(offer: &Offer, item: &str, markets: &[Market]) -> Vec<CountryRow> {
    markets
        .iter()
        .map(|market| {
            let held = offer.country(&market.country);
            let by_hand = held.and_then(|held| held.by_hand_in(&market.currency));
            let price = held.and_then(|held| held.price_in(&market.currency));
            CountryRow {
                offer_id: offer.id.clone(),
                item: item.to_owned(),
                country: market.country.clone(),
                name: country_name(&market.country).to_owned(),
                currency: market.currency.clone(),
                price: price.map(|cents| format_money(cents, &market.currency)),
                min: held
                    .and_then(|held| held.worked_in(&market.currency))
                    .and_then(|worked| worked.min_subtotal_cents)
                    .map(|cents| format_money(cents, &market.currency)),
                set: match (by_hand, price) {
                    (Some(_), _) => "By hand",
                    (None, Some(_)) => "By the rule",
                    (None, None) => "Not yet",
                },
                typed: by_hand.map(format_amount).unwrap_or_default(),
            }
        })
        .collect()
}

/// Where an offer stands, in words.
fn describe_status(offer: &Offer, now: u64) -> &'static str {
    if !offer.active {
        "Deactivated"
    } else if offer.starts_at.is_some_and(|start| now < start) {
        "Not started yet"
    } else if offer.ends_at.is_some_and(|end| end <= now) {
        "Over"
    } else {
        "Active"
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_DISCOUNTS_READ)
        .await?;
    let can_manage = access.can(cx, PERMISSION_DISCOUNTS_MANAGE).await?;
    let query = query_params::<OffersQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let offers = discounts(&access)?
        .offers()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let (items, products, labels) = catalog_items(cx, &access).await?;
    // The countries the shop prices apart: an offer costs something of
    // its own in each.
    let markets = timada_catalog::Command::new(access.executor()?.clone(), access.tenant_id())
        .load_markets()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // How many orders took each offer, from the orders' read model.
    let taken = timada_orders::offer_take_counts(context::<Db>(cx), access.tenant_id())
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let now = unix_now();
    let rows: Vec<(Offer, String, String, String, &'static str)> = offers
        .into_iter()
        .map(|offer| {
            let item = labels
                .get(&item_value(&offer.product_id, offer.variant_id.as_deref()))
                .cloned()
                .unwrap_or_else(|| "A product no longer sold".to_owned());
            let conditions = describe_conditions(&offer, &products);
            let window = describe_window(offer.starts_at, offer.ends_at);
            let status = describe_status(&offer, now);
            (offer, item, conditions, window, status)
        })
        .collect();
    let country_rows: Vec<CountryRow> = rows
        .iter()
        .flat_map(|(offer, item, ..)| country_rows(offer, item, &markets))
        .collect();
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let title = format!("Offers · {}", tenant.name);
    let markets_url = href!(super::markets::index, slug: slug.clone()).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "offers"),
            page_header(
                title: "Offers",
                subtitle: Some("One unit of a product below its price while the cart meets the conditions."),
                if can_manage {
                    jump_link(label: "Create an offer", target: "create-offer")
                }
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            section_card(
                description: Some("The checkout shows an offer as an \"Exclusive offer\" card while the cart meets its conditions: one unit of the item at the offer's price, the others at full price. The order and its invoice bill that unit at the offer's price; a discount code then comes off the whole."),
                table(
                    table_header(
                        table_row(
                            table_head("Item")
                            table_head("Offer price")
                            table_head("Conditions")
                            table_head("When")
                            table_head(attrs: attributes! { class="text-right" }, "Orders")
                            table_head("Status")
                            if can_manage {
                                table_head(<span class="sr-only">"Actions"</span>)
                            }
                        )
                    )
                    table_body(
                        if rows.is_empty() {
                            empty_row(colspan: 7, text: "No offer yet.")
                        }
                        for (offer, item, conditions, window, status) in &rows {
                            table_row(
                                attrs: attributes! { data-offer=(item) },
                                table_cell(
                                    attrs: attributes! { class="whitespace-normal" },
                                    <span class="font-medium">(item)</span>
                                    if let Some(heading) = &offer.title {
                                        <div class="text-xs text-muted-foreground">"“" (heading) "”"</div>
                                    }
                                )
                                table_cell(attrs: attributes! { class="tabular-nums" data-offer-price="" }, (format_money(offer.price_cents, &offer.currency)))
                                table_cell(attrs: attributes! { class="whitespace-normal" data-offer-conditions="" }, (conditions))
                                table_cell((window))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-offer-orders="" }, (taken.get(&offer.id).copied().unwrap_or(0)))
                                table_cell(
                                    attrs: attributes! { data-offer-status=(if offer.active { "active" } else { "inactive" }) },
                                    status_badge(tone: offer_tone(offer.active, status), (*status))
                                )
                                if can_manage {
                                    table_cell(
                                        <div class="flex justify-end gap-2">
                                            if offer.active {
                                                <form method="post" action=(href!(offer_id::deactivate::deactivate, slug: slug.clone(), offer_id::offer_id: offer.id.clone()))>
                                                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" aria-label=(format!("Deactivate the offer on {item}")) }, "Deactivate")
                                                </form>
                                            } else {
                                                <form method="post" action=(href!(offer_id::reactivate::reactivate, slug: slug.clone(), offer_id::offer_id: offer.id.clone()))>
                                                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" aria-label=(format!("Reactivate the offer on {item}")) }, "Reactivate")
                                                </form>
                                            }
                                            <form method="post" action=(href!(offer_id::archive::archive, slug: slug.clone(), offer_id::offer_id: offer.id.clone()))>
                                                button(variant: ButtonVariant::Destructive, size: ButtonSize::Sm, attrs: attributes! { type="submit" aria-label=(format!("Archive the offer on {item}")) }, "Archive")
                                            </form>
                                        </div>
                                    )
                                }
                            )
                        }
                    )
                )
            )

            if !country_rows.is_empty() {
                section_card(
                    title: Some("Prices by country"),
                    attrs: attributes! { data-offer-countries="" },
                    <p class="text-sm text-muted-foreground">
                        "In a country the shop prices apart, an offer costs what that country's rule makes of its price, worked out once and kept until the rule changes, or the price typed here. Its minimum for the rest of the cart follows the same rule, to a whole number. An offer with no price in a country is not made there. The countries and their rules are on the "
                        <a class=(LINK) href=(&markets_url)>"Markets"</a> " page."
                    </p>
                    table(
                        table_header(
                            table_row(
                                table_head("Item")
                                table_head("Country")
                                table_head(attrs: attributes! { class="text-right" }, "Offer price there")
                                table_head("Rest of the cart from")
                                table_head("Set")
                                if can_manage {
                                    table_head("Typed price")
                                }
                            )
                        )
                        table_body(
                            for row in &country_rows {
                                table_row(
                                    attrs: attributes! { data-offer-country=(format!("{}:{}", row.item, row.country)) },
                                    table_cell(attrs: attributes! { class="whitespace-normal" }, (&row.item))
                                    table_cell((&row.name))
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" data-offer-country-price="" },
                                        if let Some(price) = &row.price {
                                            (price)
                                        } else {
                                            <span class="text-muted-foreground">"No price"</span>
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="tabular-nums" },
                                        if let Some(min) = &row.min { (min) } else { "—" }
                                    )
                                    table_cell(
                                        attrs: attributes! { data-offer-country-set="" },
                                        (row.set)
                                    )
                                    if can_manage {
                                        table_cell(
                                            <form method="post" action=(href!(offer_id::country::country, slug: slug.clone(), offer_id::offer_id: row.offer_id.clone())) class="flex items-center gap-2">
                                                <input type="hidden" name="country" value=(&row.country) />
                                                input(attrs: attributes! {
                                                    name="price" type="text" inputmode="decimal" class="w-28"
                                                    aria-label=(format!("Price of the offer on {} in {} ({})", row.item, row.name, row.currency)) value=(&row.typed)
                                                })
                                                button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" aria-label=(format!("Save the price of the offer on {} in {}", row.item, row.name)) }, "Save")
                                            </form>
                                        )
                                    }
                                )
                            }
                        )
                    )
                )
            }

            if can_manage {
                section_card(
                    title: Some("Create an offer"),
                    attrs: attributes! { id="create-offer" class="scroll-mt-20" },
                    if items.is_empty() {
                        <p class="text-sm text-muted-foreground">"Add a product first: an offer is for one of them."</p>
                    } else {
                        <form method="post" action=(href!(create::create, slug: slug.clone())) class="flex max-w-xl flex-col gap-4">
                            field(
                                field_label(attrs: attributes! { for="new-offer-item" }, "Item")
                                select(
                                    attrs: attributes! { id="new-offer-item" name="item" required="" },
                                    for item in &items {
                                        <option value=(&item.value)>(&item.label)</option>
                                    }
                                )
                            )
                            field(
                                field_label(attrs: attributes! { for="new-offer-price" }, "Offer price")
                                input(attrs: attributes! {
                                    id="new-offer-price" name="price"
                                    type="text" inputmode="decimal" required="" placeholder="12.00"
                                })
                                field_description("In the product's currency, below its price.")
                            )
                            field(
                                field_label(attrs: attributes! { for="new-offer-title" }, "Title (optional)")
                                input(attrs: attributes! {
                                    id="new-offer-title" name="title"
                                    type="text" maxlength=(MAX_OFFER_TITLE_LEN) placeholder="Add a smart GPS tracker at 60% off"
                                })
                            )
                            field(
                                field_label(attrs: attributes! { for="new-offer-requires" }, "Only when the cart holds (optional)")
                                select(
                                    attrs: attributes! { id="new-offer-requires" name="requires_product_id" },
                                    <option value="">"Any product"</option>
                                    for (id, name) in &products {
                                        <option value=(id)>(name)</option>
                                    }
                                )
                            )
                            field(
                                field_label(attrs: attributes! { for="new-offer-min" }, "Only when the rest of the cart is worth at least (optional)")
                                input(attrs: attributes! {
                                    id="new-offer-min" name="min_subtotal"
                                    type="text" inputmode="decimal" placeholder="50.00"
                                })
                            )
                            <div class="grid gap-4 sm:grid-cols-2">
                                field(
                                    field_label(attrs: attributes! { for="new-offer-starts" }, "First day (optional)")
                                    input(attrs: attributes! { id="new-offer-starts" name="starts_on" type="date" })
                                )
                                field(
                                    field_label(attrs: attributes! { for="new-offer-ends" }, "Last day (optional)")
                                    input(attrs: attributes! { id="new-offer-ends" name="ends_on" type="date" })
                                )
                            </div>
                            <p class="text-sm text-muted-foreground">"Days are counted in UTC. The rest of the cart is what it holds besides the one unit the offer prices."</p>
                            <div>
                                button(attrs: attributes! { type="submit" }, "Create offer")
                            </div>
                        </form>
                    }
                )
            }
        )
    })
}

/// The colour of where an offer stands.
fn offer_tone(active: bool, status: &str) -> Tone {
    match (active, status) {
        (false, _) => Tone::Warning,
        (true, "Active") => Tone::Success,
        (true, _) => Tone::Info,
    }
}

#[cfg(test)]
mod tests {
    use timada_catalog::{PriceEnding, SAME_PRICE_BPS};
    use timada_discounts::{OfferCountry, OfferCountryPrice};

    use super::*;

    fn market(country: &str, currency: &str) -> Market {
        Market {
            country: country.to_owned(),
            currency: currency.to_owned(),
            multiplier_bps: SAME_PRICE_BPS,
            ending: PriceEnding::NinetyNine,
        }
    }

    #[test]
    fn an_offer_shows_what_it_costs_in_each_market() {
        let offer = Offer {
            id: "o1".to_owned(),
            price_cents: 1200,
            currency: "EUR".to_owned(),
            min_subtotal_cents: Some(5000),
            countries: vec![
                OfferCountry {
                    country: "GB".to_owned(),
                    worked: Some(OfferCountryPrice {
                        country: "GB".to_owned(),
                        currency: "GBP".to_owned(),
                        price_cents: 1099,
                        min_subtotal_cents: Some(4400),
                        ..Default::default()
                    }),
                    by_hand: Some(999),
                    by_hand_currency: "GBP".to_owned(),
                },
                // Typed while Sweden paid in euros: read by nobody now.
                OfferCountry {
                    country: "SE".to_owned(),
                    worked: None,
                    by_hand: Some(1300),
                    by_hand_currency: "EUR".to_owned(),
                },
            ],
            ..Default::default()
        };
        let rows = country_rows(
            &offer,
            "Tracker",
            &[market("GB", "GBP"), market("SE", "SEK")],
        );
        let shown: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row.country.as_str(),
                    row.price.as_deref(),
                    row.min.as_deref(),
                    row.set,
                    row.typed.as_str(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            vec![
                ("GB", Some("9.99 £"), Some("44.00 £"), "By hand", "9.99"),
                ("SE", None, None, "Not yet", ""),
            ]
        );
        assert!(country_rows(&offer, "Tracker", &[]).is_empty());
    }
}
