//! Tells a company's owners that AliExpress takes its account's tokens no
//! more, so nothing is read or ordered for its shops until one of them
//! connects the account again (#789). A platform mail to each owner, with
//! a link to the company's page, once per lapse. And tells them ahead, a
//! day before AliExpress stops renewing the tokens, when that moment is
//! known: the sweep that renews owes that notice
//! ([`timada_aliexpress::owe_lapse_ahead`]), and it is mailed the same way.
//!
//! The company's `AliexpressLapsed` owes the notice; this subscription
//! sees it on every node of the work group and hands it to the node's
//! [`Mailroom`], which sends off the cursor. The node that writes the
//! claim on the lapse's notice first is the one that mails
//! ([`timada_core::Sending`], `LapseNotice`), one mail per owner, then
//! records how it went: a server that does not answer leaves
//! `MailDeferred`, and whichever node looks once the retry is due mails
//! again, until the retries run out or a day has passed. A pass never
//! fails for a mail server.

use std::sync::Arc;

use evento::{
    Executor,
    metadata::{Event, RawEvent},
    subscription::{Context, SubscriptionBuilder},
};
use timada_aliexpress::aggregator::notice::LapseNotice;
use timada_aliexpress::{
    LAPSE_NOTICE_WINDOW_SECS, Lapse, claim_lapse_notice, lapse_notice_projection,
    load_lapse_notice, record_lapse_notice,
};
use timada_core::MailOutcome;
use timada_tenancy::aggregator::company::AliexpressLapsed;
use topcoat::context::Cx;

use crate::code_mails::claimant;
use crate::mail::{send_aliexpress_ending, send_aliexpress_lapsed};
use crate::mail_fault::{Attempt, attempt};
use crate::mailroom::{Change, Kind, Mailroom, Outcome, OwedMail};
use crate::message_notifications::mailboxes;
use crate::order_mails::change_of;

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/aliexpress-lapse-notices";

/// Follows the companies whose AliExpress access lapsed into the mailroom's
/// table, and the notices' own streams back into it. Every node runs it;
/// the node that claims a lapse's notice first is the one that mails.
pub fn subscription<E: Executor>(room: Arc<Mailroom>) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(room)
        .handler(on_lapsed())
        .handler(on_notice_event())
        // The routing key stays the executor's: this node mails for the
        // lapses its own work group found. The streams are the platform's.
        .tenant("")
        .retry(5)
}

/// The page where an owner connects the company's account again.
pub fn company_link(base_url: &str, company_id: &str) -> String {
    format!("{}/companies/{company_id}", base_url.trim_end_matches('/'))
}

/// What the mailroom's row is keyed by: the company and its lapse.
fn row_key(company_id: &str, lapsed_at: u64) -> String {
    format!("{company_id}/{lapsed_at}")
}

#[evento::subscription]
async fn on_lapsed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<AliexpressLapsed>,
) -> anyhow::Result<()> {
    let room: Arc<Mailroom> = context.extract();
    let company_id = event.aggregate_id.as_str();
    let lapsed_at = event.timestamp;
    let lapse = Lapse {
        company_id,
        at: lapsed_at,
        ahead: false,
    };
    // The notice is on its way or went out already: the row follows where
    // it stands rather than owing it again.
    let change = match load_lapse_notice(context.executor, lapse).await? {
        Some(notice) => change_of(&notice.sending),
        None => None,
    };
    let change = change.unwrap_or(Change::Owed {
        version: event.version,
        expires_at: lapsed_at + LAPSE_NOTICE_WINDOW_SECS,
    });
    room.record(
        Kind::AliexpressLapse,
        "",
        &row_key(company_id, lapsed_at),
        change,
        crate::auth::now(),
    )
    .await
}

/// Follows a notice's own stream into the table: whichever of its events
/// this is, the row is written from where the stream stands now.
#[evento::subscription_all]
async fn on_notice_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<LapseNotice>,
) -> anyhow::Result<()> {
    let room: Arc<Mailroom> = context.extract();
    let Some(notice) = lapse_notice_projection()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let (kind, change) = match change_of(&notice.sending) {
        Some(change) if notice.ahead => (Kind::AliexpressEnding, change),
        Some(change) => (Kind::AliexpressLapse, change),
        // Owed ahead, and no node took it yet.
        None if notice.ahead => (
            Kind::AliexpressEnding,
            Change::Owed {
                version: event.version,
                expires_at: notice.expires_at,
            },
        ),
        None => return Ok(()),
    };
    room.record(
        kind,
        "",
        &row_key(&notice.company_id, notice.lapsed_at),
        change,
        crate::auth::now(),
    )
    .await
}

/// Mails the notice of the lapse `owed` names at `now` (unix seconds),
/// from the mailroom: finds the owners, claims the notice, mails each of
/// them where to connect the account again, records how it went. `ahead`
/// for the notice that the access soon ends.
pub(crate) async fn send(
    room: &Mailroom,
    owed: &OwedMail,
    ahead: bool,
    now: u64,
) -> anyhow::Result<Outcome> {
    let Some((company_id, at)) = owed
        .stream_id
        .rsplit_once('/')
        .and_then(|(company_id, at)| Some((company_id, at.parse::<u64>().ok()?)))
    else {
        return Ok(Outcome::Dropped);
    };
    let lapse = Lapse {
        company_id,
        at,
        ahead,
    };
    let Some(company) = timada_tenancy::Command(room.store.clone())
        .load_company(company_id)
        .await?
    else {
        return Ok(Outcome::Dropped);
    };
    let still = company.aliexpress.as_ref().is_some_and(|authorization| {
        if ahead {
            authorization.is_live() && authorization.refresh_expires_at == at
        } else {
            authorization.lapsed_at == Some(at)
        }
    });
    if !still {
        // Connected again, or taken off, before the mail left: nothing to
        // tell any more.
        return Ok(Outcome::Dropped);
    }
    let owners: Vec<String> = company.owners.iter().cloned().collect();
    let recipients = mailboxes(timada_identity::users_by_ids(&room.db, &owners).await?);
    if recipients.is_empty() {
        tracing::debug!(company = %company_id, ahead, "no owner to tell of the AliExpress access");
        return Ok(Outcome::Dropped);
    }
    if !claim_lapse_notice(
        &room.store,
        lapse,
        owed.expires_at.max(0) as u64,
        claimant(room, now),
    )
    .await?
    {
        return Ok(Outcome::Left);
    }
    let cx = Cx::new().with_shared(room.mail.clone());
    let link = company_link(&room.base_url, company_id);
    let until = timada_core::civil::format_time(at);
    // Each owner in turn; the first the server fails stops the round, the
    // retry mails everyone again. Addresses refused for good are skipped.
    let mut told = 0;
    let mut turned_down = None;
    for to in &recipients {
        let sent = if ahead {
            attempt(send_aliexpress_ending(
                &cx,
                to,
                company.name(),
                &until,
                &link,
            ))
            .await
        } else {
            attempt(send_aliexpress_lapsed(&cx, to, company.name(), &link)).await
        };
        match sent {
            Attempt::Sent => told += 1,
            Attempt::Undeliverable(reason) => {
                tracing::warn!(company = %company_id, ahead, %reason, "an owner's address refused the AliExpress lapse notice");
                turned_down.get_or_insert(reason);
            }
            Attempt::NotSent(reason) => {
                tracing::warn!(company = %company_id, ahead, %reason, "AliExpress lapse notice not sent; deferred");
                record_lapse_notice(
                    &room.store,
                    lapse,
                    MailOutcome::NotSent {
                        node: &room.node,
                        reason: &reason,
                        now,
                    },
                )
                .await?;
                return Ok(Outcome::Deferred);
            }
        }
    }
    match turned_down {
        Some(reason) if told == 0 => {
            record_lapse_notice(&room.store, lapse, MailOutcome::Undeliverable(&reason)).await?;
            Ok(Outcome::Recorded)
        }
        _ => {
            tracing::info!(company = %company_id, ahead, owners = told, "AliExpress lapse notice mailed");
            record_lapse_notice(&room.store, lapse, MailOutcome::Sent).await?;
            Ok(Outcome::Sent)
        }
    }
}

#[cfg(test)]
mod tests;
