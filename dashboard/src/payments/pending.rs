//! Settles what an order or a cart asked of the provider and did not get an
//! answer to.
//!
//! The money of an order is taken, or given back, by whoever asked for it,
//! at once ([`settle`](super::settle)). A provider that could not be reached
//! then, a node that stopped in between, or a webhook that never came leaves
//! the order waiting: a capture, a cancellation or a refund asked and not
//! settled, a hold that lapsed with nobody told, an order of goods the shop
//! holds whose money nobody asked for. A payment a cart asked to give back
//! (`Cart::PaymentReturnRequested`) waits the same way. And an order whose
//! shopper did not answer an offer of replacements in time is cancelled
//! here, its hold given back, a day before the hold would lapse on its own
//! (#973). An order whose money was taken and that waits with goods
//! nobody will send (its supplier closed its order for them and the shop
//! offered nothing, or the supplier was never given the order) is ended
//! here too, once the days the shop gives are over: the goods refunded, or
//! the order cancelled and refunded (#1096). And a refund the provider
//! holds without having made it (a method that takes days) is read again
//! every [`AWAITED_RECHECK_SECS`], were the provider's word that it went
//! through, or failed, never to come (#1086), the refund a payment went
//! back from a cart by among them (#1163). So every node
//! sweeps, on a timer, the orders and carts the read model says are in one
//! of those states for more than [`ASKED_SECS`], and settles each with the
//! provider. Two nodes doing it at once ask the provider twice, under the
//! same keys; its answer is recorded once.
//!
//! A shop that is suspended is skipped. One that stopped taking payments is
//! settled with the keys it keeps for that; one whose keys are forgotten
//! still settles what asks the provider nothing: the cancellation of an
//! order whose hold went back already. An order the provider would not
//! answer for is asked about again only after
//! [`RECHECK_SECS`](super::RECHECK_SECS).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use timada_orders::{
    Declined, OrderError, OrderState, OrderStatus, REPLACEMENT_UNANSWERED_REASON, Unsent,
    payments_due, refunds_awaited, replacements_due, return_refunds_awaited, returns_due,
    unsent_since,
};
use tokio::task::JoinHandle;

use super::settle::{self, CancelOutcome, CaptureOutcome};
use super::webhook::{Outcome, reconcile, reconcile_refunds, reconcile_return};
use super::{
    Account, DASHBOARD_ACTOR, PaymentState, Payments, RECHECK_SECS, SuppliedGoods, capture,
};
use crate::cluster::Executor;
use crate::db::Db;

/// How long a request stands before the sweep settles it: whoever asked is
/// given that long to do it.
pub const ASKED_SECS: u64 = 60;

/// The most orders one sweep looks at, every shop together.
const ORDERS_PER_SWEEP: i64 = 500;

/// How long the sweep leaves an order alone after reading the refunds it
/// waits for: the provider says on its own when one is made or fails, and
/// such a refund takes days, so the sweep only stands in for a word lost.
pub const AWAITED_RECHECK_SECS: u64 = 6 * 60 * 60;

/// The most orders waiting with goods nobody will send one sweep reads the
/// rows of, every shop together, the longest waiting first. Only those past
/// their shop's days are looked at further.
const UNSENT_PER_SWEEP: i64 = 5_000;

/// The shortest time a shop gives before such an order is ended: a day, the
/// least its setting takes. An order that waited less is not read at all.
const SHORTEST_WAIT_SECS: u64 = DAY_SECS;

const DAY_SECS: u64 = 24 * 60 * 60;

/// The guard, poisoned or not: nothing held under this lock is left half
/// written by a panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Unix seconds now.
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The sweep, with what it needs outside any request.
pub struct PendingPayments {
    /// The read models: the orders and carts waiting on the provider.
    db: Db,
    /// The store, every tenant's, read from this node's file: what an order
    /// or a cart asked of the provider is asked again under the same keys,
    /// and its answer recorded at the version read.
    store: Executor,
    payments: Arc<Payments>,
    /// Who supplies the shops' goods: an order nobody gave its supplier is
    /// ended only while a supplier still buys some of what it holds.
    goods: Arc<dyn SuppliedGoods>,
    /// The orders, and the payments carts give back, the provider did not
    /// answer for, and the unix seconds from which the sweep asks again.
    recheck_at: Mutex<HashMap<String, u64>>,
}

impl PendingPayments {
    /// `goods` says who supplies the shops' goods.
    pub fn new(
        db: Db,
        store: Executor,
        payments: Arc<Payments>,
        goods: Arc<dyn SuppliedGoods>,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            store,
            payments,
            goods,
            recheck_at: Mutex::default(),
        })
    }

    /// Sweeps every `every`, the first time right away.
    pub fn start(self: Arc<Self>, every: Duration) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                if let Err(err) = self.sweep(now()).await {
                    tracing::error!(error = %err, "pending payments not swept");
                }
            }
        })
    }

    /// Settles the orders and the payments given back waiting on the
    /// provider at `now`, shop by shop; returns how many it settled. A shop
    /// that fails is logged and the others go on.
    pub async fn sweep(&self, now: u64) -> anyhow::Result<usize> {
        let asked_before = now.saturating_sub(ASKED_SECS) as i64;
        let mut settled = 0;
        // Orders whose money was taken and that wait with goods nobody
        // will send, past the days their shop gives: what ending them asks
        // of the provider is settled right away, or by the pass below.
        let waited = now.saturating_sub(SHORTEST_WAIT_SECS) as i64;
        let unsent = unsent_since(&self.db, waited, UNSENT_PER_SWEEP).await?;
        let mut waits: HashMap<&str, Option<u64>> = HashMap::new();
        for row in &unsent {
            let tenant_id = row.tenant_id.as_str();
            let wait_secs = match waits.get(tenant_id) {
                Some(wait_secs) => *wait_secs,
                None => {
                    let wait_secs = match self.unsent_wait_secs(tenant_id).await {
                        Ok(wait_secs) => wait_secs,
                        Err(err) => {
                            tracing::error!(%tenant_id, error = %err, "a shop's orders nobody sends not swept");
                            None
                        }
                    };
                    waits.insert(tenant_id, wait_secs);
                    wait_secs
                }
            };
            let Some(wait_secs) = wait_secs else {
                continue;
            };
            if (row.unsent_since as u64).saturating_add(wait_secs) > now {
                continue;
            }
            match self.end_unsent(tenant_id, &row.id, now, wait_secs).await {
                Ok(true) => settled += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(tenant = %tenant_id, order = %row.id, error = %err, "a paid order nobody sends is not ended yet");
                }
            }
        }
        // Offers of replacements nobody answered in time, first: what they
        // cancel is settled with the provider right away, or by the pass
        // below a sweep later.
        for row in replacements_due(&self.db, now as i64, ORDERS_PER_SWEEP).await? {
            match self.cancel_unanswered(&row.tenant_id, &row.id, now).await {
                Ok(true) => settled += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(tenant = %row.tenant_id, order = %row.id, error = %err, "an order whose shopper did not answer the replacements offered is not cancelled yet");
                }
            }
        }
        let due = payments_due(&self.db, now as i64, asked_before, ORDERS_PER_SWEEP).await?;
        for orders in due.chunk_by(|a, b| a.tenant_id == b.tenant_id) {
            let tenant_id = orders[0].tenant_id.as_str();
            let ids: Vec<&str> = orders.iter().map(|row| row.id.as_str()).collect();
            match self.sweep_tenant(tenant_id, &ids, now).await {
                Ok(count) => settled += count,
                Err(err) => {
                    tracing::error!(%tenant_id, error = %err, "a shop's pending payments not swept");
                }
            }
        }
        let returning = returns_due(&self.db, asked_before, ORDERS_PER_SWEEP).await?;
        for carts in returning.chunk_by(|a, b| a.tenant_id == b.tenant_id) {
            let tenant_id = carts[0].tenant_id.as_str();
            let ids: Vec<&str> = carts.iter().map(|row| row.id.as_str()).collect();
            match self.sweep_returns(tenant_id, &ids, now).await {
                Ok(count) => settled += count,
                Err(err) => {
                    tracing::error!(%tenant_id, error = %err, "a shop's payments to give back not swept");
                }
            }
        }
        // The refunds the provider holds and has not made: how each stands
        // now, the longest waiting first.
        for row in refunds_awaited(&self.db, ORDERS_PER_SWEEP).await? {
            let key = format!("awaited:{}", row.id);
            if self.left_alone(&key, now) {
                continue;
            }
            match self.read_awaited(&row.tenant_id, &row.id).await {
                Ok(true) => settled += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(tenant = %row.tenant_id, order = %row.id, error = %err, "an order's awaited refund not read");
                }
            }
            lock(&self.recheck_at).insert(key, now + AWAITED_RECHECK_SECS);
        }
        // The same for the refunds payments went back from a cart by.
        for row in return_refunds_awaited(&self.db, ORDERS_PER_SWEEP).await? {
            let key = format!("awaited-return:{}", row.id);
            if self.left_alone(&key, now) {
                continue;
            }
            match self.read_awaited_return(&row.tenant_id, &row.id).await {
                Ok(true) => settled += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(tenant = %row.tenant_id, cart = %row.id, error = %err, "the awaited refund of a payment given back not read");
                }
            }
            lock(&self.recheck_at).insert(key, now + AWAITED_RECHECK_SECS);
        }
        lock(&self.recheck_at).retain(|_, at| *at > now);
        Ok(settled)
    }

    /// Reads at the provider the refunds the cart `cart_id` gave payments
    /// back by and still waits for, and records the ones made or failed
    /// since: whether none is awaited any more. A shop that is suspended,
    /// or took its account away, is left as it is.
    async fn read_awaited_return(&self, tenant_id: &str, cart_id: &str) -> anyhow::Result<bool> {
        let Some(account) = self.account(tenant_id).await? else {
            return Ok(false);
        };
        let orders = timada_orders::Command::new(self.store.clone(), tenant_id);
        let Some(cart) = orders.load_cart_even_dropped(cart_id).await? else {
            return Ok(false);
        };
        let awaited: Vec<String> = cart
            .requests
            .iter()
            .filter_map(|request| request.refund.as_ref())
            .filter(|refund| refund.awaited_since.is_some())
            .map(|refund| refund.payment_id.clone())
            .collect();
        if awaited.is_empty() {
            return Ok(false);
        }
        for payment_id in &awaited {
            // The payment says what currency the refund is in.
            let status = self
                .payments
                .gateway
                .payment_status(&account.secret_key, payment_id)
                .await?;
            reconcile_return(
                &self.payments,
                &account,
                &orders,
                cart_id,
                payment_id,
                &status.currency,
            )
            .await?;
        }
        Ok(orders
            .load_cart_even_dropped(cart_id)
            .await?
            .is_some_and(|cart| cart.refund_awaited_since().is_none()))
    }

    /// Reads at the provider the refunds the order `order_id` waits for,
    /// and records the ones made or failed since: whether none is awaited
    /// any more. A shop that is suspended, or took its account away, is
    /// left as it is.
    async fn read_awaited(&self, tenant_id: &str, order_id: &str) -> anyhow::Result<bool> {
        let Some(account) = self.account(tenant_id).await? else {
            return Ok(false);
        };
        let orders = timada_orders::Command::new(self.store.clone(), tenant_id);
        let Some(order) = orders.load_order(order_id).await? else {
            return Ok(false);
        };
        if order.refund_awaited_since().is_none() {
            return Ok(false);
        }
        reconcile_refunds(
            &self.payments,
            &account,
            tenant_id,
            self.store.clone(),
            &order.cart_id,
            &order.payment.payment_id,
            &order.payment.currency,
        )
        .await?;
        Ok(orders
            .load_order(order_id)
            .await?
            .is_some_and(|order| order.refund_awaited_since().is_none()))
    }

    /// How long the shop `tenant_id` lets an order whose money was taken
    /// wait with goods nobody will send, in seconds: the days it gives to
    /// answer an offer of replacements on a paid order. `None` for a shop
    /// that is suspended or gone, whose orders are left as they are.
    async fn unsent_wait_secs(&self, tenant_id: &str) -> anyhow::Result<Option<u64>> {
        let tenant = self.payments.active_tenant(&self.store, tenant_id).await?;
        Ok(tenant.map(|tenant| u64::from(tenant.replacement_answer_days()) * DAY_SECS))
    }

    /// Ends what the paid order `order_id` waits for with nothing on its
    /// way, when it did for `wait_secs` at `now`: whether anything was
    /// ended. The read model named it; the order's own stream decides (an
    /// offer made, the order placed or taken out a moment ago leaves it
    /// alone).
    ///
    /// Goods its supplier cannot fill, with nothing offered for them, are
    /// refunded as if the shopper had taken their money back, and the rest
    /// of the order goes on; being all it held, it is cancelled and
    /// refunded whole. An order its supplier was never given, or refused,
    /// is cancelled and refunded whole, as the hold of a card would have
    /// lapsed, unless no supplier buys any of what it still holds: that
    /// one is the shop's to send.
    async fn end_unsent(
        &self,
        tenant_id: &str,
        order_id: &str,
        now: u64,
        wait_secs: u64,
    ) -> anyhow::Result<bool> {
        let orders = timada_orders::Command::new(self.store.clone(), tenant_id);
        let Some(order) = orders.load_order(order_id).await? else {
            return Ok(false);
        };
        if !order.unsent_due_at(wait_secs).is_some_and(|due| due <= now) {
            return Ok(false);
        }
        match order.unsent() {
            Some((Unsent::Goods, _)) => self.refund_unsent(&orders, &order, now, wait_secs).await,
            Some((Unsent::Order, _)) => {
                if self
                    .goods
                    .supplier_of(tenant_id, &order.lines)
                    .await?
                    .is_none()
                {
                    return Ok(false);
                }
                if orders
                    .expire_unordered(DASHBOARD_ACTOR, order_id, now, wait_secs)
                    .await?
                    .is_none()
                {
                    return Ok(false);
                }
                tracing::info!(tenant = %tenant_id, order = %order_id, "a paid order was not given to its supplier in time: it is cancelled and refunded");
                if let Some(account) = self.account(tenant_id).await? {
                    settle::settle_cancellation(&self.payments, &account, &orders, order_id)
                        .await?;
                }
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Settles the goods of the paid order `order` told missing with
    /// nothing offered for them for `wait_secs` at `now`, as
    /// [`refund_unanswered`](Self::refund_unanswered) does the offers
    /// nobody answered. One refund at a time: an order with several such
    /// goods takes a sweep for each.
    async fn refund_unsent(
        &self,
        orders: &timada_orders::Command<Executor>,
        order: &OrderState,
        now: u64,
        wait_secs: u64,
    ) -> anyhow::Result<bool> {
        let tenant_id = orders.tenant();
        let mut settled = false;
        for line in &order.unfilled {
            let expired = orders
                .expire_missing(
                    DASHBOARD_ACTOR,
                    &order.id,
                    &line.product_id,
                    line.variant_id.as_deref(),
                    now,
                    wait_secs,
                )
                .await;
            let declined = match expired {
                Ok(Some(declined)) => declined,
                Ok(None) => continue,
                // A refund of it is on its way: the next sweep's.
                Err(OrderError::RefundPending) => break,
                Err(err) => return Err(err.into()),
            };
            tracing::info!(tenant = %tenant_id, order = %order.id, product = %line.product_id, "nothing was offered in time for goods the supplier will not send: they are refunded");
            settled = true;
            let Some(account) = self.account(tenant_id).await? else {
                break;
            };
            match declined {
                Declined::Cancelling(_) => {
                    settle::settle_cancellation(&self.payments, &account, orders, &order.id)
                        .await?;
                    break;
                }
                Declined::Dropped => {
                    if !settle::settle_refund(&self.payments, &account, orders, &order.id).await? {
                        break;
                    }
                }
            }
        }
        Ok(settled)
    }

    /// Cancels the order `order_id` when its shopper's answer to an offer of
    /// replacements is overdue at `now`, and gives its hold back: whether it
    /// did. The read model named it; the order's own stream decides (an
    /// answer, or the offer taken back, a moment ago leaves it alone). A
    /// provider that does not answer leaves the cancellation standing for
    /// the sweep.
    async fn cancel_unanswered(
        &self,
        tenant_id: &str,
        order_id: &str,
        now: u64,
    ) -> anyhow::Result<bool> {
        let orders = timada_orders::Command::new(self.store.clone(), tenant_id);
        let Some(order) = orders.load_order(order_id).await? else {
            return Ok(false);
        };
        let overdue = order.replacement_due_at().is_some_and(|due| due <= now);
        if !overdue {
            return Ok(false);
        }
        // Its money was taken: only the goods nobody answered for are
        // refunded, and the rest of the order goes on (#993).
        if order.replaces_paid() {
            return self.refund_unanswered(&orders, &order, now).await;
        }
        match orders
            .request_cancellation(
                DASHBOARD_ACTOR,
                order_id,
                REPLACEMENT_UNANSWERED_REASON.to_owned(),
                false,
            )
            .await
        {
            Ok(_) => {}
            // Something else moved it on meanwhile: no longer this pass's.
            Err(
                OrderError::CapturePending
                | OrderError::SupplierOrdered
                | OrderError::NotCancellable,
            ) => return Ok(false),
            Err(err) => return Err(err.into()),
        }
        tracing::info!(tenant = %tenant_id, order = %order_id, "the shopper did not answer the replacements offered in time: the order is cancelled");
        if let Some(account) = self.account(tenant_id).await? {
            settle::settle_cancellation(&self.payments, &account, &orders, order_id).await?;
        }
        Ok(true)
    }

    /// Settles the offers of the paid order `order` whose time to answer is
    /// over at `now` as a shopper taking their money back would have: the
    /// goods leave the order and what they were charged is refunded, or,
    /// being all it held, the order is cancelled and refunded whole.
    /// Whether anything was settled. One refund at a time: an order with
    /// several overdue offers takes a sweep for each.
    async fn refund_unanswered(
        &self,
        orders: &timada_orders::Command<Executor>,
        order: &timada_orders::OrderState,
        now: u64,
    ) -> anyhow::Result<bool> {
        let tenant_id = orders.tenant();
        let mut settled = false;
        for offer in order
            .replacement_offers
            .iter()
            .filter(|offer| offer.answer_before <= now)
        {
            let expired = orders
                .expire_replacement(
                    DASHBOARD_ACTOR,
                    &order.id,
                    &offer.product_id,
                    offer.variant_id.as_deref(),
                    now,
                )
                .await;
            let declined = match expired {
                Ok(Some(declined)) => declined,
                Ok(None) => continue,
                // A refund of it is on its way: the next sweep's.
                Err(OrderError::RefundPending) => break,
                Err(err) => return Err(err.into()),
            };
            tracing::info!(tenant = %tenant_id, order = %order.id, product = %offer.product_id, "the shopper did not answer the replacements offered in time: the goods are refunded");
            settled = true;
            let Some(account) = self.account(tenant_id).await? else {
                break;
            };
            match declined {
                timada_orders::Declined::Cancelling(_) => {
                    settle::settle_cancellation(&self.payments, &account, orders, &order.id)
                        .await?;
                    break;
                }
                timada_orders::Declined::Dropped => {
                    if !settle::settle_refund(&self.payments, &account, orders, &order.id).await? {
                        break;
                    }
                }
            }
        }
        Ok(settled)
    }

    /// The tenant's provider account, unless it is suspended or took it away.
    async fn account(&self, tenant_id: &str) -> anyhow::Result<Option<Account>> {
        let tenant = self.payments.active_tenant(&self.store, tenant_id).await?;
        Ok(match tenant {
            Some(tenant) => self.payments.account_of(&tenant)?,
            None => None,
        })
    }

    /// Whether the sweep leaves `key` (an order, a payment) alone at `now`.
    fn left_alone(&self, key: &str, now: u64) -> bool {
        lock(&self.recheck_at).get(key).is_some_and(|at| *at > now)
    }

    async fn sweep_tenant(&self, tenant_id: &str, ids: &[&str], now: u64) -> anyhow::Result<usize> {
        let Some(tenant) = self.payments.active_tenant(&self.store, tenant_id).await? else {
            return Ok(0);
        };
        // A shop without its provider account still settles what asks the
        // provider nothing: the cancellations of orders whose hold went back.
        let account = self.payments.account_of(&tenant)?;
        let orders = timada_orders::Command::new(self.store.clone(), tenant_id);
        let mut settled = 0;
        for order_id in ids {
            if self.left_alone(order_id, now) {
                continue;
            }
            if settle::settle_released_cancellation(&orders, order_id)
                .await?
                .is_some()
            {
                settled += 1;
                continue;
            }
            let Some(account) = &account else {
                continue;
            };
            let Some(order) = orders.load_order(order_id).await? else {
                continue;
            };
            let answered = if order.pending_cancellation.is_some() {
                settle::settle_cancellation(&self.payments, account, &orders, order_id).await?
                    == CancelOutcome::Cancelled
            } else if order.pending_capture.is_some() {
                settle::capture(&self.payments, account, &orders, order_id).await?
                    != CaptureOutcome::Unanswered
            } else if order.pending_refund.is_some() {
                settle::settle_refund(&self.payments, account, &orders, order_id).await?
            } else if order.status != OrderStatus::Authorized || order.released_at.is_some() {
                // Settled, or kept open without its hold for the merchant:
                // nothing to ask the provider.
                true
            } else if order
                .payment
                .capture_before
                .is_some_and(|before| before <= now)
            {
                self.read_hold(
                    account,
                    tenant_id,
                    &order.cart_id,
                    &order.payment.payment_id,
                )
                .await?
            } else if order.supplier.is_none() && order.may_capture() {
                capture::take_payment(
                    &self.payments,
                    &self.store,
                    tenant_id,
                    order_id,
                    DASHBOARD_ACTOR,
                )
                .await?;
                true
            } else {
                true
            };
            if answered {
                settled += 1;
            } else {
                lock(&self.recheck_at).insert((*order_id).to_owned(), now + RECHECK_SECS);
            }
        }
        Ok(settled)
    }

    /// Gives back the payments the tenant's carts asked to return, as the
    /// webhook would: the provider is asked how each stands, and the return
    /// is finished under the reason it was asked with.
    async fn sweep_returns(
        &self,
        tenant_id: &str,
        cart_ids: &[&str],
        now: u64,
    ) -> anyhow::Result<usize> {
        let Some(account) = self.account(tenant_id).await? else {
            return Ok(0);
        };
        let orders = timada_orders::Command::new(self.store.clone(), tenant_id);
        let mut settled = 0;
        for cart_id in cart_ids {
            let Some(cart) = orders.load_cart(cart_id).await? else {
                continue;
            };
            let returning = cart
                .requests
                .iter()
                .filter_map(|request| request.returning.as_ref());
            for pending in returning {
                let payment_id = pending.payment_id.as_str();
                if self.left_alone(payment_id, now) {
                    continue;
                }
                let status = self
                    .payments
                    .gateway
                    .payment_status(&account.secret_key, payment_id)
                    .await;
                let returned = match status {
                    Ok(status) => {
                        reconcile(
                            &self.payments,
                            &account,
                            tenant_id,
                            self.store.clone(),
                            cart_id,
                            &status,
                        )
                        .await
                    }
                    Err(err) => Err(err),
                };
                match returned {
                    Ok(Outcome::Returned { .. } | Outcome::NotReturned { .. }) => settled += 1,
                    Ok(outcome) => {
                        tracing::warn!(%tenant_id, cart = %cart_id, payment = %payment_id, ?outcome, "a payment to give back is not given back yet");
                        lock(&self.recheck_at).insert(payment_id.to_owned(), now + RECHECK_SECS);
                    }
                    Err(err) => {
                        tracing::warn!(%tenant_id, cart = %cart_id, payment = %payment_id, error = %err, "a payment to give back could not be now");
                        lock(&self.recheck_at).insert(payment_id.to_owned(), now + RECHECK_SECS);
                    }
                }
            }
        }
        Ok(settled)
    }

    /// Asks the provider about a hold whose time ran out and records what it
    /// says: dropped, the order is cancelled. Whether it answered.
    async fn read_hold(
        &self,
        account: &Account,
        tenant_id: &str,
        cart_id: &str,
        payment_id: &str,
    ) -> anyhow::Result<bool> {
        let status = match self
            .payments
            .gateway
            .payment_status(&account.secret_key, payment_id)
            .await
        {
            Ok(status) => status,
            Err(err) => {
                tracing::warn!(%tenant_id, payment = %payment_id, error = %err, "a lapsed hold could not be read now");
                return Ok(false);
            }
        };
        if status.state == PaymentState::Authorized {
            // Still held past what the card said: asked again later.
            return Ok(false);
        }
        reconcile(
            &self.payments,
            account,
            tenant_id,
            self.store.clone(),
            cart_id,
            &status,
        )
        .await?;
        Ok(true)
    }
}
