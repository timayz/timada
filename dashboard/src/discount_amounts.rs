//! What a discount code of a fixed amount is worth in the other currencies
//! a shop sells in: the amount at the euro reference rate of the day, as a
//! whole number of units (`timada_discounts::round_amount`). Worked out
//! once and kept in the discount's stream: a discount's own amount never
//! changes, so the amount of a currency stands, whatever the rate does
//! after, until a person types another.
//!
//! A saga hears what calls for one: a discount created, a market opened.
//! It reads the streams at that moment, so a discount and a market made in
//! the same second come to the same amounts in either order. A market that
//! opens walks the shop's discounts off the read model: one made in the
//! second before is found by its own creation instead.

use std::sync::Arc;

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_catalog::aggregator::market::MarketOpened;
use timada_core::db::Db;
use timada_discounts::aggregator::Created;
use timada_discounts::{DiscountValue, WorkedAmount, discounts_of_tenant, round_amount};

use crate::cluster::Executor;
use crate::country_prices::{NoCross, cross};
use crate::ecb::EuroRates;

pub const SUBSCRIPTION: &str = "timada-dashboard/discount-amounts";
/// Who the amounts worked out are written by.
pub const WORKER: &str = crate::country_prices::WORKER;

/// Works out what the discount is worth in each currency of the shop's
/// markets, or in `only` one, where none was worked out yet. An error is
/// the store's, or the rates being out of reach: the pass is run again.
pub async fn work_out(
    store: &Executor,
    rates: &dyn EuroRates,
    tenant_id: &str,
    discount_id: &str,
    only: Option<&str>,
    now: u64,
) -> anyhow::Result<()> {
    let discounts = timada_discounts::Command::new(store.clone(), tenant_id);
    let Some(discount) = discounts.load_discount(discount_id).await? else {
        return Ok(());
    };
    let DiscountValue::Amount { cents, currency } = &discount.value else {
        return Ok(());
    };
    if discount.is_archived() {
        return Ok(());
    }
    let markets = timada_catalog::Command::new(store.clone(), tenant_id)
        .load_markets()
        .await?;
    let mut currencies: Vec<&str> = Vec::new();
    for market in &markets {
        let wanted = only.is_none_or(|only| market.currency == only)
            && market.currency != *currency
            && !currencies.contains(&market.currency.as_str())
            && discount
                .amount_in(&market.currency)
                .is_none_or(|held| held.worked.is_none());
        if wanted {
            currencies.push(&market.currency);
        }
    }
    let day = timada_core::civil::format_date(now);
    for to in currencies {
        let rate = match cross(rates, currency, to, &day).await {
            Ok(rate) => rate,
            Err(NoCross::NoSuchCurrency(without)) => {
                tracing::warn!(tenant = %tenant_id, discount = %discount_id, currency = %without, "no euro reference rate for this currency: the discount's amount in it is left to be typed");
                continue;
            }
            // The one fault of an outside service this saga fails its pass
            // on: nothing else would work the amount out later.
            Err(NoCross::Unavailable(reason)) => {
                anyhow::bail!("the euro reference rates could not be read: {reason}");
            }
        };
        let Some(amount_cents) = rate
            .convert(*cents)
            .map(round_amount)
            .filter(|amount| *amount <= timada_catalog::MAX_AMOUNT_CENTS)
        else {
            tracing::warn!(tenant = %tenant_id, discount = %discount_id, currency = %to, "the amount does not fit once converted: it is left to be typed");
            continue;
        };
        match discounts
            .keep_worked_amount(
                WORKER,
                discount_id,
                WorkedAmount {
                    currency: to.to_owned(),
                    amount_cents,
                    rate_micros: rate.micros,
                    rate_day: rate.day,
                },
            )
            .await
        {
            Ok(true) => {
                tracing::debug!(tenant = %tenant_id, discount = %discount_id, currency = %to, "a discount's amount in another currency was worked out");
            }
            Ok(false) => {}
            Err(err) if err.is_store_fault() => return Err(err.into()),
            Err(err) => {
                tracing::warn!(tenant = %tenant_id, discount = %discount_id, currency = %to, %err, "a discount's amount in another currency was not kept");
            }
        }
    }
    Ok(())
}

/// Works out what every fixed-amount discount of the shop is worth in
/// `currency`, off the read model.
pub async fn work_out_currency(
    store: &Executor,
    db: &Db,
    rates: &dyn EuroRates,
    tenant_id: &str,
    currency: &str,
    now: u64,
) -> anyhow::Result<()> {
    for row in discounts_of_tenant(db, tenant_id, false).await? {
        if row.amount_cents.is_some() && row.currency.as_deref() != Some(currency) {
            work_out(store, rates, tenant_id, &row.id, Some(currency), now).await?;
        }
    }
    Ok(())
}

/// The store, the read models and the rates.
#[derive(Clone)]
struct Parts {
    store: Executor,
    db: Db,
    rates: Arc<dyn EuroRates>,
}

/// Works out what the fixed amounts of a shop's discounts are worth in the
/// currencies of its markets. A saga: it follows the node's own work
/// group, in every shop.
pub fn subscription<E: evento::Executor>(
    store: Executor,
    db: Db,
    rates: Arc<dyn EuroRates>,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts { store, db, rates })
        .handler(on_discount_created())
        .handler(on_market_opened())
        .retry(5)
}

#[evento::subscription]
async fn on_discount_created<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Created>,
) -> anyhow::Result<()> {
    if event.data.amount_cents.is_none() {
        return Ok(());
    }
    let parts: Parts = context.extract();
    work_out(
        &parts.store,
        parts.rates.as_ref(),
        &event.tenant,
        &event.aggregate_id,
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
    work_out_currency(
        &parts.store,
        &parts.db,
        parts.rates.as_ref(),
        &event.tenant,
        &event.data.currency,
        crate::auth::now(),
    )
    .await
}

#[cfg(test)]
mod tests;
