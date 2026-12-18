//! Withdraws at Google what a deleted shop was allowed there (#935).
//!
//! Deleting a shop erases what the platform holds of it
//! ([`crate::shop_erasure`]), and that alone would leave two things alive on
//! the other side: the campaigns timada created in the owner's Google Ads
//! account, which keep spending with nothing left here to tune or stop
//! them, and the grant the owner's Google account gave, which stays good at
//! Google. So:
//!
//! - **when the deletion is asked**, the shop's campaigns are paused at
//!   Google Ads: the shop is offline from that moment, and an ad that leads
//!   to it is paid for nothing. Paused, not removed: a campaign keeps its
//!   settings and its history, and an owner who takes the shop back sets it
//!   running again from its page;
//! - **when the shop is deleted**, the campaigns are paused once more (one
//!   set running since, or one Google Ads did not take the first time), and
//!   the grant is withdrawn at Google. Not before: a shop taken back within
//!   its thirty days would have to be connected again.
//!
//! Google withdraws an account's yes to the application whole, not one
//! grant of it: the grant of a shop is withdrawn only when no other shop
//! holds one of the same account ([`shared`]); otherwise it is forgotten
//! here and left at Google, as a connection taken off by hand is.
//!
//! Nothing else is withdrawn, because nothing else was granted to the
//! platform for the shop: the AliExpress account is connected to the
//! company, which outlives its shops; the payment provider's keys and
//! Meta's token were pasted by the merchant, are theirs to delete where
//! they made them, and nothing was registered there in the shop's name.
//!
//! A saga: the nodes of the work group that deleted the shop each see the
//! event, and each asks Google. Asking twice changes nothing there (a
//! paused campaign stays paused, a withdrawn grant is no longer known), and
//! each fact is written once on its stream, by whoever comes first. A claim
//! to ask once would cost a write to the store a node, for a call saved.
//!
//! Nothing here holds the deletion back: it is done when this runs. Google
//! not answering is asked again a few times; what is left then is written
//! on the campaign's or the connection's stream, and, once the shop is
//! deleted and has no page left to say it on, given up as a dead letter,
//! which `/admin/cluster` lists.

use evento::metadata::Event;
use evento::subscription::{Context, Fault, SubscriptionBuilder};
use timada_google::{CAMPAIGN_KINDS, Command as Connections, ConnectionState};
use timada_tenancy::aggregator::{Deleted, DeletionRequested};

use crate::campaigns::{asked, kind_label, reach};
use crate::cluster::Executor;
use crate::db::Db;
use crate::google::{Google, GoogleFault};

/// The cursor identity of the subscription, in the store, and who the
/// streams say paused a campaign or withdrew a grant.
pub const SUBSCRIPTION: &str = "timada-dashboard/shop-withdrawal";

/// Why a campaign is held paused, for the member who reads its page.
pub const PAUSE_REASON: &str = "Paused because the shop was asked to be deleted.";

/// How many shops holding a grant of the same account are looked at: the
/// first one that still does settles it.
const SHARING_LOOK: i64 = 50;

/// What was left at Google for a deleted shop, after everything was tried:
/// the event's own fault, which its dead letter says.
#[derive(Debug)]
struct Left(String);

impl std::fmt::Display for Left {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Left {}

/// Whose failure a handler's error is: what Google left is the event's own,
/// given up at once (it was asked again already); anything else is the
/// store's, and fails the pass.
fn fault(err: &anyhow::Error) -> Option<Fault> {
    let left = err.chain().any(|cause| cause.is::<Left>());
    Some(if left { Fault::Event } else { Fault::Store })
}

#[derive(Clone)]
struct Parts {
    store: Executor,
    db: Db,
    google: Google,
}

/// Follows the tenants asked to be deleted and deleted. A saga: it follows
/// the node's own work group; the streams are the platform's.
pub fn subscription<E: evento::Executor>(
    store: Executor,
    db: Db,
    google: Google,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Parts { store, db, google })
        .handler(on_deletion_requested())
        .handler(on_deleted())
        // A shop's store key may write any event in the shop's own tenant,
        // under any id: such a `Deleted` is never read.
        .tenant("")
        .retry(5)
        .dead_letter()
        .fault(fault)
}

#[evento::subscription]
async fn on_deletion_requested<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<DeletionRequested>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    // What Google Ads did not take is on the campaign's stream, for the
    // shop's page to say while it waits, and is tried again at the deletion.
    pause_campaigns(&parts, &event.aggregate_id).await?;
    Ok(())
}

#[evento::subscription]
async fn on_deleted<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Deleted>,
) -> anyhow::Result<()> {
    let parts: Parts = context.extract();
    let tenant_id = event.aggregate_id.as_str();
    let mut left = pause_campaigns(&parts, tenant_id).await?;
    left.extend(withdraw_grant(&parts, tenant_id).await?);
    if left.is_empty() {
        return Ok(());
    }
    let left = format!("left at Google for the deleted shop: {}", left.join(" "));
    tracing::warn!(tenant = %tenant_id, %left);
    Err(Left(left).into())
}

/// What a person reads of a pause Google Ads did not take.
fn not_paused(fault: &GoogleFault) -> String {
    match fault {
        GoogleFault::Off => "No Google application is set on this platform.".to_owned(),
        GoogleFault::ConnectAgain => "Google no longer honours the shop's connection.".to_owned(),
        GoogleFault::Unavailable(why) => format!("Google Ads could not answer ({why})."),
        GoogleFault::Refused(why) => format!("Google Ads refused it: {why}"),
    }
}

/// Pauses at Google Ads the campaigns timada created for the shop, all but
/// the ones it holds paused already, and records how each went. Returns
/// what this node recorded as not paused, a sentence a campaign.
async fn pause_campaigns(parts: &Parts, tenant_id: &str) -> anyhow::Result<Vec<String>> {
    let connections = Connections(parts.store.clone());
    let mut left = Vec::new();
    for kind in CAMPAIGN_KINDS {
        let Some(campaign) = connections.load_campaign(tenant_id, kind).await? else {
            continue;
        };
        // Whether it is recorded as running or not: a member may have set
        // it running at Google Ads since the last daily read.
        if campaign.is_held_paused() {
            continue;
        }
        let reached = reach(&parts.store, tenant_id, &campaign.customer_id).await?;
        let paused = match &reached {
            Some((connection, account)) => {
                asked(&parts.google, &parts.store, connection, |access| {
                    let (google, campaign_id) = (&parts.google, campaign.campaign_id.as_str());
                    async move {
                        google
                            .ads_pause_campaign(&access, account, campaign_id)
                            .await
                    }
                })
                .await
                .map_err(|fault| not_paused(&fault))
            }
            // Another node of the work group asked already, and said why
            // not: the grant went since.
            None if campaign.pause_error.is_some() => continue,
            None => Err(
                "The shop is no longer connected to the campaign's Google Ads account.".to_owned(),
            ),
        };
        match paused {
            Ok(()) => {
                let noted = connections
                    .record_paused(
                        SUBSCRIPTION,
                        tenant_id,
                        kind,
                        &campaign.campaign_id,
                        PAUSE_REASON,
                    )
                    .await?;
                if noted {
                    tracing::info!(tenant = %tenant_id, %kind, "a campaign of a shop being deleted was paused at Google Ads");
                }
            }
            Err(reason) => {
                let noted = connections
                    .record_pause_failure(
                        SUBSCRIPTION,
                        tenant_id,
                        kind,
                        &campaign.campaign_id,
                        &reason,
                    )
                    .await?;
                if noted {
                    tracing::warn!(tenant = %tenant_id, %kind, %reason, "a campaign of a shop being deleted was not paused at Google Ads");
                    left.push(format!(
                        "{} {} of the Google Ads account {} was not paused. {reason}",
                        kind_label(kind),
                        campaign.campaign_id,
                        campaign.customer_id,
                    ));
                }
            }
        }
    }
    Ok(left)
}

/// Whether another shop holds a grant of the account `connection` was
/// granted by: withdrawing this one at Google would end that shop's too.
/// The read model names the shops to look at, and each one's connection is
/// read again from its stream; a shop that connected the same account in
/// the last moment may be missed, and would have to connect again.
async fn shared(parts: &Parts, connection: &ConnectionState) -> anyhow::Result<bool> {
    let connections = Connections(parts.store.clone());
    let tenancy = timada_tenancy::Command(parts.store.clone());
    let shops = timada_google::shops_granted_by(
        &parts.db,
        &connection.account,
        &connection.tenant_id,
        SHARING_LOOK,
    )
    .await?;
    for shop in shops {
        let holds = connections
            .load_connection(&shop)
            .await?
            .is_some_and(|other| {
                other.connected && other.account.eq_ignore_ascii_case(&connection.account)
            });
        // A shop deleted before this saga existed still reads as connected.
        if holds && tenancy.load_tenant(&shop).await?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Withdraws the deleted shop's grant at Google, unless another shop holds
/// one of the same account, and records how it went. Returns what this node
/// recorded as left at Google for a reason nobody chose, a sentence.
async fn withdraw_grant(parts: &Parts, tenant_id: &str) -> anyhow::Result<Option<String>> {
    let connections = Connections(parts.store.clone());
    // The intent first: nothing reads through the grant from here on, and
    // a shop deleted at the same moment no longer counts this one as
    // holding the account.
    connections
        .request_withdrawal(SUBSCRIPTION, tenant_id)
        .await?;
    let Some(connection) = connections
        .load_connection(tenant_id)
        .await?
        .filter(|connection| connection.withdrawing)
    else {
        // Never connected, taken off before, or answered by another node.
        return Ok(None);
    };
    let kept = if connection.account.is_empty() {
        Some(
            "The Google account behind the grant is not known, so whether another shop holds it cannot be told.",
        )
    } else if shared(parts, &connection).await? {
        Some(
            "Another shop is connected to the same Google account, which withdrawing would disconnect too.",
        )
    } else {
        None
    };
    if let Some(reason) = kept {
        let noted = connections
            .record_withdrawal_left(SUBSCRIPTION, tenant_id, reason)
            .await?;
        if noted {
            tracing::info!(tenant = %tenant_id, %reason, "a deleted shop's Google grant was forgotten and left at Google");
        }
        return Ok(None);
    }
    let mut waits = crate::campaigns::RETRY_AFTER.iter();
    let revoked = loop {
        let answer = parts
            .google
            .revoke(tenant_id, &connection.refresh_token_sealed)
            .await;
        match (answer, waits.next()) {
            (Err(GoogleFault::Unavailable(_)), Some(wait)) => tokio::time::sleep(*wait).await,
            (answer, _) => break answer,
        }
    };
    match revoked {
        Ok(now) => {
            let noted = connections
                .record_withdrawn(SUBSCRIPTION, tenant_id)
                .await?;
            if noted {
                tracing::info!(tenant = %tenant_id, known = now, "a deleted shop's Google grant was withdrawn at Google");
            }
            Ok(None)
        }
        Err(fault) => {
            let reason = match &fault {
                GoogleFault::Unavailable(why) => format!("Google could not answer ({why})."),
                GoogleFault::Refused(why) => format!("Google refused it: {why}"),
                fault => format!("{fault}."),
            };
            let noted = connections
                .record_withdrawal_left(SUBSCRIPTION, tenant_id, &reason)
                .await?;
            Ok(noted.then(|| {
                format!(
                    "The grant of the Google account {} was not withdrawn. {reason}",
                    connection.account
                )
            }))
        }
    }
}

/// How the pause of one of a shop's campaigns went, for the shop's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PausedCampaign {
    /// What the page calls the campaign's kind.
    pub label: &'static str,
    pub name: String,
    /// Why Google Ads did not take the pause; `None` when it did.
    pub error: Option<String>,
}

/// The campaigns of a shop asked to be deleted that the host paused, or
/// could not pause, as their streams have them. Empty for a shop with no
/// campaign, and until the saga has run.
pub async fn paused_campaigns(
    store: &Executor,
    tenant_id: &str,
) -> anyhow::Result<Vec<PausedCampaign>> {
    let connections = Connections(store.clone());
    let mut campaigns = Vec::new();
    for kind in CAMPAIGN_KINDS {
        let Some(campaign) = connections.load_campaign(tenant_id, kind).await? else {
            continue;
        };
        if campaign.is_held_paused() || campaign.pause_error.is_some() {
            campaigns.push(PausedCampaign {
                label: kind_label(kind),
                name: campaign.name,
                error: campaign.pause_error,
            });
        }
    }
    Ok(campaigns)
}

#[cfg(test)]
mod tests;
