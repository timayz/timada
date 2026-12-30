//! How long delivery takes to the country a visitor chose, where that is
//! not the shop's usual: of a product, what was said of it for that
//! country (a supplier's read for that destination), and of the shop, the
//! time it gives that country. A page shows a product's time to the
//! visitor's country: what was said of the product there, else its own
//! time, else the shop's for that country, else the shop's usual, which
//! is what the product's row already holds.

use evento::{Executor, metadata::RawEvent, subscription::Context};
use timada_catalog::aggregator::country_delivery::{CountryDelivery, CountryDeliveryDefaults};
use timada_catalog::{DeliveryDays, country_delivery_defaults_reading, country_delivery_reading};
use timada_core::db::{Db, execute};
use topcoat_core::error::{Error, Result};

use crate::query::Product;
use crate::read_model::Reflected;

/// A row's two day counts as a delivery time.
fn days_of(row: Option<(i64, i64)>) -> Option<DeliveryDays> {
    row.map(|(min, max)| DeliveryDays {
        min: min.clamp(0, i64::from(u16::MAX)) as u16,
        max: max.clamp(0, i64::from(u16::MAX)) as u16,
    })
}

/// Gives each product the delivery time to `country` (two letters, upper
/// case), each through the primary keys: a page of a listing at most. A
/// country nothing was said of leaves them as they are. What a page's
/// products go through for the country its visitor chose; a host that
/// reads the copy itself calls it for the country it shows.
pub async fn products_delivered_to(
    db: &Db,
    country: &str,
    products: &mut [Product],
) -> anyhow::Result<()> {
    let default = days_of(
        db.fetch_optional(
            "SELECT min_days, max_days FROM storefront_country_delivery_defaults
             WHERE country = ?1",
            (country,),
        )
        .await?,
    );
    for product in products.iter_mut() {
        let theirs = days_of(
            db.fetch_optional(
                "SELECT min_days, max_days FROM storefront_country_delivery
                 WHERE country = ?1 AND product_id = ?2",
                (country, product.id.as_str()),
            )
            .await?,
        );
        if theirs.is_some() {
            product.delivery_days = theirs;
            continue;
        }
        // The shop's time for that country stands in for its usual, never
        // for a time the product gives itself.
        if default.is_some() {
            let own: Option<(Option<i64>,)> = db
                .fetch_optional(
                    "SELECT own_delivery_min_days FROM storefront_products WHERE id = ?1",
                    (product.id.as_str(),),
                )
                .await?;
            if matches!(own, Some((None,))) {
                product.delivery_days = default;
            }
        }
    }
    Ok(())
}

/// Whether the shop gives some country a delivery time of its own, the
/// shop's for that country or a product's there: a checkout then asks
/// again how long delivery takes when its shopper picks another country,
/// and has nothing to ask in a shop where every country waits the same.
pub async fn delivery_follows_country(cx: &topcoat_core::context::Cx) -> Result<bool> {
    let varies: (i64,) = crate::store(cx)
        .db()
        .fetch_one(
            "SELECT EXISTS (SELECT 1 FROM storefront_country_delivery_defaults)
                 OR EXISTS (SELECT 1 FROM storefront_country_delivery)",
            (),
        )
        .await
        .map_err(Error::from_anyhow)?;
    Ok(varies.0 != 0)
}

/// Copies how long delivery of a product takes to a country as its stream
/// has it.
#[evento::subscription_all]
pub(crate) async fn on_country_delivery_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<CountryDelivery>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(state) = country_delivery_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    match state.days {
        Some(days) => {
            db.execute(
                "INSERT INTO storefront_country_delivery
                    (country, product_id, min_days, max_days)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (country, product_id) DO UPDATE SET
                    min_days = excluded.min_days, max_days = excluded.max_days",
                (
                    state.country.as_str(),
                    state.product_id.as_str(),
                    i64::from(days.min),
                    i64::from(days.max),
                ),
            )
            .await?;
        }
        None => {
            db.execute(
                "DELETE FROM storefront_country_delivery
                 WHERE country = ?1 AND product_id = ?2",
                (state.country.as_str(), state.product_id.as_str()),
            )
            .await?;
        }
    }
    reflected.note(&event, state.aggregate_version);
    Ok(())
}

/// Copies the shop's delivery time to each country that has one of its
/// own, whole.
#[evento::subscription_all]
pub(crate) async fn on_country_delivery_defaults_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<CountryDeliveryDefaults>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = country_delivery_defaults_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    db.write(&state.countries, |tx, countries| {
        Box::pin(async move {
            execute(tx, "DELETE FROM storefront_country_delivery_defaults", ()).await?;
            for (country, days) in countries.iter() {
                execute(
                    tx,
                    "INSERT INTO storefront_country_delivery_defaults
                        (country, min_days, max_days)
                     VALUES (?1, ?2, ?3)",
                    (country.as_str(), i64::from(days.min), i64::from(days.max)),
                )
                .await?;
            }
            Ok(())
        })
    })
    .await
}
