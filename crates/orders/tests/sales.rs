mod common;

use common::*;
use timada_catalog::CreateCategory;
use timada_core::db::Db;
use timada_orders::{
    BEST_SELLERS, Command, OrderCosts, OrderLine, Period, SALES_BY_CATEGORY, SALES_BY_CATEGORY_IN,
    SALES_BY_LANDING, SALES_BY_PRODUCT_IN, SALES_BY_PRODUCT_SOURCE, SALES_BY_SOURCE, SALES_TOTALS,
    best_sellers, read_model_subscription, sales_by_category, sales_by_category_in,
    sales_by_product_in, sales_by_product_source, sales_by_source, sales_totals,
};

const EVER: Period = Period {
    from: 0,
    to: i64::MAX,
};

/// A store with the catalog's read models beside the orders': a report by
/// category reads how the catalog files its products.
async fn shop() -> (evento::Turso, Db) {
    let (executor, pool) = executor_with_pool().await;
    let mut conn = executor.connect().unwrap();
    timada_catalog::MIGRATIONS
        .to_latest(&mut conn)
        .await
        .map_err(|(_, err)| err)
        .unwrap();
    (executor, pool)
}

async fn catch_up(executor: &evento::Turso, pool: &Db) {
    timada_catalog::read_model_subscription::<evento::Turso>(pool.clone())
        .run_once(executor)
        .await
        .unwrap();
    // Twice: delivery may repeat without the sums drifting.
    for _ in 0..2 {
        read_model_subscription::<evento::Turso>(pool.clone())
            .run_once(executor)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_period_s_sales_are_summed_by_currency_product_category_and_source() {
    let (executor, pool) = shop().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let plate = product(&catalog, "Plate", 900, "EUR").await;
    catalog.set_cost(ALICE, &mug, Some(400)).await.unwrap();
    let kitchen = catalog
        .create_category(
            ALICE,
            CreateCategory {
                name: "Kitchen".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    catalog
        .categorize_product(ALICE, &mug, &kitchen.id)
        .await
        .unwrap();

    // Two mugs, paid, 5.00 given back since.
    let first = cart_with(&orders, &mug, 2).await;
    let first = pay(&orders, &first, checkout()).await;
    orders
        .record_refund(ALICE, &first.order_id, "re_1", 500)
        .await
        .unwrap();
    // A mug and a plate, whose cost the shop never said: no profit told.
    let second = cart_with(&orders, &mug, 1).await;
    orders
        .add_to_cart(SHOPPER, &second, item(&plate, None, 1))
        .await
        .unwrap();
    pay(&orders, &second, checkout()).await;
    // A mug ordered and cancelled: it counts for nothing.
    let third = cart_with(&orders, &mug, 1).await;
    let third = place(&orders, &third, checkout()).await;
    cancel(&orders, &third.order_id, "Changed their mind").await;
    catch_up(&executor, &pool).await;

    let totals = sales_totals(&pool, TENANT, EVER).await.unwrap();
    assert_eq!(totals.len(), 1);
    let eur = &totals[0];
    assert_eq!(eur.currency, "EUR");
    assert_eq!(eur.orders, 2);
    assert_eq!(eur.revenue_cents, 2500 + 2150);
    assert_eq!(eur.refunded_cents, 500);
    assert_eq!(eur.net_cents(), 4150);
    assert_eq!(eur.items, 4);
    assert_eq!(eur.cancelled, 1);
    assert_eq!(eur.average_basket_cents(), Some(2325));
    // The first order alone knows what it left: 25.00 less two mugs at
    // 4.00, less the 5.00 given back.
    assert_eq!(eur.costed_orders, 1);
    assert_eq!(eur.profit_cents, 2500 - 800 - 500);

    let sellers = best_sellers(&pool, TENANT, EVER, "EUR", 10).await.unwrap();
    assert_eq!(sellers.len(), 2);
    assert_eq!(sellers[0].product_id, mug);
    assert_eq!(sellers[0].name, "Mug");
    assert_eq!(sellers[0].quantity, 3);
    assert_eq!(sellers[0].sales_cents, 3750);
    assert_eq!(sellers[0].costed_quantity, 2);
    assert_eq!(sellers[0].profit_cents, 1700);
    assert_eq!(sellers[1].product_id, plate);
    assert_eq!(sellers[1].quantity, 1);
    assert_eq!(sellers[1].costed_quantity, 0);
    assert_eq!(
        best_sellers(&pool, TENANT, EVER, "EUR", 1)
            .await
            .unwrap()
            .len(),
        1
    );
    // A currency at a time: nothing was paid in kronor.
    assert!(
        best_sellers(&pool, TENANT, EVER, "SEK", 10)
            .await
            .unwrap()
            .is_empty()
    );

    let categories = sales_by_category(&pool, TENANT, EVER).await.unwrap();
    assert_eq!(categories.len(), 2);
    assert_eq!(
        categories[0].category_id.as_deref(),
        Some(kitchen.id.as_str())
    );
    assert_eq!(categories[0].name.as_deref(), Some("Kitchen"));
    assert_eq!(categories[0].quantity, 3);
    assert_eq!(categories[0].sales_cents, 3750);
    assert_eq!(categories[0].profit_cents, 1700);
    assert_eq!(categories[1].category_id, None, "the plate is in none");
    assert_eq!(categories[1].sales_cents, 900);

    let sources = sales_by_source(&pool, TENANT, EVER).await.unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source, None);
    assert_eq!(sources[0].orders, 2);
    assert_eq!(sources[0].revenue_cents, 4650);
    assert_eq!(sources[0].profit_cents, 1200);

    // By product and source: the mug's three, of which two know their cost.
    let by_product = sales_by_product_source(&pool, TENANT, EVER).await.unwrap();
    assert_eq!(by_product.len(), 2);
    assert_eq!(by_product[0].product_id, mug);
    assert_eq!(by_product[0].source, None);
    assert_eq!(
        (by_product[0].quantity, by_product[0].sales_cents),
        (3, 3750)
    );
    assert_eq!(
        (
            by_product[0].costed_quantity,
            by_product[0].costed_sales_cents,
            by_product[0].profit_cents
        ),
        (2, 2500, 1700)
    );
    assert_eq!(by_product[1].costed_sales_cents, 0);

    // Another shop's orders, and another period, are not this one's.
    assert!(sales_totals(&pool, "other", EVER).await.unwrap().is_empty());
    let before = Period { from: 0, to: 1 };
    assert!(
        sales_totals(&pool, TENANT, before)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        best_sellers(&pool, TENANT, before, "EUR", 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Each sum is read off the index on when the order was placed.
    for (statement, index, limit) in [
        (SALES_TOTALS, "orders_sales_placed", false),
        (SALES_BY_SOURCE, "orders_sales_placed", false),
        (SALES_BY_LANDING, "orders_sales_placed", false),
        (BEST_SELLERS, "orders_sale_lines_placed", true),
        (SALES_BY_CATEGORY, "orders_sale_lines_placed", false),
        (SALES_BY_PRODUCT_SOURCE, "orders_sale_lines_placed", false),
    ] {
        let mut params = vec![
            timada_core::db::Value::from(TENANT),
            timada_core::db::Value::from(0i64),
            timada_core::db::Value::from(i64::MAX),
        ];
        if limit {
            params.push(timada_core::db::Value::from(10i64));
            // The best sellers are read a currency at a time.
            params.push(timada_core::db::Value::from("EUR"));
        }
        let plan: Vec<(i64, i64, i64, String)> = pool
            .fetch_all(
                &format!("EXPLAIN QUERY PLAN {statement}"),
                timada_core::db::params_from_iter(params),
            )
            .await
            .unwrap();
        let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
        assert!(
            plan.iter()
                .any(|line| line.contains("SEARCH") && line.contains(index)),
            "{plan:?}"
        );
        assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
    }

    // The same sales as the country they were delivered in sold them
    // (#1101): all of them where they went, none anywhere else.
    let there = sales_by_product_in(&pool, TENANT, EVER, "FR")
        .await
        .unwrap();
    assert_eq!(there.len(), 2);
    let mugs = there.iter().find(|row| row.product_id == mug).unwrap();
    assert_eq!(
        (
            mugs.quantity,
            mugs.costed_quantity,
            mugs.costed_sales_cents,
            mugs.profit_cents
        ),
        (3, 2, 2500, 1700)
    );
    let filed = sales_by_category_in(&pool, TENANT, EVER, "FR")
        .await
        .unwrap();
    let kitchens = filed
        .iter()
        .find(|row| row.category_id.as_deref() == Some(kitchen.id.as_str()))
        .unwrap();
    assert_eq!(
        (
            kitchens.costed_quantity,
            kitchens.costed_sales_cents,
            kitchens.profit_cents
        ),
        (2, 2500, 1700)
    );
    assert!(
        sales_by_product_in(&pool, TENANT, EVER, "DE")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        sales_by_category_in(&pool, TENANT, EVER, "DE")
            .await
            .unwrap()
            .is_empty()
    );
    for statement in [SALES_BY_PRODUCT_IN, SALES_BY_CATEGORY_IN] {
        let plan: Vec<(i64, i64, i64, String)> = pool
            .fetch_all(
                &format!("EXPLAIN QUERY PLAN {statement}"),
                (TENANT, 0i64, i64::MAX, "FR"),
            )
            .await
            .unwrap();
        let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
        assert!(
            plan.iter()
                .any(|line| line.contains("SEARCH") && line.contains("orders_sale_lines_placed")),
            "{plan:?}"
        );
        assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
    }
}

fn line(amount_cents: u64, quantity: u32) -> OrderLine {
    OrderLine {
        unit_amount_cents: amount_cents,
        quantity,
        ..OrderLine::default()
    }
}

#[test]
fn an_order_s_profit_is_shared_among_its_lines() {
    let lines = [line(1000, 2), line(500, 1), line(333, 1)];
    let costs = OrderCosts {
        unit_costs: vec![Some(400), Some(100), Some(50)],
        shipping_cents: 301,
        vat_cents: 472,
        ..OrderCosts::default()
    };
    // 28.33 paid, 7.73 of it to the carrier and the State: 20.60 to share
    // by what each line sold for, then each pays for its own goods.
    let profits = costs.line_profits(&lines, 2833).unwrap();
    assert_eq!(profits, vec![1454 - 800, 363 - 100, 243 - 50]);
    assert_eq!(
        profits.iter().sum::<i64>(),
        costs.profit_cents(&lines, 2833).unwrap()
    );
    // A discount that leaves less than the costs: the lines share the loss.
    let profits = costs.line_profits(&lines, 500).unwrap();
    assert_eq!(
        profits.iter().sum::<i64>(),
        costs.profit_cents(&lines, 500).unwrap()
    );
    // A line without a cost: nothing told of any.
    let unknown = OrderCosts {
        unit_costs: vec![Some(400), None, Some(50)],
        ..OrderCosts::default()
    };
    assert_eq!(unknown.line_profits(&lines, 2833), None);
}

/// What an export walks: every order of the period once, oldest first, a
/// page at a time from where the last one ended, each whole.
#[tokio::test]
async fn a_period_s_orders_are_walked_a_page_at_a_time() {
    use timada_core::page::Cursor;
    use timada_orders::{ORDERS_PLACED_OVER, orders_placed_over};

    let (executor, pool) = shop().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let mut placed = Vec::new();
    for quantity in 1..=5 {
        let cart = cart_with(&orders, &mug, quantity).await;
        placed.push(place(&orders, &cart, checkout()).await.order_id);
    }
    catch_up(&executor, &pool).await;

    // Placed within the same second or not, each comes once.
    let mut walked = Vec::new();
    let mut after: Option<Cursor> = None;
    loop {
        let page = orders_placed_over(&pool, TENANT, EVER, after.as_ref(), 2)
            .await
            .unwrap();
        let Some(last) = page.last() else {
            break;
        };
        assert!(page.len() <= 2);
        after = Some(Cursor {
            at: last.placed_at as i64,
            id: last.id.clone(),
        });
        walked.extend(page);
    }
    assert_eq!(walked.len(), 5);
    let mut ids: Vec<&str> = walked.iter().map(|order| order.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 5);
    assert!(
        walked
            .windows(2)
            .all(|pair| (pair[0].placed_at, &pair[0].id) < (pair[1].placed_at, &pair[1].id)),
        "oldest first"
    );
    // Whole: the lines and the address an export writes.
    assert_eq!(walked[0].lines[0].name, "Mug");
    assert_eq!(walked[0].shipping.name, "Ada Lovelace");

    // Another period, another shop: none of them.
    let before = Period { from: 0, to: 1 };
    assert!(
        orders_placed_over(&pool, TENANT, before, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        orders_placed_over(&pool, "other", EVER, None, 10)
            .await
            .unwrap()
            .is_empty()
    );

    let plan: Vec<(i64, i64, i64, String)> = pool
        .fetch_all(
            &format!("EXPLAIN QUERY PLAN {ORDERS_PLACED_OVER}"),
            (TENANT, 0i64, "", i64::MAX, 10i64),
        )
        .await
        .unwrap();
    let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH") && line.contains("orders_orders_placed")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
}

/// An order names the checkout offer that priced one of its units, and the
/// orders that took an offer are counted from it: not a cancelled one, nor
/// a unit sold at the same price without the offer.
#[tokio::test]
async fn the_orders_that_took_an_offer_are_counted() {
    use timada_orders::{OFFER_TAKE_COUNTS, offer_take_counts};

    let (executor, pool) = shop().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let discounts = timada_discounts::Command::new(executor.clone(), TENANT);
    let tracker = product(&catalog, "Tracker", 3000, "EUR").await;
    let bowl = product(&catalog, "Bowl", 2000, "EUR").await;
    // A product that sells at the offer's price on its own.
    let leash = product(&catalog, "Leash", 1200, "EUR").await;
    let offer = |product: &str| timada_discounts::CreateOffer {
        product_id: product.to_owned(),
        price_cents: 1200,
        currency: "EUR".to_owned(),
        ..Default::default()
    };
    let on_tracker = discounts
        .create_offer(ALICE, offer(&tracker))
        .await
        .unwrap();
    assert!(
        offer_take_counts(&pool, TENANT).await.unwrap().is_empty(),
        "no order yet"
    );

    // Two trackers with a bowl: one at the offer's price, the other full.
    let take = || async {
        let cart = cart_with(&orders, &bowl, 1).await;
        orders
            .add_to_cart(SHOPPER, &cart, item(&tracker, None, 2))
            .await
            .unwrap();
        place(&orders, &cart, checkout()).await
    };
    let first = take().await;
    let second = take().await;
    let order = orders.load_order(&first.order_id).await.unwrap().unwrap();
    let prices: Vec<(u64, u32)> = order
        .lines
        .iter()
        .map(|line| (line.unit_amount_cents, line.quantity))
        .collect();
    assert_eq!(prices, vec![(2000, 1), (1200, 1), (3000, 1)]);
    assert_eq!(
        order.line_offers,
        vec![None, Some(on_tracker.clone()), None]
    );

    // No offer in the cart: the order names none.
    let cart = cart_with(&orders, &leash, 1).await;
    let plain = place(&orders, &cart, checkout()).await;
    let plain = orders.load_order(&plain.order_id).await.unwrap().unwrap();
    assert!(plain.line_offers.is_empty());

    catch_up(&executor, &pool).await;
    let taken = offer_take_counts(&pool, TENANT).await.unwrap();
    assert_eq!(taken.get(&on_tracker), Some(&2));
    assert_eq!(taken.len(), 1);
    assert!(offer_take_counts(&pool, "other").await.unwrap().is_empty());

    // A cancelled order no longer counts.
    cancel(&orders, &second.order_id, "changed their mind").await;
    catch_up(&executor, &pool).await;
    let taken = offer_take_counts(&pool, TENANT).await.unwrap();
    assert_eq!(taken.get(&on_tracker), Some(&1));

    let plan: Vec<(i64, i64, i64, String)> = pool
        .fetch_all(
            &format!("EXPLAIN QUERY PLAN {OFFER_TAKE_COUNTS}"),
            (TENANT,),
        )
        .await
        .unwrap();
    let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH") && line.contains("orders_sale_lines_offer")),
        "{plan:?}"
    );
    assert!(
        !plan
            .iter()
            .any(|line| line.contains("SCAN") || line.contains("B-TREE")),
        "{plan:?}"
    );
}

/// What a shop sold into each state of the United States: the state is the
/// ZIP code's, a cancelled order counts for nothing, and an order delivered
/// elsewhere is not one of them.
#[tokio::test]
async fn the_sales_delivered_in_the_united_states_are_summed_by_state() {
    use timada_orders::{SALES_BY_US_STATE, sales_by_us_state};

    let (executor, pool) = shop().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 3000, "USD").await;
    let to = |postal_code: &str, city: &str, region: Option<&str>| {
        let mut checkout = checkout();
        checkout.shipping.country = "US".into();
        checkout.shipping.postal_code = postal_code.into();
        checkout.shipping.city = city.into();
        checkout.shipping.region = region.map(str::to_owned);
        checkout.shipping.phone = Some("+1 415 555 0100".into());
        checkout
    };
    assert!(
        sales_by_us_state(&pool, TENANT, EVER)
            .await
            .unwrap()
            .is_empty()
    );

    // Two orders for California, 10.00 given back on the first.
    let first = cart_with(&orders, &mug, 2).await;
    let first = pay(&orders, &first, to("94105", "San Francisco", None)).await;
    orders
        .record_refund(ALICE, &first.order_id, "re_1", 1000)
        .await
        .unwrap();
    let second = cart_with(&orders, &mug, 1).await;
    pay(&orders, &second, to("90001-1234", "Los Angeles", None)).await;
    // One for New York, and one for Texas cancelled since.
    let third = cart_with(&orders, &mug, 1).await;
    place(&orders, &third, to("10001", "New York", None)).await;
    let fourth = cart_with(&orders, &mug, 1).await;
    let fourth = place(&orders, &fourth, to("75201", "Dallas", None)).await;
    cancel(&orders, &fourth.order_id, "Changed their mind").await;
    // A ZIP code that says nothing: the region picked, then no state.
    let fifth = cart_with(&orders, &mug, 1).await;
    place(&orders, &fifth, to("00000", "Reno", Some("Nevada"))).await;
    let sixth = cart_with(&orders, &mug, 3).await;
    place(&orders, &sixth, to("00000", "Nowhere", None)).await;
    // One for France.
    let seventh = cart_with(&orders, &mug, 5).await;
    place(&orders, &seventh, checkout()).await;
    catch_up(&executor, &pool).await;

    let states = sales_by_us_state(&pool, TENANT, EVER).await.unwrap();
    let rows: Vec<(Option<&str>, i64, i64, i64)> = states
        .iter()
        .map(|row| {
            (
                row.state.as_deref(),
                row.orders,
                row.revenue_cents,
                row.refunded_cents,
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (None, 1, 9000, 0),
            (Some("CA"), 2, 9000, 1000),
            (Some("NV"), 1, 3000, 0),
            (Some("NY"), 1, 3000, 0),
        ]
    );
    assert!(states.iter().all(|row| row.currency == "USD"));

    // Another shop's orders, and another period, are not this one's.
    assert!(
        sales_by_us_state(&pool, "other", EVER)
            .await
            .unwrap()
            .is_empty()
    );
    let before = Period { from: 0, to: 1 };
    assert!(
        sales_by_us_state(&pool, TENANT, before)
            .await
            .unwrap()
            .is_empty()
    );

    // Read off the country's index: no order delivered elsewhere is gone
    // through.
    let plan: Vec<(i64, i64, i64, String)> = pool
        .fetch_all(
            &format!("EXPLAIN QUERY PLAN {SALES_BY_US_STATE}"),
            (TENANT, 0i64, i64::MAX),
        )
        .await
        .unwrap();
    let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH") && line.contains("orders_sales_country")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
}

/// What a shop sold into each country, a row a channel: a cancelled order
/// counts for nothing, a refund is taken off what its order left, and the
/// rows of one country add up to what was delivered there.
#[tokio::test]
async fn the_sales_are_summed_by_the_country_they_were_delivered_in() {
    use timada_orders::{Click, OrderSource, SALES_BY_COUNTRY, sales_by_country};

    let (executor, pool) = shop().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 3000, "EUR").await;
    let to = |country: &str, ad: bool| {
        let mut checkout = checkout();
        checkout.shipping.country = country.into();
        let click = Click {
            utm_source: Some("google".into()),
            utm_medium: Some("cpc".into()),
            ..Click::default()
        };
        checkout.source = ad.then(|| OrderSource {
            first: click.clone(),
            last: click,
        });
        checkout
    };
    assert!(
        sales_by_country(&pool, TENANT, EVER)
            .await
            .unwrap()
            .is_empty()
    );

    // Germany: two orders an ad brought, 10.00 given back on the first,
    // and one that came by itself.
    let first = cart_with(&orders, &mug, 2).await;
    let first = pay(&orders, &first, to("DE", true)).await;
    orders
        .record_refund(ALICE, &first.order_id, "re_1", 1000)
        .await
        .unwrap();
    let second = cart_with(&orders, &mug, 1).await;
    pay(&orders, &second, to("DE", true)).await;
    let third = cart_with(&orders, &mug, 1).await;
    place(&orders, &third, to("DE", false)).await;
    // France: one order, and one cancelled since.
    let fourth = cart_with(&orders, &mug, 5).await;
    place(&orders, &fourth, to("FR", false)).await;
    let fifth = cart_with(&orders, &mug, 1).await;
    let fifth = place(&orders, &fifth, to("FR", true)).await;
    cancel(&orders, &fifth.order_id, "Changed their mind").await;
    catch_up(&executor, &pool).await;

    let countries = sales_by_country(&pool, TENANT, EVER).await.unwrap();
    // Orders, revenue, refunds and things sold.
    let rows: Vec<(Option<&str>, Option<&str>, [i64; 4])> = countries
        .iter()
        .map(|row| {
            (
                row.country.as_deref(),
                row.source.as_deref(),
                [row.orders, row.revenue_cents, row.refunded_cents, row.items],
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (Some("FR"), None, [1, 15000, 0, 5]),
            (Some("DE"), Some("google / cpc"), [2, 9000, 1000, 3]),
            (Some("DE"), None, [1, 3000, 0, 1]),
        ]
    );
    assert!(countries.iter().all(|row| row.currency == "EUR"));
    // No product says what it cost: no order says what it left.
    assert!(countries.iter().all(|row| row.costed_orders == 0));

    // Another shop's orders, and another period, are not this one's.
    assert!(
        sales_by_country(&pool, "other", EVER)
            .await
            .unwrap()
            .is_empty()
    );
    let before = Period { from: 0, to: 1 };
    assert!(
        sales_by_country(&pool, TENANT, before)
            .await
            .unwrap()
            .is_empty()
    );

    // One range of the shop's sales by when they were placed.
    let plan: Vec<(i64, i64, i64, String)> = pool
        .fetch_all(
            &format!("EXPLAIN QUERY PLAN {SALES_BY_COUNTRY}"),
            (TENANT, 0i64, i64::MAX),
        )
        .await
        .unwrap();
    let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH") && line.contains("orders_sales_placed")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
}

/// The sales day by day, without the report's own currency: what is
/// counted at each day's rate. A day is a UTC day.
#[tokio::test]
async fn the_sales_in_other_currencies_are_read_day_by_day() {
    use timada_orders::{PRODUCT_SALES_BY_DAY, SALES_BY_DAY, product_sales_by_day, sales_by_day};

    let (executor, pool) = shop().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 3000, "USD").await;
    let bowl = product(&catalog, "Bowl", 1000, "EUR").await;
    let to = |country: &str| {
        let mut checkout = checkout();
        checkout.shipping.country = country.into();
        checkout
    };
    // Two orders in dollars for the United States, one for Canada, one
    // cancelled since; one in euros.
    let first = cart_with(&orders, &mug, 2).await;
    place(&orders, &first, to("US")).await;
    let second = cart_with(&orders, &mug, 1).await;
    let second = pay(&orders, &second, to("US")).await;
    orders
        .record_refund(ALICE, &second.order_id, "re_1", 500)
        .await
        .unwrap();
    let third = cart_with(&orders, &mug, 1).await;
    place(&orders, &third, to("CA")).await;
    let fourth = cart_with(&orders, &mug, 1).await;
    let fourth = place(&orders, &fourth, to("US")).await;
    cancel(&orders, &fourth.order_id, "Changed their mind").await;
    let fifth = cart_with(&orders, &bowl, 4).await;
    place(&orders, &fifth, to("FR")).await;
    catch_up(&executor, &pool).await;

    let today = timada_core::unix_now() as i64 / 86_400;
    // Without the euros: the dollars, a row a country.
    let days = sales_by_day(&pool, TENANT, EVER, "EUR").await.unwrap();
    let rows: Vec<(Option<&str>, &str, [i64; 4])> = days
        .iter()
        .map(|row| {
            (
                row.country.as_deref(),
                row.currency.as_str(),
                [row.orders, row.revenue_cents, row.refunded_cents, row.items],
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (Some("CA"), "USD", [1, 3000, 0, 1]),
            (Some("US"), "USD", [2, 9000, 500, 3]),
        ]
    );
    // Placed a moment ago: today, or yesterday when midnight just passed.
    assert!(
        days.iter()
            .all(|row| (today - 1..=today).contains(&row.day))
    );
    // Leaving none out, the euros come too.
    let all = sales_by_day(&pool, TENANT, EVER, "").await.unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all.iter().map(|row| row.orders).sum::<i64>(), 4);

    // By product: the mug's four in dollars, not the bowls.
    let products = product_sales_by_day(&pool, TENANT, EVER, "EUR")
        .await
        .unwrap();
    assert_eq!(products.len(), 1);
    assert_eq!(products[0].product_id, mug);
    assert_eq!(products[0].currency, "USD");
    assert_eq!((products[0].quantity, products[0].sales_cents), (4, 12000));
    assert!(
        product_sales_by_day(&pool, TENANT, EVER, "USD")
            .await
            .unwrap()
            .iter()
            .all(|row| row.product_id == bowl)
    );

    // Each is one range of the index on when a sale was placed.
    for (statement, index) in [
        (SALES_BY_DAY, "orders_sales_placed"),
        (PRODUCT_SALES_BY_DAY, "orders_sale_lines_placed"),
    ] {
        let plan: Vec<(i64, i64, i64, String)> = pool
            .fetch_all(
                &format!("EXPLAIN QUERY PLAN {statement}"),
                (TENANT, 0i64, i64::MAX, "EUR"),
            )
            .await
            .unwrap();
        let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
        assert!(
            plan.iter()
                .any(|line| line.contains("SEARCH") && line.contains(index)),
            "{plan:?}"
        );
        assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
    }
}
