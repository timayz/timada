//! Tells a shop's merchants that a refund failed at the provider: the
//! order said the money went back, its credit note is issued, the shopper
//! may have been mailed so, and the shopper has nothing. The money is back
//! on the shop's balance with the provider, which will not send it again
//! on its own: the shop owes it to the shopper another way. A card's refund
//! can fail weeks after it was made (the bank sends it back), a bank
//! transfer's days after it was asked (#1086).
//!
//! `Order::RefundFailed` owes the notice; this subscription sees it on
//! every node of the work group, and the node that records the telling on
//! the order first (`Order::RefundFailureTold`: claim, then send, as the
//! hold reminders do) is the one that mails, so the merchants are told once
//! per refund. The mail goes to every member whose role lets them manage
//! orders. A mail the server would not take is not tried again: the order's
//! page says the same, and stays.

use std::sync::Arc;

use evento::{
    Evento, Executor,
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_identity::users_by_ids;
use timada_orders::aggregator::RefundFailed;
use timada_orders::{OrderRefund, OrderState};
use timada_tenancy::{PERMISSION_ORDERS_MANAGE, TenantState};
use topcoat::context::{ContextMap, Cx};

use crate::db::Db;
use crate::mail::send_refund_failed_notice;
use crate::message_notifications::{mailboxes, members_who_may};

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/refund-failures";

/// Who the notices say sent them.
pub const MAILER: &str = "timada-dashboard";

/// A notice claimed and about to go out.
pub struct Notice<'a> {
    pub shop: &'a TenantState,
    pub order: &'a OrderState,
    /// The refund that failed, as the order holds it.
    pub refund: &'a OrderRefund,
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
        let amount = timada_core::format_money(notice.refund.amount_cents, &notice.order.currency);
        for to in notice.recipients {
            if let Err(err) = send_refund_failed_notice(
                &cx,
                to,
                &notice.shop.name,
                &notice.order.reference,
                &amount,
                notice.refund.failure.as_deref(),
                &notice.link,
            )
            .await
            {
                tracing::error!(tenant = %notice.shop.id, order = %notice.order.id, refund = %notice.refund.refund_id, error = %err, "notice of a failed refund not delivered");
            }
        }
        Ok(())
    }
}

/// What the handler needs outside the event.
#[derive(Clone)]
struct Failures {
    /// The read models: the members' addresses.
    db: Db,
    /// The store, to record the telling on the order.
    store: Evento,
    tell: Arc<dyn Tell>,
    /// The dashboard's public address, for the link.
    base_url: String,
}

/// Follows every tenant's orders for refunds that failed. Every node runs
/// it; the node that records the telling first is the one that mails.
pub fn subscription<E: Executor>(
    db: Db,
    store: Evento,
    tell: Arc<dyn Tell>,
    base_url: String,
) -> SubscriptionBuilder<E> {
    saga(
        SUBSCRIPTION,
        Failures {
            db,
            store,
            tell,
            base_url,
        },
    )
}

/// The saga under the cursor `key`.
fn saga<E: Executor>(key: &str, failures: Failures) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(key)
        .data(failures)
        .handler(on_refund_failed())
        // A saga: it follows the node's own work group (the executor's default
        // routing key), so a work group's nodes do its work and the other
        // work groups' nodes leave it to them.
        .retry(5)
}

#[evento::subscription]
async fn on_refund_failed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<RefundFailed>,
) -> anyhow::Result<()> {
    let failures: Failures = context.extract();
    let tenant_id = event.tenant.as_str();
    let order_id = event.aggregate_id.as_str();
    let refund_id = event.data.refund_id.as_str();
    let Some(shop) = timada_tenancy::Command(failures.store.clone())
        .load_tenant(tenant_id)
        .await?
    else {
        return Ok(());
    };
    // Nobody to tell: nothing is claimed, and the order's page says it.
    let recipients = mailboxes(
        users_by_ids(
            &failures.db,
            &members_who_may(&shop, PERMISSION_ORDERS_MANAGE),
        )
        .await?,
    );
    if recipients.is_empty() {
        tracing::warn!(tenant = %tenant_id, order = %order_id, refund = %refund_id, "no member to tell of a failed refund");
        return Ok(());
    }
    let orders = timada_orders::Command::new(failures.store.clone(), tenant_id);
    // The order decides: told already (another node, this event seen
    // again) is nothing to do.
    if !orders
        .claim_refund_failure_notice(MAILER, order_id, refund_id)
        .await?
    {
        return Ok(());
    }
    let Some(order) = orders.load_order(order_id).await? else {
        return Ok(());
    };
    let Some(refund) = order.refund(refund_id) else {
        return Ok(());
    };
    let link = format!(
        "{}/t/{}/orders/{}",
        failures.base_url.trim_end_matches('/'),
        shop.slug,
        order.id
    );
    // Claimed, then sent: a failure here is not retried, since merchants
    // told twice are worse off than ones who read the order's page.
    match failures
        .tell
        .tell(Notice {
            shop: &shop,
            order: &order,
            refund,
            recipients: &recipients,
            link,
        })
        .await
    {
        Ok(()) => {
            tracing::info!(tenant = %tenant_id, order = %order_id, refund = %refund_id, recipients = recipients.len(), "notice of a failed refund sent");
        }
        Err(err) => {
            tracing::error!(tenant = %tenant_id, order = %order_id, refund = %refund_id, error = %err, "notice of a failed refund not sent");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use timada_orders::{PROVIDER_STRIPE, Payment, RefundProgress, ShippingAddress};
    use timada_tenancy::CreateTenant;

    use super::*;

    const ORDER: &str = "order-1";

    /// A notice as the test's mail saw it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Sent {
        order_id: String,
        refund_id: String,
        amount_cents: u64,
        reason: Option<String>,
        recipients: Vec<String>,
        link: String,
    }

    struct Recording(Arc<Mutex<Vec<Sent>>>);

    #[async_trait::async_trait]
    impl Tell for Recording {
        async fn tell(&self, notice: Notice<'_>) -> anyhow::Result<()> {
            self.0.lock().unwrap().push(Sent {
                order_id: notice.order.id.clone(),
                refund_id: notice.refund.refund_id.clone(),
                amount_cents: notice.refund.amount_cents,
                reason: notice.refund.failure.clone(),
                recipients: notice.recipients.to_vec(),
                link: notice.link,
            });
            Ok(())
        }
    }

    /// A shop whose owner has an address, with one paid order; the store,
    /// the read models, and the shop.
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
                lines: Vec::new(),
                currency: "EUR".to_owned(),
                total_cents: 1000,
                payment: Payment {
                    provider: PROVIDER_STRIPE.to_owned(),
                    payment_id: "pi_1".to_owned(),
                    amount_cents: 1000,
                    currency: "EUR".to_owned(),
                    capture_before: None,
                },
                supplier: None,
                placed_by: "storefront".to_owned(),
            })
            .commit(&executor)
            .await
            .unwrap();
        let orders = timada_orders::Command::new(executor.clone(), &shop.id);
        orders.request_capture(MAILER, ORDER).await.unwrap();
        orders
            .record_payment(MAILER, ORDER, "pi_1", 1000)
            .await
            .unwrap();
        timada_identity::read_model_subscription::<Evento>(db.clone())
            .run_once(&executor)
            .await
            .unwrap();
        (executor, db, shop)
    }

    /// A refund that fails is mailed to the members who manage orders once,
    /// however many nodes follow the order, with what failed and why.
    #[tokio::test]
    async fn the_merchants_are_told_once_also_with_two_nodes() {
        let (executor, db, shop) = shop_with_paid_order().await;
        let sent = Arc::new(Mutex::new(Vec::new()));
        // Two nodes, a cursor each.
        let node = |name: &str| {
            saga::<Evento>(
                &format!("{SUBSCRIPTION}/{name}"),
                Failures {
                    db: db.clone(),
                    store: executor.clone(),
                    tell: Arc::new(Recording(sent.clone())),
                    base_url: "https://dashboard.example/".to_owned(),
                },
            )
        };
        let orders = timada_orders::Command::new(executor.clone(), &shop.id);
        orders.request_refund("alice", ORDER, 400).await.unwrap();
        orders
            .record_refund_as(MAILER, ORDER, "re_1", 400, &RefundProgress::Awaited)
            .await
            .unwrap();
        // On its way: nothing to tell.
        node("one").run_once(&executor).await.unwrap();
        assert!(sent.lock().unwrap().is_empty());

        let failed = RefundProgress::Failed {
            reason: Some("expired_or_canceled_card".to_owned()),
        };
        orders
            .record_refund_as(MAILER, ORDER, "re_1", 400, &failed)
            .await
            .unwrap();
        let (mut one, mut two) = (node("one"), node("two"));
        let (first, second) = tokio::join!(one.run_once(&executor), two.run_once(&executor));
        first.unwrap();
        second.unwrap();
        assert_eq!(
            sent.lock().unwrap().clone(),
            vec![Sent {
                order_id: ORDER.to_owned(),
                refund_id: "re_1".to_owned(),
                amount_cents: 400,
                reason: Some("expired_or_canceled_card".to_owned()),
                recipients: vec!["alice@example.org".to_owned()],
                link: format!("https://dashboard.example/t/{}/orders/{ORDER}", shop.slug),
            }]
        );
        let order = orders.load_order(ORDER).await.unwrap().unwrap();
        assert!(order.refund("re_1").unwrap().failure_told_at.is_some());

        // Seen again: nothing more.
        node("three").run_once(&executor).await.unwrap();
        assert_eq!(sent.lock().unwrap().len(), 1);
    }
}
