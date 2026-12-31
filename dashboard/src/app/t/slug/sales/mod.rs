//! `/t/{slug}/sales`: what the shop sold over a period, for members with
//! `orders:read`: its revenue, orders, average basket, refunds and profit,
//! then the same by the channel that brought the shopper, by product (the
//! best sellers) and by category. Summed from the orders read model, a
//! moment behind the orders themselves; the days are the shop's own
//! (its time zone).
//!
//! A shop that delivers in the United States also reads what it sold into
//! each state since the year began, by amount and by number of sales: what
//! a state's sales tax threshold is set against (#869), beside the threshold
//! the operator keeps and where the sales stand against it
//! (`crate::sales_tax`). Whatever the period shown: the thresholds are a
//! year's.
//!
//! With a Google Ads account connected, the report also sets what the ads
//! cost against what the orders they brought were paid
//! (`crate::sales_report`): for the shop, by kind of click (paid or not),
//! by product and by category, each beside its break-even.
//!
//! The same sales are read by the kind of channel that brought the shopper
//! (`crate::sales_report::kinds`, #974): paid search, organic search, AI
//! assistants, social networks, mail, other sites, or nothing said; the
//! assistants one by one, and for the kind picked (`?kind=`), the products
//! its orders bought and the pages of the shop they landed on. Orders only:
//! the shop counts no visits.
//!
//! The same sales are read by the country they were delivered in, each
//! beside what its own campaigns cost (`crate::sales_report::countries`,
//! #965): a country that was just opened is judged on its own. Then each
//! country since the day it was opened, up to the last day shown: what it
//! cost against what it left, and the day the two crossed
//! (`crate::sales_report::opening`).

pub mod export;

use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};
use timada_catalog::format_money;
use timada_orders::{
    ChannelKind, Period, Standing, UNITED_STATES, best_sellers, known_assistants,
    sales_by_category, sales_by_source, sales_totals, us_state_name,
};
use timada_tenancy::PERMISSION_ORDERS_READ;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::t::slug::ads::ratio;
use crate::components::button::button_variants;
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::export::{schedule_card, schedule_view};
use crate::sales_report::countries::{campaign_countries, country_report};
use crate::sales_report::kinds::{BoughtRow, LandingRow};
use crate::sales_report::opening::openings;
use crate::sales_report::{AdReport, ItemRow, Paid, Verdict, ad_report};
use crate::sales_tax::{Thresholds, standings, threshold_label};
use crate::ui::{
    LINK, Shell, Tone, document, empty_row, fact, facts, filter_bar, icons, jump_link, notice,
    page_header, section_card, signed_money, status_badge,
};

/// How many products the best sellers list, in each currency.
const BEST_SELLERS: i64 = 20;
/// How many products are listed against what their ads cost.
const AD_PRODUCTS: usize = 50;
/// How many products, and how many landing pages, a kind of channel lists.
const KIND_ROWS: usize = 20;
/// The periods offered, in days up to today, with what the menu calls them.
const SPANS: [(u32, &str); 4] = [
    (7, "Last 7 days"),
    (30, "Last 30 days"),
    (90, "Last 90 days"),
    (365, "Last 12 months"),
];
/// The span a page without a choice shows.
const DEFAULT_SPAN: u32 = 30;

#[topcoat::router::query_params(error = bad_request)]
pub struct SalesQuery {
    /// One of [`SPANS`], in days; anything else is the default, unless the
    /// two dates below are given.
    days: Option<String>,
    /// The first and the last day, `YYYY-MM-DD`, both included.
    from: Option<String>,
    to: Option<String>,
    /// The kind of channel whose products and landing pages are listed
    /// ([`ChannelKind::key`]); the AI assistants without one.
    kind: Option<String>,
    /// A flash from the schedule's form.
    error: Option<String>,
    message: Option<String>,
}

/// The days a report covers, in the shop's zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Days {
    pub first: Date,
    pub last: Date,
    /// The span picked from the menu; `None` for dates typed in.
    span: Option<u32>,
}

impl Days {
    /// What the query asks for, `today` being the shop's: two dates in
    /// order when both are given, else a span ending today.
    pub fn of(query: &SalesQuery, today: Date) -> Self {
        let date = |value: &Option<String>| value.as_deref()?.trim().parse::<Date>().ok();
        if let (Some(first), Some(last)) = (date(&query.from), date(&query.to))
            && first <= last
        {
            return Self {
                first,
                last,
                span: None,
            };
        }
        let span = query
            .days
            .as_deref()
            .and_then(|days| days.parse::<u32>().ok())
            .filter(|days| SPANS.iter().any(|(span, _)| span == days))
            .unwrap_or(DEFAULT_SPAN);
        Self {
            first: today
                .checked_sub((i64::from(span) - 1).days())
                .unwrap_or(today),
            last: today,
            span: Some(span),
        }
    }

    pub fn period(&self, zone: &TimeZone) -> Period {
        period_of_days(zone, self.first, self.last)
    }
}

/// From the first day's midnight to the midnight after the last, as the
/// shop's clocks have them.
pub(crate) fn period_of_days(zone: &TimeZone, first: Date, last: Date) -> Period {
    let midnight = |day: Date| {
        day.to_zoned(zone.clone())
            .map_or(0, |start| start.timestamp().as_second())
    };
    Period {
        from: midnight(first),
        to: midnight(last.tomorrow().unwrap_or(last)),
    }
}

/// The days an export's address names.
#[derive(serde::Serialize)]
struct ExportDays<'a> {
    from: &'a str,
    to: &'a str,
}

/// How far a return is from its break-even, signed: `+0.83`, `-1.20`.
fn gap(hundredths: Option<i64>) -> String {
    match hundredths {
        Some(gap) => format!(
            "{}{}.{:02}",
            if gap < 0 { "-" } else { "+" },
            gap.abs() / 100,
            gap.abs() % 100
        ),
        None => "None".to_owned(),
    }
}

fn verdict_tone(verdict: Verdict) -> Tone {
    match verdict {
        Verdict::Earns => Tone::Success,
        Verdict::Costs => Tone::Danger,
        Verdict::NotKnown => Tone::Neutral,
    }
}

/// What the period's orders lost to a supplier that could not fill them,
/// and what the replacements offered kept of it: `3 goods in the period's
/// orders; replacements offered for 2: 1 taken, 1 refunded`.
fn supplier_gaps(total: &timada_orders::SalesTotals) -> String {
    let goods = match total.unfilled {
        1 => "1 product of an order".to_owned(),
        n => format!("{n} products of the period's orders"),
    };
    if total.replacements_offered == 0 {
        return format!("{goods}; no replacement offered");
    }
    let waiting =
        total.replacements_offered - total.replacements_accepted - total.replacements_refunded;
    let mut said = format!(
        "{goods}; replacements offered for {}: {} taken, {} refunded",
        total.replacements_offered, total.replacements_accepted, total.replacements_refunded
    );
    if waiting > 0 {
        said.push_str(&format!(", {waiting} not answered"));
    }
    said
}

/// What a row left, or that it is not known: `costed` of its `all` (orders
/// or things sold) kept their costs.
fn profit_label(profit_cents: i64, costed: i64, all: i64, currency: &str) -> String {
    match costed {
        0 => "Not told".to_owned(),
        costed if costed == all => signed_money(profit_cents, currency),
        costed => format!(
            "{} on {costed} of {all}",
            signed_money(profit_cents, currency)
        ),
    }
}

/// What the ad spend is set against in *Totals*: the sales of every
/// currency, as « Paid and free » counts them, since the ads were paid
/// for all of them.
struct AfterAds {
    /// Sales were left out for want of a rate: nothing is told.
    left_out: bool,
    orders: i64,
    costed_orders: i64,
    profit_cents: i64,
}

impl AfterAds {
    /// From the report's channels, which hold the sales in another
    /// currency at their day's rate; a shop that sold in the ads' currency
    /// alone keeps its totals as they are.
    fn of(ads: &AdReport, totals: &[timada_orders::SalesTotals]) -> Self {
        let own = totals.iter().find(|total| total.currency == ads.currency);
        if ads.converted.is_empty() && ads.left_out.is_empty() {
            return Self {
                left_out: false,
                orders: own.map_or(0, |total| total.orders),
                costed_orders: own.map_or(0, |total| total.costed_orders),
                profit_cents: own.map_or(0, |total| total.profit_cents),
            };
        }
        let sum = |of: fn(&crate::sales_report::ChannelRow) -> i64| -> i64 {
            ads.channels.iter().map(of).sum()
        };
        Self {
            left_out: !ads.left_out.is_empty(),
            orders: sum(|row| row.orders),
            costed_orders: sum(|row| row.costed_orders),
            profit_cents: sum(|row| row.profit_cents),
        }
    }
}

/// A kind of channel in the middle of a sentence.
fn kind_phrase(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::PaidSearch => "paid search",
        ChannelKind::OtherPaid => "the other paid clicks",
        ChannelKind::OrganicSearch => "organic search",
        ChannelKind::Assistant => "the AI assistants",
        ChannelKind::Social => "the social networks",
        ChannelKind::Mail => "mail",
        ChannelKind::Referral => "the other sites",
        ChannelKind::Direct => "the direct visits",
    }
}

/// How long a country has been open: `1 day`, `12 days`.
fn days_label(days: i64) -> String {
    match days {
        1 => "1 day".to_owned(),
        days => format!("{days} days"),
    }
}

/// How long after its opening a country paid for itself.
fn after_label(days: i64) -> String {
    match days {
        0 => "the day it opened".to_owned(),
        1 => "1 day after it opened".to_owned(),
        days => format!("{days} days after it opened"),
    }
}

fn standing_key(standing: Standing) -> &'static str {
    match standing {
        Standing::Under => "under",
        Standing::Near => "near",
        Standing::Passed => "passed",
    }
}

fn standing_label(standing: Standing) -> &'static str {
    match standing {
        Standing::Under => "Under",
        Standing::Near => "Near",
        Standing::Passed => "Passed",
    }
}

fn standing_tone(standing: Standing) -> Tone {
    match standing {
        Standing::Under => Tone::Neutral,
        Standing::Near => Tone::Warning,
        Standing::Passed => Tone::Danger,
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ORDERS_READ)
        .await?;
    let query = query_params::<SalesQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let schedule = schedule_view(cx, &access, timada_orders::ExportKind::Sales).await?;
    let ships_to_us = super::shipping::orders(&access)?
        .shipping_methods()
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .iter()
        .any(|method| {
            method
                .countries
                .iter()
                .any(|country| country == UNITED_STATES)
        });
    let store = access.executor()?.clone();
    let TenantAccess { tenant, .. } = access;
    let zone = TimeZone::get(tenant.shop_time_zone()).unwrap_or(TimeZone::UTC);
    let today = Timestamp::now().to_zoned(zone.clone()).date();
    let days = Days::of(query, today);
    let period = days.period(&zone);
    let db = context::<Db>(cx);
    let totals = sales_totals(db, &tenant.id, period)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let sources = sales_by_source(db, &tenant.id, period)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // A currency at a time, the one most orders were paid in first.
    let mut sellers = Vec::new();
    for total in &totals {
        sellers.extend(
            best_sellers(db, &tenant.id, period, &total.currency, BEST_SELLERS)
                .await
                .map_err(topcoat::Error::from_anyhow)?,
        );
    }
    let categories = sales_by_category(db, &tenant.id, period)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // The year so far, whatever the days asked for.
    let year_began = today.first_of_year();
    let thresholds = Thresholds::of(&context::<crate::config::Config>(cx).us_sales_tax);
    let rates = context::<std::sync::Arc<dyn crate::ecb::EuroRates>>(cx);
    let year = period_of_days(&zone, year_began, today);
    let year_began = year_began.to_string();
    let today = today.to_string();
    let states = standings(db, rates.as_ref(), &thresholds, &tenant.id, year, &today)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let dollars = |cents: u64| format_money(cents, "USD");
    let money = |cents: i64, currency: &str| format_money(cents.max(0) as u64, currency);
    let slug = tenant.slug.clone();
    let first = days.first.to_string();
    let last = days.last.to_string();
    let title = format!("Sales report · {}", tenant.name);
    let ads = ad_report(db, Some(rates.as_ref()), &tenant.id, period, &first, &last)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let after_ads = AfterAds::of(&ads, &totals);
    let several = totals.len() > 1;
    let campaigns = campaign_countries(&store, &tenant.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let by_country = country_report(
        db,
        Some(rates.as_ref()),
        &campaigns,
        &tenant.id,
        period,
        (&first, &last),
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?;
    let opened = openings(db, Some(rates.as_ref()), &campaigns, &tenant.id, &last)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let ads_page = href!(super::ads::index, slug: slug.clone()).resolve(cx);
    let campaigns_page = href!(super::ads::campaigns::index, slug: slug.clone()).resolve(cx);
    let free_share = ads
        .free_share_bps()
        .map(|bps| format!("{}.{} %", bps / 100, (bps % 100) / 10));
    let kind = query
        .kind
        .as_deref()
        .and_then(ChannelKind::of_key)
        .unwrap_or(ChannelKind::Assistant);
    let kind_rows: Vec<(
        ChannelKind,
        crate::sales_report::kinds::Sums,
        String,
        String,
    )> = ads
        .kinds
        .rows
        .iter()
        .map(|row| {
            (
                row.kind,
                row.sums.clone(),
                ads.kinds
                    .share_bps(row.kind)
                    .map(|bps| format!("{}.{} %", bps / 100, (bps % 100) / 10))
                    .unwrap_or_default(),
                format!("?from={first}&to={last}&kind={}#sales-kind", row.kind.key()),
            )
        })
        .collect();
    let assistants = ads.kinds.assistants.clone();
    let assistants_known = known_assistants().collect::<Vec<_>>().join(", ");
    let kind_products: Vec<BoughtRow> = ads
        .kinds
        .products_of(kind)
        .take(KIND_ROWS)
        .cloned()
        .collect();
    let kind_landings: Vec<LandingRow> = ads
        .kinds
        .landings_of(kind)
        .take(KIND_ROWS)
        .cloned()
        .collect();
    let by_assistant = kind == ChannelKind::Assistant;
    let kind_title = format!("What {} sold", kind_phrase(kind));
    let ad_products: Vec<ItemRow> = ads.products.iter().take(AD_PRODUCTS).cloned().collect();
    let ad_categories: Vec<ItemRow> = ads.categories.clone();
    let export_url = href!(export::export, slug: slug.clone())
        .query(ExportDays {
            from: &first,
            to: &last,
        })
        .resolve(cx);
    let year_export_url = href!(export::export, slug: slug.clone())
        .query(ExportDays {
            from: &year_began,
            to: &today,
        })
        .resolve(cx);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "sales"),
            page_header(
                title: "Sales report",
                subtitle: Some("What the orders placed over a period add up to. An order counts from the day it is placed, on the shop's clock, and for nothing once cancelled; its refunds count with it, whenever they were made."),
                jump_link(label: "Export", target: "export", symbol: Some(icons::ARROW_DOWN))
            )

            notice(error: query.error.as_deref(), message: query.message.as_deref())

            section_card(
                filter_bar(
                    <label class="text-sm" for="sales-days">"Period"</label>
                    select(
                        attrs: attributes! { id="sales-days" name="days" class="w-44" },
                        for (span, label) in SPANS {
                            <option value=(span) selected=(days.span == Some(span))>(label)</option>
                        }
                        if days.span.is_none() {
                            <option value="" selected="">"The dates beside"</option>
                        }
                    )
                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Show")
                )
                filter_bar(
                    <label class="text-sm" for="sales-from">"From"</label>
                    input(attrs: attributes! { id="sales-from" name="from" type="date" class="w-44" value=(&first) required="" })
                    <label class="text-sm" for="sales-to">"To"</label>
                    input(attrs: attributes! { id="sales-to" name="to" type="date" class="w-44" value=(&last) required="" })
                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Show these days")
                )
                <p class="text-sm text-muted-foreground" data-sales-period="">
                    "From " <time datetime=(&first)>(&first)</time> " to " <time datetime=(&last)>(&last)</time> ", both included."
                </p>
            )

            if totals.is_empty() {
                section_card(
                    title: Some("Totals"),
                    <p class="text-sm text-muted-foreground" data-sales-empty="">"No order was placed over these days."</p>
                )
            }
            for total in &totals {
                section_card(
                    title: Some("Totals"),
                    description: Some("Revenue is what the orders were paid: goods, less discounts, plus shipping, VAT included. Profit is told for the orders that kept what each of their goods cost, their refunds taken off."),
                    attrs: attributes! { data-sales-totals=(&total.currency) },
                    facts(
                        fact(term: "Orders", attrs: attributes! { data-sales-orders=(total.orders) }, (total.orders))
                        fact(term: "Revenue", attrs: attributes! { data-sales-revenue=(total.revenue_cents) }, (money(total.revenue_cents, &total.currency)))
                        fact(term: "Average basket", (total.average_basket_cents().map_or_else(|| "None".to_owned(), |cents| money(cents, &total.currency))))
                        fact(term: "Refunds", attrs: attributes! { data-sales-refunds=(total.refunded_cents) }, (money(total.refunded_cents, &total.currency)))
                        fact(term: "After refunds", (signed_money(total.net_cents(), &total.currency)))
                        fact(term: "Items sold", (total.items))
                        fact(term: "Cancelled", (total.cancelled))
                        if total.unfilled > 0 {
                            fact(
                                term: "Supplier could not fill",
                                attrs: attributes! {
                                    data-sales-unfilled=(total.unfilled)
                                    data-sales-replacements-offered=(total.replacements_offered)
                                    data-sales-replacements-accepted=(total.replacements_accepted)
                                    data-sales-replacements-refunded=(total.replacements_refunded)
                                },
                                (supplier_gaps(total))
                            )
                        }
                        fact(
                            term: "Profit",
                            attrs: attributes! { data-sales-profit=(if total.costed_orders > 0 { total.profit_cents.to_string() } else { String::new() }) },
                            if total.costed_orders == 0 {
                                "Not told: no order of these days kept what its goods cost. Say it on each product's Cost & margin tab."
                            } else {
                                (profit_label(total.profit_cents, total.costed_orders, total.orders, &total.currency))
                                if total.costed_orders < total.orders { " orders" }
                            }
                        )
                        if ads.connected && ads.currency == total.currency {
                            fact(term: "Ad spend", attrs: attributes! { data-sales-ad-spend=(ads.spend_cents) }, (money(ads.spend_cents, &total.currency)) " on Google Ads" if several { ", for every currency's sales" })
                            fact(
                                term: "Profit after ads",
                                attrs: attributes! {
                                    data-sales-after-ads=(if after_ads.left_out || after_ads.costed_orders == 0 { String::new() } else { (after_ads.profit_cents - ads.spend_cents).to_string() })
                                    data-sales-after-ads-left-out=(ads.left_out.join(" "))
                                },
                                if after_ads.left_out {
                                    "Not told: the ads were paid for the sales of every currency, and no exchange rate says what the ones in " (ads.left_out.join(", ")) " were worth on their day."
                                } else if after_ads.costed_orders == 0 {
                                    "Not told"
                                } else {
                                    (profit_label(after_ads.profit_cents - ads.spend_cents, after_ads.costed_orders, after_ads.orders, &total.currency))
                                    if after_ads.costed_orders < after_ads.orders { " orders" }
                                    if !ads.converted.is_empty() {
                                        ", the sales in " (ads.converted.join(", ")) " counted at their day's rate"
                                    }
                                }
                            )
                        }
                    )
                )
            }

            section_card(
                title: Some("Paid and free"),
                description: Some("The orders by the kind of click that brought the shopper last: an ad of Google Ads, another paid click (its campaign's medium says cpc, ppc, paid…), or none. The return is what the orders were paid for 1 spent; what is left after ads is told when every order of the row kept what its goods cost."),
                attrs: attributes! { data-sales-ads=(if ads.connected { "connected" } else { "none" }) },
                if !ads.connected {
                    <p class="mb-4 text-sm text-muted-foreground">
                        "No ad spend is read for this shop: connect its Google Ads account on the "
                        <a href=(&ads_page) class=(LINK)>"Google Ads"</a>
                        " page and what its clicks cost is set against these sales."
                    </p>
                }
                if let Some(share) = &free_share {
                    <p class="mb-4 text-sm" data-sales-free-share="">(share) " of the revenue came without a paid click."</p>
                }
                if !ads.converted.is_empty() {
                    <p class="mb-4 text-sm text-muted-foreground" data-sales-converted=(ads.converted.join(" "))>
                        "With the sales in " (ads.converted.join(", ")) ", each counted in " (&ads.currency) " at the euro reference rate of the day it was placed."
                    </p>
                }
                if let Some(day) = &ads.spend_from {
                    <p class="mb-4 text-sm text-muted-foreground" data-sales-spend-from=(day)>
                        "Google Ads' spend is held from " (day) ": the sales before it are set against no spend, and the return reads higher than it was."
                    </p>
                }
                if let Some(day) = &ads.spend_read_to {
                    <p class="mb-4 text-sm text-muted-foreground" data-sales-spend-to=(day)>
                        if ads.spend_unread {
                            "Google Ads' spend is read up to " (day) ": no day of this period has its spend yet."
                        } else {
                            "Google Ads' spend is read up to " (day) ": the days after it count no spend yet."
                        }
                    </p>
                }
                if !ads.left_out.is_empty() {
                    <p class="mb-4 text-sm text-muted-foreground" data-sales-left-out=(ads.left_out.join(" "))>
                        "Without the sales in " (ads.left_out_said.join(", ")) ": no rate read for them."
                    </p>
                }
                table(
                    attrs: attributes! { data-sales-channels=(&ads.currency) },
                    table_header(
                        table_row(
                            table_head("Click")
                            table_head(attrs: attributes! { class="text-right" }, "Orders")
                            table_head(attrs: attributes! { class="text-right" }, "Revenue")
                            table_head(attrs: attributes! { class="text-right" }, "Ad spend")
                            table_head(attrs: attributes! { class="text-right" }, "Return")
                            table_head(attrs: attributes! { class="text-right" }, "Profit")
                            table_head(attrs: attributes! { class="text-right" }, "After ads")
                        )
                    )
                    table_body(
                        if ads.channels.is_empty() {
                            empty_row(colspan: 7, text: "Nothing sold or spent over these days.")
                        }
                        for row in &ads.channels {
                            table_row(
                                attrs: attributes! { data-sales-channel=(row.key()) },
                                table_cell((row.label()))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-orders=(row.orders) }, (row.orders))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.revenue_cents, &ads.currency)))
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" data-spend=(row.spend_cents.map(|cents| cents.to_string()).unwrap_or_default()) },
                                    if let Some(spend) = row.spend_cents {
                                        (money(spend, &ads.currency))
                                    } else if row.paid == Paid::Other {
                                        "Not read"
                                    }
                                )
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-return="" }, if row.spend_cents.is_some() { (ratio(row.return_hundredths())) })
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (profit_label(row.profit_cents, row.costed_orders, row.orders, &ads.currency)))
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" data-after-ads=(row.after_ads_cents().map(|cents| cents.to_string()).unwrap_or_default()) },
                                    if let Some(left) = row.after_ads_cents() {
                                        (signed_money(left, &ads.currency))
                                    }
                                )
                            )
                        }
                    )
                )
            )

            section_card(
                title: Some("By kind of channel"),
                description: Some("The orders by what brought the shopper last: a paid click from a search engine, another paid click, a search engine's own results, an AI assistant, a social network, a mail, a link on another site, or nothing said. Only orders are read: the shop counts no visits, so a channel that brings visitors who do not buy does not show here. A shopper who did not allow measuring, and an assistant that opens the shop without saying where it comes from, count as direct."),
                attrs: attributes! { data-sales-kinds=(&ads.currency) },
                table(
                    table_header(
                        table_row(
                            table_head("Kind of channel")
                            table_head(attrs: attributes! { class="text-right" }, "Orders")
                            table_head(attrs: attributes! { class="text-right" }, "Revenue")
                            table_head(attrs: attributes! { class="text-right" }, "Share")
                            table_head(attrs: attributes! { class="text-right" }, "Refunds")
                            table_head(attrs: attributes! { class="text-right" }, "Profit")
                        )
                    )
                    table_body(
                        if kind_rows.is_empty() {
                            empty_row(colspan: 6, text: "Nothing sold over these days.")
                        }
                        for (row_kind, sums, share, detail) in &kind_rows {
                            table_row(
                                attrs: attributes! { data-sales-kind=(row_kind.key()) },
                                table_cell(<a href=(detail) class=(LINK)>(row_kind.label())</a>)
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-orders=(sums.orders) }, (sums.orders))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-revenue=(sums.revenue_cents) }, (money(sums.revenue_cents, &ads.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (share))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(sums.refunded_cents, &ads.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (profit_label(sums.profit_cents, sums.costed_orders, sums.orders, &ads.currency)))
                            )
                        }
                    )
                )
            )

            section_card(
                title: Some("AI assistants"),
                description: Some("The orders an AI assistant brought, assistant by assistant: known by the address it tags its links with, or by the site the shopper came from."),
                attrs: attributes! { data-sales-assistants=(&ads.currency) },
                table(
                    table_header(
                        table_row(
                            table_head("Assistant")
                            table_head(attrs: attributes! { class="text-right" }, "Orders")
                            table_head(attrs: attributes! { class="text-right" }, "Revenue")
                            table_head(attrs: attributes! { class="text-right" }, "Refunds")
                            table_head(attrs: attributes! { class="text-right" }, "Profit")
                        )
                    )
                    table_body(
                        if assistants.is_empty() {
                            empty_row(colspan: 5, text: "No order came from an AI assistant over these days.")
                        }
                        for row in &assistants {
                            table_row(
                                attrs: attributes! { data-sales-assistant=(row.name) },
                                table_cell((row.name))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-orders=(row.sums.orders) }, (row.sums.orders))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-revenue=(row.sums.revenue_cents) }, (money(row.sums.revenue_cents, &ads.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.sums.refunded_cents, &ads.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (profit_label(row.sums.profit_cents, row.sums.costed_orders, row.sums.orders, &ads.currency)))
                            )
                        }
                    )
                )
                <p class="mt-4 text-sm text-muted-foreground">"The assistants told apart: " (&assistants_known) "."</p>
            )

            section_card(
                title: Some(&kind_title),
                description: Some("The products the orders of one kind of channel bought, by what their lines were sold for, and the pages of the shop their shoppers landed on, by the orders that followed. A page's orders are told in the currency they were paid in."),
                attrs: attributes! { id="sales-kind" data-sales-kind-detail=(kind.key()) },
                filter_bar(
                    <input type="hidden" name="from" value=(&first)>
                    <input type="hidden" name="to" value=(&last)>
                    <label class="text-sm" for="sales-kind-of">"Kind of channel"</label>
                    select(
                        attrs: attributes! { id="sales-kind-of" name="kind" class="w-56" },
                        for each in ChannelKind::ALL {
                            <option value=(each.key()) selected=(each == kind)>(each.label())</option>
                        }
                    )
                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Show this kind")
                )
                table(
                    attrs: attributes! { data-sales-kind-products="" },
                    table_header(
                        table_row(
                            table_head("Product")
                            if by_assistant {
                                table_head("Assistant")
                            }
                            table_head(attrs: attributes! { class="text-right" }, "Sold")
                            table_head(attrs: attributes! { class="text-right" }, "Sales")
                            table_head(attrs: attributes! { class="text-right" }, "Profit")
                        )
                    )
                    table_body(
                        if kind_products.is_empty() {
                            empty_row(colspan: 5, text: "Nothing sold through this kind of channel over these days.")
                        }
                        for row in &kind_products {
                            table_row(
                                attrs: attributes! { data-sales-kind-product=(&row.product_id) },
                                table_cell((&row.name))
                                if by_assistant {
                                    table_cell((row.channel.assistant.unwrap_or("")))
                                }
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-quantity=(row.quantity) }, (row.quantity))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.sales_cents, &ads.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (profit_label(row.profit_cents, row.costed_quantity, row.quantity, &ads.currency)))
                            )
                        }
                    )
                )
                table(
                    attrs: attributes! { class="mt-6" data-sales-kind-landings="" },
                    table_header(
                        table_row(
                            table_head("Landing page")
                            if by_assistant {
                                table_head("Assistant")
                            }
                            table_head(attrs: attributes! { class="text-right" }, "Orders")
                            table_head(attrs: attributes! { class="text-right" }, "Revenue")
                        )
                    )
                    table_body(
                        if kind_landings.is_empty() {
                            empty_row(colspan: 4, text: "No order came through this kind of channel over these days.")
                        }
                        for row in &kind_landings {
                            table_row(
                                attrs: attributes! { data-sales-kind-landing=(row.landing.as_deref().unwrap_or("")) },
                                table_cell((row.landing.as_deref().unwrap_or("Not said")))
                                if by_assistant {
                                    table_cell((row.channel.assistant.unwrap_or("")))
                                }
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-orders=(row.orders) }, (row.orders))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.revenue_cents, &row.currency)))
                            )
                        }
                    )
                )
            )

            section_card(
                title: Some("By country"),
                description: Some("The orders by the country they were delivered in, each beside what its own campaigns cost on Google Ads over the same days. The return is what the orders an ad brought there were paid for 1 spent, and the break-even what has to be sold there for 1 left before ads, from the country's own orders: a return above it earns. What is left after ads is the profit of every order delivered there less that spend, told when each of them kept what its goods cost. A campaign made for several countries counts whole for the shop's home country."),
                attrs: attributes! { data-sales-countries=(&by_country.currency) },
                table(
                    table_header(
                        table_row(
                            table_head("Country")
                            table_head(attrs: attributes! { class="text-right" }, "Orders")
                            table_head(attrs: attributes! { class="text-right" }, "Revenue")
                            table_head(attrs: attributes! { class="text-right" }, "Refunds")
                            table_head(attrs: attributes! { class="text-right" }, "Profit")
                            table_head(attrs: attributes! { class="text-right" }, "Ad spend")
                            table_head(attrs: attributes! { class="text-right" }, "Return")
                            table_head(attrs: attributes! { class="text-right" }, "Break-even")
                            table_head(attrs: attributes! { class="text-right" }, "After ads")
                        )
                    )
                    table_body(
                        if by_country.rows.is_empty() {
                            empty_row(colspan: 9, text: "Nothing sold or spent over these days.")
                        }
                        for row in &by_country.rows {
                            table_row(
                                attrs: attributes! { data-sales-country=(row.key()) },
                                table_cell(
                                    (row.name())
                                    if let Some(code) = &row.country {
                                        " " <span class="text-muted-foreground">(code)</span>
                                    }
                                )
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-orders=(row.orders) }, (row.orders))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-revenue=(row.revenue_cents) }, (money(row.revenue_cents, &by_country.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-refunds=(row.refunded_cents) }, (money(row.refunded_cents, &by_country.currency)))
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" data-profit=(if row.costed_orders > 0 { row.profit_cents.to_string() } else { String::new() }) },
                                    if row.orders > 0 {
                                        (profit_label(row.profit_cents, row.costed_orders, row.orders, &by_country.currency))
                                    }
                                )
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" data-spend=(row.spend_cents.map(|cents| cents.to_string()).unwrap_or_default()) },
                                    if let Some(spend) = row.spend_cents {
                                        (money(spend, &by_country.currency))
                                    } else if by_country.connected {
                                        "No campaign"
                                    }
                                )
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-return="" }, if row.spend_cents.is_some() { (ratio(row.return_hundredths())) })
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-break-even=(row.break_even_hundredths().map(|even| even.to_string()).unwrap_or_default()) }, if row.orders > 0 { (ratio(row.break_even_hundredths())) })
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" data-after-ads=(row.after_ads_cents().map(|cents| cents.to_string()).unwrap_or_default()) },
                                    if let Some(left) = row.after_ads_cents() {
                                        (signed_money(left, &by_country.currency))
                                    }
                                )
                            )
                        }
                    )
                )
                if by_country.other_spend_cents > 0 {
                    <p class="mt-4 text-sm text-muted-foreground" data-sales-other-spend=(by_country.other_spend_cents)>
                        (money(by_country.other_spend_cents, &by_country.currency))
                        " more went to campaigns that were not created from the "
                        <a href=(&campaigns_page) class=(LINK)>"campaigns page"</a>
                        ": they say no country, and count in none."
                    </p>
                }
                if !by_country.converted.is_empty() {
                    <p class="mt-4 text-sm text-muted-foreground" data-sales-countries-converted=(by_country.converted.join(" "))>
                        "With the sales in " (by_country.converted.join(", ")) ", each counted in " (&by_country.currency) " at the euro reference rate of the day it was placed."
                    </p>
                }
                if !by_country.left_out.is_empty() {
                    <p class="mt-4 text-sm text-muted-foreground" data-sales-countries-left-out=(by_country.left_out.join(" "))>
                        "Without the sales in " (by_country.left_out_said.join(", ")) ": no rate read for them."
                    </p>
                }
            )

            if !opened.rows.is_empty() {
                section_card(
                    title: Some("Since each country opened"),
                    description: Some("A country is opened the first day one of its own campaigns cost something. From that day to the last day shown: what its campaigns cost, and what the orders delivered there left before ads (goods, shipping, fees and VAT taken off, their refunds too), for the orders that kept what their goods cost. It has paid for itself the first day what it left since the opening reached what it cost; where it stands now is told beside, and the furthest it fell behind, which is what opening it took."),
                    attrs: attributes! { data-sales-opened=(&opened.currency) },
                    table(
                        table_header(
                            table_row(
                                table_head("Country")
                                table_head("Opened")
                                table_head(attrs: attributes! { class="text-right" }, "Orders")
                                table_head(attrs: attributes! { class="text-right" }, "Ad spend")
                                table_head(attrs: attributes! { class="text-right" }, "Left before ads")
                                table_head(attrs: attributes! { class="text-right" }, "Ahead or behind")
                                table_head(attrs: attributes! { class="text-right" }, "Furthest behind")
                                table_head("Paid for itself")
                            )
                        )
                        table_body(
                            for row in &opened.rows {
                                table_row(
                                    attrs: attributes! { data-sales-opened-country=(&row.country) },
                                    table_cell((row.name()) " " <span class="text-muted-foreground">(&row.country)</span>)
                                    table_cell(
                                        attrs: attributes! { data-opened-on=(&row.opened_on) },
                                        <time datetime=(&row.opened_on)>(&row.opened_on)</time>
                                        if row.or_earlier { " or earlier" }
                                        <span class="block text-xs text-muted-foreground">(days_label(row.days))</span>
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" data-orders=(row.orders) },
                                        (row.orders)
                                        if row.costed_orders < row.orders {
                                            <span class="block text-xs text-muted-foreground">(row.orders - row.costed_orders) " without their costs"</span>
                                        }
                                    )
                                    table_cell(attrs: attributes! { class="text-right tabular-nums" data-spend=(row.spend_cents) }, (money(row.spend_cents, &opened.currency)))
                                    table_cell(attrs: attributes! { class="text-right tabular-nums" data-margin=(row.margin_cents) }, (signed_money(row.margin_cents, &opened.currency)))
                                    table_cell(attrs: attributes! { class="text-right tabular-nums" data-ahead=(row.ahead_cents()) }, (signed_money(row.ahead_cents(), &opened.currency)))
                                    table_cell(attrs: attributes! { class="text-right tabular-nums" data-deepest=(row.deepest_cents) }, (money(row.deepest_cents, &opened.currency)))
                                    table_cell(
                                        attrs: attributes! { data-paid-back=(row.paid_back_on.as_deref().unwrap_or("")) },
                                        if let (Some(on), Some(after)) = (&row.paid_back_on, row.paid_back_after_days) {
                                            status_badge(tone: Tone::Success, "Yes")
                                            " on " <time datetime=(on)>(on)</time> ", " (after_label(after))
                                        } else {
                                            status_badge(tone: Tone::Neutral, "Not yet")
                                        }
                                    )
                                )
                            }
                        )
                    )
                    if !opened.converted.is_empty() {
                        <p class="mt-4 text-sm text-muted-foreground">
                            "With the sales in " (opened.converted.join(", ")) ", each counted in " (&opened.currency) " at the euro reference rate of the day it was placed."
                        </p>
                    }
                    if !opened.left_out.is_empty() {
                        <p class="mt-4 text-sm text-muted-foreground">
                            "Without the sales in " (opened.left_out_said.join(", ")) ": no rate read for them."
                        </p>
                    }
                )
            }

            if ads.connected {
                for (name, title, head, rows) in [
                    ("products", "Ads by product", "Product", &ad_products),
                    ("categories", "Ads by category", "Category", &ad_categories),
                ] {
                    section_card(
                        title: Some(title),
                        description: Some(if name == "products" {
                            "What Google Ads cost for each product, beside what the orders its ads brought bought of it. The break-even is what has to be sold for 1 left before ads, from this period's own sales of it: a return above it earns, one below costs."
                        } else {
                            "The same, added up by the categories the catalog files the products under today. A product in two categories counts in both."
                        }),
                        if let Some(day) = &ads.products_from {
                            <p class="mb-4 text-sm text-muted-foreground" data-sales-ad-from=(day)>
                                "From " (day) " on: what Google Ads was paid for each product is kept " (timada_google::KEPT_ROW_DAYS) " days, and the sales set against it are those of the same days."
                            </p>
                        }
                        table(
                            attrs: attributes! { data-sales-ad-table=(name) },
                            table_header(
                                table_row(
                                    table_head((head))
                                    table_head(attrs: attributes! { class="text-right" }, "Ad spend")
                                    table_head(attrs: attributes! { class="text-right" }, "Sold")
                                    table_head(attrs: attributes! { class="text-right" }, "Sales")
                                    table_head(attrs: attributes! { class="text-right" }, "Return")
                                    table_head(attrs: attributes! { class="text-right" }, "Break-even")
                                    table_head(attrs: attributes! { class="text-right" }, "Gap")
                                    table_head("Verdict")
                                )
                            )
                            table_body(
                                if rows.is_empty() {
                                    empty_row(colspan: 8, text: "No ad paid for and nothing sold through one over these days.")
                                }
                                for row in rows.iter() {
                                    table_row(
                                        attrs: attributes! { data-sales-ad-row=(&row.key) },
                                        table_cell(
                                            if let Some(product_id) = row.product_id.as_ref().filter(|_| name == "products") {
                                                <a class=(LINK) href=(href!(super::products::product_id::index, slug: slug.clone(), super::products::product_id::product_id: product_id.clone()))>(&row.name)</a>
                                            } else {
                                                (&row.name)
                                            }
                                        )
                                        table_cell(attrs: attributes! { class="text-right tabular-nums" data-spend=(row.spend_cents) }, (money(row.spend_cents, &ads.currency)))
                                        table_cell(attrs: attributes! { class="text-right tabular-nums" }, (row.quantity))
                                        table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.sales_cents, &ads.currency)))
                                        table_cell(attrs: attributes! { class="text-right tabular-nums" data-return="" }, (ratio(row.return_hundredths())))
                                        table_cell(attrs: attributes! { class="text-right tabular-nums" data-break-even="" }, (ratio(row.break_even_hundredths())))
                                        table_cell(attrs: attributes! { class="text-right tabular-nums" data-gap="" }, (gap(row.gap_hundredths())))
                                        table_cell(
                                            attrs: attributes! { data-verdict=(row.verdict().map_or("", Verdict::label)) },
                                            if let Some(verdict) = row.verdict() {
                                                status_badge(tone: verdict_tone(verdict), (verdict.label()))
                                            }
                                        )
                                    )
                                }
                            )
                        )
                    )
                }
            }

            section_card(
                title: Some("By source"),
                description: Some("What brought the shopper, as the storefront kept it with their consent."),
                table(
                    attrs: attributes! { data-sales-sources="" },
                    table_header(
                        table_row(
                            table_head("Source")
                            table_head(attrs: attributes! { class="text-right" }, "Orders")
                            table_head(attrs: attributes! { class="text-right" }, "Revenue")
                            table_head(attrs: attributes! { class="text-right" }, "Refunds")
                            table_head(attrs: attributes! { class="text-right" }, "Profit")
                        )
                    )
                    table_body(
                        if sources.is_empty() {
                            empty_row(colspan: 5, text: "Nothing sold over these days.")
                        }
                        for row in &sources {
                            table_row(
                                attrs: attributes! { data-sales-source=(row.source.as_deref().unwrap_or("")) },
                                table_cell((row.source.as_deref().unwrap_or("Not said")))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (row.orders))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.revenue_cents, &row.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.refunded_cents, &row.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (profit_label(row.profit_cents, row.costed_orders, row.orders, &row.currency)))
                            )
                        }
                    )
                )
            )

            section_card(
                title: Some("Best sellers"),
                description: Some("The products that sold for the most, by what their lines were sold for (VAT included, before any discount on the order, without shipping), twenty at most in each currency paid in. A refund is an order's and is not taken off here."),
                table(
                    attrs: attributes! { data-sales-products="" },
                    table_header(
                        table_row(
                            table_head("Product")
                            table_head(attrs: attributes! { class="text-right" }, "Sold")
                            table_head(attrs: attributes! { class="text-right" }, "Sales")
                            table_head(attrs: attributes! { class="text-right" }, "Profit")
                        )
                    )
                    table_body(
                        if sellers.is_empty() {
                            empty_row(colspan: 4, text: "Nothing sold over these days.")
                        }
                        for row in &sellers {
                            table_row(
                                attrs: attributes! { data-sales-product=(&row.name) },
                                table_cell(
                                    <a class=(LINK) href=(href!(super::products::product_id::index, slug: slug.clone(), super::products::product_id::product_id: row.product_id.clone()))>(&row.name)</a>
                                )
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-sales-quantity="" }, (row.quantity))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.sales_cents, &row.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (profit_label(row.profit_cents, row.costed_quantity, row.quantity, &row.currency)))
                            )
                        }
                    )
                )
            )

            section_card(
                title: Some("By category"),
                description: Some("As the catalog files its products today. A product in two categories counts in both, so these do not add up to the totals."),
                table(
                    attrs: attributes! { data-sales-categories="" },
                    table_header(
                        table_row(
                            table_head("Category")
                            table_head(attrs: attributes! { class="text-right" }, "Sold")
                            table_head(attrs: attributes! { class="text-right" }, "Sales")
                            table_head(attrs: attributes! { class="text-right" }, "Profit")
                        )
                    )
                    table_body(
                        if categories.is_empty() {
                            empty_row(colspan: 4, text: "Nothing sold over these days.")
                        }
                        for row in &categories {
                            table_row(
                                attrs: attributes! { data-sales-category=(row.name.as_deref().unwrap_or("")) },
                                table_cell((row.name.as_deref().unwrap_or("In no category")))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (row.quantity))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (money(row.sales_cents, &row.currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (profit_label(row.profit_cents, row.costed_quantity, row.quantity, &row.currency)))
                            )
                        }
                    )
                )
            )

            if ships_to_us || !states.is_empty() {
                section_card(
                    title: Some("United States, by state"),
                    description: Some("What was delivered in each state since the year began, whatever the period above: a seller from elsewhere owes a state's sales tax once its sales there pass the state's threshold, an amount over the year or, in some states, a number of sales. A sale is what its order was paid, shipping included; a cancelled order counts for nothing, and refunds are not taken off. The state is read from the ZIP code. The shop's owners are mailed when a state nears its threshold, and when it passes it."),
                    attrs: attributes! { data-sales-us-states=(&year_began) },
                    <p class="mb-4 text-sm text-muted-foreground">
                        "From " <time datetime=(&year_began)>(&year_began)</time> " to " <time datetime=(&today)>(&today)</time> ", on the shop's clock."
                    </p>
                    table(
                        table_header(
                            table_row(
                                table_head("State")
                                table_head(attrs: attributes! { class="text-right" }, "Sales")
                                table_head(attrs: attributes! { class="text-right" }, "Amount")
                                table_head(attrs: attributes! { class="text-right" }, "Threshold")
                                table_head("Stands")
                            )
                        )
                        table_body(
                            if states.is_empty() {
                                empty_row(colspan: 5, text: "Nothing delivered in the United States this year.")
                            }
                            for row in &states {
                                table_row(
                                    attrs: attributes! {
                                        data-sales-us-state=(row.state.as_deref().unwrap_or(""))
                                        data-standing=(standing_key(row.standing))
                                    },
                                    table_cell(
                                        if let Some(state) = &row.state {
                                            (us_state_name(state).unwrap_or(state)) " (" (state) ")"
                                        } else {
                                            "Not told by the address"
                                        }
                                    )
                                    table_cell(attrs: attributes! { class="text-right tabular-nums" data-orders=(row.sales) }, (row.sales))
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" data-amount=(row.amount_usd_cents) },
                                        (dollars(row.amount_usd_cents))
                                        if !row.left_out.is_empty() {
                                            <span class="block text-xs text-muted-foreground">"without the sales in " (row.left_out.join(", ")) ": no rate read"</span>
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" data-threshold="" },
                                        if let Some(threshold) = &row.threshold {
                                            (threshold_label(threshold))
                                        } else if row.state.is_some() {
                                            "None"
                                        }
                                    )
                                    table_cell(
                                        if row.threshold.is_some() {
                                            status_badge(tone: standing_tone(row.standing), (standing_label(row.standing)))
                                            " " <span class="tabular-nums text-muted-foreground">(row.reached_percent) " %"</span>
                                        }
                                    )
                                )
                            }
                        )
                    )
                    <p class="mt-4 text-sm text-muted-foreground" data-sales-us-read-on=(&thresholds.read_on)>
                        "The thresholds are those read on " <time datetime=(&thresholds.read_on)>(&thresholds.read_on)</time>
                        ", near from " (thresholds.near_percent) " % of one. The amounts are in US dollars, at the day's euro reference rates for sales in another currency. A count to look at, not a ruling: each state counts its own way."
                    </p>
                    <p class="mt-4">
                        <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(&year_export_url) data-sales-us-export="">"Export the year so far as CSV"</a>
                    </p>
                )
            }

            section_card(
                title: Some("Export"),
                attrs: attributes! { id="export" class="scroll-mt-20" },
                description: Some("These days' report as a CSV file: the totals, each source, each kind of click, each product, each category, each country, each country since it was opened and each state of the United States, with what the ads cost."),
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(&export_url) data-sales-export="">"Export these days as CSV"</a>
            )
            schedule_card(
                action: href!(super::export_schedule::export_schedule, slug: slug.clone()).resolve(cx),
                schedule: &schedule,
            )
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(days: Option<&str>, from: Option<&str>, to: Option<&str>) -> SalesQuery {
        SalesQuery {
            days: days.map(str::to_owned),
            from: from.map(str::to_owned),
            to: to.map(str::to_owned),
            kind: None,
            error: None,
            message: None,
        }
    }

    fn day(value: &str) -> Date {
        value.parse().unwrap()
    }

    #[test]
    fn a_span_ends_today_and_dates_are_taken_in_order() {
        let today = day("2026-11-16");
        let month = Days::of(&query(None, None, None), today);
        assert_eq!(month.first, day("2026-10-18"));
        assert_eq!(month.last, today);
        assert_eq!(month.span, Some(30));
        assert_eq!(
            Days::of(&query(Some("7"), None, None), today).first,
            day("2026-11-10")
        );
        // Not one of the spans offered: the default.
        assert_eq!(
            Days::of(&query(Some("5000"), None, None), today).span,
            Some(30)
        );
        let typed = Days::of(
            &query(Some("7"), Some("2026-10-01"), Some("2026-10-31")),
            today,
        );
        assert_eq!(
            (typed.first, typed.last),
            (day("2026-10-01"), day("2026-10-31"))
        );
        assert_eq!(typed.span, None);
        // Backwards, or half given: the span.
        assert_eq!(
            Days::of(&query(None, Some("2026-10-31"), Some("2026-10-01")), today).span,
            Some(30)
        );
        assert_eq!(
            Days::of(&query(None, Some("2026-10-01"), None), today).span,
            Some(30)
        );
    }

    #[test]
    fn a_day_is_the_shop_s_from_midnight_to_midnight() {
        let paris = TimeZone::get("Europe/Paris").unwrap();
        // The day the clocks went back: twenty-five hours.
        let days = Days {
            first: day("2026-10-25"),
            last: day("2026-10-25"),
            span: None,
        };
        let period = days.period(&paris);
        assert_eq!(period.to - period.from, 25 * 3600);
        assert_eq!(
            period.from,
            "2026-10-24T22:00:00Z"
                .parse::<Timestamp>()
                .unwrap()
                .as_second()
        );
    }

    #[test]
    fn profit_says_how_much_of_the_row_it_covers() {
        assert_eq!(profit_label(1200, 0, 3, "EUR"), "Not told");
        assert_eq!(profit_label(1200, 3, 3, "EUR"), "12.00 €");
        assert_eq!(profit_label(-250, 1, 3, "EUR"), "-2.50 € on 1 of 3");
    }
}
