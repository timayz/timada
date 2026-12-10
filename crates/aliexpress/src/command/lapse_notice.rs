//! The notice that a company's AliExpress access lapsed, mailed to its
//! owners by a subscription on every node of the work group: the node that
//! writes the claim on the notice's stream first is the one that mails,
//! then records how it went ([`timada_core::Sending`]), so the owners are
//! told once of each lapse and a send the server fails is tried again
//! later, by whichever node looks once the retry is due. The stream lives
//! in the platform's own streams, next to the company.

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};
use timada_core::{Claim, Claimant, LEASE_SECS, MailOutcome, MailRecord, Sending};

use crate::aggregator::notice::{
    LapseNotice, MailClaimed, MailDeferred, MailFailed, MailSent, MailUndeliverable, Owed,
};
use crate::value_object::lapse_notice_id;

/// Reload-and-retry budget for a write on a notice's stream that raced
/// another node's.
const ATTEMPTS: usize = 5;

/// Where the notice of one lapse stands. No stream is no claim yet.
#[evento::projection(id = id, name = "timada-aliexpress/LapseNoticeState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct LapseNoticeState {
    pub id: String,
    pub company_id: String,
    /// Unix seconds: when the company's access was found lapsed.
    pub lapsed_at: u64,
    /// Unix seconds: no retry is made past it.
    pub expires_at: u64,
    pub sending: Sending,
}

pub fn lapse_notice_projection<E: Executor>() -> Projection<E, LapseNoticeState> {
    Projection::new::<LapseNotice>()
        .handler(on_owed())
        .handler(on_claimed())
        .handler(on_sent())
        .handler(on_undeliverable())
        .handler(on_deferred())
        .handler(on_failed())
        .strict()
}

#[evento::handler]
async fn on_owed(event: Event<Owed>, state: &mut LapseNoticeState) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.company_id = event.data.company_id.clone();
    state.lapsed_at = event.data.lapsed_at;
    state.expires_at = event.data.expires_at;
    Ok(())
}

#[evento::handler]
async fn on_claimed(event: Event<MailClaimed>, state: &mut LapseNoticeState) -> anyhow::Result<()> {
    state.sending = state.sending.claimed(&event.data.by, event.data.until);
    Ok(())
}

#[evento::handler]
async fn on_sent(event: Event<MailSent>, state: &mut LapseNoticeState) -> anyhow::Result<()> {
    let _ = event;
    state.sending = Sending::Sent;
    Ok(())
}

#[evento::handler]
async fn on_undeliverable(
    event: Event<MailUndeliverable>,
    state: &mut LapseNoticeState,
) -> anyhow::Result<()> {
    state.sending = Sending::Undeliverable {
        reason: event.data.reason.clone(),
    };
    Ok(())
}

#[evento::handler]
async fn on_deferred(
    event: Event<MailDeferred>,
    state: &mut LapseNoticeState,
) -> anyhow::Result<()> {
    state.sending = Sending::Deferred {
        retry_at: event.data.retry_at,
        attempts: event.data.attempts,
        reason: event.data.reason.clone(),
    };
    Ok(())
}

#[evento::handler]
async fn on_failed(event: Event<MailFailed>, state: &mut LapseNoticeState) -> anyhow::Result<()> {
    state.sending = Sending::Failed {
        reason: event.data.reason.clone(),
        attempts: event.data.attempts,
    };
    Ok(())
}

/// The notice of `company_id`'s access lapsed at `lapsed_at`, as it stands.
pub async fn load_lapse_notice<E: Executor>(
    executor: &E,
    company_id: &str,
    lapsed_at: u64,
) -> anyhow::Result<Option<LapseNoticeState>> {
    lapse_notice_projection()
        .load(lapse_notice_id(company_id, lapsed_at))
        .execute(executor)
        .await
}

/// Takes, for `claimant`, the telling of `company_id`'s owners that its
/// access lapsed at `lapsed_at`, worth sending until `expires_at` (unix
/// seconds). `true` when this node mails: it took the claim, or holds it
/// already; `false` when another node is sending, the next try is not due
/// yet, or the outcome is recorded. The first claim writes what the stream
/// is about with it.
pub async fn claim_lapse_notice<E: Executor>(
    executor: &E,
    company_id: &str,
    lapsed_at: u64,
    expires_at: u64,
    claimant: Claimant<'_>,
) -> anyhow::Result<bool> {
    let Claimant { node, now } = claimant;
    for _ in 0..ATTEMPTS {
        let state = load_lapse_notice(executor, company_id, lapsed_at).await?;
        let sending = state.as_ref().map(|state| &state.sending);
        match sending.map_or(Claim::Take, |sending| sending.claim(node, now)) {
            Claim::Leave => return Ok(false),
            Claim::Held => return Ok(true),
            Claim::Take => {}
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(lapse_notice_id(company_id, lapsed_at));
                write.original_version(0).event(&Owed {
                    company_id: company_id.to_owned(),
                    lapsed_at,
                    expires_at,
                });
                write
            }
        };
        write.event(&MailClaimed {
            by: node.to_owned(),
            until: now + LEASE_SECS,
        });
        match write.commit(executor).await {
            Ok(_) => return Ok(true),
            // Another node claimed it meanwhile: decide again on its word.
            Err(WriteError::InvalidOriginalVersion) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Err(WriteError::InvalidOriginalVersion.into())
}

/// Records how the send of the notice went. Nothing is written without a
/// claim, or once the outcome is recorded already.
pub async fn record_lapse_notice<E: Executor>(
    executor: &E,
    company_id: &str,
    lapsed_at: u64,
    outcome: MailOutcome<'_>,
) -> anyhow::Result<()> {
    for _ in 0..ATTEMPTS {
        let Some(state) = load_lapse_notice(executor, company_id, lapsed_at).await? else {
            return Ok(());
        };
        let record = state.sending.record(outcome, state.expires_at);
        if record == MailRecord::Nothing {
            return Ok(());
        }
        let mut write = state.write()?;
        match record {
            MailRecord::Sent => write.event(&MailSent),
            MailRecord::Undeliverable(reason) => write.event(&MailUndeliverable { reason }),
            MailRecord::Deferred {
                retry_at,
                attempts,
                reason,
            } => write.event(&MailDeferred {
                retry_at,
                attempts,
                reason,
            }),
            MailRecord::Failed { reason, attempts } => {
                write.event(&MailFailed { reason, attempts })
            }
            MailRecord::Nothing => unreachable!("returned above"),
        };
        match write.commit(executor).await {
            Ok(_) => return Ok(()),
            // Another node wrote meanwhile: decide again on its word.
            Err(WriteError::InvalidOriginalVersion) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Err(WriteError::InvalidOriginalVersion.into())
}
