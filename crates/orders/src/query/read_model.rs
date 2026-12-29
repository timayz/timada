//! The subscription that keeps `orders_orders`, `orders_carts`,
//! `orders_order_products` (which products each order holds, for whoever
//! asks whether a product was ever ordered), `orders_order_mails` (where
//! each mail to the shopper about an order stands) and `orders_parcels`
//! (where each parcel stands) current for every tenant,
//! with what each order and each of its lines counts for in a sales report
//! (`orders_sales`, `orders_sale_lines`).
//!
//! Each handler reloads the strict write model of the stream the event
//! belongs to and rewrites its row, so delivery may repeat (the subscription
//! is at-least-once) without the row drifting; a cart dropped for idleness
//! (`Cart::Expired`) has its row deleted instead. One subscription follows
//! every tenant's streams: each row carries the tenant of the event that made
//! it, and it writes into the read-model database it is given.

use evento::{
    Executor,
    metadata::{Event, RawEvent},
    subscription::{Context, SubscriptionBuilder},
};
use timada_core::db::{Db, Value, execute, params_from_iter, tenant_search_key};
use timada_core::{MailStatus, Sending};

use crate::aggregator::{Cart, ExportSchedule, Order, OrderMail, ParcelFollowed};
use crate::command::{
    CartState, OrderState, cart_projection, export_schedule_projection, order_mail_projection,
    order_projection, shipment_projection,
};
use crate::query::{OPEN_CARTS, ORDERS, OrderRecord};

/// The cursor identity of the read-model subscription, in the store.
pub const READ_MODEL_SUBSCRIPTION: &str = "timada-orders/read-models";

/// Builds the subscription over every tenant and routing key. `db` is the
/// read-model database and must be allowed to write; start it with
/// `.start(&store)` and keep the handle for shutdown.
pub fn read_model_subscription<E: Executor>(db: Db) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(READ_MODEL_SUBSCRIPTION)
        .data(db)
        .handler(on_cart_event())
        .handler(on_order_event())
        .handler(on_order_mail_event())
        .handler(on_export_schedule_event())
        .handler(on_parcel_followed())
        .any_routing_key()
}

/// Keeps where each parcel of an order stands (`orders_parcels`): every
/// parcel of the shipment is written again as its stream has it, with the
/// last day the order was promised for. News recorded before a shipment
/// named its order names none, and writes nothing: the next news of the
/// order's parcels writes them all.
#[evento::subscription]
async fn on_parcel_followed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ParcelFollowed>,
) -> anyhow::Result<()> {
    if event.data.order_id.is_empty() {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(shipment) = shipment_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let Some(order) = order_projection()
        .load(&event.data.order_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let promised_by = order
        .delivery_window()
        .map(|days| (order.placed_at + u64::from(days.max) * 24 * 60 * 60) as i64);
    for parcel in &shipment.parcels {
        let status = parcel.status();
        let last_news_at = match parcel.steps.last() {
            Some(step) if step.at > 0 => step.at,
            _ => parcel.updated_at,
        };
        // The row follows the stream: a repeat writes the same values.
        db.execute(
            "INSERT INTO orders_parcels (tenant_id, order_id, number, reference, status, trouble,
                delivered, last_news_at, promised_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (tenant_id, order_id, number) DO UPDATE SET
                reference = excluded.reference, status = excluded.status,
                trouble = excluded.trouble, delivered = excluded.delivered,
                last_news_at = excluded.last_news_at, promised_by = excluded.promised_by",
            (
                event.tenant.as_str(),
                order.id.as_str(),
                parcel.number.as_str(),
                order.reference.as_str(),
                status.key(),
                i64::from(status.is_trouble()),
                i64::from(status == crate::ParcelStatus::Delivered),
                last_news_at as i64,
                promised_by,
            ),
        )
        .await?;
    }
    Ok(())
}

/// Keeps when each scheduled export is next looked at
/// (`orders_export_schedules`): the row follows the stream, and leaves once
/// the schedule is taken off.
#[evento::subscription_all]
async fn on_export_schedule_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<ExportSchedule>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(schedule) = export_schedule_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    match schedule.due_at {
        Some(due_at) => {
            db.execute(
                "INSERT INTO orders_export_schedules (tenant_id, what, due_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (tenant_id, what) DO UPDATE SET due_at = excluded.due_at",
                (event.tenant.as_str(), schedule.what.as_str(), due_at as i64),
            )
            .await?;
        }
        None => {
            db.execute(
                "DELETE FROM orders_export_schedules WHERE tenant_id = ?1 AND what = ?2",
                (event.tenant.as_str(), schedule.what.as_str()),
            )
            .await?;
        }
    }
    Ok(())
}

#[evento::subscription_all]
async fn on_order_mail_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<OrderMail>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(mailed) = order_mail_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    // The row follows the stream: a repeat writes the same values.
    db.execute(
        "INSERT INTO orders_order_mails (tenant_id, order_id, mail, status, attempts, reason,
            sent_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (tenant_id, order_id, mail) DO UPDATE SET
            status = excluded.status, attempts = excluded.attempts, reason = excluded.reason,
            sent_at = excluded.sent_at, updated_at = excluded.updated_at",
        (
            event.tenant.as_str(),
            mailed.order_id.as_str(),
            mailed.mail.as_str(),
            MailStatus::of(&mailed.sending).as_str(),
            i64::from(mailed.sending.attempts()),
            match &mailed.sending {
                Sending::Undeliverable { reason }
                | Sending::Deferred { reason, .. }
                | Sending::Failed { reason, .. } => reason.as_str(),
                Sending::Pending | Sending::Claimed { .. } | Sending::Sent => "",
            },
            mailed.sent_at.map(|at| at as i64),
            mailed.updated_at as i64,
        ),
    )
    .await?;
    Ok(())
}

#[evento::subscription_all]
async fn on_cart_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Cart>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(cart) = cart_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    // What was given back and never arrived outlives the cart.
    upsert_failed_returns(&db, &event.tenant, &cart).await?;
    // A dropped cart leaves the table; the load reads the stream to its end,
    // so a replay never puts its row back on the way there.
    if cart.is_expired() {
        return delete_cart(&db, &event.tenant, &cart.id).await;
    }
    upsert_cart(&db, &event.tenant, &cart).await
}

#[evento::subscription_all]
async fn on_order_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Order>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(order) = order_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    upsert_order(&db, &event.tenant, &order).await
}

/// Drops the row of a cart, and its count among the open ones.
async fn delete_cart(db: &Db, tenant_id: &str, cart_id: &str) -> anyhow::Result<()> {
    let env = (tenant_id, cart_id);
    db.write(&env, |tx, (tenant_id, cart_id)| {
        Box::pin(async move {
            let was = OPEN_CARTS.of(tx, tenant_id, cart_id).await?;
            execute(
                tx,
                "DELETE FROM orders_carts WHERE tenant_id = ?1 AND id = ?2",
                (*tenant_id, *cart_id),
            )
            .await?;
            OPEN_CARTS.settle(tx, tenant_id, cart_id, was).await
        })
    })
    .await
}

/// Writes a row per payment of the cart that was given back and whose
/// refund failed, as the write model sees it: a repeat writes the same
/// values.
async fn upsert_failed_returns(db: &Db, tenant_id: &str, cart: &CartState) -> anyhow::Result<()> {
    let failed = cart.failed_returns();
    if failed.is_empty() {
        return Ok(());
    }
    let env = (tenant_id, cart, failed);
    db.write(&env, |tx, (tenant_id, cart, failed)| {
        Box::pin(async move {
            for owed in failed {
                execute(
                    tx,
                    "INSERT INTO orders_failed_returns (tenant_id, cart_id, payment_id, refund_id,
                        order_id, email, amount_cents, currency, reason, failed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT (tenant_id, cart_id, payment_id) DO UPDATE SET
                        refund_id = excluded.refund_id, order_id = excluded.order_id,
                        email = excluded.email, amount_cents = excluded.amount_cents,
                        currency = excluded.currency, reason = excluded.reason,
                        failed_at = excluded.failed_at",
                    (
                        *tenant_id,
                        cart.id.as_str(),
                        owed.refund.payment_id.as_str(),
                        owed.refund.refund_id.as_str(),
                        cart.order_id.as_deref(),
                        owed.email,
                        owed.refund.amount_cents as i64,
                        owed.refund.currency.as_str(),
                        owed.refund.failure.as_deref(),
                        owed.refund.failed_at.unwrap_or(cart.updated_at) as i64,
                    ),
                )
                .await?;
            }
            Ok(())
        })
    })
    .await
}

/// Writes the row of a cart as the write model sees it, and moves the count
/// of open carts when it opened or closed one.
pub(crate) async fn upsert_cart(db: &Db, tenant_id: &str, cart: &CartState) -> anyhow::Result<()> {
    let refused_returns = serde_json::to_string(&cart.refused_returns())?;
    let env = (tenant_id, cart, refused_returns);
    db.write(&env, |tx, (tenant_id, cart, refused_returns)| {
        Box::pin(async move {
            let was = OPEN_CARTS.of(tx, tenant_id, &cart.id).await?;
            execute(
                tx,
                "INSERT INTO orders_carts (tenant_id, id, order_id, line_count, item_count,
                    created_at, updated_at, status, return_requested_at, unanswered_since,
                    refused_returns, refund_awaited_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT (tenant_id, id) DO UPDATE SET
                    order_id = excluded.order_id, line_count = excluded.line_count,
                    status = excluded.status,
                    item_count = excluded.item_count, updated_at = excluded.updated_at,
                    return_requested_at = excluded.return_requested_at,
                    unanswered_since = excluded.unanswered_since,
                    refused_returns = excluded.refused_returns,
                    refund_awaited_at = excluded.refund_awaited_at",
                (
                    *tenant_id,
                    cart.id.as_str(),
                    cart.order_id.as_deref(),
                    cart.lines.len() as i64,
                    i64::from(cart.item_count()),
                    cart.created_at as i64,
                    cart.updated_at as i64,
                    cart.status(),
                    cart.return_requested_at().map(|at| at as i64),
                    cart.unanswered_since().map(|at| at as i64),
                    refused_returns.as_str(),
                    cart.refund_awaited_since().map(|at| at as i64),
                ),
            )
            .await?;
            OPEN_CARTS.settle(tx, tenant_id, &cart.id, was).await
        })
    })
    .await
}

/// Writes the row of an order as the write model sees it (the whole order
/// as its page shows it in `state`), and one row per product it holds, in
/// one transaction.
pub(crate) async fn upsert_order(
    db: &Db,
    tenant_id: &str,
    order: &OrderState,
) -> anyhow::Result<()> {
    let state = OrderRecord::of(order).to_json()?;
    let env = (tenant_id, order, state);
    db.write(&env, |tx, (tenant_id, order, state)| {
        Box::pin(async move {
            let was = ORDERS.of(tx, tenant_id, &order.id).await?;
            execute(
                tx,
                "INSERT INTO orders_orders (tenant_id, id, reference, cart_id, status, email, name,
                    country, item_count, total_cents, currency, placed_at, updated_at, payment_id,
                    refunded_cents, discount_id, discount_code, discount_cents, supplier,
                    payment_state, capture_before, capture_requested_at, cancel_requested_at,
                    paid_at, refund_requested_at, hold_reminder_at, state, search_text, source,
                    replacement_due_at, replacements_wanted, unsent, unsent_since,
                    unsent_notice_at, refund_awaited_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33,
                    ?34, ?35)
                 ON CONFLICT (tenant_id, id) DO UPDATE SET
                    status = excluded.status, updated_at = excluded.updated_at,
                    unsent = excluded.unsent, unsent_since = excluded.unsent_since,
                    unsent_notice_at = excluded.unsent_notice_at,
                    refund_awaited_at = excluded.refund_awaited_at,
                    item_count = excluded.item_count, total_cents = excluded.total_cents,
                    replacement_due_at = excluded.replacement_due_at,
                    replacements_wanted = excluded.replacements_wanted,
                    refunded_cents = excluded.refunded_cents, discount_id = excluded.discount_id,
                    discount_code = excluded.discount_code, discount_cents = excluded.discount_cents,
                    supplier = excluded.supplier,
                    payment_state = excluded.payment_state,
                    capture_before = excluded.capture_before,
                    capture_requested_at = excluded.capture_requested_at,
                    cancel_requested_at = excluded.cancel_requested_at,
                    paid_at = excluded.paid_at,
                    refund_requested_at = excluded.refund_requested_at,
                    hold_reminder_at = excluded.hold_reminder_at, state = excluded.state",
                params_from_iter([
                    Value::from(*tenant_id),
                    Value::from(order.id.as_str()),
                    Value::from(order.reference.as_str()),
                    Value::from(order.cart_id.as_str()),
                    Value::from(order.status.as_str()),
                    Value::from(order.email.as_str()),
                    Value::from(order.shipping.name.as_str()),
                    Value::from(order.shipping.country.as_str()),
                    Value::from(i64::from(order.item_count())),
                    Value::from(order.total_cents as i64),
                    Value::from(order.currency.as_str()),
                    Value::from(order.placed_at as i64),
                    Value::from(order.updated_at as i64),
                    Value::from(order.payment.payment_id.as_str()),
                    Value::from(order.refunded_cents as i64),
                    Value::from(order.discount.as_ref().map(|d| d.discount_id.as_str())),
                    Value::from(order.discount.as_ref().map(|d| d.code.as_str())),
                    Value::from(order.discount.as_ref().map_or(0, |d| d.amount_cents as i64)),
                    Value::from(order.supplier.as_deref()),
                    Value::from(order.payment_state()),
                    Value::from(order.payment.capture_before.map(|at| at as i64)),
                    Value::from(
                        order
                            .pending_capture
                            .as_ref()
                            .map(|pending| pending.requested_at as i64),
                    ),
                    Value::from(
                        order
                            .pending_cancellation
                            .as_ref()
                            .map(|pending| pending.requested_at as i64),
                    ),
                    Value::from(order.paid_at.map(|at| at as i64)),
                    Value::from(
                        order
                            .pending_refund
                            .as_ref()
                            .map(|pending| pending.requested_at as i64),
                    ),
                    Value::from(order.hold_reminder_due_at().map(|at| at as i64)),
                    Value::from(state.as_str()),
                    // Left out of the update, like the three it is made of,
                    // so its index builds no segment after the first write.
                    Value::from(tenant_search_key(
                        tenant_id,
                        &format!(
                            "{} {} {}",
                            order.reference, order.email, order.shipping.name
                        ),
                    )),
                    // Written with `Placed`, so never updated either.
                    Value::from(order.source.as_ref().map(|source| source.channel())),
                    Value::from(order.replacement_due_at().map(|at| at as i64)),
                    Value::from(i64::from(order.replacements_wanted())),
                    Value::from(order.unsent().map(|(what, _)| what.as_str())),
                    Value::from(order.unsent().map(|(_, since)| since as i64)),
                    Value::from(order.unsent_notice_due_at().map(|at| at as i64)),
                    Value::from(order.refund_awaited_since().map(|at| at as i64)),
                ]),
            )
            .await?;
            ORDERS.settle(tx, tenant_id, &order.id, was).await?;
            // A product stays one the order held once goods of it were
            // replaced: a repeat finds its rows there.
            for line in &order.lines {
                execute(
                    tx,
                    "INSERT OR IGNORE INTO orders_order_products (tenant_id, product_id, order_id)
                     VALUES (?1, ?2, ?3)",
                    (*tenant_id, line.product_id.as_str(), order.id.as_str()),
                )
                .await?;
            }
            crate::query::sales::settle_sale(tx, tenant_id, order).await
        })
    })
    .await
}
