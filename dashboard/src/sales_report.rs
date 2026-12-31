//! What a period's sales left once the ads that brought them are paid: the
//! part of the sales report that sets what an ad channel cost against what
//! the orders it brought were paid, for the shop, by channel, by product
//! and by category. The page shows it and the scheduled export writes it.
//!
//! An order is matched to a channel by the source it kept
//! ([`timada_orders::OrderSource::channel`]): the last arrival before the
//! shopper paid, as `source / medium`. Spend comes from what the daily
//! read of Google Ads recorded (`timada-google`), on the same calendar
//! days, in the account's currency: a sale in another currency is counted
//! in it at the euro reference rate of the day it was placed ([`convert`]),
//! and left out, and named, only when no rate says. A second channel that
//! tells its spend is one more [`Paid`] kind and one more row.
//!
//! The same sales are read country by country, each beside what its own
//! campaigns cost ([`countries`]), and each country since the day it was
//! opened: what it cost against what it left ([`opening`]).
//!
//! The break-even of a product or a category is what the period's own
//! sales say: what was sold for each 1 it left before ads, from the lines
//! that kept their costs. A return above it earns, one below costs.

pub mod convert;
pub mod countries;
pub mod kinds;
pub mod opening;

use std::collections::BTreeMap;

use timada_catalog::{FeedItems, feed_items};
use timada_core::format_amount;
use timada_google::{
    KEPT_ROW_DAYS, MAX_ADS_PRODUCT_ROWS, ads_account_of, ads_by_product, ads_days_read, ads_totals,
    day_before,
};
use timada_orders::{
    PAID_MEDIUMS, Period, SourceSales, sales_by_landing, sales_by_product_source, sales_by_source,
    sales_by_us_state, sales_totals, us_state_name,
};

use crate::db::Db;
use crate::ecb::EuroRates;
use crate::export::csv_line;
use convert::{Converter, foreign_products, foreign_sales};

/// What kind of click brought an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Paid {
    /// An ad of Google Ads.
    GoogleAds,
    /// An ad somewhere timada does not read the spend of.
    Other,
    /// No paid click: a search, a mail, a link, a visit typed in.
    Free,
}

/// The kind of click a channel (`source / medium`) is; one the storefront
/// did not say is no paid click.
pub fn paid_of(source: Option<&str>) -> Paid {
    let Some((source, medium)) = source.and_then(|channel| channel.split_once(" / ")) else {
        return Paid::Free;
    };
    if !PAID_MEDIUMS.contains(&medium) {
        return Paid::Free;
    }
    if timada_orders::GOOGLE_ADS_SOURCES.contains(&source) {
        Paid::GoogleAds
    } else {
        Paid::Other
    }
}

/// The currency a report is told in when no Google Ads account says one:
/// the one most orders were paid in, among `sold` (a currency and its
/// orders, a row at a time), the first by its letters when two are level.
/// Orders count the same in every currency, where the amounts do not:
/// 45,000 kronor are fewer than 9,000 euros (#1116). Empty with nothing
/// sold.
fn most_ordered_in<'a>(sold: impl Iterator<Item = (&'a str, i64)>) -> String {
    let mut orders_in: BTreeMap<&str, i64> = BTreeMap::new();
    for (currency, orders) in sold {
        *orders_in.entry(currency).or_default() += orders;
    }
    orders_in
        .into_iter()
        .max_by_key(|(currency, orders)| (*orders, std::cmp::Reverse(*currency)))
        .map(|(currency, _)| currency.to_owned())
        .unwrap_or_default()
}

/// `value` for 1 of `over`, in hundredths; `None` when `over` is nothing.
/// What has to be sold for 1 left before ads, in hundredths, from sales
/// of `costed_sales_cents` that left `profit_cents`; `None` when they left
/// nothing.
pub fn break_even_of(costed_sales_cents: i64, profit_cents: i64) -> Option<i64> {
    ratio(costed_sales_cents, profit_cents)
}

fn ratio(value: i64, over: i64) -> Option<i64> {
    (over > 0).then(|| ((i128::from(value) * 100 + i128::from(over) / 2) / i128::from(over)) as i64)
}

/// The orders one kind of click brought over the period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRow {
    pub paid: Paid,
    /// What the channel cost; `None` where it is not known (a channel
    /// timada does not read) or there is none to pay (no paid click).
    pub spend_cents: Option<i64>,
    pub orders: i64,
    pub revenue_cents: i64,
    pub refunded_cents: i64,
    pub costed_orders: i64,
    pub profit_cents: i64,
}

impl ChannelRow {
    pub fn key(&self) -> &'static str {
        match self.paid {
            Paid::GoogleAds => "google-ads",
            Paid::Other => "other-paid",
            Paid::Free => "free",
        }
    }

    pub fn label(&self) -> &'static str {
        match self.paid {
            Paid::GoogleAds => "Google Ads",
            Paid::Other => "Other paid clicks",
            Paid::Free => "Without a paid click",
        }
    }

    /// What the orders were paid for 1 spent, in hundredths.
    pub fn return_hundredths(&self) -> Option<i64> {
        ratio(self.revenue_cents, self.spend_cents?)
    }

    /// What the orders left once the channel is paid; `None` unless every
    /// one of them knows what it left, and the spend is known.
    pub fn after_ads_cents(&self) -> Option<i64> {
        let spend = self.spend_cents?;
        (self.costed_orders == self.orders).then_some(self.profit_cents - spend)
    }
}

/// Where a product or a category stands against its break-even.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Its return is at or above its break-even.
    Earns,
    /// Below it, or ads paid for with nothing sold.
    Costs,
    /// Sold, but none of it says what it left.
    NotKnown,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Earns => "Earns",
            Self::Costs => "Costs",
            Self::NotKnown => "Not known",
        }
    }
}

/// What Google Ads cost for a product, or a category, and what the orders
/// it brought bought of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemRow {
    /// The product's id, the category's, or the feed's item id for an
    /// item the catalog no longer has.
    pub key: String,
    pub name: String,
    /// The product, when the catalog has it.
    pub product_id: Option<String>,
    pub spend_cents: i64,
    pub quantity: i64,
    pub sales_cents: i64,
    pub costed_quantity: i64,
    pub costed_sales_cents: i64,
    pub profit_cents: i64,
}

impl ItemRow {
    /// What was sold for 1 spent, in hundredths; `None` with no spend.
    pub fn return_hundredths(&self) -> Option<i64> {
        ratio(self.sales_cents, self.spend_cents)
    }

    /// What has to be sold for 1 left before ads, in hundredths: from the
    /// lines that kept their costs. `None` when none did, or they left
    /// nothing.
    pub fn break_even_hundredths(&self) -> Option<i64> {
        ratio(self.costed_sales_cents, self.profit_cents)
    }

    /// The return less the break-even, in hundredths.
    pub fn gap_hundredths(&self) -> Option<i64> {
        Some(self.return_hundredths()? - self.break_even_hundredths()?)
    }

    /// What is left of it once its ads are paid; `None` unless everything
    /// sold of it knows what it left.
    pub fn after_ads_cents(&self) -> Option<i64> {
        (self.costed_quantity == self.quantity).then_some(self.profit_cents - self.spend_cents)
    }

    /// Where it stands; `None` for one no ad was paid for.
    pub fn verdict(&self) -> Option<Verdict> {
        if self.spend_cents <= 0 {
            return None;
        }
        if self.sales_cents <= 0 {
            return Some(Verdict::Costs);
        }
        Some(
            match (self.return_hundredths(), self.break_even_hundredths()) {
                (Some(back), Some(even)) if back >= even => Verdict::Earns,
                (Some(_), Some(_)) => Verdict::Costs,
                // Sold at a loss before any ad.
                _ if self.costed_quantity > 0 && self.profit_cents <= 0 => Verdict::Costs,
                _ => Verdict::NotKnown,
            },
        )
    }

    fn add(&mut self, other: &Self) {
        self.spend_cents += other.spend_cents;
        self.quantity += other.quantity;
        self.sales_cents += other.sales_cents;
        self.costed_quantity += other.costed_quantity;
        self.costed_sales_cents += other.costed_sales_cents;
        self.profit_cents += other.profit_cents;
    }
}

/// A period's sales against what the ads cost.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdReport {
    /// The currency of everything below: the Google Ads account's when
    /// spend was read, else the one the shop sold the most in. Empty when
    /// there is neither spend nor sale.
    pub currency: String,
    /// Whether the shop has a Google Ads account chosen.
    pub connected: bool,
    /// What Google Ads cost over the days, every campaign together, and
    /// over how many days it holds numbers.
    pub spend_cents: i64,
    pub spend_days: i64,
    /// The first day of the period Google Ads was read for
    /// (`timada_google::ads_days_read`), when it is later than the
    /// period's first: an account connected since, whose earlier days were
    /// not read back. The sales before it are set against no spend.
    pub spend_from: Option<String>,
    /// The last day Google Ads was read for, when it is before the
    /// period's last: the days after it count no spend yet (the account
    /// is read once a day).
    pub spend_read_to: Option<String>,
    /// No day of the period has its spend read: what the ads cost over it
    /// is not known, which is not nothing.
    pub spend_unread: bool,
    /// The first day [`products`](Self::products) and
    /// [`categories`](Self::categories) count, when it is later than the
    /// period's first: what Google Ads was paid for each product is kept
    /// [`KEPT_ROW_DAYS`] days, and the sales set against it are those of
    /// the same days (#1100).
    pub products_from: Option<String>,
    /// By kind of click, the paid ones first; a kind with neither order
    /// nor spend is left out.
    pub channels: Vec<ChannelRow>,
    /// By product, the one that cost the most first: every product Google
    /// Ads was paid for, or that an order it brought bought.
    pub products: Vec<ItemRow>,
    /// The same added up by the categories the catalog files the products
    /// under today; a product in two counts in both.
    pub categories: Vec<ItemRow>,
    /// The other currencies sales were counted from, each sale at the
    /// rate of its day.
    pub converted: Vec<String>,
    /// The currencies sales were left out in: no rate says what they are
    /// worth in the report's.
    pub left_out: Vec<String>,
    /// The same for a sentence, each with the days left out when its
    /// other days were counted (`Converter::left_out_said`).
    pub left_out_said: Vec<String>,
    /// The same sales by the kind of channel that brought the shopper, the
    /// AI assistants one by one.
    pub kinds: kinds::KindReport,
}

impl AdReport {
    /// The orders of one kind of click.
    pub fn channel(&self, paid: Paid) -> Option<&ChannelRow> {
        self.channels.iter().find(|row| row.paid == paid)
    }

    /// The part of the revenue that came without a paid click, in
    /// hundredths of a percent; `None` when nothing was sold.
    pub fn free_share_bps(&self) -> Option<i64> {
        let all: i64 = self.channels.iter().map(|row| row.revenue_cents).sum();
        let free = self.channel(Paid::Free).map_or(0, |row| row.revenue_cents);
        (all > 0).then(|| (free * 10_000 + all / 2) / all)
    }
}

/// The channels' rows from the period's sales by source, in `currency`.
fn channels(sources: &[SourceSales], currency: &str, spend_cents: Option<i64>) -> Vec<ChannelRow> {
    let mut rows: BTreeMap<Paid, ChannelRow> = BTreeMap::new();
    fn of(rows: &mut BTreeMap<Paid, ChannelRow>, paid: Paid) -> &mut ChannelRow {
        rows.entry(paid).or_insert(ChannelRow {
            paid,
            spend_cents: None,
            orders: 0,
            revenue_cents: 0,
            refunded_cents: 0,
            costed_orders: 0,
            profit_cents: 0,
        })
    }
    if let Some(spend) = spend_cents.filter(|spend| *spend > 0) {
        of(&mut rows, Paid::GoogleAds).spend_cents = Some(spend);
    }
    for source in sources.iter().filter(|row| row.currency == currency) {
        let row = of(&mut rows, paid_of(source.source.as_deref()));
        row.orders += source.orders;
        row.revenue_cents += source.revenue_cents;
        row.refunded_cents += source.refunded_cents;
        row.costed_orders += source.costed_orders;
        row.profit_cents += source.profit_cents;
    }
    // Orders Google Ads brought with no spend read: nothing was paid, as
    // far as is known.
    let mut rows: Vec<ChannelRow> = rows.into_values().collect();
    for row in &mut rows {
        if row.paid == Paid::GoogleAds && row.spend_cents.is_none() {
            row.spend_cents = spend_cents;
        }
    }
    rows
}

/// The categories' rows from the products'.
fn categories(products: &[ItemRow], items: &FeedItems) -> Vec<ItemRow> {
    let mut sums: BTreeMap<String, ItemRow> = BTreeMap::new();
    let mut add = |key: &str, name: &str, row: &ItemRow| {
        sums.entry(key.to_owned())
            .or_insert_with(|| ItemRow {
                key: key.to_owned(),
                name: name.to_owned(),
                ..ItemRow::default()
            })
            .add(row);
    };
    for row in products {
        let Some(product_id) = &row.product_id else {
            add("gone", "No longer in the catalog", row);
            continue;
        };
        let filed = items.categories_of(product_id);
        if filed.is_empty() {
            add("none", "In no category", row);
        }
        for (id, name) in filed {
            add(id, name, row);
        }
    }
    let mut rows: Vec<ItemRow> = sums.into_values().collect();
    sort(&mut rows);
    rows
}

/// The ones that cost the most first, then the ones that sold the most.
fn sort(rows: &mut [ItemRow]) {
    rows.sort_by(|a, b| {
        (b.spend_cents, b.sales_cents, &a.key).cmp(&(a.spend_cents, a.sales_cents, &b.key))
    });
}

/// The sales of a currency that is not the report's, among `sold`, when
/// nothing counts them in it.
fn not_counted<'a>(currency: &str, sold: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut left_out: Vec<String> = Vec::new();
    for other in sold {
        if other != currency && !left_out.iter().any(|seen| seen == other) {
            left_out.push(other.to_owned());
        }
    }
    left_out.sort();
    left_out
}

/// `period`, which starts on the day `first`, from the day `from` on
/// (both `2026-11-20`): as many days later. `None` when either is no day,
/// or nothing of the period is left. Whole days are added: across a
/// change of the clocks the start moves by that hour.
fn later_period(period: Period, first: &str, from: &str) -> Option<Period> {
    let days = (timada_core::civil::parse_date(from)?
        .checked_sub(timada_core::civil::parse_date(first)?)?
        / 86_400) as i64;
    let from = period.from + days * 86_400;
    (from < period.to).then_some(Period {
        from,
        to: period.to,
    })
}

/// The sales of `tenant_id` placed over `period` against what its ads cost
/// on the days from `first` to `last` (`2026-11-20`, both included): the
/// same days, as the Google Ads account counts them. With `rates`, the
/// sales in another currency are counted in the report's; without, they
/// are left out.
pub async fn ad_report(
    db: &Db,
    rates: Option<&dyn EuroRates>,
    tenant_id: &str,
    period: Period,
    first: &str,
    last: &str,
) -> anyhow::Result<AdReport> {
    let mut sources = sales_by_source(db, tenant_id, period).await?;
    let account = ads_account_of(db, tenant_id).await?;
    let mut report = AdReport {
        connected: account.is_some(),
        ..AdReport::default()
    };
    let mut spend_by_item = Vec::new();
    if let Some(customer_id) = &account {
        let totals = ads_totals(db, tenant_id, customer_id, first, last).await?;
        report.spend_cents = totals.figures().cost_cents();
        report.spend_days = totals.days;
        report.currency = totals.currency;
        // The days both sides have: which days of the period the account
        // was read for, and how far back its spend is kept by product.
        if let Some((read_from, read_to)) = ads_days_read(db, tenant_id, customer_id).await? {
            report.spend_unread = read_to.as_str() < first || read_from.as_str() > last;
            report.products_from = Some(day_before(&read_to, KEPT_ROW_DAYS).max(read_from.clone()))
                .filter(|from| from.as_str() > first && from.as_str() <= last);
            report.spend_from =
                Some(read_from).filter(|from| from.as_str() > first && from.as_str() <= last);
            report.spend_read_to = Some(read_to).filter(|to| to.as_str() < last);
        }
        spend_by_item = ads_by_product(
            db,
            tenant_id,
            customer_id,
            first,
            last,
            MAX_ADS_PRODUCT_ROWS as i64,
        )
        .await?;
    }
    if report.currency.is_empty() {
        report.currency = most_ordered_in(
            sources
                .iter()
                .map(|row| (row.currency.as_str(), row.orders)),
        );
    }
    // The sales in other currencies, each day at its rate.
    let mut sold = sales_by_product_source(db, tenant_id, period).await?;
    match rates.filter(|_| !report.currency.is_empty()) {
        Some(rates) => {
            let mut converter = Converter::new(rates, &report.currency);
            for sale in foreign_sales(db, &mut converter, tenant_id, period).await? {
                sources.push(SourceSales {
                    currency: sale.currency,
                    source: sale.source,
                    orders: sale.orders,
                    revenue_cents: sale.revenue_cents,
                    refunded_cents: sale.refunded_cents,
                    costed_orders: sale.costed_orders,
                    profit_cents: sale.profit_cents,
                });
            }
            sold.extend(foreign_products(db, &mut converter, tenant_id, period).await?);
            report.converted = converter.converted();
            report.left_out = converter.left_out();
            report.left_out_said = converter.left_out_said();
        }
        None => {
            report.left_out = not_counted(
                &report.currency,
                sources.iter().map(|row| row.currency.as_str()),
            );
            report.left_out_said = report.left_out.clone();
        }
    }
    report.channels = channels(
        &sources,
        &report.currency,
        (account.is_some() && !report.spend_unread).then_some(report.spend_cents),
    );
    report.kinds = kinds::kind_report(
        &sources,
        &sold,
        &sales_by_landing(db, tenant_id, period).await?,
        &report.currency,
    );

    // By product: what Google Ads was paid for each, and what the orders
    // it brought bought of each.
    let items = feed_items(db, tenant_id).await?;
    let mut products: BTreeMap<String, ItemRow> = BTreeMap::new();
    for line in &spend_by_item {
        let spend = line.figures().cost_cents();
        match items.product_of(&line.key) {
            Some((product_id, name)) => {
                let row = products
                    .entry(product_id.to_owned())
                    .or_insert_with(|| ItemRow {
                        key: product_id.to_owned(),
                        name: name.to_owned(),
                        product_id: Some(product_id.to_owned()),
                        ..ItemRow::default()
                    });
                row.spend_cents += spend;
            }
            None => {
                products.insert(
                    format!("item:{}", line.key),
                    ItemRow {
                        key: line.key.clone(),
                        name: line.key.clone(),
                        spend_cents: spend,
                        ..ItemRow::default()
                    },
                );
            }
        }
    }
    // Set against the spend of the same days: what was sold before the
    // spend by product is kept would make a year of sales of three months
    // of spend.
    let sold = match report
        .products_from
        .as_deref()
        .and_then(|from| later_period(period, first, from))
    {
        Some(narrowed) => {
            let mut sold = sales_by_product_source(db, tenant_id, narrowed).await?;
            if let Some(rates) = rates.filter(|_| !report.currency.is_empty()) {
                let mut converter = Converter::new(rates, &report.currency);
                sold.extend(foreign_products(db, &mut converter, tenant_id, narrowed).await?);
            }
            sold
        }
        None => sold,
    };
    for sold in sold {
        if sold.currency != report.currency || paid_of(sold.source.as_deref()) != Paid::GoogleAds {
            continue;
        }
        let row = products
            .entry(sold.product_id.clone())
            .or_insert_with(|| ItemRow {
                key: sold.product_id.clone(),
                name: sold.name.clone(),
                product_id: Some(sold.product_id.clone()),
                ..ItemRow::default()
            });
        row.quantity += sold.quantity;
        row.sales_cents += sold.sales_cents;
        row.costed_quantity += sold.costed_quantity;
        row.costed_sales_cents += sold.costed_sales_cents;
        row.profit_cents += sold.profit_cents;
    }
    report.products = products.into_values().collect();
    sort(&mut report.products);
    report.categories = categories(&report.products, &items);
    Ok(report)
}

/// The columns of the sales file.
pub const SALES_COLUMNS: [&str; 17] = [
    "section",
    "key",
    "name",
    "currency",
    "orders",
    "quantity",
    "revenue",
    "refunds",
    "profit",
    "ad_spend",
    "return_on_ad_spend",
    "break_even",
    "after_ads",
    "opened_on",
    "paid_back_on",
    "channel_kind",
    "assistant",
];

/// One line of the sales file: `cells`, then the columns it does not fill
/// left empty.
fn line(out: &mut String, cells: &[String]) {
    let mut cells = cells.to_vec();
    cells.resize(SALES_COLUMNS.len(), String::new());
    csv_line(out, &cells);
}

/// A ratio in hundredths as a file writes it: `3.45`.
fn decimal(hundredths: Option<i64>) -> String {
    hundredths
        .map(|value| format!("{}.{:02}", value / 100, value % 100))
        .unwrap_or_default()
}

/// An amount that may be a loss, without its currency: `-3.20`.
fn signed(cents: i64) -> String {
    let amount = format_amount(cents.unsigned_abs());
    if cents < 0 {
        format!("-{amount}")
    } else {
        amount
    }
}

/// The first three cells of a line of the sales file.
fn sums_cells(section: &str, key: &str, name: &str) -> Vec<String> {
    vec![section.to_owned(), key.to_owned(), name.to_owned()]
}

/// The cells of what a kind of channel, or an assistant, adds up to: from
/// the currency to the profit, the ad columns left empty.
fn kind_cells(currency: &str, sums: &kinds::Sums) -> Vec<String> {
    vec![
        currency.to_owned(),
        sums.orders.to_string(),
        String::new(),
        format_amount(sums.revenue_cents.max(0) as u64),
        format_amount(sums.refunded_cents.max(0) as u64),
        sums.whole_profit_cents().map(signed).unwrap_or_default(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    ]
}

/// The sales report of `tenant_id` over `period` as the lines of a CSV
/// file, without its head: the totals a currency, then each source, each
/// kind of click, each product, each category, each country something was
/// delivered in or advertised in (`country`: its two letters, then its
/// name, with what its own campaigns cost, `campaigns` saying which those
/// are) and each state of the United States something was delivered in
/// (`us_state`: its two letters, empty when the address does not tell,
/// then its name), then each country since it was opened, up to the
/// period's last day (`since_opened`: what its campaigns cost and what its
/// orders left since `opened_on`, the day it first cost something, and
/// `paid_back_on`, the first day the second reached the first; see
/// [`opening`]), told apart by their first cell. After the sources come the
/// kinds of channel (`channel_kind`: paid search, organic search, AI
/// assistants…, see [`kinds`]), each assistant (`assistant`), the products
/// each kind's orders bought (`channel_product`) and the pages of the shop
/// they landed on (`channel_landing`, in the currency paid); the last two
/// columns say which kind, and which assistant, such a line and each
/// `source` line is of. A profit is left empty
/// where not every sale says what it left. The kinds of click, the
/// products, the categories and the countries are in one currency: with
/// `rates`, the sales in another are counted in it, each at its day's rate.
pub async fn sales_lines(
    db: &Db,
    rates: Option<&dyn EuroRates>,
    campaigns: &BTreeMap<String, String>,
    tenant_id: &str,
    period: Period,
    first: &str,
    last: &str,
) -> anyhow::Result<String> {
    let mut out = String::new();
    let whole = |profit: i64, costed: i64, all: i64| {
        if all > 0 && costed == all {
            signed(profit)
        } else {
            String::new()
        }
    };
    let cents = |cents: i64| format_amount(cents.max(0) as u64);
    let report = ad_report(db, rates, tenant_id, period, first, last).await?;
    // The days the ad spend does not cover, said before any amount: a
    // file that goes out an hour after its period ended has no spend for
    // its last day yet, and one over a year has three months of spend by
    // product.
    for (section, day, says) in [
        (
            "ad_spend_from",
            &report.spend_from,
            "Google Ads' spend is held from this day: the sales before it are set against no spend",
        ),
        (
            "ad_spend_to",
            &report.spend_read_to,
            "Google Ads' spend is read up to this day: the days after it count no spend yet",
        ),
        (
            "product_ad_spend_from",
            &report.products_from,
            "The product and category lines count the sales and the ad spend from this day: spend by product is not kept further back",
        ),
    ] {
        if let Some(day) = day {
            line(&mut out, &sums_cells(section, day, says));
        }
    }
    if report.connected && report.spend_unread && report.spend_read_to.is_none() {
        line(
            &mut out,
            &sums_cells(
                "ad_spend_to",
                "",
                "Google Ads' spend was not read yet: the ad columns are left empty",
            ),
        );
    }
    let totals = sales_totals(db, tenant_id, period).await?;
    for total in &totals {
        let spend = (total.currency == report.currency && report.connected && !report.spend_unread)
            .then_some(report.spend_cents);
        line(
            &mut out,
            &[
                "total".to_owned(),
                String::new(),
                String::new(),
                total.currency.clone(),
                total.orders.to_string(),
                total.items.to_string(),
                cents(total.revenue_cents),
                cents(total.refunded_cents),
                whole(total.profit_cents, total.costed_orders, total.orders),
                spend.map(cents).unwrap_or_default(),
                decimal(spend.and_then(|spend| ratio(total.revenue_cents, spend))),
                String::new(),
                spend
                    .filter(|_| total.orders > 0 && total.costed_orders == total.orders)
                    .map(|spend| signed(total.profit_cents - spend))
                    .unwrap_or_default(),
            ],
        );
    }
    // What a supplier could not fill and what became of it, as the page
    // says it: counted in every order placed over the period, cancelled
    // since or not, a currency at a time. No line where nothing went
    // missing.
    for total in totals.iter().filter(|total| total.unfilled > 0) {
        for (section, key, says, count) in [
            (
                "goods_unfilled",
                "",
                "Goods a supplier could not fill in the orders placed over the period",
                total.unfilled,
            ),
            (
                "replacements",
                "offered",
                "Of those goods the ones replacements were offered for",
                total.replacements_offered,
            ),
            (
                "replacements",
                "taken",
                "The ones the shopper took another product for",
                total.replacements_accepted,
            ),
            (
                "replacements",
                "refunded",
                "The ones the shopper took their money back for",
                total.replacements_refunded,
            ),
        ] {
            let mut cells = sums_cells(section, key, says);
            cells.extend([total.currency.clone(), String::new(), count.to_string()]);
            line(&mut out, &cells);
        }
    }
    // The cells that say which kind of channel a line is of, and which
    // assistant: the file's last two.
    let of = |channel: timada_orders::Channel| {
        [
            String::new(),
            String::new(),
            channel.kind.key().to_owned(),
            channel.assistant.unwrap_or("").to_owned(),
        ]
    };
    for source in sales_by_source(db, tenant_id, period).await? {
        let mut cells = vec![
            "source".to_owned(),
            crate::export::typed(source.source.as_deref().unwrap_or("")),
            String::new(),
            source.currency.clone(),
            source.orders.to_string(),
            String::new(),
            cents(source.revenue_cents),
            cents(source.refunded_cents),
            whole(source.profit_cents, source.costed_orders, source.orders),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ];
        cells.extend(of(timada_orders::channel_kind(source.source.as_deref())));
        line(&mut out, &cells);
    }
    for row in &report.kinds.rows {
        let mut cells = sums_cells("channel_kind", row.kind.key(), row.kind.label());
        cells.extend(kind_cells(&report.currency, &row.sums));
        cells.extend(of(timada_orders::Channel {
            kind: row.kind,
            assistant: None,
        }));
        line(&mut out, &cells);
    }
    for row in &report.kinds.assistants {
        let mut cells = sums_cells("assistant", row.name, row.name);
        cells.extend(kind_cells(&report.currency, &row.sums));
        cells.extend(of(timada_orders::Channel {
            kind: timada_orders::ChannelKind::Assistant,
            assistant: Some(row.name),
        }));
        line(&mut out, &cells);
    }
    for row in &report.kinds.products {
        let mut cells = vec![
            "channel_product".to_owned(),
            row.product_id.clone(),
            crate::export::typed(&row.name),
            report.currency.clone(),
            String::new(),
            row.quantity.to_string(),
            cents(row.sales_cents),
            String::new(),
            row.whole_profit_cents().map(signed).unwrap_or_default(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ];
        cells.extend(of(row.channel));
        line(&mut out, &cells);
    }
    for row in &report.kinds.landings {
        let mut cells = vec![
            "channel_landing".to_owned(),
            crate::export::typed(row.landing.as_deref().unwrap_or("")),
            String::new(),
            row.currency.clone(),
            row.orders.to_string(),
            String::new(),
            cents(row.revenue_cents),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ];
        cells.extend(of(row.channel));
        line(&mut out, &cells);
    }
    for row in &report.channels {
        line(
            &mut out,
            &[
                "channel".to_owned(),
                row.key().to_owned(),
                row.label().to_owned(),
                report.currency.clone(),
                row.orders.to_string(),
                String::new(),
                cents(row.revenue_cents),
                cents(row.refunded_cents),
                whole(row.profit_cents, row.costed_orders, row.orders),
                row.spend_cents.map(cents).unwrap_or_default(),
                decimal(row.return_hundredths()),
                String::new(),
                row.after_ads_cents().map(signed).unwrap_or_default(),
            ],
        );
    }
    for (section, rows) in [
        ("product", &report.products),
        ("category", &report.categories),
    ] {
        for row in rows {
            line(
                &mut out,
                &[
                    section.to_owned(),
                    row.key.clone(),
                    crate::export::typed(&row.name),
                    report.currency.clone(),
                    String::new(),
                    row.quantity.to_string(),
                    cents(row.sales_cents),
                    String::new(),
                    whole(row.profit_cents, row.costed_quantity, row.quantity),
                    cents(row.spend_cents),
                    decimal(row.return_hundredths()),
                    decimal(row.break_even_hundredths()),
                    row.after_ads_cents()
                        .filter(|_| row.quantity > 0 || row.spend_cents > 0)
                        .map(signed)
                        .unwrap_or_default(),
                ],
            );
        }
    }
    let by_country =
        countries::country_report(db, rates, campaigns, tenant_id, period, (first, last)).await?;
    for row in &by_country.rows {
        line(
            &mut out,
            &[
                "country".to_owned(),
                row.key().to_owned(),
                row.name().to_owned(),
                by_country.currency.clone(),
                row.orders.to_string(),
                row.items.to_string(),
                cents(row.revenue_cents),
                cents(row.refunded_cents),
                whole(row.profit_cents, row.costed_orders, row.orders),
                row.spend_cents
                    .filter(|_| !report.spend_unread)
                    .map(cents)
                    .unwrap_or_default(),
                decimal(row.return_hundredths()),
                decimal(row.break_even_hundredths()),
                row.after_ads_cents()
                    .filter(|_| !report.spend_unread)
                    .filter(|_| row.orders > 0 || row.spend_cents.is_some_and(|spend| spend > 0))
                    .map(signed)
                    .unwrap_or_default(),
            ],
        );
    }
    let opened = opening::openings(db, rates, campaigns, tenant_id, last).await?;
    for row in &opened.rows {
        line(
            &mut out,
            &[
                "since_opened".to_owned(),
                row.country.clone(),
                row.name().to_owned(),
                opened.currency.clone(),
                row.orders.to_string(),
                String::new(),
                cents(row.revenue_cents),
                String::new(),
                // What the orders that kept their costs left.
                signed(row.margin_cents),
                cents(row.spend_cents),
                String::new(),
                String::new(),
                signed(row.ahead_cents()),
                row.opened_on.clone(),
                row.paid_back_on.clone().unwrap_or_default(),
            ],
        );
        // The profit above is of the orders that kept their costs: how
        // many did not is said, as the page and the tool say it.
        let without = row.orders - row.costed_orders;
        if without > 0 {
            let mut cells = sums_cells(
                "since_opened_without_costs",
                &row.country,
                "Orders of the country since it was opened that did not keep their costs: the profit of its line counts none of them",
            );
            cells.extend([opened.currency.clone(), without.to_string()]);
            line(&mut out, &cells);
        }
    }
    for state in sales_by_us_state(db, tenant_id, period).await? {
        let code = state.state.as_deref().unwrap_or("");
        line(
            &mut out,
            &[
                "us_state".to_owned(),
                code.to_owned(),
                us_state_name(code).unwrap_or("").to_owned(),
                state.currency.clone(),
                state.orders.to_string(),
                String::new(),
                cents(state.revenue_cents),
                cents(state.refunded_cents),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ],
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
