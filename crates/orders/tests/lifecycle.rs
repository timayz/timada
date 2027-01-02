mod common;

use common::*;
use evento::ProjectionAggregate;
use timada_orders::aggregator::ParcelTracked;
use timada_orders::{
    CancelPath, CaptureClaim, Checkpoint, HOLD_EXPIRED_REASON, HOLD_MARGIN_SECS,
    HOLD_REMINDER_BEFORE_SECS, HOLD_USUAL_SECS, OrderError, OrderState, OrderStatus, ParcelNews,
    ParcelStatus, ParcelStep, RefundProgress, RefundStanding, Released, SupplierOrder, shipment_id,
};

async fn held(orders: &Orders, catalog: &Catalog) -> String {
    let mug = product(catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(orders, &mug, 1).await;
    place(orders, &cart_id, checkout()).await.order_id
}

async fn paid(orders: &Orders, catalog: &Catalog) -> String {
    let order_id = held(orders, catalog).await;
    capture(orders, &order_id).await;
    order_id
}

#[tokio::test]
async fn a_paid_order_is_fulfilled() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;

    let bad_link = orders
        .fulfil_order(
            ALICE,
            &order_id,
            Some("6A123".into()),
            Some("not a link".into()),
        )
        .await;
    assert!(
        matches!(bad_link, Err(OrderError::InvalidTrackingUrl)),
        "{bad_link:?}"
    );
    orders
        .fulfil_order(
            ALICE,
            &order_id,
            Some(" 6A123 ".into()),
            Some(" https://carrier.example/6A123 ".into()),
        )
        .await
        .unwrap();
    orders
        .fulfil_order(ALICE, &order_id, None, None)
        .await
        .unwrap();

    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Fulfilled);
    assert_eq!(order.tracking.as_deref(), Some("6A123"));
    assert_eq!(
        order.tracking_url.as_deref(),
        Some("https://carrier.example/6A123")
    );
    assert!(order.fulfilled_at.is_some());
    assert_eq!(order.fulfilled_by.as_deref(), Some(ALICE));
    // The store API answers with this state: a member's id stays out of it.
    let answered = serde_json::to_value(&order).unwrap();
    assert!(answered.get("fulfilled_at").is_some());
    assert!(answered.get("fulfilled_by").is_none());

    let late = orders
        .request_cancellation(ALICE, &order_id, "changed my mind".into(), false)
        .await;
    assert!(matches!(late, Err(OrderError::NotCancellable)), "{late:?}");
}

/// The order exists once the money is held: nothing can be refunded and
/// nothing leaves before it is taken, and taking it goes in two steps, so
/// only the one who asked speaks to the provider.
#[tokio::test]
async fn a_held_payment_is_taken_once() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;

    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Authorized);
    assert!(order.may_capture());
    assert!(!order.awaits_supplier(), "the shop holds the goods");
    let refund = orders.request_refund(ALICE, &order_id, 100).await;
    assert!(
        matches!(refund, Err(OrderError::PaymentNotCaptured)),
        "{refund:?}"
    );
    let early = orders.fulfil_order(ALICE, &order_id, None, None).await;
    assert!(
        matches!(early, Err(OrderError::PaymentNotCaptured)),
        "{early:?}"
    );

    let claim = orders.request_capture(DASHBOARD, &order_id).await.unwrap();
    let CaptureClaim::Claimed(pending) = claim else {
        panic!("the first to ask claims it: {claim:?}");
    };
    assert_eq!(pending.payment_id, order.payment.payment_id);
    assert_eq!(pending.amount_cents, 1250);
    assert_eq!(pending.requested_by, DASHBOARD);
    // Another node, or the merchant, asking meanwhile: told, not asked again.
    let again = orders.request_capture(ALICE, &order_id).await.unwrap();
    assert!(matches!(again, CaptureClaim::Pending(_)), "{again:?}");
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.payment_state(), "capturing");
    assert!(!order.may_capture());

    // The provider refused: recorded, and it may be asked again.
    orders
        .record_capture_failure(DASHBOARD, &order_id, "Your card was declined.")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.payment_state(), "capture_failed");
    assert_eq!(
        order.capture_failure.as_deref(),
        Some("Your card was declined.")
    );
    assert!(order.pending_capture.is_none());
    // A failure with nothing asked is nothing.
    orders
        .record_capture_failure(DASHBOARD, &order_id, "late")
        .await
        .unwrap();
    let claim = orders.request_capture(ALICE, &order_id).await.unwrap();
    assert!(matches!(claim, CaptureClaim::Claimed(_)), "{claim:?}");

    let wrong = orders
        .record_payment(DASHBOARD, &order_id, "pi_other", 1250)
        .await;
    assert!(
        matches!(wrong, Err(OrderError::PaymentNotFound)),
        "{wrong:?}"
    );
    orders
        .record_payment(DASHBOARD, &order_id, &order.payment.payment_id, 1250)
        .await
        .unwrap();
    // Told twice (the webhook after the capture): the same order.
    orders
        .record_payment(DASHBOARD, &order_id, &order.payment.payment_id, 1250)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Paid);
    assert_eq!(order.paid_cents, 1250);
    assert!(order.paid_at.is_some());
    assert_eq!(order.capture_failure, None);
    assert_eq!(order.outstanding_cents(), 1250);
    let done = orders.request_capture(ALICE, &order_id).await.unwrap();
    assert_eq!(done, CaptureClaim::Paid);
}

/// A held order is cancelled by giving its hold back: the reason and the
/// person of the request are what `Cancelled` says, written with the
/// release, and nothing can take the money any more.
#[tokio::test]
async fn a_held_order_is_cancelled_by_releasing_its_hold() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;

    let bare = orders
        .request_cancellation(ALICE, &order_id, "  ".into(), false)
        .await;
    assert!(matches!(bare, Err(OrderError::InvalidReason)), "{bare:?}");
    let path = orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        path,
        CancelPath::Release {
            payment_id: order.payment.payment_id.clone()
        }
    );
    // Asked again before it is settled: the same path, nothing more written.
    let again = orders
        .request_cancellation(SHOPPER, &order_id, "again".into(), false)
        .await
        .unwrap();
    assert_eq!(again, path);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Authorized, "not cancelled yet");
    assert_eq!(
        order
            .pending_cancellation
            .as_ref()
            .map(|asked| asked.requested_by.as_str()),
        Some(ALICE)
    );
    let taken = orders.request_capture(DASHBOARD, &order_id).await;
    assert!(
        matches!(taken, Err(OrderError::CancellationPending)),
        "{taken:?}"
    );
    let shipped = orders.fulfil_order(ALICE, &order_id, None, None).await;
    assert!(shipped.is_err(), "{shipped:?}");

    orders
        .record_release(DASHBOARD, &order_id, &order.payment.payment_id, "")
        .await
        .unwrap();
    orders
        .record_release(DASHBOARD, &order_id, &order.payment.payment_id, "")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Cancelled);
    assert_eq!(order.cancel_reason.as_deref(), Some("Out of stock"));
    assert!(order.released_at.is_some());
    assert_eq!(order.payment_state(), "released");
    assert!(order.pending_cancellation.is_none());
    assert_eq!(order.refunded_cents, 0, "nothing was taken");

    let late = orders.request_capture(DASHBOARD, &order_id).await;
    assert!(matches!(late, Err(OrderError::OrderCancelled)), "{late:?}");
    let paid = orders
        .record_payment(DASHBOARD, &order_id, &order.payment.payment_id, 1250)
        .await;
    assert!(matches!(paid, Err(OrderError::OrderCancelled)), "{paid:?}");
    let done = orders
        .request_cancellation(ALICE, &order_id, "again".into(), false)
        .await
        .unwrap();
    assert_eq!(done, CancelPath::Done);
}

/// The provider dropped the hold on its own: the order is cancelled with
/// the reason given, by whoever recorded it.
#[tokio::test]
async fn a_lapsed_hold_cancels_the_order() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();

    orders
        .record_release(
            DASHBOARD,
            &order_id,
            &order.payment.payment_id,
            HOLD_EXPIRED_REASON,
        )
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Cancelled);
    assert_eq!(order.cancel_reason.as_deref(), Some(HOLD_EXPIRED_REASON));

    // A taken payment is not released: there is nothing held.
    let order_id = paid(&orders, &catalog).await;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let released = orders
        .record_release(DASHBOARD, &order_id, &order.payment.payment_id, "")
        .await;
    assert!(
        matches!(released, Err(OrderError::NotCancellable)),
        "{released:?}"
    );
}

/// The provider dropped the hold while the supplier may have the order: it
/// may be shipping, so nothing cancels the order but the merchant. The hold
/// is recorded gone, once, and the cancellation they ask for settles it.
#[tokio::test]
async fn a_dropped_hold_leaves_an_order_the_supplier_may_have_to_the_merchant() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let payment_id = order.payment.payment_id.clone();

    let released = orders
        .record_release(DASHBOARD, &order_id, &payment_id, HOLD_EXPIRED_REASON)
        .await
        .unwrap();
    assert_eq!(released, Released::KeptOpen);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Authorized, "not cancelled");
    assert!(order.released_at.is_some());
    assert_eq!(order.payment_state(), "released");
    assert_eq!(order.cancel_reason, None);
    let version = order.aggregate_version().unwrap();

    // Told again (the webhook, the sweep): nothing more.
    let again = orders
        .record_release(DASHBOARD, &order_id, &payment_id, HOLD_EXPIRED_REASON)
        .await
        .unwrap();
    assert_eq!(again, Released::KeptOpen);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.aggregate_version().unwrap(), version);
    // Nothing is held any more: nothing to take, nothing to buy with it.
    let taken = orders.request_capture(DASHBOARD, &order_id).await;
    assert!(
        matches!(taken, Err(OrderError::OrderCancelled)),
        "{taken:?}"
    );
    let bought = orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await;
    assert!(
        matches!(bought, Err(OrderError::OrderCancelled)),
        "{bought:?}"
    );

    // The merchant settles it with the supplier and cancels it.
    let path = orders
        .request_cancellation(ALICE, &order_id, "Cancelled on AliExpress".into(), true)
        .await
        .unwrap();
    assert_eq!(
        path,
        CancelPath::Release {
            payment_id: payment_id.clone()
        }
    );
    let released = orders
        .record_release(DASHBOARD, &order_id, &payment_id, "")
        .await
        .unwrap();
    assert_eq!(released, Released::Cancelled);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Cancelled);
    assert_eq!(
        order.cancel_reason.as_deref(),
        Some("Cancelled on AliExpress")
    );
    assert!(order.pending_cancellation.is_none());

    // The supplier surely refused it: a dropped hold cancels the order again.
    let order_id = held(&orders, &catalog).await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "No delivery to FR")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let released = orders
        .record_release(
            DASHBOARD,
            &order_id,
            &order.payment.payment_id,
            HOLD_EXPIRED_REASON,
        )
        .await
        .unwrap();
    assert_eq!(released, Released::Cancelled);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Cancelled);
    assert_eq!(order.cancel_reason.as_deref(), Some(HOLD_EXPIRED_REASON));
}

/// The provider is asked one thing at a time: a cancellation waits for a
/// capture in flight, then takes the refund path.
#[tokio::test]
async fn a_capture_in_flight_holds_off_a_cancellation() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;
    orders.request_capture(DASHBOARD, &order_id).await.unwrap();

    let early = orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
        .await;
    assert!(
        matches!(early, Err(OrderError::CapturePending)),
        "{early:?}"
    );

    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    orders
        .record_payment(DASHBOARD, &order_id, &order.payment.payment_id, 1250)
        .await
        .unwrap();
    let path = orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
        .await
        .unwrap();
    assert_eq!(path, CancelPath::Refund);
}

/// A taken payment is refunded before the order is cancelled; the key the
/// provider is asked with is fixed on the order first, so a retry makes the
/// same refund.
#[tokio::test]
async fn a_paid_order_is_refunded_then_cancelled() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;

    let path = orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
        .await
        .unwrap();
    assert_eq!(path, CancelPath::Refund);
    let shipped = orders.fulfil_order(ALICE, &order_id, None, None).await;
    assert!(
        matches!(shipped, Err(OrderError::CancellationPending)),
        "{shipped:?}"
    );

    let none = orders.request_refund(ALICE, &order_id, 0).await;
    assert!(matches!(none, Err(OrderError::InvalidRefund)), "{none:?}");
    let too_much = orders.request_refund(ALICE, &order_id, 1251).await;
    assert!(
        matches!(too_much, Err(OrderError::InvalidRefund)),
        "{too_much:?}"
    );
    // Not cancelled while money is outstanding.
    let unpaid_back = orders.complete_cancellation(&order_id).await;
    assert!(
        matches!(unpaid_back, Err(OrderError::InvalidRefund)),
        "{unpaid_back:?}"
    );
    let pending = orders.request_refund(ALICE, &order_id, 1250).await.unwrap();
    assert_eq!(pending.amount_cents, 1250);
    assert!(pending.idempotency_key.contains(&order_id), "{pending:?}");
    // Asked again (a retry, another node): the same key, not a second refund.
    let again = orders.request_refund(ALICE, &order_id, 500).await.unwrap();
    assert_eq!(again.idempotency_key, pending.idempotency_key);
    assert_eq!(again.amount_cents, 1250);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        order.pending_refund.as_ref().unwrap().payment_id,
        order.payment.payment_id
    );

    // Not cancelled while the money is not known to be on its way.
    let early = orders.complete_cancellation(&order_id).await;
    assert!(matches!(early, Err(OrderError::RefundPending)), "{early:?}");

    // The provider's word settles it; the order is then cancelled.
    orders
        .record_refund(ALICE, &order_id, "re_1", 1250)
        .await
        .unwrap();
    orders
        .record_refund(ALICE, &order_id, "re_1", 1250)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.pending_refund.is_none());
    assert_eq!(order.outstanding_cents(), 0);
    assert_eq!(order.refunded_cents, 1250, "the same refund counts once");
    orders.complete_cancellation(&order_id).await.unwrap();
    orders.complete_cancellation(&order_id).await.unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Cancelled);
    assert_eq!(order.cancel_reason.as_deref(), Some("Out of stock"));
    assert_eq!(order.released_at, None);
    // Nothing outstanding: nothing more to ask for.
    let spent = orders.request_refund(ALICE, &order_id, 1).await;
    assert!(matches!(spent, Err(OrderError::InvalidRefund)), "{spent:?}");
    let fulfilled = orders.fulfil_order(ALICE, &order_id, None, None).await;
    assert!(
        matches!(fulfilled, Err(OrderError::OrderCancelled)),
        "{fulfilled:?}"
    );
    let missing = orders
        .fulfil_order(ALICE, "no-such-order", None, None)
        .await;
    assert!(
        matches!(missing, Err(OrderError::OrderNotFound)),
        "{missing:?}"
    );

    // An order that left is not refunded this way.
    let left = paid(&orders, &catalog).await;
    orders.fulfil_order(ALICE, &left, None, None).await.unwrap();
    let late = orders.request_refund(ALICE, &left, 100).await;
    assert!(matches!(late, Err(OrderError::NotCancellable)), "{late:?}");
}

/// Ordering the goods from the supplier is written on the order first, on
/// every try: an order to the supplier and a cancellation never cross, and
/// once the supplier may have the order, cancelling it means saying so.
#[tokio::test]
async fn an_order_to_the_supplier_and_a_cancellation_never_cross() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;

    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.supplier_order, SupplierOrder::Started);
    assert!(!order.supplier_uncertain);

    // The supplier may have it: cancelling without saying so is refused.
    let unsaid = orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
        .await;
    assert!(
        matches!(unsaid, Err(OrderError::SupplierOrdered)),
        "{unsaid:?}"
    );
    // It surely refused: cancelled freely again.
    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "No delivery to FR")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.supplier_order, SupplierOrder::Refused);
    let path = orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
        .await
        .unwrap();
    assert!(matches!(path, CancelPath::Release { .. }), "{path:?}");

    // A cancellation standing refuses the next order to the supplier, and
    // so does the cancelled order.
    let late = orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await;
    assert!(
        matches!(late, Err(OrderError::CancellationPending)),
        "{late:?}"
    );
    orders
        .record_release(DASHBOARD, &order_id, &order.payment.payment_id, "")
        .await
        .unwrap();
    let after = orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await;
    assert!(
        matches!(after, Err(OrderError::OrderCancelled)),
        "{after:?}"
    );

    // Said: the merchant cancels it at the supplier too.
    let order_id = held(&orders, &catalog).await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let path = orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), true)
        .await
        .unwrap();
    assert!(matches!(path, CancelPath::Release { .. }), "{path:?}");
}

/// An order to the supplier that never said how it went may be there:
/// a sure refusal of a later one does not lower the fence, and only the
/// merchant, having looked, rules it out, once nothing is being asked.
#[tokio::test]
async fn an_order_that_may_be_at_the_supplier_keeps_its_fence_until_ruled_out() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;
    let fenced = async || {
        matches!(
            orders
                .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
                .await,
            Err(OrderError::SupplierOrdered)
        )
    };

    // Said uncertain with nothing begun: nothing to say.
    orders
        .record_supplier_uncertainty(DASHBOARD, &order_id, "aliexpress", "No answer")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(!order.supplier_uncertain);
    assert_eq!(order.supplier_order, SupplierOrder::None);

    // The first order gets no answer.
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    orders
        .record_supplier_uncertainty(DASHBOARD, &order_id, "aliexpress", "No answer")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.supplier_uncertain);
    assert!(!order.supplier_attempt_open);
    let version = order.aggregate_version().unwrap();
    orders
        .record_supplier_uncertainty(DASHBOARD, &order_id, "aliexpress", "No answer")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.aggregate_version().unwrap(), version, "said once");

    // Placed again, surely refused: the first may still be there.
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let asking = orders
        .rule_out_supplier_order(ALICE, &order_id, "aliexpress")
        .await;
    assert!(
        matches!(asking, Err(OrderError::SupplierAsking)),
        "{asking:?}"
    );
    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "Address refused")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.supplier_order, SupplierOrder::Started);
    assert!(fenced().await);

    // The merchant looked: nothing there. The fence goes.
    orders
        .rule_out_supplier_order(ALICE, &order_id, "aliexpress")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.supplier_order, SupplierOrder::Refused);
    assert!(!order.supplier_uncertain);
    assert!(!fenced().await);
}

/// Begun again while the order before never said how it went (its node
/// stopped, and the merchant placed it again before any sweep): that one may
/// be there, so a sure refusal of the new one keeps the fence.
#[tokio::test]
async fn an_order_begun_over_one_that_never_answered_keeps_the_fence() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let version = orders
        .load_order(&order_id)
        .await
        .unwrap()
        .unwrap()
        .aggregate_version()
        .unwrap();

    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        order.aggregate_version().unwrap(),
        version + 1,
        "written again, so a cancellation in between would have refused it"
    );
    assert!(order.supplier_uncertain);
    assert!(order.supplier_uncertain_at.is_some());

    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "Address refused")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.supplier_order, SupplierOrder::Started);
    assert!(!order.supplier_attempt_open);
    let unsaid = orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
        .await;
    assert!(
        matches!(unsaid, Err(OrderError::SupplierOrdered)),
        "{unsaid:?}"
    );
}

/// The goods are not bought once the hold on the shopper's card is about to
/// lapse: the money could not be taken after. Taken already, no hold limits it.
#[tokio::test]
async fn a_hold_about_to_lapse_is_not_ordered_from_the_supplier() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let (_, mut payment) = open_payment(&orders, &cart_id, checkout()).await;
    let lapses_at = 1_000_000;
    payment.capture_before = Some(lapses_at);
    let order_id = orders
        .place_order(DASHBOARD, &cart_id, payment, None)
        .await
        .unwrap()
        .order_id;

    let late = orders
        .begin_supplier_order(
            DASHBOARD,
            &order_id,
            "aliexpress",
            lapses_at - HOLD_MARGIN_SECS,
        )
        .await;
    assert!(matches!(late, Err(OrderError::HoldExpiring)), "{late:?}");
    orders
        .begin_supplier_order(
            DASHBOARD,
            &order_id,
            "aliexpress",
            lapses_at - HOLD_MARGIN_SECS - 1,
        )
        .await
        .unwrap();

    capture(&orders, &order_id).await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", lapses_at * 2)
        .await
        .unwrap();
    orders
        .fulfil_order(ALICE, &order_id, None, None)
        .await
        .unwrap();
    let left = orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await;
    assert!(matches!(left, Err(OrderError::OrderFulfilled)), "{left:?}");
}

/// The shopper cancels an order of goods a supplier buys, until the
/// supplier may have it; asked twice, nothing more. Its hold goes back, or
/// its money is refunded when a method that cannot hold it took it at
/// checkout (#1088).
#[tokio::test]
async fn the_shopper_cancels_until_the_supplier_may_have_the_order() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let placed = async |taken: bool| {
        let cart_id = cart_with(&orders, &mug, 1).await;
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
        let placed = if taken {
            orders
                .place_paid_order(DASHBOARD, &cart_id, payment, Some("ideal"))
                .await
        } else {
            orders.place_order(DASHBOARD, &cart_id, payment, None).await
        };
        placed.unwrap().order_id
    };
    let supplied = async || placed(false).await;

    let order_id = supplied().await;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.cancellable_by_shopper());
    let path = orders
        .request_shopper_cancellation(&order_id)
        .await
        .unwrap();
    assert!(matches!(path, CancelPath::Release { .. }), "{path:?}");
    let again = orders
        .request_shopper_cancellation(&order_id)
        .await
        .unwrap();
    assert_eq!(again, path);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let asked = order.pending_cancellation.unwrap();
    assert_eq!(asked.requested_by, SHOPPER);
    assert_eq!(asked.reason, timada_orders::SHOPPER_CANCEL_REASON);

    // Being placed with the supplier: too late.
    let order_id = supplied().await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let late = orders.request_shopper_cancellation(&order_id).await;
    assert!(
        matches!(late, Err(OrderError::OrderInPreparation)),
        "{late:?}"
    );
    // It surely refused: the shopper may cancel again.
    orders
        .record_supplier_refusal(DASHBOARD, &order_id, "aliexpress", "No delivery")
        .await
        .unwrap();
    orders
        .request_shopper_cancellation(&order_id)
        .await
        .unwrap();

    // Paid at checkout by a method that cannot hold money: the shopper
    // cancels it all the same, and what was taken is refunded.
    let order_id = placed(true).await;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, timada_orders::OrderStatus::Paid);
    assert!(order.cancellable_by_shopper());
    let path = orders
        .request_shopper_cancellation(&order_id)
        .await
        .unwrap();
    assert_eq!(path, CancelPath::Refund);
    let again = orders
        .request_shopper_cancellation(&order_id)
        .await
        .unwrap();
    assert_eq!(again, CancelPath::Refund);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(!order.cancellable_by_shopper());
    assert_eq!(order.pending_cancellation.unwrap().requested_by, SHOPPER);
    let pending = orders
        .request_refund(SHOPPER, &order_id, order.total_cents)
        .await
        .unwrap();
    orders
        .record_refund(DASHBOARD, &order_id, "re_shopper", pending.amount_cents)
        .await
        .unwrap();
    orders.complete_cancellation(&order_id).await.unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, timada_orders::OrderStatus::Cancelled);
    assert_eq!(order.refunded_cents, order.total_cents);

    // Paid so and being placed with the supplier: too late, as for a card.
    let order_id = placed(true).await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let late = orders.request_shopper_cancellation(&order_id).await;
    assert!(
        matches!(late, Err(OrderError::OrderInPreparation)),
        "{late:?}"
    );

    // Goods the shop holds are paid for at once: no shopper's cancel.
    let own = held(&orders, &catalog).await;
    let refused = orders.request_shopper_cancellation(&own).await;
    assert!(
        matches!(refused, Err(OrderError::OrderInPreparation)),
        "{refused:?}"
    );
}

/// The merchant is reminded, once, that the hold lapses soon on an order
/// AliExpress may have and whose money is still only held: two days before
/// it does, as the provider said, or a week less two days after the order
/// when it did not. Taking the money, or ruling the supplier out, ends it.
#[tokio::test]
async fn the_merchant_is_reminded_once_before_a_held_card_lapses() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(!order.hold_at_risk(), "nothing asked of the supplier");
    assert_eq!(order.hold_reminder_due_at(), None);
    let placed_at = order.placed_at;

    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.hold_at_risk());
    let due = placed_at + HOLD_USUAL_SECS - HOLD_REMINDER_BEFORE_SECS;
    assert_eq!(order.hold_reminder_due_at(), Some(due));
    // Not due yet: nothing is taken.
    assert!(
        !orders
            .claim_hold_reminder(DASHBOARD, &order_id, due - 1)
            .await
            .unwrap()
    );
    assert!(
        orders
            .claim_hold_reminder(DASHBOARD, &order_id, due)
            .await
            .unwrap()
    );
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.hold_reminded_at.is_some());
    assert!(order.hold_at_risk(), "still at risk, only reminded");
    assert_eq!(order.hold_reminder_due_at(), None, "reminded already");
    // The store API answers with this state: the shop's reminders stay out.
    let answered = serde_json::to_value(&order).unwrap();
    assert!(answered.get("hold_reminded_at").is_none());
    // Told again (another node, the next sweep): nothing more.
    assert!(
        !orders
            .claim_hold_reminder(DASHBOARD, &order_id, due + 1)
            .await
            .unwrap()
    );

    // A payment the provider dated: counted from its own end.
    let mug = product(&catalog, "Cup", 900, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let (_, mut payment) = open_payment(&orders, &cart_id, checkout()).await;
    payment.capture_before = Some(1_000_000);
    let dated = orders
        .place_order(DASHBOARD, &cart_id, payment, None)
        .await
        .unwrap()
        .order_id;
    orders
        .begin_supplier_order(DASHBOARD, &dated, "aliexpress", 0)
        .await
        .unwrap();
    let order = orders.load_order(&dated).await.unwrap().unwrap();
    assert_eq!(
        order.hold_reminder_due_at(),
        Some(1_000_000 - HOLD_REMINDER_BEFORE_SECS)
    );
    // Taken meanwhile: no reminder, whatever the time.
    capture(&orders, &dated).await;
    let order = orders.load_order(&dated).await.unwrap().unwrap();
    assert!(!order.hold_at_risk());
    assert!(
        !orders
            .claim_hold_reminder(DASHBOARD, &dated, 2_000_000)
            .await
            .unwrap()
    );

    // Ruled out on the supplier's side: no longer at risk either.
    let ruled_out = held(&orders, &catalog).await;
    orders
        .begin_supplier_order(DASHBOARD, &ruled_out, "aliexpress", 0)
        .await
        .unwrap();
    orders
        .record_supplier_uncertainty(DASHBOARD, &ruled_out, "aliexpress", "no answer")
        .await
        .unwrap();
    assert!(
        orders
            .load_order(&ruled_out)
            .await
            .unwrap()
            .unwrap()
            .hold_at_risk()
    );
    orders
        .rule_out_supplier_order(ALICE, &ruled_out, "aliexpress")
        .await
        .unwrap();
    let order = orders.load_order(&ruled_out).await.unwrap().unwrap();
    assert!(!order.hold_at_risk());
    assert!(
        !orders
            .claim_hold_reminder(DASHBOARD, &ruled_out, u64::MAX)
            .await
            .unwrap()
    );
}

/// An order kept open once its hold lapsed while the supplier may have it:
/// the merchant collected the money outside timada and says so. The order
/// is paid, nothing through the provider, and may leave; settled twice is
/// a no-op, and no other order is settled this way.
#[tokio::test]
async fn a_kept_open_order_is_settled_outside_timada() {
    let (orders, catalog) = store().await;
    let order_id = held(&orders, &catalog).await;
    orders
        .begin_supplier_order(DASHBOARD, &order_id, "aliexpress", 0)
        .await
        .unwrap();
    // Still held: the provider takes it, not the merchant's word.
    let early = orders
        .settle_outside(ALICE, &order_id, Some("by transfer".into()))
        .await;
    assert!(matches!(early, Err(OrderError::NotKeptOpen)), "{early:?}");

    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let payment_id = order.payment.payment_id.clone();
    assert_eq!(
        orders
            .record_release(DASHBOARD, &order_id, &payment_id, HOLD_EXPIRED_REASON)
            .await
            .unwrap(),
        Released::KeptOpen
    );
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.is_kept_open());
    assert!(!order.hold_at_risk(), "nothing held any more");

    orders
        .settle_outside(ALICE, &order_id, Some("  by bank transfer  ".into()))
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Paid);
    assert!(order.is_paid());
    assert!(!order.is_kept_open());
    assert_eq!(order.paid_cents, 0, "nothing through the provider");
    assert_eq!(order.payment_state(), "settled_outside");
    let settled = order.settled_outside.clone().unwrap();
    assert_eq!(settled.note.as_deref(), Some("by bank transfer"));
    assert_eq!(settled.settled_by, ALICE);
    assert_eq!(Some(settled.settled_at), order.paid_at);
    // The store API answers with this state: the shop's note stays out.
    let answered = serde_json::to_value(&order).unwrap();
    assert!(answered.get("settled_outside").is_none());
    assert!(answered.get("paid_at").is_some());
    let version = order.aggregate_version().unwrap();

    // Twice: nothing more.
    orders.settle_outside(ALICE, &order_id, None).await.unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.aggregate_version().unwrap(), version);
    // Nothing to refund through the provider.
    let refund = orders.request_refund(ALICE, &order_id, 100).await;
    assert!(
        matches!(refund, Err(OrderError::InvalidRefund)),
        "{refund:?}"
    );
    // Paid: it leaves as any paid order, and may no longer be settled.
    orders
        .fulfil_order(ALICE, &order_id, Some("LP1".into()), None)
        .await
        .unwrap();
    let late = orders.settle_outside(ALICE, &order_id, None).await;
    assert!(matches!(late, Ok(())), "settled already: {late:?}");

    // An order paid through the provider is not settled outside it.
    let paid_id = paid(&orders, &catalog).await;
    let refused = orders.settle_outside(ALICE, &paid_id, None).await;
    assert!(
        matches!(refused, Err(OrderError::NotKeptOpen)),
        "{refused:?}"
    );
    // Nor one cancelled, nor one kept open but being cancelled.
    let cancelled = held(&orders, &catalog).await;
    let payment_id = orders
        .load_order(&cancelled)
        .await
        .unwrap()
        .unwrap()
        .payment
        .payment_id;
    orders
        .record_release(DASHBOARD, &cancelled, &payment_id, HOLD_EXPIRED_REASON)
        .await
        .unwrap();
    let refused = orders.settle_outside(ALICE, &cancelled, None).await;
    assert!(
        matches!(refused, Err(OrderError::OrderCancelled)),
        "{refused:?}"
    );
    let cancelling = held(&orders, &catalog).await;
    orders
        .begin_supplier_order(DASHBOARD, &cancelling, "aliexpress", 0)
        .await
        .unwrap();
    let payment_id = orders
        .load_order(&cancelling)
        .await
        .unwrap()
        .unwrap()
        .payment
        .payment_id;
    orders
        .record_release(DASHBOARD, &cancelling, &payment_id, HOLD_EXPIRED_REASON)
        .await
        .unwrap();
    orders
        .request_cancellation(ALICE, &cancelling, "Cancelled on AliExpress".into(), true)
        .await
        .unwrap();
    let refused = orders.settle_outside(ALICE, &cancelling, None).await;
    assert!(
        matches!(refused, Err(OrderError::CancellationPending)),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_parcel_journey_is_recorded_once_per_change() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    let step = |at: u64, description: &str| ParcelStep {
        at,
        description: description.to_owned(),
        ..ParcelStep::default()
    };
    let news = |number: &str, steps: &[ParcelStep]| ParcelNews {
        number: number.to_owned(),
        steps: steps.to_vec(),
        ..ParcelNews::default()
    };

    assert_eq!(orders.load_shipment(&order_id).await.unwrap(), None);
    // Nothing known yet: no stream for it.
    assert!(
        !orders
            .record_parcel_tracking(ALICE, &order_id, news("LP1", &[]))
            .await
            .unwrap()
    );
    assert_eq!(orders.load_shipment(&order_id).await.unwrap(), None);
    let blank = orders
        .record_parcel_tracking(ALICE, &order_id, news(" ", &[]))
        .await;
    assert!(
        matches!(blank, Err(OrderError::InvalidTracking)),
        "{blank:?}"
    );

    let first = vec![step(1_794_132_720, "Shipment accepted")];
    assert!(
        orders
            .record_parcel_tracking(ALICE, &order_id, news("LP1", &first))
            .await
            .unwrap()
    );
    // The same journey again writes nothing.
    assert!(
        !orders
            .record_parcel_tracking(ALICE, &order_id, news("LP1", &first))
            .await
            .unwrap()
    );
    let more = vec![
        first[0].clone(),
        step(1_794_211_200, "Departed from origin country"),
    ];
    assert!(
        orders
            .record_parcel_tracking(ALICE, &order_id, news("LP1", &more))
            .await
            .unwrap()
    );
    assert!(
        orders
            .record_parcel_tracking(ALICE, &order_id, news("LP2", &first))
            .await
            .unwrap()
    );
    // The same steps, now with who carries the parcel, when it should
    // arrive and a second wording: each is news.
    let mut told = news("LP2", &first);
    told.carrier = "YunExpress".to_owned();
    told.expected_at = 1_794_736_000;
    assert!(
        !told.tells_the_same(
            &orders
                .load_shipment(&order_id)
                .await
                .unwrap()
                .unwrap()
                .parcels[1]
        )
    );
    assert!(
        orders
            .record_parcel_tracking(ALICE, &order_id, told.clone())
            .await
            .unwrap()
    );
    let mut french = news("LP2", &[step(1_794_132_720, "Colis pris en charge")]);
    french.steps.push(step(1_794_211_200, "Un pas de trop"));
    let mut worded = told.clone();
    worded.worded("fr", &french);
    let held = orders.load_shipment(&order_id).await.unwrap().unwrap();
    assert!(worded.tells_the_same(&held.parcels[1]));
    assert!(
        orders
            .record_parcel_tracking(ALICE, &order_id, worded.clone())
            .await
            .unwrap()
    );
    assert!(
        !orders
            .record_parcel_tracking(ALICE, &order_id, worded)
            .await
            .unwrap()
    );

    let shipment = orders.load_shipment(&order_id).await.unwrap().unwrap();
    assert_eq!(shipment.parcels.len(), 2);
    assert_eq!(shipment.parcels[0].number, "LP1");
    assert_eq!(shipment.parcels[0].steps, more);
    assert_eq!(shipment.parcels[0].expected_at, None);
    assert_eq!(shipment.parcels[0].status(), ParcelStatus::InTransit);
    assert_eq!(shipment.parcels[1].number, "LP2");
    assert_eq!(shipment.parcels[1].carrier, "YunExpress");
    assert_eq!(shipment.parcels[1].expected_at, Some(1_794_736_000));
    assert_eq!(shipment.parcels[1].language, "fr");
    // The French journey tells one step more: the step of the same time is
    // the one taken.
    assert_eq!(
        shipment.parcels[1].steps,
        vec![ParcelStep {
            local_description: "Colis pris en charge".to_owned(),
            ..first[0].clone()
        }]
    );
    assert!(shipment.parcels[0].updated_at > 0);
}

/// The old shape held the steps as the carrier listed them, the latest
/// first: read oldest first, so that the last step says how far the parcel
/// is. The last leg's carrier tells its steps in its own language (a real
/// parcel of 2026-12, delivered by La Poste).
#[tokio::test]
async fn a_journey_recorded_latest_first_is_read_oldest_first() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    let checkpoint = |at: &str, description: &str| Checkpoint {
        at: at.to_owned(),
        place: String::new(),
        description: description.to_owned(),
    };
    let mut write = evento::append(shipment_id(&order_id));
    write
        .tenant(TENANT)
        .original_version(0)
        .event(&ParcelTracked {
            number: "CNG1".to_owned(),
            checkpoints: vec![
                checkpoint("2026-12-08 10:41:19", "Distribué"),
                checkpoint("2026-12-08 05:45:00", "Affecté au bordereau"),
                checkpoint("2026-11-25 04:44:31", "Accepted by carrier"),
            ],
            tracked_by: ALICE.to_owned(),
        });
    write.commit(orders.executor()).await.unwrap();

    let shipment = orders.load_shipment(&order_id).await.unwrap().unwrap();
    let parcel = &shipment.parcels[0];
    let said: Vec<&str> = parcel
        .steps
        .iter()
        .map(|step| step.description.as_str())
        .collect();
    assert_eq!(
        said,
        ["Accepted by carrier", "Affecté au bordereau", "Distribué"]
    );
    assert_eq!(parcel.status(), ParcelStatus::Delivered);
}

/// A parcel recorded in the old shape was named by another number than the
/// one its supplier tells of since (a real parcel of 2026-12:
/// `CNG00100251615322` then, `LZ992103935FR` now). The first news that names
/// the order takes the place of what was recorded before: the parcel is
/// told once.
#[tokio::test]
async fn news_that_names_the_order_takes_the_place_of_old_journeys() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    let mut write = evento::append(shipment_id(&order_id));
    write
        .tenant(TENANT)
        .original_version(0)
        .event(&ParcelTracked {
            number: "CNG00100251615322".to_owned(),
            checkpoints: vec![Checkpoint {
                at: "2026-12-08 10:41:19".to_owned(),
                place: String::new(),
                description: "Distribué".to_owned(),
            }],
            tracked_by: ALICE.to_owned(),
        });
    write.commit(orders.executor()).await.unwrap();
    let numbers = async || -> Vec<String> {
        let shipment = orders.load_shipment(&order_id).await.unwrap().unwrap();
        shipment
            .parcels
            .into_iter()
            .map(|parcel| parcel.number)
            .collect()
    };
    assert_eq!(numbers().await, ["CNG00100251615322"]);

    let news = |number: &str, said: &str| ParcelNews {
        number: number.to_owned(),
        steps: vec![ParcelStep {
            at: 1_796_665_279,
            description: said.to_owned(),
            ..ParcelStep::default()
        }],
        ..ParcelNews::default()
    };
    let told = news("LZ992103935FR", "Package delivered.");
    assert!(
        orders
            .record_parcel_tracking(ALICE, &order_id, told)
            .await
            .unwrap()
    );
    assert_eq!(numbers().await, ["LZ992103935FR"]);
    // A second parcel of the same order stays beside the first.
    let second = news("LZ2", "Package out for delivery");
    assert!(
        orders
            .record_parcel_tracking(ALICE, &order_id, second)
            .await
            .unwrap()
    );
    assert_eq!(numbers().await, ["LZ992103935FR", "LZ2"]);
}

/// A journey recorded before its steps had a time of their own
/// (`ParcelTracked`) reads as one recorded since: the steps' wording, their
/// time read as UTC, their place left out.
#[tokio::test]
async fn a_journey_recorded_in_the_old_shape_is_still_read() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    let mut write = evento::append(shipment_id(&order_id));
    write
        .tenant(TENANT)
        .original_version(0)
        .event(&ParcelTracked {
            number: "LP1".to_owned(),
            checkpoints: vec![
                Checkpoint {
                    at: "2026-11-08 10:12:00".to_owned(),
                    place: "Shenzhen".to_owned(),
                    description: "Shipment accepted by carrier".to_owned(),
                },
                Checkpoint {
                    at: "some day".to_owned(),
                    place: String::new(),
                    description: "Delivered".to_owned(),
                },
            ],
            tracked_by: ALICE.to_owned(),
        });
    write.commit(orders.executor()).await.unwrap();

    let shipment = orders.load_shipment(&order_id).await.unwrap().unwrap();
    let parcel = &shipment.parcels[0];
    assert_eq!(parcel.number, "LP1");
    assert_eq!((parcel.carrier.as_str(), parcel.expected_at), ("", None));
    assert_eq!(
        parcel.steps,
        vec![
            ParcelStep {
                at: 1_794_132_720,
                description: "Shipment accepted by carrier".to_owned(),
                ..ParcelStep::default()
            },
            ParcelStep {
                description: "Delivered".to_owned(),
                ..ParcelStep::default()
            },
        ]
    );
    assert_eq!(parcel.status(), ParcelStatus::Delivered);
    // And news is recorded on top of it.
    let news = ParcelNews {
        number: "LP1".to_owned(),
        steps: vec![ParcelStep {
            at: 1_794_132_720,
            description: "Returned to sender".to_owned(),
            ..ParcelStep::default()
        }],
        ..ParcelNews::default()
    };
    assert!(
        orders
            .record_parcel_tracking(ALICE, &order_id, news)
            .await
            .unwrap()
    );
    let shipment = orders.load_shipment(&order_id).await.unwrap().unwrap();
    assert_eq!(shipment.parcels[0].status(), ParcelStatus::Exception);
}

/// A refund the provider takes days to make (iDEAL) is on its way until the
/// provider says it went through: the money counts as given back, so the
/// cancellation is not held up and nothing is refunded twice.
#[tokio::test]
async fn a_refund_the_provider_holds_is_awaited_until_it_is_made() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    orders
        .request_cancellation(ALICE, &order_id, "Out of stock".into(), false)
        .await
        .unwrap();
    orders.request_refund(ALICE, &order_id, 1250).await.unwrap();

    let written = orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 1250, &RefundProgress::Awaited)
        .await
        .unwrap();
    assert!(written);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.pending_refund.is_none(), "the provider answered");
    assert_eq!(order.refunded_cents, 1250);
    assert_eq!(order.outstanding_cents(), 0);
    let refund = order.refund("re_1").unwrap();
    assert_eq!(refund.standing, RefundStanding::Awaited);
    assert_eq!(order.refund_awaited_since(), Some(refund.recorded_at));
    // The order is over for the shop while the money travels.
    orders.complete_cancellation(&order_id).await.unwrap();

    // Told again that it is on its way: nothing.
    let again = orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 1250, &RefundProgress::Awaited)
        .await
        .unwrap();
    assert!(!again);

    // Made: no longer awaited, counted once.
    let made = orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 1250, &RefundProgress::Made)
        .await
        .unwrap();
    assert!(made);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.status, OrderStatus::Cancelled);
    assert_eq!(order.refund("re_1").unwrap().standing, RefundStanding::Made);
    assert_eq!(order.refund_awaited_since(), None);
    assert_eq!(order.refunded_cents, 1250);
    assert_eq!(order.refund_ids, vec!["re_1".to_owned()]);
    // A made refund is never awaited again.
    let back = orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 1250, &RefundProgress::Awaited)
        .await
        .unwrap();
    assert!(!back);
}

/// A refund that fails, awaited or made (a card's refund the bank sends
/// back weeks later), stays what the order recorded, marked failed with
/// the provider's reason; the merchants are told once.
#[tokio::test]
async fn a_refund_that_fails_is_marked_and_told_once() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    orders.request_refund(ALICE, &order_id, 500).await.unwrap();
    orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 500, &RefundProgress::Awaited)
        .await
        .unwrap();
    // Not failed yet: nobody to tell.
    let early = orders
        .claim_refund_failure_notice(DASHBOARD, &order_id, "re_1")
        .await
        .unwrap();
    assert!(!early);

    let failed = RefundProgress::Failed {
        reason: Some("expired_or_canceled_card".into()),
    };
    let written = orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 500, &failed)
        .await
        .unwrap();
    assert!(written);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let refund = order.refund("re_1").unwrap();
    assert_eq!(refund.standing, RefundStanding::Failed);
    assert_eq!(refund.failure.as_deref(), Some("expired_or_canceled_card"));
    assert!(refund.failed_at.is_some());
    assert_eq!(order.refund_awaited_since(), None);
    // What was recorded stands: the shop owes it another way.
    assert_eq!(order.refunded_cents, 500);
    assert_eq!(order.outstanding_cents(), 750);

    // Failed is the provider's last word.
    for progress in [
        RefundProgress::Made,
        RefundProgress::Awaited,
        failed.clone(),
    ] {
        let again = orders
            .record_refund_as(DASHBOARD, &order_id, "re_1", 500, &progress)
            .await
            .unwrap();
        assert!(!again, "{progress:?}");
    }

    // One node tells the merchants.
    let first = orders
        .claim_refund_failure_notice(DASHBOARD, &order_id, "re_1")
        .await
        .unwrap();
    let second = orders
        .claim_refund_failure_notice(DASHBOARD, &order_id, "re_1")
        .await
        .unwrap();
    assert!(first && !second);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert!(order.refund("re_1").unwrap().failure_told_at.is_some());

    // The next refund is asked under a key of its own.
    let next = orders.request_refund(ALICE, &order_id, 750).await.unwrap();
    assert!(next.idempotency_key.ends_with("-2"), "{next:?}");

    // A refund made first, then sent back by the bank.
    orders
        .record_refund(DASHBOARD, &order_id, "re_2", 750)
        .await
        .unwrap();
    let late = RefundProgress::Failed { reason: None };
    let written = orders
        .record_refund_as(DASHBOARD, &order_id, "re_2", 750, &late)
        .await
        .unwrap();
    assert!(written);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        order.refund("re_2").unwrap().standing,
        RefundStanding::Failed
    );
    assert_eq!(order.refund("re_2").unwrap().failure, None);
    assert_eq!(order.refunded_cents, 1250);

    // One the provider says failed from its first word is recorded so.
    let other = paid(&orders, &catalog).await;
    orders.request_refund(ALICE, &other, 1250).await.unwrap();
    orders
        .record_refund_as(DASHBOARD, &other, "re_9", 1250, &failed)
        .await
        .unwrap();
    let order = orders.load_order(&other).await.unwrap().unwrap();
    assert!(order.pending_refund.is_none());
    assert_eq!(
        order.refund("re_9").unwrap().standing,
        RefundStanding::Failed
    );
}

/// A refund that failed is marked as paid back another way by a member,
/// with a word of how: nothing is counted again, and it is said once
/// (#1162).
#[tokio::test]
async fn a_failed_refund_is_marked_paid_back_another_way() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    orders.request_refund(ALICE, &order_id, 500).await.unwrap();
    orders
        .record_refund(DASHBOARD, &order_id, "re_1", 500)
        .await
        .unwrap();
    // Made: nothing to pay back another way.
    let made = orders
        .mark_refund_paid_back(ALICE, &order_id, "re_1", "bank transfer")
        .await;
    assert!(matches!(made, Err(OrderError::RefundNotFailed)), "{made:?}");
    let unknown = orders
        .mark_refund_paid_back(ALICE, &order_id, "re_none", "bank transfer")
        .await;
    assert!(
        matches!(unknown, Err(OrderError::RefundNotFailed)),
        "{unknown:?}"
    );

    let failed = RefundProgress::Failed { reason: None };
    orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 500, &failed)
        .await
        .unwrap();
    // How is asked for.
    let silent = orders
        .mark_refund_paid_back(ALICE, &order_id, "re_1", "   ")
        .await;
    assert!(
        matches!(silent, Err(OrderError::PaidBackNoteMissing)),
        "{silent:?}"
    );
    let long = "x".repeat(timada_orders::MAX_NOTE_LEN + 1);
    let too_long = orders
        .mark_refund_paid_back(ALICE, &order_id, "re_1", &long)
        .await;
    assert!(
        matches!(too_long, Err(OrderError::InvalidNote)),
        "{too_long:?}"
    );

    orders
        .mark_refund_paid_back(ALICE, &order_id, "re_1", " bank transfer of 12 March ")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let refund = order.refund("re_1").unwrap();
    assert_eq!(refund.standing, RefundStanding::PaidBack);
    let paid_back = refund.paid_back.as_ref().unwrap();
    assert_eq!(paid_back.by, ALICE);
    assert_eq!(paid_back.note.as_deref(), Some("bank transfer of 12 March"));
    assert_eq!(paid_back.refund_id, None);
    assert!(paid_back.at > 0);
    // What the order counts does not move: no money went through the
    // provider, and the refund is one refund still.
    assert_eq!(order.refunded_cents, 500);
    assert_eq!(order.refunds.len(), 1);
    assert_eq!(order.refund_ids, vec!["re_1".to_owned()]);

    // Said twice: the first word stands.
    let version = order.aggregate_version().unwrap();
    orders
        .mark_refund_paid_back(ALICE, &order_id, "re_1", "cash")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.aggregate_version().unwrap(), version);
    // Nobody is told of a failure any more, and the provider's word for
    // that refund changes nothing.
    let told = orders
        .claim_refund_failure_notice(DASHBOARD, &order_id, "re_1")
        .await
        .unwrap();
    assert!(!told);
    let again = orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 500, &failed)
        .await
        .unwrap();
    assert!(!again);

    // A refund of the same amount the provider holds after that is a
    // refund of its own: the failed one is owed no more.
    let written = orders
        .record_refund_as(DASHBOARD, &order_id, "re_2", 500, &RefundProgress::Made)
        .await
        .unwrap();
    assert!(written);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.refunded_cents, 1000);
    assert_eq!(order.refunds.len(), 2);
}

/// A refund the provider holds that the order does not know, of the amount
/// of a failed refund still owed, is that refund made good: counted once,
/// one refund for the credit note. Were it to fail in turn, the first is
/// owed again (#1162).
#[tokio::test]
async fn a_second_refund_at_the_provider_makes_a_failed_one_good() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    orders.request_refund(ALICE, &order_id, 500).await.unwrap();
    let failed = RefundProgress::Failed {
        reason: Some("insufficient_funds".into()),
    };
    orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 500, &failed)
        .await
        .unwrap();
    assert!(
        orders
            .claim_refund_failure_notice(DASHBOARD, &order_id, "re_1")
            .await
            .unwrap()
    );

    // Another amount is a refund of its own.
    orders
        .record_refund(DASHBOARD, &order_id, "re_other", 200)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.refunded_cents, 700);
    assert_eq!(
        order.refund("re_1").unwrap().standing,
        RefundStanding::Failed
    );

    // The same amount, made again at the provider, on its way there.
    let written = orders
        .record_refund_as(DASHBOARD, &order_id, "re_2", 500, &RefundProgress::Awaited)
        .await
        .unwrap();
    assert!(written);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.refunded_cents, 700);
    assert_eq!(order.refunds.len(), 2);
    assert_eq!(
        order.refund_ids,
        vec!["re_1".to_owned(), "re_other".to_owned()]
    );
    assert!(order.refund("re_2").is_none());
    assert!(order.knows_refund("re_2"));
    let refund = order.refund("re_1").unwrap();
    assert_eq!(refund.standing, RefundStanding::PaidBack);
    let paid_back = refund.paid_back.as_ref().unwrap();
    assert_eq!(paid_back.refund_id.as_deref(), Some("re_2"));
    assert_eq!(paid_back.note, None);
    assert_eq!(paid_back.by, DASHBOARD);
    // The provider has not made it: the order waits for it as for any.
    assert!(paid_back.awaited);
    assert_eq!(order.refund_awaited_since(), Some(paid_back.at));

    // The provider's next words on it: still on its way is nothing new,
    // made ends the wait, once.
    for (progress, news) in [
        (RefundProgress::Awaited, false),
        (RefundProgress::Made, true),
        (RefundProgress::Made, false),
        (RefundProgress::Awaited, false),
    ] {
        let written = orders
            .record_refund_as(DASHBOARD, &order_id, "re_2", 500, &progress)
            .await
            .unwrap();
        assert_eq!(written, news, "{progress:?}");
    }
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.refund_awaited_since(), None);
    assert!(
        !order
            .refund("re_1")
            .unwrap()
            .paid_back
            .as_ref()
            .unwrap()
            .awaited
    );
    // A member who says they sent the money another way is told the refund
    // was made good meanwhile: their word is not dropped without one.
    let late = orders
        .mark_refund_paid_back(ALICE, &order_id, "re_1", "cash")
        .await;
    assert!(matches!(late, Err(OrderError::RefundNotFailed)), "{late:?}");
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let paid_back = order.refund("re_1").unwrap().paid_back.clone().unwrap();
    assert_eq!(paid_back.refund_id.as_deref(), Some("re_2"));

    // The second refund fails in turn: the first is owed again, and the
    // merchants are to be told again.
    let written = orders
        .record_refund_as(DASHBOARD, &order_id, "re_2", 500, &failed)
        .await
        .unwrap();
    assert!(written);
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let refund = order.refund("re_1").unwrap();
    assert_eq!(refund.standing, RefundStanding::Failed);
    assert_eq!(refund.paid_back, None);
    assert_eq!(refund.failure_told_at, None);
    assert_eq!(order.refunded_cents, 700);
    assert_eq!(order.refunds.len(), 2);
    // Its failure said twice writes nothing, and it is never a refund of
    // its own.
    let again = orders
        .record_refund_as(DASHBOARD, &order_id, "re_2", 500, &failed)
        .await
        .unwrap();
    assert!(!again);
    assert!(
        orders
            .claim_refund_failure_notice(DASHBOARD, &order_id, "re_1")
            .await
            .unwrap()
    );

    // A third try makes it good for good, and a member's word does too.
    orders
        .record_refund(DASHBOARD, &order_id, "re_3", 500)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    let refund = order.refund("re_1").unwrap();
    assert_eq!(refund.standing, RefundStanding::PaidBack);
    assert_eq!(
        refund.second_refunds,
        vec!["re_2".to_owned(), "re_3".to_owned()]
    );
    assert_eq!(order.refunded_cents, 700);
}

/// A refund asked for through timada is never taken for a failed one made
/// good, were it of the same amount: it is the refund asked for (#1162).
#[tokio::test]
async fn a_refund_asked_for_is_not_a_failed_one_made_good() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    orders.request_refund(ALICE, &order_id, 500).await.unwrap();
    let failed = RefundProgress::Failed { reason: None };
    orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 500, &failed)
        .await
        .unwrap();
    // The member refunds another 500 of what is left, from the order.
    orders.request_refund(ALICE, &order_id, 500).await.unwrap();
    orders
        .record_refund(DASHBOARD, &order_id, "re_2", 500)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.refunded_cents, 1000);
    assert_eq!(order.refunds.len(), 2);
    assert_eq!(
        order.refund("re_1").unwrap().standing,
        RefundStanding::Failed
    );
    assert!(order.pending_refund.is_none());
}

/// An order of two mugs, 25.00, its money taken.
async fn paid_25(orders: &Orders, catalog: &Catalog) -> String {
    let mug = product(catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(orders, &mug, 2).await;
    let order_id = place(orders, &cart_id, checkout()).await.order_id;
    capture(orders, &order_id).await;
    order_id
}

/// A refund of that much, asked for through timada, that failed.
async fn failed(orders: &Orders, order_id: &str, refund_id: &str, amount_cents: u64) {
    orders
        .request_refund(ALICE, order_id, amount_cents)
        .await
        .unwrap();
    let declined = RefundProgress::Failed {
        reason: Some("declined".into()),
    };
    orders
        .record_refund_as(DASHBOARD, order_id, refund_id, amount_cents, &declined)
        .await
        .unwrap();
}

/// How each refund of the order stands, by its id.
fn standings(order: &OrderState) -> Vec<(&str, u64, RefundStanding)> {
    order
        .refunds
        .iter()
        .map(|refund| {
            (
                refund.refund_id.as_str(),
                refund.amount_cents,
                refund.standing,
            )
        })
        .collect()
}

/// The provider gives back no more than was paid: a refund made there of
/// the whole payment, once parts of it failed, makes those good and is a
/// refund of its own for the rest only. The order never counts more given
/// back than it was paid (#1162).
#[tokio::test]
async fn a_refund_of_the_whole_payment_makes_the_failed_parts_good() {
    use RefundStanding::{Failed, Made, PaidBack};
    let (orders, catalog) = store().await;

    // Both parts of it failed: nothing of it is new.
    let whole = paid_25(&orders, &catalog).await;
    failed(&orders, &whole, "re_1", 500).await;
    failed(&orders, &whole, "re_2", 2000).await;
    orders
        .record_refund(DASHBOARD, &whole, "re_3", 2500)
        .await
        .unwrap();
    let order = orders.load_order(&whole).await.unwrap().unwrap();
    assert_eq!(order.paid_cents, 2500);
    assert_eq!(order.refunded_cents, 2500);
    assert_eq!(
        standings(&order),
        [("re_1", 500, PaidBack), ("re_2", 2000, PaidBack)]
    );
    // It can be of nothing else: the order has nothing left to give back.
    assert!(!order.may_tell_apart("re_3"));
    let apart = orders.tell_refund_apart(ALICE, &whole, "re_3").await;
    assert!(
        matches!(apart, Err(OrderError::RefundNotApart)),
        "{apart:?}"
    );

    // One part failed: the rest is a refund of its own, and both stand or
    // fall with the one the provider made.
    let part = paid_25(&orders, &catalog).await;
    failed(&orders, &part, "re_4", 1000).await;
    orders
        .record_refund_as(DASHBOARD, &part, "re_5", 2500, &RefundProgress::Awaited)
        .await
        .unwrap();
    let order = orders.load_order(&part).await.unwrap().unwrap();
    assert_eq!(order.refunded_cents, 2500);
    assert_eq!(
        standings(&order),
        [
            ("re_4", 1000, PaidBack),
            ("re_5", 1500, RefundStanding::Awaited)
        ]
    );
    assert!(order.refund_awaited_since().is_some());
    assert!(!order.may_tell_apart("re_5"));
    orders
        .record_refund(DASHBOARD, &part, "re_5", 2500)
        .await
        .unwrap();
    let order = orders.load_order(&part).await.unwrap().unwrap();
    assert_eq!(
        standings(&order),
        [("re_4", 1000, PaidBack), ("re_5", 1500, Made)]
    );
    assert_eq!(order.refund_awaited_since(), None);
    let declined = RefundProgress::Failed { reason: None };
    let fell = orders
        .record_refund_as(DASHBOARD, &part, "re_5", 2500, &declined)
        .await
        .unwrap();
    assert!(fell);
    let order = orders.load_order(&part).await.unwrap().unwrap();
    assert_eq!(
        standings(&order),
        [("re_4", 1000, Failed), ("re_5", 1500, Failed)]
    );
    assert_eq!(order.refunded_cents, 2500);

    // More than the order has left, and less than the whole.
    let some = paid_25(&orders, &catalog).await;
    failed(&orders, &some, "re_6", 1000).await;
    orders
        .record_refund(DASHBOARD, &some, "re_7", 2000)
        .await
        .unwrap();
    let order = orders.load_order(&some).await.unwrap().unwrap();
    assert_eq!(
        standings(&order),
        [("re_6", 1000, PaidBack), ("re_7", 1000, Made)]
    );
    assert_eq!(order.refunded_cents, 2000);
}

/// A refund made at the provider for other goods of the same price is taken
/// for the failed one: a member who knows says so. It is a refund of its
/// own from then on, counted and documented, and the failed one is owed
/// again (#1162).
#[tokio::test]
async fn a_refund_taken_for_a_failed_one_is_told_apart() {
    use RefundStanding::{Failed, Made, PaidBack};
    let (orders, catalog) = store().await;
    let order_id = paid_25(&orders, &catalog).await;
    failed(&orders, &order_id, "re_1", 1000).await;
    assert!(
        orders
            .claim_refund_failure_notice(DASHBOARD, &order_id, "re_1")
            .await
            .unwrap()
    );
    orders
        .record_refund_as(DASHBOARD, &order_id, "re_2", 1000, &RefundProgress::Awaited)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(standings(&order), [("re_1", 1000, PaidBack)]);
    assert_eq!(order.refunded_cents, 1000);
    assert!(order.may_tell_apart("re_2"));
    // One it never took for another, or does not know.
    for unknown in ["re_1", "re_none"] {
        assert!(!order.may_tell_apart(unknown));
    }

    orders
        .tell_refund_apart(ALICE, &order_id, "re_2")
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        standings(&order),
        [
            ("re_1", 1000, Failed),
            ("re_2", 1000, RefundStanding::Awaited)
        ]
    );
    assert_eq!(order.refunded_cents, 2000);
    assert_eq!(order.refund("re_1").unwrap().paid_back, None);
    assert!(order.refund("re_1").unwrap().second_refunds.is_empty());
    // The merchants were told of it when it failed: not again.
    assert!(
        !orders
            .claim_refund_failure_notice(DASHBOARD, &order_id, "re_1")
            .await
            .unwrap()
    );
    // Said twice, it is said.
    let version = order.aggregate_version().unwrap();
    orders
        .tell_refund_apart(ALICE, &order_id, "re_2")
        .await
        .unwrap();
    let again = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(again.aggregate_version().unwrap(), version);

    // It goes on as any refund, and a later one of that amount may still
    // make the failed one good.
    orders
        .record_refund(DASHBOARD, &order_id, "re_2", 1000)
        .await
        .unwrap();
    orders
        .record_refund(DASHBOARD, &order_id, "re_3", 1000)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(
        standings(&order),
        [("re_1", 1000, PaidBack), ("re_2", 1000, Made)]
    );
    // That one is past what is left (5.00): it can be of nothing else.
    assert_eq!(order.outstanding_cents(), 500);
    assert!(!order.may_tell_apart("re_3"));

    // Never while a refund is asked for: this one would be taken for it.
    let other = paid_25(&orders, &catalog).await;
    failed(&orders, &other, "re_8", 1000).await;
    orders
        .record_refund(DASHBOARD, &other, "re_9", 1000)
        .await
        .unwrap();
    orders.request_refund(ALICE, &other, 300).await.unwrap();
    let pending = orders.tell_refund_apart(ALICE, &other, "re_9").await;
    assert!(
        matches!(pending, Err(OrderError::RefundPending)),
        "{pending:?}"
    );
}

/// A refund the host asked for itself is its own, whatever failed refund
/// has its amount (#1242).
#[tokio::test]
async fn a_refund_asked_for_makes_no_failed_one_good() {
    let (orders, catalog) = store().await;
    let order_id = paid(&orders, &catalog).await;
    let failed = RefundProgress::Failed { reason: None };
    orders
        .record_asked_refund(DASHBOARD, &order_id, "re_1", 500, &RefundProgress::Made)
        .await
        .unwrap();
    orders
        .record_refund_as(DASHBOARD, &order_id, "re_1", 500, &failed)
        .await
        .unwrap();
    orders
        .record_asked_refund(DASHBOARD, &order_id, "re_2", 500, &RefundProgress::Made)
        .await
        .unwrap();
    let order = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(order.refunded_cents, 1000);
    assert_eq!(
        order.refund("re_1").unwrap().standing,
        RefundStanding::Failed
    );
}
