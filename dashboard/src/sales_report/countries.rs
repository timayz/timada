//! A period's sales country by country, each beside what its ads cost: a
//! country that was just opened is judged on its own, not hidden behind
//! the ones that already sell.
//!
//! A sale is counted in the country it was delivered in. A country's ad
//! spend is what its own campaigns cost ([`crate::campaigns`]: a Shopping
//! campaign and a Search campaign on the shop's name a country), over the
//! same calendar days. The campaign made before each country had its own
//! stands for the shop's home country, and its whole cost with it, for as
//! long as it still shows elsewhere. A campaign timada did not create says
//! no country: its cost is told apart ([`CountryReport::other_spend_cents`]).
//!
//! As in the rest of the report, everything is in one currency (the Google
//! Ads account's when spend was read, else the one the shop sold the most
//! in): a sale in another is counted in it at the rate of the day it was
//! placed ([`super::convert`]), and left out only when no rate says.

use std::collections::BTreeMap;

use timada_google::{AdsFigures, ads_account_of, ads_by_campaign, ads_totals};
use timada_orders::{Period, sales_by_country};

use super::convert::{Converter, foreign_sales};
use super::{Paid, not_counted, paid_of, ratio};
use crate::cluster::Executor;
use crate::db::Db;
use crate::ecb::EuroRates;

/// What a country is called: `Germany`, or its two letters when they name
/// none. Northern Ireland is named too: no country of the standard, but
/// the code VAT gives it (`XI`), which the IOSS return and an order's note
/// read here.
pub fn country_name(code: &str) -> &str {
    if code == timada_invoicing::tax::NORTHERN_IRELAND {
        return "Northern Ireland";
    }
    rust_iso3166::from_alpha2(code).map_or(code, |country| country.name)
}

/// The country each campaign timada holds for the shop is for, by the
/// campaign's number at Google Ads.
pub async fn campaign_countries(
    store: &Executor,
    tenant_id: &str,
) -> anyhow::Result<BTreeMap<String, String>> {
    Ok(crate::campaigns::held_all(store, tenant_id)
        .await?
        .into_iter()
        .filter(|(country, campaign)| !country.is_empty() && !campaign.campaign_id.is_empty())
        .map(|(country, campaign)| (campaign.campaign_id, country))
        .collect())
}

/// What one country's campaigns cost and brought over a period, as Google
/// Ads counts it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountryAds {
    pub country: String,
    /// The campaigns added up, by their numbers.
    pub campaigns: Vec<String>,
    pub figures: AdsFigures,
}

/// The account's campaigns from `first` to `last` added up by the country
/// each is for, the one that cost the most first; then what the campaigns
/// that say no country cost together.
pub async fn ads_by_country(
    db: &Db,
    campaigns: &BTreeMap<String, String>,
    tenant_id: &str,
    customer_id: &str,
    (first, last): (&str, &str),
) -> anyhow::Result<(Vec<CountryAds>, AdsFigures)> {
    let mut countries: BTreeMap<String, CountryAds> = BTreeMap::new();
    let mut other = AdsFigures::default();
    let add = |sum: &mut AdsFigures, figures: AdsFigures| {
        sum.cost_micros += figures.cost_micros;
        sum.impressions += figures.impressions;
        sum.clicks += figures.clicks;
        sum.conversions_milli += figures.conversions_milli;
        sum.value_micros += figures.value_micros;
    };
    for line in ads_by_campaign(db, tenant_id, customer_id, first, last).await? {
        match campaigns.get(&line.key) {
            Some(country) => {
                let row = countries
                    .entry(country.clone())
                    .or_insert_with(|| CountryAds {
                        country: country.clone(),
                        ..CountryAds::default()
                    });
                row.campaigns.push(line.key.clone());
                add(&mut row.figures, line.figures());
            }
            None => add(&mut other, line.figures()),
        }
    }
    let mut countries: Vec<CountryAds> = countries.into_values().collect();
    countries.sort_by(|a, b| {
        (b.figures.cost_micros, &a.country).cmp(&(a.figures.cost_micros, &b.country))
    });
    Ok((countries, other))
}

/// What was delivered in one country over the period, and what its
/// campaigns cost.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountryRow {
    /// The country's two letters; `None` gathers the orders written before
    /// the country was kept.
    pub country: Option<String>,
    pub orders: i64,
    pub revenue_cents: i64,
    pub refunded_cents: i64,
    pub items: i64,
    pub costed_orders: i64,
    /// What the orders that kept their costs left, before ads: goods,
    /// shipping, fees and VAT taken off, and their refunds.
    pub profit_cents: i64,
    /// The orders an ad of Google Ads brought, and what they were paid.
    pub ad_orders: i64,
    pub ad_revenue_cents: i64,
    /// What the country's own campaigns cost; `None` for a country with no
    /// campaign of its own, or a shop whose ad spend is not read.
    pub spend_cents: Option<i64>,
    /// Whether orders delivered there were left out: paid in a currency
    /// no rate says the worth of in the report's. What is told above is
    /// then less than was sold.
    pub left_out: bool,
}

impl CountryRow {
    /// The row's key in a page or a file: the two letters, empty when not
    /// kept.
    pub fn key(&self) -> &str {
        self.country.as_deref().unwrap_or("")
    }

    pub fn name(&self) -> &str {
        match &self.country {
            Some(country) => country_name(country),
            None => "Not kept",
        }
    }

    /// What the orders its ads brought were paid for 1 spent, in
    /// hundredths; `None` with no spend.
    pub fn return_hundredths(&self) -> Option<i64> {
        ratio(self.ad_revenue_cents, self.spend_cents?)
    }

    /// What has to be sold there for 1 left before ads, in hundredths: the
    /// return its campaigns must reach to earn, to hold its own return
    /// against (#970, #1114). From the country's own sales, at its own
    /// prices and costs; `None` unless every order delivered there knows
    /// what it left, and they left something.
    pub fn break_even_hundredths(&self) -> Option<i64> {
        (self.orders > 0 && self.costed_orders == self.orders)
            .then(|| ratio(self.revenue_cents, self.profit_cents))
            .flatten()
    }

    /// What the country left once its ads are paid; `None` unless every
    /// order delivered there knows what it left, and the spend is known.
    pub fn after_ads_cents(&self) -> Option<i64> {
        let spend = self.spend_cents?;
        (self.costed_orders == self.orders).then_some(self.profit_cents - spend)
    }
}

/// A period's sales and ad spend, country by country.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountryReport {
    /// The currency of everything below; empty when there is neither spend
    /// nor sale.
    pub currency: String,
    /// Whether the shop has a Google Ads account chosen.
    pub connected: bool,
    /// The country that sold the most first, then the ones that only cost.
    pub rows: Vec<CountryRow>,
    /// What the campaigns that say no country cost over the days: the ones
    /// timada did not create.
    pub other_spend_cents: i64,
    /// The other currencies sales were counted from, each sale at the
    /// rate of its day.
    pub converted: Vec<String>,
    /// The currencies sales were left out in: no rate says what they are
    /// worth in the report's.
    pub left_out: Vec<String>,
    /// The same for a sentence, each with the days left out when its
    /// other days were counted (`Converter::left_out_said`).
    pub left_out_said: Vec<String>,
}

#[cfg(test)]
impl CountryReport {
    pub fn row(&self, country: &str) -> Option<&CountryRow> {
        self.rows
            .iter()
            .find(|row| row.country.as_deref() == Some(country))
    }
}

/// The sales of `tenant_id` placed over `period`, by the country they were
/// delivered in, against what each country's campaigns (`campaigns`, see
/// [`campaign_countries`]) cost on the days from `first` to `last`
/// (`2026-11-20`, both included). With `rates`, the sales in another
/// currency are counted in the report's; without, they are left out.
pub async fn country_report(
    db: &Db,
    rates: Option<&dyn EuroRates>,
    campaigns: &BTreeMap<String, String>,
    tenant_id: &str,
    period: Period,
    (first, last): (&str, &str),
) -> anyhow::Result<CountryReport> {
    let mut sales = sales_by_country(db, tenant_id, period).await?;
    let account = ads_account_of(db, tenant_id).await?;
    let mut report = CountryReport {
        connected: account.is_some(),
        ..CountryReport::default()
    };
    let mut spent = Vec::new();
    if let Some(customer_id) = &account {
        report.currency = ads_totals(db, tenant_id, customer_id, first, last)
            .await?
            .currency;
        let (countries, other) =
            ads_by_country(db, campaigns, tenant_id, customer_id, (first, last)).await?;
        spent = countries;
        report.other_spend_cents = other.cost_cents();
    }
    if report.currency.is_empty() {
        report.currency =
            super::most_ordered_in(sales.iter().map(|row| (row.currency.as_str(), row.orders)));
    }

    let mut rows: BTreeMap<Option<String>, CountryRow> = BTreeMap::new();
    fn of(
        rows: &mut BTreeMap<Option<String>, CountryRow>,
        country: Option<String>,
    ) -> &mut CountryRow {
        rows.entry(country.clone()).or_insert(CountryRow {
            country,
            ..CountryRow::default()
        })
    }
    match rates.filter(|_| !report.currency.is_empty()) {
        Some(rates) => {
            let mut converter = Converter::new(rates, &report.currency);
            sales.extend(foreign_sales(db, &mut converter, tenant_id, period).await?);
            report.converted = converter.converted();
            report.left_out = converter.left_out();
            report.left_out_said = converter.left_out_said();
        }
        None => {
            report.left_out = not_counted(
                &report.currency,
                sales.iter().map(|row| row.currency.as_str()),
            );
            report.left_out_said = report.left_out.clone();
        }
    }
    // The countries some orders were left out in, for want of a rate.
    let mut left_out: std::collections::BTreeSet<Option<String>> = Default::default();
    for sale in &sales {
        if sale.currency != report.currency {
            // Counted above at its days' rates, or left out for want of
            // one: the country's row says which.
            if report.left_out.contains(&sale.currency) {
                left_out.insert(sale.country.clone());
            }
            continue;
        }
        let row = of(&mut rows, sale.country.clone());
        row.orders += sale.orders;
        row.revenue_cents += sale.revenue_cents;
        row.refunded_cents += sale.refunded_cents;
        row.items += sale.items;
        row.costed_orders += sale.costed_orders;
        row.profit_cents += sale.profit_cents;
        if paid_of(sale.source.as_deref()) == Paid::GoogleAds {
            row.ad_orders += sale.orders;
            row.ad_revenue_cents += sale.revenue_cents;
        }
    }
    // A country with a campaign has a spend, were it nothing over these
    // days; the others have none to tell.
    if account.is_some() {
        for country in campaigns.values() {
            of(&mut rows, Some(country.clone()))
                .spend_cents
                .get_or_insert(0);
        }
    }
    for ads in &spent {
        of(&mut rows, Some(ads.country.clone())).spend_cents = Some(ads.figures.cost_cents());
    }
    // A country with nothing else to tell gets no row for it.
    for (country, row) in &mut rows {
        row.left_out = left_out.contains(country);
    }
    report.rows = rows.into_values().collect();
    report.rows.sort_by(|a, b| {
        (b.revenue_cents, b.spend_cents, &a.country).cmp(&(
            a.revenue_cents,
            a.spend_cents,
            &b.country,
        ))
    });
    Ok(report)
}
