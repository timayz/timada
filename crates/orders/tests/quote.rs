//! The quote a shopper is shown is priced from the catalog's read model, a
//! line it cannot sell read again from the products' own streams; the quote
//! a payment is asked at, from the products' own streams. Both go by the
//! same rules, so they agree once the read model has caught up.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use timada_catalog::{DeliveryDays, Sellable};
use timada_core::db::Db;
use timada_orders::{CatalogReadModel, Command, QuoteSource, StoreCatalog};

/// A store with the catalog's read model in it too, and the gateways.
async fn store_with_catalog() -> (evento::Turso, Db, Orders, Catalog) {
    let (executor, db) = executor_with_pool().await;
    let mut conn = executor.connect().unwrap();
    timada_catalog::MIGRATIONS
        .to_latest(&mut conn)
        .await
        .map_err(|(_, err)| err)
        .unwrap();
    (
        executor.clone(),
        db,
        Command::new(executor.clone(), TENANT),
        timada_catalog::Command::new(executor, TENANT),
    )
}

async fn catch_up(executor: &evento::Turso, db: &Db) {
    timada_catalog::read_model_subscription::<evento::Turso>(db.clone())
        .run_once(executor)
        .await
        .unwrap();
}

/// The products' and the stocks' own streams, counting what is read of
/// them.
struct Counted<'a> {
    store: StoreCatalog<'a, evento::Turso>,
    products: AtomicUsize,
    stocks: AtomicUsize,
}

impl<'a> Counted<'a> {
    fn new(orders: &'a Orders) -> Self {
        Self {
            store: StoreCatalog(orders),
            products: AtomicUsize::new(0),
            stocks: AtomicUsize::new(0),
        }
    }

    /// How many products and stocks were read since the last call.
    fn reads(&self) -> (usize, usize) {
        (
            self.products.swap(0, Ordering::Relaxed),
            self.stocks.swap(0, Ordering::Relaxed),
        )
    }
}

impl QuoteSource for Counted<'_> {
    async fn sellable(&self, product_id: &str) -> anyhow::Result<Option<Sellable>> {
        self.products.fetch_add(1, Ordering::Relaxed);
        self.store.sellable(product_id).await
    }

    async fn available(
        &self,
        cart_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
    ) -> anyhow::Result<Option<u32>> {
        self.stocks.fetch_add(1, Ordering::Relaxed);
        self.store.available(cart_id, product_id, variant_id).await
    }

    async fn default_delivery_days(&self) -> anyhow::Result<Option<DeliveryDays>> {
        self.store.default_delivery_days().await
    }

    async fn country_prices(
        &self,
        product_id: &str,
        country: &str,
    ) -> anyhow::Result<Option<timada_catalog::CountryPrices>> {
        self.store.country_prices(product_id, country).await
    }

    async fn country_delivery_days(
        &self,
        product_id: &str,
        country: &str,
    ) -> anyhow::Result<Option<DeliveryDays>> {
        self.store.country_delivery_days(product_id, country).await
    }

    async fn country_default_delivery_days(
        &self,
        country: &str,
    ) -> anyhow::Result<Option<DeliveryDays>> {
        self.store.country_default_delivery_days(country).await
    }
}

#[tokio::test]
async fn the_shown_quote_is_priced_from_the_read_model_and_agrees_with_the_exact_one() {
    let (executor, db, orders, catalog) = store_with_catalog().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let (mat, beige, _blue) = varied_product(&catalog, "Mat").await;
    catalog
        .set_default_delivery_days(ALICE, Some(DeliveryDays { min: 2, max: 4 }))
        .await
        .unwrap();
    let cart_id = orders
        .start_cart(SHOPPER, item(&mug, None, 2))
        .await
        .unwrap();
    let cart = orders
        .add_to_cart(SHOPPER, &cart_id, item(&mat, Some(&beige), 1))
        .await
        .unwrap();

    // Nothing in the read model yet: the lines are read from the store,
    // which the cart read when it took them, rather than shown off sale.
    let read_model = CatalogReadModel::new(&db, TENANT);
    let store = StoreCatalog(&orders);
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert!(shown.unavailable.is_empty());
    assert_eq!(shown.total_cents, 2 * 1250 + 1000);

    catch_up(&executor, &db).await;
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    let exact = orders.quote_cart(&cart_id).await.unwrap();
    assert_eq!(shown, exact);
    assert_eq!(shown.total_cents, 2 * 1250 + 1000);
    assert_eq!(shown.lines[1].sku.as_deref(), Some("MAT-B"));
    assert_eq!(shown.lines[1].variant_label.as_deref(), Some("Beige"));
    assert_eq!(shown.lines[0].tax_category, "standard");
    assert_eq!(
        shown.delivery_window(),
        Some(DeliveryDays { min: 2, max: 4 }),
        "the shop's default, from the read model"
    );

    // A price that moved shows once the read model caught up; the exact
    // quote has it at once, and the payment refuses the stale total.
    catalog
        .price_product(ALICE, &mug, 1500, "EUR")
        .await
        .unwrap();
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert_eq!(shown.total_cents, 2 * 1250 + 1000, "a moment behind");
    assert_eq!(
        orders.quote_cart(&cart_id).await.unwrap().total_cents,
        2 * 1500 + 1000
    );
    catch_up(&executor, &db).await;
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert_eq!(shown.total_cents, 2 * 1500 + 1000);
}

#[tokio::test]
async fn the_shown_quote_reads_stock_and_sale_from_the_read_model() {
    let (executor, db, orders, catalog) = store_with_catalog().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let (mat, beige, _blue) = varied_product(&catalog, "Mat").await;
    catalog.set_stock(ALICE, &mug, None, 1).await.unwrap();
    let cart_id = orders
        .start_cart(SHOPPER, item(&mug, None, 1))
        .await
        .unwrap();
    let cart = orders
        .add_to_cart(SHOPPER, &cart_id, item(&mat, Some(&beige), 1))
        .await
        .unwrap();
    catch_up(&executor, &db).await;
    let read_model = CatalogReadModel::new(&db, TENANT);
    let store = StoreCatalog(&orders);
    assert_eq!(
        orders
            .quote_from(&cart, None, &read_model, &store)
            .await
            .unwrap()
            .lines
            .len(),
        2
    );

    // The last mug sold elsewhere; the mat taken off sale. Until the read
    // model has it, both still show on sale, the store being asked only
    // about what the read model cannot sell; the payment's exact quote
    // refuses them.
    catalog.set_stock(ALICE, &mug, None, 0).await.unwrap();
    catalog.unpublish_product(ALICE, &mat).await.unwrap();
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert_eq!(shown.lines.len(), 2, "a moment behind");
    assert_eq!(
        orders.quote_cart(&cart_id).await.unwrap().unavailable.len(),
        2
    );
    catch_up(&executor, &db).await;

    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert!(shown.lines.is_empty());
    assert_eq!(shown.unavailable.len(), 2);
    assert_eq!(shown.out_of_stock.len(), 1);
    assert_eq!(shown.out_of_stock[0].product_id, mug);
    assert_eq!(shown, orders.quote_cart(&cart_id).await.unwrap());
}

/// The store is read for a line the read model cannot sell, and for no
/// other: a product put on sale, or stock put back, a moment ago is priced
/// from it until the read model has it (#558).
#[tokio::test]
async fn the_store_is_read_only_for_a_line_the_read_model_cannot_sell() {
    let (executor, db, orders, catalog) = store_with_catalog().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    catalog.set_stock(ALICE, &mug, None, 1).await.unwrap();
    let cart_id = orders
        .start_cart(SHOPPER, item(&mug, None, 1))
        .await
        .unwrap();
    catch_up(&executor, &db).await;
    let read_model = CatalogReadModel::new(&db, TENANT);
    let store = Counted::new(&orders);

    // A lamp put on sale a moment ago, which the read model has not got:
    // its product and its stock are read from the store, the mug's not.
    let lamp = product(&catalog, "Lamp", 3000, "EUR").await;
    let cart = orders
        .add_to_cart(SHOPPER, &cart_id, item(&lamp, None, 2))
        .await
        .unwrap();
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert!(shown.unavailable.is_empty());
    assert_eq!(shown.total_cents, 1250 + 2 * 3000);
    assert_eq!(store.reads(), (1, 1));

    catch_up(&executor, &db).await;
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert_eq!(shown.lines.len(), 2);
    assert_eq!(store.reads(), (0, 0));

    // The last mug sold, and one put back a moment ago: the read model
    // has none on the shelf, the store has one.
    catalog.set_stock(ALICE, &mug, None, 0).await.unwrap();
    catch_up(&executor, &db).await;
    catalog.set_stock(ALICE, &mug, None, 1).await.unwrap();
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert!(shown.unavailable.is_empty());
    assert_eq!(store.reads(), (1, 1));

    // Off sale in both: its product alone says so.
    catalog.unpublish_product(ALICE, &lamp).await.unwrap();
    catch_up(&executor, &db).await;
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert_eq!(shown.unavailable.len(), 1);
    assert_eq!(shown.unavailable[0].product_id, lamp);
    assert_eq!(store.reads(), (1, 0));
}

/// Prices the United Kingdom apart, in pounds on `.90`, and keeps what its
/// rule gives for `product_id` at 0.8671 pound a euro.
async fn priced_in_pounds(catalog: &Catalog, product_id: &str) {
    let pounds = timada_catalog::Market {
        country: "GB".into(),
        currency: "GBP".into(),
        multiplier_bps: timada_catalog::SAME_PRICE_BPS,
        ending: timada_catalog::PriceEnding::Ninety,
    };
    catalog.open_market(ALICE, pounds.clone()).await.unwrap();
    let product = catalog.load_product(product_id).await.unwrap().unwrap();
    let shop = product.shop_amounts();
    let amounts = pounds
        .work_out(&shop, |cents| Some(cents * 8671 / 10_000))
        .unwrap();
    catalog
        .keep_worked_prices(
            "saga",
            product_id,
            timada_catalog::WorkedPrices {
                country: "GB".into(),
                currency: "GBP".into(),
                amounts,
                basis: timada_catalog::PriceBasis {
                    currency: "EUR".into(),
                    amounts: shop,
                    multiplier_bps: pounds.multiplier_bps,
                    ending: pounds.ending.as_str().to_owned(),
                    rate_micros: 867_100,
                    rate_day: "2026-12-24".into(),
                },
            },
        )
        .await
        .unwrap();
}

/// A cart shown to a shopper of a country says how long delivery takes
/// there: what was said of the product for that country, before its own
/// time; the shop's for that country, before its usual (#970). The read
/// model and the store agree.
#[tokio::test]
async fn a_quote_says_how_long_delivery_takes_to_its_country() {
    let (executor, db, orders, catalog) = store_with_catalog().await;
    let days = |min, max| Some(DeliveryDays { min, max });
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cup = product(&catalog, "Cup", 900, "EUR").await;
    let pot = product(&catalog, "Pot", 2000, "EUR").await;
    catalog
        .set_default_delivery_days(ALICE, days(2, 4))
        .await
        .unwrap();
    catalog
        .set_country_default_delivery_days(ALICE, "gb", days(6, 9))
        .await
        .unwrap();
    // The cup has a time of its own; the pot one for the United Kingdom.
    catalog
        .set_product_delivery_days(ALICE, &cup, days(10, 12))
        .await
        .unwrap();
    catalog
        .set_product_delivery_days(ALICE, &pot, days(10, 12))
        .await
        .unwrap();
    catalog
        .set_country_delivery_days("aliexpress", &pot, "GB", days(5, 7))
        .await
        .unwrap();
    let cart_id = orders
        .start_cart(SHOPPER, item(&mug, None, 1))
        .await
        .unwrap();
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&cup, None, 1))
        .await
        .unwrap();
    let cart = orders
        .add_to_cart(SHOPPER, &cart_id, item(&pot, None, 1))
        .await
        .unwrap();
    catch_up(&executor, &db).await;
    let shown = async |country: Option<&str>| {
        let exact = orders.quote_cart_in(&cart_id, country).await.unwrap();
        let read_model = CatalogReadModel::new(&db, TENANT);
        let store = StoreCatalog(&orders);
        let read = orders
            .quote_from(&cart, country, &read_model, &store)
            .await
            .unwrap();
        let of = |quote: &timada_orders::Quote| {
            quote
                .lines
                .iter()
                .map(|line| line.delivery_days)
                .collect::<Vec<_>>()
        };
        assert_eq!(of(&exact), of(&read));
        of(&exact)
    };
    assert_eq!(
        shown(Some("GB")).await,
        [days(6, 9), days(10, 12), days(5, 7)]
    );
    // Elsewhere, and before a country is known: the shop's usual and each
    // product's own.
    let usual = [days(2, 4), days(10, 12), days(10, 12)];
    assert_eq!(shown(Some("DE")).await, usual);
    assert_eq!(shown(None).await, usual);

    // Nothing said of the pot there any more: its own time again.
    catalog
        .set_country_delivery_days("aliexpress", &pot, "GB", None)
        .await
        .unwrap();
    catalog
        .set_country_default_delivery_days(ALICE, "GB", None)
        .await
        .unwrap();
    catch_up(&executor, &db).await;
    assert_eq!(shown(Some("GB")).await, usual);
}

#[tokio::test]
async fn a_shopper_of_a_country_priced_apart_is_quoted_its_prices() {
    let (executor, db, orders, catalog) = store_with_catalog().await;
    let mug = product(&catalog, "Mug", 4990, "EUR").await;
    let (mat, beige, blue) = varied_product(&catalog, "Mat").await;
    priced_in_pounds(&catalog, &mug).await;
    priced_in_pounds(&catalog, &mat).await;
    // The blue mat is typed dearer there.
    catalog
        .set_country_prices(
            ALICE,
            &mat,
            "GB",
            &[timada_catalog::HandPrice {
                variant_id: Some(blue.clone()),
                amount_cents: Some(1499),
                compare_at_cents: None,
            }],
        )
        .await
        .unwrap();
    let cart_id = orders
        .start_cart(SHOPPER, item(&mug, None, 2))
        .await
        .unwrap();
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&mat, Some(&beige), 1))
        .await
        .unwrap();
    let cart = orders
        .add_to_cart(SHOPPER, &cart_id, item(&mat, Some(&blue), 1))
        .await
        .unwrap();

    // The shop's own prices for anyone else.
    let home = orders.quote_cart(&cart_id).await.unwrap();
    assert_eq!(home.currency.as_deref(), Some("EUR"));
    let elsewhere = orders.quote_cart_in(&cart_id, Some("DE")).await.unwrap();
    assert_eq!(elsewhere, home);

    // 49.90 € is 43.27 £, sold 43.90 £; the beige mat as its rule gives,
    // the blue one as typed.
    let there = orders.quote_cart_in(&cart_id, Some("GB")).await.unwrap();
    assert_eq!(there.currency.as_deref(), Some("GBP"));
    assert!(there.unavailable.is_empty());
    let beige_there = catalog
        .load_country_price(&mat, "GB")
        .await
        .unwrap()
        .unwrap()
        .amount_of(Some(&beige))
        .unwrap()
        .amount_cents;
    assert_eq!(there.total_cents, 2 * 4390 + beige_there + 1499);
    assert_eq!(there.lines[0].unit_amount_cents, 4390);

    // The quote a shopper is shown agrees once the read model caught up.
    catch_up(&executor, &db).await;
    let read_model = CatalogReadModel::new(&db, TENANT);
    let store = StoreCatalog(&orders);
    let shown = orders
        .quote_from(&cart, Some("GB"), &read_model, &store)
        .await
        .unwrap();
    assert_eq!(shown, there);
    let shown = orders
        .quote_from(&cart, None, &read_model, &store)
        .await
        .unwrap();
    assert_eq!(shown, home);
}

#[tokio::test]
async fn a_product_with_no_price_in_a_market_is_not_sold_there() {
    let (_, _, orders, catalog) = store_with_catalog().await;
    let mug = product(&catalog, "Mug", 4990, "EUR").await;
    let lamp = product(&catalog, "Lamp", 3000, "EUR").await;
    // Only the mug has a price in pounds yet.
    priced_in_pounds(&catalog, &mug).await;
    let cart_id = orders
        .start_cart(SHOPPER, item(&mug, None, 1))
        .await
        .unwrap();
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&lamp, None, 1))
        .await
        .unwrap();

    let there = orders.quote_cart_in(&cart_id, Some("GB")).await.unwrap();
    assert_eq!(there.currency.as_deref(), Some("GBP"));
    assert_eq!(there.total_cents, 4390);
    assert_eq!(there.unavailable.len(), 1);
    assert_eq!(there.unavailable[0].product_id, lamp);
    // Both are on sale at the shop's own prices.
    let home = orders.quote_cart(&cart_id).await.unwrap();
    assert!(home.unavailable.is_empty());
    assert_eq!(home.total_cents, 7990);
}

#[tokio::test]
async fn a_payment_is_priced_for_the_country_the_goods_go_to() {
    let (_, _, orders, catalog) = store_with_catalog().await;
    let mug = product(&catalog, "Mug", 4990, "EUR").await;
    priced_in_pounds(&catalog, &mug).await;
    let british = || {
        let mut checkout = checkout();
        checkout.shipping.country = "GB".into();
        checkout.shipping.postal_code = "SW1A 1AA".into();
        checkout.shipping.city = "London".into();
        checkout
    };

    // The total a shopper saw in euros is not what Britain pays.
    let cart_id = cart_with(&orders, &mug, 2).await;
    let request_id = orders
        .request_checkout(
            SHOPPER,
            &cart_id,
            timada_orders::Checkout {
                expected_total_cents: Some(9980),
                ..british()
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        orders.pending_payment(&cart_id, &request_id).await,
        Err(timada_orders::OrderError::PriceChanged { total_cents: 8780 })
    ));

    // Seen in pounds, it is charged in pounds, and the order says so.
    let cart_id = cart_with(&orders, &mug, 2).await;
    let placed = place(
        &orders,
        &cart_id,
        timada_orders::Checkout {
            expected_total_cents: Some(8780),
            ..british()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.currency, "GBP");
    assert_eq!(order.total_cents, 8780);
    assert_eq!(order.lines[0].unit_amount_cents, 4390);
    assert_eq!(order.payment.currency, "GBP");

    // Delivered at home, the same cart is in euros.
    let cart_id = cart_with(&orders, &mug, 2).await;
    let placed = place(&orders, &cart_id, checkout()).await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!((order.currency.as_str(), order.total_cents), ("EUR", 9980));
}
