//! What a product costs in a country the shop prices apart, when nobody
//! typed it: the shop's price at the euro reference rate of the day, by the
//! market's multiplier and ending (`timada_catalog::Market`). Worked out
//! once and kept in the product's stream for the country: it stands until
//! the shop's price or the market's rule changes, and does not follow the
//! rate.
//!
//! A saga hears what moves either: a product priced, a variant added,
//! priced or removed, a reduction set, a market opened or changed. It reads
//! the streams at that moment, so two events of one product come to the
//! same prices in either order. A market that opens walks the shop's
//! products off the read model, a page at a time: a product made in the
//! second before is found by its own price instead.

use std::sync::Arc;

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_catalog::aggregator::market::{MarketCostBasisSet, MarketOpened};
use timada_catalog::aggregator::{
    CompareAtSet, Priced, VariantCompareAtSet, VariantDefined, VariantPriced, VariantRemoved,
    VariantsRepriced,
};
use timada_catalog::{CountryAmount, Market, PriceBasis, WorkedPrices, product_ids_after};
use timada_core::db::Db;

use crate::cluster::Executor;
use crate::ecb::{EuroRates, RateAnswer};

pub const SUBSCRIPTION: &str = "timada-dashboard/country-prices";
/// Who the prices worked out are written by.
pub const WORKER: &str = "timada-dashboard";
/// How many products of a shop a market that opens reads at a time.
const PAGE: i64 = 200;
/// One unit of a currency against itself, in millionths.
const SAME: u64 = 1_000_000;

/// How much of one currency another is worth on a day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cross {
    /// Units of the second currency for one of the first, in millionths.
    pub micros: u64,
    /// The day the rates were published; empty between a currency and
    /// itself.
    pub day: String,
}

impl Cross {
    /// `cents` of the first currency in the second's minor units, rounded
    /// to the nearest, halves up.
    pub fn convert(&self, cents: u64) -> Option<u64> {
        let exact = u128::from(cents) * u128::from(self.micros);
        u64::try_from((exact + u128::from(SAME) / 2) / u128::from(SAME)).ok()
    }
}

/// Why two currencies have no rate between them.
#[derive(Debug, PartialEq, Eq)]
pub enum NoCross {
    /// The Bank publishes no rate for one of them: nothing to wait for.
    NoSuchCurrency(String),
    /// The rates could not be read: to try again.
    Unavailable(String),
}

/// How many euros of a day's reference rates one unit of `currency` is, as
/// its millionths per euro and the day published.
async fn per_euro(
    rates: &dyn EuroRates,
    currency: &str,
    day: &str,
) -> Result<(u64, String), NoCross> {
    if currency.eq_ignore_ascii_case(timada_invoicing::rates::EURO) {
        return Ok((SAME, String::new()));
    }
    match rates.rate_on(currency, day).await {
        RateAnswer::Rate(rate) => match rate.per_euro_micros() {
            Some(micros) if micros > 0 => Ok((micros, rate.date)),
            _ => Err(NoCross::Unavailable(format!(
                "the rate of {currency} does not read as a number"
            ))),
        },
        RateAnswer::NoSuchCurrency => Err(NoCross::NoSuchCurrency(currency.to_owned())),
        RateAnswer::Unavailable(reason) => Err(NoCross::Unavailable(reason)),
    }
}

/// What one unit of `from` is worth in `to` at the euro reference rates of
/// `day`, through the euro.
pub async fn cross(
    rates: &dyn EuroRates,
    from: &str,
    to: &str,
    day: &str,
) -> Result<Cross, NoCross> {
    if from.eq_ignore_ascii_case(to) {
        return Ok(Cross {
            micros: SAME,
            day: String::new(),
        });
    }
    let (from_micros, from_day) = per_euro(rates, from, day).await?;
    let (to_micros, to_day) = per_euro(rates, to, day).await?;
    let micros = (u128::from(to_micros) * u128::from(SAME) + u128::from(from_micros) / 2)
        / u128::from(from_micros);
    Ok(Cross {
        micros: u64::try_from(micros)
            .map_err(|_| NoCross::Unavailable("a rate out of range".to_owned()))?,
        day: if to_day.is_empty() { from_day } else { to_day },
    })
}

/// Whether the product is linked to an item of the supplier's, as the read
/// model has it.
async fn is_linked(db: &Db, tenant_id: &str, product_id: &str) -> anyhow::Result<bool> {
    Ok(
        timada_aliexpress::link_of_product(db, tenant_id, product_id)
            .await?
            .is_some(),
    )
}

/// Works out what the product costs in each of the shop's markets, or in
/// `only` one, where the prices held came from other amounts or another
/// rule. An error is the store's, or the rates being out of reach: the
/// pass is run again.
///
/// The product is `linked` to an item of the supplier's or not. A linked one's prices in a market that starts from
/// the supplier's cost are the supplier's reads' to work out
/// ([`work_out_from_cost`]): once one did, they are left alone here,
/// whatever the shop's own price does.
pub async fn work_out(
    store: &Executor,
    rates: &dyn EuroRates,
    tenant_id: &str,
    product_id: &str,
    only: Option<&str>,
    now: u64,
    linked: bool,
) -> anyhow::Result<()> {
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let markets = catalog.load_markets().await?;
    let cost_based = match linked {
        true => catalog.load_cost_based_markets().await?,
        false => Vec::new(),
    };
    let markets: Vec<&Market> = markets
        .iter()
        .filter(|market| only.is_none_or(|country| market.country == country))
        .collect();
    if markets.is_empty() {
        return Ok(());
    }
    let Some(product) = catalog.load_product(product_id).await? else {
        return Ok(());
    };
    let shop = product.shop_amounts();
    let Some(currency) = product.currency().filter(|_| !shop.is_empty()) else {
        return Ok(());
    };
    if product.is_archived() || product.is_deleted() {
        return Ok(());
    }
    let day = timada_core::civil::format_date(now);
    for market in markets {
        let mut basis = PriceBasis {
            currency: currency.to_owned(),
            amounts: shop.clone(),
            multiplier_bps: market.multiplier_bps,
            ending: market.ending.as_str().to_owned(),
            rate_micros: SAME,
            rate_day: String::new(),
        };
        // Worked out from the same already: no rate to read. From the
        // supplier's cost for the country: not this rule's to move.
        let held = catalog.load_market_price(product_id, market).await?;
        if held.as_ref().is_some_and(|held| held.from_cost) {
            if cost_based.contains(&market.country) {
                continue;
            }
        } else if held
            .and_then(|held| held.basis)
            .is_some_and(|held| held.same_source(&basis))
        {
            continue;
        }
        let rate = match cross(rates, currency, &market.currency, &day).await {
            Ok(rate) => rate,
            Err(NoCross::NoSuchCurrency(without)) => {
                tracing::warn!(tenant = %tenant_id, product = %product_id, country = %market.country, currency = %without, "no euro reference rate for this currency: the country's prices are left to be typed");
                continue;
            }
            // The one fault of an outside service this saga fails its pass
            // on: nothing else would work the prices out later.
            Err(NoCross::Unavailable(reason)) => {
                anyhow::bail!("the euro reference rates could not be read: {reason}");
            }
        };
        let Some(amounts) = market.work_out(&shop, |cents| rate.convert(cents)) else {
            tracing::warn!(tenant = %tenant_id, product = %product_id, country = %market.country, "a price does not fit once converted: the country's prices are left to be typed");
            continue;
        };
        basis.rate_micros = rate.micros;
        basis.rate_day = rate.day;
        match catalog
            .keep_worked_prices(
                WORKER,
                product_id,
                WorkedPrices {
                    country: market.country.clone(),
                    currency: market.currency.clone(),
                    amounts,
                    basis,
                },
            )
            .await
        {
            Ok(true) => {
                tracing::debug!(tenant = %tenant_id, product = %product_id, country = %market.country, "a country's prices were worked out");
            }
            Ok(false) => {}
            Err(err) if err.is_store_fault() => return Err(err.into()),
            Err(err) => {
                tracing::warn!(tenant = %tenant_id, product = %product_id, country = %market.country, %err, "a country's prices were not kept");
            }
        }
    }
    Ok(())
}

/// Keeps what a product linked to an item of the supplier's costs in
/// `market`, a market that starts from the supplier's cost: `amounts` are
/// what the shop's price rule makes of the item delivered to the country,
/// in `currency`, and the market's rule turns them into the country's as
/// it does the shop's own prices. Whether anything was written: nothing
/// while the prices held came from the same amounts and the same rule. An
/// error is the store's; rates out of reach leave the prices as they are
/// until the next read.
#[allow(clippy::too_many_arguments)]
pub async fn work_out_from_cost<E: evento::Executor + Clone>(
    store: &E,
    rates: &dyn EuroRates,
    tenant_id: &str,
    product_id: &str,
    market: &Market,
    currency: &str,
    amounts: Vec<CountryAmount>,
    now: u64,
) -> anyhow::Result<bool> {
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let mut basis = PriceBasis {
        currency: currency.to_owned(),
        amounts,
        multiplier_bps: market.multiplier_bps,
        ending: market.ending.as_str().to_owned(),
        rate_micros: SAME,
        rate_day: String::new(),
    };
    let held = catalog.load_market_price(product_id, market).await?;
    if held.is_some_and(|held| {
        held.from_cost && held.basis.is_some_and(|held| held.same_source(&basis))
    }) {
        return Ok(false);
    }
    let day = timada_core::civil::format_date(now);
    let rate = match cross(rates, currency, &market.currency, &day).await {
        Ok(rate) => rate,
        Err(NoCross::NoSuchCurrency(without)) => {
            tracing::warn!(tenant = %tenant_id, product = %product_id, country = %market.country, currency = %without, "no euro reference rate for this currency: the country's prices are left to be typed");
            return Ok(false);
        }
        Err(NoCross::Unavailable(reason)) => {
            tracing::warn!(tenant = %tenant_id, product = %product_id, country = %market.country, %reason, "the euro reference rates could not be read: the country's prices stay until the next read of the supplier");
            return Ok(false);
        }
    };
    let Some(amounts) = market.work_out(&basis.amounts, |cents| rate.convert(cents)) else {
        tracing::warn!(tenant = %tenant_id, product = %product_id, country = %market.country, "a price does not fit once converted: the country's prices are left to be typed");
        return Ok(false);
    };
    basis.rate_micros = rate.micros;
    basis.rate_day = rate.day;
    match catalog
        .keep_cost_prices(
            WORKER,
            product_id,
            WorkedPrices {
                country: market.country.clone(),
                currency: market.currency.clone(),
                amounts,
                basis,
            },
        )
        .await
    {
        Ok(kept) => Ok(kept),
        Err(err) if err.is_store_fault() => Err(err.into()),
        Err(err) => {
            tracing::warn!(tenant = %tenant_id, product = %product_id, country = %market.country, %err, "a country's prices from the supplier's cost were not kept");
            Ok(false)
        }
    }
}

/// Works out what every product of the shop costs in `country`, a page of
/// the read model at a time.
pub async fn work_out_market(
    store: &Executor,
    db: &Db,
    rates: &dyn EuroRates,
    tenant_id: &str,
    country: &str,
    now: u64,
) -> anyhow::Result<()> {
    let mut after = String::new();
    loop {
        let ids = product_ids_after(db, tenant_id, &after, PAGE).await?;
        let Some(last) = ids.last().cloned() else {
            return Ok(());
        };
        for id in &ids {
            let linked = is_linked(db, tenant_id, id).await?;
            work_out(store, rates, tenant_id, id, Some(country), now, linked).await?;
        }
        after = last;
    }
}

/// The store, the read models and the rates.
#[derive(Clone)]
struct Parts {
    store: Executor,
    db: Db,
    rates: Arc<dyn EuroRates>,
}

/// Works out the prices of the countries a shop prices apart when what
/// they come from moves. A saga: it follows the node's own work group, in
/// every shop.
pub fn subscription<E: evento::Executor>(
    store: Executor,
    db: Db,
    rates: Arc<dyn EuroRates>,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts { store, db, rates })
        .handler(on_priced())
        .handler(on_variant_defined())
        .handler(on_variant_priced())
        .handler(on_variants_repriced())
        .handler(on_variant_removed())
        .handler(on_compare_at_set())
        .handler(on_variant_compare_at_set())
        .handler(on_market_opened())
        .handler(on_market_cost_basis_set())
        .retry(5)
}

/// What every event of a product that moves what it costs comes to: its
/// prices in the shop's markets are worked out again where they came from
/// something else.
async fn on_moved<E: evento::Executor>(
    context: &Context<'_, E>,
    tenant_id: &str,
    product_id: &str,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    let linked = is_linked(&parts.db, tenant_id, product_id).await?;
    work_out(
        &parts.store,
        parts.rates.as_ref(),
        tenant_id,
        product_id,
        None,
        crate::auth::now(),
        linked,
    )
    .await
}

#[evento::subscription]
async fn on_priced<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Priced>,
) -> anyhow::Result<()> {
    on_moved(context, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_variant_defined<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<VariantDefined>,
) -> anyhow::Result<()> {
    on_moved(context, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_variant_priced<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<VariantPriced>,
) -> anyhow::Result<()> {
    on_moved(context, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_variants_repriced<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<VariantsRepriced>,
) -> anyhow::Result<()> {
    on_moved(context, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_variant_removed<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<VariantRemoved>,
) -> anyhow::Result<()> {
    on_moved(context, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_compare_at_set<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<CompareAtSet>,
) -> anyhow::Result<()> {
    on_moved(context, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_variant_compare_at_set<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<VariantCompareAtSet>,
) -> anyhow::Result<()> {
    on_moved(context, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_market_opened<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<MarketOpened>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    work_out_market(
        &parts.store,
        &parts.db,
        parts.rates.as_ref(),
        &event.tenant,
        &event.data.country,
        crate::auth::now(),
    )
    .await
}

/// A market that goes back to the shop's price has its products worked out
/// from it again; one that turns to the supplier's cost keeps its prices
/// until the supplier is read for the country.
#[evento::subscription]
async fn on_market_cost_basis_set<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<MarketCostBasisSet>,
) -> anyhow::Result<()> {
    if event.data.from_cost {
        return Ok(());
    }
    let parts: Parts = context.extract();
    work_out_market(
        &parts.store,
        &parts.db,
        parts.rates.as_ref(),
        &event.tenant,
        &event.data.country,
        crate::auth::now(),
    )
    .await
}

#[cfg(test)]
mod tests;
