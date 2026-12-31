//! `/t/{slug}/markets`: the countries a shop prices apart, for members with
//! `products:manage`. Read from the tenant's own stream, so a change shows
//! at once. A country opened here pays in its own currency, at prices
//! worked out once from the shop's and kept (`country_prices.rs`), or typed
//! on a product's page.
//!
//! A country listed has a *Change* link that opens the form on its present
//! rule (`?country=GB`): a rule is changed from what it is, never from a
//! blank form. Opening a country, or changing the currency of one, is said
//! first when it would stop sales there (shipping methods reach the country,
//! none in that currency) or forget the prices typed by hand, and asked
//! (`?ask=1`, [`Consequences`], #1103).

pub mod basis;
pub mod close;
pub mod open;

use serde::Deserialize;
use timada_catalog::{
    CURRENCIES, CatalogError, MAX_MARKET_MULTIPLIER_BPS, MAX_MARKETS, MIN_MARKET_MULTIPLIER_BPS,
    Market, PriceEnding, SAME_PRICE_BPS,
};
use timada_orders::ShippingMethod;
use timada_tenancy::{PERMISSION_PRODUCTS_MANAGE, PERMISSION_PRODUCTS_READ};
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
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::field::{field, field_description, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::sales_report::countries::country_name;
use crate::ui::{LINK, Shell, document, empty_row, jump_link, notice, page_header, section_card};

#[topcoat::router::query_params(error = bad_request)]
struct MarketsQuery {
    error: Option<String>,
    message: Option<String>,
    /// The country the form opens on: its present rule, when the shop
    /// prices it apart.
    country: Option<String>,
    /// What the form held when it was sent back to be confirmed.
    currency: Option<String>,
    multiplier: Option<String>,
    ending: Option<String>,
    /// Set when the form came back to say what it would do, and ask.
    ask: Option<String>,
}

pub fn markets_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

/// What opens the page's form on a country: its present rule, or what a
/// form held when it is sent back to be confirmed.
#[derive(serde::Serialize, Default)]
pub struct OpenOn<'a> {
    pub country: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multiplier: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ending: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<&'a str>,
}

/// The page with its form open on a country, at the form.
pub fn open_on_url(cx: &Cx, slug: &str, on: OpenOn<'_>) -> String {
    let url = href!(index, slug: slug.to_owned()).query(on).resolve(cx);
    format!("{url}#open-market")
}

/// A market as the merchant fills it in, to open or to change.
#[derive(Deserialize)]
pub struct MarketForm {
    pub country: String,
    /// Empty for the country's own.
    #[serde(default)]
    pub currency: String,
    /// What the shop's price is multiplied by, as typed (`1.10`).
    #[serde(default)]
    pub multiplier: String,
    pub ending: String,
    /// The country the form was opened on, when it was: a rule already in
    /// force is only changed from a form that showed it.
    #[serde(default)]
    pub opened: String,
    /// `yes` once the merchant read what the change does and went on.
    #[serde(default)]
    pub confirmed: String,
}

impl MarketForm {
    /// The market the form describes.
    pub fn market(&self) -> std::result::Result<Market, CatalogError> {
        let country = self.country.trim().to_ascii_uppercase();
        let currency = match self.currency.trim() {
            "" => timada_core::currency_of_country(&country)
                .filter(|currency| CURRENCIES.contains(currency))
                .ok_or(CatalogError::InvalidCurrency)?
                .to_owned(),
            currency => currency.to_ascii_uppercase(),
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

    /// Whether the form showed the rule of the country it names.
    pub fn was_opened_on(&self, country: &str) -> bool {
        self.opened.trim().eq_ignore_ascii_case(country)
    }
}

/// The shipping methods that reach a country, by whether a cart priced in
/// `currency` is offered them: a method in another currency than the cart
/// is not offered at checkout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// The names of those in the currency.
    pub within: Vec<String>,
    /// Those in another one, each with its currency (`Standard (EUR)`).
    pub elsewhere: Vec<String>,
}

impl Reach {
    pub fn of(methods: &[ShippingMethod], country: &str, currency: &str) -> Self {
        let mut reach = Self::default();
        for method in methods.iter().filter(|method| method.covers(country)) {
            if method.currency.eq_ignore_ascii_case(currency) {
                reach.within.push(method.name.clone());
            } else {
                reach
                    .elsewhere
                    .push(format!("{} ({})", method.name, method.currency));
            }
        }
        reach
    }

    /// What the list and a confirmation say of it, for a country called
    /// `name` that pays in `currency`.
    pub fn says(&self, name: &str, currency: &str) -> String {
        if self.within.is_empty() {
            format!(
                "No shipping method reaches {name} in {currency}: its shoppers cannot check out until one does."
            )
        } else {
            format!("Delivered there by {}.", self.within.join(", "))
        }
    }
}

/// What opening a country, or changing its rule, does beyond pricing it:
/// what the merchant reads, and says yes to, before it is done.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Consequences {
    /// The methods that deliver to the country today, none of which is in
    /// the currency its shoppers would pay in: nobody there could check
    /// out any more.
    pub stops_sales: Vec<String>,
    /// The currency the country pays in today, when the change is to
    /// another: the prices typed by hand there are in it, and forgotten.
    pub forgets_typed_in: Option<String>,
}

impl Consequences {
    /// What turning `known` (the country's market today, if it has one)
    /// into `market` does, with the shop's shipping `methods`.
    pub fn of(known: Option<&Market>, market: &Market, methods: &[ShippingMethod]) -> Self {
        let turns = known.is_none_or(|known| known.currency != market.currency);
        let reach = Reach::of(methods, &market.country, &market.currency);
        Self {
            stops_sales: match turns && reach.within.is_empty() {
                true => reach.elsewhere,
                false => Vec::new(),
            },
            forgets_typed_in: known
                .filter(|known| known.currency != market.currency)
                .map(|known| known.currency.clone()),
        }
    }

    /// Whether there is something to say first.
    pub fn asks(&self) -> bool {
        !self.stops_sales.is_empty() || self.forgets_typed_in.is_some()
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

/// The countries the shop prices apart, for members who read the products
/// (the menu shows the page to them, as it does the Costs page); the forms
/// that open, change or close one are for those who manage them, and the
/// routes they post to ask it again.
#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_READ)
        .await?;
    let can_manage = access.can(cx, PERMISSION_PRODUCTS_MANAGE).await?;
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
    let methods = timada_orders::Command::new(access.executor()?.clone(), access.tenant_id())
        .shipping_methods()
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
    // The country the form opens on, the rule it has today, and what the
    // form shows: what was sent back to be confirmed, else that rule.
    let opened = query
        .country
        .as_deref()
        .map(|country| country.trim().to_ascii_uppercase())
        .filter(|country| country.len() == 2);
    let known: Option<Market> = opened.as_deref().and_then(|country| {
        markets
            .iter()
            .find(|market| market.country == country)
            .cloned()
    });
    let shown_currency = query
        .currency
        .clone()
        .or_else(|| known.as_ref().map(|known| known.currency.clone()))
        .unwrap_or_default();
    let shown_multiplier = query
        .multiplier
        .clone()
        .or_else(|| {
            known
                .as_ref()
                .map(|known| multiplier_label(known.multiplier_bps))
        })
        .unwrap_or_default();
    let shown_ending = query
        .ending
        .as_deref()
        .and_then(PriceEnding::parse)
        .or(known.as_ref().map(|known| known.ending))
        .unwrap_or(PriceEnding::Ninety);
    let opened_name = opened
        .as_deref()
        .map(country_name)
        .unwrap_or_default()
        .to_owned();
    // What the form sent back would do, to be read before it is done.
    let asked = match (query.ask.is_some(), opened.as_deref()) {
        (true, Some(country)) => MarketForm {
            country: country.to_owned(),
            currency: shown_currency.clone(),
            multiplier: shown_multiplier.clone(),
            ending: shown_ending.as_str().to_owned(),
            opened: String::new(),
            confirmed: String::new(),
        }
        .market()
        .ok()
        .map(|market| {
            let does = Consequences::of(known.as_ref(), &market, &methods);
            (market, does)
        })
        .filter(|(_, does)| does.asks()),
        _ => None,
    };
    let form_title = match (&known, &asked) {
        (_, Some(_)) => format!("Price {opened_name} this way?"),
        (Some(_), None) => format!("Change how {opened_name} is priced"),
        (None, None) => "Price a country apart".to_owned(),
    };
    let submit = match (&known, &asked) {
        (_, Some(_)) => "Yes, price it this way",
        (Some(_), None) => "Change the rule",
        (None, None) => "Price this country apart",
    };
    let reaches: Vec<(Reach, String)> = markets
        .iter()
        .map(|market| {
            let reach = Reach::of(&methods, &market.country, &market.currency);
            let says = reach.says(country_name(&market.country), &market.currency);
            (reach, says)
        })
        .collect();

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "markets"),
            page_header(
                title: "Markets",
                subtitle: Some("The countries the shop prices apart, each in its currency."),
                if can_manage {
                    jump_link(label: "Price a country apart", target: "open-market")
                }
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
                            table_head("Shipping")
                            table_head("Imported products start from")
                            table_head(attrs: attributes! { class="text-right" }, <span class="sr-only">"Actions"</span>)
                        )
                    )
                    table_body(
                        if markets.is_empty() {
                            empty_row(colspan: 7, text: "No country is priced apart: every shopper pays the shop's price.")
                        }
                        for (market, (reach, says)) in markets.iter().zip(&reaches) {
                            table_row(
                                attrs: attributes! { data-market=(&market.country) },
                                table_cell((country_name(&market.country)) " " <code class="text-muted-foreground">(&market.country)</code>)
                                table_cell(attrs: attributes! { data-market-currency="" }, (&market.currency))
                                table_cell(attrs: attributes! { class="tabular-nums" data-market-multiplier="" }, "× " (multiplier_label(market.multiplier_bps)))
                                table_cell(attrs: attributes! { data-market-ending="" }, (ending_label(market.ending)))
                                table_cell(
                                    attrs: attributes! { data-market-reach=(if reach.within.is_empty() { "none" } else { "some" }) },
                                    if reach.within.is_empty() {
                                        <span class="text-destructive-text">(says)</span>
                                    } else {
                                        (reach.within.join(", "))
                                    }
                                )
                                table_cell(
                                    attrs: attributes! { data-market-basis=(if cost_based.contains(&market.country) { "cost" } else { "price" }) },
                                    if !can_manage {
                                        if cost_based.contains(&market.country) {
                                            "The supplier's cost there"
                                        } else {
                                            "The shop's price"
                                        }
                                    } else {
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
                                    }
                                )
                                table_cell(
                                    attrs: attributes! { class="text-right" },
                                    if can_manage {
                                    <form method="post" action=(href!(close::close, slug: slug.clone())) class="flex items-center justify-end gap-3">
                                        <a
                                            class=(LINK)
                                            href=(open_on_url(cx, &slug, OpenOn { country: &market.country, ..Default::default() }))
                                            aria-label=(format!("Change how {} is priced", country_name(&market.country)))
                                        >"Change"</a>
                                        <input type="hidden" name="country" value=(&market.country) />
                                        button(
                                            variant: ButtonVariant::Outline, size: ButtonSize::Sm,
                                            attrs: attributes! { type="submit" aria-label=(format!("Stop pricing {} apart", country_name(&market.country))) },
                                            "Stop"
                                        )
                                    </form>
                                    }
                                )
                            )
                        }
                    )
                )
            )

            if can_manage {
            section_card(
                title: Some(&form_title),
                description: Some("Opens a country, or changes one already open from its present rule: every product is priced there again by the new rule, save the prices typed by hand. A country that changes currency forgets those too: they were typed in the other one."),
                attrs: attributes! { id="open-market" class="scroll-mt-20" },
                <form method="post" action=(href!(open::open, slug: slug.clone())) class="flex max-w-xl flex-col gap-4" data-market-form=(opened.as_deref().unwrap_or_default())>
                    if let Some((market, does)) = &asked {
                        alert(
                            variant: AlertVariant::Warning,
                            attrs: attributes! { role="alert" data-market-ask="" },
                            alert_description(
                                <p class="font-medium">"Read this before " (&opened_name) " pays in " (&market.currency) "."</p>
                                <ul class="mt-2 list-disc pl-5">
                                    if !does.stops_sales.is_empty() {
                                        <li data-market-stops="">
                                            "No shopper there can check out any more. The shop delivers to " (&opened_name) " with " (does.stops_sales.join(", "))
                                            ", and a shipping method in another currency than the cart is not offered: add one in " (&market.currency) " on the Shipping page, before or right after."
                                        </li>
                                    }
                                    if let Some(old) = &does.forgets_typed_in {
                                        <li data-market-forgets="">
                                            "Every price typed by hand for " (&opened_name) " is forgotten: they were typed in " (old) ". Each product is priced there by the rule again, and so are the checkout offers."
                                        </li>
                                    }
                                </ul>
                            )
                        )
                        <input type="hidden" name="confirmed" value="yes" />
                    }
                    if let Some(opened) = &opened {
                        <input type="hidden" name="opened" value=(opened) />
                    }
                    if known.is_some() || asked.is_some() {
                        <input type="hidden" name="country" value=(opened.as_deref().unwrap_or_default()) />
                        <p class="text-sm" data-market-opened="">
                            <span class="font-medium">(&opened_name)</span>
                            " " <code class="text-muted-foreground">(opened.as_deref().unwrap_or_default())</code>
                        </p>
                    } else {
                        field(
                            field_label(attrs: attributes! { for="market-country" }, "Country")
                            select(
                                attrs: attributes! { id="market-country" name="country" required="" },
                                for (code, name, pays_in) in &countries {
                                    <option value=(*code) selected=(opened.as_deref() == Some(*code))>
                                        (*name)
                                        if let Some(pays_in) = pays_in {
                                            " (" (*pays_in) ")"
                                        }
                                    </option>
                                }
                            )
                        )
                    }
                    field(
                        field_label(attrs: attributes! { for="market-currency" }, "Currency")
                        field_description(attrs: attributes! { id="market-currency-hint" }, "The country's own is the one shown beside its name. A country without one in the list needs a currency chosen here. A shipping method is offered to a cart in its own currency only: a country that pays in another needs one priced in it.")
                        select(
                            attrs: attributes! { id="market-currency" name="currency" aria-describedby="market-currency-hint" },
                            <option value="" selected=(shown_currency.is_empty())>"The country's own"</option>
                            for currency in CURRENCIES {
                                <option value=(*currency) selected=(shown_currency == *currency)>(*currency)</option>
                            }
                        )
                    )
                    field(
                        field_label(attrs: attributes! { for="market-multiplier" }, "Multiplier")
                        field_description(attrs: attributes! { id="market-multiplier-hint" }, (&multiplier_hint))
                        input(attrs: attributes! {
                            id="market-multiplier" name="multiplier" type="text" inputmode="decimal" class="w-40"
                            placeholder="1.00" aria-describedby="market-multiplier-hint" value=(&shown_multiplier)
                        })
                    )
                    field(
                        field_label(attrs: attributes! { for="market-ending" }, "Prices end")
                        field_description(attrs: attributes! { id="market-ending-hint" }, "A price worked out is moved up to the next one that ends this way.")
                        select(
                            attrs: attributes! { id="market-ending" name="ending" aria-describedby="market-ending-hint" },
                            for ending in PriceEnding::ALL {
                                <option value=(ending.as_str()) selected=(ending == shown_ending)>(ending_label(ending))</option>
                            }
                        )
                    )
                    <p class="text-sm text-muted-foreground">"A shop prices at most " (MAX_MARKETS) " countries apart."</p>
                    <div class="flex items-center gap-4">
                        button(attrs: attributes! { type="submit" }, (submit))
                        if opened.is_some() {
                            <a class=(LINK) href=(markets_url(cx, &slug, None, None))>"Cancel"</a>
                        }
                    </div>
                </form>
            )
            }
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
            opened: String::new(),
            confirmed: String::new(),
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

    fn method(name: &str, currency: &str, countries: &[&str]) -> ShippingMethod {
        ShippingMethod {
            id: name.to_owned(),
            name: name.to_owned(),
            price_cents: 490,
            currency: currency.to_owned(),
            countries: countries
                .iter()
                .map(|country| (*country).to_owned())
                .collect(),
            free_above_cents: None,
        }
    }

    fn market(country: &str, currency: &str, multiplier_bps: u32) -> Market {
        Market {
            country: country.to_owned(),
            currency: currency.to_owned(),
            multiplier_bps,
            ending: PriceEnding::Ninety,
        }
    }

    /// #1103: one method in euros for France, Belgium and the United
    /// Kingdom. Pricing the United Kingdom in pounds leaves its shoppers
    /// no method: said, and asked, before it is done.
    #[test]
    fn opening_a_country_in_a_currency_no_method_is_in_stops_its_sales() {
        let methods = [method("Standard", "EUR", &["FR", "BE", "GB"])];
        let pounds = market("GB", "GBP", 10_000);
        let does = Consequences::of(None, &pounds, &methods);
        assert_eq!(does.stops_sales, ["Standard (EUR)"]);
        assert_eq!(does.forgets_typed_in, None);
        assert!(does.asks());
        let reach = Reach::of(&methods, "GB", "GBP");
        assert!(reach.within.is_empty());
        assert_eq!(
            reach.says("United Kingdom", "GBP"),
            "No shipping method reaches United Kingdom in GBP: its shoppers cannot check out until one does."
        );

        // In euros its shoppers go on as before; so do they with a method
        // in pounds, or one for every country in pounds.
        assert!(!Consequences::of(None, &market("GB", "EUR", 11_000), &methods).asks());
        let both = [methods[0].clone(), method("Royal Mail", "GBP", &[])];
        assert!(!Consequences::of(None, &pounds, &both).asks());
        assert_eq!(
            Reach::of(&both, "GB", "GBP").says("United Kingdom", "GBP"),
            "Delivered there by Royal Mail."
        );
        // A country no method reaches sells nothing today: nothing stops.
        assert!(!Consequences::of(None, &market("SE", "SEK", 10_000), &methods).asks());
    }

    /// A rule that changes within its currency does nothing else; one that
    /// changes currency forgets what was typed in the other, and may stop
    /// the sales there.
    #[test]
    fn changing_a_countrys_currency_says_what_it_forgets() {
        let methods = [method("Standard", "EUR", &["CH"])];
        let euros = market("CH", "EUR", 10_000);
        assert!(!Consequences::of(Some(&euros), &market("CH", "EUR", 11_500), &methods).asks());
        let does = Consequences::of(Some(&euros), &market("CH", "CHF", 11_500), &methods);
        assert_eq!(does.forgets_typed_in.as_deref(), Some("EUR"));
        assert_eq!(does.stops_sales, ["Standard (EUR)"]);
        // A country already in francs with no method in francs is not
        // stopped by a new multiplier: it was before.
        let francs = market("CH", "CHF", 10_000);
        assert!(!Consequences::of(Some(&francs), &market("CH", "CHF", 12_000), &methods).asks());
    }

    #[test]
    fn a_form_says_which_country_it_was_opened_on() {
        let form = MarketForm {
            country: "GB".to_owned(),
            currency: "gbp".to_owned(),
            multiplier: String::new(),
            ending: "99".to_owned(),
            opened: "gb".to_owned(),
            confirmed: String::new(),
        };
        assert!(form.was_opened_on("GB"));
        assert!(!form.was_opened_on("FR"));
        assert_eq!(form.market().unwrap().currency, "GBP");
    }
}
