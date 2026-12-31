//! Settles an order's money with the provider when no page does: takes the
//! held money once it may be, at once for goods the shop holds itself
//! (`Order::Placed` naming no supplier) and once AliExpress took the order of
//! goods bought there (`Forward::Placed`), the goods the shop holds of a
//! mixed order with them, and once goods AliExpress no longer had left the
//! order or were replaced, should nothing it holds come from there any more;
//! and gives it back when AliExpress closed the order
//! (its `Order::CancellationRequested`). Every node runs it; the node whose
//! request lands on the order is the one that asks for a capture, a
//! cancellation is settled by whichever node gets to it (the provider makes
//! it once), and a provider that could not be reached is asked again by the
//! sweep ([`PendingPayments`](super::PendingPayments)). Replayed, a request
//! finds the money settled, and does nothing.
//!
//! The pass serves every tenant of the work group, so only the store's own
//! faults fail it (`saga_fault`). A fault of the order's own is recorded on
//! it (`Order::CaptureFailed`, when this node's request stands; the merchant
//! takes the payment again from the order page) or left to the sweep (a
//! cancellation), and the event given up on, a dead letter (#483).

use std::sync::Arc;

use evento::{
    Evento, Executor,
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_aliexpress::ALIEXPRESS_ACTOR;
use timada_aliexpress::aggregator::forward::Placed as PlacedOnAliexpress;
use timada_orders::aggregator::{
    CancellationRequested, Placed, ReplacementAccepted, ReplacementDeclined,
};
use timada_orders::{CaptureClaim, OrderError};

use super::{DASHBOARD_ACTOR, Payments, costs, settle};
use crate::ecb::EuroRates;
use crate::saga_fault::{event_fault, fault, recorded};

/// The cursor identity of the subscription, in the store.
pub const ORDER_PAYMENTS_SUBSCRIPTION: &str = "timada-dashboard/order-payments";

/// The store, to write with.
#[derive(Clone)]
struct Store(Evento);

/// The euro reference rates, which an order's costs are said again at.
#[derive(Clone)]
struct Rates(Arc<dyn EuroRates>);

pub fn order_payments_subscription<E: Executor>(
    payments: Arc<Payments>,
    store: Evento,
    rates: Arc<dyn EuroRates>,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(ORDER_PAYMENTS_SUBSCRIPTION)
        .data(payments)
        .data(Store(store))
        .data(Rates(rates))
        .handler(on_placed())
        .handler(on_placed_on_aliexpress())
        .handler(on_cancellation_requested())
        .handler(on_replacement_accepted())
        .handler(on_replacement_declined())
        // A saga: it follows the node's own work group (the executor's default
        // routing key), so a work group's nodes do its work and the other
        // work groups' nodes leave it to them.
        .retry(5)
        // An order's own fault gives the event up: a dead letter, and the
        // pass goes on to the other tenants.
        .dead_letter()
        .fault(fault)
}

/// Asks for the money of `order_id` and, when this node asked, takes it.
/// An order cancelled meanwhile, or paid already, is nothing to do.
pub async fn take_payment(
    payments: &Payments,
    store: &Evento,
    tenant_id: &str,
    order_id: &str,
    actor: &str,
) -> anyhow::Result<()> {
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    match orders.request_capture(actor, order_id).await {
        Ok(CaptureClaim::Claimed(_)) => {}
        Ok(CaptureClaim::Pending(_) | CaptureClaim::Paid) => return Ok(()),
        Err(OrderError::OrderCancelled | OrderError::CancellationPending) => return Ok(()),
        Err(err) => return Err(err.into()),
    }
    let account = match payments.active_tenant(store, tenant_id).await? {
        Some(tenant) => payments.account_of(&tenant)?,
        None => None,
    };
    // A shop suspended, or without its account for now: the request stands
    // for the sweep.
    let Some(account) = account else {
        return Ok(());
    };
    settle::capture(payments, &account, &orders, order_id).await?;
    Ok(())
}

/// Settles `outcome` of a step about the order `order_id`: the store's fault
/// fails the pass; the order's own is recorded on it, when this node's
/// capture request stands (`CaptureFailed`: the merchant takes the payment
/// again), and the event given up on either way.
async fn settle_fault<E: Executor>(
    context: &Context<'_, E>,
    event: &evento::Event,
    order_id: Option<&str>,
    outcome: anyhow::Result<()>,
) -> anyhow::Result<()> {
    let Err(err) = outcome else {
        return Ok(());
    };
    let Some(reason) = event_fault(&err) else {
        return Err(err);
    };
    if let Some(order_id) = order_id {
        let store: Store = context.extract();
        let failure = timada_orders::Command::new(store.0, &event.tenant)
            .record_capture_failure(DASHBOARD_ACTOR, order_id, &reason)
            .await
            .map_err(anyhow::Error::from);
        recorded(failure, "the capture failure")?;
    }
    Err(err)
}

#[evento::subscription]
async fn on_placed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Placed>,
) -> anyhow::Result<()> {
    if event.data.supplier.is_some() {
        return Ok(());
    }
    let payments: Arc<Payments> = context.extract();
    let store: Store = context.extract();
    let taken = take_payment(
        &payments,
        &store.0,
        &event.tenant,
        &event.aggregate_id,
        DASHBOARD_ACTOR,
    )
    .await;
    settle_fault(context, &event, Some(&event.aggregate_id), taken).await
}

#[evento::subscription]
async fn on_placed_on_aliexpress<E: Executor>(
    context: &Context<'_, E>,
    event: Event<PlacedOnAliexpress>,
) -> anyhow::Result<()> {
    let payments: Arc<Payments> = context.extract();
    let store: Store = context.extract();
    let Some(forward) = timada_aliexpress::Command::new(store.0.clone(), &event.tenant)
        .load_forward_by_id(&event.aggregate_id)
        .await?
    else {
        return Ok(());
    };
    let taken = take_payment(
        &payments,
        &store.0,
        &event.tenant,
        &forward.order_id,
        ALIEXPRESS_ACTOR,
    )
    .await;
    settle_fault(context, &event, Some(&forward.order_id), taken).await
}

/// Takes the money of an order whose shopper answered an offer of
/// replacements when nothing it now holds is bought on AliExpress: no
/// order placed there will ever ask for it. One with goods from there
/// waits for them, as it did; one still waiting for an answer, cancelled
/// or being so, is left alone.
async fn take_if_own_goods(
    payments: &Payments,
    store: &Evento,
    tenant_id: &str,
    order_id: &str,
) -> anyhow::Result<()> {
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let Some(order) = orders.load_order(order_id).await? else {
        return Ok(());
    };
    // Answered once the money was taken: what the shopper is owed back was
    // asked for with their answer, and is made now rather than a sweep
    // later. A provider that does not answer leaves it to the sweep.
    if order.is_paid() {
        if order.pending_refund.is_some()
            && order.pending_cancellation.is_none()
            && let Some(tenant) = payments.active_tenant(store, tenant_id).await?
            && let Some(account) = payments.account_of(&tenant)?
        {
            settle::settle_refund(payments, &account, &orders, order_id).await?;
        }
        return Ok(());
    }
    if !order.replacement_offers.is_empty() || !order.may_capture() {
        return Ok(());
    }
    let links = timada_aliexpress::order_links(store, tenant_id, &order.lines).await?;
    if !timada_aliexpress::forward_items(&order.lines, &links)
        .items
        .is_empty()
    {
        return Ok(());
    }
    take_payment(payments, store, tenant_id, order_id, DASHBOARD_ACTOR).await
}

/// Says again what an order costs once the answer of `event` made it
/// worth less while its money was held ([`costs::say_again`]). The
/// store's fault fails the pass; any other is logged and the order keeps
/// the costs it had: its money is settled all the same.
async fn costs_follow<E: Executor>(
    context: &Context<'_, E>,
    event: &evento::Event,
) -> anyhow::Result<()> {
    let store: Store = context.extract();
    let rates: Rates = context.extract();
    let said = costs::say_again(
        &store.0,
        rates.0.as_ref(),
        &event.tenant,
        &event.aggregate_id,
        (event.version, event.timestamp),
    )
    .await;
    match said {
        Ok(_) => Ok(()),
        Err(err) => match event_fault(&err) {
            Some(reason) => {
                tracing::warn!(tenant = %event.tenant, order = %event.aggregate_id, %reason, "an order's costs were not said again after goods left it");
                Ok(())
            }
            None => Err(err),
        },
    }
}

#[evento::subscription]
async fn on_replacement_accepted<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ReplacementAccepted>,
) -> anyhow::Result<()> {
    costs_follow(context, &event).await?;
    let payments: Arc<Payments> = context.extract();
    let store: Store = context.extract();
    let taken = take_if_own_goods(&payments, &store.0, &event.tenant, &event.aggregate_id).await;
    settle_fault(context, &event, Some(&event.aggregate_id), taken).await
}

#[evento::subscription]
async fn on_replacement_declined<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ReplacementDeclined>,
) -> anyhow::Result<()> {
    costs_follow(context, &event).await?;
    let payments: Arc<Payments> = context.extract();
    let store: Store = context.extract();
    let taken = take_if_own_goods(&payments, &store.0, &event.tenant, &event.aggregate_id).await;
    settle_fault(context, &event, Some(&event.aggregate_id), taken).await
}

/// A cancellation AliExpress asked for (it closed the order): settled here,
/// as no page waits to settle it. A merchant's or a shopper's is settled by
/// the page that asked.
#[evento::subscription]
async fn on_cancellation_requested<E: Executor>(
    context: &Context<'_, E>,
    event: Event<CancellationRequested>,
) -> anyhow::Result<()> {
    if event.data.requested_by != ALIEXPRESS_ACTOR {
        return Ok(());
    }
    let payments: Arc<Payments> = context.extract();
    let store: Store = context.extract();
    let settled = async {
        let Some(tenant) = payments.active_tenant(&store.0, &event.tenant).await? else {
            return Ok(());
        };
        let orders = timada_orders::Command::new(store.0.clone(), &event.tenant);
        // Nothing held (its hold went back already): settled without the
        // provider, the shop's keys there or not.
        if settle::settle_released_cancellation(&orders, &event.aggregate_id)
            .await?
            .is_some()
        {
            return Ok(());
        }
        let Some(account) = payments.account_of(&tenant)? else {
            return Ok(());
        };
        settle::settle_cancellation(&payments, &account, &orders, &event.aggregate_id).await?;
        anyhow::Ok(())
    };
    // The cancellation stands: the sweep settles it, no capture request to
    // record a failure on.
    settle_fault(context, &event, None, settled.await).await
}
