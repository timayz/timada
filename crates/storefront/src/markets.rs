//! The countries the shop prices apart, as the merchant opened them in the
//! back office (`timada-catalog`), and what each product costs there. The
//! catalog subscription copies both: `storefront_markets` is the list,
//! `storefront_country_prices` a row a product and a country.
//!
//! A request is priced for the country its visitor chose
//! ([`shopper_country`](crate::browser::shopper_country)): when the shop
//! prices that country apart ([`priced_for`]), the library's readers show
//! its prices in its currency, and the cart is quoted in them. Any other
//! visitor reads the shop's own prices.
//!
//! A listing narrowed by a price band, or sorted by price, goes by the
//! country's prices too: `storefront_country_listings` keeps, for each
//! market and each row of a page (`storefront_category_products`), what the
//! product costs there ([`list_in_countries`]).

use evento::{Executor, metadata::RawEvent, subscription::Context};
use timada_catalog::aggregator::market::{CountryPrice, Markets};
use timada_catalog::{CountryAmount, country_price_reading, markets_reading};
use timada_core::db::{Connection, Db, execute, fetch_all, fetch_optional};
use topcoat_core::context::Cx;
use topcoat_core::error::{Error, Result};

use crate::context::store;
use crate::query::{Product, Variant};
use crate::read_model::Reflected;

/// A country the shop prices apart, and what its shoppers pay in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ShopMarket {
    /// Two letters, upper case.
    pub country: String,
    pub currency: String,
}

/// The countries the shop prices apart, in the order it opened them.
pub async fn published_markets(db: &Db) -> anyhow::Result<Vec<ShopMarket>> {
    let row: Option<(String,)> = db
        .fetch_optional("SELECT markets_json FROM storefront_markets", ())
        .await?;
    Ok(row
        .and_then(|(markets,)| serde_json::from_str(&markets).ok())
        .unwrap_or_default())
}

/// The countries the shop prices apart; see [`published_markets`].
pub async fn shop_markets(cx: &Cx) -> Result<Vec<ShopMarket>> {
    published_markets(store(cx).db())
        .await
        .map_err(Error::from_anyhow)
}

/// The market this request is priced for: the one of the country its
/// visitor chose, when the shop prices that country apart.
pub async fn priced_for(cx: &Cx) -> Result<Option<ShopMarket>> {
    let Some(country) = crate::browser::shopper_country(cx) else {
        return Ok(None);
    };
    Ok(shop_markets(cx)
        .await?
        .into_iter()
        .find(|market| market.country == country))
}

/// The currency the shop's own prices are in: the one a published
/// product of it carries; `None` while nothing priced is on sale. A shop
/// prices its catalogue in one currency, and the copy holds no word of it
/// but the products' own: the first one found says it, so a page pays one
/// row for it, not a pass over the catalogue.
pub async fn published_currency(db: &Db) -> anyhow::Result<Option<String>> {
    let row: Option<(String,)> = db
        .fetch_optional(
            "SELECT currency FROM storefront_products
             WHERE status = 'published' AND currency IS NOT NULL LIMIT 1",
            (),
        )
        .await?;
    Ok(row.map(|(currency,)| currency))
}

/// The currency a listing of this request is priced in: the market's when
/// its visitor's country is priced apart ([`priced_for`]), else the shop's
/// own ([`published_currency`]). What a host words a price band in.
pub async fn listing_currency(cx: &Cx) -> Result<Option<String>> {
    if let Some(market) = priced_for(cx).await? {
        return Ok(Some(market.currency));
    }
    published_currency(store(cx).db())
        .await
        .map_err(Error::from_anyhow)
}

/// What a product costs in a country: the amount of each thing it sells
/// there, in `currency`; `None` while nothing was copied for it.
pub async fn published_country_prices(
    db: &Db,
    product_id: &str,
    country: &str,
) -> anyhow::Result<Option<(String, Vec<CountryAmount>)>> {
    let row: Option<(String, String)> = db
        .fetch_optional(
            "SELECT currency, amounts_json FROM storefront_country_prices
             WHERE product_id = ?1 AND country = ?2",
            (product_id, country),
        )
        .await?;
    Ok(row
        .map(|(currency, amounts)| (currency, serde_json::from_str(&amounts).unwrap_or_default())))
}

/// Prices a product as `market` buys it. A thing with no price there is
/// not on sale there: a combination goes, and a product left with nothing
/// to buy shows no price, in no currency, rather than the shop's own in a
/// country that pays in another.
pub fn price_product(product: &mut Product, market: &ShopMarket, amounts: &[CountryAmount]) {
    let amount = |variant_id: Option<&str>| {
        amounts
            .iter()
            .find(|amount| amount.variant_id.as_deref() == variant_id)
    };
    let cents = |cents: u64| i64::try_from(cents).unwrap_or(i64::MAX);
    product.currency = Some(market.currency.clone());
    if product.variants.is_empty() {
        let theirs = amount(None);
        product.amount_cents = theirs.map(|amount| cents(amount.amount_cents));
        product.compare_at_cents = theirs.and_then(|amount| amount.compare_at_cents).map(cents);
        product.min_amount_cents = product.amount_cents;
        product.max_amount_cents = product.amount_cents;
        return;
    }
    product.variants.retain_mut(|variant| {
        let Some(theirs) = amount(Some(&variant.id)) else {
            return false;
        };
        variant.amount_cents = cents(theirs.amount_cents);
        variant.currency = market.currency.clone();
        variant.compare_at_cents = theirs.compare_at_cents.map(cents);
        true
    });
    product.amount_cents = None;
    product.compare_at_cents = None;
    product.min_amount_cents = product.variants.iter().map(|v| v.amount_cents).min();
    product.max_amount_cents = product.variants.iter().map(|v| v.amount_cents).max();
}

/// Prices each product as `market` buys it, each through the primary key: a
/// page of a listing at most.
pub(crate) async fn products_for(
    db: &Db,
    market: &ShopMarket,
    products: &mut [Product],
) -> anyhow::Result<()> {
    for product in products.iter_mut() {
        let amounts = match published_country_prices(db, &product.id, &market.country).await? {
            Some((currency, amounts)) if currency == market.currency => amounts,
            _ => Vec::new(),
        };
        price_product(product, market, &amounts);
    }
    Ok(())
}

/// The least and the most a product costs in a country, given the
/// `amounts` it has there and the ids of its combinations (`variants`, none
/// for a product sold as is): the range [`price_product`] leaves it with.
/// None when nothing of it is on sale there.
pub fn country_range<'a>(
    variants: impl IntoIterator<Item = &'a str>,
    amounts: &[CountryAmount],
) -> Option<(i64, i64)> {
    let cents = |amount: &CountryAmount| i64::try_from(amount.amount_cents).unwrap_or(i64::MAX);
    let of = |variant_id: Option<&str>| {
        amounts
            .iter()
            .find(|amount| amount.variant_id.as_deref() == variant_id)
            .map(cents)
    };
    let mut variants = variants.into_iter().peekable();
    if variants.peek().is_none() {
        return of(None).map(|cents| (cents, cents));
    }
    variants
        .filter_map(|id| of(Some(id)))
        .fold(None, |range, cents| {
            Some(match range {
                Some((min, max)) => (cents.min(min), cents.max(max)),
                None => (cents, cents),
            })
        })
}

/// The shop's markets, read on the connection of a write.
async fn markets_on(conn: &Connection) -> anyhow::Result<Vec<ShopMarket>> {
    let row: Option<(String,)> =
        fetch_optional(conn, "SELECT markets_json FROM storefront_markets", ()).await?;
    Ok(row
        .and_then(|(markets,)| serde_json::from_str(&markets).ok())
        .unwrap_or_default())
}

/// Writes what a product costs in each of the shop's markets on every page
/// that lists it: see [`list_product`]. Called when the pages listing it,
/// its combinations or its prices in a country change.
pub(crate) async fn list_in_countries(conn: &Connection, product_id: &str) -> anyhow::Result<()> {
    let markets = markets_on(conn).await?;
    list_product(conn, product_id, &markets).await
}

/// Makes the product's rows of `storefront_country_listings` what its pages
/// and its prices call for: one a market of `markets` and a page listing
/// it, with the range it costs there ([`country_range`]), none while it has
/// no price in the market's currency there. Rows of a country that is no
/// market any more go.
async fn list_product(
    conn: &Connection,
    product_id: &str,
    markets: &[ShopMarket],
) -> anyhow::Result<()> {
    execute(
        conn,
        "DELETE FROM storefront_country_listings
            INDEXED BY storefront_country_listings_product
         WHERE product_id = ?1",
        (product_id,),
    )
    .await?;
    if markets.is_empty() {
        return Ok(());
    }
    let pages: Vec<(String,)> = fetch_all(
        conn,
        "SELECT category_id FROM storefront_category_products
            INDEXED BY storefront_category_products_product
         WHERE product_id = ?1",
        (product_id,),
    )
    .await?;
    if pages.is_empty() {
        return Ok(());
    }
    let variants: Option<(String,)> = fetch_optional(
        conn,
        "SELECT variants_json FROM storefront_products WHERE id = ?1",
        (product_id,),
    )
    .await?;
    let variants: Vec<Variant> = variants
        .and_then(|(variants,)| serde_json::from_str(&variants).ok())
        .unwrap_or_default();
    let prices: Vec<(String, String, String)> = fetch_all(
        conn,
        "SELECT country, currency, amounts_json FROM storefront_country_prices
         WHERE product_id = ?1",
        (product_id,),
    )
    .await?;
    for market in markets {
        let range = prices
            .iter()
            .find(|(country, currency, _)| {
                *country == market.country && *currency == market.currency
            })
            .and_then(|(_, _, amounts)| {
                let amounts: Vec<CountryAmount> = serde_json::from_str(amounts).ok()?;
                country_range(variants.iter().map(|variant| variant.id.as_str()), &amounts)
            });
        for (category_id,) in &pages {
            execute(
                conn,
                "INSERT INTO storefront_country_listings
                    (country, category_id, product_id, min_amount_cents, max_amount_cents)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                (
                    market.country.as_str(),
                    category_id.as_str(),
                    product_id,
                    range.map(|(min, _)| min),
                    range.map(|(_, max)| max),
                ),
            )
            .await?;
        }
    }
    Ok(())
}

/// How many products [`list_every_product`] writes in one transaction.
const LIST_BATCH: i64 = 200;

/// Writes every product's rows for `markets`, after the list changed: a
/// country opened gains its rows, one closed loses them. The copy is walked
/// in id order, [`LIST_BATCH`] products a transaction, as a change of the
/// shop's filters walks it.
async fn list_every_product(db: &Db, markets: &[ShopMarket]) -> anyhow::Result<()> {
    let mut after = String::new();
    while let Some(last) = db
        .write(&(after.as_str(), markets), |tx, (after, markets)| {
            Box::pin(async move {
                let products: Vec<(String,)> = fetch_all(
                    tx,
                    "SELECT id FROM storefront_products WHERE id > ?1 ORDER BY id LIMIT ?2",
                    (*after, LIST_BATCH),
                )
                .await?;
                for (id,) in &products {
                    list_product(tx, id, markets).await?;
                }
                Ok(products.into_iter().next_back().map(|(id,)| id))
            })
        })
        .await?
    {
        after = last;
    }
    Ok(())
}

/// Lists every product for the shop's markets when the copy has markets
/// and no row for any of them: a copy made before these rows were kept.
/// Run when the store connects; it costs two reads once the rows are there.
pub(crate) async fn list_where_never_listed(db: &Db) -> anyhow::Result<()> {
    let markets = published_markets(db).await?;
    if markets.is_empty() {
        return Ok(());
    }
    let listed: Option<(i64,)> = db
        .fetch_optional("SELECT 1 FROM storefront_country_listings LIMIT 1", ())
        .await?;
    if listed.is_some() {
        return Ok(());
    }
    list_every_product(db, &markets).await
}

/// Copies the shop's markets as they stand. When a country joins or leaves
/// them, or changes currency, every product is listed again first
/// ([`list_every_product`]): the list is written last, so a pass cut short
/// is run again when the event comes back.
#[evento::subscription_all]
pub(crate) async fn on_markets_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Markets>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = markets_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let markets: Vec<ShopMarket> = state
        .markets
        .iter()
        .map(|market| ShopMarket {
            country: market.country.clone(),
            currency: market.currency.clone(),
        })
        .collect();
    if published_markets(&db).await? != markets {
        list_every_product(&db, &markets).await?;
    }
    db.execute(
        "INSERT INTO storefront_markets (id, markets_json) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET markets_json = excluded.markets_json",
        (serde_json::to_string(&markets)?,),
    )
    .await?;
    Ok(())
}

/// Copies what a product costs in a country as its stream has it, and
/// writes it on the pages that list the product.
#[evento::subscription_all]
pub(crate) async fn on_country_price_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<CountryPrice>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(state) = country_price_reading()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let amounts = serde_json::to_string(&state.amounts())?;
    db.write(&(&state, amounts.as_str()), |tx, (state, amounts)| {
        Box::pin(async move {
            execute(
                tx,
                "INSERT INTO storefront_country_prices
                    (product_id, country, currency, amounts_json)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (product_id, country) DO UPDATE SET
                    currency = excluded.currency, amounts_json = excluded.amounts_json",
                (
                    state.product_id.as_str(),
                    state.country.as_str(),
                    state.currency.as_str(),
                    *amounts,
                ),
            )
            .await?;
            list_in_countries(tx, &state.product_id).await
        })
    })
    .await?;
    reflected.note(&event, state.aggregate_version);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::query::Variant;

    fn product(variants: Vec<Variant>) -> Product {
        let sold_as_is = variants.is_empty();
        Product {
            id: "01MUG".into(),
            slug: "mug".into(),
            name: "Mug".into(),
            description: String::new(),
            amount_cents: sold_as_is.then_some(4990),
            currency: Some("EUR".into()),
            updated_at: 1,
            images: Vec::new(),
            options: Vec::new(),
            min_amount_cents: Some(if sold_as_is { 4990 } else { 1990 }),
            max_amount_cents: Some(if sold_as_is { 4990 } else { 2490 }),
            variants,
            attributes: Vec::new(),
            review_count: 0,
            rating_x100: 0,
            stock: BTreeMap::new(),
            in_stock: true,
            delivery_days: None,
            brand: None,
            gtin: None,
            mpn: None,
            compare_at_cents: sold_as_is.then_some(5990),
            categories: Vec::new(),
        }
    }

    fn variant(id: &str, amount_cents: i64) -> Variant {
        Variant {
            id: id.into(),
            selections: Vec::new(),
            sku: None,
            amount_cents,
            currency: "EUR".into(),
            image_id: None,
            gtin: None,
            mpn: None,
            compare_at_cents: None,
        }
    }

    fn amount(
        variant_id: Option<&str>,
        amount_cents: u64,
        compare_at: Option<u64>,
    ) -> CountryAmount {
        CountryAmount {
            variant_id: variant_id.map(str::to_owned),
            amount_cents,
            compare_at_cents: compare_at,
        }
    }

    fn pounds() -> ShopMarket {
        ShopMarket {
            country: "GB".into(),
            currency: "GBP".into(),
        }
    }

    #[test]
    fn a_countrys_range_is_the_one_the_product_is_shown_with() {
        let cases: [(Vec<Variant>, Vec<CountryAmount>); 5] = [
            (Vec::new(), vec![amount(None, 4390, None)]),
            (Vec::new(), Vec::new()),
            // A combination's price counts for nothing on a product sold
            // as is, nor the product's own on one sold in combinations.
            (Vec::new(), vec![amount(Some("gone"), 990, None)]),
            (
                vec![variant("beige", 1990), variant("blue", 2490)],
                vec![
                    amount(None, 100, None),
                    amount(Some("beige"), 1790, None),
                    amount(Some("blue"), 2190, None),
                    amount(Some("gone"), 9990, None),
                ],
            ),
            (
                vec![variant("beige", 1990), variant("blue", 2490)],
                vec![amount(None, 100, None)],
            ),
        ];
        for (variants, amounts) in cases {
            let range = country_range(variants.iter().map(|v| v.id.as_str()), &amounts);
            let mut shown = product(variants);
            price_product(&mut shown, &pounds(), &amounts);
            assert_eq!(
                range,
                shown.price_range().map(|r| (r.min_cents, r.max_cents)),
                "{amounts:?}"
            );
        }
        assert_eq!(
            country_range(
                ["beige", "blue"],
                &[
                    amount(Some("beige"), 1790, None),
                    amount(Some("blue"), 2190, None)
                ]
            ),
            Some((1790, 2190))
        );
    }

    #[tokio::test]
    async fn the_shops_own_currency_is_the_one_its_published_products_carry() {
        let db = copy().await;
        // Nothing priced yet.
        assert_eq!(published_currency(&db).await.unwrap(), None);
        db.execute("UPDATE storefront_products SET currency = 'CHF'", ())
            .await
            .unwrap();
        assert_eq!(
            published_currency(&db).await.unwrap().as_deref(),
            Some("CHF")
        );
        // A draft left in another currency does not speak for the shop.
        db.execute(
            "UPDATE storefront_products SET currency = 'EUR', status = 'draft' WHERE id = 'mug'",
            (),
        )
        .await
        .unwrap();
        assert_eq!(
            published_currency(&db).await.unwrap().as_deref(),
            Some("CHF")
        );
    }

    /// A copy with two published products on the whole shop's page, the mat
    /// (two combinations) on the page of `rugs` too.
    async fn copy() -> Db {
        let db = Db::from(
            timada_core::db::Turso::in_memory_concurrent()
                .await
                .unwrap(),
        );
        crate::migrations::migrate(&db).await.unwrap();
        let variants =
            serde_json::to_string(&[variant("beige", 1990), variant("blue", 2490)]).unwrap();
        for (id, variants, pages) in [
            ("mat", variants.as_str(), &["", "rugs"][..]),
            ("mug", "[]", &[""][..]),
        ] {
            db.execute(
                "INSERT INTO storefront_products (id, slug, name, description, status,
                    updated_at, images_json, options_json, variants_json, attributes_json,
                    slug_search, name_search)
                 VALUES (?1, ?1, ?1, '', 'published', 1, '[]', '[]', ?2, '[]', ?1, ?1)",
                (id, variants),
            )
            .await
            .unwrap();
            for page in pages {
                db.execute(
                    "INSERT INTO storefront_category_products (category_id, product_id,
                        updated_at, review_count, rating_x100)
                     VALUES (?1, ?2, 1, 0, 0)",
                    (*page, id),
                )
                .await
                .unwrap();
            }
        }
        db
    }

    async fn costs(
        db: &Db,
        product_id: &str,
        country: &str,
        currency: &str,
        amounts: &[CountryAmount],
    ) {
        db.execute(
            "INSERT INTO storefront_country_prices (product_id, country, currency, amounts_json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (product_id, country) DO UPDATE SET
                currency = excluded.currency, amounts_json = excluded.amounts_json",
            (
                product_id,
                country,
                currency,
                serde_json::to_string(amounts).unwrap(),
            ),
        )
        .await
        .unwrap();
    }

    /// `(country, page, product, least, most)`, in that order.
    async fn listings(db: &Db) -> Vec<(String, String, String, Option<i64>, Option<i64>)> {
        db.fetch_all(
            "SELECT country, category_id, product_id, min_amount_cents, max_amount_cents
             FROM storefront_country_listings ORDER BY country, category_id, product_id",
            (),
        )
        .await
        .unwrap()
    }

    fn row(
        country: &str,
        page: &str,
        product: &str,
        range: Option<(i64, i64)>,
    ) -> (String, String, String, Option<i64>, Option<i64>) {
        (
            country.into(),
            page.into(),
            product.into(),
            range.map(|(min, _)| min),
            range.map(|(_, max)| max),
        )
    }

    #[tokio::test]
    async fn every_listed_product_has_a_row_a_market_and_a_page_with_what_it_costs_there() {
        let db = copy().await;
        costs(
            &db,
            "mat",
            "GB",
            "GBP",
            &[
                amount(Some("beige"), 1790, None),
                amount(Some("blue"), 2190, None),
            ],
        )
        .await;
        // Worked out in euros before the country took the pound: no price
        // there.
        costs(&db, "mug", "GB", "EUR", &[amount(None, 4990, None)]).await;
        let germany = ShopMarket {
            country: "DE".into(),
            currency: "EUR".into(),
        };

        // No market: nothing is kept.
        list_every_product(&db, &[]).await.unwrap();
        assert!(listings(&db).await.is_empty());

        let markets = [germany.clone(), pounds()];
        list_every_product(&db, &markets).await.unwrap();
        assert_eq!(
            listings(&db).await,
            [
                row("DE", "", "mat", None),
                row("DE", "", "mug", None),
                row("DE", "rugs", "mat", None),
                row("GB", "", "mat", Some((1790, 2190))),
                row("GB", "", "mug", None),
                row("GB", "rugs", "mat", Some((1790, 2190))),
            ]
        );

        // A price arriving is written on each page, once the markets are
        // the copy's.
        db.execute(
            "INSERT INTO storefront_markets (id, markets_json) VALUES (1, ?1)",
            (serde_json::to_string(&markets).unwrap(),),
        )
        .await
        .unwrap();
        costs(&db, "mug", "GB", "GBP", &[amount(None, 4390, None)]).await;
        costs(&db, "mat", "DE", "EUR", &[amount(Some("blue"), 2700, None)]).await;
        for product in ["mug", "mat"] {
            db.write(product, |tx, product| {
                Box::pin(list_in_countries(tx, product))
            })
            .await
            .unwrap();
        }
        let listed = listings(&db).await;
        assert!(listed.contains(&row("GB", "", "mug", Some((4390, 4390)))));
        assert!(listed.contains(&row("DE", "rugs", "mat", Some((2700, 2700)))));
        assert_eq!(listed.len(), 6);

        // A copy that has markets and never kept these rows gains them when
        // the store connects; one that has them is left alone.
        db.execute("DELETE FROM storefront_country_listings", ())
            .await
            .unwrap();
        list_where_never_listed(&db).await.unwrap();
        assert_eq!(listings(&db).await, listed);
        db.execute(
            "DELETE FROM storefront_country_listings WHERE country = 'DE'",
            (),
        )
        .await
        .unwrap();
        list_where_never_listed(&db).await.unwrap();
        assert_eq!(listings(&db).await.len(), 3);
        list_every_product(&db, &markets).await.unwrap();

        // A country closed loses its rows; a product no page lists has none.
        db.execute(
            "DELETE FROM storefront_category_products WHERE product_id = 'mug'",
            (),
        )
        .await
        .unwrap();
        list_every_product(&db, &[pounds()]).await.unwrap();
        assert_eq!(
            listings(&db).await,
            [
                row("GB", "", "mat", Some((1790, 2190))),
                row("GB", "rugs", "mat", Some((1790, 2190))),
            ]
        );
    }

    #[test]
    fn a_product_sold_as_is_shows_the_markets_price() {
        let mut mug = product(Vec::new());
        price_product(&mut mug, &pounds(), &[amount(None, 4390, Some(5190))]);
        assert_eq!(mug.amount_cents, Some(4390));
        assert_eq!(mug.currency.as_deref(), Some("GBP"));
        assert_eq!(mug.compare_at_cents, Some(5190));
        let range = mug.price_range().unwrap();
        assert_eq!((range.min_cents, range.max_cents), (4390, 4390));
        assert_eq!(range.currency, "GBP");
        assert!(!mug.is_unpriced());

        // Nothing worked out there yet: no price, rather than the shop's
        // own in a country that pays in pounds. A page then offers no
        // way to put it in a cart (#1120).
        let mut mug = product(Vec::new());
        price_product(&mut mug, &pounds(), &[]);
        assert!(mug.is_unpriced());
        // A product priced by its combinations has no price of its own
        // and is priced all the same, with or without options to show.
        assert!(!product(vec![variant("beige", 1990)]).is_unpriced());
        assert_eq!(mug.amount_cents, None);
        assert_eq!(mug.compare_at_cents, None);
        assert_eq!(mug.price_range(), None);
    }

    #[test]
    fn each_variant_shows_its_price_there_and_one_without_is_not_sold() {
        let mut mat = product(vec![variant("beige", 1990), variant("blue", 2490)]);
        price_product(
            &mut mat,
            &pounds(),
            &[
                amount(Some("beige"), 1790, None),
                amount(Some("blue"), 2190, Some(2590)),
            ],
        );
        assert_eq!(mat.variants.len(), 2);
        assert_eq!(mat.variants[0].amount_cents, 1790);
        assert_eq!(mat.variants[0].currency, "GBP");
        assert_eq!(mat.variants[1].compare_at_cents, Some(2590));
        let range = mat.price_range().unwrap();
        assert_eq!((range.min_cents, range.max_cents), (1790, 2190));

        let mut mat = product(vec![variant("beige", 1990), variant("blue", 2490)]);
        price_product(&mut mat, &pounds(), &[amount(Some("blue"), 2190, None)]);
        assert_eq!(mat.variants.len(), 1);
        assert_eq!(mat.variants[0].id, "blue");
        let range = mat.price_range().unwrap();
        assert_eq!((range.min_cents, range.max_cents), (2190, 2190));
    }
}
