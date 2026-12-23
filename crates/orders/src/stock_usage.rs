//! Takes what a paid order sold off the shelf, and puts it back when the
//! order is cancelled. A product sent in place of goods the supplier no
//! longer has is taken off the shelf when the shopper takes it, as a take
//! of its own, and put back with the order's. What it replaces stays
//! taken: the supplier has none of it, and its stock follows the
//! supplier's.
//!
//! The dashboard holds the stock before the shopper is asked to pay; this
//! subscription turns the hold into sold goods when the order is placed, so
//! the hold never lapses and gives back what an order already took. Delivery
//! may repeat: an order takes its share, and gives it back, once (the
//! catalog keeps what each order took in a stream of the order's own).
//!
//! A placed order also marks each of its products ordered, so the catalog
//! refuses to delete them: they stay on record, archived at most.

use std::collections::BTreeSet;

use evento::{
    Evento, Executor,
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_catalog::{CatalogError, StockLine};

use crate::aggregator::{Cancelled, Placed, ReplacementAccepted};
use crate::command::order_projection;
use crate::value_object::OrderLine;
use crate::value_object::replacement_take_id;

/// The cursor identity of the subscription, in the store.
pub const STOCK_USAGE_SUBSCRIPTION: &str = "timada-orders/stock-usage";

/// Who takes the goods off the shelf, in the stock streams.
const ORDERS_ACTOR: &str = "timada-orders";

/// The store, to write with (a handler only borrows the executor it runs
/// on).
#[derive(Clone)]
struct Store(Evento);

/// Builds the subscription over every tenant and routing key; `store` is
/// the store it follows, which it writes the stock to (in the tenant of
/// the order).
pub fn stock_usage_subscription<E: Executor>(store: Evento) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(STOCK_USAGE_SUBSCRIPTION)
        .data(Store(store))
        .handler(on_placed())
        .handler(on_replacement_accepted())
        .handler(on_cancelled())
        // A saga: it follows the node's own work group (the executor's default
        // routing key), so a work group's nodes do its work and the other
        // work groups' nodes leave it to them.
        .retry(5)
}

/// What the lines of an order took, thing by thing.
pub fn stock_lines(lines: &[OrderLine]) -> Vec<StockLine> {
    lines
        .iter()
        .map(|line| StockLine {
            product_id: line.product_id.clone(),
            variant_id: line.variant_id.clone(),
            quantity: line.quantity,
        })
        .collect()
}

/// A product gone from the store has no stock left to count.
fn settled(result: Result<(), CatalogError>) -> anyhow::Result<()> {
    match result {
        Ok(()) | Err(CatalogError::NotFound) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

#[evento::subscription]
async fn on_placed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Placed>,
) -> anyhow::Result<()> {
    let store: Store = context.extract();
    let catalog = timada_catalog::Command::new(store.0, &event.tenant);
    let products: BTreeSet<&str> = event
        .data
        .lines
        .iter()
        .map(|line| line.product_id.as_str())
        .collect();
    for product_id in products {
        catalog
            .mark_ordered(ORDERS_ACTOR, product_id, &event.aggregate_id)
            .await?;
    }
    let lines = stock_lines(&event.data.lines);
    settled(
        catalog
            .consume_stock(
                ORDERS_ACTOR,
                &event.data.cart_id,
                &event.aggregate_id,
                &lines,
            )
            .await,
    )
}

/// The product a shopper took in place of goods the supplier no longer has
/// leaves the shelf, as many as it replaces, and is marked ordered.
#[evento::subscription]
async fn on_replacement_accepted<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ReplacementAccepted>,
) -> anyhow::Result<()> {
    let store: Store = context.extract();
    let Some(order) = order_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let Some(answer) = order
        .replacements
        .iter()
        .find(|answer| answer.version == event.version)
    else {
        return Ok(());
    };
    let catalog = timada_catalog::Command::new(store.0, &event.tenant);
    let choice = &event.data.choice;
    catalog
        .mark_ordered(ORDERS_ACTOR, &choice.product_id, &event.aggregate_id)
        .await?;
    settled(
        catalog
            .consume_stock(
                ORDERS_ACTOR,
                &order.cart_id,
                &replacement_take_id(&event.aggregate_id, event.version),
                &[StockLine {
                    product_id: choice.product_id.clone(),
                    variant_id: choice.variant_id.clone(),
                    quantity: answer.quantity,
                }],
            )
            .await,
    )
}

#[evento::subscription]
async fn on_cancelled<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Cancelled>,
) -> anyhow::Result<()> {
    let store: Store = context.extract();
    let catalog = timada_catalog::Command::new(store.0, &event.tenant);
    settled(
        catalog
            .restore_stock(ORDERS_ACTOR, &event.aggregate_id)
            .await,
    )?;
    // And what the products taken in place of others took.
    let replaced = order_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
        .map(|order| order.replacements)
        .unwrap_or_default();
    for answer in replaced.iter().filter(|answer| answer.accepted.is_some()) {
        settled(
            catalog
                .restore_stock(
                    ORDERS_ACTOR,
                    &replacement_take_id(&event.aggregate_id, answer.version),
                )
                .await,
        )?;
    }
    Ok(())
}
