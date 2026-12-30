//! The subscription that keeps the local product rows current from the
//! store's catalog events. The handler reloads the product's write model from
//! the store and rewrites the row, so a repeated delivery changes nothing.
//! The store answers with the stream's head, not the event: when a stream has
//! several events to deliver (a catch-up replays a product's whole history;
//! a reprice touches every variant in a row), the first of them writes the
//! rows from the head and the others find them noted as written
//! ([`Reflected`]) and cost nothing. Every handler writes in one transaction
//! of the local database ([`Db::write`]), run alongside the pages' reads and
//! run again whole should another writer change the same rows. The columns a
//! search reads, the option rows and the category memberships are written
//! only when they changed: the index behind the search columns builds a
//! segment for every write that names them, whatever the values.
//!
//! What a category counts, and the products its page lists, are kept on the
//! rows so the menu and a collection page read them instead of computing them
//! on each request; so are the whole shop's ([`WHOLE_SHOP`]), which lists
//! every published product. A product's change moves only its own rows and
//! the counts of the pages it reaches ([`file_product`]); a category moved
//! in the tree or archived changes what every page below and above lists, so
//! that works everything out again ([`refresh_category_counts`]) and writes
//! what differs.
//!
//! The same subscription follows the reviews: a published one is copied, one
//! rejected leaves, and its product's count and average are worked out again
//! with it.
//!
//! And the shop's pages: a published one is copied, one unpublished or
//! deleted leaves. And its announcements: the shown ones are copied whole.
//! And its default delivery time, written into every product giving none.
//! And the options its listings are narrowed by: a name on that list no
//! option has is looked for among a product's facts, and a list that changes
//! files every product again ([`refile_facts`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use evento::{
    Executor,
    metadata::RawEvent,
    subscription::{Context, SubscriptionBuilder},
};
use timada_catalog::aggregator::category::Category;
use timada_catalog::aggregator::stock::StockItem;
use timada_catalog::aggregator::{BestSellers, DeliveryDefault, ListingFilters, Product};
use timada_catalog::{
    CategoryLink, CategoryState, ProductState, StockState, StockSummary, best_sellers_reading,
    category_counts, category_reading, delivery_default_reading, listing_filters_reading,
    product_reading, stock_reading,
};
use timada_core::FormerSlug;
use timada_core::db::{
    Connection, Db, FromRow, Value, execute, fetch_all, fetch_optional, params_from_iter,
    search_key,
};
use timada_reviews::aggregator::Review;
use timada_reviews::{ReviewState, review_reading};

use crate::held::{Followed, Held, Watched};
use crate::redirects::write_former_slugs;

/// The cursor identity of the catalog subscription, in the local database.
pub const CATALOG_SUBSCRIPTION: &str = "storefront/catalog";

/// Builds the subscription over every routing key of the store. `db` is the
/// local database; start it with `.start(&executor)`.
pub fn catalog_subscription<E: Executor>(db: Db) -> SubscriptionBuilder<E> {
    watched_catalog_subscription(db, Held::default())
}

/// [`catalog_subscription`], each handler noting in `held` the event it
/// fails on, for the status to say where the copy stands still.
pub(crate) fn watched_catalog_subscription<E: Executor>(
    db: Db,
    held: Held,
) -> SubscriptionBuilder<E> {
    let mut subscription = SubscriptionBuilder::new(CATALOG_SUBSCRIPTION)
        .data(db)
        .data(Reflected::default());
    for handler in catalog_handlers() {
        subscription = subscription.handler(Watched::new(handler, &held));
    }
    subscription.any_routing_key()
}

/// One handler per stream the copy follows. A subscription goes on from
/// the cursor it holds, whatever handlers it gained: a stream added here
/// comes with a migration that forgets the cursor, so a shop that takes
/// the release on the copy it had reads what was written there before
/// (`COPIED_FROM` in `migrations.rs`, which a test holds this list to).
pub(crate) fn catalog_handlers<E: Executor>() -> Vec<Followed<E>> {
    use timada_catalog::aggregator as catalog;
    use timada_orders::aggregator as orders;
    use timada_pages::aggregator as pages;
    vec![
        Followed::new::<Product>(on_product_event()),
        Followed::new::<Category>(on_category_event()),
        Followed::new::<StockItem>(on_stock_event()),
        Followed::new::<Review>(on_review_event()),
        Followed::new::<pages::Page>(crate::pages::on_page_event()),
        Followed::new::<pages::article::Article>(crate::articles::on_article_event()),
        Followed::new::<pages::Announcements>(crate::announcements::on_announcements_event()),
        Followed::new::<pages::Redirects>(crate::redirects::on_redirects_event()),
        Followed::new::<pages::GoogleTag>(crate::google_tag::on_google_tag_event()),
        Followed::new::<pages::MetaPixel>(crate::meta_pixel::on_meta_pixel_event()),
        Followed::new::<pages::NewsletterPopup>(
            crate::newsletter_popup::on_newsletter_popup_event(),
        ),
        Followed::new::<pages::Crawlers>(crate::crawlers::on_crawlers_event()),
        Followed::new::<pages::Languages>(crate::languages::on_languages_event()),
        Followed::new::<pages::LanguageCountries>(crate::languages::on_language_countries_event()),
        Followed::new::<catalog::translation::Translation>(
            crate::translations::on_translation_event(),
        ),
        Followed::new::<pages::translation::Translation>(
            crate::translations::on_text_translation_event(),
        ),
        Followed::new::<catalog::translation::Word>(crate::words::on_word_event()),
        Followed::new::<pages::ShopWording>(crate::wordings::on_shop_wording_event()),
        Followed::new::<orders::ShippingMethods>(crate::terms::on_shipping_methods_event()),
        Followed::new::<orders::ShippingNames>(crate::terms::on_shipping_names_event()),
        Followed::new::<orders::ReturnPolicy>(crate::terms::on_return_policy_event()),
        Followed::new::<DeliveryDefault>(on_delivery_default_event()),
        Followed::new::<BestSellers>(on_best_sellers_event()),
        Followed::new::<ListingFilters>(on_listing_filters_event()),
        Followed::new::<catalog::market::Markets>(crate::markets::on_markets_event()),
        Followed::new::<catalog::market::CountryPrice>(crate::markets::on_country_price_event()),
        Followed::new::<catalog::country_delivery::CountryDelivery>(
            crate::delivery::on_country_delivery_event(),
        ),
        Followed::new::<catalog::country_delivery::CountryDeliveryDefaults>(
            crate::delivery::on_country_delivery_defaults_event(),
        ),
    ]
}

/// What the local rows already reflect of each stream: the version of the
/// write model they were last written from.
///
/// A handler reloads the write model from the store, which answers with the
/// stream's head, not the event's own version. When a stream has several
/// events to deliver (a catch-up replays a product's whole history, seventy
/// events for an imported one; a reprice touches every variant in a row),
/// the first of them writes the rows from the head and notes it here; the
/// others, at or before that version, find the rows written and cost
/// nothing: no read of the store, no transaction. An event past what is
/// noted is new and loads again.
///
/// The note is made once the rows are committed, so a failed write is
/// retried in full. It lives in memory: after a restart the first event of
/// each stream loads once more, and a redelivery finds the same head and
/// writes the same rows. Shared by every handler of the subscription, keyed
/// by stream.
#[derive(Clone, Default)]
pub(crate) struct Reflected(Arc<Mutex<HashMap<String, u16>>>);

impl Reflected {
    /// How many streams are noted before the notes are let go of. A copy of a
    /// large shop notes every product, variant and stock item once; past
    /// this, forgetting costs one load per stream, and bounds the memory.
    const CAPACITY: usize = 500_000;

    fn key(event: &evento::Event) -> String {
        format!("{}/{}", event.aggregate_type, event.aggregate_id)
    }

    /// Whether the rows already reflect this event: it is at or before the
    /// version they were last written from.
    pub(crate) fn covers(&self, event: &evento::Event) -> bool {
        self.covers_at(&Self::key(event), event.version)
    }

    /// Notes that the rows of the event's stream now reflect `version`.
    pub(crate) fn note(&self, event: &evento::Event, version: u16) {
        self.note_at(Self::key(event), version);
    }

    fn covers_at(&self, key: &str, version: u16) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key)
            .is_some_and(|&written| version <= written)
    }

    fn note_at(&self, key: String, version: u16) {
        let mut noted = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if noted.len() >= Self::CAPACITY {
            noted.clear();
        }
        noted.insert(key, version);
    }
}

#[evento::subscription_all]
async fn on_product_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Product>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(product) = product_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    if product.deleted {
        delete_product_rows(&db, &product.id).await?;
    } else {
        upsert_product(&db, &product).await?;
    }
    reflected.note(&event, product.aggregate_version);
    Ok(())
}

#[evento::subscription_all]
async fn on_delivery_default_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<DeliveryDefault>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let state = delivery_default_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?;
    let days = state.as_ref().and_then(|state| state.days);
    db.write(&days, |tx, days| {
        Box::pin(async move {
            execute(tx, "DELETE FROM storefront_delivery_default", ()).await?;
            if let Some(days) = days {
                execute(
                    tx,
                    "INSERT INTO storefront_delivery_default (id, min_days, max_days)
                     VALUES (1, ?1, ?2)",
                    (i64::from(days.min), i64::from(days.max)),
                )
                .await?;
            }
            execute(
                tx,
                "UPDATE storefront_products SET
                    delivery_min_days = coalesce(own_delivery_min_days, ?1),
                    delivery_max_days = coalesce(own_delivery_max_days, ?2)",
                (
                    days.map(|days| i64::from(days.min)),
                    days.map(|days| i64::from(days.max)),
                ),
            )
            .await?;
            Ok(())
        })
    })
    .await?;
    if let Some(state) = state {
        reflected.note(&event, state.aggregate_version);
    }
    Ok(())
}

/// Drops every row of a deleted product (its own, its options, its category
/// memberships, its stock, and what it cost and took to deliver in each
/// country) and takes it out of the counts and the pages that listed it. Nothing to drop is fine: delivery may repeat.
async fn delete_product_rows(db: &Db, product_id: &str) -> anyhow::Result<()> {
    db.write(product_id, |tx, product_id| {
        Box::pin(async move {
            let was_counted: Option<(bool,)> = fetch_optional(
                tx,
                "SELECT status = 'published' FROM storefront_products WHERE id = ?1",
                (product_id,),
            )
            .await?;
            let was_in = memberships_of(tx, product_id).await?;
            let had = options_of(tx, product_id).await?;
            file_product(
                tx,
                product_id,
                &Filing {
                    counted: was_counted.is_some_and(|(counted,)| counted),
                    categories: was_in.iter().map(String::as_str).collect(),
                    options: &had,
                },
                &Filing::default(),
            )
            .await?;
            for statement in [
                "DELETE FROM storefront_product_categories WHERE product_id = ?1",
                "DELETE FROM storefront_product_options WHERE product_id = ?1",
                "DELETE FROM storefront_stock WHERE product_id = ?1",
                "DELETE FROM storefront_country_prices WHERE product_id = ?1",
                "DELETE FROM storefront_country_delivery WHERE product_id = ?1",
                "DELETE FROM storefront_products WHERE id = ?1",
            ] {
                execute(tx, statement, (product_id,)).await?;
            }
            crate::redirects::forget_former_slugs(tx, crate::redirects::PRODUCT, product_id)
                .await?;
            Ok(())
        })
    })
    .await
}

#[evento::subscription_all]
async fn on_stock_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<StockItem>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(stock) = stock_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    // A checkout's hold, or its release, leaves the shelf as the rows have
    // it. A count that moves while the thing stays counted, and neither runs
    // out nor comes back, only changes its own number on the product's row.
    // Only else is the product loaded (#472): a supplier's stock moving, or
    // a checkout, costs no product replay.
    let key = stock.variant_id.as_deref().unwrap_or("");
    let was: Option<(bool, i64)> = db
        .fetch_optional(
            "SELECT tracked, on_hand FROM storefront_stock WHERE product_id = ?1 AND variant_id = ?2",
            (stock.product_id.as_str(), key),
        )
        .await?;
    match was {
        Some(was) if was == (stock.tracked, i64::from(stock.on_hand)) => {}
        Some((tracked, on_hand))
            if tracked == stock.tracked && (on_hand > 0) == (stock.on_hand > 0) =>
        {
            recount_stock(&db, &stock).await?;
        }
        _ => {
            let product = product_reading()
                .load(&stock.product_id)
                .execute(context.executor)
                .await?;
            upsert_stock(&db, &stock, product.as_ref()).await?;
        }
    }
    reflected.note(&event, stock.aggregate_version);
    Ok(())
}

/// The stock row of one thing whose count moved, and that count on its
/// product's row, when the row counts it (a thing on sale and counted):
/// whether the product can be bought is as it was.
async fn recount_stock(db: &Db, stock: &StockState) -> anyhow::Result<()> {
    db.write(stock, |tx, stock| {
        Box::pin(async move {
            let key = stock.variant_id.as_deref().unwrap_or("");
            execute(
                tx,
                "UPDATE storefront_stock SET on_hand = ?3 WHERE product_id = ?1 AND variant_id = ?2",
                (stock.product_id.as_str(), key, i64::from(stock.on_hand)),
            )
            .await?;
            let row: Option<(String,)> = fetch_optional(
                tx,
                "SELECT stock_json FROM storefront_products WHERE id = ?1",
                (stock.product_id.as_str(),),
            )
            .await?;
            let Some((json,)) = row else {
                return Ok(());
            };
            let mut counted: std::collections::BTreeMap<String, u32> = serde_json::from_str(&json)?;
            if let Some(left) = counted.get_mut(key) {
                *left = stock.on_hand;
                execute(
                    tx,
                    "UPDATE storefront_products SET stock_json = ?2 WHERE id = ?1",
                    (stock.product_id.as_str(), serde_json::to_string(&counted)?),
                )
                .await?;
            }
            Ok(())
        })
    })
    .await
}

/// The stock row of one thing, and what its product's row says of it.
async fn upsert_stock(
    db: &Db,
    stock: &StockState,
    product: Option<&ProductState>,
) -> anyhow::Result<()> {
    let env = (stock, product);
    db.write(&env, |tx, (stock, product)| {
        Box::pin(async move {
            execute(
                tx,
                "INSERT INTO storefront_stock (product_id, variant_id, tracked, on_hand)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (product_id, variant_id) DO UPDATE SET
                    tracked = excluded.tracked, on_hand = excluded.on_hand",
                (
                    stock.product_id.as_str(),
                    stock.variant_id.as_deref().unwrap_or(""),
                    stock.tracked,
                    i64::from(stock.on_hand),
                ),
            )
            .await?;
            if let Some(product) = product {
                refresh_stock(tx, product).await?;
            }
            Ok(())
        })
    })
    .await
}

/// Works out what the product's row says of its stock from the stock rows:
/// `stock_json` maps each counted thing it still sells (`""` for a product
/// without variants) to what is on its shelf, `in_stock` whether anything of
/// it can be bought. What a checkout holds is left out: it lapses on its
/// own, and the cart and the payment check it exactly.
async fn refresh_stock(tx: &Connection, product: &ProductState) -> anyhow::Result<()> {
    let rows: Vec<(String, bool, i64)> = fetch_all(
        tx,
        "SELECT variant_id, tracked, on_hand FROM storefront_stock WHERE product_id = ?1",
        (product.id.as_str(),),
    )
    .await?;
    let on_hand = |variant_id: Option<&str>| {
        rows.iter()
            .find(|(id, tracked, _)| *tracked && id == variant_id.unwrap_or(""))
            .map(|(_, _, on_hand)| (*on_hand).max(0) as u32)
    };
    let mut counted = std::collections::BTreeMap::new();
    if product.variants.is_empty() {
        if let Some(left) = on_hand(None) {
            counted.insert(String::new(), left);
        }
    } else {
        for variant in product.sold_variants() {
            if let Some(left) = on_hand(Some(&variant.id)) {
                counted.insert(variant.id.clone(), left);
            }
        }
    }
    let in_stock = StockSummary::of(product, on_hand) != StockSummary::SoldOut;
    execute(
        tx,
        "UPDATE storefront_products SET stock_json = ?2, in_stock = ?3 WHERE id = ?1",
        (
            product.id.as_str(),
            serde_json::to_string(&counted)?,
            in_stock,
        ),
    )
    .await?;
    Ok(())
}

#[evento::subscription_all]
async fn on_category_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Category>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(category) = category_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    upsert_category(&db, &category).await?;
    reflected.note(&event, category.aggregate_version);
    Ok(())
}

#[evento::subscription_all]
async fn on_review_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Review>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(review) = review_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    upsert_review(&db, &review).await?;
    reflected.note(&event, review.aggregate_version);
    Ok(())
}

/// Copies a published review (and drops one that is not), then counts its
/// product's reviews again, in one transaction.
async fn upsert_review(db: &Db, review: &ReviewState) -> anyhow::Result<()> {
    db.write(review, |tx, review| {
        Box::pin(async move {
            match review.published_at {
                Some(published_at) if review.is_published() => {
                    let photos: Vec<crate::ReviewPhoto> = review
                        .photos
                        .iter()
                        .map(|photo| crate::ReviewPhoto {
                            id: photo.id.clone(),
                            width: photo.picture.page.width,
                            height: photo.picture.page.height,
                            thumb_width: photo.picture.listing.width,
                            thumb_height: photo.picture.listing.height,
                            // Filled in when a page reads the review.
                            url: String::new(),
                            thumb_url: String::new(),
                        })
                        .collect();
                    execute(
                        tx,
                        "INSERT INTO storefront_reviews (id, product_id, rating, title, body,
                            author_name, variant_label, photos_json, published_at, reply,
                            replied_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                         ON CONFLICT (id) DO UPDATE SET photos_json = excluded.photos_json,
                            reply = excluded.reply, replied_at = excluded.replied_at",
                        (
                            review.id.as_str(),
                            review.product_id.as_str(),
                            i64::from(review.rating),
                            review.title.as_deref(),
                            review.body.as_str(),
                            review.author_name.as_str(),
                            review.variant_label.as_deref(),
                            serde_json::to_string(&photos)?,
                            published_at as i64,
                            review.reply.as_deref(),
                            review.replied_at.map(|at| at as i64),
                        ),
                    )
                    .await?;
                }
                _ => {
                    execute(
                        tx,
                        "DELETE FROM storefront_reviews WHERE id = ?1",
                        (review.id.as_str(),),
                    )
                    .await?;
                }
            }
            // The average rounds half up; no review is 0 (a division by zero
            // is NULL).
            execute(
                tx,
                "UPDATE storefront_products SET (review_count, rating_x100) =
                    (SELECT COUNT(*), COALESCE((SUM(rating) * 100 + COUNT(*) / 2) / COUNT(*), 0)
                     FROM storefront_reviews WHERE product_id = ?1)
                 WHERE id = ?1",
                (review.product_id.as_str(),),
            )
            .await?;
            execute(
                tx,
                "UPDATE storefront_category_products SET (review_count, rating_x100) =
                    (SELECT review_count, rating_x100 FROM storefront_products WHERE id = ?1)
                 WHERE product_id = ?1",
                (review.product_id.as_str(),),
            )
            .await?;
            Ok(())
        })
    })
    .await
}

/// The category id the whole shop's page is listed under in
/// `storefront_category_products`: every published product, whatever its
/// categories, which `/boutique`, the home's rails and a search read. No
/// category takes it.
pub(crate) const WHOLE_SHOP: &str = "";

/// A product's option rows, in key order.
async fn options_of(tx: &Connection, product_id: &str) -> anyhow::Result<Vec<OptionRow>> {
    fetch_all(
        tx,
        "SELECT name_key, value_key, name, value FROM storefront_product_options
         WHERE product_id = ?1 ORDER BY name_key, value_key",
        (product_id,),
    )
    .await
}

/// The categories a product's rows file it under, in id order.
async fn memberships_of(tx: &Connection, product_id: &str) -> anyhow::Result<Vec<String>> {
    let rows: Vec<(String,)> = fetch_all(
        tx,
        "SELECT category_id FROM storefront_product_categories
         WHERE product_id = ?1 ORDER BY category_id",
        (product_id,),
    )
    .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// The product row, the categories it is in, the counts they change and what
/// a search finds it by, in one transaction: a page never sees a product
/// filed half-way. The search columns (`slug_search`, `name_search`) are
/// left out of the write when their values are already in the row: a write
/// that names them makes the index behind them build and commit a segment,
/// whatever the values, and most events of a product (a picture, a variant,
/// a price) change neither. The option rows and the memberships are written
/// again only when they differ from the rows, for the same reason: an
/// imported product has dozens of values, and a price moves none of them.
async fn upsert_product(db: &Db, product: &ProductState) -> anyhow::Result<()> {
    db.write(product, |tx, product| {
        Box::pin(async move {
            let was: Option<(bool, String, String)> = fetch_optional(
                tx,
                "SELECT status = 'published', slug_search, name_search FROM storefront_products
                 WHERE id = ?1",
                (product.id.as_str(),),
            )
            .await?;
            let was_counted = was.as_ref().is_some_and(|(counted, _, _)| *counted);
            let was_in = memberships_of(tx, &product.id).await?;
            let slug_search = search_key(&product.slug);
            let name_search = search_key(&product.name);
            let options_json = options_json(product)?;
            let attributes_json = attributes_json(product)?;
            // Twenty-seven values: more than a tuple of parameters holds. The
            // same numbering serves the insert and the update, the two
            // search keys last so the update can leave them off.
            let mut values = vec![
                Value::from(product.id.as_str()),
                Value::from(product.slug.as_str()),
                Value::from(product.name.as_str()),
                Value::from(product.description.as_str()),
                Value::from(product.price.as_ref().map(|p| p.amount_cents as i64)),
                // The currency everything on this product is priced in,
                // which for one sold only through its variants is theirs
                // rather than a base price's.
                Value::from(product.currency()),
                Value::from(product.status.as_str()),
                Value::from(product.updated_at as i64),
                Value::from(images_json(product)?),
                Value::from(options_json.as_str()),
                Value::from(variants_json(product)?),
                Value::from(attributes_json.as_str()),
                Value::from(product.price_range().map(|(min, _, _)| min as i64)),
                Value::from(product.price_range().map(|(_, max, _)| max as i64)),
                Value::from(product.delivery_days.map(|days| i64::from(days.min))),
                Value::from(product.delivery_days.map(|days| i64::from(days.max))),
                Value::from(product.meta_title.as_str()),
                Value::from(product.meta_description.as_str()),
                Value::from(product.brand.as_deref()),
                Value::from(product.gtin.as_deref()),
                Value::from(product.mpn.as_deref()),
                Value::from(product.compare_at(None).map(|cents| cents as i64)),
                Value::from(serde_json::to_string(&product.filed_under())?),
            ];
            match &was {
                None => {
                    values.push(Value::from(slug_search.as_str()));
                    values.push(Value::from(name_search.as_str()));
                    execute(tx, PRODUCT_INSERT, params_from_iter(values)).await?;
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
            // The option rows, as the table keeps them, with the facts the
            // shop's filters name.
            let options: Vec<crate::ProductOption> = serde_json::from_str(&options_json)?;
            let attributes: Vec<crate::Attribute> = serde_json::from_str(&attributes_json)?;
            let mut wanted = facet_rows(&options, &attributes, &filter_keys(tx).await?);
            wanted.sort();
            let were = options_of(tx, &product.id).await?;
            if were != wanted {
                write_option_rows(tx, &product.id, &wanted).await?;
            }
            if !was_in.iter().eq(product.categories.iter()) {
                execute(
                    tx,
                    "DELETE FROM storefront_product_categories WHERE product_id = ?1",
                    (product.id.as_str(),),
                )
                .await?;
                for category_id in &product.categories {
                    execute(
                        tx,
                        "INSERT INTO storefront_product_categories (product_id, category_id)
                         VALUES (?1, ?2)",
                        (product.id.as_str(), category_id.as_str()),
                    )
                    .await?;
                }
            }
            file_product(
                tx,
                &product.id,
                &Filing {
                    counted: was_counted,
                    categories: was_in.iter().map(String::as_str).collect(),
                    options: &were,
                },
                &Filing {
                    counted: product.status.as_str() == "published",
                    categories: product.categories.iter().map(String::as_str).collect(),
                    options: &wanted,
                },
            )
            .await?;
            // The slugs it left, and the one an archived product no longer
            // answers to: where an old address is redirected from.
            let mut former = product.former_slugs.clone();
            if product.is_archived() {
                former.retain(|was| was.slug != product.slug);
                former.push(FormerSlug {
                    slug: product.slug.clone(),
                    left_at: product.updated_at,
                });
            }
            write_former_slugs(
                tx,
                crate::redirects::PRODUCT,
                crate::redirects::MAIN,
                &product.id,
                &former,
            )
            .await?;
            // A variant added or removed changes what is counted.
            refresh_stock(tx, product).await?;
            Ok(())
        })
    })
    .await
}

/// The row of a new product, every column: `?24` and `?25` are the search
/// keys; the delivery time shown is the product's own, else the shop's
/// default.
const PRODUCT_INSERT: &str = "INSERT INTO storefront_products (id, slug, name, description,
    amount_cents, currency, status, updated_at, images_json, options_json, variants_json,
    attributes_json, min_amount_cents, max_amount_cents, own_delivery_min_days,
    own_delivery_max_days, meta_title, meta_description, brand, gtin, mpn, compare_at_cents,
    filed_json, slug_search, name_search, delivery_min_days, delivery_max_days)
 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19,
    ?20, ?21, ?22, ?23, ?24, ?25,
    coalesce(?15, (SELECT min_days FROM storefront_delivery_default)),
    coalesce(?16, (SELECT max_days FROM storefront_delivery_default)))";

/// The row of a product written again, every column but the two the search
/// index reads (`slug_search`, `name_search`): they stay out of the write,
/// and so does the segment it would build.
const PRODUCT_UPDATE: &str = "UPDATE storefront_products SET
    slug = ?2, name = ?3, description = ?4, amount_cents = ?5, currency = ?6, status = ?7,
    updated_at = ?8, images_json = ?9, options_json = ?10, variants_json = ?11,
    attributes_json = ?12, min_amount_cents = ?13, max_amount_cents = ?14,
    own_delivery_min_days = ?15, own_delivery_max_days = ?16, meta_title = ?17,
    meta_description = ?18, brand = ?19, gtin = ?20, mpn = ?21, compare_at_cents = ?22,
    filed_json = ?23,
    delivery_min_days = coalesce(?15, (SELECT min_days FROM storefront_delivery_default)),
    delivery_max_days = coalesce(?16, (SELECT max_days FROM storefront_delivery_default))
 WHERE id = ?1";

/// [`PRODUCT_UPDATE`] with the two search columns too, for a renamed
/// product.
const PRODUCT_UPDATE_SEARCHED: &str = "UPDATE storefront_products SET
    slug = ?2, name = ?3, description = ?4, amount_cents = ?5, currency = ?6, status = ?7,
    updated_at = ?8, images_json = ?9, options_json = ?10, variants_json = ?11,
    attributes_json = ?12, min_amount_cents = ?13, max_amount_cents = ?14,
    own_delivery_min_days = ?15, own_delivery_max_days = ?16, meta_title = ?17,
    meta_description = ?18, brand = ?19, gtin = ?20, mpn = ?21, compare_at_cents = ?22,
    filed_json = ?23,
    delivery_min_days = coalesce(?15, (SELECT min_days FROM storefront_delivery_default)),
    delivery_max_days = coalesce(?16, (SELECT max_days FROM storefront_delivery_default)),
    slug_search = ?24, name_search = ?25
 WHERE id = ?1";

/// One row of `storefront_product_options`: a value an option of the product
/// takes, or the value of a fact the shop filters by, with the keys a filter
/// compares. Ordered by its keys first, as the table is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, FromRow)]
pub(crate) struct OptionRow {
    pub name_key: String,
    pub value_key: String,
    pub name: String,
    pub value: String,
}

/// Inserts an [`OptionRow`] for a product: binds `product_id`, then the four
/// fields in order. Two values folding to one key keep the first.
pub(crate) const INSERT_OPTION: &str =
    "INSERT OR IGNORE INTO storefront_product_options (product_id, name_key, value_key, name, value)
     VALUES (?1, ?2, ?3, ?4, ?5)";

/// The option rows of a product, one per declared value; a value folding to
/// nothing (blank) is left out.
pub(crate) fn option_rows(options: &[crate::ProductOption]) -> Vec<OptionRow> {
    options
        .iter()
        .flat_map(|option| {
            let name_key = crate::facet_key(&option.name);
            option.values.iter().map(move |value| OptionRow {
                name_key: name_key.clone(),
                value_key: crate::facet_key(value),
                name: option.name.clone(),
                value: value.clone(),
            })
        })
        .filter(|row| !row.name_key.is_empty() && !row.value_key.is_empty())
        .collect()
}

/// [`option_rows`] as `storefront_product_options` keeps them: one per pair
/// of keys, the first of two values folding to one, in the options' order.
pub(crate) fn distinct_option_rows(options: &[crate::ProductOption]) -> Vec<OptionRow> {
    let mut rows: Vec<OptionRow> = Vec::new();
    for row in option_rows(options) {
        if !rows
            .iter()
            .any(|kept| kept.name_key == row.name_key && kept.value_key == row.value_key)
        {
            rows.push(row);
        }
    }
    rows
}

/// What a fact's value may be as long as to be a value a listing is
/// narrowed by: as long as an option's. A longer one is a sentence of the
/// product's table, not something to filter by.
const MAX_FACT_VALUE_LEN: usize = timada_catalog::MAX_OPTION_NAME_LEN;

/// Adds to a product's option rows one per fact of its table that the
/// shop's filters name (`filters`, as [`filter_keys`] gives them): "Matière:
/// Coton" narrows a listing as an option's value would (#631). The facts
/// nobody filters by (a weight, a reference) have no row: there are up to
/// thirty a product, and each row is counted on every page that lists it. A
/// name that is an option of this product too keeps the option's values,
/// with the fact's beside them; a value folding to nothing, or too long
/// ([`MAX_FACT_VALUE_LEN`]), is left out.
pub(crate) fn add_fact_rows(
    rows: &mut Vec<OptionRow>,
    attributes: &[crate::Attribute],
    filters: &[String],
) {
    for attribute in attributes {
        let row = OptionRow {
            name_key: crate::facet_key(&attribute.name),
            value_key: crate::facet_key(&attribute.value),
            name: attribute.name.clone(),
            value: attribute.value.clone(),
        };
        if row.value_key.is_empty()
            || !filters.contains(&row.name_key)
            || attribute.value.chars().count() > MAX_FACT_VALUE_LEN
            || rows.iter().any(|kept| kept.same_value(&row))
        {
            continue;
        }
        rows.push(row);
    }
}

/// The rows a product is filtered by: [`distinct_option_rows`], then
/// [`add_fact_rows`].
pub(crate) fn facet_rows(
    options: &[crate::ProductOption],
    attributes: &[crate::Attribute],
    filters: &[String],
) -> Vec<OptionRow> {
    let mut rows = distinct_option_rows(options);
    add_fact_rows(&mut rows, attributes, filters);
    rows
}

/// The names of the shop's filters as a row's `name_key` has them
/// ([`facet_key`](crate::facet_key)); none while the shop never set them.
pub(crate) fn filter_keys_of(names_json: Option<&str>) -> anyhow::Result<Vec<String>> {
    let names: Vec<String> = names_json
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    Ok(names.iter().map(|name| crate::facet_key(name)).collect())
}

/// [`filter_keys_of`] the list the copy holds.
async fn filter_keys(conn: &Connection) -> anyhow::Result<Vec<String>> {
    let row: Option<(String,)> = fetch_optional(
        conn,
        "SELECT names_json FROM storefront_listing_filters",
        (),
    )
    .await?;
    filter_keys_of(row.as_ref().map(|(names,)| names.as_str()))
}

/// Makes a product's option rows `wanted`.
async fn write_option_rows(
    conn: &Connection,
    product_id: &str,
    wanted: &[OptionRow],
) -> anyhow::Result<()> {
    execute(
        conn,
        "DELETE FROM storefront_product_options WHERE product_id = ?1",
        (product_id,),
    )
    .await?;
    for row in wanted {
        execute(
            conn,
            INSERT_OPTION,
            (
                product_id,
                row.name_key.as_str(),
                row.value_key.as_str(),
                row.name.as_str(),
                row.value.as_str(),
            ),
        )
        .await?;
    }
    Ok(())
}

/// The gallery as the local rows carry it.
fn images_json(product: &ProductState) -> anyhow::Result<String> {
    let images: Vec<crate::Image> = product
        .images
        .iter()
        .map(|image| crate::Image {
            id: image.id.clone(),
            alt: image.alt.clone(),
            width: image.picture.page.width,
            height: image.picture.page.height,
            thumb_width: image.picture.listing.width,
            thumb_height: image.picture.listing.height,
            // Filled in when a page reads the product: the address belongs
            // to the host's configuration, not to the row.
            url: String::new(),
            thumb_url: String::new(),
        })
        .collect();
    Ok(serde_json::to_string(&images)?)
}

/// The ways it varies that shoppers choose, with the values on sale, as the
/// local rows carry them: an option the merchant hid is not there at all.
fn options_json(product: &ProductState) -> anyhow::Result<String> {
    let options: Vec<crate::ProductOption> = product
        .shown_options()
        .map(|option| crate::ProductOption {
            id: option.id.clone(),
            name: option.name.clone(),
            values: product.values_on_sale(option).cloned().collect(),
            label: option.label.clone(),
            value_labels: option.value_labels.clone(),
            kind: option.kind.clone(),
        })
        .collect();
    Ok(serde_json::to_string(&options)?)
}

/// The combinations on sale, naming the options shoppers choose, as the local
/// rows carry them.
fn variants_json(product: &ProductState) -> anyhow::Result<String> {
    let variants: Vec<crate::Variant> = product
        .sold_variants()
        .map(|variant| crate::Variant {
            id: variant.id.clone(),
            selections: product
                .shown_selections(variant)
                .map(|selection| crate::Selection {
                    option_id: selection.option_id.clone(),
                    value: selection.value.clone(),
                })
                .collect(),
            sku: variant.sku.clone(),
            amount_cents: variant.price.amount_cents as i64,
            currency: variant.price.currency.clone(),
            image_id: variant.image_id.clone(),
            gtin: variant.gtin.clone(),
            mpn: variant.mpn.clone(),
            compare_at_cents: product
                .compare_at(Some(&variant.id))
                .map(|cents| cents as i64),
        })
        .collect();
    Ok(serde_json::to_string(&variants)?)
}

/// The facts in its table, as the local rows carry them.
fn attributes_json(product: &ProductState) -> anyhow::Result<String> {
    let attributes: Vec<crate::Attribute> = product
        .attributes
        .iter()
        .map(|attribute| crate::Attribute {
            name: attribute.name.clone(),
            value: attribute.value.clone(),
        })
        .collect();
    Ok(serde_json::to_string(&attributes)?)
}

/// The category row, and every count worked out again when it is new, moved
/// or archived: each of those changes what the pages below and above list.
/// A draft is kept as an archived category is: no page, no menu entry, no
/// line of the sitemap, until it is published.
async fn upsert_category(db: &Db, category: &CategoryState) -> anyhow::Result<()> {
    let withheld = category.archived || category.draft;
    let env = (category, withheld);
    db.write(&env, |tx, (category, withheld)| {
        let withheld = *withheld;
        Box::pin(async move {
            let was: Option<(Option<String>, bool)> = fetch_optional(
                tx,
                "SELECT parent_id, archived FROM storefront_categories WHERE id = ?1",
                (category.id.as_str(),),
            )
            .await?;
            execute(
                tx,
                "INSERT INTO storefront_categories (id, slug, name, description, parent_id,
                    position, archived, in_menu, updated_at, body, meta_title,
                    meta_description, questions_json, pinned_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT (id) DO UPDATE SET
                    slug = excluded.slug, name = excluded.name,
                    description = excluded.description, body = excluded.body,
                    meta_title = excluded.meta_title,
                    meta_description = excluded.meta_description,
                    questions_json = excluded.questions_json,
                    pinned_json = excluded.pinned_json,
                    parent_id = excluded.parent_id, position = excluded.position,
                    archived = excluded.archived, in_menu = excluded.in_menu,
                    updated_at = excluded.updated_at",
                (
                    category.id.as_str(),
                    category.slug.as_str(),
                    category.name.as_str(),
                    category.description.as_str(),
                    category.parent_id.as_deref(),
                    category.position as i64,
                    withheld,
                    !category.hidden_from_menu,
                    category.updated_at as i64,
                    category.body.as_str(),
                    category.meta_title.as_str(),
                    category.meta_description.as_str(),
                    serde_json::to_string(
                        &category
                            .questions
                            .iter()
                            .map(|asked| crate::query::CategoryQuestion {
                                question: asked.question.clone(),
                                answer: asked.answer.clone(),
                            })
                            .collect::<Vec<_>>(),
                    )?,
                    serde_json::to_string(&category.pinned)?,
                ),
            )
            .await?;
            if was != Some((category.parent_id.clone(), withheld)) {
                refresh_category_counts(tx).await?;
            }
            Ok(())
        })
    })
    .await
}

/// Files a product's change into the counts and the pages, touching only
/// what it changes.
///
/// A category's page lists the counted (published) products filed under it
/// and under every live category below it, each once; so a product reaches
/// a page through each of its categories and the unbroken run of live
/// ancestors above it (an archived category stops the climb: its own page
/// lists only what is filed straight under it). The whole shop's page
/// ([`WHOLE_SHOP`]) lists every counted product. `subtree_count` is how many
/// products a page lists (`storefront_shop` for the whole shop's),
/// `product_count` how many are filed straight under the category; both move
/// by the difference between the pages that listed the product and those
/// that list it now. The pages that listed it are read back from the rows
/// rather than worked out from where it was, so a repeated delivery changes
/// nothing. A category the copy does not know yet (the product's event came
/// before its own) is passed over here and counted when the category
/// arrives, which counts everything again.
///
/// Each page also counts how many of its products take each value of an
/// option (`storefront_category_facets`): a page that stops listing the
/// product loses the values it had, one that starts gains those it has, and
/// one that goes on listing it trades the values it gave up for those it
/// took.
///
/// `was` is what the rows said before this change, `now` what the product
/// says now.
async fn file_product(
    conn: &Connection,
    product_id: &str,
    was: &Filing<'_>,
    now: &Filing<'_>,
) -> anyhow::Result<()> {
    let links: Vec<CategoryLink> = fetch_all(
        conn,
        "SELECT id, parent_id, archived FROM storefront_categories",
        (),
    )
    .await?;
    let tree: HashMap<&str, &CategoryLink> =
        links.iter().map(|link| (link.id.as_str(), link)).collect();
    let listed_before: BTreeSet<String> = fetch_all::<(String,)>(
        conn,
        "SELECT category_id FROM storefront_category_products
            INDEXED BY storefront_category_products_product
         WHERE product_id = ?1",
        (product_id,),
    )
    .await?
    .into_iter()
    .map(|(id,)| id)
    .collect();
    let listed_now = if now.counted {
        let mut pages = pages_listing(&tree, now.categories.iter().copied());
        pages.insert(WHOLE_SHOP.to_owned());
        pages
    } else {
        BTreeSet::new()
    };
    // What the pages count of its option values moves with them: one move
    // per page and value, written together.
    let mut moves: Vec<(&str, &OptionRow, i64)> = Vec::new();
    for category_id in listed_before.difference(&listed_now) {
        execute(conn, DELETE_LISTING, (category_id.as_str(), product_id)).await?;
        count_listing(conn, category_id, -1).await?;
        moves.extend(
            was.options
                .iter()
                .map(|row| (category_id.as_str(), row, -1)),
        );
    }
    for category_id in listed_now.difference(&listed_before) {
        execute(conn, INSERT_LISTING, (category_id.as_str(), product_id)).await?;
        count_listing(conn, category_id, 1).await?;
        moves.extend(now.options.iter().map(|row| (category_id.as_str(), row, 1)));
    }
    let gone = was
        .options
        .iter()
        .filter(|row| !now.options.iter().any(|kept| kept.same_value(row)));
    let taken = now
        .options
        .iter()
        .filter(|row| !was.options.iter().any(|had| had.same_value(row)));
    for category_id in listed_now.intersection(&listed_before) {
        moves.extend(gone.clone().map(|row| (category_id.as_str(), row, -1)));
        moves.extend(taken.clone().map(|row| (category_id.as_str(), row, 1)));
    }
    move_facets(conn, &moves).await?;
    if now.counted && listed_now.intersection(&listed_before).next().is_some() {
        // The pages that go on listing it sort it by keys that moved with it.
        execute(
            conn,
            "UPDATE storefront_category_products
             SET (updated_at, min_amount_cents, max_amount_cents) =
                (SELECT updated_at, min_amount_cents, max_amount_cents
                 FROM storefront_products WHERE id = ?1)
             WHERE product_id = ?1",
            (product_id,),
        )
        .await?;
    }
    let (filed_before, filed_now) = (was.counted_in(&tree), now.counted_in(&tree));
    for category_id in filed_before.difference(&filed_now) {
        execute(
            conn,
            "UPDATE storefront_categories SET product_count = product_count - 1 WHERE id = ?1",
            (*category_id,),
        )
        .await?;
    }
    for category_id in filed_now.difference(&filed_before) {
        execute(
            conn,
            "UPDATE storefront_categories SET product_count = product_count + 1 WHERE id = ?1",
            (*category_id,),
        )
        .await?;
    }
    // What it costs in each country priced apart follows the pages that
    // list it and the combinations it now has.
    crate::markets::list_in_countries(conn, product_id).await?;
    Ok(())
}

/// Takes the shop's best sellers as the back office last ranked them.
#[evento::subscription_all]
async fn on_best_sellers_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<BestSellers>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(state) = best_sellers_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    rank_best_sellers(&db, &state.product_ids).await?;
    reflected.note(&event, state.aggregate_version);
    Ok(())
}

/// Takes the options the shop's listings are narrowed by, then files again
/// the products whose facts the list starts or stops naming
/// ([`refile_facts`]). The list is written first: a product filed meanwhile
/// already goes by it.
#[evento::subscription_all]
async fn on_listing_filters_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<ListingFilters>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(state) = listing_filters_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    db.execute(
        "INSERT INTO storefront_listing_filters (id, names_json) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET names_json = excluded.names_json",
        (serde_json::to_string(&state.names)?,),
    )
    .await?;
    refile_facts(&db).await?;
    reflected.note(&event, state.aggregate_version);
    Ok(())
}

/// How many products [`refile_facts`] looks at in one transaction.
const REFILE_BATCH: i64 = 200;

/// Makes every product's option rows what the shop's filters now call for,
/// after the list changed: a fact newly named gains its row, one no longer
/// named loses it, and the pages that list the product count the value or
/// stop counting it ([`file_product`]).
///
/// The copy is walked in id order, [`REFILE_BATCH`] products a transaction
/// (#631), rather than in one: a pass over a large shop would hold every
/// page's counts, and whatever else the subscription writes, for its whole
/// length. Each transaction leaves the counts true to the rows; until the
/// last one, a filter shows the products reached so far. A product whose
/// rows already agree costs its read alone, so a list reordered, or a pass
/// run again after a stop half-way, writes nothing it has written.
async fn refile_facts(db: &Db) -> anyhow::Result<()> {
    let mut after = String::new();
    while let Some(last) = db
        .write(after.as_str(), |tx, after| {
            Box::pin(refile_facts_after(tx, after))
        })
        .await?
    {
        after = last;
    }
    Ok(())
}

/// One transaction of [`refile_facts`]: the products after id `after`.
/// Returns the last it looked at, none once the copy is walked.
async fn refile_facts_after(conn: &Connection, after: &str) -> anyhow::Result<Option<String>> {
    let products: Vec<(String, bool, String, String)> = fetch_all(
        conn,
        "SELECT id, status = 'published', options_json, attributes_json
         FROM storefront_products WHERE id > ?1 ORDER BY id LIMIT ?2",
        (after, REFILE_BATCH),
    )
    .await?;
    let Some(last) = products.last().map(|(id, ..)| id.clone()) else {
        return Ok(None);
    };
    let filters = filter_keys(conn).await?;
    // Their rows in one read, in the order [`options_of`] gives them.
    let mut were: HashMap<String, Vec<OptionRow>> = HashMap::new();
    for (product_id, name_key, value_key, name, value) in
        fetch_all::<(String, String, String, String, String)>(
            conn,
            REFILE_ROWS,
            (after, last.as_str()),
        )
        .await?
    {
        were.entry(product_id).or_default().push(OptionRow {
            name_key,
            value_key,
            name,
            value,
        });
    }
    for (id, counted, options_json, attributes_json) in &products {
        let options: Vec<crate::ProductOption> = serde_json::from_str(options_json)?;
        let attributes: Vec<crate::Attribute> = serde_json::from_str(attributes_json)?;
        let mut wanted = facet_rows(&options, &attributes, &filters);
        wanted.sort();
        let had = were.remove(id).unwrap_or_default();
        if had == wanted {
            continue;
        }
        write_option_rows(conn, id, &wanted).await?;
        let filed = memberships_of(conn, id).await?;
        let categories: Vec<&str> = filed.iter().map(String::as_str).collect();
        file_product(
            conn,
            id,
            &Filing {
                counted: *counted,
                categories: categories.clone(),
                options: &had,
            },
            &Filing {
                counted: *counted,
                categories,
                options: &wanted,
            },
        )
        .await?;
    }
    Ok(Some(last))
}

/// The option rows of the products after id `?1` up to `?2`, in key order.
const REFILE_ROWS: &str = "SELECT product_id, name_key, value_key, name, value
 FROM storefront_product_options WHERE product_id > ?1 AND product_id <= ?2
 ORDER BY product_id, name_key, value_key";

/// Makes the best sellers of the copy what `ranked` says, the best first,
/// touching only the products whose rank moved: the ranking's own rows,
/// and the rank each page that lists the product sorts it by.
pub(crate) async fn rank_best_sellers(db: &Db, ranked: &[String]) -> anyhow::Result<()> {
    db.write(ranked, |tx, ranked| {
        Box::pin(async move {
            let were: HashMap<String, i64> = fetch_all::<(String, i64)>(
                tx,
                "SELECT product_id, sold_rank FROM storefront_best_sellers",
                (),
            )
            .await?
            .into_iter()
            .collect();
            // The best has the highest rank, so a product not ranked (0)
            // comes after every one that is.
            let wanted: HashMap<&str, i64> = ranked
                .iter()
                .enumerate()
                .map(|(place, id)| (id.as_str(), (ranked.len() - place) as i64))
                .collect();
            for id in were.keys().filter(|id| !wanted.contains_key(id.as_str())) {
                execute(
                    tx,
                    "DELETE FROM storefront_best_sellers WHERE product_id = ?1",
                    (id.as_str(),),
                )
                .await?;
                execute(tx, RANK_LISTINGS, (id.as_str(), 0)).await?;
            }
            for (id, rank) in &wanted {
                if were.get(*id) == Some(rank) {
                    continue;
                }
                execute(
                    tx,
                    "INSERT INTO storefront_best_sellers (product_id, sold_rank) VALUES (?1, ?2)
                     ON CONFLICT (product_id) DO UPDATE SET sold_rank = excluded.sold_rank",
                    (*id, *rank),
                )
                .await?;
                execute(tx, RANK_LISTINGS, (*id, *rank)).await?;
            }
            Ok(())
        })
    })
    .await
}

/// Writes a product's rank on every page that lists it: binds the product,
/// then the rank.
const RANK_LISTINGS: &str =
    "UPDATE storefront_category_products SET sold_rank = ?2 WHERE product_id = ?1";

/// Lists a product on a category's page, with the keys the page sorts by
/// copied from its row: binds the category, then the product.
const INSERT_LISTING: &str = "INSERT INTO storefront_category_products (category_id, product_id,
    updated_at, min_amount_cents, max_amount_cents, review_count, rating_x100, sold_rank)
 SELECT ?1, id, updated_at, min_amount_cents, max_amount_cents, review_count, rating_x100,
    coalesce((SELECT sold_rank FROM storefront_best_sellers WHERE product_id = ?2), 0)
 FROM storefront_products WHERE id = ?2";

/// Takes a product off a category's page: binds the category, then the
/// product. The index is named: left to choose, Turso looked the row up by
/// the category alone and read every row of the page (the whole shop's, for
/// its page).
const DELETE_LISTING: &str = "DELETE FROM storefront_category_products
    INDEXED BY storefront_category_products_product
 WHERE product_id = ?2 AND category_id = ?1";

/// Moves the count of the page of `category_id` by `delta`, as a product is
/// listed on it (1) or taken off (-1): the category's `subtree_count`, or
/// the whole shop's count.
async fn count_listing(conn: &Connection, category_id: &str, delta: i64) -> anyhow::Result<()> {
    if category_id == WHOLE_SHOP {
        execute(
            conn,
            "INSERT INTO storefront_shop (id, products) VALUES (1, ?1)
             ON CONFLICT (id) DO UPDATE SET products = products + excluded.products",
            (delta,),
        )
        .await?;
    } else {
        execute(
            conn,
            "UPDATE storefront_categories SET subtree_count = subtree_count + ?2 WHERE id = ?1",
            (category_id, delta),
        )
        .await?;
    }
    Ok(())
}

/// Where a product stands for the pages that list it: whether it counts
/// (is published), the categories it is filed under, and its option rows.
/// The default is a product that is not there at all.
#[derive(Default)]
struct Filing<'a> {
    counted: bool,
    categories: Vec<&'a str>,
    options: &'a [OptionRow],
}

impl<'a> Filing<'a> {
    /// The categories whose `product_count` it is in: those it is filed
    /// under that the copy knows, while it counts.
    fn counted_in(&self, tree: &HashMap<&str, &CategoryLink>) -> BTreeSet<&'a str> {
        if !self.counted {
            return BTreeSet::new();
        }
        self.categories
            .iter()
            .copied()
            .filter(|id| tree.contains_key(id))
            .collect()
    }
}

impl OptionRow {
    /// Whether it is the same value of the same option as `other`, however
    /// either is spelled.
    fn same_value(&self, other: &OptionRow) -> bool {
        self.name_key == other.name_key && self.value_key == other.value_key
    }
}

/// Moves how many products of a page take a value of an option, by
/// `(page, value, delta)`, a hundred moves a statement: one statement per
/// move made filing a product with dozens of values on four pages cost
/// several times the rest of its filing. A value no product of a page takes
/// any more loses its row. The spelling shown is the least one counted
/// since the value's row was made.
async fn move_facets(conn: &Connection, moves: &[(&str, &OptionRow, i64)]) -> anyhow::Result<()> {
    for chunk in moves.chunks(100) {
        let mut values = Vec::with_capacity(chunk.len() * 5);
        let mut tuples = Vec::with_capacity(chunk.len());
        for (category_id, row, delta) in chunk {
            let at = values.len();
            tuples.push(format!(
                "(?{}, ?{}, ?{}, ?{}, ?{})",
                at + 1,
                at + 2,
                at + 3,
                at + 4,
                at + 5
            ));
            values.extend([
                Value::from(*category_id),
                Value::from(row.name_key.as_str()),
                Value::from(row.value_key.as_str()),
                Value::from(row.value.as_str()),
                Value::from(*delta),
            ]);
        }
        execute(
            conn,
            &format!(
                "INSERT INTO storefront_category_facets (category_id, name_key, value_key, value,
                    products)
                 VALUES {}
                 ON CONFLICT (category_id, name_key, value_key) DO UPDATE SET
                    products = products + excluded.products,
                    value = CASE WHEN excluded.products > 0 THEN min(value, excluded.value)
                        ELSE value END",
                tuples.join(", ")
            ),
            params_from_iter(values),
        )
        .await?;
    }
    let emptied: BTreeSet<&str> = moves
        .iter()
        .filter(|(_, _, delta)| *delta < 0)
        .map(|(category_id, _, _)| *category_id)
        .collect();
    for category_id in emptied {
        execute(
            conn,
            "DELETE FROM storefront_category_facets WHERE category_id = ?1 AND products <= 0",
            (category_id,),
        )
        .await?;
    }
    Ok(())
}

/// The categories whose pages list a product filed under `categories`: each
/// of them the tree knows and, above a live one, every live ancestor up to
/// the first archived or unknown. The same reach as
/// [`category_counts`]: a live category under an archived one stands at
/// the root of its own tree there.
fn pages_listing<'a>(
    tree: &HashMap<&str, &CategoryLink>,
    categories: impl Iterator<Item = &'a str>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for id in categories {
        let Some(mut link) = tree.get(id).copied() else {
            continue;
        };
        out.insert(link.id.clone());
        while !link.archived {
            let Some(parent) = link.parent_id.as_deref().and_then(|p| tree.get(p).copied()) else {
                break;
            };
            // A page reached already was climbed from already; a loop in
            // the tree ends here too.
            if parent.archived || !out.insert(parent.id.clone()) {
                break;
            }
            link = parent;
        }
    }
    out
}

/// Works out the counts of every category and the rows each one's page
/// lists, the whole shop's included, and what each page counts of its
/// products' option values, from scratch, and writes what differs from the
/// rows: what a category moved in the tree or archived calls for,
/// since either changes what the pages below and above list, and what a
/// category arriving after the products filed under it calls for. A
/// product's own change goes through [`file_product`] instead. Returns how
/// many rows it changed.
async fn refresh_category_counts(conn: &Connection) -> anyhow::Result<usize> {
    let links: Vec<CategoryLink> = fetch_all(
        conn,
        "SELECT id, parent_id, archived FROM storefront_categories",
        (),
    )
    .await?;
    // Two scans joined here rather than one SQL join: Turso answers that
    // join by walking every product once per link, which made a recount of
    // a 1 300-product shop take seconds.
    let published: BTreeSet<String> = fetch_all::<(String,)>(
        conn,
        "SELECT id FROM storefront_products WHERE status = 'published'",
        (),
    )
    .await?
    .into_iter()
    .map(|(id,)| id)
    .collect();
    let memberships: Vec<(String, String)> = fetch_all::<(String, String)>(
        conn,
        "SELECT category_id, product_id FROM storefront_product_categories",
        (),
    )
    .await?
    .into_iter()
    .filter(|(_, product_id)| published.contains(product_id))
    .collect();
    // Each published product's option rows, for what each page counts of
    // them.
    let mut options: HashMap<String, Vec<OptionRow>> = HashMap::new();
    for (product_id, name_key, value_key, name, value) in
        fetch_all::<(String, String, String, String, String)>(
            conn,
            "SELECT product_id, name_key, value_key, name, value FROM storefront_product_options",
            (),
        )
        .await?
    {
        if published.contains(&product_id) {
            options.entry(product_id).or_default().push(OptionRow {
                name_key,
                value_key,
                name,
                value,
            });
        }
    }
    let mut facets = Facets::default();
    // What is listed and should stay is taken out as it is met; what is
    // left over is listed by no page any more.
    let mut stale: HashSet<(String, String)> = fetch_all::<(String, String)>(
        conn,
        "SELECT category_id, product_id FROM storefront_category_products",
        (),
    )
    .await?
    .into_iter()
    .collect();
    let mut changed = 0;
    let mut relisted: BTreeSet<String> = BTreeSet::new();
    for (id, counts) in category_counts(links, &memberships) {
        changed += execute(
            conn,
            "UPDATE storefront_categories SET product_count = ?2, subtree_count = ?3
             WHERE id = ?1 AND (product_count <> ?2 OR subtree_count <> ?3)",
            (id.as_str(), counts.product_count, counts.subtree_count),
        )
        .await? as usize;
        for product_id in &counts.subtree_products {
            facets.count(&id, options.get(product_id));
            if stale.remove(&(id.clone(), product_id.clone())) {
                continue;
            }
            execute(conn, INSERT_LISTING, (id.as_str(), product_id.as_str())).await?;
            relisted.insert(product_id.clone());
            changed += 1;
        }
    }
    // The whole shop's page lists every published product.
    let was_counted: Option<(i64,)> =
        fetch_optional(conn, "SELECT products FROM storefront_shop", ()).await?;
    let counted = published.len() as i64;
    if was_counted.map_or(0, |(products,)| products) != counted {
        execute(
            conn,
            "INSERT INTO storefront_shop (id, products) VALUES (1, ?1)
             ON CONFLICT (id) DO UPDATE SET products = excluded.products",
            (counted,),
        )
        .await?;
        changed += 1;
    }
    for product_id in &published {
        facets.count(WHOLE_SHOP, options.get(product_id));
        if stale.remove(&(WHOLE_SHOP.to_owned(), product_id.clone())) {
            continue;
        }
        execute(conn, INSERT_LISTING, (WHOLE_SHOP, product_id.as_str())).await?;
        relisted.insert(product_id.clone());
        changed += 1;
    }
    for (category_id, product_id) in stale {
        relisted.insert(product_id.clone());
        execute(
            conn,
            DELETE_LISTING,
            (category_id.as_str(), product_id.as_str()),
        )
        .await?;
        changed += 1;
    }
    // The pages that list these changed: so do their rows in each country
    // priced apart.
    for product_id in &relisted {
        crate::markets::list_in_countries(conn, product_id).await?;
    }
    changed += facets.write(conn).await?;
    Ok(changed)
}

/// What each page counts of the option values of the products it lists, as
/// a recount works it out: `(page, option key, value key)` to the least
/// spelling and how many products take it.
#[derive(Default)]
struct Facets(HashMap<(String, String, String), (String, i64)>);

impl Facets {
    /// Counts the values of a product listed on the page of `category_id`.
    fn count(&mut self, category_id: &str, options: Option<&Vec<OptionRow>>) {
        for row in options.into_iter().flatten() {
            let (value, products) = self
                .0
                .entry((
                    category_id.to_owned(),
                    row.name_key.clone(),
                    row.value_key.clone(),
                ))
                .or_insert_with(|| (row.value.clone(), 0));
            if row.value < *value {
                value.clone_from(&row.value);
            }
            *products += 1;
        }
    }

    /// Writes what differs from the rows; returns how many rows it changed.
    async fn write(self, conn: &Connection) -> anyhow::Result<usize> {
        let kept: HashMap<(String, String, String), (String, i64)> =
            fetch_all::<(String, String, String, String, i64)>(
                conn,
                "SELECT category_id, name_key, value_key, value, products
                 FROM storefront_category_facets",
                (),
            )
            .await?
            .into_iter()
            .map(|(category_id, name_key, value_key, value, products)| {
                ((category_id, name_key, value_key), (value, products))
            })
            .collect();
        let mut changed = 0;
        for (key, counted) in &self.0 {
            if kept.get(key) == Some(counted) {
                continue;
            }
            execute(
                conn,
                "INSERT INTO storefront_category_facets (category_id, name_key, value_key,
                    value, products)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (category_id, name_key, value_key) DO UPDATE SET
                    value = excluded.value, products = excluded.products",
                (
                    key.0.as_str(),
                    key.1.as_str(),
                    key.2.as_str(),
                    counted.0.as_str(),
                    counted.1,
                ),
            )
            .await?;
            changed += 1;
        }
        for key in kept.keys().filter(|key| !self.0.contains_key(*key)) {
            execute(
                conn,
                "DELETE FROM storefront_category_facets
                 WHERE category_id = ?1 AND name_key = ?2 AND value_key = ?3",
                (key.0.as_str(), key.1.as_str(), key.2.as_str()),
            )
            .await?;
            changed += 1;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrations::migrate;

    async fn db() -> Db {
        let db = Db::from(
            timada_core::db::Turso::in_memory_concurrent()
                .await
                .unwrap(),
        );
        migrate(&db).await.unwrap();
        db
    }

    async fn category(db: &Db, id: &str, parent_id: Option<&str>, archived: bool) {
        db.execute(
            "INSERT INTO storefront_categories (id, slug, name, description, body, parent_id,
                position, archived, in_menu, updated_at)
             VALUES (?1, ?1, ?1, '', '', ?2, 0, ?3, 1, 1)",
            (id, parent_id, archived),
        )
        .await
        .unwrap();
    }

    /// A product row with its memberships, as the subscription leaves them
    /// before filing; `filed` runs the filing with what the rows said before.
    async fn product(db: &Db, id: &str, status: &str, categories: &[&str]) {
        db.execute(
            "INSERT INTO storefront_products (id, slug, name, description, status, updated_at,
                images_json, options_json, variants_json, attributes_json, slug_search,
                name_search)
             VALUES (?1, ?1, ?1, '', ?2, 1, '[]', '[]', '[]', '[]', ?1, ?1)
             ON CONFLICT (id) DO UPDATE SET status = excluded.status",
            (id, status),
        )
        .await
        .unwrap();
        db.execute(
            "DELETE FROM storefront_product_categories WHERE product_id = ?1",
            (id,),
        )
        .await
        .unwrap();
        for category_id in categories {
            db.execute(
                "INSERT INTO storefront_product_categories (product_id, category_id)
                 VALUES (?1, ?2)",
                (id, *category_id),
            )
            .await
            .unwrap();
        }
    }

    /// Files a product's change, then checks a full recount has nothing
    /// left to write.
    async fn file(db: &Db, id: &str, was: Option<(bool, &[&str])>, now: Option<(bool, &[&str])>) {
        let (was_counted, was_in) = was.unwrap_or((false, &[]));
        let (is_counted, now_in) = now.unwrap_or((false, &[]));
        file_with(
            db,
            id,
            (was_counted, was_in, &[]),
            (is_counted, now_in, &[]),
        )
        .await;
    }

    /// Where a product stood or stands: published, its categories and the
    /// `(option, value)` pairs it takes.
    type Stand<'a> = (bool, &'a [&'a str], &'a [(&'a str, &'a str)]);

    /// [`file`] with the product's option values, written to its rows first
    /// as the subscription writes them.
    async fn file_with(db: &Db, id: &str, was: Stand<'_>, now: Stand<'_>) {
        let rows = |pairs: &[(&str, &str)]| -> Vec<OptionRow> {
            let mut rows: Vec<OptionRow> = pairs
                .iter()
                .map(|(name, value)| OptionRow {
                    name_key: crate::facet_key(name),
                    value_key: crate::facet_key(value),
                    name: (*name).to_owned(),
                    value: (*value).to_owned(),
                })
                .collect();
            rows.sort();
            rows
        };
        let env = (id, was, now, rows(was.2), rows(now.2));
        db.write(&env, |tx, (id, was, now, had, has)| {
            Box::pin(async move {
                execute(
                    tx,
                    "DELETE FROM storefront_product_options WHERE product_id = ?1",
                    (*id,),
                )
                .await?;
                for row in has {
                    execute(
                        tx,
                        INSERT_OPTION,
                        (
                            *id,
                            row.name_key.as_str(),
                            row.value_key.as_str(),
                            row.name.as_str(),
                            row.value.as_str(),
                        ),
                    )
                    .await?;
                }
                file_product(
                    tx,
                    id,
                    &Filing {
                        counted: was.0,
                        categories: was.1.to_vec(),
                        options: had,
                    },
                    &Filing {
                        counted: now.0,
                        categories: now.1.to_vec(),
                        options: has,
                    },
                )
                .await?;
                assert_eq!(
                    refresh_category_counts(tx).await?,
                    0,
                    "filing {id} left the counts short of a full recount"
                );
                Ok(())
            })
        })
        .await
        .unwrap();
    }

    /// What the page of `category_id` counts of each option value, as
    /// `value key: products`.
    async fn facets(db: &Db, category_id: &str) -> Vec<String> {
        db.fetch_all::<(String, i64)>(
            "SELECT value_key, products FROM storefront_category_facets
             WHERE category_id = ?1 ORDER BY name_key, value_key",
            (category_id,),
        )
        .await
        .unwrap()
        .into_iter()
        .map(|(value_key, products)| format!("{value_key}: {products}"))
        .collect()
    }

    async fn counts(db: &Db) -> Vec<(String, i64, i64)> {
        db.fetch_all(
            "SELECT id, product_count, subtree_count FROM storefront_categories
             WHERE product_count <> 0 OR subtree_count <> 0 ORDER BY id",
            (),
        )
        .await
        .unwrap()
    }

    async fn listed(db: &Db, category_id: &str) -> Vec<String> {
        db.fetch_all::<(String,)>(
            "SELECT product_id FROM storefront_category_products WHERE category_id = ?1
             ORDER BY product_id",
            (category_id,),
        )
        .await
        .unwrap()
        .into_iter()
        .map(|(id,)| id)
        .collect()
    }

    /// What the whole shop's page counts.
    async fn shop(db: &Db) -> i64 {
        db.fetch_optional::<(i64,)>("SELECT products FROM storefront_shop", ())
            .await
            .unwrap()
            .map_or(0, |(products,)| products)
    }

    fn row(id: &str, product_count: i64, subtree_count: i64) -> (String, i64, i64) {
        (id.to_owned(), product_count, subtree_count)
    }

    /// Bedding > Mats > Travel, Toys beside them, and an archived Old under
    /// Bedding with a live Vintage below it.
    async fn tree() -> Db {
        let db = db().await;
        category(&db, "bedding", None, false).await;
        category(&db, "mats", Some("bedding"), false).await;
        category(&db, "travel", Some("mats"), false).await;
        category(&db, "toys", None, false).await;
        category(&db, "old", Some("bedding"), true).await;
        category(&db, "vintage", Some("old"), false).await;
        db
    }

    #[tokio::test]
    async fn filing_a_product_moves_the_counts_it_reaches_and_agrees_with_a_recount() {
        let db = tree().await;

        // Published two levels down: listed on its page and its ancestors',
        // and on the whole shop's.
        product(&db, "p1", "published", &["travel"]).await;
        file(&db, "p1", None, Some((true, &["travel"]))).await;
        assert_eq!(
            counts(&db).await,
            [row("bedding", 0, 1), row("mats", 0, 1), row("travel", 1, 1)]
        );
        assert_eq!(listed(&db, WHOLE_SHOP).await, ["p1"]);
        assert_eq!(shop(&db).await, 1);

        // In a category and its parent: one product on the parent's page.
        product(&db, "p2", "published", &["bedding", "mats"]).await;
        file(&db, "p2", None, Some((true, &["bedding", "mats"]))).await;
        assert_eq!(
            counts(&db).await,
            [row("bedding", 1, 2), row("mats", 1, 2), row("travel", 1, 1)]
        );
        assert_eq!(listed(&db, "bedding").await, ["p1", "p2"]);

        // A draft counts nowhere until it is published.
        product(&db, "p3", "draft", &["toys"]).await;
        file(&db, "p3", None, Some((false, &["toys"]))).await;
        assert_eq!(listed(&db, "toys").await, Vec::<String>::new());
        assert_eq!(listed(&db, WHOLE_SHOP).await, ["p1", "p2"]);
        product(&db, "p3", "published", &["toys"]).await;
        file(&db, "p3", Some((false, &["toys"])), Some((true, &["toys"]))).await;
        assert_eq!(listed(&db, "toys").await, ["p3"]);
        assert_eq!(shop(&db).await, 3);

        // Filed nowhere: the whole shop's page lists it all the same.
        product(&db, "p7", "published", &[]).await;
        file(&db, "p7", None, Some((true, &[]))).await;
        assert_eq!(listed(&db, WHOLE_SHOP).await, ["p1", "p2", "p3", "p7"]);

        // Under an archived category: its own page only, nothing climbs.
        product(&db, "p4", "published", &["old"]).await;
        file(&db, "p4", None, Some((true, &["old"]))).await;
        // Under a live category below an archived one: the climb stops at
        // the archived one.
        product(&db, "p5", "published", &["vintage"]).await;
        file(&db, "p5", None, Some((true, &["vintage"]))).await;
        assert_eq!(
            counts(&db).await,
            [
                row("bedding", 1, 2),
                row("mats", 1, 2),
                row("old", 1, 1),
                row("toys", 1, 1),
                row("travel", 1, 1),
                row("vintage", 1, 1),
            ]
        );

        // A category the copy does not know yet is passed over.
        product(&db, "p6", "published", &["toys", "unknown"]).await;
        file(&db, "p6", None, Some((true, &["toys", "unknown"]))).await;
        assert_eq!(listed(&db, "toys").await, ["p3", "p6"]);

        // Unpublished: off every page, out of every count.
        product(&db, "p1", "draft", &["travel"]).await;
        file(
            &db,
            "p1",
            Some((true, &["travel"])),
            Some((false, &["travel"])),
        )
        .await;
        assert_eq!(listed(&db, "bedding").await, ["p2"]);
        assert_eq!(listed(&db, "travel").await, Vec::<String>::new());
        assert!(!listed(&db, WHOLE_SHOP).await.contains(&"p1".to_owned()));

        // Moved from one branch to another.
        product(&db, "p2", "published", &["toys"]).await;
        file(
            &db,
            "p2",
            Some((true, &["bedding", "mats"])),
            Some((true, &["toys"])),
        )
        .await;
        assert_eq!(listed(&db, "bedding").await, Vec::<String>::new());
        assert_eq!(listed(&db, "toys").await, ["p2", "p3", "p6"]);

        // Deleted: its memberships are gone with it.
        db.execute(
            "DELETE FROM storefront_product_categories WHERE product_id = 'p5'",
            (),
        )
        .await
        .unwrap();
        db.execute("DELETE FROM storefront_products WHERE id = 'p5'", ())
            .await
            .unwrap();
        file(&db, "p5", Some((true, &["vintage"])), None).await;
        assert_eq!(counts(&db).await, [row("old", 1, 1), row("toys", 3, 3)]);
        assert_eq!(
            listed(&db, WHOLE_SHOP).await,
            ["p2", "p3", "p4", "p6", "p7"]
        );
        assert_eq!(shop(&db).await, 5);

        // Filed again with nothing changed: nothing moves.
        file(&db, "p3", Some((true, &["toys"])), Some((true, &["toys"]))).await;
        assert_eq!(counts(&db).await, [row("old", 1, 1), row("toys", 3, 3)]);
        assert_eq!(shop(&db).await, 5);
    }

    #[tokio::test]
    async fn each_page_counts_the_values_its_products_take() {
        let db = tree().await;
        let colours = |values: &'static [&'static str]| -> Vec<(&'static str, &'static str)> {
            values.iter().map(|value| ("Couleur", *value)).collect()
        };
        let rose_blue = colours(&["Rose", "Bleu"]);
        let rose_grey = colours(&["Rose", "Gris"]);
        let rose = colours(&["Rose"]);

        // Two levels down: counted on its page, its ancestors' and the whole
        // shop's; a draft counts nowhere.
        product(&db, "p1", "published", &["travel"]).await;
        file_with(
            &db,
            "p1",
            (false, &[], &[]),
            (true, &["travel"], &rose_blue),
        )
        .await;
        for page in ["travel", "mats", "bedding", WHOLE_SHOP] {
            assert_eq!(facets(&db, page).await, ["bleu: 1", "rose: 1"], "{page}");
        }
        product(&db, "p3", "draft", &["toys"]).await;
        file_with(&db, "p3", (false, &[], &[]), (false, &["toys"], &rose)).await;
        assert!(facets(&db, "toys").await.is_empty());

        // A second product with one of the values.
        product(&db, "p2", "published", &["toys"]).await;
        file_with(&db, "p2", (false, &[], &[]), (true, &["toys"], &rose)).await;
        assert_eq!(facets(&db, "toys").await, ["rose: 1"]);
        assert_eq!(facets(&db, WHOLE_SHOP).await, ["bleu: 1", "rose: 2"]);

        // A value traded for another: the pages that go on listing it move.
        file_with(
            &db,
            "p1",
            (true, &["travel"], &rose_blue),
            (true, &["travel"], &rose_grey),
        )
        .await;
        assert_eq!(facets(&db, "mats").await, ["gris: 1", "rose: 1"]);
        assert_eq!(facets(&db, WHOLE_SHOP).await, ["gris: 1", "rose: 2"]);

        // Moved to another branch: its values go with it.
        product(&db, "p2", "published", &["mats"]).await;
        file_with(
            &db,
            "p2",
            (true, &["toys"], &rose),
            (true, &["mats"], &rose),
        )
        .await;
        assert!(facets(&db, "toys").await.is_empty());
        assert_eq!(facets(&db, "mats").await, ["gris: 1", "rose: 2"]);
        assert_eq!(facets(&db, "travel").await, ["gris: 1", "rose: 1"]);

        // Unpublished: its values leave every page.
        product(&db, "p1", "draft", &["travel"]).await;
        file_with(
            &db,
            "p1",
            (true, &["travel"], &rose_grey),
            (false, &["travel"], &rose_grey),
        )
        .await;
        assert!(facets(&db, "travel").await.is_empty());
        assert_eq!(facets(&db, WHOLE_SHOP).await, ["rose: 1"]);

        // A category moved in the tree: the full recount moves them too.
        db.write(&(), |tx, ()| {
            Box::pin(async move {
                execute(
                    tx,
                    "UPDATE storefront_categories SET parent_id = 'toys' WHERE id = 'mats'",
                    (),
                )
                .await?;
                assert!(refresh_category_counts(tx).await? > 0);
                assert_eq!(refresh_category_counts(tx).await?, 0);
                Ok(())
            })
        })
        .await
        .unwrap();
        assert!(facets(&db, "bedding").await.is_empty());
        assert_eq!(facets(&db, "toys").await, ["rose: 1"]);
    }

    /// What filing a product costs the first time it is listed, with none,
    /// 6 or 24 option values to count on its four pages: what copying a
    /// large shop pays per product. Run by hand:
    /// `cargo test -p timada-storefront --lib filing_cost -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "times the filing of 2,000 products; run by hand with --ignored --nocapture"]
    async fn filing_cost() {
        const PRODUCTS: usize = 2_000;
        for values in [0usize, 6, 24] {
            let db = tree().await;
            let options: Vec<OptionRow> = (0..values)
                .map(|n| OptionRow {
                    name_key: if n % 2 == 0 { "couleur" } else { "taille" }.to_owned(),
                    value_key: format!("v{n}"),
                    name: "Couleur".to_owned(),
                    value: format!("V{n}"),
                })
                .collect();
            for n in 0..PRODUCTS {
                product(&db, &format!("p{n:05}"), "published", &["travel"]).await;
            }
            let started = std::time::Instant::now();
            for n in 0..PRODUCTS {
                let env = (format!("p{n:05}"), &options);
                db.write(&env, |tx, (id, options)| {
                    Box::pin(async move {
                        file_product(
                            tx,
                            id,
                            &Filing::default(),
                            &Filing {
                                counted: true,
                                categories: vec!["travel"],
                                options,
                            },
                        )
                        .await
                    })
                })
                .await
                .unwrap();
            }
            let each = started.elapsed() / PRODUCTS as u32;
            tracing::info!(target: "probe", values, ?each, "filed");
            println!("  {values:>2} option values: {each:?} per product");
        }
    }

    /// A product's rows are found through the index on the product: named,
    /// since Turso left to choose read a page's every row for one of them.
    #[tokio::test]
    async fn a_products_rows_are_read_through_its_own_index() {
        let db = tree().await;
        for (statement, params) in [
            (DELETE_LISTING, vec!["toys", "p1"]),
            (
                "SELECT category_id FROM storefront_category_products
                    INDEXED BY storefront_category_products_product
                 WHERE product_id = ?1",
                vec!["p1"],
            ),
            (
                "UPDATE storefront_category_products SET review_count = 1 WHERE product_id = ?1",
                vec!["p1"],
            ),
        ] {
            let plan: Vec<(i64, i64, i64, String)> = db
                .fetch_all(&format!("EXPLAIN QUERY PLAN {statement}"), params)
                .await
                .unwrap();
            assert!(
                plan.iter().any(|(_, _, _, step)| step
                    .contains("USING COVERING INDEX storefront_category_products_product")
                    || step.contains("USING INDEX storefront_category_products_product")),
                "{statement}: {plan:?}"
            );
        }
    }

    /// A count that moves while the thing stays counted and in stock
    /// changes its own number on the product's row, nothing else (#472).
    #[tokio::test]
    async fn a_count_that_moves_changes_its_own_number_alone() {
        let db = db().await;
        product(&db, "tunnel", "published", &[]).await;
        db.execute(
            "UPDATE storefront_products SET stock_json = '{\"rose\":7,\"blue\":3}'",
            (),
        )
        .await
        .unwrap();
        for (variant, on_hand) in [("rose", 7), ("blue", 3), ("hidden", 9)] {
            db.execute(
                "INSERT INTO storefront_stock (product_id, variant_id, tracked, on_hand)
                 VALUES ('tunnel', ?1, 1, ?2)",
                (variant, on_hand),
            )
            .await
            .unwrap();
        }
        let stock = |variant: &str, on_hand| StockState {
            product_id: "tunnel".to_owned(),
            variant_id: Some(variant.to_owned()),
            tracked: true,
            on_hand,
            ..Default::default()
        };
        recount_stock(&db, &stock("rose", 6)).await.unwrap();
        // One the product does not sell keeps out of what the row counts.
        recount_stock(&db, &stock("hidden", 8)).await.unwrap();

        let (json,): (String,) = db
            .fetch_one(
                "SELECT stock_json FROM storefront_products WHERE id = 'tunnel'",
                (),
            )
            .await
            .unwrap();
        let counted: std::collections::BTreeMap<String, u32> = serde_json::from_str(&json).unwrap();
        assert_eq!(
            counted,
            [("blue".to_owned(), 3), ("rose".to_owned(), 6)].into()
        );
        let rows: Vec<(String, i64)> = db
            .fetch_all(
                "SELECT variant_id, on_hand FROM storefront_stock ORDER BY variant_id",
                (),
            )
            .await
            .unwrap();
        assert_eq!(
            rows,
            [
                ("blue".to_owned(), 3),
                ("hidden".to_owned(), 8),
                ("rose".to_owned(), 6)
            ]
        );
    }

    #[tokio::test]
    async fn a_recount_writes_only_what_differs() {
        let db = tree().await;
        product(&db, "p1", "published", &["travel"]).await;
        product(&db, "p2", "published", &["toys"]).await;
        db.write(&(), |tx, ()| {
            Box::pin(async move {
                // Four category pages list a product: three up the bedding
                // branch, one for the toy; plus the counts of those four,
                // and both products on the whole shop's page, with its count.
                assert_eq!(refresh_category_counts(tx).await?, 11);
                assert_eq!(refresh_category_counts(tx).await?, 0);
                // Mats moves under Toys: the bedding page loses the mat, the
                // toys page gains it.
                execute(
                    tx,
                    "UPDATE storefront_categories SET parent_id = 'toys' WHERE id = 'mats'",
                    (),
                )
                .await?;
                assert_eq!(refresh_category_counts(tx).await?, 4);
                Ok(())
            })
        })
        .await
        .unwrap();
        assert_eq!(listed(&db, "bedding").await, Vec::<String>::new());
        assert_eq!(listed(&db, "toys").await, ["p1", "p2"]);
        assert_eq!(
            counts(&db).await,
            [row("mats", 0, 1), row("toys", 1, 2), row("travel", 1, 1)]
        );
    }

    /// Writes the facts of a product's table on its row, as the
    /// subscription does.
    async fn facts(db: &Db, id: &str, facts: &[(&str, &str)]) {
        let facts: Vec<crate::Attribute> = facts
            .iter()
            .map(|(name, value)| crate::Attribute {
                name: (*name).to_owned(),
                value: (*value).to_owned(),
            })
            .collect();
        db.execute(
            "UPDATE storefront_products SET attributes_json = ?2 WHERE id = ?1",
            (id, serde_json::to_string(&facts).unwrap()),
        )
        .await
        .unwrap();
    }

    /// Sets the shop's filters and files the products again, then checks a
    /// full recount has nothing left to write.
    async fn filter_by(db: &Db, names: &[&str]) {
        db.execute(
            "INSERT INTO storefront_listing_filters (id, names_json) VALUES (1, ?1)
             ON CONFLICT (id) DO UPDATE SET names_json = excluded.names_json",
            (serde_json::to_string(names).unwrap(),),
        )
        .await
        .unwrap();
        refile_facts(db).await.unwrap();
        db.write(&(), |tx, ()| {
            Box::pin(async move {
                assert_eq!(
                    refresh_category_counts(tx).await?,
                    0,
                    "the pass left the counts short of a full recount"
                );
                Ok(())
            })
        })
        .await
        .unwrap();
    }

    #[test]
    fn a_fact_is_a_row_when_the_shop_filters_by_its_name() {
        let fact = |name: &str, value: &str| crate::Attribute {
            name: name.to_owned(),
            value: value.to_owned(),
        };
        let options = [crate::ProductOption {
            id: "o1".to_owned(),
            name: "Couleur".to_owned(),
            values: vec!["Rose".to_owned()],
            label: None,
            value_labels: Default::default(),
            kind: None,
        }];
        let attributes = [
            fact("Matière", "Coton bio"),
            fact("Poids", "2 kg"),
            fact("couleur", "rose"),
            fact("COULEUR", "Bleu"),
            fact("Entretien", &"x".repeat(MAX_FACT_VALUE_LEN + 1)),
            fact("Marque", " "),
        ];
        let filters =
            filter_keys_of(Some(r#"["Couleur","matiere","Entretien","Marque"]"#)).unwrap();
        let pairs = |rows: Vec<OptionRow>| -> Vec<String> {
            rows.into_iter()
                .map(|row| format!("{}={}", row.name_key, row.value_key))
                .collect()
        };
        // The option's value stands, the fact of the same name adds its own;
        // the weight is not on the list, the care note is a sentence.
        assert_eq!(
            pairs(facet_rows(&options, &attributes, &filters)),
            ["couleur=rose", "matiere=coton-bio", "couleur=bleu"]
        );
        // A shop that never chose filters by no fact.
        assert_eq!(
            pairs(facet_rows(
                &options,
                &attributes,
                &filter_keys_of(None).unwrap()
            )),
            ["couleur=rose"]
        );
    }

    #[tokio::test]
    async fn a_list_that_changes_files_the_facts_it_names_and_drops_the_others() {
        let db = tree().await;
        let rose: &[(&str, &str)] = &[("Couleur", "Rose")];
        product(&db, "p1", "published", &["travel"]).await;
        file_with(&db, "p1", (false, &[], &[]), (true, &["travel"], rose)).await;
        // The option its row shows, which the pass reads the rows from.
        db.execute(
            "UPDATE storefront_products SET options_json = ?1 WHERE id = 'p1'",
            (r#"[{"id":"o1","name":"Couleur","values":["Rose"]}]"#,),
        )
        .await
        .unwrap();
        facts(&db, "p1", &[("Matière", "Coton"), ("Poids", "2 kg")]).await;
        product(&db, "p2", "published", &["toys"]).await;
        file(&db, "p2", None, Some((true, &["toys"]))).await;
        facts(&db, "p2", &[("matière", "coton"), ("Couleur", "Bleu")]).await;
        product(&db, "p3", "draft", &["toys"]).await;
        file(&db, "p3", None, Some((false, &["toys"]))).await;
        facts(&db, "p3", &[("Matière", "Lin")]).await;

        // Never set: the options alone.
        refile_facts(&db).await.unwrap();
        assert_eq!(facets(&db, WHOLE_SHOP).await, ["rose: 1"]);

        // A fact on one product and an option on another are one filter;
        // a draft's fact is counted nowhere.
        filter_by(&db, &["Matière", "Couleur"]).await;
        assert_eq!(
            facets(&db, WHOLE_SHOP).await,
            ["bleu: 1", "rose: 1", "coton: 2"]
        );
        assert_eq!(facets(&db, "toys").await, ["bleu: 1", "coton: 1"]);
        assert_eq!(facets(&db, "bedding").await, ["rose: 1", "coton: 1"]);
        // Again, or in another order: nothing moves.
        filter_by(&db, &["Couleur", "Matière"]).await;
        assert_eq!(
            facets(&db, WHOLE_SHOP).await,
            ["bleu: 1", "rose: 1", "coton: 2"]
        );

        // A name taken off the list: its facts leave, an option stays.
        filter_by(&db, &["Couleur"]).await;
        assert_eq!(facets(&db, WHOLE_SHOP).await, ["bleu: 1", "rose: 1"]);
        filter_by(&db, &[]).await;
        assert_eq!(facets(&db, WHOLE_SHOP).await, ["rose: 1"]);
        assert!(facets(&db, "toys").await.is_empty());
    }

    #[tokio::test]
    async fn the_pass_walks_a_copy_larger_than_one_transaction() {
        let db = tree().await;
        let many = REFILE_BATCH * 2 + 1;
        for n in 0..many {
            let id = format!("p{n:04}");
            product(&db, &id, "published", &["toys"]).await;
            facts(
                &db,
                &id,
                &[("Matière", if n % 2 == 0 { "Coton" } else { "Lin" })],
            )
            .await;
        }
        db.write(&(), |tx, ()| {
            Box::pin(async move {
                refresh_category_counts(tx).await?;
                Ok(())
            })
        })
        .await
        .unwrap();
        filter_by(&db, &["Matière"]).await;
        assert_eq!(
            facets(&db, "toys").await,
            [
                format!("coton: {}", REFILE_BATCH + 1),
                format!("lin: {REFILE_BATCH}")
            ]
        );
        // Both statements of a pass read their own range, not the table.
        for (statement, params) in [
            (
                "SELECT id, status = 'published', options_json, attributes_json
                 FROM storefront_products WHERE id > ?1 ORDER BY id LIMIT 200",
                vec!["p0100"],
            ),
            (REFILE_ROWS, vec!["p0100", "p0300"]),
        ] {
            let plan: Vec<(i64, i64, i64, String)> = db
                .fetch_all(&format!("EXPLAIN QUERY PLAN {statement}"), params)
                .await
                .unwrap();
            assert!(
                plan.iter().all(|(_, _, _, step)| !step.contains("SCAN")),
                "{statement}: {plan:?}"
            );
        }
    }

    #[test]
    fn the_rows_reflect_a_stream_up_to_the_version_written() {
        let reflected = Reflected::default();
        assert!(!reflected.covers_at("Product/p1", 1));
        reflected.note_at("Product/p1".to_owned(), 7);
        assert!(reflected.covers_at("Product/p1", 1));
        assert!(reflected.covers_at("Product/p1", 7));
        assert!(!reflected.covers_at("Product/p1", 8), "a later event loads");
        assert!(
            !reflected.covers_at("Stock/p1", 1),
            "another stream of the same id is another stream"
        );
        let mut event = evento::Event {
            aggregate_type: "Product".to_owned(),
            aggregate_id: "p1".to_owned(),
            version: 3,
            ..Default::default()
        };
        assert!(reflected.covers(&event));
        event.version = 9;
        assert!(!reflected.covers(&event));
        reflected.note(&event, 9);
        assert!(reflected.covers(&event));
    }
}
