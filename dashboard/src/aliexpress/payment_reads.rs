//! Reads a cart's imported goods again just before it is priced for payment,
//! so the shopper pays what AliExpress asks now: a price that moved is refused
//! as `price_changed`, goods it ran out of as `out_of_stock`. Nothing here
//! refuses anything: the checks of the payment go by the catalog, which the
//! read brought in step, and the goods a read cannot reach are priced as last
//! read.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use timada_aliexpress::{ALIEXPRESS_SUPPLIER, forward_items, link_of_product};
use timada_orders::OrderLine;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::{Aliexpress, SyncMode, SyncResult};
use crate::cluster::Executor;
use crate::db::Db;
use crate::payments::SuppliedGoods;

/// How long a payment waits for AliExpress to answer the reads of its cart.
/// The shopper waits for it on the checkout page, and the sale is safe
/// without it (the order is bought from the supplier at its price of the
/// day, the money held until then): a slow AliExpress must not hold the
/// shopper up. The reads carry on past it, and the next payment finds them
/// done.
const READ_WAIT: Duration = Duration::from_secs(2);

/// How long a payment then waits for the catalog to be brought in step with
/// what AliExpress answered. That is the store's work, as claiming and
/// answering the request are: on several nodes a write now and then takes a
/// second or two, and a price AliExpress already gave is not one to let the
/// shopper pay past for that. Well inside what the checkout page waits for
/// its answer ([`crate::store_carts::PAYMENT_ANSWER_TIMEOUT`]).
const IN_STEP_WAIT: Duration = Duration::from_secs(8);

/// How long payments go by the last reads once AliExpress did not answer in
/// time: an outage costs the payments under way one wait, then none for a
/// minute on this node, instead of one per payment.
const UNREADABLE_SECS: u64 = 60;

pub struct AliexpressGoods {
    aliexpress: Arc<Aliexpress>,
    /// The read models: which product is imported, when it was read.
    db: Db,
    store: Executor,
    read_wait: Duration,
    in_step_wait: Duration,
    /// Until when (unix seconds) payments go by the last reads.
    unreadable_until: AtomicU64,
}

impl AliexpressGoods {
    pub fn new(aliexpress: Arc<Aliexpress>, db: Db, store: Executor) -> Self {
        Self {
            aliexpress,
            db,
            store,
            read_wait: READ_WAIT,
            in_step_wait: IN_STEP_WAIT,
            unreadable_until: AtomicU64::new(0),
        }
    }

    /// The same, waiting `read_wait` for AliExpress to answer.
    #[cfg(test)]
    pub(super) fn waiting(mut self, read_wait: Duration) -> Self {
        self.read_wait = read_wait;
        self
    }

    async fn read(&self, tenant_id: &str, product_ids: &[String], now: u64) -> anyhow::Result<()> {
        if !self.aliexpress.enabled() || now < self.unreadable_until.load(Ordering::Acquire) {
            return Ok(());
        }
        // A recent read is good for a payment: a shopper confirming a new
        // price finds the product read, and a product many are buying costs
        // one call per period on a node, however many pay.
        let fresh_secs = self.aliexpress.read_fresh_secs();
        // The read model, joined with this node's own read times (the
        // stream records no read): freshness is this node's to judge, and
        // a product imported a moment ago was read by its import. What is
        // decided from here (`supplier_of`) reads the store.
        let mut stale = Vec::new();
        for product_id in product_ids {
            let Some(link) = link_of_product(&self.db, tenant_id, product_id).await? else {
                continue;
            };
            let fresh = link
                .last_synced_at
                .is_some_and(|at| now.saturating_sub(at as u64) < fresh_secs);
            if !fresh && !stale.contains(&link.id) {
                stale.push(link.id);
            }
        }
        if stale.is_empty() {
            return Ok(());
        }
        let Some((tenant, company)) = self
            .aliexpress
            .connected_shop(&self.store, tenant_id, now)
            .await?
        else {
            return Ok(());
        };
        let mut reads = JoinSet::new();
        // Closed once every read has its answer from AliExpress, or is over.
        let (answered, answers) = mpsc::channel::<()>(1);
        for link_id in stale {
            let (aliexpress, db, store) =
                (self.aliexpress.clone(), self.db.clone(), self.store.clone());
            let (tenant, company) = (tenant.clone(), company.clone());
            let answered = answered.clone();
            reads.spawn(async move {
                let read = aliexpress
                    .sync_link_answered(
                        &db,
                        &store,
                        &tenant,
                        &company,
                        &link_id,
                        SyncMode::Sale,
                        move || drop(answered),
                    )
                    .await;
                match read {
                    Ok(SyncResult::Failed(reason)) => {
                        tracing::warn!(tenant = %tenant.id, link = %link_id, %reason, "AliExpress product not read before a payment: priced as last read");
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(tenant = %tenant.id, link = %link_id, error = %err, "AliExpress product not read before a payment: priced as last read");
                    }
                }
            });
        }
        drop(answered);
        match wait_for(reads, answers, self.read_wait, self.in_step_wait).await {
            Waited::InStep => {}
            Waited::NoAnswer => {
                self.unreadable_until
                    .store(now + UNREADABLE_SECS, Ordering::Release);
                tracing::warn!(tenant = %tenant_id, "AliExpress did not answer in time: payments go by the last reads for a minute");
            }
            Waited::NotInStep => {
                tracing::warn!(tenant = %tenant_id, "the catalog was not brought in step with AliExpress in time: this payment goes by what it holds");
            }
        }
        Ok(())
    }
}

/// How waiting for the reads of a cart went.
#[derive(Debug, PartialEq, Eq)]
enum Waited {
    /// Every read is over: the catalog says what AliExpress answered.
    InStep,
    /// AliExpress did not answer every read within the wait for it.
    NoAnswer,
    /// It answered, and the catalog was not brought in step in time.
    NotInStep,
}

/// Waits `read_wait` for every read of `reads` to have its answer from
/// AliExpress (`answers` closes then), and from there `in_step_wait` for
/// them to be over. The reads not over by then carry on by themselves.
async fn wait_for(
    mut reads: JoinSet<()>,
    mut answers: mpsc::Receiver<()>,
    read_wait: Duration,
    in_step_wait: Duration,
) -> Waited {
    let answered = tokio::time::timeout(read_wait, answers.recv()).await;
    if answered.is_err() {
        reads.detach_all();
        return Waited::NoAnswer;
    }
    let over = tokio::time::timeout(in_step_wait, async {
        while reads.join_next().await.is_some() {}
    })
    .await;
    if over.is_err() {
        reads.detach_all();
        return Waited::NotInStep;
    }
    Waited::InStep
}

#[async_trait::async_trait]
impl SuppliedGoods for AliexpressGoods {
    async fn read_again(&self, tenant_id: &str, product_ids: &[String]) {
        if let Err(err) = self.read(tenant_id, product_ids, crate::auth::now()).await {
            tracing::warn!(tenant = %tenant_id, error = %err, "AliExpress products not read before a payment: priced as last read");
        }
    }

    /// The lines the forwarder would buy on AliExpress, matched the way it
    /// matches them, whether or not the shop is connected right now: the
    /// merchant may buy them by hand.
    async fn supplier_of(
        &self,
        tenant_id: &str,
        lines: &[OrderLine],
    ) -> anyhow::Result<Option<String>> {
        let links = super::forward::order_links(&self.store, tenant_id, lines).await?;
        Ok(
            (!forward_items(lines, &links).items.is_empty())
                .then(|| ALIEXPRESS_SUPPLIER.to_owned()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ_WAIT: Duration = Duration::from_millis(200);
    const IN_STEP_WAIT: Duration = Duration::from_millis(800);
    const MS: Duration = Duration::from_millis(1);

    /// Waits for reads AliExpress answers after the first of each pair,
    /// over the second later: how it went, how many were over by then, and
    /// how long it took.
    async fn waited(each: &[(Duration, Duration)]) -> (Waited, u64, Duration) {
        let mut reads = JoinSet::new();
        let (answered, answers) = mpsc::channel(1);
        let over = Arc::new(AtomicU64::new(0));
        for &(answer, in_step) in each {
            let (answered, over) = (answered.clone(), over.clone());
            reads.spawn(async move {
                tokio::time::sleep(answer).await;
                drop(answered);
                tokio::time::sleep(in_step).await;
                over.fetch_add(1, Ordering::SeqCst);
            });
        }
        drop(answered);
        let started = std::time::Instant::now();
        let waited = wait_for(reads, answers, READ_WAIT, IN_STEP_WAIT).await;
        (waited, over.load(Ordering::SeqCst), started.elapsed())
    }

    #[tokio::test]
    async fn a_store_slower_than_aliexpress_is_waited_for() {
        // AliExpress answered at once; a write then took its time, past the
        // wait for AliExpress: the payment is priced by what it answered.
        let (waited, over, _) = waited(&[(5 * MS, 400 * MS), (10 * MS, 20 * MS)]).await;
        assert_eq!(waited, Waited::InStep);
        assert_eq!(over, 2);
    }

    #[tokio::test]
    async fn aliexpress_is_waited_for_no_longer_than_before() {
        let (waited, over, took) = waited(&[(5 * MS, 20 * MS), (60_000 * MS, MS)]).await;
        assert_eq!(waited, Waited::NoAnswer);
        assert_eq!(over, 1, "the read answered is over, the other carries on");
        assert!(took >= READ_WAIT && took < IN_STEP_WAIT, "{took:?}");
    }

    #[tokio::test]
    async fn a_store_that_does_not_take_the_writes_holds_the_shopper_no_longer() {
        let (waited, over, took) = waited(&[(50 * MS, 60_000 * MS)]).await;
        assert_eq!(waited, Waited::NotInStep);
        assert_eq!(over, 0);
        assert!(took >= IN_STEP_WAIT && took < 5 * IN_STEP_WAIT, "{took:?}");
    }

    #[tokio::test]
    async fn nothing_to_read_is_no_wait() {
        let (waited, _, took) = waited(&[]).await;
        assert_eq!(waited, Waited::InStep);
        assert!(took < READ_WAIT, "{took:?}");
    }
}
