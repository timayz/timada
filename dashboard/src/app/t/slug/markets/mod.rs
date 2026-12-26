//! `/t/{slug}/markets`: the countries a shop prices apart, for members with
//! `products:manage`. Read from the tenant's own stream, so a change shows
//! at once. A country opened here pays in its own currency, at prices
//! worked out once from the shop's and kept (`country_prices.rs`), or typed
//! on a product's page.

pub mod basis;
pub mod close;
pub mod open;

use serde::Deserialize;
use timada_catalog::{
    CURRENCIES, CatalogError, MAX_MARKET_MULTIPLIER_BPS, MAX_MARKETS, MIN_MARKET_MULTIPLIER_BPS,
    Market, PriceEnding, SAME_PRICE_BPS,
};
use timada_tenancy::PERMISSION_PRODUCTS_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::products::catalog;
pub use super::products::error_code;
use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::auth::Flash;
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::field::{field, field_description, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::sales_report::countries::country_name;
use crate::ui::{Shell, document, empty_row, jump_link, notice, page_header, section_card};

#[topcoat::router::query_params(error = bad_request)]
struct MarketsQuery {
    error: Option<String>,
    message: Option<String>,
}

pub fn markets_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

/// A market as the merchant fills it in, to open or to change.
#[derive(Deserialize)]
pub struct MarketForm {
    country: String,
    /// Empty for the country's own.
    #[serde(default)]
    currency: String,
    /// What the shop's price is multiplied by, as typed (`1.10`).
    #[serde(default)]
    multiplier: String,
    ending: String,
}

impl MarketForm {
    /// The market the form describes.
    pub fn market(self) -> std::result::Result<Market, CatalogError> {
        let country = self.country.trim().to_ascii_uppercase();
        let currency = match self.currency.trim() {
            "" => timada_core::currency_of_country(&country)
                .filter(|currency| CURRENCIES.contains(currency))
                .ok_or(CatalogError::InvalidCurrency)?
                .to_owned(),
            currency => currency.to_owned(),
        };
        Ok(Market {
            country,
            currency,
            multiplier_bps: multiplier_of(&self.multiplier)
                .ok_or(CatalogError::InvalidMarketMultiplier)?,
            ending: PriceEnding::parse(self.ending.trim())
                .ok_or(CatalogError::InvalidPriceEnding)?,
        })
    }
}

/// A multiplier as a person types it, in basis points: `1.1` and `1,10`
/// give `11000`; nothing typed changes nothing. At most two decimals.
pub fn multiplier_of(typed: &str) -> Option<u32> {
    let typed = typed.trim().replace(',', ".");
    if typed.is_empty() {
        return Some(SAME_PRICE_BPS);
    }
    let (whole, fraction) = typed.split_once('.').unwrap_or((typed.as_str(), ""));
    if whole.is_empty()
        || fraction.len() > 2
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole: u32 = whole.parse().ok()?;
    let fraction: u32 = format!("{fraction:0<2}").parse().ok()?;
    whole.checked_mul(10_000)?.checked_add(fraction * 100)
}

/// A multiplier as the field and the table show it: `11000` gives `1.10`.
pub fn multiplier_label(multiplier_bps: u32) -> String {
    format!(
        "{}.{:02}",
        multiplier_bps / 10_000,
        multiplier_bps % 10_000 / 100
    )
}

/// What a price ending is called.
pub fn ending_label(ending: PriceEnding) -> &'static str {
    match ending {
        PriceEnding::Cent => "Any cent (43.27)",
        PriceEnding::Ninety => "In .90 (43.90)",
        PriceEnding::NinetyNine => "In .99 (43.99)",
        PriceEnding::Whole => "Whole (44.00)",
        PriceEnding::Nine => "Whole, in 9 (49.00)",
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_MANAGE)
        .await?;
    let query = query_params::<MarketsQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let markets = catalog(&access)?
        .load_markets()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let cost_based = catalog(&access)?
        .load_cost_based_markets()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let title = format!("Markets · {}", tenant.name);
    // The countries whose currency a shop prices in come first: the ones
    // most likely to be opened.
    let mut countries: Vec<(&str, &str, Option<&str>)> = rust_iso3166::ALL
        .iter()
        .map(|country| {
            let pays_in = timada_core::currency_of_country(country.alpha2)
                .filter(|currency| CURRENCIES.contains(currency));
            (country.alpha2, country.name, pays_in)
        })
        .collect();
    countries.sort_by_key(|(_, name, pays_in)| (pays_in.is_none(), *name));
    let multiplier_hint = format!(
        "What the shop's price is multiplied by once in the country's currency, from {} to {}. 1 keeps it as converted; 1.10 sells a tenth dearer there.",
        multiplier_label(MIN_MARKET_MULTIPLIER_BPS),
        multiplier_label(MAX_MARKET_MULTIPLIER_BPS)
    );

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "markets"),
            page_header(
                title: "Markets",
                subtitle: Some("The countries the shop prices apart, each in its currency."),
                jump_link(label: "Price a country apart", target: "open-market")
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            section_card(
                title: Some("Countries priced apart"),
                description: Some("A shopper of one of these countries is shown and charged its prices, in its currency. A price nobody typed is worked out once from the shop's price, at the euro reference rate of that day, then kept: it moves when the shop's price or the rule here changes, not with the rate. Every other country pays the shop's own price. A country may start from the supplier's cost instead, for the products imported from AliExpress: each is then read as delivered to that country (two more calls a product and country at each read), the shop's price rule makes a price of that cost, and the rule here turns it into the country's."),
                table(
                    table_header(
                        table_row(
                            table_head("Country")
                            table_head("Currency")
                            table_head("Multiplier")
                            table_head("Prices end")
                            table_head("Imported products start from")
                            table_head(attrs: attributes! { class="text-right" }, <span class="sr-only">"Actions"</span>)
                        )
                    )
                    table_body(
                        if markets.is_empty() {
                            empty_row(colspan: 6, text: "No country is priced apart: every shopper pays the shop's price.")
                        }
                        for market in &markets {
                            table_row(
                                attrs: attributes! { data-market=(&market.country) },
                                table_cell((country_name(&market.country)) " " <code class="text-muted-foreground">(&market.country)</code>)
                                table_cell(attrs: attributes! { data-market-currency="" }, (&market.currency))
                                table_cell(attrs: attributes! { class="tabular-nums" data-market-multiplier="" }, "× " (multiplier_label(market.multiplier_bps)))
                                table_cell(attrs: attributes! { data-market-ending="" }, (ending_label(market.ending)))
                                table_cell(
                                    attrs: attributes! { data-market-basis=(if cost_based.contains(&market.country) { "cost" } else { "price" }) },
                                    <form method="post" action=(href!(basis::basis, slug: slug.clone())) class="flex items-center gap-2">
                                        <input type="hidden" name="country" value=(&market.country) />
                                        if cost_based.contains(&market.country) {
                                            <span>"The supplier's cost there"</span>
                                            <input type="hidden" name="from" value="price" />
                                            button(
                                                variant: ButtonVariant::Outline, size: ButtonSize::Sm,
                                                attrs: attributes! { type="submit" aria-label=(format!("Price imported products in {} from the shop's price", country_name(&market.country))) },
                                                "Use the shop's price"
                                            )
                                        } else {
                                            <span>"The shop's price"</span>
                                            <input type="hidden" name="from" value="cost" />
                                            button(
                                                variant: ButtonVariant::Outline, size: ButtonSize::Sm,
                                                attrs: attributes! { type="submit" aria-label=(format!("Price imported products in {} from the supplier's cost there", country_name(&market.country))) },
                                                "Use the supplier's cost"
                                            )
                                        }
                                    </form>
                                )
                                table_cell(
                                    attrs: attributes! { class="text-right" },
                                    <form method="post" action=(href!(close::close, slug: slug.clone()))>
                                        <input type="hidden" name="country" value=(&market.country) />
                                        button(
                                            variant: ButtonVariant::Outline, size: ButtonSize::Sm,
                                            attrs: attributes! { type="submit" aria-label=(format!("Stop pricing {} apart", country_name(&market.country))) },
                                            "Stop"
                                        )
                                    </form>
                                )
                            )
                        }
                    )
                )
            )

            section_card(
                title: Some("Price a country apart"),
                description: Some("Opens a country, or changes one already open: every product is priced there again by the new rule, save the prices typed by hand."),
                attrs: attributes! { id="open-market" class="scroll-mt-20" },
                <form method="post" action=(href!(open::open, slug: slug.clone())) class="flex max-w-xl flex-col gap-4">
                    field(
                        field_label(attrs: attributes! { for="market-country" }, "Country")
                        select(
                            attrs: attributes! { id="market-country" name="country" required="" },
                            for (code, name, pays_in) in &countries {
                                <option value=(*code)>
                                    (*name)
                                    if let Some(pays_in) = pays_in {
                                        " (" (*pays_in) ")"
                                    }
                                </option>
                            }
                        )
                    )
                    field(
                        field_label(attrs: attributes! { for="market-currency" }, "Currency")
                        field_description(attrs: attributes! { id="market-currency-hint" }, "The country's own is the one shown beside its name. A country without one in the list needs a currency chosen here.")
                        select(
                            attrs: attributes! { id="market-currency" name="currency" aria-describedby="market-currency-hint" },
                            <option value="">"The country's own"</option>
                            for currency in CURRENCIES {
                                <option value=(*currency)>(*currency)</option>
                            }
                        )
                    )
                    field(
                        field_label(attrs: attributes! { for="market-multiplier" }, "Multiplier")
                        field_description(attrs: attributes! { id="market-multiplier-hint" }, (&multiplier_hint))
                        input(attrs: attributes! {
                            id="market-multiplier" name="multiplier" type="text" inputmode="decimal" class="w-40"
                            placeholder="1.00" aria-describedby="market-multiplier-hint"
                        })
                    )
                    field(
                        field_label(attrs: attributes! { for="market-ending" }, "Prices end")
                        field_description(attrs: attributes! { id="market-ending-hint" }, "A price worked out is moved up to the next one that ends this way.")
                        select(
                            attrs: attributes! { id="market-ending" name="ending" aria-describedby="market-ending-hint" },
                            for ending in PriceEnding::ALL {
                                <option value=(ending.as_str()) selected=(ending == PriceEnding::Ninety)>(ending_label(ending))</option>
                            }
                        )
                    )
                    <p class="text-sm text-muted-foreground">"A shop prices at most " (MAX_MARKETS) " countries apart."</p>
                    <div>
                        button(attrs: attributes! { type="submit" }, "Price this country apart")
                    </div>
                </form>
            )
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_multiplier_is_read_as_typed() {
        assert_eq!(multiplier_of(""), Some(10_000));
        assert_eq!(multiplier_of("1"), Some(10_000));
        assert_eq!(multiplier_of("1.1"), Some(11_000));
        assert_eq!(multiplier_of(" 1,10 "), Some(11_000));
        assert_eq!(multiplier_of("0.95"), Some(9_500));
        assert_eq!(multiplier_of("1.105"), None);
        assert_eq!(multiplier_of("x"), None);
        assert_eq!(multiplier_of(".5"), None);
        assert_eq!(multiplier_label(11_000), "1.10");
        assert_eq!(multiplier_label(9_500), "0.95");
    }

    #[test]
    fn a_form_names_the_countrys_own_currency_when_none_is_chosen() {
        let form = |country: &str, currency: &str| MarketForm {
            country: country.to_owned(),
            currency: currency.to_owned(),
            multiplier: "1.1".to_owned(),
            ending: "90".to_owned(),
        };
        let market = form("gb", "").market().unwrap();
        assert_eq!(
            (market.country.as_str(), market.currency.as_str()),
            ("GB", "GBP")
        );
        assert_eq!(market.multiplier_bps, 11_000);
        assert_eq!(market.ending, PriceEnding::Ninety);
        assert_eq!(form("SE", "EUR").market().unwrap().currency, "EUR");
        // Japan pays in a currency no shop prices in: one has to be chosen.
        assert!(matches!(
            form("JP", "").market(),
            Err(CatalogError::InvalidCurrency)
        ));
    }
}
