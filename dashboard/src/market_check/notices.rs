//! Tells the members who may answer that a country's market no longer
//! answers as it should since a new storefront was deployed (#1222).
//!
//! A check a member asks for is read by the member who asked: the page
//! says what was found in a moment. The one asked for because a storefront
//! stated a new build (`crate::storefront_build`) is read by nobody, so a
//! failure of it is mailed: to every member who may pass over a check or
//! ask for another (`tenant:manage`) and see the path the link leads to
//! (`orders:read`), with what does not hold. What the check before the
//! deployment said already, in the same words, comes after and apart; a
//! check that found nothing else, or passed, is told to nobody.
//!
//! `Launch::MarketChecked` owes the notice; this subscription sees it on
//! every node of the work group, and the node that records the telling on
//! the country's stream first (`Launch::MarketFailureTold`: claim, then
//! send, as the notices of failed refunds do) is the one that mails, so
//! the members are told once a check. A mail the server would not take is
//! not tried again: the country's path says the same, and stays.

use std::sync::Arc;

use evento::{
    Evento, Executor,
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_identity::users_by_ids;
use timada_launch::aggregator::MarketChecked;
use timada_tenancy::{PERMISSION_ORDERS_READ, PERMISSION_TENANT_MANAGE, TenantState};
use topcoat::context::{ContextMap, Cx};

use crate::db::Db;
use crate::mail::send_market_check_failed_notice;
use crate::message_notifications::{mailboxes, members_who_may};
use crate::sales_report::countries::country_name;

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/market-check-notices";

/// Who the notices say sent them.
pub const MAILER: &str = "timada-dashboard";

/// A notice claimed and about to go out.
pub struct Notice<'a> {
    pub shop: &'a TenantState,
    /// Two letters, upper case.
    pub country: &'a str,
    /// What does not hold since the deployment, a sentence a line.
    pub found: &'a [String],
    /// What did not hold before it either.
    pub before: &'a [String],
    /// The addresses of the members who may answer.
    pub recipients: &'a [String],
    /// The country's path in the dashboard.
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
        let country = country_name(notice.country);
        for to in notice.recipients {
            if let Err(err) = send_market_check_failed_notice(
                &cx,
                to,
                &notice.shop.name,
                country,
                (notice.found, notice.before),
                &notice.link,
            )
            .await
            {
                tracing::error!(tenant = %notice.shop.id, country = %notice.country, error = %err, "notice of a failed market check not delivered");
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
    /// The store, to record the telling on the country's stream.
    store: Evento,
    tell: Arc<dyn Tell>,
    /// The dashboard's public address, for the link.
    base_url: String,
}

/// Follows every shop's market checks for the ones that failed after a
/// new storefront was deployed. Every node runs it; the node that records
/// the telling first is the one that mails.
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
        .handler(on_market_checked())
        // A saga: it follows the node's own work group.
        .retry(5)
}

#[evento::subscription]
async fn on_market_checked<E: Executor>(
    context: &Context<'_, E>,
    event: Event<MarketChecked>,
) -> anyhow::Result<()> {
    // A check that passed owes nothing: no stream is loaded for it.
    if event.data.lines.iter().all(|line| line.holds) {
        return Ok(());
    }
    let failures: Failures = context.extract();
    let tenant_id = event.tenant.as_str();
    let country = event.data.country.as_str();
    let launches = timada_launch::Command::new(failures.store.clone(), tenant_id);
    // Only the check nobody was looking at, and only while it is the last
    // one: read before anyone is looked up, as most checks are a member's.
    let owed = launches
        .load_country_launch(country)
        .await?
        .filter(|launch| launch.market_asked.is_none())
        .and_then(|launch| launch.market)
        .filter(|market| {
            market.after_release()
                && !market.newly_failed().is_empty()
                && market.failure_told_at.is_none()
        });
    let Some(market) = owed else {
        return Ok(());
    };
    let Some(shop) = timada_tenancy::Command(failures.store.clone())
        .load_tenant(tenant_id)
        .await?
    else {
        return Ok(());
    };
    // Nobody to tell: nothing is claimed, and the country's path says it.
    let may_read = members_who_may(&shop, PERMISSION_ORDERS_READ);
    let mut may_answer = members_who_may(&shop, PERMISSION_TENANT_MANAGE);
    may_answer.retain(|member| may_read.contains(member));
    let recipients = mailboxes(users_by_ids(&failures.db, &may_answer).await?);
    if recipients.is_empty() {
        tracing::warn!(tenant = %tenant_id, %country, "no member to tell of a failed market check");
        return Ok(());
    }
    // The country's stream decides: told already (another node, this
    // event seen again), or checked again since, is nothing to do.
    if !launches
        .claim_market_failure_notice(MAILER, country)
        .await?
    {
        return Ok(());
    }
    let owned =
        |lines: Vec<&str>| -> Vec<String> { lines.into_iter().map(str::to_owned).collect() };
    let (found, before) = (owned(market.newly_failed()), owned(market.still_failed()));
    let link = format!(
        "{}/t/{}/launch?country={country}",
        failures.base_url.trim_end_matches('/'),
        shop.slug
    );
    // Claimed, then sent: a failure here is not retried, since members
    // told twice are worse off than ones who read the country's path.
    match failures
        .tell
        .tell(Notice {
            shop: &shop,
            country,
            found: &found,
            before: &before,
            recipients: &recipients,
            link,
        })
        .await
    {
        Ok(()) => {
            tracing::info!(tenant = %tenant_id, %country, recipients = recipients.len(), "notice of a failed market check sent");
        }
        Err(err) => {
            tracing::error!(tenant = %tenant_id, %country, error = %err, "notice of a failed market check not sent");
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A notice as the test's mail saw it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct Sent {
        pub country: String,
        pub found: Vec<String>,
        pub before: Vec<String>,
        pub recipients: Vec<String>,
        pub link: String,
    }

    pub(crate) struct Recording(pub Arc<Mutex<Vec<Sent>>>);

    #[async_trait::async_trait]
    impl Tell for Recording {
        async fn tell(&self, notice: Notice<'_>) -> anyhow::Result<()> {
            self.0.lock().unwrap().push(Sent {
                country: notice.country.to_owned(),
                found: notice.found.to_vec(),
                before: notice.before.to_vec(),
                recipients: notice.recipients.to_vec(),
                link: notice.link,
            });
            Ok(())
        }
    }

    /// The saga of one node, under a cursor of its own.
    pub(crate) fn node(
        name: &str,
        db: &Db,
        store: &Evento,
        sent: &Arc<Mutex<Vec<Sent>>>,
    ) -> SubscriptionBuilder<Evento> {
        saga::<Evento>(
            &format!("{SUBSCRIPTION}/{name}"),
            Failures {
                db: db.clone(),
                store: store.clone(),
                tell: Arc::new(Recording(sent.clone())),
                base_url: "https://dashboard.example/".to_owned(),
            },
        )
    }
}
