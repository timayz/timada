//! Money that buys nothing goes back in two writes around the provider's:
//! a cart records that a payment is on its way back, and why, before the
//! provider is asked, then that it went; money taken for a cancelled order
//! goes back through the order the same way. What waits between the two is
//! what the sweep and the payments page read.

mod common;

use common::*;
use timada_orders::{
    Command, OrderError, PaymentAnswer, RefundProgress, RefundStanding, ReturnedPayment,
    cart_failed_returns, failed_returns, money_owed, payments_due, read_model_subscription,
    return_refunds_awaited, returns_due,
};

#[tokio::test]
async fn a_payment_goes_back_once_for_the_reason_asked_first() {
    let (executor, db) = executor_with_pool().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let (request_id, payment) = open_payment(&orders, &cart_id, checkout()).await;
    let read = async || {
        read_model_subscription::<evento::Turso>(db.clone())
            .run_once(&executor)
            .await
            .unwrap();
    };

    // A payment the cart never opened is nothing to give back, and one
    // nobody asked to give back is not recorded gone.
    assert!(matches!(
        orders
            .request_payment_return(DASHBOARD, &cart_id, "pi_other", "out_of_stock")
            .await,
        Err(OrderError::PaymentNotFound)
    ));
    assert!(matches!(
        orders
            .return_payment(DASHBOARD, &cart_id, &payment.payment_id, None)
            .await,
        Err(OrderError::PaymentNotFound)
    ));

    let pending = orders
        .request_payment_return(DASHBOARD, &cart_id, &payment.payment_id, "out_of_stock")
        .await
        .unwrap()
        .expect("on its way back");
    assert_eq!(pending.code, "out_of_stock");
    // Asked again, for another reason: the first one stands.
    assert_eq!(
        orders
            .request_payment_return(
                DASHBOARD,
                &cart_id,
                &payment.payment_id,
                "duplicate_payment"
            )
            .await
            .unwrap(),
        Some(pending.clone())
    );
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(cart.pending_return(&payment.payment_id), Some(&pending));
    assert_eq!(cart.return_requested_at(), Some(pending.requested_at));
    assert!(!cart.is_paying(), "nothing left to confirm");
    assert!(
        cart.lapsed_payments(u64::MAX, 0).is_empty(),
        "no card form to close"
    );
    // Meanwhile it makes no order.
    assert!(matches!(
        orders
            .place_order(DASHBOARD, &cart_id, payment.clone(), None)
            .await,
        Err(OrderError::PaymentNotFound)
    ));
    // The sweep finds it, and the shop has money held.
    read().await;
    let due = returns_due(&db, i64::MAX, 10).await.unwrap();
    assert_eq!(
        due.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        [cart_id.as_str()]
    );
    assert!(
        returns_due(&db, 0, 10).await.unwrap().is_empty(),
        "asked just now"
    );
    assert_eq!(money_owed(&db, TENANT).await.unwrap(), 1);

    orders
        .return_payment(DASHBOARD, &cart_id, &payment.payment_id, None)
        .await
        .unwrap();
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(
        cart.request(&request_id).unwrap().answer,
        Some(PaymentAnswer::Returned(Box::new(ReturnedPayment {
            payment_id: payment.payment_id.clone(),
            code: "out_of_stock".into(),
            refunded: false,
        })))
    );
    assert_eq!(cart.pending_return(&payment.payment_id), None);
    assert_eq!(cart.status(), "open");
    // Told twice, nothing more; asked again, it went already.
    orders
        .return_payment(DASHBOARD, &cart_id, &payment.payment_id, None)
        .await
        .unwrap();
    assert_eq!(
        orders
            .request_payment_return(DASHBOARD, &cart_id, &payment.payment_id, "out_of_stock")
            .await
            .unwrap(),
        None
    );
    read().await;
    assert!(returns_due(&db, i64::MAX, 10).await.unwrap().is_empty());
    assert_eq!(money_owed(&db, TENANT).await.unwrap(), 0);
}

#[tokio::test]
async fn a_second_payment_of_an_order_goes_back_and_the_first_never_does() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    // Two tabs, two payments opened before either was paid.
    let (_, first) = open_payment(&orders, &cart_id, checkout()).await;
    let (second_request, second) = open_payment(&orders, &cart_id, checkout()).await;
    orders
        .place_order(DASHBOARD, &cart_id, first.clone(), None)
        .await
        .unwrap();

    // The order's own payment goes back with the order, never so.
    assert!(matches!(
        orders
            .request_payment_return(DASHBOARD, &cart_id, &first.payment_id, "duplicate_payment")
            .await,
        Err(OrderError::PaymentNotFound)
    ));
    // The second one goes back, refunded: it had been taken.
    orders
        .request_payment_return(DASHBOARD, &cart_id, &second.payment_id, "duplicate_payment")
        .await
        .unwrap()
        .unwrap();
    orders
        .return_payment(DASHBOARD, &cart_id, &second.payment_id, Some("re_1".into()))
        .await
        .unwrap();
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    // The cart says the money was taken: a storefront words it so (#1088).
    assert_eq!(
        cart.returned_payment(&second.payment_id)
            .map(|r| (r.code.as_str(), r.refunded)),
        Some(("duplicate_payment", true))
    );
    assert!(matches!(
        cart.request(&second_request).unwrap().answer,
        Some(PaymentAnswer::Returned(_))
    ));
    assert_eq!(cart.status(), "ordered");
}

#[tokio::test]
async fn money_taken_for_a_cancelled_order_goes_back_through_it() {
    let (executor, db) = executor_with_pool().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let placed = place(&orders, &cart_id, checkout()).await;
    let paid_with = orders
        .load_order(&placed.order_id)
        .await
        .unwrap()
        .unwrap()
        .payment
        .payment_id;
    // Only for a cancelled order.
    assert!(matches!(
        orders
            .request_cancelled_refund(DASHBOARD, &placed.order_id, &paid_with, 1250)
            .await,
        Err(OrderError::InvalidRefund)
    ));
    cancel(&orders, &placed.order_id, "Out of stock").await;

    // The provider took the money anyway (by hand, in its own dashboard).
    assert!(matches!(
        orders
            .request_cancelled_refund(DASHBOARD, &placed.order_id, "pi_other", 1250)
            .await,
        Err(OrderError::PaymentNotFound)
    ));
    let pending = orders
        .request_cancelled_refund(DASHBOARD, &placed.order_id, &paid_with, 1250)
        .await
        .unwrap()
        .expect("asked for");
    assert_eq!(pending.amount_cents, 1250);
    assert_eq!(
        orders
            .request_cancelled_refund(DASHBOARD, &placed.order_id, &paid_with, 1250)
            .await
            .unwrap(),
        Some(pending.clone()),
        "the same key while it stands"
    );
    // The sweep finds the refund standing, and the shop has money held.
    read_model_subscription::<evento::Turso>(db.clone())
        .run_once(&executor)
        .await
        .unwrap();
    let due = payments_due(&db, 0, i64::MAX, 10).await.unwrap();
    assert!(due.iter().any(|row| row.id == placed.order_id), "{due:?}");
    assert_eq!(money_owed(&db, TENANT).await.unwrap(), 1);

    orders
        .record_refund(DASHBOARD, &placed.order_id, "re_1", pending.amount_cents)
        .await
        .unwrap();
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.refunded_cents, 1250);
    assert_eq!(order.pending_refund, None);
    assert_eq!(order.status, timada_orders::OrderStatus::Cancelled);
    assert_eq!(
        orders
            .request_cancelled_refund(DASHBOARD, &placed.order_id, &paid_with, 1250)
            .await
            .unwrap(),
        None,
        "it went back"
    );
    read_model_subscription::<evento::Turso>(db.clone())
        .run_once(&executor)
        .await
        .unwrap();
    assert_eq!(money_owed(&db, TENANT).await.unwrap(), 0);
}

#[tokio::test]
async fn what_is_held_or_owed_is_counted_until_it_is_settled() {
    let (executor, db) = executor_with_pool().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let owed = async || {
        read_model_subscription::<evento::Turso>(db.clone())
            .run_once(&executor)
            .await
            .unwrap();
        money_owed(&db, TENANT).await.unwrap()
    };
    assert_eq!(owed().await, 0);

    // A request being answered, a card form open, an order's money held.
    let asking = cart_with(&orders, &mug, 1).await;
    let asked = orders
        .request_checkout(SHOPPER, &asking, checkout())
        .await
        .unwrap();
    let paying = cart_with(&orders, &mug, 1).await;
    open_payment(&orders, &paying, checkout()).await;
    let held = cart_with(&orders, &mug, 1).await;
    let placed = place(&orders, &held, checkout()).await;
    assert_eq!(owed().await, 3);

    // Answered, closed, taken: nothing held any more. A paid order owes
    // nothing either.
    orders
        .refuse_payment_request(DASHBOARD, &asking, &asked, "payments_unavailable")
        .await
        .unwrap();
    let opened = orders.load_cart(&paying).await.unwrap().unwrap().requests[0]
        .payment()
        .unwrap()
        .payment_id
        .clone();
    orders
        .cancel_payment(DASHBOARD, &paying, &opened)
        .await
        .unwrap();
    capture(&orders, &placed.order_id).await;
    assert_eq!(owed().await, 0);
}

#[tokio::test]
async fn a_return_the_provider_refuses_for_good_is_settled() {
    let (executor, db) = executor_with_pool().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let (_, first) = open_payment(&orders, &cart_id, checkout()).await;
    let (_, second) = open_payment(&orders, &cart_id, checkout()).await;
    orders
        .place_order(DASHBOARD, &cart_id, first.clone(), None)
        .await
        .unwrap();
    // Nobody asked to give it back: nothing to refuse.
    assert!(matches!(
        orders
            .refuse_payment_return(DASHBOARD, &cart_id, &second.payment_id, "disputed")
            .await,
        Err(OrderError::PaymentNotFound)
    ));
    orders
        .request_payment_return(DASHBOARD, &cart_id, &second.payment_id, "duplicate_payment")
        .await
        .unwrap()
        .unwrap();
    orders
        .refuse_payment_return(
            DASHBOARD,
            &cart_id,
            &second.payment_id,
            " This charge is disputed. ",
        )
        .await
        .unwrap();

    // Settled: nothing more is tried, and the cart says what Stripe said.
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(cart.pending_return(&second.payment_id), None);
    assert_eq!(
        cart.return_refusal(&second.payment_id),
        Some("This charge is disputed.")
    );
    assert_eq!(
        cart.refused_returns(),
        [(second.payment_id.as_str(), "This charge is disputed.")]
    );
    assert_eq!(
        orders
            .request_payment_return(DASHBOARD, &cart_id, &second.payment_id, "duplicate_payment")
            .await
            .unwrap(),
        None
    );
    orders
        .refuse_payment_return(DASHBOARD, &cart_id, &second.payment_id, "again")
        .await
        .unwrap();
    orders
        .return_payment(DASHBOARD, &cart_id, &second.payment_id, None)
        .await
        .unwrap();
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(
        cart.return_refusal(&second.payment_id),
        Some("This charge is disputed.")
    );
    assert_eq!(cart.returned_payment(&second.payment_id), None);
    read_model_subscription::<evento::Turso>(db.clone())
        .run_once(&executor)
        .await
        .unwrap();
    assert!(returns_due(&db, i64::MAX, 10).await.unwrap().is_empty());
}

/// A payment given back by a refund is followed to that refund's end: on
/// its way keeps the cart, made lets it go, and a failure weeks later is
/// recorded on a cart dropped since, with who is owed the money (#1163).
#[tokio::test]
async fn the_refund_a_payment_went_back_by_is_followed_also_on_a_dropped_cart() {
    let (executor, db) = executor_with_pool().await;
    let orders = Command::new(executor.clone(), TENANT);
    let catalog = timada_catalog::Command::new(executor.clone(), TENANT);
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let (_, payment) = open_payment(&orders, &cart_id, checkout()).await;
    let read = async || {
        read_model_subscription::<evento::Turso>(db.clone())
            .run_once(&executor)
            .await
            .unwrap();
    };
    let record = async |refund_id: &str, progress: RefundProgress| {
        orders
            .record_return_refund(
                DASHBOARD,
                &cart_id,
                &payment.payment_id,
                refund_id,
                1250,
                "eur",
                &progress,
            )
            .await
            .unwrap()
    };
    let failed = || RefundProgress::Failed {
        reason: Some("declined".to_owned()),
    };
    let later = u64::MAX / 2;

    // Not given back yet: no refund to follow.
    assert!(!record("re_1", RefundProgress::Awaited).await);
    orders
        .request_payment_return(DASHBOARD, &cart_id, &payment.payment_id, "out_of_stock")
        .await
        .unwrap()
        .unwrap();
    orders
        .return_payment(
            DASHBOARD,
            &cart_id,
            &payment.payment_id,
            Some("re_1".into()),
        )
        .await
        .unwrap();
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    let refund = cart.return_refund(&payment.payment_id).unwrap();
    assert_eq!(refund.refund_id, "re_1");
    assert_eq!(refund.standing, RefundStanding::Made);
    // Another refund of the payment, made by hand say, is not the cart's;
    // one that stands made is not said made again.
    assert!(!record("re_other", failed()).await);
    assert!(!record("re_1", RefundProgress::Made).await);

    // On its way: the sweep finds the cart, which is not dropped meanwhile.
    assert!(record("re_1", RefundProgress::Awaited).await);
    assert!(!record("re_1", RefundProgress::Awaited).await);
    read().await;
    let awaited = return_refunds_awaited(&db, 10).await.unwrap();
    assert_eq!(awaited.len(), 1);
    assert_eq!(awaited[0].id, cart_id);
    assert!(
        !orders
            .expire_cart(DASHBOARD, &cart_id, later, 0)
            .await
            .unwrap()
    );

    // Made: nothing waits, and the cart goes once idle.
    assert!(record("re_1", RefundProgress::Made).await);
    read().await;
    assert!(return_refunds_awaited(&db, 10).await.unwrap().is_empty());
    assert!(failed_returns(&db, TENANT, 10).await.unwrap().is_empty());
    assert!(
        orders
            .expire_cart(DASHBOARD, &cart_id, later, 0)
            .await
            .unwrap()
    );
    assert!(orders.load_cart(&cart_id).await.unwrap().is_none());

    // The bank sends it back weeks later: the dropped cart still takes it.
    assert!(
        !orders
            .claim_return_failure_notice(DASHBOARD, &cart_id, &payment.payment_id)
            .await
            .unwrap()
    );
    assert!(record("re_1", failed()).await);
    assert!(!record("re_1", failed()).await);
    assert!(!record("re_1", RefundProgress::Made).await);
    assert!(orders.load_cart(&cart_id).await.unwrap().is_none());
    let cart = orders
        .load_cart_even_dropped(&cart_id)
        .await
        .unwrap()
        .unwrap();
    let refund = cart.return_refund(&payment.payment_id).unwrap();
    assert_eq!(refund.standing, RefundStanding::Failed);
    assert_eq!(refund.failure.as_deref(), Some("declined"));
    assert_eq!(
        (refund.amount_cents, refund.currency.as_str()),
        (1250, "EUR")
    );

    // Listed with who is owed it, the cart's own row being gone.
    read().await;
    let owed = failed_returns(&db, TENANT, 10).await.unwrap();
    assert_eq!(owed.len(), 1);
    assert_eq!(owed[0].cart_id, cart_id);
    assert_eq!(owed[0].payment_id, payment.payment_id);
    assert_eq!(owed[0].refund_id, "re_1");
    assert_eq!(owed[0].order_id, None);
    assert_eq!(owed[0].email, "ada@example.org");
    assert_eq!(
        (owed[0].amount_cents, owed[0].currency.as_str()),
        (1250, "EUR")
    );
    assert_eq!(owed[0].reason.as_deref(), Some("declined"));
    assert_eq!(
        cart_failed_returns(&db, TENANT, &cart_id).await.unwrap(),
        owed
    );
    assert!(failed_returns(&db, "other", 10).await.unwrap().is_empty());

    // The telling is taken once.
    assert!(
        orders
            .claim_return_failure_notice(DASHBOARD, &cart_id, &payment.payment_id)
            .await
            .unwrap()
    );
    assert!(
        !orders
            .claim_return_failure_notice(DASHBOARD, &cart_id, &payment.payment_id)
            .await
            .unwrap()
    );
}
