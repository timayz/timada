//! Deleting a shop (#925): what the tenancy context cannot see for itself,
//! and the job that carries a due request out.
//!
//! A request is refused while something is still open in the shop
//! ([`Standing::holds`]): an order not yet shipped, money held or owed, a
//! parcel on its way, an import running or an order with AliExpress. A shop
//! that holds nothing yet ([`Standing::empty`]: no order, no customer,
//! nothing published) is deleted at once; any other waits
//! [`timada_tenancy::DELETION_DELAY_SECS`], offline, and
//! [`DueDeletions`] deletes it then.
//!
//! The standing is read from the read models, a moment behind the store:
//! what a shopper did in the second before the request may be missed, as
//! it may be by the page that forgets a shop's payment keys. The request
//! takes the shop offline, so nothing opens after it.

use std::sync::Arc;
use std::time::Duration;

use timada_core::Share;
use timada_orders::{OrderFilter, OrderStatus};
use tokio::task::JoinHandle;

use crate::cluster::Executor;
use crate::db::Db;

/// Who deletes a shop whose request is due.
pub const JOB: &str = "timada-dashboard/due-deletions";

/// How often a node looks for due requests. A request waits thirty days:
/// ten minutes more are not felt.
pub const SWEEP_EVERY: Duration = Duration::from_secs(600);

/// How many due shops one look deletes.
const SHOPS_PER_LOOK: i64 = 50;

/// What a shop still has open, and whether it holds anything at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    /// Orders placed and not yet shipped or cancelled.
    pub orders: i64,
    /// Payments held on a card, or asked to be taken, cancelled or refunded.
    pub payments: i64,
    /// Parcels sent and not yet delivered.
    pub parcels: i64,
    /// Imports from AliExpress asked for and not done.
    pub imports: i64,
    /// Orders with AliExpress, or on their way there.
    pub forwards: i64,
    /// No order ever, no customer, nothing published: nothing to wait for.
    pub empty: bool,
}

impl Standing {
    /// What keeps the shop from being deleted, worded for the page; empty
    /// when nothing does.
    pub fn holds(&self) -> Vec<String> {
        fn counted(n: i64, one: &str, many: &str) -> Option<String> {
            match n {
                0 => None,
                1 => Some(format!("1 {one}")),
                n => Some(format!("{n} {many}")),
            }
        }
        [
            counted(
                self.orders,
                "order not shipped yet",
                "orders not shipped yet",
            ),
            counted(
                self.payments,
                "payment held or owed",
                "payments held or owed",
            ),
            counted(self.parcels, "parcel on its way", "parcels on their way"),
            counted(
                self.imports,
                "import from AliExpress running",
                "imports from AliExpress running",
            ),
            counted(
                self.forwards,
                "order with AliExpress",
                "orders with AliExpress",
            ),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub fn is_held(&self) -> bool {
        self.orders + self.payments + self.parcels + self.imports + self.forwards > 0
    }
}

/// Where the shop stands at `now` (unix seconds), as the read models have
/// it.
pub async fn standing(db: &Db, tenant_id: &str, now: u64) -> anyhow::Result<Standing> {
    let mut orders = 0;
    for status in [OrderStatus::Authorized, OrderStatus::Paid] {
        let filter = OrderFilter::default().status(Some(status));
        orders += timada_orders::count_orders(db, tenant_id, &filter).await?;
    }
    let payments = timada_orders::money_owed(db, tenant_id).await?;
    let parcels = timada_orders::parcels_on_the_way(db, tenant_id, now as i64).await?;
    let (imports, forwards) = timada_aliexpress::open_work_of_tenant(db, tenant_id).await?;
    let empty = timada_orders::order_count(db, tenant_id).await? == 0
        && timada_shoppers::count_shoppers(db, tenant_id).await? == 0
        && nothing_published(db, tenant_id).await?;
    Ok(Standing {
        orders,
        payments,
        parcels,
        imports,
        forwards,
        empty,
    })
}

/// Whether no product and no page of the shop is published.
async fn nothing_published(db: &Db, tenant_id: &str) -> anyhow::Result<bool> {
    let filter = timada_catalog::ProductFilter::default()
        .status(Some(timada_catalog::ProductStatus::Published));
    if timada_catalog::count_products(db, tenant_id, &filter).await? > 0 {
        return Ok(false);
    }
    Ok(timada_pages::pages_of_tenant(db, tenant_id)
        .await?
        .iter()
        .all(|page| !page.published))
}

/// Deletes the shops whose request is due, each node its own part of them.
/// A look that misses one (the node's read model a moment behind, or the
/// node down) leaves it to the next: a request stays due.
pub struct DueDeletions {
    db: Db,
    store: Executor,
    /// This node's place among the nodes up, as of now.
    place: Arc<dyn Fn() -> Share + Send + Sync>,
}

impl DueDeletions {
    pub fn new(db: Db, store: Executor, place: Arc<dyn Fn() -> Share + Send + Sync>) -> Arc<Self> {
        Arc::new(Self { db, store, place })
    }

    /// Looks every `every`, the first time right away.
    pub fn start(self: Arc<Self>, every: Duration) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                match self.sweep(crate::auth::now()).await {
                    Ok(0) => {}
                    Ok(deleted) => tracing::info!(deleted, "shops deleted, their requests due"),
                    Err(err) => tracing::error!(error = %err, "due shop deletions not looked at"),
                }
            }
        })
    }

    /// Deletes this node's part of the shops due at `now` (unix seconds);
    /// returns how many it deleted.
    pub async fn sweep(&self, now: u64) -> anyhow::Result<usize> {
        let share = (self.place)();
        let due = timada_tenancy::tenants_due_for_deletion(&self.db, now, SHOPS_PER_LOOK).await?;
        let tenancy = timada_tenancy::Command(self.store.clone());
        let mut deleted = 0;
        for tenant_id in due.iter().filter(|id| share.owns(id)) {
            if tenancy.delete_tenant_when_due(tenant_id, JOB, now).await? {
                tracing::info!(tenant = %tenant_id, "shop deleted, its request due");
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}
