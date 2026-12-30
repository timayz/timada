//! `/t/{slug}/aliexpress`: what the shop buys on AliExpress, for members
//! with `aliexpress:manage`. The platform's app acts for the AliExpress
//! account of the company the shop sells as (connected on the company's
//! page); the merchant chooses what the shop buys in, then imports products
//! by their number or address, or found by keyword ([`find`]): each becomes
//! a draft whose price, stock and availability are read again from
//! AliExpress.

pub mod configure;
pub mod find;
pub mod forwarding;
pub mod import;
pub mod products;
pub mod remove;

use std::collections::HashMap;
use std::sync::Arc;

use timada_aliexpress::{LinkRow, links_of_tenant};
use timada_catalog::{CURRENCIES, format_money};
use timada_tenancy::{
    CompanyState, MAX_PRICE_BANDS, PERMISSION_ALIEXPRESS_MANAGE, PriceBand, Pricing, PricingRule,
    Rounding,
};
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::aliexpress::Aliexpress;
use crate::app::auth::Flash;
use crate::app::companies::company_id::company_url;
use crate::cluster::Executor;
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::checkbox::checkbox;
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::ui::{
    LINK, PageTab, Shell, Tone, document, empty_row, fact, facts, format_time, icons, notice,
    page_header, page_tabs, section_card, status_badge,
};

/// How many imports the page lists.
const LISTED: i64 = 200;

#[topcoat::router::query_params(error = bad_request)]
struct AliexpressQuery {
    tab: Option<String>,
    error: Option<String>,
    message: Option<String>,
}

/// The part of the page shown, named in the URL so that an action comes back
/// to the tab it was sent from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// What was imported, and the form that imports one more.
    Products,
    /// What happens to a paid order's AliExpress items.
    Orders,
    /// What the shop buys in, how it prices it, and stopping.
    Settings,
}

impl Tab {
    fn key(self) -> &'static str {
        match self {
            Self::Products => "products",
            Self::Orders => "orders",
            Self::Settings => "settings",
        }
    }

    /// The tab `?tab=` names. Without one, a shop that is set up opens on its
    /// products and one that is not on what it has to set. Orders have
    /// nothing to show before the account is connected.
    fn of(key: Option<&str>, state: State) -> Self {
        let fallback = if state == State::None {
            Self::Settings
        } else {
            Self::Products
        };
        match key {
            Some("products") => Self::Products,
            Some("orders") if state == State::Connected => Self::Orders,
            Some("settings") => Self::Settings,
            _ => fallback,
        }
    }
}

#[derive(serde::Serialize)]
struct TabQuery<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    tab: Option<&'a str>,
    #[serde(flatten)]
    flash: Flash<'a>,
}

/// The page on the tab its state opens it on.
pub fn aliexpress_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

/// The page on one of its tabs.
pub fn aliexpress_tab_url(
    cx: &Cx,
    slug: &str,
    tab: Tab,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    href!(index, slug: slug.to_owned())
        .query(TabQuery {
            tab: Some(tab.key()),
            flash: Flash { error, message },
        })
        .resolve(cx)
}

/// A price rule as the forms send it: a multiplier (`2.5`), an amount added
/// (`1.00`) and a rounding. No multiplier is no rule.
#[derive(Debug, Default, serde::Deserialize)]
pub struct PricingForm {
    #[serde(default)]
    pub multiplier: String,
    #[serde(default)]
    pub plus: String,
    #[serde(default)]
    pub rounding: String,
}

impl PricingForm {
    /// Whether any field was filled in.
    fn is_blank(&self) -> bool {
        self.multiplier.trim().is_empty() && self.plus.trim().is_empty()
    }

    /// The rule, `None` without a multiplier; `Err` with the error code of
    /// a rule that does not read.
    pub fn rule(&self) -> std::result::Result<Option<PricingRule>, &'static str> {
        let multiplier = self.multiplier.trim().replace(',', ".");
        if multiplier.is_empty() {
            return Ok(None);
        }
        let hundredths =
            timada_aliexpress::parse_amount(&multiplier).ok_or("invalid_pricing_rule")?;
        let plus = self.plus.trim().replace(',', ".");
        let plus_cents = if plus.is_empty() {
            0
        } else {
            timada_aliexpress::parse_amount(&plus).ok_or("invalid_pricing_rule")?
        };
        let rule = PricingRule {
            multiplier_bps: u32::try_from(hundredths.saturating_mul(100))
                .map_err(|_| "invalid_pricing_rule")?,
            plus_cents,
            rounding: Rounding::parse(self.rounding.trim()).unwrap_or_default(),
        };
        if !rule.is_valid() {
            return Err("invalid_pricing_rule");
        }
        Ok(Some(rule))
    }

    /// The pricing this one rule is, for every cost.
    pub fn pricing(&self) -> std::result::Result<Option<Pricing>, &'static str> {
        Ok(self.rule()?.map(Pricing::flat))
    }
}

/// The price tolerance the shop's form sends, a percentage (`1.5`), in
/// hundredths of a percent; blank is none.
pub fn price_tolerance_of_form(
    form: &HashMap<String, String>,
) -> std::result::Result<u32, &'static str> {
    let sent = form
        .get("price_tolerance")
        .map_or("", |value| value.trim())
        .replace(',', ".");
    if sent.is_empty() {
        return Ok(0);
    }
    timada_aliexpress::parse_amount(&sent)
        .and_then(|hundredths| u32::try_from(hundredths).ok())
        .ok_or("invalid_price_tolerance")
}

/// The form field of band `n`'s `part`: `band_<n>_<part>`.
fn band_field(n: usize, part: &str) -> String {
    format!("band_{n}_{part}")
}

/// A shop's pricing as its form sends it: the rule for every cost past the
/// bands (`multiplier`, `plus`, `rounding`) and up to [`MAX_PRICE_BANDS`]
/// bands, each `band_<n>_up_to` with its own rule fields. A band whose row
/// is blank is dropped; the rows may come in any order.
pub fn pricing_of_form(
    form: &HashMap<String, String>,
) -> std::result::Result<Option<Pricing>, &'static str> {
    let sent = |name: &str| form.get(name).cloned().unwrap_or_default();
    let above = PricingForm {
        multiplier: sent("multiplier"),
        plus: sent("plus"),
        rounding: sent("rounding"),
    };
    let mut bands = Vec::new();
    for n in 1..=MAX_PRICE_BANDS {
        let up_to = sent(&band_field(n, "up_to"));
        let rule = PricingForm {
            multiplier: sent(&band_field(n, "multiplier")),
            plus: sent(&band_field(n, "plus")),
            rounding: sent(&band_field(n, "rounding")),
        };
        if up_to.trim().is_empty() && rule.is_blank() {
            continue;
        }
        let up_to_cents = timada_aliexpress::parse_amount(&up_to.trim().replace(',', "."))
            .filter(|cents| *cents > 0)
            .ok_or("invalid_pricing_rule")?;
        let rule = rule.rule()?.ok_or("invalid_pricing_rule")?;
        bands.push(PriceBand { up_to_cents, rule });
    }
    let Some(above) = above.rule()? else {
        // Bands with nothing above them price nothing.
        return if bands.is_empty() {
            Ok(None)
        } else {
            Err("invalid_pricing_rule")
        };
    };
    bands.sort_by_key(|band| band.up_to_cents);
    let pricing = Pricing { bands, above };
    if !pricing.is_valid() {
        return Err("invalid_pricing_rule");
    }
    Ok(Some(pricing))
}

/// `×2.50 + 1.00, up to .99`.
fn rule_text(rule: &PricingRule, currency: &str) -> String {
    let mut label = format!(
        "×{}.{:02}",
        rule.multiplier_bps / 10_000,
        rule.multiplier_bps % 10_000 / 100
    );
    if rule.plus_cents > 0 {
        label.push_str(&format!(" + {}", format_money(rule.plus_cents, currency)));
    }
    label.push_str(match rule.rounding {
        Rounding::Cent => "",
        Rounding::Ninety9 => ", up to .99",
        Rounding::Whole => ", up to a whole amount",
        Rounding::Ninety => ", up to .90",
    });
    label
}

/// `Cost ×2.50 + 1.00, up to .99` for one rule; `Up to 30.00 €: cost
/// ×2.50 · above: cost ×2.00` by band; `By hand` without a pricing.
pub fn pricing_label(pricing: Option<&Pricing>, currency: &str) -> String {
    let Some(pricing) = pricing else {
        return "By hand (the cost is the starting price)".to_owned();
    };
    if pricing.bands.is_empty() {
        return format!("Cost {}", rule_text(&pricing.above, currency));
    }
    let mut parts: Vec<String> = pricing
        .bands
        .iter()
        .map(|band| {
            format!(
                "Up to {}: cost {}",
                format_money(band.up_to_cents, currency),
                rule_text(&band.rule, currency)
            )
        })
        .collect();
    parts.push(format!(
        "above: cost {}",
        rule_text(&pricing.above, currency)
    ));
    parts.join(" · ")
}

/// What a rule's fields show in a form.
pub struct RuleFields {
    pub multiplier: String,
    pub plus: String,
    pub rounding: &'static str,
}

impl RuleFields {
    pub fn of(rule: Option<&PricingRule>) -> Self {
        match rule {
            Some(rule) => Self {
                multiplier: format!(
                    "{}.{:02}",
                    rule.multiplier_bps / 10_000,
                    rule.multiplier_bps % 10_000 / 100
                ),
                plus: if rule.plus_cents == 0 {
                    String::new()
                } else {
                    timada_core::format_amount(rule.plus_cents)
                },
                rounding: rule.rounding.as_str(),
            },
            None => Self {
                multiplier: String::new(),
                plus: String::new(),
                rounding: Rounding::Cent.as_str(),
            },
        }
    }
}

/// One row of the bands table in the shop's form: the band's number, its
/// fields and its upper bound (blank for the row that adds a band).
pub struct BandFields {
    pub n: usize,
    pub up_to: String,
    pub rule: RuleFields,
}

impl BandFields {
    /// The rows a form shows: every band, then one blank row while there is
    /// room for another band.
    pub fn of(pricing: Option<&Pricing>) -> Vec<Self> {
        let mut rows: Vec<Self> = pricing
            .map(|pricing| pricing.bands.as_slice())
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(i, band)| Self {
                n: i + 1,
                up_to: timada_core::format_amount(band.up_to_cents),
                rule: RuleFields::of(Some(&band.rule)),
            })
            .collect();
        if rows.len() < MAX_PRICE_BANDS {
            rows.push(Self {
                n: rows.len() + 1,
                up_to: String::new(),
                rule: RuleFields::of(None),
            });
        }
        rows
    }

    pub fn input_name(&self, part: &str) -> String {
        band_field(self.n, part)
    }

    /// `Band 1` for a band, `New band` for the row that adds one.
    pub fn name(&self) -> String {
        if self.up_to.is_empty() {
            "New band".to_owned()
        } else {
            format!("Band {}", self.n)
        }
    }
}

/// How the list words an import's status.
fn status_of(row: &LinkRow) -> (&'static str, Tone) {
    match (row.status.as_str(), row.offline) {
        ("linked", true) => ("No longer sold", Tone::Warning),
        ("linked", false) => ("Linked", Tone::Success),
        // Put off: the node it belongs to tries again on its own.
        ("importing", _) if row.retry_at.is_some() => ("Trying again", Tone::Warning),
        ("importing", _) => ("Importing…", Tone::Info),
        ("failed", _) => ("Failed", Tone::Danger),
        _ => ("Unlinked", Tone::Neutral),
    }
}

/// The rounding choices of a rule form.
pub const ROUNDINGS: [(&str, &str); 4] = [
    ("cent", "To the cent"),
    ("90", "Up to .90"),
    ("99", "Up to .99"),
    ("whole", "Up to a whole amount"),
];

/// How the page reads a shop's standing with AliExpress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Nothing set: the market is not chosen.
    None,
    /// The market is chosen, but the company's account is not connected
    /// (or the shop sells as no company yet).
    Configured,
    /// The market is chosen and an account is connected, but AliExpress
    /// takes its tokens no more: an owner has to connect it again.
    Lapsed,
    /// Set up and able to call AliExpress.
    Connected,
}

impl State {
    fn of(settings: bool, company: Option<&CompanyState>) -> Self {
        let account = company.and_then(|company| company.aliexpress.as_ref());
        match (settings, account) {
            (false, _) => Self::None,
            (true, None) => Self::Configured,
            (true, Some(account)) if !account.is_live() => Self::Lapsed,
            (true, Some(_)) => Self::Connected,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Configured => "configured",
            Self::Lapsed => "lapsed",
            Self::Connected => "connected",
        }
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ALIEXPRESS_MANAGE)
        .await?;
    let query = query_params::<AliexpressQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let pool = context::<Db>(cx);
    let links = links_of_tenant(pool, &access.tenant.id, LISTED)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let aliexpress = context::<Arc<Aliexpress>>(cx);
    let company = aliexpress
        .company_of(context::<Executor>(cx), &access.tenant)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let TenantAccess {
        tenant, user_id, ..
    } = access;
    let enabled = aliexpress.enabled();
    let slug = tenant.slug.clone();
    let settings = tenant.aliexpress.clone();
    let state = State::of(settings.is_some(), company.as_ref());
    let owns_company = company
        .as_ref()
        .is_some_and(|company| company.is_owner(&user_id));
    let company_link = company
        .as_ref()
        .filter(|_| owns_company)
        .map(|company| company_url(cx, &company.id, None, None));
    let invoicing = href!(crate::app::t::slug::invoicing::index, slug: slug.clone()).resolve(cx);
    let currency = settings
        .as_ref()
        .map(|settings| settings.currency.clone())
        .unwrap_or_else(|| CURRENCIES[0].to_owned());
    let pricing = tenant.aliexpress_pricing.as_ref();
    let pricing_text = pricing_label(pricing, &currency);
    let fields = RuleFields::of(pricing.map(|pricing| &pricing.above));
    let bands = BandFields::of(pricing);
    let price_tolerance = match tenant.aliexpress_price_tolerance_bps {
        0 => String::new(),
        bps => timada_core::format_amount(u64::from(bps)),
    };
    let duty_paid = tenant.aliexpress_duty_paid;
    let replacement_days = tenant.replacement_answer_days();
    let country = settings
        .as_ref()
        .map(|settings| settings.ship_to_country.clone())
        .unwrap_or_else(|| "FR".to_owned());
    let language = settings
        .as_ref()
        .map(|settings| settings.language.clone())
        .unwrap_or_else(|| "fr".to_owned());
    let title = format!("AliExpress · {}", tenant.name);
    let find = href!(find::index, slug: slug.clone()).resolve(cx);
    let tab = Tab::of(query.tab.as_deref(), state);
    let page_tab = |of: Tab, label: &'static str, count: Option<usize>| PageTab {
        label,
        href: aliexpress_tab_url(cx, &slug, of, None, None),
        count,
        current: tab == of,
    };
    let mut tabs = vec![page_tab(
        Tab::Products,
        "Imported products",
        Some(links.len()),
    )];
    if state == State::Connected {
        tabs.push(page_tab(Tab::Orders, "Orders", None));
    }
    tabs.push(page_tab(Tab::Settings, "Settings", None));

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "aliexpress").follows("aliexpress catalog"),
            page_header(title: "AliExpress", subtitle: Some("Import products from AliExpress with the company's buyer account, and keep their price and stock in step."))
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            if !enabled {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-6" },
                    icon(data: icons::WARNING)
                    alert_description("AliExpress is not set up on this platform: the operator has to give it an app and set secrets.key first.")
                )
            }

            section_card(
                title: Some("Connection"),
                <div data-aliexpress=(state.as_str())>
                    facts(
                        fact(
                            term: "Company",
                            attrs: attributes! { data-aliexpress-company="" },
                            if let Some(company) = &company {
                                if let Some(link) = &company_link {
                                    <a class=(LINK) href=(link)>(company.name())</a>
                                } else {
                                    (company.name())
                                }
                            } else {
                                status_badge(tone: Tone::Warning, "Not linked")
                                " "
                                <a class=(LINK) href=(&invoicing)>"Link the shop to its company"</a>
                            }
                        )
                        fact(
                            term: "Account",
                            if let Some(authorization) = company.as_ref().and_then(|company| company.aliexpress.as_ref()) {
                                if authorization.is_live() {
                                    status_badge(tone: Tone::Success, "Connected") " " <span data-aliexpress-account="">(&authorization.account)</span>
                                } else {
                                    status_badge(tone: Tone::Danger, "Access refused") " " <span data-aliexpress-account="">(&authorization.account)</span>
                                    " " <span class="text-muted-foreground">"AliExpress no longer accepts the account's access: nothing is read or ordered until it is connected again."</span>
                                    if let Some(link) = &company_link {
                                        " " <a class=(LINK) href=(link)>"Connect it again on the company's page"</a>
                                    } else {
                                        " " <span class="text-muted-foreground">"An owner of the company connects it again on the company's page."</span>
                                    }
                                }
                            } else {
                                status_badge(tone: Tone::Warning, "Not connected")
                                if let Some(link) = &company_link {
                                    " " <a class=(LINK) href=(link)>"Connect it on the company's page"</a>
                                } else if company.is_some() {
                                    " " <span class="text-muted-foreground">"An owner of the company connects it on the company's page."</span>
                                }
                            }
                        )
                        if let Some(settings) = &settings {
                            fact(term: "Buys for", (&settings.ship_to_country) " · " (&settings.currency) " · " (&settings.language))
                        } else {
                            fact(term: "Buys for", status_badge(tone: Tone::Neutral, "Not set") " " <span class="text-muted-foreground">"Choose in Settings what the shop buys in."</span>)
                        }
                        fact(term: "Price rule", attrs: attributes! { data-aliexpress-rule="" }, (&pricing_text))
                    )
                </div>
            )
            page_tabs(label: "AliExpress sections", tabs: &tabs)

            if tab == Tab::Products && state == State::Connected {
                section_card(
                    title: Some("Import a product"),
                    description: Some("It becomes a draft, priced by the rule, with AliExpress's pictures, options and stock. Check it, then publish it."),
                    action: Some(("Find products by keyword", find.clone())),
                    <form method="post" action=(href!(import::import, slug: slug.clone())) class="flex max-w-xl flex-wrap items-end gap-2">
                        field(
                            attrs: attributes! { class="min-w-0 flex-1" },
                            field_label(attrs: attributes! { for="aliexpress-product" }, "AliExpress product")
                            input(attrs: attributes! {
                                id="aliexpress-product" name="product" required="" placeholder="https://www.aliexpress.com/item/1005006123456789.html"
                            })
                        )
                        button(attrs: attributes! { type="submit" }, "Import")
                    </form>
                )
            }

            if let Some(settings) = settings.as_ref().filter(|_| tab == Tab::Orders) {
                section_card(
                    title: Some("Orders"),
                    description: Some("A paid order's AliExpress items are bought there for the shopper, delivered by AliExpress itself; its tracking fulfils the order once every item ships."),
                    <form method="post" action=(href!(forwarding::forwarding, slug: slug.clone())) class="flex max-w-xl flex-col gap-3" data-aliexpress-forwarding=(if settings.auto_forward { "auto" } else { "manual" })>
                        <label class="flex items-center gap-2 text-sm">
                            checkbox(attrs: attributes! { id="aliexpress-auto-forward" name="auto_forward" value="on" checked=(settings.auto_forward) })
                            " Place paid orders on AliExpress automatically"
                        </label>
                        <label class="flex items-center gap-2 text-sm">
                            checkbox(attrs: attributes! { id="aliexpress-try-to-pay" name="try_to_pay" value="on" checked=(settings.try_to_pay) })
                            " Ask AliExpress to pay them with the account's saved payment method"
                        </label>
                        <p class="text-sm text-muted-foreground">"Otherwise each order waits on the order page for the merchant to place it, and is paid in AliExpress."</p>
                        <div class="flex flex-col gap-1">
                            field_label(attrs: attributes! { for="aliexpress-order-phone" }, "Phone for orders whose shopper gave none")
                            input(attrs: attributes! { id="aliexpress-order-phone" name="order_phone" type="tel" autocomplete="off" class="max-w-xs" value=(settings.order_phone.as_deref().unwrap_or_default()) placeholder="01 89 76 02 12" })
                            <p class="text-sm text-muted-foreground">"AliExpress takes no order without a phone. The shopper's is used when they gave one."</p>
                        </div>
                        <div class="flex flex-col gap-1">
                            field_label(attrs: attributes! { for="aliexpress-replacement-days" }, "Days to answer an offer of replacements on a paid order")
                            input(attrs: attributes! { id="aliexpress-replacement-days" name="replacement_days" type="number" min="1" max=(timada_tenancy::MAX_REPLACEMENT_ANSWER_DAYS) step="1" inputmode="numeric" class="max-w-24" value=(replacement_days) aria-describedby="aliexpress-replacement-days-help" })
                            <p id="aliexpress-replacement-days-help" class="text-sm text-muted-foreground">"When AliExpress closes an order it had taken, the shopper is offered other products of the shop for the goods it will not send. Past these days without an answer, those goods are refunded and the rest of the order goes on. The shop has the same days to make that offer, and to place an order whose money was taken at checkout: past them with nothing offered, the goods are refunded, and an order AliExpress was never given is cancelled and refunded."</p>
                        </div>
                        <div>
                            button(size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Save orders settings")
                        </div>
                    </form>
                )
            }

            if tab == Tab::Products {
                section_card(
                    title: Some("Imported products"),
                    table(
                        attrs: attributes! { data-aliexpress-links="" },
                        table_header(
                            table_row(
                                table_head("AliExpress")
                                table_head("Product")
                                table_head("Status")
                                table_head("Last read")
                                table_head(<span class="sr-only">"Actions"</span>)
                            )
                        )
                        table_body(
                            if links.is_empty() {
                                empty_row(colspan: 5, text: "Nothing imported yet.")
                            }
                            for row in &links {
                                table_row(
                                    attrs: attributes! { data-aliexpress-link=(&row.ae_product_id) data-link-status=(&row.status) data-link-offline=(row.offline) },
                                    table_cell(
                                        <a class=(LINK) href=(format!("https://www.aliexpress.com/item/{}.html", row.ae_product_id)) rel="noopener noreferrer" target="_blank">(&row.ae_product_id)</a>
                                    )
                                    table_cell(
                                        if let Some(product_id) = &row.product_id {
                                            <a class=(LINK) href=(crate::app::t::slug::products::product_id::product_url(cx, &slug, product_id, None, None))>"Open"</a>
                                        } else { "—" }
                                    )
                                    table_cell(
                                        status_badge(tone: status_of(row).1, (status_of(row).0))
                                        if let Some(error) = &row.last_error {
                                            <p class="mt-1 text-xs text-muted-foreground" data-link-error="">(error)</p>
                                        }
                                        if row.status == "linked" && row.new_combinations > 0 {
                                            if let Some(product_id) = &row.product_id {
                                                <p class="mt-1 text-xs" data-link-new=(row.new_combinations)>
                                                    <a class=(LINK) href=(crate::app::t::slug::products::product_id::product_url(cx, &slug, product_id, None, None))>
                                                        if row.new_combinations == 1 { "1 new combination" } else { (format!("{} new combinations", row.new_combinations)) }
                                                    </a>
                                                </p>
                                            }
                                        }
                                    )
                                    table_cell(
                                        if let Some(at) = row.last_synced_at {
                                            <time datetime=(at)>(format_time(at as u64))</time>
                                        } else { "—" }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right" },
                                        if row.status == "linked" {
                                            <form method="post" action=(href!(products::link_id::sync::sync, slug: slug.clone(), products::link_id::link_id: row.id.clone()))>
                                                button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" class="h-7 px-2 text-xs" aria-label=(format!("Read {} again", row.ae_product_id)) }, "Sync now")
                                            </form>
                                        }
                                    )
                                )
                            }
                        )
                    )
                )
            }

            if tab == Tab::Settings {
                section_card(
                    title: Some(if settings.is_some() { "Change what the shop buys" } else { "Set up" }),
                    <ol class="mb-4 list-decimal space-y-1 pl-5 text-sm text-muted-foreground">
                        <li>"Link the shop to the company it sells as, on its Invoicing page."</li>
                        <li>"An owner of the company connects its AliExpress buyer account on the company's page. Every shop of the company buys through it."</li>
                        <li>"Choose here what this shop buys in, and how it prices what it imports."</li>
                    </ol>
                    <form method="post" action=(href!(configure::configure, slug: slug.clone())) class="flex max-w-xl flex-col gap-4">
                        <div class="flex flex-wrap gap-4">
                            field(
                                field_label(attrs: attributes! { for="aliexpress-country" }, "Ships to (country)")
                                input(attrs: attributes! { id="aliexpress-country" name="ship_to_country" required="" maxlength="2" class="w-24 uppercase" value=(&country) })
                            )
                            field(
                                field_label(attrs: attributes! { for="aliexpress-currency" }, "Bought in (currency)")
                                select(
                                    attrs: attributes! { id="aliexpress-currency" name="currency" class="w-28" },
                                    for code in CURRENCIES {
                                        <option value=(*code) selected=(currency == *code)>(*code)</option>
                                    }
                                )
                            )
                            field(
                                field_label(attrs: attributes! { for="aliexpress-language" }, "Worded in (language)")
                                input(attrs: attributes! { id="aliexpress-language" name="language" required="" maxlength="2" class="w-24" value=(&language) })
                            )
                        </div>
                        <fieldset>
                            <legend class="mb-2 text-sm font-medium">"Price rule (blank: price by hand)"</legend>
                            <p class="mb-3 text-sm text-muted-foreground">"One rule for every cost, or one per cost band: a cost takes the first band reaching it, and any higher cost takes the last row. A price never falls below the one at the end of a lower band. A blank band is dropped."</p>
                            table(
                                attrs: attributes! { data-aliexpress-bands="" },
                                table_header(
                                    table_row(
                                        table_head("Costs up to")
                                        table_head("Multiply the cost by")
                                        table_head("Then add")
                                        table_head("Round")
                                    )
                                )
                                table_body(
                                    for band in &bands {
                                        table_row(
                                            attrs: attributes! { data-aliexpress-band=(band.n) },
                                            table_cell(
                                                input(attrs: attributes! { name=(band.input_name("up_to")) inputmode="decimal" placeholder="30.00" class="w-28" value=(&band.up_to) aria-label=(format!("{}: costs up to", band.name())) })
                                            )
                                            table_cell(
                                                input(attrs: attributes! { name=(band.input_name("multiplier")) inputmode="decimal" placeholder="2.5" class="w-28" value=(&band.rule.multiplier) aria-label=(format!("{}: multiplier", band.name())) })
                                            )
                                            table_cell(
                                                input(attrs: attributes! { name=(band.input_name("plus")) inputmode="decimal" placeholder="1.00" class="w-28" value=(&band.rule.plus) aria-label=(format!("{}: amount added", band.name())) })
                                            )
                                            table_cell(
                                                select(
                                                    attrs: attributes! { name=(band.input_name("rounding")) class="w-48" aria-label=(format!("{}: rounding", band.name())) },
                                                    for (value, label) in ROUNDINGS {
                                                        <option value=(value) selected=(band.rule.rounding == value)>(label)</option>
                                                    }
                                                )
                                            )
                                        )
                                    }
                                    table_row(
                                        attrs: attributes! { data-aliexpress-band="above" },
                                        table_cell(
                                            <span class="text-sm" id="aliexpress-above">
                                                if bands.len() > 1 { "Any higher cost" } else { "Every cost" }
                                            </span>
                                        )
                                        table_cell(
                                            input(attrs: attributes! { id="aliexpress-multiplier" name="multiplier" inputmode="decimal" placeholder="2.5" class="w-28" value=(&fields.multiplier) aria-label="Multiply the cost by" })
                                        )
                                        table_cell(
                                            input(attrs: attributes! { id="aliexpress-plus" name="plus" inputmode="decimal" placeholder="1.00" class="w-28" value=(&fields.plus) aria-label="Then add" })
                                        )
                                        table_cell(
                                            select(
                                                attrs: attributes! { id="aliexpress-rounding" name="rounding" class="w-48" aria-label="Round" },
                                                for (value, label) in ROUNDINGS {
                                                    <option value=(value) selected=(fields.rounding == value)>(label)</option>
                                                }
                                            )
                                        )
                                    )
                                )
                            )
                        </fieldset>
                        field(
                            field_label(attrs: attributes! { for="aliexpress-tolerance" }, "Price tolerance (%)")
                            input(attrs: attributes! { id="aliexpress-tolerance" name="price_tolerance" inputmode="decimal" placeholder="0" class="w-24" value=(&price_tolerance) aria-describedby="aliexpress-tolerance-help" })
                            <p class="text-sm text-muted-foreground" id="aliexpress-tolerance-help">"A read leaves a price alone while what the rule gives is within this much of it, so a small move in the cost neither changes the price nor stops a shopper at checkout. It holds the same way for the prices of a country priced from the supplier's cost there. Blank: every price follows its rule. Sync now always follows it."</p>
                        )
                        <div class="flex flex-col gap-1">
                            <label class="flex items-center gap-2 text-sm">
                                checkbox(attrs: attributes! { id="aliexpress-duty-paid" name="duty_paid" value="on" checked=(duty_paid) aria-describedby="aliexpress-duty-paid-help" })
                                " AliExpress charges this shop's orders duty paid"
                            </label>
                            <p class="text-sm text-muted-foreground" id="aliexpress-duty-paid-help">"For a shop that buys for a country outside the EU. Unticked, what the border takes there is what the shop's Costs page says (a share of what the goods cost, an amount per parcel), which a price rule prices from with the cost; goods AliExpress ships from inside the country pay none. Ticked, what AliExpress asks is taken to hold it already, and nothing is added. Compare an order's total on AliExpress with what its product page asked to know which it is. Into the EU, AliExpress adds the EU's charges to the order and they are counted whatever this says."</p>
                        </div>
                        <div>
                            button(attrs: attributes! { type="submit" }, "Save")
                        </div>
                    </form>
                )
                if settings.is_some() {
                    section_card(
                        title: Some("Stop importing"),
                        description: Some("Nothing more is imported or read from AliExpress until the shop is set up again."),
                        <form method="post" action=(href!(remove::remove, slug: slug.clone()))>
                            button(variant: ButtonVariant::Destructive, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Stop importing")
                        </form>
                    )
                }
            }
        )
    })
}
