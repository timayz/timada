//! Sales in another currency than the report's, counted in it: each at the
//! euro reference rate of the day it was placed ([`crate::ecb`]), instead
//! of left out of the comparison with what the ads cost.
//!
//! The Bank publishes a day's rates around 16:00 CET, and none on a day
//! its markets are closed: a sale of such a day counts at the last rate
//! published before it, so today's sales may move by a hair once today's
//! rate is out. A currency the Bank publishes no rate for, or a day whose
//! rates could not be read, is left out and named
//! ([`Converter::left_out`]).

use std::collections::{BTreeSet, HashMap};

use timada_core::civil::format_date;
use timada_orders::{
    CountrySales, DayProductSales, DaySales, Period, ProductSourceSales, product_sales_by_day,
    sales_by_day,
};

use crate::db::Db;
use crate::ecb::{EuroRates, RateAnswer};

/// The currency the Bank's rates are told in.
const EURO: &str = "EUR";
/// A rate of one for one, in millionths.
const ONE: u64 = 1_000_000;

/// Counts amounts of other currencies in the report's.
pub struct Converter<'a> {
    rates: &'a dyn EuroRates,
    into: String,
    /// The rates read so far: a currency on a day, in millionths of a
    /// unit per euro; `None` for one the rates do not say.
    read: HashMap<(String, i64), Option<u64>>,
    converted: BTreeSet<String>,
    left_out: BTreeSet<String>,
}

impl<'a> Converter<'a> {
    /// Into `into` (ISO 4217), by `rates`.
    pub fn new(rates: &'a dyn EuroRates, into: &str) -> Self {
        Self {
            rates,
            into: into.to_ascii_uppercase(),
            read: HashMap::new(),
            converted: BTreeSet::new(),
            left_out: BTreeSet::new(),
        }
    }

    /// The currency amounts are counted in.
    pub fn currency(&self) -> &str {
        &self.into
    }

    /// How many millionths of `currency` a euro bought on `day` (days
    /// since 1970-01-01).
    async fn per_euro(&mut self, currency: &str, day: i64) -> Option<u64> {
        if currency == EURO {
            return Some(ONE);
        }
        let key = (currency.to_owned(), day);
        if let Some(read) = self.read.get(&key) {
            return *read;
        }
        let date = format_date(day.max(0) as u64 * 86_400);
        let rate = match self.rates.rate_on(currency, &date).await {
            RateAnswer::Rate(rate) => rate.per_euro_micros().filter(|micros| *micros > 0),
            RateAnswer::NoSuchCurrency | RateAnswer::Unavailable(_) => None,
        };
        self.read.insert(key, rate);
        rate
    }

    /// What one unit of `currency` was worth on `day` in the report's
    /// currency, as a fraction: the two rates, the report's over the
    /// other. `None` when the rates do not say; the currency is then one
    /// of those left out.
    pub async fn rate(&mut self, currency: &str, day: i64) -> Option<Rate> {
        let currency = currency.to_ascii_uppercase();
        let into = self.into.clone();
        let rate = match (
            self.per_euro(&into, day).await,
            self.per_euro(&currency, day).await,
        ) {
            (Some(into), Some(from)) => Some(Rate { into, from }),
            _ => None,
        };
        match rate {
            Some(_) => self.converted.insert(currency),
            None => self.left_out.insert(currency),
        };
        rate
    }

    /// The currencies amounts were counted from, in order.
    pub fn converted(&self) -> Vec<String> {
        self.converted
            .iter()
            .filter(|currency| !self.left_out.contains(*currency))
            .cloned()
            .collect()
    }

    /// The currencies some amounts were left out in, for want of a rate.
    pub fn left_out(&self) -> Vec<String> {
        self.left_out.iter().cloned().collect()
    }
}

/// What one unit of a currency is worth in another on a day: the euro
/// rates of both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    into: u64,
    from: u64,
}

impl Rate {
    /// `cents` counted in the other currency, rounded to the nearest,
    /// halves away from nothing; a loss stays a loss.
    pub fn cents(self, cents: i64) -> i64 {
        let exact = i128::from(cents.unsigned_abs()) * i128::from(self.into);
        let from = i128::from(self.from);
        let rounded = ((exact + from / 2) / from) as i64;
        if cents < 0 { -rounded } else { rounded }
    }
}

/// One day's sales, counted at `rate`.
fn sale_at(rate: Rate, into: &str, day: &DaySales) -> CountrySales {
    CountrySales {
        currency: into.to_owned(),
        country: day.country.clone(),
        source: day.source.clone(),
        orders: day.orders,
        revenue_cents: rate.cents(day.revenue_cents),
        refunded_cents: rate.cents(day.refunded_cents),
        items: day.items,
        costed_orders: day.costed_orders,
        profit_cents: rate.cents(day.profit_cents),
    }
}

/// One day's sales of a product, counted at `rate`.
fn product_at(rate: Rate, into: &str, day: &DayProductSales) -> ProductSourceSales {
    ProductSourceSales {
        currency: into.to_owned(),
        product_id: day.product_id.clone(),
        name: day.name.clone(),
        source: day.source.clone(),
        quantity: day.quantity,
        sales_cents: rate.cents(day.sales_cents),
        costed_quantity: day.costed_quantity,
        costed_sales_cents: rate.cents(day.costed_sales_cents),
        profit_cents: rate.cents(day.profit_cents),
    }
}

/// The sales of `tenant_id` over `period` by country and channel in the
/// currencies that are not the report's, each day counted at its rate.
pub async fn foreign_sales(
    db: &Db,
    converter: &mut Converter<'_>,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<CountrySales>> {
    let into = converter.currency().to_owned();
    let mut sales = Vec::new();
    for day in sales_by_day(db, tenant_id, period, &into).await? {
        if let Some(rate) = converter.rate(&day.currency, day.day).await {
            sales.push(sale_at(rate, &into, &day));
        }
    }
    Ok(sales)
}

/// The same by product and channel.
pub async fn foreign_products(
    db: &Db,
    converter: &mut Converter<'_>,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<ProductSourceSales>> {
    let into = converter.currency().to_owned();
    let mut products = Vec::new();
    for day in product_sales_by_day(db, tenant_id, period, &into).await? {
        if let Some(rate) = converter.rate(&day.currency, day.day).await {
            products.push(product_at(rate, &into, &day));
        }
    }
    Ok(products)
}

#[cfg(test)]
mod tests {
    use timada_invoicing::rates::RateTable;

    use super::*;

    /// 2026-11-20, in days since 1970-01-01.
    const DAY: i64 = 20_777;

    fn table() -> RateTable {
        let mut table = RateTable::default();
        table.insert("2026-11-19", "USD", "1.2500");
        table.insert("2026-11-20", "USD", "1.1000");
        table.insert("2026-11-20", "GBP", "0.8800");
        table
    }

    #[test]
    fn the_day_is_the_one_meant() {
        assert_eq!(format_date(DAY as u64 * 86_400), "2026-11-20");
    }

    #[tokio::test]
    async fn an_amount_is_counted_at_its_day_s_rate() {
        let table = table();
        let mut euros = Converter::new(&table, "eur");
        // 110.00 dollars the day a euro bought 1.10.
        let rate = euros.rate("USD", DAY).await.unwrap();
        assert_eq!(rate.cents(11000), 10000);
        assert_eq!(rate.cents(-11000), -10000);
        // The day before, a euro bought 1.25.
        assert_eq!(
            euros.rate("USD", DAY - 1).await.unwrap().cents(12500),
            10000
        );
        // A day the Bank published nothing: the last rate before it.
        assert_eq!(
            euros.rate("USD", DAY + 2).await.unwrap().cents(11000),
            10000
        );
        // Euros into dollars, and pounds into dollars through the euro.
        let mut dollars = Converter::new(&table, "USD");
        assert_eq!(dollars.rate("EUR", DAY).await.unwrap().cents(10000), 11000);
        assert_eq!(dollars.rate("GBP", DAY).await.unwrap().cents(8800), 11000);
        assert_eq!(
            dollars.converted(),
            vec!["EUR".to_owned(), "GBP".to_owned()]
        );
        assert!(dollars.left_out().is_empty());
    }

    #[tokio::test]
    async fn a_currency_without_a_rate_is_left_out_and_named() {
        let table = table();
        let mut euros = Converter::new(&table, "EUR");
        // No rate published for it at all, and none this far back.
        assert_eq!(euros.rate("AED", DAY).await, None);
        assert_eq!(euros.rate("USD", DAY - 60).await, None);
        assert!(euros.rate("USD", DAY).await.is_some());
        assert_eq!(euros.left_out(), vec!["AED".to_owned(), "USD".to_owned()]);
        // One left out on some days is not told as counted.
        assert!(euros.converted().is_empty());
    }
}
