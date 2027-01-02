//! Tells a shop's merchants of an order whose money was taken and that
//! waits with goods nobody will send: AliExpress closed its order for some
//! of them, or no longer has them, and nothing is offered in their place;
//! or the order was never given to AliExpress, or refused there. The
//! shopper paid, and nothing tells them so. Left alone, such an order ends
//! on its own once the days the shop gives are over (the goods refunded, or
//! the order cancelled and refunded: [`PendingPayments`]); the mail says
//! which day, so the shop can offer replacements or place the order before.
//! An order AliExpress buys nothing of any more (its products were unlinked,
//! or the goods it sold were taken out) is ended by nothing: the mail says
//! it is the shop's to send.
//!
//! Nothing in the event store fires later, so every node sweeps, on a
//! timer, the orders the read model says are due the notice
//! ([`unsent_notice_due_at`](OrderState::unsent_notice_due_at)), checks each
//! on its write model, and records the notice on the order before mailing
//! (claim, then send, as the hold reminders do): the node that claims it
//! first is the one that mails, so the merchants are told once each time an
//! order comes to that. The mail goes to every member whose role lets them
//! manage orders.
//!
//! [`PendingPayments`]: crate::payments::PendingPayments

use std::sync::Arc;
use std::time::Duration;

use timada_identity::users_by_ids;
use timada_orders::{OrderState, Unsent, UnsentOrder, unsent_notices_due};
use timada_tenancy::{PERMISSION_ORDERS_MANAGE, TenantState};
use tokio::task::JoinHandle;
use topcoat::context::{ContextMap, Cx};

use crate::cluster::Executor;
use crate::db::Db;
use crate::mail::send_unsent_notice;
use crate::message_notifications::{mailboxes, members_who_may};

/// Who the notices say sent them.
pub const MAILER: &str = "timada-dashboard";

/// The most orders one sweep looks at, every shop together.
const ORDERS_PER_SWEEP: i64 = 200;

const DAY_SECS: u64 = 24 * 60 * 60;

/// A notice claimed and about to go out.
pub struct Notice<'a> {
    pub shop: &'a TenantState,
    pub order: &'a OrderState,
    /// What the order waits for.
    pub what: Unsent,
    /// The goods nobody will send, as they were sold (`Mug × 2`); empty
    /// for an order its supplier was never given.
    pub goods: Vec<String>,
    /// Unix seconds it ends on its own, the shop doing nothing; `None` for
    /// an order no supplier buys anything of, which nothing ends.
    pub ends_at: Option<u64>,
    /// The addresses of the members who manage the shop's orders.
    pub recipients: &'a [String],
    /// The order's page in the dashboard.
    pub link: String,
}

/// What a notice goes out through: the platform's mail, or a test's.
#[async_trait::async_trait]
pub trait Tell: Send + Sync {
    /// Mails the notice to each recipient. An address that fails is the
    /// implementation's to log: the notice is claimed already, so nothing
    /// is tried again.
    async fn tell(&self, notice: Notice<'_>) -> anyhow::Result<()>;
}

/// The platform's transport and sender.
pub struct PlatformMail(pub Arc<ContextMap>);

#[async_trait::async_trait]
impl Tell for PlatformMail {
    async fn tell(&self, notice: Notice<'_>) -> anyhow::Result<()> {
        let cx = Cx::new().with_shared(self.0.clone());
        for to in notice.recipients {
            if let Err(err) = send_unsent_notice(
                &cx,
                to,
                &notice.shop.name,
                &notice.order.reference,
                &notice.goods,
                notice.ends_at,
                &notice.link,
            )
            .await
            {
                tracing::error!(tenant = %notice.shop.id, order = %notice.order.id, what = notice.what.as_str(), error = %err, "notice of goods nobody sends not delivered");
            }
        }
        Ok(())
    }
}

/// The goods of `order` told missing with nothing offered for them, as
/// they were sold: `Mug (Blue) × 2`.
pub fn unsent_goods(order: &OrderState) -> Vec<String> {
    order
        .unfilled
        .iter()
        .filter(|missing| {
            order
                .replacement_offer(&missing.product_id, missing.variant_id.as_deref())
                .is_none()
        })
        .filter_map(|missing| {
            let mut lines = order.lines.iter().filter(|line| {
                line.product_id == missing.product_id && line.variant_id == missing.variant_id
            });
            let first = lines.next()?;
            let quantity = first.quantity + lines.map(|line| line.quantity).sum::<u32>();
            Some(match &first.variant_label {
                Some(label) => format!("{} ({label}) × {quantity}", first.name),
                None => format!("{} × {quantity}", first.name),
            })
        })
        .collect()
}

/// The sweep, with what it needs outside any request.
pub struct UnsentNotices<T: Tell = PlatformMail> {
    /// The read models: the orders due a notice, the members' addresses.
    db: Db,
    /// The store, every tenant's and the platform's, read from this node's
    /// file: the claim on the order is written at the version read, so a
    /// node a moment behind another's claim finds it taken.
    store: Executor,
    tell: T,
    /// The dashboard's public address, for the link.
    base_url: String,
}

impl<T: Tell + 'static> UnsentNotices<T> {
    pub fn new(db: Db, store: Executor, tell: T, base_url: String) -> Arc<Self> {
        Arc::new(Self {
            db,
            store,
            tell,
            base_url,
        })
    }

    /// Sweeps every `every`, the first time right away.
    pub fn start(self: Arc<Self>, every: Duration) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                if let Err(err) = self.sweep(crate::auth::now()).await {
                    tracing::error!(error = %err, "notices of goods nobody sends not swept");
                }
            }
        })
    }

    /// Tells the merchants of the orders due at `now` (unix seconds), shop
    /// by shop; returns how many orders were mailed about. A shop that
    /// fails is logged and the others go on.
    pub async fn sweep(&self, now: u64) -> anyhow::Result<usize> {
        let due = unsent_notices_due(&self.db, now as i64, ORDERS_PER_SWEEP).await?;
        let mut mailed = 0;
        for orders in due.chunk_by(|a, b| a.tenant_id == b.tenant_id) {
            let tenant_id = orders[0].tenant_id.as_str();
            match self.sweep_tenant(tenant_id, orders, now).await {
                Ok(count) => mailed += count,
                Err(err) => {
                    tracing::error!(%tenant_id, error = %err, "a shop's notices of goods nobody sends not sent");
                }
            }
        }
        Ok(mailed)
    }

    async fn sweep_tenant(
        &self,
        tenant_id: &str,
        due: &[UnsentOrder],
        now: u64,
    ) -> anyhow::Result<usize> {
        let Some(shop) = timada_tenancy::Command(self.store.clone())
            .load_tenant(tenant_id)
            .await?
        else {
            return Ok(0);
        };
        if shop.is_offline() {
            return Ok(0);
        }
        // Nobody to tell: nothing is claimed, so a member given an address
        // later is still told while the order waits.
        let recipients = mailboxes(
            users_by_ids(&self.db, &members_who_may(&shop, PERMISSION_ORDERS_MANAGE)).await?,
        );
        if recipients.is_empty() {
            tracing::debug!(%tenant_id, "no member to tell of goods nobody sends");
            return Ok(0);
        }
        let wait_secs = u64::from(shop.replacement_answer_days()) * DAY_SECS;
        let orders = timada_orders::Command::new(self.store.clone(), tenant_id);
        let mut mailed = 0;
        for row in due {
            // The write model decides; the read model only said where to look.
            let Some((what, since)) = orders.claim_unsent_notice(MAILER, &row.id, now).await?
            else {
                continue;
            };
            let Some(order) = orders.load_order(&row.id).await? else {
                continue;
            };
            // Claimed, then sent: a failure here is not retried, since
            // merchants told twice are worse off than ones who read the
            // order's page and the list's mark.
            let link = format!(
                "{}/t/{}/orders/{}",
                self.base_url.trim_end_matches('/'),
                shop.slug,
                order.id
            );
            let goods = match what {
                Unsent::Goods => unsent_goods(&order),
                Unsent::Order => Vec::new(),
            };
            // As the sweep that ends it asks: one nobody buys anything of is
            // left alone.
            let ends = match what {
                Unsent::Goods => true,
                Unsent::Order => {
                    let links =
                        timada_aliexpress::order_links(&self.store, tenant_id, &order.lines)
                            .await?;
                    !timada_aliexpress::forward_items(&order.lines, &links)
                        .items
                        .is_empty()
                }
            };
            match self
                .tell
                .tell(Notice {
                    shop: &shop,
                    order: &order,
                    what,
                    goods,
                    ends_at: ends.then(|| since.saturating_add(wait_secs)),
                    recipients: &recipients,
                    link,
                })
                .await
            {
                Ok(()) => {
                    mailed += 1;
                    tracing::info!(%tenant_id, order = %order.id, what = what.as_str(), recipients = recipients.len(), "notice of goods nobody sends sent");
                }
                Err(err) => {
                    tracing::error!(%tenant_id, order = %order.id, error = %err, "notice of goods nobody sends not sent");
                }
            }
        }
        Ok(mailed)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use evento::Evento;
    use timada_orders::{OrderLine, PROVIDER_STRIPE, Payment, ShippingAddress};
    use timada_tenancy::CreateTenant;

    use super::*;

    const ORDER: &str = "order-1";

    /// A notice as the test's mail saw it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Sent {
        order_id: String,
        what: Unsent,
        goods: Vec<String>,
        ends_at: Option<u64>,
        recipients: Vec<String>,
        link: String,
    }

    struct Recording(Arc<Mutex<Vec<Sent>>>);

    #[async_trait::async_trait]
    impl Tell for Recording {
        async fn tell(&self, notice: Notice<'_>) -> anyhow::Result<()> {
            self.0.lock().unwrap().push(Sent {
                order_id: notice.order.id.clone(),
                what: notice.what,
                goods: notice.goods,
                ends_at: notice.ends_at,
                recipients: notice.recipients.to_vec(),
                link: notice.link,
            });
            Ok(())
        }
    }

    /// A shop whose owner has an address, with one order of two mugs
    /// AliExpress took and whose money was taken; the store, the read
    /// models, and the shop.
    async fn shop_with_paid_order() -> (Evento, Db, TenantState) {
        let store = evento::Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&store).await.unwrap();
        let db = Db::from(store.clone());
        let executor = Evento::new(store);
        evento::append("alice")
            .original_version(0)
            .event(&timada_identity::aggregator::EmailRegistered {
                email: "alice@example.org".to_owned(),
                label: "alice@example.org".to_owned(),
                password_hash: String::new(),
            })
            .commit(&executor)
            .await
            .unwrap();
        let shop = timada_tenancy::Command(executor.clone())
            .create_tenant(CreateTenant {
                name: "acme".to_owned(),
                owner_user_id: "alice".to_owned(),
            })
            .await
            .unwrap();
        evento::append(ORDER)
            .tenant(&shop.id)
            .original_version(0)
            .event(&timada_orders::aggregator::Placed {
                reference: "K7Q4-MZP2".to_owned(),
                cart_id: "cart-1".to_owned(),
                email: "ada@example.com".to_owned(),
                shipping: ShippingAddress::default(),
                note: None,
                lines: vec![OrderLine {
                    product_id: "mug".to_owned(),
                    name: "Mug".to_owned(),
                    unit_amount_cents: 500,
                    quantity: 2,
                    ..Default::default()
                }],
                currency: "EUR".to_owned(),
                total_cents: 1000,
                payment: Payment {
                    provider: PROVIDER_STRIPE.to_owned(),
                    payment_id: "pi_1".to_owned(),
                    amount_cents: 1000,
                    currency: "EUR".to_owned(),
                    capture_before: None,
                },
                supplier: Some("aliexpress".to_owned()),
                placed_by: "storefront".to_owned(),
            })
            .event(&timada_orders::aggregator::SupplierOrderStarted {
                supplier: "aliexpress".to_owned(),
                started_by: "timada-aliexpress".to_owned(),
            })
            .commit(&executor)
            .await
            .unwrap();
        let orders = timada_orders::Command::new(executor.clone(), &shop.id);
        orders
            .request_capture("timada-dashboard", ORDER)
            .await
            .unwrap();
        orders
            .record_payment("timada-dashboard", ORDER, "pi_1", 1000)
            .await
            .unwrap();
        catch_up(&db, &executor).await;
        (executor, db, shop)
    }

    /// The read models the sweep reads, brought up to date.
    async fn catch_up(db: &Db, executor: &Evento) {
        timada_identity::read_model_subscription::<Evento>(db.clone())
            .run_once(executor)
            .await
            .unwrap();
        timada_orders::read_model_subscription::<Evento>(db.clone())
            .run_once(executor)
            .await
            .unwrap();
    }

    /// AliExpress closed its order for the goods of a paid order: the
    /// owner is mailed once, however many nodes sweep at that moment, with
    /// the goods and the day they are refunded on their own.
    #[tokio::test]
    async fn the_merchant_is_told_once_of_goods_nobody_sends() {
        let (executor, db, shop) = shop_with_paid_order().await;
        let sent = Arc::new(Mutex::new(Vec::new()));
        let node = || {
            UnsentNotices::new(
                db.clone(),
                executor.clone(),
                Recording(sent.clone()),
                "https://dashboard.example/".to_owned(),
            )
        };
        let (one, two) = (node(), node());
        let far = crate::auth::now() + 365 * DAY_SECS;

        // Placed and paid, nothing missing: nobody is told anything.
        assert_eq!(one.sweep(far).await.unwrap(), 0);

        let orders = timada_orders::Command::new(executor.clone(), &shop.id);
        orders
            .record_unfilled_line(
                "timada-aliexpress",
                ORDER,
                "mug",
                None,
                "aliexpress",
                "Closed.",
            )
            .await
            .unwrap();
        catch_up(&db, &executor).await;
        let order = orders.load_order(ORDER).await.unwrap().unwrap();
        let found_at = order.unfilled[0].found_at;

        // Both nodes sweep at once, one of them mails.
        let (first, second) = tokio::join!(one.sweep(found_at), two.sweep(found_at));
        assert_eq!(first.unwrap() + second.unwrap(), 1);
        assert_eq!(
            sent.lock().unwrap().clone(),
            vec![Sent {
                order_id: ORDER.to_owned(),
                what: Unsent::Goods,
                goods: vec!["Mug × 2".to_owned()],
                // The seven days a shop gives when it set none.
                ends_at: Some(found_at + 7 * DAY_SECS),
                recipients: vec!["alice@example.org".to_owned()],
                link: format!("https://dashboard.example/t/{}/orders/{ORDER}", shop.slug),
            }]
        );

        // Swept again before the read model caught up, and after: nothing.
        assert_eq!(two.sweep(far).await.unwrap(), 0);
        catch_up(&db, &executor).await;
        assert_eq!(one.sweep(far).await.unwrap(), 0);
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    /// A shop with nobody to tell claims nothing: a member given an address
    /// later is still told while the order waits.
    #[tokio::test]
    async fn nobody_to_tell_leaves_the_notice_for_later() {
        let (executor, db, shop) = shop_with_paid_order().await;
        let orders = timada_orders::Command::new(executor.clone(), &shop.id);
        orders
            .record_unfilled_line(
                "timada-aliexpress",
                ORDER,
                "mug",
                None,
                "aliexpress",
                "Closed.",
            )
            .await
            .unwrap();
        // Alice gave her address up.
        evento::append("alice")
            .original_version(1)
            .event(&timada_identity::aggregator::Deleted)
            .commit(&executor)
            .await
            .unwrap();
        catch_up(&db, &executor).await;
        let sent = Arc::new(Mutex::new(Vec::new()));
        let sweep = UnsentNotices::new(
            db.clone(),
            executor.clone(),
            Recording(sent.clone()),
            "https://dashboard.example".to_owned(),
        );
        let far = crate::auth::now() + 365 * DAY_SECS;
        assert_eq!(sweep.sweep(far).await.unwrap(), 0);
        let order = orders.load_order(ORDER).await.unwrap().unwrap();
        assert_eq!(order.unsent_told_at, None, "not claimed");
        assert!(order.unsent_notice_due_at().is_some());
    }

    /// A paid order nobody placed: the mail says the day it is cancelled
    /// while AliExpress sells something of it, and none once it does not,
    /// as the sweep then leaves the order alone.
    #[tokio::test]
    async fn an_order_nobody_buys_anything_of_is_told_with_no_day() {
        for linked in [true, false] {
            let (executor, db, shop) = shop_with_paid_order().await;
            let orders = timada_orders::Command::new(executor.clone(), &shop.id);
            orders
                .record_supplier_refusal("timada-aliexpress", ORDER, "aliexpress", "No.")
                .await
                .unwrap();
            let links = timada_aliexpress::Command::new(executor.clone(), &shop.id);
            let link_id = links.request_import("alice", "1005001").await.unwrap();
            links
                .record_import(
                    "alice",
                    &link_id,
                    "mug",
                    vec![timada_aliexpress::aggregator::SkuLink {
                        sku_id: "12000037001".to_owned(),
                        variant_id: None,
                        cost_cents: 200,
                    }],
                )
                .await
                .unwrap();
            if !linked {
                links.unlink("alice", &link_id).await.unwrap();
            }
            catch_up(&db, &executor).await;
            let order = orders.load_order(ORDER).await.unwrap().unwrap();
            let (_, since) = order.unsent().unwrap();
            let sent = Arc::new(Mutex::new(Vec::new()));
            let sweep = UnsentNotices::new(
                db,
                executor,
                Recording(sent.clone()),
                "https://dashboard.example".to_owned(),
            );
            assert_eq!(sweep.sweep(since).await.unwrap(), 1);
            let sent = sent.lock().unwrap().clone();
            assert_eq!(sent[0].what, Unsent::Order);
            assert_eq!(sent[0].ends_at, linked.then_some(since + 7 * DAY_SECS));
        }
    }
}
