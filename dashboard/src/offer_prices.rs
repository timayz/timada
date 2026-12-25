//! What a checkout offer costs in a country the shop prices apart, when
//! nobody typed it: the offer's price at the euro reference rate of the
//! day, by the market's multiplier and ending, as a product's price is
//! (`timada_catalog::Market::price`); its minimum for the rest of the cart
//! the same way, to a whole unit. Worked out once and kept in the shop's
//! offers stream: it stands until the market's rule changes, and does not
//! follow the rate. An offer's own price never changes.
//!
//! A saga hears what calls for one: an offer created, a market opened or
//! changed. It reads the streams at that moment, so an offer and a market
//! made in the same second come to the same prices in either order. One
//! event an offer carries every country worked out for it, so the stream
//! all the shop's offers share grows by the offers, not by the countries.

use std::sync::Arc;

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_catalog::aggregator::market::MarketOpened;
use timada_catalog::{Market, PriceEnding};
use timada_discounts::aggregator::OfferCreated;
use timada_discounts::{Offer, OfferCountryPrice};

use crate::cluster::Executor;
use crate::country_prices::{Cross, NoCross, cross};
use crate::ecb::EuroRates;

pub const SUBSCRIPTION: &str = "timada-dashboard/offer-prices";
/// Who the prices worked out are written by.
pub const WORKER: &str = crate::country_prices::WORKER;

/// What `offer` costs in `market` at `rate`; `None` when an amount does not
/// fit once converted.
fn price_in(offer: &Offer, market: &Market, rate: &Cross) -> Option<OfferCountryPrice> {
    let price_cents = market.price(rate.convert(offer.price_cents)?);
    let min_subtotal_cents = match offer.min_subtotal_cents {
        // A threshold is said in whole units, whatever the prices end in.
        Some(min) => Some(
            Market {
                ending: PriceEnding::Whole,
                ..market.clone()
            }
            .price(rate.convert(min)?),
        ),
        None => None,
    };
    Some(OfferCountryPrice {
        country: market.country.clone(),
        currency: market.currency.clone(),
        price_cents,
        min_subtotal_cents,
        multiplier_bps: market.multiplier_bps,
        ending: market.ending.as_str().to_owned(),
        rate_micros: rate.micros,
        rate_day: rate.day.clone(),
    })
}

/// Works out what the shop's offers, or `only_offer`, cost in each of its
/// markets, or in `only_country`, where the price held came from another
/// rule. An error is the store's, or the rates being out of reach: the
/// pass is run again.
pub async fn work_out(
    store: &Executor,
    rates: &dyn EuroRates,
    tenant_id: &str,
    only_offer: Option<&str>,
    only_country: Option<&str>,
    now: u64,
) -> anyhow::Result<()> {
    let discounts = timada_discounts::Command::new(store.clone(), tenant_id);
    let offers = discounts.offers().await?;
    if offers.is_empty() {
        return Ok(());
    }
    let markets = timada_catalog::Command::new(store.clone(), tenant_id)
        .load_markets()
        .await?;
    let day = timada_core::civil::format_date(now);
    for offer in offers
        .iter()
        .filter(|offer| only_offer.is_none_or(|only| offer.id == only))
    {
        let mut prices = Vec::new();
        for market in markets
            .iter()
            .filter(|market| only_country.is_none_or(|only| market.country == only))
        {
            // Worked out by the same rule already: no rate to read.
            if offer
                .country(&market.country)
                .and_then(|held| held.worked.as_ref())
                .is_some_and(|held| held.by_rule_of(market))
            {
                continue;
            }
            let rate = match cross(rates, &offer.currency, &market.currency, &day).await {
                Ok(rate) => rate,
                Err(NoCross::NoSuchCurrency(without)) => {
                    tracing::warn!(tenant = %tenant_id, offer = %offer.id, country = %market.country, currency = %without, "no euro reference rate for this currency: the offer's price in the country is left to be typed");
                    continue;
                }
                // The one fault of an outside service this saga fails its
                // pass on: nothing else would work the price out later.
                Err(NoCross::Unavailable(reason)) => {
                    anyhow::bail!("the euro reference rates could not be read: {reason}");
                }
            };
            match price_in(offer, market, &rate) {
                Some(price) => prices.push(price),
                None => {
                    tracing::warn!(tenant = %tenant_id, offer = %offer.id, country = %market.country, "the offer's price does not fit once converted: it is left to be typed");
                }
            }
        }
        if prices.is_empty() {
            continue;
        }
        match discounts
            .keep_worked_offer_prices(WORKER, &offer.id, prices)
            .await
        {
            Ok(true) => {
                tracing::debug!(tenant = %tenant_id, offer = %offer.id, "an offer's prices by country were worked out");
            }
            Ok(false) => {}
            Err(err) if err.is_store_fault() => return Err(err.into()),
            Err(err) => {
                tracing::warn!(tenant = %tenant_id, offer = %offer.id, %err, "an offer's prices by country were not kept");
            }
        }
    }
    Ok(())
}

/// The store and the rates.
#[derive(Clone)]
struct Parts {
    store: Executor,
    rates: Arc<dyn EuroRates>,
}

/// Works out what a shop's offers cost in the countries it prices apart. A
/// saga: it follows the node's own work group, in every shop.
pub fn subscription<E: evento::Executor>(
    store: Executor,
    rates: Arc<dyn EuroRates>,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts { store, rates })
        .handler(on_offer_created())
        .handler(on_market_opened())
        .retry(5)
}

#[evento::subscription]
async fn on_offer_created<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<OfferCreated>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    work_out(
        &parts.store,
        parts.rates.as_ref(),
        &event.tenant,
        Some(&event.data.offer_id),
        None,
        crate::auth::now(),
    )
    .await
}

#[evento::subscription]
async fn on_market_opened<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<MarketOpened>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    work_out(
        &parts.store,
        parts.rates.as_ref(),
        &event.tenant,
        None,
        Some(&event.data.country),
        crate::auth::now(),
    )
    .await
}

#[cfg(test)]
mod tests;
