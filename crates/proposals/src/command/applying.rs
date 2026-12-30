//! Who makes the changes of an approved proposal. The approval is heard
//! by every node of the work group, within the same second, and what it
//! asks for is often made outside (a campaign at Google Ads, an offer
//! checked at AliExpress): looking whether it is there already does not
//! keep two nodes from making it at once. So the node that writes the
//! claim first makes the changes, and the others wait for what it says on
//! the proposal. The claim is a lease: a node that dies between its claim
//! and its word loses the changes to the next node that looks once
//! [`timada_core::LEASE_SECS`] passed.

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};
use timada_core::{Claim, Claimant, LEASE_SECS};

use crate::aggregator::{ApplyClaimed, Applying};
use crate::error::ProposalError;
use crate::value_object::applying_id;

/// Reload-and-retry budget for a claim that raced another node's.
const CLAIM_ATTEMPTS: usize = 3;

/// Who took the changes of a proposal. No stream is no claim yet.
#[evento::projection(id = id, name = "timada-proposals/ApplyingState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ApplyingState {
    pub id: String,
    /// The node that took them.
    pub by: String,
    /// Unix seconds until when they are its own.
    pub until: u64,
}

impl ApplyingState {
    /// What `node` should do with the changes at `now` (unix seconds).
    pub fn claim(&self, node: &str, now: u64) -> Claim {
        if self.by == node {
            Claim::Held
        } else if now >= self.until {
            Claim::Take
        } else {
            Claim::Leave
        }
    }
}

pub fn applying_projection<E: Executor>() -> Projection<E, ApplyingState> {
    Projection::new::<Applying>()
        .handler(on_apply_claimed())
        .strict()
}

#[evento::handler]
async fn on_apply_claimed(
    event: Event<ApplyClaimed>,
    state: &mut ApplyingState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.by = event.data.by.clone();
    state.until = event.data.until;
    Ok(())
}

impl<E: Executor> super::Command<E> {
    /// Who took the changes of the proposal `proposal_id`, once a node
    /// did.
    pub async fn load_applying(&self, proposal_id: &str) -> anyhow::Result<Option<ApplyingState>> {
        applying_projection()
            .load(applying_id(proposal_id))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Takes, for `claimant`, the making of the approved changes of the
    /// proposal `proposal_id`. `true` when this node makes them: it took
    /// the claim, or holds it already (a pass it retries); `false` while
    /// another node holds it.
    pub async fn claim_apply(
        &self,
        proposal_id: &str,
        claimant: Claimant<'_>,
        routing_key: Option<String>,
    ) -> Result<bool, ProposalError> {
        let Claimant { node, now } = claimant;
        let id = applying_id(proposal_id);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let state = self.load_applying(proposal_id).await?;
            match state
                .as_ref()
                .map_or(Claim::Take, |state| state.claim(node, now))
            {
                Claim::Leave => return Ok(false),
                Claim::Held => return Ok(true),
                Claim::Take => {}
            }
            let mut write = match &state {
                Some(state) => state.write()?,
                None => {
                    let mut write = evento::append(&id);
                    write.original_version(0);
                    write
                }
            };
            write
                .routing_key_opt(routing_key.clone())
                .event(&ApplyClaimed {
                    by: node.to_owned(),
                    until: now + LEASE_SECS,
                });
            match write.tenant(&self.tenant).commit(&self.executor).await {
                Ok(_) => return Ok(true),
                // Another node claimed it meanwhile: decide again on the
                // fresh state.
                Err(WriteError::InvalidOriginalVersion) if attempt < CLAIM_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
    }
}
