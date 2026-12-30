//! What a supplier asked for a product delivered to a country, and how long
//! that took, are read for the countries a shop **reads apart**: those it
//! prices apart and those that said what a sale there costs, the one it
//! buys for aside ([`read_apart`]). Only a read of the supplier writes
//! them (`Aliexpress::read_countries`), so once nothing reads a product
//! for a country any more, what was kept would stand for ever: a product
//! the merchant now stocks would go on telling a country the supplier's
//! days, and counting the supplier's cost in its margins there (#1104).
//!
//! A saga forgets both when that happens: the link to the supplier's item
//! ends, the product is archived or deleted, a country stops being priced
//! apart or stops saying its costs. The product's own cost and delivery
//! time count there again. A read of a linked product does the same for
//! the countries it no longer reads ([`forget_unread`]): that is what
//! catches a shop that comes to buy for another country, and anything the
//! read models had not shown the saga yet.

use std::collections::BTreeSet;

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_aliexpress::aggregator::Unlinked;
use timada_catalog::aggregator::market::MarketClosed;
use timada_catalog::aggregator::{Archived, CountryCostsForgotten, Deleted};
use timada_core::db::Db;
use timada_tenancy::TenantState;

use crate::cluster::Executor;

pub const SUBSCRIPTION: &str = "timada-dashboard/country-reads";
/// Who forgets.
pub const WORKER: &str = "timada-dashboard";
/// How many products kept for a country are forgotten at a time.
const PAGE: i64 = 200;

/// The countries the shop reads a supplier's item apart for: those it
/// prices apart and those that said what a sale there costs, but the one it
/// buys for. None for a shop that buys nothing from the supplier.
pub async fn read_apart<E: evento::Executor + Clone>(
    store: &E,
    tenant: &TenantState,
) -> anyhow::Result<BTreeSet<String>> {
    let Some(settings) = &tenant.aliexpress else {
        return Ok(BTreeSet::new());
    };
    let catalog = timada_catalog::Command::new(store.clone(), &tenant.id);
    Ok(catalog
        .load_markets()
        .await?
        .into_iter()
        .map(|market| market.country)
        .chain(catalog.load_sale_costs().await?.countries.into_keys())
        .filter(|country| !country.eq_ignore_ascii_case(&settings.ship_to_country))
        .collect())
}

/// Forgets what was kept of `product_id` for `country`: what the supplier
/// asked for it delivered there, and how long that took. A country nothing
/// is kept for is a no-op.
pub async fn forget<E: evento::Executor + Clone>(
    store: &E,
    tenant_id: &str,
    product_id: &str,
    country: &str,
) -> anyhow::Result<()> {
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    catalog
        .forget_supplier_costs(WORKER, product_id, country)
        .await?;
    catalog
        .set_country_delivery_days(WORKER, product_id, country, None)
        .await?;
    Ok(())
}

/// Forgets what is kept of `product_id` for every country but those in
/// `read`; how many countries. The read model says which countries hold
/// something; `also` names more to look at, for what it may not show yet.
pub async fn forget_unread<E: evento::Executor + Clone>(
    store: &E,
    db: &Db,
    tenant_id: &str,
    product_id: &str,
    read: &BTreeSet<String>,
    also: &BTreeSet<String>,
) -> anyhow::Result<usize> {
    let kept = timada_catalog::countries_read_of(db, tenant_id, product_id).await?;
    let unread: BTreeSet<&String> = kept
        .iter()
        .chain(also)
        .filter(|country| !read.contains(*country))
        .collect();
    for country in &unread {
        forget(store, tenant_id, product_id, country).await?;
    }
    Ok(unread.len())
}

/// [`forget_unread`] for a product just read from the supplier: what is
/// kept for a country the shop no longer reads apart goes.
pub async fn forget_after_read<E: evento::Executor + Clone>(
    store: &E,
    db: &Db,
    tenant: &TenantState,
    product_id: &str,
) -> anyhow::Result<usize> {
    let read = read_apart(store, tenant).await?;
    forget_unread(store, db, &tenant.id, product_id, &read, &BTreeSet::new()).await
}

/// Forgets everything kept of a product no supplier's read comes for any
/// more, in every country: those the read model shows, and those the shop
/// reads apart today, which a read a moment ago may have written.
async fn forget_product(
    store: &Executor,
    db: &Db,
    tenant_id: &str,
    product_id: &str,
) -> anyhow::Result<()> {
    let also = match timada_tenancy::Command(store.clone())
        .load_tenant(tenant_id)
        .await?
    {
        Some(tenant) => read_apart(store, &tenant).await?,
        None => BTreeSet::new(),
    };
    let forgotten =
        forget_unread(store, db, tenant_id, product_id, &BTreeSet::new(), &also).await?;
    tracing::debug!(tenant = %tenant_id, product = %product_id, countries = forgotten, "a product no supplier's read comes for: what was kept by country is forgotten");
    Ok(())
}

/// Forgets what is kept of every product for `country`, once the shop no
/// longer reads it apart: a country that is still a market, or still says
/// its costs, keeps everything.
pub async fn forget_country(
    store: &Executor,
    db: &Db,
    tenant_id: &str,
    country: &str,
) -> anyhow::Result<usize> {
    let still = match timada_tenancy::Command(store.clone())
        .load_tenant(tenant_id)
        .await?
    {
        Some(tenant) => read_apart(store, &tenant).await?.contains(country),
        None => false,
    };
    if still {
        return Ok(0);
    }
    let mut forgotten = 0;
    let mut after = String::new();
    loop {
        let ids = timada_catalog::products_read_in(db, tenant_id, country, &after, PAGE).await?;
        let Some(last) = ids.last().cloned() else {
            return Ok(forgotten);
        };
        for id in &ids {
            forget(store, tenant_id, id, country).await?;
        }
        forgotten += ids.len();
        after = last;
    }
}

/// The store and the read models.
#[derive(Clone)]
struct Parts {
    store: Executor,
    db: Db,
}

/// Forgets what a supplier's reads kept by country once nothing reads it
/// any more. A saga: it follows the node's own work group, in every shop.
pub fn subscription<E: evento::Executor>(store: Executor, db: Db) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts { store, db })
        .handler(on_unlinked())
        .handler(on_archived())
        .handler(on_deleted())
        .handler(on_market_closed())
        .handler(on_country_costs_forgotten())
        .retry(5)
}

/// The link to the supplier's item ended: the product it filled keeps its
/// own cost and delivery time everywhere. A link asked for again in the
/// same write names no product any more: its product was archived or
/// deleted, which says so itself.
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
    forget_product(&parts.store, &parts.db, &event.tenant, &product_id).await
}

#[evento::subscription]
async fn on_archived<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Archived>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    forget_product(&parts.store, &parts.db, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_deleted<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Deleted>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    forget_product(&parts.store, &parts.db, &event.tenant, &event.aggregate_id).await
}

#[evento::subscription]
async fn on_market_closed<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<MarketClosed>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    forget_country(&parts.store, &parts.db, &event.tenant, &event.data.country).await?;
    Ok(())
}

#[evento::subscription]
async fn on_country_costs_forgotten<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<CountryCostsForgotten>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    forget_country(&parts.store, &parts.db, &event.tenant, &event.data.country).await?;
    Ok(())
}
