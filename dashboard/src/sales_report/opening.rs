//! What a country has cost and left since it was opened: its ad spend added
//! up day after day against the margin of what was delivered there, and
//! the day the margin caught up with the spend.
//!
//! A country is opened the first day one of its own campaigns cost
//! something ([`super::countries::campaign_countries`]); the sales delivered
//! there before that day are not counted, the country was not being paid
//! for yet. Its margin is what its orders left before ads (goods, shipping,
//! fees and VAT taken off, and their refunds), for the orders that kept
//! their costs: an order that did not counts for nothing, and is counted
//! apart. It has paid for itself the first day the margin added up since
//! the opening reaches the spend added up since; where it stands today is
//! told beside, for it may fall behind again.
//!
//! The spend is read as far back as Google Ads' numbers are kept
//! ([`timada_google::KEPT_DAYS`] days): a country whose first day of spend
//! is the oldest day kept may have opened before it ([`Opening::or_earlier`]).
//!
//! The days are UTC days for the sales and the Google Ads account's own for
//! the spend: a sale placed around midnight may count a day off, which
//! moves no total. Everything is in the account's currency, a sale in
//! another counted at the rate of its day ([`super::convert`]).

use std::collections::{BTreeMap, BTreeSet};

use timada_core::civil::{format_date, parse_date};
use timada_google::{KEPT_DAYS, ads_account_of, ads_campaign_days, ads_currency_of};
use timada_orders::{Period, sales_by_day};

use super::convert::Converter;
use super::countries::country_name;
use crate::db::Db;
use crate::ecb::EuroRates;

/// What a country sold on a day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DaySold {
    pub orders: i64,
    pub costed_orders: i64,
    pub revenue_cents: i64,
    /// What the orders that kept their costs left, before ads.
    pub margin_cents: i64,
}

/// A country since the day it was opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opening {
    /// The country's two letters.
    pub country: String,
    /// The first day one of its campaigns cost something (`2026-11-20`).
    pub opened_on: String,
    /// That day is the oldest the account's numbers are kept for: the
    /// country may have opened before it.
    pub or_earlier: bool,
    /// How many days it has been open, the first and the last counted
    /// included.
    pub days: i64,
    /// The orders delivered there since, and how many kept their costs.
    pub orders: i64,
    pub costed_orders: i64,
    pub revenue_cents: i64,
    /// What its campaigns cost since.
    pub spend_cents: i64,
    /// What its orders left since, before ads.
    pub margin_cents: i64,
    /// The most the spend was ever ahead of the margin: what had to be
    /// advanced to open the country.
    pub deepest_cents: i64,
    /// The first day the margin added up reached the spend added up, and
    /// how many days after the opening that was.
    pub paid_back_on: Option<String>,
    pub paid_back_after_days: Option<i64>,
}

impl Opening {
    pub fn name(&self) -> &str {
        country_name(&self.country)
    }

    /// The margin less the spend, as of the last day counted: ahead when
    /// above nothing.
    pub fn ahead_cents(&self) -> i64 {
        self.margin_cents - self.spend_cents
    }
}

/// A day number (days since 1970-01-01) as a date.
fn date_of(day: i64) -> String {
    format_date(day.max(0) as u64 * 86_400)
}

/// The day number of a date; `None` for what is not one.
fn day_of(date: &str) -> Option<i64> {
    parse_date(date).map(|at| (at / 86_400) as i64)
}

/// A country from the first day it cost something to the day `until`,
/// included: `spent` is what its campaigns cost each day, in millionths,
/// and `sold` what was delivered there each day. `None` for a country that
/// cost nothing by then.
pub fn since_opened(
    country: &str,
    spent: &BTreeMap<i64, i64>,
    sold: &BTreeMap<i64, DaySold>,
    until: i64,
) -> Option<Opening> {
    let opened = *spent.range(..=until).find(|(_, micros)| **micros > 0)?.0;
    let mut opening = Opening {
        country: country.to_owned(),
        opened_on: date_of(opened),
        days: until - opened + 1,
        ..Opening::default()
    };
    // Every day something was spent or sold from the opening on, in order.
    let days: BTreeSet<i64> = spent
        .range(opened..=until)
        .map(|(day, _)| *day)
        .chain(sold.range(opened..=until).map(|(day, _)| *day))
        .collect();
    let mut spend_micros: i64 = 0;
    for day in days {
        spend_micros += spent.get(&day).copied().unwrap_or(0).max(0);
        if let Some(sold) = sold.get(&day) {
            opening.orders += sold.orders;
            opening.costed_orders += sold.costed_orders;
            opening.revenue_cents += sold.revenue_cents;
            opening.margin_cents += sold.margin_cents;
        }
        // In millionths on both sides: no cent is rounded on the way.
        let behind = i128::from(spend_micros) - i128::from(opening.margin_cents) * 10_000;
        opening.deepest_cents = opening
            .deepest_cents
            .max(((behind + 9_999) / 10_000).max(0) as i64);
        if behind <= 0 && opening.paid_back_on.is_none() {
            opening.paid_back_on = Some(date_of(day));
            opening.paid_back_after_days = Some(day - opened);
        }
    }
    opening.spend_cents = (spend_micros + 5_000) / 10_000;
    Some(opening)
}

/// The countries of a shop since each was opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Openings {
    /// The Google Ads account's currency; empty for a shop with no
    /// account, or one whose ads never cost anything.
    pub currency: String,
    /// The country opened last first.
    pub rows: Vec<Opening>,
    /// The other currencies sales were counted from, each sale at the
    /// rate of its day.
    pub converted: Vec<String>,
    /// The currencies sales were left out in: no rate says what they are
    /// worth in the account's.
    pub left_out: Vec<String>,
    /// The same for a sentence, each with the days left out when its
    /// other days were counted (`Converter::left_out_said`).
    pub left_out_said: Vec<String>,
}

/// Each country `tenant_id` has a campaign in (`campaigns`: the country of
/// each campaign, by its number) since the first day it cost something, up
/// to the day `until` (`2026-11-20`), included. With `rates`, the sales in
/// another currency than the account's are counted in it; without, left
/// out.
pub async fn openings(
    db: &Db,
    rates: Option<&dyn EuroRates>,
    campaigns: &BTreeMap<String, String>,
    tenant_id: &str,
    until: &str,
) -> anyhow::Result<Openings> {
    let mut report = Openings::default();
    let (Some(customer_id), Some(until)) = (ads_account_of(db, tenant_id).await?, day_of(until))
    else {
        return Ok(report);
    };
    // What each country's campaigns cost, day by day.
    let mut spent: BTreeMap<&str, BTreeMap<i64, i64>> = BTreeMap::new();
    // The oldest and the newest day the account holds numbers for.
    let mut held: Option<(i64, i64)> = None;
    for row in ads_campaign_days(db, tenant_id, &customer_id).await? {
        let Some(day) = day_of(&row.day) else {
            continue;
        };
        held = Some(held.map_or((day, day), |(oldest, newest)| {
            (oldest.min(day), newest.max(day))
        }));
        let Some(country) = campaigns.get(&row.campaign_id) else {
            continue;
        };
        *spent
            .entry(country.as_str())
            .or_default()
            .entry(day)
            .or_default() += row.cost_micros;
    }
    let Some(first) = spent
        .values()
        .filter_map(|days| days.range(..=until).find(|(_, micros)| **micros > 0))
        .map(|(day, _)| *day)
        .min()
    else {
        return Ok(report);
    };
    report.currency = ads_currency_of(db, tenant_id, &customer_id)
        .await?
        .unwrap_or_default();

    // What was delivered in each of them since the first was opened.
    let period = Period {
        from: first * 86_400,
        to: (until + 1) * 86_400,
    };
    let mut converter = rates.map(|rates| Converter::new(rates, &report.currency));
    let mut left_out: Vec<String> = Vec::new();
    let mut sold: BTreeMap<String, BTreeMap<i64, DaySold>> = BTreeMap::new();
    for row in sales_by_day(db, tenant_id, period, "").await? {
        let Some(country) = row
            .country
            .as_ref()
            .filter(|c| spent.contains_key(c.as_str()))
        else {
            continue;
        };
        let (revenue_cents, margin_cents) = if row.currency == report.currency {
            (row.revenue_cents, row.profit_cents)
        } else {
            let rate = match converter.as_mut() {
                Some(converter) => converter.rate(&row.currency, row.day).await,
                None => None,
            };
            let Some(rate) = rate else {
                if !left_out.contains(&row.currency) {
                    left_out.push(row.currency.clone());
                }
                continue;
            };
            (rate.cents(row.revenue_cents), rate.cents(row.profit_cents))
        };
        let day = sold
            .entry(country.clone())
            .or_default()
            .entry(row.day)
            .or_default();
        day.orders += row.orders;
        day.costed_orders += row.costed_orders;
        day.revenue_cents += revenue_cents;
        day.margin_cents += margin_cents;
    }
    left_out.sort();
    match &converter {
        Some(converter) => {
            report.converted = converter.converted();
            report.left_out = converter.left_out();
            report.left_out_said = converter.left_out_said();
        }
        None => {
            report.left_out_said = left_out.clone();
            report.left_out = left_out;
        }
    }

    let none = BTreeMap::new();
    report.rows = spent
        .iter()
        .filter_map(|(country, spent)| {
            since_opened(country, spent, sold.get(*country).unwrap_or(&none), until)
        })
        .collect();
    // A history kept whole: what opened on its oldest day may be older.
    if let Some((oldest, newest)) = held
        && newest - oldest >= i64::from(KEPT_DAYS) - 7
    {
        let oldest = date_of(oldest);
        for row in &mut report.rows {
            row.or_earlier = row.opened_on == oldest;
        }
    }
    report
        .rows
        .sort_by(|a, b| (&b.opened_on, &a.country).cmp(&(&a.opened_on, &b.country)));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-01, in days since 1970-01-01.
    const NOV_1: i64 = 20_758;

    fn sold(orders: i64, costed: i64, revenue: i64, margin: i64) -> DaySold {
        DaySold {
            orders,
            costed_orders: costed,
            revenue_cents: revenue,
            margin_cents: margin,
        }
    }

    #[test]
    fn a_country_pays_for_itself_the_day_its_margin_reaches_its_spend() {
        assert_eq!(date_of(NOV_1), "2026-11-01");
        assert_eq!(day_of("2026-11-01"), Some(NOV_1));
        // 20.00 a day from the first of November, for ten days.
        let spent: BTreeMap<i64, i64> = (0..10).map(|n| (NOV_1 + n, 20_000_000)).collect();
        // Sold before the opening: not counted. Then 30.00 left on the
        // third day, 90.00 on the sixth, and an order without its costs.
        let sales: BTreeMap<i64, DaySold> = [
            (NOV_1 - 3, sold(1, 1, 10_000, 5_000)),
            (NOV_1 + 2, sold(1, 1, 9_000, 3_000)),
            (NOV_1 + 5, sold(3, 2, 30_000, 9_000)),
        ]
        .into_iter()
        .collect();
        let until = NOV_1 + 11;
        let opening = since_opened("DE", &spent, &sales, until).unwrap();
        assert_eq!(opening.name(), "Germany");
        assert_eq!(opening.opened_on, "2026-11-01");
        assert_eq!(opening.days, 12);
        assert_eq!((opening.orders, opening.costed_orders), (4, 3));
        assert_eq!(opening.revenue_cents, 39_000);
        assert_eq!(opening.spend_cents, 20_000);
        assert_eq!(opening.margin_cents, 12_000);
        assert_eq!(opening.ahead_cents(), -8_000);
        // On the sixth day 120.00 was spent and 120.00 left.
        assert_eq!(opening.paid_back_on.as_deref(), Some("2026-11-06"));
        assert_eq!(opening.paid_back_after_days, Some(5));
        // The day before, 100.00 was spent for 30.00 left; at the end,
        // 200.00 for 120.00: 80.00 behind, the deepest it went.
        assert_eq!(opening.deepest_cents, 8_000);

        // Counted up to the fifth day only: 100.00 spent, 30.00 left.
        let early = since_opened("DE", &spent, &sales, NOV_1 + 4).unwrap();
        assert_eq!(early.days, 5);
        assert_eq!((early.spend_cents, early.margin_cents), (10_000, 3_000));
        assert_eq!(early.paid_back_on, None);
        assert_eq!(early.deepest_cents, 7_000);
    }

    #[test]
    fn a_country_that_never_caught_up_says_so() {
        let spent: BTreeMap<i64, i64> = [(NOV_1, 0), (NOV_1 + 1, 15_000_000)].into_iter().collect();
        let sales: BTreeMap<i64, DaySold> = [(NOV_1 + 1, sold(1, 1, 4_000, 1_000))]
            .into_iter()
            .collect();
        let opening = since_opened("GB", &spent, &sales, NOV_1 + 1).unwrap();
        // A day that cost nothing is not the opening.
        assert_eq!(opening.opened_on, "2026-11-02");
        assert!(!opening.or_earlier);
        assert_eq!(opening.days, 1);
        assert_eq!(opening.paid_back_on, None);
        assert_eq!(opening.ahead_cents(), -500);
        assert_eq!(opening.deepest_cents, 500);
        // Nothing was ever spent, or not by the day asked: not opened.
        let quiet: BTreeMap<i64, i64> = [(NOV_1, 0)].into_iter().collect();
        assert_eq!(since_opened("GB", &quiet, &sales, NOV_1 + 1), None);
        assert_eq!(since_opened("GB", &spent, &sales, NOV_1), None);
    }
}
