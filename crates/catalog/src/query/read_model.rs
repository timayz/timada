//! The subscription that keeps `catalog_products` current for every tenant.
//!
//! The handler reloads the strict write model of the stream the event belongs
//! to and rewrites its row, so delivery may repeat (the subscription is
//! at-least-once) without the row drifting. When the stream already holds a
//! later event than the one delivered (a catch-up replays a product's whole
//! history, ten events or so), the row is written once, by the last of them:
//! the earlier ones are [`superseded`]. The row's full-text columns are
//! written only when the slug or the name changed, as the index behind them
//! rebuilds a segment for every write that touches them. When what a category
//! counts has changed, the counts of the tenant's categories are worked out
//! again in the same transaction, so a page reads them instead of computing
//! them. A deleted product loses its rows. The combinations of a product
//! (`catalog_variants`, written again only when one of them moved) and the
//! shop's delivery time
//! (`catalog_delivery_default`) are kept too: what a cart shown to a shopper
//! is priced with ([`sellable`](super::sellable)); and what the shop pays
//! for the things a product sells (`catalog_product_costs`), from the
//! product's cost stream. One subscription follows
//! every tenant's streams: each row carries the tenant of the event that
//! made it, and the rows live in the store's own database ([`Db`]).

use evento::{
    Executor,
    metadata::RawEvent,
    subscription::{Context, SubscriptionBuilder},
};
use timada_core::db::{
    Connection, Db, FromRow, Value, execute, fetch_all, fetch_optional, params_from_iter,
    search_key, tenant_search_key,
};
use timada_core::{Picture, Rendition};

use crate::aggregator::category::Category;
use crate::aggregator::country_cost::CountryCost;
use crate::aggregator::country_delivery::{CountryDelivery, CountryDeliveryDefaults};
use crate::aggregator::feed::Feed;
use crate::aggregator::market::{CountryPrice, Markets};
use crate::aggregator::stock::StockItem;
use crate::aggregator::translation::{Translation, TranslationWriting, Word};
use crate::aggregator::{DeliveryDefault, Product, ProductCost};
use crate::command::{
    CategoryState, ProductState, StockState, StockSummary, category_projection,
    delivery_default_projection, feed_projection, product_cost_projection, product_projection,
    stock_projection, translation_projection, translation_writing_projection, word_projection,
};
use crate::query::feed::{settle_feed_product, settle_product_costs};
use crate::query::paths::TRANSLATIONS_KEY;
use crate::query::{PRODUCTS, refresh_category_counts};
use crate::value_object::TranslationKind;

/// The cursor identity of the read-model subscription, in the store.
pub const READ_MODEL_SUBSCRIPTION: &str = "timada-catalog/read-models";

/// Builds the subscription over every tenant and routing key. Start it with
/// `.start(&store)` and keep the handle for shutdown.
pub fn read_model_subscription<E: Executor>(db: Db) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(READ_MODEL_SUBSCRIPTION)
        .data(db)
        .handler(on_product_event())
        .handler(on_category_event())
        .handler(on_stock_event())
        .handler(on_delivery_default_event())
        .handler(on_feed_event())
        .handler(on_product_cost_event())
        .handler(on_translation_event())
        .handler(on_translation_writing_event())
        .handler(on_word_event())
        .handler(on_markets_event())
        .handler(on_country_price_event())
        .handler(on_country_cost_event())
        .handler(on_country_delivery_event())
        .handler(on_country_delivery_defaults_event())
        .handler(on_product_ads_event())
        .any_routing_key()
}

/// The countries a shop prices apart, its rows written whole.
#[evento::subscription_all]
async fn on_markets_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Markets>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = crate::command::markets_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    crate::query::markets::settle_markets(&db, &event.tenant, &state.markets).await
}

/// What a product costs in a country, one row a product and a country.
#[evento::subscription_all]
async fn on_country_price_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<CountryPrice>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = crate::command::country_price_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    crate::query::markets::settle_country_price(&db, &event.tenant, &state).await
}

/// What a product or a category says in another language, one row a thing
/// and a language; none once the translation is dropped.
#[evento::subscription_all]
async fn on_translation_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Translation>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = translation_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    if state.dropped {
        db.execute(
            &format!(
                "DELETE FROM catalog_translations INDEXED BY {TRANSLATIONS_KEY}
                 WHERE tenant_id = ?1 AND kind = ?2 AND subject_id = ?3 AND language = ?4"
            ),
            (
                event.tenant.as_str(),
                state.kind.as_str(),
                state.subject_id.as_str(),
                state.language.as_str(),
            ),
        )
        .await?;
        return Ok(());
    }
    // Who wrote a product's is said beside it, on a stream of its own.
    let writing = if state.kind == TranslationKind::Product.as_str() {
        translation_writing_projection()
            .load(&event.aggregate_id)
            .tenant(&event.tenant)
            .execute(context.executor)
            .await?
    } else {
        None
    };
    db.execute(
        "INSERT INTO catalog_translations
            (tenant_id, kind, subject_id, language, name, slug, description, ai_name,
             ai_description)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (tenant_id, kind, subject_id, language) DO UPDATE SET
            name = excluded.name, slug = excluded.slug, description = excluded.description,
            ai_name = excluded.ai_name, ai_description = excluded.ai_description",
        (
            event.tenant.as_str(),
            state.kind.as_str(),
            state.subject_id.as_str(),
            state.language.as_str(),
            state.name.as_str(),
            state.slug.as_str(),
            state.description.as_str(),
            writing.as_ref().is_some_and(|writing| writing.name),
            writing.as_ref().is_some_and(|writing| writing.description),
        ),
    )
    .await?;
    Ok(())
}

/// Whether a machine wrote a product's translation, on the row of that
/// translation. One that has no row (not written yet, or dropped) writes
/// nothing: the translation's own event reads this stream when it makes
/// the row.
#[evento::subscription_all]
async fn on_translation_writing_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<TranslationWriting>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(writing) = translation_writing_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, writing.aggregate_version) {
        return Ok(());
    }
    db.execute(
        &format!(
            "UPDATE catalog_translations INDEXED BY {TRANSLATIONS_KEY}
             SET ai_name = ?4, ai_description = ?5
             WHERE tenant_id = ?1 AND kind = ?6 AND subject_id = ?2 AND language = ?3"
        ),
        (
            event.tenant.as_str(),
            writing.subject_id.as_str(),
            writing.language.as_str(),
            writing.name,
            writing.description,
            TranslationKind::Product.as_str(),
        ),
    )
    .await?;
    Ok(())
}

/// What a language reads for a word of the shop's products, one row a
/// language and a word; none once it is taken back.
#[evento::subscription_all]
async fn on_word_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Word>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = word_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    if state.wording.is_empty() {
        db.execute(
            "DELETE FROM catalog_words WHERE tenant_id = ?1 AND language = ?2 AND key = ?3",
            (
                event.tenant.as_str(),
                state.language.as_str(),
                state.key().as_str(),
            ),
        )
        .await?;
        return Ok(());
    }
    db.execute(
        "INSERT INTO catalog_words (tenant_id, language, key, wording) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (tenant_id, language, key) DO UPDATE SET wording = excluded.wording",
        (
            event.tenant.as_str(),
            state.language.as_str(),
            state.key().as_str(),
            state.wording.as_str(),
        ),
    )
    .await?;
    Ok(())
}

/// The countries a product is kept out of the ads of, its rows written
/// whole.
#[evento::subscription_all]
async fn on_product_ads_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<crate::aggregator::product_ads::ProductAds>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = crate::command::product_ads_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    crate::query::feed::settle_ads_countries(
        &db,
        &event.tenant,
        &state.product_id,
        &state.countries,
    )
    .await
}

/// What a supplier asks for a product delivered to a country, one row a
/// product and a country a read said something of.
#[evento::subscription_all]
async fn on_country_cost_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<CountryCost>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = crate::command::country_cost_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    crate::query::feed::settle_supplier_costs(
        &db,
        &event.tenant,
        &state.product_id,
        &state.country,
        state.costs.as_ref(),
    )
    .await
}

/// What the shop pays for the things a product sells, one row a product
/// it said something of.
#[evento::subscription_all]
async fn on_product_cost_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<ProductCost>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = product_cost_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    settle_product_costs(&db, &event.tenant, &state.product_id, &state.costs).await
}

/// How long delivery of a product takes to a country, one row a product
/// and a country something is said of.
#[evento::subscription_all]
async fn on_country_delivery_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<CountryDelivery>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = crate::command::country_delivery_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    match state.days {
        Some(days) => {
            db.execute(
                "INSERT INTO catalog_country_delivery
                    (tenant_id, product_id, country, min_days, max_days)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (tenant_id, product_id, country) DO UPDATE SET
                    min_days = excluded.min_days, max_days = excluded.max_days",
                (
                    event.tenant.as_str(),
                    state.product_id.as_str(),
                    state.country.as_str(),
                    i64::from(days.min),
                    i64::from(days.max),
                ),
            )
            .await?;
        }
        None => {
            db.execute(
                "DELETE FROM catalog_country_delivery
                 WHERE tenant_id = ?1 AND product_id = ?2 AND country = ?3",
                (
                    event.tenant.as_str(),
                    state.product_id.as_str(),
                    state.country.as_str(),
                ),
            )
            .await?;
        }
    }
    Ok(())
}

/// The shop's delivery time to each country that has one of its own, its
/// rows written whole.
#[evento::subscription_all]
async fn on_country_delivery_defaults_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<CountryDeliveryDefaults>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = crate::command::country_delivery_defaults_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    let env = (event.tenant.to_owned(), state.countries);
    db.write(&env, |tx, (tenant_id, countries)| {
        Box::pin(async move {
            execute(
                tx,
                "DELETE FROM catalog_country_delivery_defaults WHERE tenant_id = ?1",
                (tenant_id.as_str(),),
            )
            .await?;
            for (country, days) in countries {
                execute(
                    tx,
                    "INSERT INTO catalog_country_delivery_defaults
                        (tenant_id, country, min_days, max_days)
                     VALUES (?1, ?2, ?3, ?4)",
                    (
                        tenant_id.as_str(),
                        country.as_str(),
                        i64::from(days.min),
                        i64::from(days.max),
                    ),
                )
                .await?;
            }
            Ok(())
        })
    })
    .await
}

#[evento::subscription_all]
async fn on_delivery_default_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<DeliveryDefault>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = delivery_default_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    db.execute(
        "INSERT INTO catalog_delivery_default (tenant_id, min_days, max_days)
         VALUES (?1, ?2, ?3)
         ON CONFLICT (tenant_id) DO UPDATE SET
            min_days = excluded.min_days, max_days = excluded.max_days",
        (
            event.tenant.as_str(),
            state.days.map(|days| i64::from(days.min)),
            state.days.map(|days| i64::from(days.max)),
        ),
    )
    .await?;
    Ok(())
}

/// The address a tenant's feed answers at: one row while it is open, none
/// once closed. An address it moved from goes with the row it had.
#[evento::subscription_all]
async fn on_feed_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Feed>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = feed_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, state.aggregate_version) {
        return Ok(());
    }
    let env = (event.tenant.as_str(), state.token.as_deref());
    db.write(&env, |tx, (tenant_id, token)| {
        Box::pin(async move {
            execute(
                tx,
                "DELETE FROM catalog_feeds WHERE tenant_id = ?1",
                (*tenant_id,),
            )
            .await?;
            if let Some(token) = token {
                execute(
                    tx,
                    "INSERT INTO catalog_feeds (token, tenant_id) VALUES (?1, ?2)",
                    (*token, *tenant_id),
                )
                .await?;
            }
            Ok(())
        })
    })
    .await
}

/// Whether the stream the event belongs to has already moved past it: the
/// write model loaded for the event is at `state_version`, and when that is
/// later than the event's own version the subscription has the later events
/// ahead of it (it follows every routing key, in order) and the last of them
/// writes the row this one would. Skipping the write for this event leaves
/// nothing behind: a redelivery of it finds the same later state and skips
/// again, and a crash before the later events are handled resumes at them.
fn superseded(event: &evento::Event, state_version: u16) -> bool {
    event.version < state_version
}

#[evento::subscription_all]
async fn on_stock_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<StockItem>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(stock) = stock_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, stock.aggregate_version) {
        return Ok(());
    }
    // A checkout's hold, or its release, leaves the shelf as the row has it;
    // a count that moves leaves the product's summary as it was unless the
    // thing starts or stops being counted, or runs out or comes back. Only
    // then is the product loaded (#472): a supplier's stock moving, or a
    // checkout, costs no product replay.
    let was: Option<(bool, i64)> = db
        .fetch_optional(
            "SELECT tracked, on_hand FROM catalog_stock
             WHERE tenant_id = ?1 AND product_id = ?2 AND variant_id = ?3",
            (
                event.tenant.as_str(),
                stock.product_id.as_str(),
                stock.variant_id.as_deref().unwrap_or(""),
            ),
        )
        .await?;
    if was == Some((stock.tracked, i64::from(stock.on_hand))) {
        return Ok(());
    }
    let summary_may_move = was.is_none_or(|(tracked, on_hand)| {
        tracked != stock.tracked || (on_hand > 0) != (stock.on_hand > 0)
    });
    let product = if summary_may_move {
        product_projection()
            .load(&stock.product_id)
            .tenant(&event.tenant)
            .execute(context.executor)
            .await?
    } else {
        None
    };
    upsert_stock(&db, &event.tenant, &stock, product.as_ref()).await
}

/// Writes the row of one thing's stock, and the summary of its product when
/// the product is given (the summary may have moved). Public for the
/// integration tests, which seed rows under tenants of their own; only the
/// subscription writes one otherwise.
pub async fn upsert_stock(
    db: &Db,
    tenant_id: &str,
    stock: &StockState,
    product: Option<&ProductState>,
) -> anyhow::Result<()> {
    let env = (tenant_id, stock, product);
    db.write(&env, |tx, (tenant_id, stock, product)| {
        Box::pin(async move {
            execute(
                tx,
                "INSERT INTO catalog_stock (tenant_id, product_id, variant_id, tracked, on_hand,
                    updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (tenant_id, product_id, variant_id) DO UPDATE SET
                    tracked = excluded.tracked, on_hand = excluded.on_hand,
                    updated_at = excluded.updated_at",
                (
                    *tenant_id,
                    stock.product_id.as_str(),
                    stock.variant_id.as_deref().unwrap_or(""),
                    stock.tracked,
                    i64::from(stock.on_hand),
                    stock.updated_at as i64,
                ),
            )
            .await?;
            if let Some(product) = product {
                refresh_stock_state(tx, tenant_id, product).await?;
            }
            Ok(())
        })
    })
    .await
}

/// Works out a product's stock summary again from its stock rows.
async fn refresh_stock_state(
    tx: &Connection,
    tenant_id: &str,
    product: &ProductState,
) -> anyhow::Result<()> {
    let rows: Vec<(String, bool, i64)> = fetch_all(
        tx,
        "SELECT variant_id, tracked, on_hand FROM catalog_stock
         WHERE tenant_id = ?1 AND product_id = ?2",
        (tenant_id, product.id.as_str()),
    )
    .await?;
    let summary = StockSummary::of(product, |variant_id| {
        rows.iter()
            .find(|(id, tracked, _)| *tracked && id == variant_id.unwrap_or(""))
            .map(|(_, _, on_hand)| (*on_hand).max(0) as u32)
    });
    execute(
        tx,
        "UPDATE catalog_products SET stock_state = ?3 WHERE tenant_id = ?1 AND id = ?2",
        (tenant_id, product.id.as_str(), summary.as_str()),
    )
    .await?;
    Ok(())
}

#[evento::subscription_all]
async fn on_product_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Product>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(product) = product_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, product.aggregate_version) {
        return Ok(());
    }
    if product.deleted {
        return delete_product_rows(&db, &event.tenant, &product.id).await;
    }
    upsert_product(&db, &event.tenant, &product).await
}

/// Drops the rows of a deleted product: its own, its category memberships
/// and its stock, in one transaction, and works the category counts out
/// again when it was counted. Nothing to drop is fine: delivery may repeat.
pub(crate) async fn delete_product_rows(
    db: &Db,
    tenant_id: &str,
    product_id: &str,
) -> anyhow::Result<()> {
    let env = (tenant_id, product_id);
    db.write(&env, |tx, (tenant_id, product_id)| {
        Box::pin(async move {
            let was_counted: Option<(bool,)> = fetch_optional(
                tx,
                "SELECT status <> 'archived' FROM catalog_products
                 WHERE tenant_id = ?1 AND id = ?2",
                (*tenant_id, *product_id),
            )
            .await?;
            let was = PRODUCTS.of(tx, tenant_id, product_id).await?;
            for statement in [
                "DELETE FROM catalog_product_categories WHERE tenant_id = ?1 AND product_id = ?2",
                "DELETE FROM catalog_stock WHERE tenant_id = ?1 AND product_id = ?2",
                "DELETE FROM catalog_variants WHERE tenant_id = ?1 AND product_id = ?2",
                "DELETE FROM catalog_feed_products WHERE tenant_id = ?1 AND id = ?2",
                "DELETE FROM catalog_product_costs WHERE tenant_id = ?1 AND product_id = ?2",
                "DELETE FROM catalog_country_costs WHERE tenant_id = ?1 AND product_id = ?2",
                "DELETE FROM catalog_country_ads WHERE tenant_id = ?1 AND product_id = ?2",
                "DELETE FROM catalog_country_delivery WHERE tenant_id = ?1 AND product_id = ?2",
                "DELETE FROM catalog_country_prices WHERE tenant_id = ?1 AND product_id = ?2",
                "DELETE FROM catalog_products WHERE tenant_id = ?1 AND id = ?2",
            ] {
                execute(tx, statement, (*tenant_id, *product_id)).await?;
            }
            PRODUCTS.settle(tx, tenant_id, product_id, was).await?;
            if was_counted.is_some_and(|(counted,)| counted) {
                refresh_category_counts(tx, tenant_id).await?;
            }
            Ok(())
        })
    })
    .await
}

#[evento::subscription_all]
async fn on_category_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Category>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(category) = category_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if superseded(&event, category.aggregate_version) {
        return Ok(());
    }
    upsert_category(&db, &event.tenant, &category).await
}

/// Writes the row of a product, its combinations and its category
/// memberships as the write model sees them, in one transaction: the row,
/// its memberships and the category counts they change are never
/// half-written. The full-text columns (`slug_search`, `name_search`) are
/// left out of the write when their values are already in the row: a write
/// that names them makes the index behind them build and commit a segment,
/// whatever the values, and most events of a product (a picture, a variant,
/// a price) change neither. The combinations (`catalog_variants`) and the
/// memberships are written again only when they differ from the rows, for
/// the same reason: an imported product has dozens of combinations, and a
/// picture or a description edit moves none of them.
/// Public for the integration tests and the catch-up probe, which seed rows;
/// only the subscription writes one otherwise.
pub async fn upsert_product(
    db: &Db,
    tenant_id: &str,
    product: &ProductState,
) -> anyhow::Result<()> {
    let env = (tenant_id, product);
    db.write(&env, |tx, (tenant_id, product)| {
        Box::pin(async move {
            let was: Option<(bool, String, String)> = fetch_optional(
                tx,
                "SELECT status <> 'archived', slug_search, name_search FROM catalog_products
                 WHERE tenant_id = ?1 AND id = ?2",
                (*tenant_id, product.id.as_str()),
            )
            .await?;
            let was_counted = was.as_ref().map(|(counted, _, _)| *counted);
            let was_in: Vec<(String,)> = fetch_all(
                tx,
                "SELECT category_id FROM catalog_product_categories
                 WHERE tenant_id = ?1 AND product_id = ?2 ORDER BY category_id",
                (*tenant_id, product.id.as_str()),
            )
            .await?;
            let slug_search = tenant_search_key(tenant_id, &product.slug);
            let name_search = search_key(&product.name);
            // Twenty-one values: more than a tuple of parameters holds. The
            // same numbering serves the insert and the update, the two
            // search keys last so the update can leave them off.
            let mut values = vec![
                Value::from(*tenant_id),
                Value::from(product.id.as_str()),
                Value::from(product.slug.as_str()),
                Value::from(product.name.as_str()),
                Value::from(product.price.as_ref().map(|p| p.amount_cents as i64)),
                // The currency everything on this product is priced in,
                // which for one sold only through its variants is theirs
                // rather than a base price's.
                Value::from(product.currency()),
                Value::from(product.status.as_str()),
                Value::from(product.created_by.as_str()),
                Value::from(product.created_at as i64),
                Value::from(product.updated_at as i64),
                Value::from(
                    product
                        .images
                        .first()
                        .map(|image| Picture::file(&image.id, Rendition::Listing)),
                ),
                Value::from(product.images.len() as i64),
                Value::from(product.price_range().map(|(min, _, _)| min as i64)),
                Value::from(product.price_range().map(|(_, max, _)| max as i64)),
                Value::from(product.variants.len() as i64),
                Value::from(product.tax_category()),
                Value::from(product.delivery_days.map(|days| i64::from(days.min))),
                Value::from(product.delivery_days.map(|days| i64::from(days.max))),
                Value::from(timada_core::db::Json(product.filed_under()).to_text()?),
            ];
            match &was {
                None => {
                    values.push(Value::from(slug_search.as_str()));
                    values.push(Value::from(name_search.as_str()));
                    execute(
                        tx,
                        "INSERT INTO catalog_products (tenant_id, id, slug, name, amount_cents,
                            currency, status, created_by, created_at, updated_at, thumbnail,
                            image_count, min_amount_cents, max_amount_cents, variant_count,
                            tax_category, delivery_min_days, delivery_max_days, filed_json,
                            slug_search, name_search)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                            ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
                        params_from_iter(values),
                    )
                    .await?;
                }
                Some((_, was_slug_search, was_name_search)) => {
                    let searched_as_before =
                        *was_slug_search == slug_search && *was_name_search == name_search;
                    if !searched_as_before {
                        values.push(Value::from(slug_search.as_str()));
                        values.push(Value::from(name_search.as_str()));
                    }
                    execute(
                        tx,
                        if searched_as_before {
                            PRODUCT_UPDATE
                        } else {
                            PRODUCT_UPDATE_SEARCHED
                        },
                        params_from_iter(values),
                    )
                    .await?;
                }
            }
            PRODUCTS
                .settle(tx, tenant_id, &product.id, i64::from(was.is_some()))
                .await?;
            let categories_as_before = was_in.iter().map(|(id,)| id).eq(product.categories.iter());
            if !categories_as_before {
                execute(
                    tx,
                    "DELETE FROM catalog_product_categories
                     WHERE tenant_id = ?1 AND product_id = ?2",
                    (*tenant_id, product.id.as_str()),
                )
                .await?;
                for category_id in &product.categories {
                    execute(
                        tx,
                        "INSERT INTO catalog_product_categories (tenant_id, product_id, category_id)
                         VALUES (?1, ?2, ?3)",
                        (*tenant_id, product.id.as_str(), category_id.as_str()),
                    )
                    .await?;
                }
            }
            let is_counted = product.status.as_str() != "archived";
            // A rename or a new price leaves every count as it was.
            if was_counted.unwrap_or(false) != is_counted || (is_counted && !categories_as_before) {
                refresh_category_counts(tx, tenant_id).await?;
            }
            // The combinations, written whole when any of them moved (a
            // price, a sale, a label, the order) and left alone otherwise:
            // an imported product has dozens, and most of its events (a
            // picture, a description) touch none of them.
            let variants: Vec<VariantRow> = product
                .variants
                .iter()
                .enumerate()
                .map(|(position, variant)| VariantRow {
                    id: variant.id.clone(),
                    position: position as i64,
                    sku: variant.sku.clone(),
                    label: product.variant_label(variant),
                    amount_cents: variant.price.amount_cents as i64,
                    currency: variant.price.currency.clone(),
                    on_sale: product.sells(variant),
                })
                .collect();
            let were: Vec<VariantRow> = fetch_all(
                tx,
                "SELECT id, position, sku, label, amount_cents, currency, on_sale
                 FROM catalog_variants WHERE tenant_id = ?1 AND product_id = ?2
                 ORDER BY position",
                (*tenant_id, product.id.as_str()),
            )
            .await?;
            let variants_as_before = were == variants;
            if !variants_as_before {
                execute(
                    tx,
                    "DELETE FROM catalog_variants WHERE tenant_id = ?1 AND product_id = ?2",
                    (*tenant_id, product.id.as_str()),
                )
                .await?;
                for variant in &variants {
                    execute(
                        tx,
                        "INSERT INTO catalog_variants (tenant_id, product_id, id, position, sku,
                            label, amount_cents, currency, on_sale)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        (
                            *tenant_id,
                            product.id.as_str(),
                            variant.id.as_str(),
                            variant.position,
                            variant.sku.as_deref(),
                            variant.label.as_deref(),
                            variant.amount_cents,
                            variant.currency.as_str(),
                            variant.on_sale,
                        ),
                    )
                    .await?;
                }
            }
            // A variant added, removed or taken off sale changes what the
            // summary counts; a new product has the column's default.
            if was.is_none() || !variants_as_before {
                refresh_stock_state(tx, tenant_id, product).await?;
            }
            settle_feed_product(tx, tenant_id, product).await?;
            Ok(())
        })
    })
    .await
}

/// One row of `catalog_variants`, as written and as read back: the two are
/// compared to leave the rows alone when none of them moved.
#[derive(Debug, PartialEq, Eq, FromRow)]
struct VariantRow {
    id: String,
    position: i64,
    sku: Option<String>,
    label: Option<String>,
    amount_cents: i64,
    currency: String,
    on_sale: bool,
}

/// The row of a product written again, every column but the two the
/// full-text index reads (`slug_search`, `name_search`): it stays out of the
/// write, and so does the segment it would build.
const PRODUCT_UPDATE: &str = "UPDATE catalog_products SET
    slug = ?3, name = ?4, amount_cents = ?5, currency = ?6, status = ?7,
    updated_at = ?10, thumbnail = ?11, image_count = ?12, min_amount_cents = ?13,
    max_amount_cents = ?14, variant_count = ?15, tax_category = ?16, delivery_min_days = ?17,
    delivery_max_days = ?18, filed_json = ?19
 WHERE tenant_id = ?1 AND id = ?2";

/// [`PRODUCT_UPDATE`] with the two full-text columns too, for a renamed
/// product.
const PRODUCT_UPDATE_SEARCHED: &str = "UPDATE catalog_products SET
    slug = ?3, name = ?4, amount_cents = ?5, currency = ?6, status = ?7,
    updated_at = ?10, thumbnail = ?11, image_count = ?12, min_amount_cents = ?13,
    max_amount_cents = ?14, variant_count = ?15, tax_category = ?16, delivery_min_days = ?17,
    delivery_max_days = ?18, filed_json = ?19, slug_search = ?20, name_search = ?21
 WHERE tenant_id = ?1 AND id = ?2";

/// Writes the row of a category as the write model sees it, and works the
/// counts out again when it is new, moved or archived.
pub(crate) async fn upsert_category(
    db: &Db,
    tenant_id: &str,
    category: &CategoryState,
) -> anyhow::Result<()> {
    let env = (tenant_id, category);
    db.write(&env, |tx, (tenant_id, category)| {
        Box::pin(async move {
            let was: Option<(Option<String>, bool)> = fetch_optional(
                tx,
                "SELECT parent_id, archived FROM catalog_categories
                 WHERE tenant_id = ?1 AND id = ?2",
                (*tenant_id, category.id.as_str()),
            )
            .await?;
            execute(
                tx,
                "INSERT INTO catalog_categories (tenant_id, id, slug, name, description,
                    parent_id, position, archived, in_menu, created_by, created_at, updated_at,
                    draft, out_of_ads)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT (tenant_id, id) DO UPDATE SET
                    slug = excluded.slug, name = excluded.name,
                    description = excluded.description,
                    parent_id = excluded.parent_id, position = excluded.position,
                    archived = excluded.archived, in_menu = excluded.in_menu,
                    updated_at = excluded.updated_at, draft = excluded.draft,
                    out_of_ads = excluded.out_of_ads",
                (
                    *tenant_id,
                    category.id.as_str(),
                    category.slug.as_str(),
                    category.name.as_str(),
                    category.description.as_str(),
                    category.parent_id.as_deref(),
                    category.position as i64,
                    category.archived,
                    !category.hidden_from_menu,
                    category.created_by.as_str(),
                    category.created_at as i64,
                    category.updated_at as i64,
                    category.draft,
                    category.out_of_ads,
                ),
            )
            .await?;
            if was != Some((category.parent_id.clone(), category.archived)) {
                refresh_category_counts(tx, tenant_id).await?;
            }
            Ok(())
        })
    })
    .await
}
