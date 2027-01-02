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
//!
//! In a market that starts from the supplier's cost, a product linked to
//! an item of the supplier's is priced by the supplier's reads
//! ([`work_out_from_cost`]), and what each price started from is kept
//! beside it. The saga works from that between two reads (#1105): a new
//! rule of the market is applied to the amounts kept, a variant no
//! combination of the supplier's fills takes the shop's price by the
//! country's rule, and a product no read can price there any more (its
//! link ended, the shop has no price rule, the shop buys for that country)
//! goes back to the shop's price ([`Supplied`]).
//!
//! A price a reduction is shown against is worked out with the price, at
//! the same rate and by the same rule, and never set above what the
//! country was shown before (`Market::work_out_after`, #1106): a rate
//! or a rule that moved since would cross out a price nobody there was
//! ever asked. What it was shown before is read over the thirty days
//! before its price there began (`CountryPriceState::compare_at_ceiling`),
//! so a reduction the shop announces after it lowered its price shows
//! there too.

use std::sync::Arc;

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_aliexpress::LinkState;
use timada_aliexpress::aggregator::Unlinked;
use timada_catalog::aggregator::market::{MarketCostBasisSet, MarketOpened};
use timada_catalog::aggregator::{
    CompareAtSet, Priced, VariantCompareAtSet, VariantDefined, VariantPriced, VariantRemoved,
    VariantsRepriced,
};
use timada_catalog::{CountryAmount, Market, PriceBasis, WorkedPrices, product_ids_after};
use timada_core::db::Db;
use timada_tenancy::TenantState;

use crate::cluster::Executor;
use crate::ecb::EuroRates;
pub use crate::ecb::{Cross, NoCross, SAME, cross};

pub const SUBSCRIPTION: &str = "timada-dashboard/country-prices";
/// Who the prices worked out are written by.
pub const WORKER: &str = "timada-dashboard";
/// How many products of a shop a market that opens reads at a time.
const PAGE: i64 = 200;
/// The supplier's item behind a product, when its reads can price the
/// product in a market that starts from the supplier's cost: the product
/// is linked to it, and the shop has a rule to make a price of a cost.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Supplied {
    /// What each combination of the item fills: the product itself when it
    /// is sold as is (`None`), or one of its variants.
    pub things: Vec<Option<String>>,
    /// The country the shop buys for: the shop's own price comes from the
    /// cost there already, and no read is made apart for it.
    pub buys_for: String,
}

impl Supplied {
    /// What `link` says of the product it filled for a shop set up as
    /// `tenant`; `None` when no read prices it: the link is over, the shop
    /// is not set up to buy, or it prices by hand.
    pub fn of(link: &LinkState, tenant: &TenantState) -> Option<Self> {
        let settings = tenant.aliexpress.as_ref()?;
        if !link.is_linked()
            || link
                .pricing
                .as_ref()
                .or(tenant.aliexpress_pricing.as_ref())
                .is_none()
        {
            return None;
        }
        Some(Self {
            things: link.skus.iter().map(|sku| sku.variant_id.clone()).collect(),
            buys_for: settings.ship_to_country.to_ascii_uppercase(),
        })
    }

    /// Whether a read of the supplier prices the product in `country`.
    pub fn prices_in(&self, country: &str) -> bool {
        !self.buys_for.eq_ignore_ascii_case(country)
    }

    /// What a market that starts from the supplier's cost starts from for
    /// each thing the product sells (`shop`, at the shop's own prices):
    /// the amount `from_cost` has for a thing a combination of the
    /// supplier's fills, and the shop's own for one none does (a variant
    /// the merchant added by hand). A thing the supplier fills and does
    /// not quote for the country has none, and is not on sale there.
    /// `None` when nothing comes from the supplier's cost: the shop's
    /// price is then all there is to start from.
    pub fn amounts(
        &self,
        from_cost: &[CountryAmount],
        shop: &[CountryAmount],
    ) -> Option<Vec<CountryAmount>> {
        let mut any = false;
        let amounts = shop
            .iter()
            .filter_map(|own| {
                if !self.things.contains(&own.variant_id) {
                    return Some(own.clone());
                }
                let there = from_cost
                    .iter()
                    .find(|amount| amount.variant_id == own.variant_id)?;
                any = true;
                Some(there.clone())
            })
            .collect();
        any.then_some(amounts)
    }
}

/// Finds the supplier's item behind each product of one shop, loading the
/// shop once.
struct Suppliers<'a> {
    store: &'a Executor,
    db: &'a Db,
    tenant_id: &'a str,
    tenant: Option<Option<TenantState>>,
}

impl<'a> Suppliers<'a> {
    fn new(store: &'a Executor, db: &'a Db, tenant_id: &'a str) -> Self {
        Self {
            store,
            db,
            tenant_id,
            tenant: None,
        }
    }

    /// [`Supplied::of`] for `product_id`. The read model says which link
    /// to look at; the link's own stream and the shop's say the rest, so a
    /// link that just ended is over here too.
    async fn of(&mut self, product_id: &str) -> anyhow::Result<Option<Supplied>> {
        let Some(row) =
            timada_aliexpress::link_of_product(self.db, self.tenant_id, product_id).await?
        else {
            return Ok(None);
        };
        let Some(link) = timada_aliexpress::Command::new(self.store.clone(), self.tenant_id)
            .load_link_by_id(&row.id)
            .await?
        else {
            return Ok(None);
        };
        if self.tenant.is_none() {
            self.tenant = Some(
                timada_tenancy::Command(self.store.clone())
                    .load_tenant(self.tenant_id)
                    .await?,
            );
        }
        Ok(self
            .tenant
            .as_ref()
            .and_then(Option::as_ref)
            .and_then(|tenant| Supplied::of(&link, tenant)))
    }
}

/// Works out what the product costs in each of the shop's markets, or in
/// `only` one, where the prices held came from other amounts or another
/// rule. An error is the store's, or the rates being out of reach: the
/// pass is run again.
///
/// `supplied` is the supplier's item behind the product, when its reads
/// can price it ([`Supplied`]). In a market that starts from the
/// supplier's cost, the prices a read worked out
/// ([`work_out_from_cost`]) are then kept as the read's, whatever the
/// shop's own price does, and worked out again here from the amounts they
/// started from when the market's rule changed, or when a thing no
/// combination of the supplier's fills was added, priced or removed.
/// Without it, or in the country the shop buys for, every market starts
/// from the shop's price, also one a read priced before.
pub async fn work_out<E: evento::Executor + Clone>(
    store: &E,
    rates: &dyn EuroRates,
    tenant_id: &str,
    product_id: &str,
    only: Option<&str>,
    now: u64,
    supplied: Option<&Supplied>,
) -> anyhow::Result<()> {
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let markets = catalog.load_markets().await?;
    let cost_based = match supplied {
        Some(_) => catalog.load_cost_based_markets().await?,
        None => Vec::new(),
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
        let held = catalog.load_market_price(product_id, market).await?;
        // A read of the supplier priced it here, and its reads still do:
        // the amounts it started from stand, by the market's rule of now,
        // with the shop's own for what the supplier does not fill.
        let from_cost = supplied
            .filter(|supplied| {
                cost_based.contains(&market.country) && supplied.prices_in(&market.country)
            })
            .zip(held.as_ref().filter(|held| held.from_cost))
            .and_then(|(supplied, held)| {
                let kept = held
                    .basis
                    .as_ref()
                    .filter(|kept| kept.currency == currency)?;
                supplied.amounts(&kept.amounts, &shop)
            });
        if let Some(amounts) = from_cost {
            work_out_from_cost(
                store,
                rates,
                tenant_id,
                product_id,
                market,
                currency,
                amounts,
                now,
                Exactly::FailingWithoutRates,
            )
            .await?;
            continue;
        }
        // Worked out from the same already: no rate to read.
        if held.as_ref().is_some_and(|held| {
            !held.from_cost
                && held
                    .basis
                    .as_ref()
                    .is_some_and(|held| held.same_source(&basis))
        }) {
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
        // A reduction is never shown against more than the country was
        // shown before (#1106).
        let shown = |variant: Option<&str>, cents: u64| {
            held.as_ref()?
                .compare_at_ceiling(variant, cents, now, product.on_sale_since(variant))
        };
        let Some(amounts) = market.work_out_after(&shop, shown, |cents| rate.convert(cents)) else {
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

/// How near what a read gives must be to what the prices held started
/// from for them to stand, and what rates out of reach come to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exactly {
    /// A read of the supplier: within this many hundredths of a percent
    /// the prices stand (the shop's price tolerance, which holds for the
    /// shop's own prices the same way). Rates out of reach leave the
    /// prices as they are until the next read.
    Within(u32),
    /// The saga's own working, from amounts already kept: the very same
    /// amounts and rule, or the prices are worked out again; rates out of
    /// reach fail the pass, which is run again.
    FailingWithoutRates,
}

/// Keeps what a product linked to an item of the supplier's costs in
/// `market`, a market that starts from the supplier's cost: `amounts` are
/// what the shop's price rule makes of the item delivered to the country,
/// in `currency`, and the market's rule turns them into the country's as
/// it does the shop's own prices. Whether anything was written: nothing
/// while the prices held came from the same rule and from amounts as near
/// as `exactly` asks, so a cost that moves by a cent does not move the
/// country's prices, at that day's rate, where the shop's own would
/// stand. An error is the store's, or rates out of reach for the saga's
/// own working.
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
    exactly: Exactly,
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
    let tolerance_bps = match exactly {
        Exactly::Within(tolerance_bps) => tolerance_bps,
        Exactly::FailingWithoutRates => 0,
    };
    let held = catalog.load_market_price(product_id, market).await?;
    if held.as_ref().is_some_and(|held| {
        held.from_cost
            && held
                .basis
                .as_ref()
                .is_some_and(|held| held.stands_for(&basis, tolerance_bps))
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
        Err(NoCross::Unavailable(reason)) if exactly == Exactly::FailingWithoutRates => {
            anyhow::bail!("the euro reference rates could not be read: {reason}");
        }
        Err(NoCross::Unavailable(reason)) => {
            tracing::warn!(tenant = %tenant_id, product = %product_id, country = %market.country, %reason, "the euro reference rates could not be read: the country's prices stay until the next read of the supplier");
            return Ok(false);
        }
    };
    // Only a thing the supplier does not fill may carry a reduction, the
    // shop's own: since when it is on sale is read for that alone.
    let reduced = basis
        .amounts
        .iter()
        .any(|amount| amount.compare_at_cents.is_some());
    let product = match reduced {
        true => catalog.load_product(product_id).await?,
        false => None,
    };
    let shown = |variant: Option<&str>, cents: u64| {
        let since = product.as_ref()?.on_sale_since(variant);
        held.as_ref()?
            .compare_at_ceiling(variant, cents, now, since)
    };
    let Some(amounts) = market.work_out_after(&basis.amounts, shown, |cents| rate.convert(cents))
    else {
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
    let mut suppliers = Suppliers::new(store, db, tenant_id);
    let mut after = String::new();
    loop {
        let ids = product_ids_after(db, tenant_id, &after, PAGE).await?;
        let Some(last) = ids.last().cloned() else {
            return Ok(());
        };
        for id in &ids {
            let supplied = suppliers.of(id).await?;
            work_out(
                store,
                rates,
                tenant_id,
                id,
                Some(country),
                now,
                supplied.as_ref(),
            )
            .await?;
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
        .handler(on_unlinked())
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
    let supplied = Suppliers::new(&parts.store, &parts.db, tenant_id)
        .of(product_id)
        .await?;
    work_out(
        &parts.store,
        parts.rates.as_ref(),
        tenant_id,
        product_id,
        None,
        crate::auth::now(),
        supplied.as_ref(),
    )
    .await
}

/// The link to the supplier's item ended: no read prices the product any
/// more, so where its prices started from the supplier's cost they go
/// back to the shop's price, and move with it again.
#[evento::subscription]
async fn on_unlinked<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Unlinked>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    let link = timada_aliexpress::Command::new(parts.store.clone(), &event.tenant)
        .load_link_by_id(&event.aggregate_id)
        .await?;
    let Some(product_id) = link
        .filter(|link| !link.is_linked())
        .and_then(|link| link.product_id)
    else {
        return Ok(());
    };
    work_out(
        &parts.store,
        parts.rates.as_ref(),
        &event.tenant,
        &product_id,
        None,
        crate::auth::now(),
        None,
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
