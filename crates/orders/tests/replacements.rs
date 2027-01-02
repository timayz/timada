mod common;

use common::*;
use evento::ProjectionAggregate;
use timada_core::db::Db;
use timada_core::page::PageFrom;
use timada_discounts::{CreateDiscount, DiscountValue};
use timada_orders::{
    CancelPath, Checkout, Declined, HOLD_USUAL_SECS, ORDERS_NOT_PLACED,
    ORDERS_WANTING_REPLACEMENTS, OrderError, OrderFilter, OrderStatus,
    REPLACEMENT_ANSWER_MARGIN_SECS, REPLACEMENT_REFUND_REASON, ReplacementChoice, SupplierOrder,
    UNSENT_COUNT, UNSENT_NOTICES_DUE, UNSENT_SINCE, Unsent, count_orders, order_by_id,
    orders_of_tenant, orders_wanting_replacements, read_model_subscription, replacements_due,
    unsent_count, unsent_notices_due, unsent_since,
};

/// The time a shop gives to answer once the money is taken.
const ANSWER_SECS: u64 = 7 * 24 * 60 * 60;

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
            ANSWER_SECS,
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
            ANSWER_SECS,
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
            ANSWER_SECS,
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
            ANSWER_SECS,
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
            .offer_replacement(ALICE, &order_id, &mug, None, choices, now(), ANSWER_SECS)
            .await;
        assert!(
            matches!(refused, Err(OrderError::InvalidReplacement)),
            "{what}: {refused:?}"
        );
    }
    let missing = orders
        .offer_replacement(
            ALICE,
            &order_id,
            "vase",
            None,
            vec![cup.clone()],
            now(),
            ANSWER_SECS,
        )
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
            ANSWER_SECS,
        )
        .await;
    assert!(matches!(late, Err(OrderError::HoldExpiring)), "{late:?}");

    let answer_before = orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![cup.clone()],
            now(),
            ANSWER_SECS,
        )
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
        .offer_replacement(
            ALICE,
            &order_id,
            &plate,
            None,
            vec![cup.clone()],
            now(),
            ANSWER_SECS,
        )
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
        .offer_replacement(
            ALICE,
            &order_id,
            &plate,
            None,
            vec![cup.clone()],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    orders
        .withdraw_replacement(ALICE, &order_id, &plate, None)
        .await
        .unwrap();
    capture(&orders, &order_id).await;
    let paid = orders
        .offer_replacement(
            ALICE,
            &order_id,
            &plate,
            None,
            vec![cup],
            now(),
            ANSWER_SECS,
        )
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
            ANSWER_SECS,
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
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice],
            now(),
            ANSWER_SECS,
        )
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
            .offer_replacement(
                ALICE,
                &order_id,
                goods,
                None,
                vec![cup.clone()],
                now(),
                ANSWER_SECS,
            )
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
        orders_wanting_replacements(&pool, TENANT, 7 * 86_400, 10)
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
        orders_wanting_replacements(&pool, "another", 7 * 86_400, 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Offered for one of the two: the other still wants its own.
    let cup = choice("cup", "Cup", 1000);
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![cup.clone()],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    assert_eq!(wanted().await, 1);
    assert_eq!(listed().await, vec![order_id.clone()]);
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &plate,
            None,
            vec![cup],
            now(),
            ANSWER_SECS,
        )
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
            (TENANT, 10i64, 7 * 86_400i64),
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

/// Places the order of the cart `cart_id`, whose goods AliExpress buys, its
/// money held.
async fn place_for_supplier(orders: &Orders, cart_id: &str, total: Option<u64>) -> String {
    let request_id = orders
        .request_checkout(
            SHOPPER,
            cart_id,
            Checkout {
                expected_total_cents: total,
                ..checkout()
            },
        )
        .await
        .unwrap();
    let mut pending = orders
        .pending_payment(cart_id, &request_id)
        .await
        .unwrap()
        .unwrap();
    pending.supplier = Some("aliexpress".into());
    let payment = timada_orders::Payment {
        provider: timada_orders::PROVIDER_STRIPE.into(),
        payment_id: format!("pi_{request_id}"),
        amount_cents: pending.total_cents,
        currency: pending.currency.clone(),
        capture_before: None,
    };
    orders
        .record_payment_request(
            DASHBOARD,
            cart_id,
            pending,
            timada_orders::OpenedPayment {
                provider: timada_orders::PROVIDER_STRIPE.into(),
                payment_id: payment.payment_id.clone(),
                client_secret: "secret".into(),
                publishable_key: "pk_test".into(),
            },
        )
        .await
        .unwrap();
    orders
        .place_order(DASHBOARD, cart_id, payment, None)
        .await
        .unwrap()
        .order_id
}

/// An order of two mugs and a plate, paid with the code TEN (10 % off:
/// 30.60 for 34.00 of goods), placed with its supplier and its money taken.
async fn paid(
    orders: &Orders,
    catalog: &Catalog,
    executor: &evento::Turso,
) -> (String, String, String) {
    let discounts = timada_discounts::Command::new(executor.clone(), TENANT);
    let mug = product(catalog, "Mug", 1250, "EUR").await;
    let plate = product(catalog, "Plate", 900, "EUR").await;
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
    let cart_id = cart_with(orders, &mug, 2).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&plate, None, 1))
        .await
        .unwrap();
    orders
        .apply_discount(SHOPPER, &cart_id, "TEN")
        .await
        .unwrap();
    let order_id = place_for_supplier(orders, &cart_id, Some(3060)).await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    capture(orders, &order_id).await;
    (order_id, mug, plate)
}

/// The supplier took the order, its money was taken, then it closed the
/// mugs: a cheaper product goes in their place at the price paid, the
/// order stays worth what was charged, and the difference is asked for as
/// a refund in the write that records the answer.
#[tokio::test]
async fn a_cheaper_replacement_on_a_paid_order_refunds_the_difference() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Paid);
    assert!(order.replaces_paid() && order.may_replace());

    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Closed.")
        .await
        .unwrap();
    // The time the shop gives, not a card's hold.
    let at = now();
    let due = orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            at,
            3 * 86_400,
        )
        .await
        .unwrap();
    assert_eq!(due, at + 3 * 86_400);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.replacement_due_at(), Some(due));
    assert_eq!(
        order.replacement_back_cents(&mug, None, Some(&choice("cup", "Cup", 1000))),
        450
    );
    assert_eq!(order.replacement_back_cents(&mug, None, None), 2250);

    orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, at)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    // Worth what was charged, the cup at the price paid for a mug.
    assert_eq!(order.total_cents, 3060);
    assert_eq!(order.paid_cents, 3060);
    assert_eq!(order.discount.as_ref().unwrap().amount_cents, 340);
    assert_eq!(order.lines.len(), 2);
    assert_eq!(order.lines[0].name, "Cup");
    assert_eq!(
        (order.lines[0].unit_amount_cents, order.lines[0].quantity),
        (1250, 2)
    );
    assert!(order.unfilled.is_empty() && order.replacement_offers.is_empty());
    // 5.00 less at full price, 4.50 of what was charged with the code.
    let pending = order
        .pending_refund
        .clone()
        .expect("the difference is asked for");
    assert_eq!(pending.amount_cents, 450);
    let [answer] = order.replacements.as_slice() else {
        panic!("{:?}", order.replacements);
    };
    // The refund is the answer's: what it gives back is for its goods.
    assert_eq!(pending.answer, Some(answer.version));
    assert!(answer.paid && answer.by_shopper);
    assert_eq!(answer.back_cents, 450);
    assert_eq!(answer.replaced.len(), 1);
    assert_eq!(answer.replaced[0].name, "Mug");
    assert_eq!(answer.replaced_discount_cents, 250);

    // Told twice: the answer stands, and no second refund is asked for.
    orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, at)
        .await
        .unwrap();
    orders
        .record_refund(DASHBOARD, &order_id, "re_1", pending.amount_cents)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.refunded_cents, 450);
    assert_eq!(order.outstanding_cents(), 2610);
    assert!(order.pending_refund.is_none());
    assert_eq!(order.status, OrderStatus::Paid);
    // Recorded as the answer's refund; one a member gives afterwards, as
    // an amount, is nobody's goods.
    assert_eq!(order.refunds[0].answer, Some(order.replacements[0].version));
    let asked = orders.request_refund(ALICE, &order_id, 100).await.unwrap();
    assert_eq!(asked.answer, None);
    orders
        .record_refund(DASHBOARD, &order_id, "re_2", 100)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.refunds[1].answer, None);
}

/// The mugs of a paid order were replaced by cheaper cups and the
/// difference refunded; the supplier closes the cups too. `again` is
/// offered in their place.
async fn cups_closed_too(orders: &Orders, order_id: &str, mug: &str, again: ReplacementChoice) {
    let at = now();
    orders
        .offer_replacement(
            ALICE,
            order_id,
            mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            at,
            ANSWER_SECS,
        )
        .await
        .unwrap();
    orders
        .accept_replacement(SHOPPER, order_id, mug, None, "cup", None, at)
        .await
        .unwrap();
    orders
        .record_refund(DASHBOARD, order_id, "re_1", 450)
        .await
        .unwrap();
    orders
        .record_unfilled_line(DASHBOARD, order_id, "cup", None, "aliexpress", "Closed.")
        .await
        .unwrap();
    orders
        .offer_replacement(ALICE, order_id, "cup", None, vec![again], at, ANSWER_SECS)
        .await
        .unwrap();
}

/// The product taken in place runs out too. The shopper was already given
/// the difference back for it: what is left to give back for those goods
/// is what they were charged less that difference, and nothing for
/// another product at the price of the first replacement (#1080).
#[tokio::test]
async fn goods_replaced_twice_on_a_paid_order_give_back_no_more_than_they_were_charged() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    cups_closed_too(&orders, &order_id, &mug, choice("bowl", "Bowl", 1000)).await;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    // Two mugs at 12.50 charged 22.50 with the code; 4.50 went back.
    assert_eq!(
        order.replacement_back_cents("cup", None, Some(&choice("bowl", "Bowl", 1000))),
        0
    );
    assert_eq!(
        order.replacement_back_cents("cup", None, Some(&choice("jar", "Jar", 1900))),
        0
    );
    assert_eq!(
        order.replacement_back_cents("cup", None, Some(&choice("lid", "Lid", 800))),
        360
    );
    assert_eq!(order.replacement_back_cents("cup", None, None), 1800);

    orders
        .decline_replacement(SHOPPER, &order_id, "cup", None, now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let pending = order.pending_refund.clone().expect("asked for");
    assert_eq!(pending.amount_cents, 1800);
    assert_eq!(order.refunded_cents + pending.amount_cents, 2250);
    assert_eq!(order.replacements[1].back_cents, 1800);
    // The documents take back the cups as they were invoiced: at the
    // price paid for the mugs.
    assert_eq!(order.replacements[1].replaced[0].unit_amount_cents, 1250);
}

/// Replaced a second time by a cheaper product still, then closed again:
/// each answer gives back what the one before left, and the three
/// together what the goods were charged.
#[tokio::test]
async fn a_cheaper_replacement_of_a_replacement_refunds_the_difference_once() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    cups_closed_too(&orders, &order_id, &mug, choice("lid", "Lid", 800)).await;
    orders
        .accept_replacement(SHOPPER, &order_id, "cup", None, "lid", None, now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    // 2.00 less a unit than the cups, 3.60 of what was charged.
    assert_eq!(order.pending_refund.as_ref().unwrap().amount_cents, 360);
    assert_eq!(order.lines[0].name, "Lid");
    assert_eq!(order.lines[0].unit_amount_cents, 1250);
    orders
        .record_refund(DASHBOARD, &order_id, "re_2", 360)
        .await
        .unwrap();
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            "lid",
            None,
            vec![choice("bowl", "Bowl", 1000)],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.replacement_back_cents("lid", None, None), 1440);
    orders
        .decline_replacement(SHOPPER, &order_id, "lid", None, now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let pending = order.pending_refund.clone().expect("asked for");
    assert_eq!(order.refunded_cents + pending.amount_cents, 2250);
    assert_eq!(order.total_cents, 3060, "what was charged");
}

/// Cups taken in place of the mugs left the order, refunded; cups taken
/// later in place of the plate are other goods: what went back for the
/// first is not counted against them.
#[tokio::test]
async fn what_went_back_for_goods_that_left_is_not_counted_against_others_of_the_same_name() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, plate) = paid(&orders, &catalog, &executor).await;
    cups_closed_too(&orders, &order_id, &mug, choice("bowl", "Bowl", 1000)).await;
    orders
        .decline_replacement(SHOPPER, &order_id, "cup", None, now())
        .await
        .unwrap();
    orders
        .record_refund(DASHBOARD, &order_id, "re_2", 1800)
        .await
        .unwrap();
    // The plate at 9.00, charged 8.10: a cup at 8.00 gives 0.90 back.
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &plate,
            None,
            vec![choice("cup", "Cup", 800)],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    orders
        .accept_replacement(SHOPPER, &order_id, &plate, None, "cup", None, now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.pending_refund.as_ref().unwrap().amount_cents, 90);
    // A lid at 7.00 in place of that cup: 0.90 more, the 4.50 and the
    // 18.00 of the mugs' cups left with them.
    assert_eq!(
        order.replacement_back_cents("cup", None, Some(&choice("lid", "Lid", 700))),
        90
    );
}

/// A dearer product on a paid order is sent at the price paid: nothing
/// moves but the goods.
#[tokio::test]
async fn a_dearer_replacement_on_a_paid_order_moves_no_money() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("jar", "Jar", 1900)],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    orders
        .accept_replacement(ALICE, &order_id, &mug, None, "jar", None, now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.total_cents, 3060);
    assert_eq!(order.lines[0].name, "Jar");
    assert_eq!(order.lines[0].unit_amount_cents, 1250);
    assert!(order.pending_refund.is_none());
    assert_eq!(order.replacements[0].back_cents, 0);
    assert!(order.replacements[0].paid);
}

/// The money back for some goods of a paid order: they leave it, what they
/// were charged is asked for as a refund, and the order settles one refund
/// at a time.
#[tokio::test]
async fn a_refund_for_some_goods_of_a_paid_order_is_asked_for_with_the_answer() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, plate) = paid(&orders, &catalog, &executor).await;
    for goods in [&mug, &plate] {
        orders
            .offer_replacement(
                ALICE,
                &order_id,
                goods,
                None,
                vec![choice("cup", "Cup", 800)],
                now(),
                ANSWER_SECS,
            )
            .await
            .unwrap();
    }
    let declined = orders
        .decline_replacement(SHOPPER, &order_id, &mug, None, now())
        .await
        .unwrap();
    assert_eq!(declined, Declined::Dropped);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.total_cents, 3060, "what was charged");
    assert_eq!(order.lines.len(), 1);
    assert_eq!(order.lines[0].name, "Plate");
    // 25.00 of mugs, 22.50 charged with the code.
    assert_eq!(order.pending_refund.as_ref().unwrap().amount_cents, 2250);
    assert_eq!(order.replacements[0].back_cents, 2250);
    assert_eq!(order.replacements[0].replaced.len(), 1);

    // The plate's answer waits for that refund: a cheaper cup would ask
    // for another.
    let waits = orders
        .accept_replacement(SHOPPER, &order_id, &plate, None, "cup", None, now())
        .await;
    assert!(matches!(waits, Err(OrderError::RefundPending)), "{waits:?}");
    orders
        .record_refund(DASHBOARD, &order_id, "re_1", 2250)
        .await
        .unwrap();
    // The plate was all that was left: taking the money back for it too
    // cancels the order, and the cancellation refunds what is outstanding.
    let declined = orders
        .decline_replacement(SHOPPER, &order_id, &plate, None, now())
        .await
        .unwrap();
    assert_eq!(declined, Declined::Cancelling(CancelPath::Refund));
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.pending_refund.is_none(), "the cancellation's to ask");
    assert_eq!(
        order.pending_cancellation.as_ref().unwrap().reason,
        REPLACEMENT_REFUND_REASON
    );
    assert_eq!(order.outstanding_cents(), 810);
}

/// Nobody answers an offer made on a paid order: past its time the goods
/// are refunded as if the shopper had taken their money back, and the rest
/// of the order goes on. An order whose money is only held is not settled
/// so.
#[tokio::test]
async fn an_unanswered_offer_on_a_paid_order_refunds_the_goods_alone() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    let at = now();
    let due = orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            at,
            86_400,
        )
        .await
        .unwrap();
    let early = orders
        .expire_replacement(DASHBOARD, &order_id, &mug, None, due - 1)
        .await
        .unwrap();
    assert_eq!(early, None);
    // Past its time the shopper's own answer is refused, the sweep's taken.
    let late = orders
        .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, due)
        .await;
    assert!(
        matches!(late, Err(OrderError::ReplacementExpired)),
        "{late:?}"
    );
    let expired = orders
        .expire_replacement(DASHBOARD, &order_id, &mug, None, due)
        .await
        .unwrap();
    assert_eq!(expired, Some(Declined::Dropped));
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Paid);
    assert_eq!(order.lines.len(), 1);
    assert_eq!(order.pending_refund.as_ref().unwrap().amount_cents, 2250);
    assert_eq!(order.replacements[0].answered_by, DASHBOARD);
    assert!(!order.replacements[0].by_shopper);
    assert!(order.pending_cancellation.is_none());
    // Nothing left to settle so.
    let again = orders
        .expire_replacement(DASHBOARD, &order_id, &mug, None, due)
        .await
        .unwrap();
    assert_eq!(again, None);

    // Held: the host cancels it whole instead.
    let (held_id, held_mug, _) = held(&orders, &catalog).await;
    orders
        .offer_replacement(
            ALICE,
            &held_id,
            &held_mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    let not_so = orders
        .expire_replacement(DASHBOARD, &held_id, &held_mug, None, u64::MAX)
        .await
        .unwrap();
    assert_eq!(not_so, None);
}

/// Goods a supplier could not fill when a paid order was first tried are
/// for it to say again at the next try: an order may be paid before its
/// supplier has it, and what a later try bought is no longer missing
/// (#1123).
#[tokio::test]
async fn goods_a_supplier_lacked_for_a_paid_order_are_its_to_say_again_at_the_next_try() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    // The supplier took nothing: the order is paid, and not placed.
    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "None left.")
        .await
        .unwrap();
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "None left.")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.replacements_wanted(), 1);
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.unfilled.is_empty());
    assert_eq!(order.replacements_wanted(), 0);

    // Refused, told again, tried again: the same.
    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "None left.")
        .await
        .unwrap();
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "None left.")
        .await
        .unwrap();
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.unfilled.is_empty());
}

/// Goods a supplier closed its order for, once it had taken it, stay
/// missing on a paid order when it is asked again.
#[tokio::test]
async fn goods_missing_from_a_paid_order_stay_so_when_the_supplier_is_asked_again() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    // The supplier took the order (`paid`): nothing said it refused.
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Closed.")
        .await
        .unwrap();
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.unfilled.len(), 1);
    assert_eq!(order.replacements_wanted(), 1);
}

/// A paid order holds mugs the supplier closed and a plate of the shop's.
/// While the shopper is offered something else for the mugs, the order is
/// not marked fulfilled for the plate that left: it would end the choice
/// and the refund promised past the time to answer (#1081). Past that
/// time the mugs are refunded as promised, and the order then leaves.
#[tokio::test]
async fn an_order_is_not_fulfilled_while_a_replacement_is_offered() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Closed.")
        .await
        .unwrap();
    let at = now();
    let due = orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            at,
            ANSWER_SECS,
        )
        .await
        .unwrap();

    let left = orders.fulfil_order(ALICE, &order_id, None, None).await;
    assert!(
        matches!(left, Err(OrderError::ReplacementPending)),
        "{left:?}"
    );
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Paid);
    // The promise stands: the choice, and the date past which it is settled.
    assert!(order.may_replace());
    assert_eq!(order.replacement_due_at(), Some(due));

    // Nobody answered: the mugs are refunded, the rest goes on.
    let settled = orders
        .expire_replacement(DASHBOARD, &order_id, &mug, None, due)
        .await
        .unwrap();
    assert_eq!(settled, Some(Declined::Dropped));
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.pending_refund.as_ref().unwrap().amount_cents, 2250);
    assert!(order.may_leave().is_ok());
    orders
        .fulfil_order(ALICE, &order_id, Some("6A1".to_owned()), None)
        .await
        .unwrap();
    // What was asked for before it left is still recorded.
    orders
        .record_refund(DASHBOARD, &order_id, "re_1", 2250)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Fulfilled);
    assert_eq!(order.refunded_cents, 2250);
}

/// Goods told missing with nothing offered for them hold the order back
/// too: nothing was promised yet, but once it left nothing could be given
/// back for them. A member who offers nothing takes them out, which
/// refunds them as a shopper taking their money back would have.
#[tokio::test]
async fn goods_told_missing_are_settled_before_the_order_leaves() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, plate) = paid(&orders, &catalog, &executor).await;
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Closed.")
        .await
        .unwrap();
    let left = orders.fulfil_order(ALICE, &order_id, None, None).await;
    assert!(matches!(left, Err(OrderError::GoodsMissing)), "{left:?}");

    // Not goods anybody said were missing.
    let other = orders.refund_missing(ALICE, &order_id, &plate, None).await;
    assert!(matches!(other, Err(OrderError::LineNotFound)), "{other:?}");
    // An offer standing is answered, or taken back, first.
    let at = now();
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            at,
            ANSWER_SECS,
        )
        .await
        .unwrap();
    let offered = orders.refund_missing(ALICE, &order_id, &mug, None).await;
    assert!(
        matches!(offered, Err(OrderError::ReplacementPending)),
        "{offered:?}"
    );
    orders
        .withdraw_replacement(ALICE, &order_id, &mug, None)
        .await
        .unwrap();
    // Taken back, the mugs are still missing.
    let left = orders.fulfil_order(ALICE, &order_id, None, None).await;
    assert!(matches!(left, Err(OrderError::GoodsMissing)), "{left:?}");

    let taken_out = orders
        .refund_missing(ALICE, &order_id, &mug, None)
        .await
        .unwrap();
    assert_eq!(taken_out, Declined::Dropped);
    // Told twice, the first stands.
    let again = orders
        .refund_missing(ALICE, &order_id, &mug, None)
        .await
        .unwrap();
    assert_eq!(again, Declined::Dropped);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.unfilled.is_empty());
    assert_eq!(order.lines.len(), 1);
    assert_eq!(order.pending_refund.as_ref().unwrap().amount_cents, 2250);
    let [answer] = order.replacements.as_slice() else {
        panic!("{:?}", order.replacements);
    };
    assert!(answer.paid && !answer.by_shopper && answer.accepted.is_none());
    assert_eq!(answer.back_cents, 2250);
    // Never offered: a sales report counts them missing and refunded.
    let tally = order.replacement_tally();
    assert_eq!((tally.unfilled, tally.refunded), (1, 1));

    orders
        .fulfil_order(ALICE, &order_id, None, None)
        .await
        .unwrap();
}

/// Goods told missing that are all the order holds, taken out by a member
/// with nothing offered: the order is cancelled whole, its hold given back.
#[tokio::test]
async fn missing_goods_that_are_the_whole_order_cancel_it_when_taken_out() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 2).await;
    let order_id = place(&orders, &cart_id, checkout()).await.order_id;
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Gone.")
        .await
        .unwrap();
    let taken_out = orders
        .refund_missing(ALICE, &order_id, &mug, None)
        .await
        .unwrap();
    assert!(
        matches!(taken_out, Declined::Cancelling(CancelPath::Release { .. })),
        "{taken_out:?}"
    );
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        order.pending_cancellation.as_ref().unwrap().reason,
        timada_orders::MISSING_GOODS_REASON
    );
}

/// An order of two mugs a supplier is to send, its money taken at once
/// (iDEAL and the like): nothing was asked of the supplier yet.
async fn taken_at_once(orders: &Orders, catalog: &Catalog) -> (String, String) {
    let mug = product(catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(orders, &mug, 2).await;
    let request_id = orders
        .request_checkout(SHOPPER, &cart_id, checkout())
        .await
        .unwrap();
    let mut pending = orders
        .pending_payment(&cart_id, &request_id)
        .await
        .unwrap()
        .unwrap();
    pending.supplier = Some("aliexpress".into());
    let payment = timada_orders::Payment {
        provider: timada_orders::PROVIDER_STRIPE.into(),
        payment_id: format!("pi_{request_id}"),
        amount_cents: pending.total_cents,
        currency: pending.currency.clone(),
        capture_before: None,
    };
    orders
        .record_payment_request(
            DASHBOARD,
            &cart_id,
            pending,
            timada_orders::OpenedPayment {
                provider: timada_orders::PROVIDER_STRIPE.into(),
                payment_id: payment.payment_id.clone(),
                client_secret: "secret".into(),
                publishable_key: "pk_test".into(),
            },
        )
        .await
        .unwrap();
    let order_id = orders
        .place_order(DASHBOARD, &cart_id, payment, None)
        .await
        .unwrap()
        .order_id;
    capture(orders, &order_id).await;
    (order_id, mug)
}

/// Goods a supplier closed its order for, on an order whose money was
/// taken, do not wait for ever for the shop to offer something: past the
/// time it gives they are refunded, as a shopper taking their money back
/// would have, and the rest of the order goes on (#1096).
#[tokio::test]
async fn goods_nobody_sends_are_refunded_once_the_shop_s_time_is_over() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    let load = async || orders.load_order(&order_id).await.unwrap().unwrap();
    // Placed and paid, nothing missing: it waits for nothing.
    assert_eq!(load().await.unsent(), None);
    assert_eq!(load().await.unsent_notice_due_at(), None);

    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Closed.")
        .await
        .unwrap();
    let order = load().await;
    let found_at = order.unfilled[0].found_at;
    assert_eq!(order.unsent(), Some((Unsent::Goods, found_at)));
    assert_eq!(
        order.unsent_due_at(ANSWER_SECS),
        Some(found_at + ANSWER_SECS)
    );
    // The merchants are told at once, and once.
    assert_eq!(order.unsent_notice_due_at(), Some(found_at));
    let told = orders
        .claim_unsent_notice(DASHBOARD, &order_id, found_at)
        .await
        .unwrap();
    assert_eq!(told, Some((Unsent::Goods, found_at)));
    let again = orders
        .claim_unsent_notice(DASHBOARD, &order_id, u64::MAX)
        .await
        .unwrap();
    assert_eq!(again, None);
    // Told again for another reason: missing since it was first told.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Gone.")
        .await
        .unwrap();
    let order = load().await;
    assert_eq!(order.unfilled[0].reason, "Gone.");
    assert_eq!(order.unsent(), Some((Unsent::Goods, found_at)));
    assert_eq!(order.unsent_notice_due_at(), None);

    // Not before its time.
    let early = orders
        .expire_missing(
            DASHBOARD,
            &order_id,
            &mug,
            None,
            found_at + ANSWER_SECS - 1,
            ANSWER_SECS,
        )
        .await
        .unwrap();
    assert_eq!(early, None);

    // While the shopper is choosing, their answer is what is waited for.
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    assert_eq!(load().await.unsent(), None);
    let offered = orders
        .expire_missing(DASHBOARD, &order_id, &mug, None, u64::MAX, ANSWER_SECS)
        .await
        .unwrap();
    assert_eq!(offered, None);
    // The offer taken back, the shop's time starts over.
    orders
        .withdraw_replacement(ALICE, &order_id, &mug, None)
        .await
        .unwrap();
    let order = load().await;
    let since = order.unfilled[0].waiting_since;
    assert!(since > found_at, "{since} > {found_at}");
    assert_eq!(order.unsent(), Some((Unsent::Goods, since)));
    // Nothing new was found: nobody is told again.
    assert_eq!(order.unsent_notice_due_at(), None);
    let early = orders
        .expire_missing(
            DASHBOARD,
            &order_id,
            &mug,
            None,
            found_at + ANSWER_SECS,
            ANSWER_SECS,
        )
        .await
        .unwrap();
    assert_eq!(early, None);

    let expired = orders
        .expire_missing(
            DASHBOARD,
            &order_id,
            &mug,
            None,
            since + ANSWER_SECS,
            ANSWER_SECS,
        )
        .await
        .unwrap();
    assert_eq!(expired, Some(Declined::Dropped));
    let order = load().await;
    assert_eq!(order.status, OrderStatus::Paid);
    assert_eq!(order.lines.len(), 1);
    assert_eq!(order.pending_refund.as_ref().unwrap().amount_cents, 2250);
    assert_eq!(order.replacements[0].answered_by, DASHBOARD);
    assert!(order.pending_cancellation.is_none());
    // Its supplier has the rest: nothing waits any more.
    assert_eq!(order.unsent(), None);
    let again = orders
        .expire_missing(DASHBOARD, &order_id, &mug, None, u64::MAX, ANSWER_SECS)
        .await
        .unwrap();
    assert_eq!(again, None);

    // An order whose money is only held ends with its hold.
    let (held_id, held_mug, _) = held(&orders, &catalog).await;
    orders
        .record_unfilled_line(DASHBOARD, &held_id, &held_mug, None, "aliexpress", "Gone.")
        .await
        .unwrap();
    let held_order = orders.load_order(&held_id).await.unwrap().unwrap();
    assert_eq!(held_order.unsent(), None);
    let not_so = orders
        .expire_missing(DASHBOARD, &held_id, &held_mug, None, u64::MAX, 0)
        .await
        .unwrap();
    assert_eq!(not_so, None);
}

/// Goods a member bought on the supplier's own site are known here once
/// they say so (#1249): the order then waits for nothing, where it was
/// told as not placed and cancelled and refunded once the shop's time was
/// over, its goods on their way. Said by mistake, it is taken back, and
/// the shop's time counts again.
#[tokio::test]
async fn a_paid_order_bought_by_hand_waits_for_nothing() {
    let (orders, catalog) = store().await;
    let (order_id, _) = taken_at_once(&orders, &catalog).await;
    let load = async || orders.load_order(&order_id).await.unwrap().unwrap();
    let paid_at = load().await.paid_at.unwrap();
    assert_eq!(load().await.unsent(), Some((Unsent::Order, paid_at)));

    orders
        .record_bought_by_hand(
            ALICE,
            &order_id,
            "aliexpress",
            " 8201234567890123 ",
            "The shop was not connected that day.",
        )
        .await
        .unwrap();
    let order = load().await;
    assert_eq!(order.supplier_order, SupplierOrder::Started);
    assert!(!order.supplier_attempt_open);
    let said = order.bought_by_hand.clone().unwrap();
    assert_eq!(said.by, ALICE);
    assert_eq!(said.supplier_order_id.as_deref(), Some("8201234567890123"));
    assert_eq!(said.note, "The shop was not connected that day.");
    // Nobody is told, nothing ends it, and the shopper no longer cancels.
    assert_eq!(order.unsent(), None);
    assert_eq!(order.unsent_notice_due_at(), None);
    assert!(!order.cancellable_by_shopper());
    let swept = orders
        .expire_unordered(DASHBOARD, &order_id, u64::MAX, 0)
        .await
        .unwrap();
    assert_eq!(swept, None);
    assert_eq!(load().await.status, OrderStatus::Paid);

    // Said again the same writes nothing; a corrected number does.
    let version = order.aggregate_version().unwrap();
    orders
        .record_bought_by_hand(
            ALICE,
            &order_id,
            "aliexpress",
            "8201234567890123",
            "The shop was not connected that day.",
        )
        .await
        .unwrap();
    assert_eq!(load().await.aggregate_version().unwrap(), version);
    orders
        .record_bought_by_hand(ALICE, &order_id, "aliexpress", "", "")
        .await
        .unwrap();
    let order = load().await;
    assert!(order.aggregate_version().unwrap() > version);
    assert_eq!(
        order.bought_by_hand.as_ref().unwrap().supplier_order_id,
        None
    );

    // Taken back: as before it was said, the time counted from now.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    orders
        .take_back_bought_by_hand(ALICE, &order_id, "aliexpress")
        .await
        .unwrap();
    let order = load().await;
    assert_eq!(order.bought_by_hand, None);
    assert_eq!(order.supplier_order, SupplierOrder::None);
    let taken_back_at = order.supplier_none_at.unwrap();
    assert!(taken_back_at > paid_at);
    assert_eq!(order.unsent(), Some((Unsent::Order, taken_back_at)));
    assert!(order.cancellable_by_shopper());
    let version = order.aggregate_version().unwrap();
    orders
        .take_back_bought_by_hand(ALICE, &order_id, "aliexpress")
        .await
        .unwrap();
    assert_eq!(load().await.aggregate_version().unwrap(), version);

    // While the supplier is asked from here, or may have what it was
    // asked for, it is the supplier's to tell.
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let asking = orders
        .record_bought_by_hand(ALICE, &order_id, "aliexpress", "", "")
        .await;
    assert!(
        matches!(asking, Err(OrderError::PlacedFromHere)),
        "{asking:?}"
    );
    orders
        .record_supplier_uncertainty(DASHBOARD, &order_id, "aliexpress", "No answer")
        .await
        .unwrap();
    let there = orders
        .record_bought_by_hand(ALICE, &order_id, "aliexpress", "", "")
        .await;
    assert!(
        matches!(there, Err(OrderError::PlacedFromHere)),
        "{there:?}"
    );
    // Ruled out, it may be said again; and an order bought by hand is not
    // placed from here too, which would buy it twice, until that is taken
    // back.
    orders
        .rule_out_supplier_order(ALICE, &order_id, "aliexpress")
        .await
        .unwrap();
    orders
        .record_bought_by_hand(ALICE, &order_id, "aliexpress", "82", "")
        .await
        .unwrap();
    assert_eq!(load().await.unsent(), None);
    let twice = orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await;
    assert!(matches!(twice, Err(OrderError::BoughtByHand)), "{twice:?}");
    assert!(load().await.bought_by_hand.is_some());
    orders
        .take_back_bought_by_hand(ALICE, &order_id, "aliexpress")
        .await
        .unwrap();
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
}

/// Goods a supplier could not fill are no longer missing once a member
/// bought the order by hand, and an offer that waits for the shopper is
/// answered first: what they take is not what was bought.
#[tokio::test]
async fn goods_bought_by_hand_are_no_longer_missing() {
    let (orders, catalog) = store().await;
    let (order_id, mug) = taken_at_once(&orders, &catalog).await;
    let load = async || orders.load_order(&order_id).await.unwrap().unwrap();
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Gone.")
        .await
        .unwrap();
    assert!(matches!(load().await.unsent(), Some((Unsent::Goods, _))));
    orders
        .record_bought_by_hand(
            ALICE,
            &order_id,
            "aliexpress",
            "",
            "Found at another seller.",
        )
        .await
        .unwrap();
    let order = load().await;
    assert!(order.unfilled.is_empty());
    assert_eq!(order.unsent(), None);
    // An order that left is no longer anybody's to say.
    orders
        .fulfil_order(ALICE, &order_id, None, None)
        .await
        .unwrap();
    let left = orders
        .record_bought_by_hand(ALICE, &order_id, "aliexpress", "1", "")
        .await;
    assert!(matches!(left, Err(OrderError::OrderFulfilled)), "{left:?}");
}

/// An order whose money was taken at checkout and whose supplier was never
/// given it, or refused it, is cancelled and refunded once the shop's time
/// is over: with a card the hold would have lapsed (#1096).
#[tokio::test]
async fn a_paid_order_its_supplier_never_took_is_cancelled_once_the_shop_s_time_is_over() {
    let (orders, catalog) = store().await;
    let (order_id, _) = taken_at_once(&orders, &catalog).await;
    let load = async || orders.load_order(&order_id).await.unwrap().unwrap();
    let order = load().await;
    let paid_at = order.paid_at.unwrap();
    assert_eq!(order.unsent(), Some((Unsent::Order, paid_at)));
    // A shop that places its orders itself is told after a day only.
    let later = paid_at + timada_orders::UNSENT_NOTICE_AFTER_SECS;
    assert_eq!(order.unsent_notice_due_at(), Some(later));
    let told = orders
        .claim_unsent_notice(DASHBOARD, &order_id, later - 1)
        .await
        .unwrap();
    assert_eq!(told, None);

    // Being asked of the supplier, or taken by it: the supplier's to send.
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    assert_eq!(load().await.unsent(), None);
    let placed = orders
        .expire_unordered(DASHBOARD, &order_id, u64::MAX, 0)
        .await
        .unwrap();
    assert_eq!(placed, None);

    // Refused: the time counts from the refusal, and the merchants are
    // told at once.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "No.")
        .await
        .unwrap();
    let order = load().await;
    let refused_at = order.supplier_refused_at.unwrap();
    assert!(refused_at > paid_at);
    assert_eq!(order.unsent(), Some((Unsent::Order, refused_at)));
    assert_eq!(order.unsent_notice_due_at(), Some(refused_at));
    let told = orders
        .claim_unsent_notice(DASHBOARD, &order_id, refused_at)
        .await
        .unwrap();
    assert_eq!(told, Some((Unsent::Order, refused_at)));
    assert_eq!(load().await.unsent_notice_due_at(), None);

    let early = orders
        .expire_unordered(
            DASHBOARD,
            &order_id,
            refused_at + ANSWER_SECS - 1,
            ANSWER_SECS,
        )
        .await
        .unwrap();
    assert_eq!(early, None);
    let expired = orders
        .expire_unordered(DASHBOARD, &order_id, refused_at + ANSWER_SECS, ANSWER_SECS)
        .await
        .unwrap();
    assert_eq!(expired, Some(CancelPath::Refund));
    let order = load().await;
    assert_eq!(
        order.pending_cancellation.as_ref().unwrap().reason,
        timada_orders::NOT_ORDERED_REASON
    );
    // Being cancelled: it waits for nothing but its refund.
    assert_eq!(order.unsent(), None);
    let again = orders
        .expire_unordered(DASHBOARD, &order_id, u64::MAX, 0)
        .await
        .unwrap();
    assert_eq!(again, None);
}

/// Goods the supplier lacked when an order paid at checkout was to be
/// placed, and that are all it held: past the shop's time the order is
/// cancelled, its money to be refunded.
#[tokio::test]
async fn missing_goods_that_are_a_whole_paid_order_cancel_it_once_the_shop_s_time_is_over() {
    let (orders, catalog) = store().await;
    let (order_id, mug) = taken_at_once(&orders, &catalog).await;
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Gone.")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let found_at = order.unfilled[0].found_at;
    assert_eq!(order.unsent(), Some((Unsent::Goods, found_at)));
    // The goods are what is settled, not the order as one nobody placed.
    let not_so = orders
        .expire_unordered(DASHBOARD, &order_id, u64::MAX, 0)
        .await
        .unwrap();
    assert_eq!(not_so, None);
    let expired = orders
        .expire_missing(
            DASHBOARD,
            &order_id,
            &mug,
            None,
            found_at + ANSWER_SECS,
            ANSWER_SECS,
        )
        .await
        .unwrap();
    assert_eq!(expired, Some(Declined::Cancelling(CancelPath::Refund)));
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        order.pending_cancellation.as_ref().unwrap().reason,
        timada_orders::UNSENT_GOODS_REASON
    );
    assert_eq!(order.unsent(), None);
}

/// The read model names the orders that wait with nothing on its way: for
/// the sweep that ends them, the one that tells the merchants, and the
/// list of orders, each read off an index of its own.
#[tokio::test]
async fn the_read_model_names_the_orders_nobody_sends() {
    let (executor, pool) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    let (other_id, _) = taken_at_once(&orders, &catalog).await;
    let project = async || {
        read_model_subscription::<evento::Turso>(pool.clone())
            .run_once(&executor)
            .await
            .unwrap();
    };
    let ids = |rows: Vec<timada_orders::UnsentOrder>| -> Vec<String> {
        rows.into_iter().map(|row| row.id).collect()
    };
    let waiting = OrderFilter::default().unsent(true);
    project().await;
    // Only the one nobody gave its supplier, told about after a day.
    let far = i64::MAX;
    assert_eq!(
        ids(unsent_since(&pool, far, 10).await.unwrap()),
        std::slice::from_ref(&other_id)
    );
    assert!(
        unsent_notices_due(&pool, now() as i64, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        ids(unsent_notices_due(&pool, far, 10).await.unwrap()),
        std::slice::from_ref(&other_id)
    );
    assert_eq!(unsent_count(&pool, TENANT).await.unwrap(), 1);
    assert_eq!(unsent_count(&pool, "another").await.unwrap(), 0);

    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Closed.")
        .await
        .unwrap();
    project().await;
    assert_eq!(unsent_since(&pool, far, 10).await.unwrap().len(), 2);
    assert!(unsent_since(&pool, 0, 10).await.unwrap().is_empty());
    assert_eq!(
        ids(unsent_notices_due(&pool, now() as i64, 10).await.unwrap()),
        std::slice::from_ref(&order_id)
    );
    assert_eq!(count_orders(&pool, TENANT, &waiting).await.unwrap(), 2);
    let listed = orders_of_tenant(&pool, TENANT, &waiting, PageFrom::First, 10)
        .await
        .unwrap()
        .rows;
    let what = |id: &str| {
        listed
            .iter()
            .find(|row| row.id == id)
            .and_then(|row| row.unsent())
    };
    assert_eq!(what(&order_id), Some(Unsent::Goods));
    assert_eq!(what(&other_id), Some(Unsent::Order));
    let paid_ones = waiting.status(Some(OrderStatus::Fulfilled));
    assert_eq!(count_orders(&pool, TENANT, &paid_ones).await.unwrap(), 0);

    // Told, then settled: neither sweep is given it again.
    let found_at = orders
        .load_order(&order_id)
        .await
        .unwrap()
        .unwrap()
        .unfilled[0]
        .found_at;
    orders
        .claim_unsent_notice(DASHBOARD, &order_id, found_at)
        .await
        .unwrap()
        .unwrap();
    project().await;
    assert!(
        unsent_notices_due(&pool, now() as i64, 10)
            .await
            .unwrap()
            .is_empty()
    );
    orders
        .expire_missing(DASHBOARD, &order_id, &mug, None, u64::MAX, 0)
        .await
        .unwrap()
        .unwrap();
    project().await;
    assert_eq!(
        ids(unsent_since(&pool, far, 10).await.unwrap()),
        std::slice::from_ref(&other_id)
    );
    assert_eq!(unsent_count(&pool, TENANT).await.unwrap(), 1);

    // Each read off the index written for it: no walk of the table.
    for (statement, index) in [
        (UNSENT_SINCE, "orders_orders_unsent_since"),
        (UNSENT_NOTICES_DUE, "orders_orders_unsent_notice"),
    ] {
        let plan: Vec<(i64, i64, i64, String)> = pool
            .fetch_all(&format!("EXPLAIN QUERY PLAN {statement}"), (far, 10i64))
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
    let plan: Vec<(i64, i64, i64, String)> = pool
        .fetch_all(&format!("EXPLAIN QUERY PLAN {UNSENT_COUNT}"), (TENANT,))
        .await
        .unwrap();
    let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH") && line.contains("orders_orders_unsent")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
    // The paid orders nobody placed, which an agent is told (#1157).
    let plan: Vec<(i64, i64, i64, String)> = pool
        .fetch_all(
            &format!("EXPLAIN QUERY PLAN {ORDERS_NOT_PLACED}"),
            (TENANT, 25),
        )
        .await
        .unwrap();
    let plan: Vec<String> = plan.into_iter().map(|(_, _, _, detail)| detail).collect();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH") && line.contains("orders_orders_unsent")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|line| line.contains("SCAN")), "{plan:?}");
}

/// An order of `quantity` of a product at `unit_cents` and a plate at
/// 9.00, under a code taking `bps` off, its money held.
async fn held_with_code(
    executor: &evento::Turso,
    quantity: u32,
    unit_cents: u64,
    bps: u32,
) -> (Orders, String, String) {
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    timada_discounts::Command::new(executor.clone(), TENANT)
        .create_discount(
            ALICE,
            CreateDiscount {
                code: "CODE".into(),
                value: DiscountValue::Percent(bps),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mug = product(&catalog, "Mug", unit_cents, "EUR").await;
    let plate = product(&catalog, "Plate", 900, "EUR").await;
    let cart_id = cart_with(&orders, &mug, quantity).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&plate, None, 1))
        .await
        .unwrap();
    orders
        .apply_discount(SHOPPER, &cart_id, "CODE")
        .await
        .unwrap();
    let order_id = place(&orders, &cart_id, checkout()).await.order_id;
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Gone.")
        .await
        .unwrap();
    (orders, order_id, mug)
}

/// With a discount code on an order whose money is only held, what an offer
/// tells the shopper a cheaper product takes off is what accepting it then
/// takes off: the code keeps its share of the goods left.
#[tokio::test]
async fn a_held_order_under_a_code_loses_what_the_offer_told() {
    // Two mugs at 12.50 and a plate at 9.00, 10 % off; a cup at 10.00.
    // Then one at 50.00 and the plate, 20 % off; one at 30.00.
    for (quantity, unit_cents, bps, cup_cents, less) in
        [(2, 1250, 1000, 1000, 450), (1, 5000, 2000, 3000, 1600)]
    {
        let (executor, _) = executor_with_pool().await;
        let (orders, order_id, mug) = held_with_code(&executor, quantity, unit_cents, bps).await;
        let cup = choice("cup", "Cup", cup_cents);
        orders
            .offer_replacement(
                ALICE,
                &order_id,
                &mug,
                None,
                vec![cup.clone()],
                now(),
                ANSWER_SECS,
            )
            .await
            .unwrap();
        let before = orders.load_order(&order_id).await.unwrap().unwrap();
        let told = before.replacement_less_cents(&mug, None, Some(&cup));
        assert_eq!(told, less);
        orders
            .accept_replacement(SHOPPER, &order_id, &mug, None, "cup", None, now())
            .await
            .unwrap();
        let after = orders.load_order(&order_id).await.unwrap().unwrap();
        assert_eq!(before.total_cents - after.total_cents, told);
        assert_eq!(after.payment.amount_cents, after.total_cents);
        assert_eq!(after.replacements[0].back_cents, told);
    }
}

/// The same for goods that leave a held order under a code: what is told
/// is what the order then loses, and nothing for goods that are all of it.
#[tokio::test]
async fn goods_leaving_a_held_order_under_a_code_take_off_what_was_told() {
    let (executor, _) = executor_with_pool().await;
    let (orders, order_id, mug) = held_with_code(&executor, 2, 1250, 1000).await;
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 1000)],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    let before = orders.load_order(&order_id).await.unwrap().unwrap();
    let told = before.replacement_less_cents(&mug, None, None);
    assert_eq!(told, 2250);
    orders
        .decline_replacement(ALICE, &order_id, &mug, None, now())
        .await
        .unwrap();
    let after = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(before.total_cents - after.total_cents, told);
    // The plate is all that is left: taking it out cancels the order.
    assert_eq!(
        after.replacement_less_cents(&after.lines[0].product_id, None, None),
        0
    );
}

/// A paid order of A at 20.00 (cost 8.00) and B at 30.00 (cost 15.00),
/// placed with its supplier and its money taken. The order, A and B.
async fn paid_a_and_b(orders: &Orders, catalog: &Catalog) -> (String, String, String) {
    let a = product(catalog, "A", 2000, "EUR").await;
    let b = product(catalog, "B", 3000, "EUR").await;
    catalog.set_cost(ALICE, &a, Some(800)).await.unwrap();
    catalog.set_cost(ALICE, &b, Some(1500)).await.unwrap();
    let cart_id = cart_with(orders, &a, 1).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&b, None, 1))
        .await
        .unwrap();
    let request_id = orders
        .request_checkout(SHOPPER, &cart_id, checkout())
        .await
        .unwrap();
    let mut pending = orders
        .pending_payment(&cart_id, &request_id)
        .await
        .unwrap()
        .unwrap();
    pending.supplier = Some("aliexpress".into());
    let payment = timada_orders::Payment {
        provider: timada_orders::PROVIDER_STRIPE.into(),
        payment_id: format!("pi_{request_id}"),
        amount_cents: pending.total_cents,
        currency: pending.currency.clone(),
        capture_before: None,
    };
    orders
        .record_payment_request(
            DASHBOARD,
            &cart_id,
            pending,
            timada_orders::OpenedPayment {
                provider: timada_orders::PROVIDER_STRIPE.into(),
                payment_id: payment.payment_id.clone(),
                client_secret: "secret".into(),
                publishable_key: "pk_test".into(),
            },
        )
        .await
        .unwrap();
    let order_id = orders
        .place_order(DASHBOARD, &cart_id, payment, None)
        .await
        .unwrap()
        .order_id;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    capture(orders, &order_id).await;
    (order_id, a, b)
}

/// What the sales report holds of each line of the shop's orders: the
/// product's name and what the line left.
async fn line_profits_told(executor: &evento::Turso, db: &Db) -> Vec<(String, Option<i64>)> {
    timada_orders::read_model_subscription::<evento::Turso>(db.clone())
        .run_once(executor)
        .await
        .unwrap();
    db.fetch_all(
        "SELECT name, profit_cents FROM orders_sale_lines WHERE tenant_id = ?1 ORDER BY name",
        (TENANT,),
    )
    .await
    .unwrap()
}

/// The supplier closes B of a paid order and the shopper takes the 30.00
/// back: A, which stays, left the 12.00 it left as sold, not the 42.00 of
/// a total that still holds what went back for B (#1082).
#[tokio::test]
async fn a_line_that_stays_does_not_earn_what_went_back_for_one_that_left() {
    let (executor, db) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, a, b) = paid_a_and_b(&orders, &catalog).await;
    let sold = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(sold.line_profits(), Some(vec![1200, 1500]));
    assert_eq!(
        line_profits_told(&executor, &db).await,
        vec![("A".to_owned(), Some(1200)), ("B".to_owned(), Some(1500))]
    );

    orders
        .record_unfilled_line(DASHBOARD, &order_id, &b, None, "aliexpress", "Closed.")
        .await
        .unwrap();
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &b,
            None,
            vec![choice("cup", "Cup", 3000)],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    orders
        .decline_replacement(SHOPPER, &order_id, &b, None, now())
        .await
        .unwrap();
    let after = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(after.total_cents, 5000, "what was charged");
    assert_eq!(after.pending_refund.as_ref().unwrap().amount_cents, 3000);
    assert_eq!(after.charged_for_goods_gone(), 3000);
    assert_eq!(after.line_profits(), Some(vec![1200]));
    // The order's own profit is as it was sold, less B's goods: the
    // refund comes off it where it is told.
    assert_eq!(after.profit_cents(), Some(5000 - 800));
    assert_eq!(
        line_profits_told(&executor, &db).await,
        vec![("A".to_owned(), Some(1200))]
    );
    // A, replaced in its turn by a cheaper product at the price paid,
    // still shares what the lines the order holds were charged.
    orders
        .record_refund(DASHBOARD, &order_id, "re_1", 3000)
        .await
        .unwrap();
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &a, None, "aliexpress", "Closed.")
        .await
        .unwrap();
    let mut cup = choice("cup", "Cup", 1500);
    cup.unit_cost_cents = Some(500);
    orders
        .offer_replacement(ALICE, &order_id, &a, None, vec![cup], now(), ANSWER_SECS)
        .await
        .unwrap();
    orders
        .accept_replacement(SHOPPER, &order_id, &a, None, "cup", None, now())
        .await
        .unwrap();
    let after = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(after.charged_for_goods_gone(), 3000);
    // Sent at the 20.00 paid, for goods that cost 5.00: the 5.00 of
    // difference is a refund of the order's.
    assert_eq!(after.line_profits(), Some(vec![1500]));
}

/// With a discount code: what went back for the goods that left is what
/// they were charged, the code's share taken off, and the line that stays
/// keeps the share of the total it had.
#[tokio::test]
async fn goods_that_left_a_discounted_order_take_what_they_were_charged() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let (order_id, mug, _) = paid(&orders, &catalog, &executor).await;
    // Two mugs at 12.50 and a plate at 9.00, 10 % off: 30.60.
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.charged_for_goods_gone(), 0);
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &mug,
            None,
            vec![choice("cup", "Cup", 800)],
            now(),
            ANSWER_SECS,
        )
        .await
        .unwrap();
    orders
        .decline_replacement(SHOPPER, &order_id, &mug, None, now())
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.total_cents, 3060);
    // 25.00 of mugs, 22.50 charged with the code: 8.10 is the plate's.
    assert_eq!(order.charged_for_goods_gone(), 2250);
}

/// Goods of a held order found missing, and its money taken by hand days
/// later: the shop has its days from the payment, not from when the goods
/// were found.
#[tokio::test]
async fn goods_missing_before_the_money_was_taken_wait_from_the_payment() {
    let (executor, _) = executor_with_pool().await;
    let orders = timada_orders::Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 2).await;
    let order_id = place_for_supplier(&orders, &cart_id, None).await;
    orders
        .record_unfilled_line(DASHBOARD, &order_id, &mug, None, "aliexpress", "Gone.")
        .await
        .unwrap();
    let found_at = orders
        .load_order(&order_id)
        .await
        .unwrap()
        .unwrap()
        .unfilled[0]
        .found_at;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    capture(&orders, &order_id).await;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let paid_at = order.paid_at.unwrap();
    assert!(paid_at > found_at);
    assert_eq!(order.missing_since(&order.unfilled[0]), paid_at);
    assert_eq!(order.unsent(), Some((Unsent::Goods, paid_at)));
    // Counted from when they were found, it would be over by now.
    let over = found_at + ANSWER_SECS;
    let expired = orders
        .expire_missing(DASHBOARD, &order_id, &mug, None, over, ANSWER_SECS)
        .await
        .unwrap();
    assert_eq!(expired, None);
    let expired = orders
        .expire_missing(
            DASHBOARD,
            &order_id,
            &mug,
            None,
            paid_at + ANSWER_SECS,
            ANSWER_SECS,
        )
        .await
        .unwrap();
    assert!(expired.is_some());
}
