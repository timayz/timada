//! The "Prices by country" tab of a product's page: what each thing the
//! product sells costs in the countries the shop prices apart, worked out
//! from the shop's price or typed here.

use std::collections::HashMap;

use timada_catalog::{
    CatalogError, CountryPriceState, HandPrice, Market, ProductState, format_money, parse_amount,
};
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, href, route},
    view::{View, attributes, component, view},
};

use super::{Tab, act, product_id};
use crate::app::t::slug::markets::{ending_label, multiplier_label};
use crate::app::t::slug::slug;
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::input::input;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::sales_report::countries::country_name;
use crate::ui::{LINK, section_card};

/// The form field of one thing's price in the country: `price:<variant
/// id>`, `price:` alone for a product sold as is.
pub const PRICE_FIELD_PREFIX: &str = "price:";
/// And of the price its reduction is shown against.
pub const COMPARE_FIELD_PREFIX: &str = "compare:";

/// One thing the product sells, in one country.
pub struct CountryRow {
    /// The variant's id; empty for a product sold as is.
    pub id: String,
    pub label: String,
    /// The shop's own price.
    pub shop: String,
    /// What a shopper of the country pays; `None` while nothing was worked
    /// out or typed.
    pub theirs: Option<String>,
    /// The price a reduction is shown against there.
    pub compared: Option<String>,
    pub by_hand: bool,
    /// What the fields hold: the price typed, and the one it is compared
    /// with; empty for a thing left to the rule.
    pub typed: String,
    pub typed_compare: String,
}

/// One country's card.
pub struct CountryCard {
    pub country: String,
    pub name: String,
    pub currency: String,
    /// The market's rule, in words.
    pub rule: String,
    pub rows: Vec<CountryRow>,
    /// The prices nobody typed started from what the supplier asks for the
    /// product delivered there (an imported product, in a country the
    /// Markets page prices from the supplier's cost), not from the shop's
    /// price.
    pub from_cost: bool,
}

impl CountryCard {
    /// What the product costs in `market`, from what its stream there
    /// holds.
    pub fn of(product: &ProductState, market: &Market, held: Option<&CountryPriceState>) -> Self {
        let shop_currency = product.currency().unwrap_or(&market.currency);
        let rows = product
            .shop_amounts()
            .into_iter()
            .map(|shop| {
                let variant_id = shop.variant_id.as_deref();
                let label = variant_id
                    .and_then(|id| product.variant(id))
                    .and_then(|variant| product.variant_label(variant))
                    .unwrap_or_else(|| product.name.clone());
                let theirs = held.and_then(|held| held.amount_of(variant_id));
                let by_hand = held.is_some_and(|held| held.is_by_hand(variant_id));
                let typed = |cents: Option<u64>| {
                    cents
                        .filter(|_| by_hand)
                        .map(timada_core::format_amount)
                        .unwrap_or_default()
                };
                CountryRow {
                    id: variant_id.unwrap_or_default().to_owned(),
                    label,
                    shop: format_money(shop.amount_cents, shop_currency),
                    theirs: theirs
                        .map(|amount| format_money(amount.amount_cents, &market.currency)),
                    compared: theirs
                        .and_then(|amount| amount.compare_at_cents)
                        .map(|cents| format_money(cents, &market.currency)),
                    by_hand,
                    typed: typed(theirs.map(|amount| amount.amount_cents)),
                    typed_compare: typed(theirs.and_then(|amount| amount.compare_at_cents)),
                }
            })
            .collect();
        Self {
            country: market.country.clone(),
            name: country_name(&market.country).to_owned(),
            currency: market.currency.clone(),
            rule: format!(
                "× {}, {}",
                multiplier_label(market.multiplier_bps),
                ending_label(market.ending)
            ),
            rows,
            from_cost: held.is_some_and(|held| held.from_cost),
        }
    }
}

/// The cards of the shop's markets for a product, each read from the
/// product's stream for the country.
pub async fn cards_of(
    catalog: &timada_catalog::Command<crate::cluster::Executor>,
    product: &ProductState,
    markets: &[Market],
) -> anyhow::Result<Vec<CountryCard>> {
    let mut cards = Vec::with_capacity(markets.len());
    for market in markets {
        let held = catalog.load_market_price(&product.id, market).await?;
        cards.push(CountryCard::of(product, market, held.as_ref()));
    }
    Ok(cards)
}

#[component]
pub async fn countries_tab(cx: &Cx, editable: bool, cards: &[CountryCard]) -> Result<impl View> {
    let slug = slug(cx).to_owned();
    let save = href!(country_prices, slug: slug.clone(), product_id: product_id(cx).to_owned())
        .resolve(cx);
    let markets = href!(crate::app::t::slug::markets::index, slug: slug.clone()).resolve(cx);

    Ok(view! {
        <p class="text-sm text-muted-foreground">
            "A price left empty is worked out from the shop's price by the country's rule, once, and kept until the shop's price or the rule changes. Where a country starts from the supplier's cost, a product imported from AliExpress is priced there from what its supplier asks for it delivered to that country instead: the shop's price rule makes a price of that cost, the country's rule turns it into the country's, and it moves when that cost does. The countries and their rules are on the "
            <a class=(LINK) href=(&markets)>"Markets"</a> " page."
        </p>
        for card in cards {
            section_card(
                title: Some(&card.name),
                description: Some(&card.rule),
                attrs: attributes! { data-country-prices=(&card.country) },
                <form method="post" action=(&save)>
                    <input type="hidden" name="country" value=(&card.country) />
                    <fieldset disabled=(!editable) class="flex flex-col gap-4">
                        table(
                            table_header(
                                table_row(
                                    table_head("Sold")
                                    table_head(attrs: attributes! { class="text-right" }, "Shop's price")
                                    table_head(attrs: attributes! { class="text-right" }, "Price there")
                                    table_head("Set")
                                    table_head("Typed price (" (&card.currency) ")")
                                    table_head("Reduced from (" (&card.currency) ")")
                                )
                            )
                            table_body(
                                for row in &card.rows {
                                    table_row(
                                        attrs: attributes! { data-country-row=(&row.id) },
                                        table_cell((&row.label))
                                        table_cell(attrs: attributes! { class="text-right tabular-nums" }, (&row.shop))
                                        table_cell(
                                            attrs: attributes! { class="text-right tabular-nums" data-country-price="" },
                                            if let Some(theirs) = &row.theirs {
                                                (theirs)
                                                if let Some(compared) = &row.compared {
                                                    " " <s class="text-muted-foreground">(compared)</s>
                                                }
                                            } else {
                                                <span class="text-muted-foreground">"Being worked out"</span>
                                            }
                                        )
                                        table_cell(
                                            attrs: attributes! { data-country-set="" },
                                            if row.by_hand {
                                                "By hand"
                                            } else if card.from_cost {
                                                "By the rule, from the supplier's cost there"
                                            } else {
                                                "By the rule"
                                            }
                                        )
                                        table_cell(
                                            input(attrs: attributes! {
                                                name=(format!("{PRICE_FIELD_PREFIX}{}", row.id)) type="text" inputmode="decimal" class="w-32"
                                                aria-label=(format!("Price of {} in {}", row.label, card.name)) value=(&row.typed)
                                            })
                                        )
                                        table_cell(
                                            input(attrs: attributes! {
                                                name=(format!("{COMPARE_FIELD_PREFIX}{}", row.id)) type="text" inputmode="decimal" class="w-32"
                                                aria-label=(format!("Price {} is reduced from in {}", row.label, card.name)) value=(&row.typed_compare)
                                            })
                                        )
                                    )
                                }
                            )
                        )
                        if editable {
                            <div>button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Save prices in " (&card.name))</div>
                        }
                    </fieldset>
                </form>
            )
        }
    })
}

/// A country's prices as the tab posts them.
#[derive(serde::Deserialize)]
pub struct CountryPricesForm {
    pub country: String,
    /// The things' fields, among anything else posted.
    #[serde(flatten)]
    pub fields: HashMap<String, String>,
}

impl CountryPricesForm {
    /// What the form types for each thing: a price left empty leaves the
    /// thing to the rule.
    pub fn prices(&self) -> std::result::Result<Vec<HandPrice>, CatalogError> {
        let amount = |typed: Option<&String>| match typed.map(|typed| typed.trim()) {
            None | Some("") => Ok(None),
            Some(typed) => parse_amount(typed).map(Some),
        };
        let mut prices = Vec::new();
        for (field, typed) in &self.fields {
            let Some(thing) = field.strip_prefix(PRICE_FIELD_PREFIX) else {
                continue;
            };
            let amount_cents = amount(Some(typed))?;
            let compare_at_cents =
                amount(self.fields.get(&format!("{COMPARE_FIELD_PREFIX}{thing}")))?;
            if amount_cents.is_none() && compare_at_cents.is_some() {
                return Err(CatalogError::InvalidCountryCompareAt);
            }
            prices.push(HandPrice {
                variant_id: (!thing.is_empty()).then(|| thing.to_owned()),
                amount_cents,
                compare_at_cents,
            });
        }
        // In the order of the ids, so the same form writes the same event.
        prices.sort_by(|a, b| a.variant_id.cmp(&b.variant_id));
        Ok(prices)
    }
}

/// Types what the product's things cost in a country, or leaves them to
/// the country's rule again.
#[route(POST)]
pub async fn country_prices(cx: &Cx, Form(form): Form<CountryPricesForm>) -> Result<SeeOther> {
    act(
        cx,
        Tab::Countries,
        "Prices saved.",
        async |catalog, actor, id| {
            let prices = form.prices()?;
            catalog
                .set_country_prices(actor, id, &form.country, &prices)
                .await
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(fields: &[(&str, &str)]) -> CountryPricesForm {
        CountryPricesForm {
            country: "GB".to_owned(),
            fields: fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn a_form_types_the_prices_filled_in_and_leaves_the_others_to_the_rule() {
        let prices = form(&[
            ("price:", "39.99"),
            ("compare:", "49,99"),
            ("price:v2", ""),
            ("compare:v2", ""),
            ("tab", "countries"),
        ])
        .prices()
        .unwrap();
        assert_eq!(
            prices,
            vec![
                HandPrice {
                    variant_id: None,
                    amount_cents: Some(3999),
                    compare_at_cents: Some(4999),
                },
                HandPrice {
                    variant_id: Some("v2".to_owned()),
                    amount_cents: None,
                    compare_at_cents: None,
                },
            ]
        );
        // A reduction with no price to reduce.
        assert!(matches!(
            form(&[("price:", ""), ("compare:", "49.99")]).prices(),
            Err(CatalogError::InvalidCountryCompareAt)
        ));
        assert!(form(&[("price:", "abc")]).prices().is_err());
    }
}
