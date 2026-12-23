mod common;

use common::*;
use timada_discounts::{CreateDiscount, DiscountValue};
use timada_orders::{
    CancelPath, Checkout, Declined, HOLD_USUAL_SECS, ORDERS_WANTING_REPLACEMENTS, OrderError,
    OrderStatus, REPLACEMENT_ANSWER_MARGIN_SECS, REPLACEMENT_REFUND_REASON, ReplacementChoice,
    order_by_id, orders_wanting_replacements, read_model_subscription, replacements_due,
};

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Another product of the shop, as it would be offered.
fn choice(product_id: &str, name: &str, unit_amount_cents: u64) -> ReplacementChoice {
    ReplacementChoice {
        product_id: product_id.to_owned(),
        name: name.to_owned(),
        unit_amount_cents,
        unit_cost_cents: Some(unit_amount_cents / 3),
        ..Default::default()
    }
}

/// An order of two mugs and a plate, its money held.
async fn held(orders: &Orders, catalog: &Catalog) -> (String, String, String) {
    let mug = product(catalog, "Mug", 1250, "EUR").await;
    let plate = product(catalog, "Plate", 900, "EUR").await;
    let cart_id = cart_with(orders, &mug, 2).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&plate, None, 1))
        .await
        .unwrap();
    let order_id = place(orders, &cart_id, checkout()).await.order_id;
    (order_id, mug, plate)
}

/// A cheaper product taken in place: the lines, the total and what the card
/// is asked for follow, and the answer is kept on the order.
#[tokio::test]
async fn a_cheaper_replacement_leaves_the_difference_on_the_card() {
    let (orders, catalog) = store().await;
    let (order_id, mug, _) = held(&orders, &catalog).await;
    orders
        .record_unfilled_line(
            DASHBOARD,
            &order_id,
            &mug,
            None,
            "aliexpress",
            "AliExpress no longer sells “Mug”.",
        )
        .await
        .unwrap();
    // Told again, nothing more is written.
    orders
        .record_unfilled_line(
            DASHBOARD,
            &order_id,
            &mug,
            None,
            "aliexpress",
            "AliExpress no longer sells “Mug”.",
        )
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.unfilled.len(), 1);
    assert_eq!(order.total_cents, 3400);
    // Why names the supplier: no storefront is told.
    let answered = serde_json::to_value(&order).unwrap();
    assert!(answered.get("unfilled").is_none());

    let cup = choice("cup", "Cup", 1000);
    let bowl = choice("bowl", "Bowl", 1500);
    let answer_before = orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![cup.clone(), bowl.clone()],
            now(),
        )
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        answer_before,
        order.placed_at + HOLD_USUAL_SECS - REPLACEMENT_ANSWER_MARGIN_SECS
    );
    assert_eq!(order.replacement_due_at(), Some(answer_before));
    let offer = order.replacement_offer(&mug, None).unwrap();
    assert_eq!(offer.choices, vec![cup.clone(), bowl]);
    // What the shop pays for a choice stays with the shop.
    let answered = serde_json::to_value(&order).unwrap();
    assert!(
        answered["replacement_offers"][0]["choices"][0]
            .get("unit_cost_cents")
            .is_none()
    );

    // While the shopper chooses, nothing is bought and nothing taken.
    let buying = orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", now())
        .await;
    assert!(
        matches!(buying, Err(OrderError::ReplacementPending)),
        "{buying:?}"
    );
    let taking = orders.request_capture(ALICE, &order_id).await;
    assert!(
        matches!(taking, Err(OrderError::ReplacementPending)),
        "{taking:?}"
    );

    let unknown = orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "vase", None, now())
        .await;
    assert!(
        matches!(unknown, Err(OrderError::NoReplacementOffered)),
        "{unknown:?}"
    );
    orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, now())
        .await
        .unwrap();
    // Answered twice, the answer stands.
    orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, now())
        .await
        .unwrap();

    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.replacement_offers.is_empty());
    assert!(order.unfilled.is_empty());
    assert_eq!(order.replacement_due_at(), None);
    let names: Vec<_> = order
        .lines
        .iter()
        .map(|line| (line.name.as_str(), line.quantity, line.unit_amount_cents))
        .collect();
    assert_eq!(names, vec![("Cup", 2, 1000), ("Plate", 1, 900)]);
    assert_eq!(order.total_cents, 2900);
    assert_eq!(order.payment.amount_cents, 2900);
    let [answer] = order.replacements.as_slice() else {
        panic!("{:?}", order.replacements);
    };
    assert_eq!((answer.name.as_str(), answer.quantity), ("Mug", 2));
    assert_eq!(answer.accepted.as_ref(), Some(&cup));
    assert_eq!(answer.back_cents, 500);
    assert!(answer.by_shopper);

    // The card is asked for what the order is now worth.
    let claim = orders.request_capture(DASHBOARD, &order_id).await.unwrap();
    let timada_orders::CaptureClaim::Claimed(pending) = claim else {
        panic!("{claim:?}");
    };
    assert_eq!(pending.amount_cents, 2900);
}

/// A dearer product is sent at the price paid: the shopper never owes more
/// than their card holds.
#[tokio::test]
async fn a_dearer_replacement_is_sent_at_the_price_paid() {
    let (orders, catalog) = store().await;
    let (order_id, mug, _) = held(&orders, &catalog).await;
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("bowl", "Bowl", 1500)],
            now(),
        )
        .await
        .unwrap();
    // A member records the answer the shopper gave them.
    orders
        .accept_replacement(ALICE, &order_id, &mug, None, "bowl", None, now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.lines[0].name, "Bowl");
    assert_eq!(order.lines[0].unit_amount_cents, 1250);
    assert_eq!(order.total_cents, 3400);
    assert_eq!(order.replacements[0].back_cents, 0);
    assert!(!order.replacements[0].by_shopper);
    // The offer said the goods were missing, as nobody had.
    assert!(order.unfilled.is_empty());
}

/// The money back for goods among others: they leave the order, and its
/// discount keeps its share of what is left.
#[tokio::test]
async fn a_refund_for_some_of_the_goods_drops_them_from_the_order() {
    let (executor, pool) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let discounts = timada_discounts::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let plate = product(&catalog, "Plate", 900, "EUR").await;
    discounts
        .create_discount(
            ALICE,
            CreateDiscount {
                code: "TEN".into(),
                value: DiscountValue::Percent(1000),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let cart_id = cart_with(&orders, &mug, 2).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&plate, None, 1))
        .await
        .unwrap();
    orders
        .apply_discount(SHOPPER, &cart_id, "TEN")
        .await
        .unwrap();
    let order_id = place(
        &orders,
        &cart_id,
        Checkout {
            expected_total_cents: Some(3060),
            ..checkout()
        },
    )
    .await
    .order_id;

    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            now(),
        )
        .await
        .unwrap();
    read_model_subscription::<evento::Turso>(pool.clone())
        .run_once(&executor)
        .await
        .unwrap();
    // Not due yet; due once its time is over.
    assert!(
        replacements_due(&pool, now() as i64, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let due = replacements_due(&pool, i64::MAX, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, order_id);

    let declined = orders
        .decline_replacement(SHOPPER, &order_id, &mug, None, now())
        .await
        .unwrap();
    assert_eq!(declined, Declined::Dropped);
    // Told twice, the same.
    let again = orders
        .decline_replacement(SHOPPER, &order_id, &mug, None, now())
        .await
        .unwrap();
    assert_eq!(again, Declined::Dropped);

    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Authorized);
    assert_eq!(order.lines.len(), 1);
    assert_eq!(order.lines[0].name, "Plate");
    let off = order.discount.as_ref().unwrap();
    assert_eq!((off.subtotal_cents, off.amount_cents), (900, 90));
    assert_eq!(order.total_cents, 810);
    assert_eq!(order.payment.amount_cents, 810);
    let [answer] = order.replacements.as_slice() else {
        panic!("{:?}", order.replacements);
    };
    assert_eq!(answer.accepted, None);
    assert_eq!(answer.back_cents, 2250);

    // The row and the sales follow the order as it now stands.
    for _ in 0..2 {
        read_model_subscription::<evento::Turso>(pool.clone())
            .run_once(&executor)
            .await
            .unwrap();
    }
    let row = order_by_id(&pool, TENANT, &order_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((row.total_cents, row.item_count), (810, 1));
    assert!(
        replacements_due(&pool, i64::MAX, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let lines: Vec<(String, i64, i64)> = pool
        .fetch_all(
            "SELECT name, quantity, amount_cents FROM orders_sale_lines
             WHERE tenant_id = ?1 AND order_id = ?2 ORDER BY line",
            (TENANT, order_id.as_str()),
        )
        .await
        .unwrap();
    assert_eq!(lines, vec![("Plate".to_owned(), 1, 900)]);
}

/// The money back for all an order holds cancels it: the hold goes back as
/// for any cancellation, and the order keeps what it was for.
#[tokio::test]
async fn a_refund_for_all_the_goods_cancels_the_order() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let order_id = place(&orders, &cart_id, checkout()).await.order_id;
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            now(),
        )
        .await
        .unwrap();

    let declined = orders
        .decline_replacement(SHOPPER, &order_id, &mug, None, now())
        .await
        .unwrap();
    let Declined::Cancelling(CancelPath::Release { payment_id }) = declined.clone() else {
        panic!("{declined:?}");
    };
    let again = orders
        .decline_replacement(SHOPPER, &order_id, &mug, None, now())
        .await
        .unwrap();
    assert_eq!(again, declined);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        order.pending_cancellation.as_ref().unwrap().reason,
        REPLACEMENT_REFUND_REASON
    );
    assert_eq!(order.lines.len(), 1);
    assert_eq!(order.total_cents, 1250);
    assert_eq!(order.replacements[0].accepted, None);

    orders
        .record_release(DASHBOARD, &order_id, &payment_id, "")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Cancelled);
}

/// What may be offered, and until when it may be answered.
#[tokio::test]
async fn an_offer_is_refused_when_it_cannot_be_honoured() {
    let (orders, catalog) = store().await;
    let (order_id, mug, plate) = held(&orders, &catalog).await;
    let cup = choice("cup", "Cup", 1000);

    for (choices, what) in [
        (vec![], "none"),
        (
            vec![
                cup.clone(),
                choice("a", "A", 1),
                choice("b", "B", 1),
                choice("c", "C", 1),
            ],
            "four",
        ),
        (vec![cup.clone(), cup.clone()], "twice the same"),
        (vec![choice(&mug, "Mug", 1250)], "the goods themselves"),
        (vec![choice("free", "Free", 0)], "priced at nothing"),
    ] {
        let refused = orders
            .offer_replacement(ALICE, &order_id, &mug, None, choices, now())
            .await;
        assert!(
            matches!(refused, Err(OrderError::InvalidReplacement)),
            "{what}: {refused:?}"
        );
    }
    let missing = orders
        .offer_replacement(ALICE, &order_id, "vase", None, vec![cup.clone()], now())
        .await;
    assert!(
        matches!(missing, Err(OrderError::LineNotFound)),
        "{missing:?}"
    );
    // Too late to wait for an answer and still buy the goods.
    let late = orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![cup.clone()],
            now() + HOLD_USUAL_SECS,
        )
        .await;
    assert!(matches!(late, Err(OrderError::HoldExpiring)), "{late:?}");

    let answer_before = orders
        .offer_replacement(ALICE, &order_id, &mug, None, vec![cup.clone()], now())
        .await
        .unwrap();
    let expired = orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, answer_before)
        .await;
    assert!(
        matches!(expired, Err(OrderError::ReplacementExpired)),
        "{expired:?}"
    );
    let expired = orders
        .decline_replacement(SHOPPER, &order_id, &mug, None, answer_before)
        .await;
    assert!(
        matches!(expired, Err(OrderError::ReplacementExpired)),
        "{expired:?}"
    );

    // Taken back: the supplier may be asked again, and nothing is answered.
    orders
        .withdraw_replacement(ALICE, &order_id, &mug, None)
        .await
        .unwrap();
    orders
        .withdraw_replacement(ALICE, &order_id, &mug, None)
        .await
        .unwrap();
    let gone = orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, now())
        .await;
    assert!(
        matches!(gone, Err(OrderError::NoReplacementOffered)),
        "{gone:?}"
    );
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.unfilled.len(), 1, "still missing, nothing offered");

    // Asked of the supplier again: what it could not fill is its to say
    // again, and nothing is replaced while it may have the order.
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.unfilled.is_empty());
    let bought = orders
        .offer_replacement(ALICE, &order_id, &plate, None, vec![cup.clone()], now())
        .await;
    assert!(
        matches!(bought, Err(OrderError::NotReplaceable)),
        "{bought:?}"
    );
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &plate, None, "aliexpress", "gone")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.unfilled.is_empty(), "the supplier may have the order");

    // It surely refused: goods may be replaced again, until the money is
    // taken.
    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "out of stock")
        .await
        .unwrap();
    orders
        .offer_replacement(ALICE, &order_id, &plate, None, vec![cup.clone()], now())
        .await
        .unwrap();
    orders
        .withdraw_replacement(ALICE, &order_id, &plate, None)
        .await
        .unwrap();
    capture(&orders, &order_id).await;
    let paid = orders
        .offer_replacement(ALICE, &order_id, &plate, None, vec![cup], now())
        .await;
    assert!(matches!(paid, Err(OrderError::NotReplaceable)), "{paid:?}");
}

/// What the order left follows what was sent: the cost of the product taken
/// in place, where the order kept its costs.
#[tokio::test]
async fn the_cost_kept_follows_the_product_sent() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    catalog.set_cost(ALICE, &mug, Some(400)).await.unwrap();
    let cart_id = cart_with(&orders, &mug, 2).await;
    let order_id = place(&orders, &cart_id, checkout()).await.order_id;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let costs = order.costs.as_ref().expect("the order keeps its costs");
    assert_eq!(costs.unit_costs, vec![Some(400)]);
    assert_eq!(order.profit_cents(), Some(2500 - 800));
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 900)],
            now(),
        )
        .await
        .unwrap();
    orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.costs.as_ref().unwrap().unit_costs, vec![Some(300)]);
    assert_eq!(order.profit_cents(), Some(1800 - 600));
}

/// The product taken in place leaves the shelf as many as it replaces, and
/// comes back with the order when it is cancelled.
#[tokio::test]
async fn the_product_taken_in_place_leaves_the_shelf() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cup = product(&catalog, "Cup", 1000, "EUR").await;
    catalog.set_stock(ALICE, &cup, None, 5).await.unwrap();
    let cart_id = cart_with(&orders, &mug, 2).await;
    let order_id = place(&orders, &cart_id, checkout()).await.order_id;
    let follow = async || {
        // Twice: delivery may repeat without the shelf drifting.
        for _ in 0..2 {
            timada_orders::stock_usage_subscription::<evento::Turso>(evento::Evento::new(
                executor.clone(),
            ))
            .run_once(&executor)
            .await
            .unwrap();
        }
    };
    let left = async || {
        catalog
            .load_stock(&cup, None)
            .await
            .unwrap()
            .unwrap()
            .on_hand
    };

    let sold = catalog.load_product(&cup).await.unwrap().unwrap();
    let choice =
        ReplacementChoice::of(&timada_catalog::Sellable::of(&sold), None, None, None).unwrap();
    orders
        .offer_replacement(ALICE, &order_id, &mug, None, vec![choice], now())
        .await
        .unwrap();
    follow().await;
    assert_eq!(left().await, 5, "offered is not taken");
    orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, &cup, None, now())
        .await
        .unwrap();
    follow().await;
    assert_eq!(left().await, 3);

    cancel(&orders, &order_id, "Changed their mind").await;
    follow().await;
    assert_eq!(left().await, 5);
}

/// A sales report counts what a supplier could not fill, cancelled orders
/// included, and what the replacements offered kept of it.
#[tokio::test]
async fn a_sales_report_counts_what_the_supplier_could_not_fill() {
    use timada_orders::{Period, sales_totals};

    let (executor, pool) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, plate) = held(&orders, &catalog).await;
    let totals = async || {
        for _ in 0..2 {
            read_model_subscription::<evento::Turso>(pool.clone())
                .run_once(&executor)
                .await
                .unwrap();
        }
        let ever = Period {
            from: 0,
            to: i64::MAX,
        };
        let total = sales_totals(&pool, TENANT, ever).await.unwrap().remove(0);
        (
            total.unfilled,
            total.replacements_offered,
            total.replacements_accepted,
            total.replacements_refunded,
        )
    };
    assert_eq!(totals().await, (0, 0, 0, 0));

    // Found missing twice, the same goods count once.
    for reason in ["gone", "still gone"] {
        orders
            .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", reason)
            .await
            .unwrap();
    }
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &plate, None, "aliexpress", "gone")
        .await
        .unwrap();
    assert_eq!(totals().await, (2, 0, 0, 0));

    let cup = choice("cup", "Cup", 1000);
    for goods in [&mug, &plate] {
        orders
            .offer_replacement(ALICE, &order_id, goods, None, vec![cup.clone()], now())
            .await
            .unwrap();
    }
    assert_eq!(totals().await, (2, 2, 0, 0));
    orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, now())
        .await
        .unwrap();
    orders
        .decline_replacement(SHOPPER, &order_id, &plate, None, now())
        .await
        .unwrap();
    assert_eq!(totals().await, (2, 2, 1, 1));

    // Cancelled, the order counts for no revenue, and still for what its
    // supplier could not fill.
    cancel(&orders, &order_id, "Changed their mind").await;
    assert_eq!(totals().await, (2, 2, 1, 1));
}

/// The read model names the orders that hold goods their supplier cannot
/// fill with nothing offered for them, while goods may still be replaced.
#[tokio::test]
async fn an_order_wants_replacements_until_they_are_offered() {
    let (executor, pool) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, plate) = held(&orders, &catalog).await;
    let wanted = async || {
        orders
            .load_order(&order_id)
            .await
            .unwrap()
            .unwrap()
            .replacements_wanted()
    };
    let listed = async || {
        read_model_subscription::<evento::Turso>(pool.clone())
            .run_once(&executor)
            .await
            .unwrap();
        orders_wanting_replacements(&pool, TENANT, 10)
            .await
            .unwrap()
    };
    assert_eq!(wanted().await, 0);
    assert!(listed().await.is_empty());

    for goods in [&mug, &plate] {
        orders
            .record_unfilled_line(DASHBOARD, &order_id, goods, None, "aliexpress", "gone")
            .await
            .unwrap();
    }
    assert_eq!(wanted().await, 2);
    assert_eq!(listed().await, vec![order_id.clone()]);
    assert!(
        orders_wanting_replacements(&pool, "another", 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Offered for one of the two: the other still wants its own.
    let cup = choice("cup", "Cup", 1000);
    orders
        .offer_replacement(ALICE, &order_id, &mug, None, vec![cup.clone()], now())
        .await
        .unwrap();
    assert_eq!(wanted().await, 1);
    assert_eq!(listed().await, vec![order_id.clone()]);
    orders
        .offer_replacement(ALICE, &order_id, &plate, None, vec![cup], now())
        .await
        .unwrap();
    assert_eq!(wanted().await, 0);
    assert!(listed().await.is_empty());

    // An offer taken back leaves its goods wanting again.
    orders
        .withdraw_replacement(ALICE, &order_id, &plate, None)
        .await
        .unwrap();
    assert_eq!(wanted().await, 1);
    assert_eq!(listed().await, vec![order_id.clone()]);

    // Cancelled, nothing of it is replaced any more.
    cancel(&orders, &order_id, "Changed their mind").await;
    assert_eq!(wanted().await, 0);
    assert!(listed().await.is_empty());

    // Read off the index of the orders that want some: no walk of the table.
    let plan: Vec<(i64, i64, i64, String)> = pool
        .fetch_all(
            &format!("EXPLAIN QUERY PLAN {ORDERS_WANTING_REPLACEMENTS}"),
            (TENANT, 10i64),
        )
        .await
        .unwrap();
    let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH")
                && line.contains("orders_orders_replacements_wanted")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
}
