//! Who checks a country's market. The asking is heard by every node of the
//! work group, and the check reads the country's whole feed and fetches
//! every address it names from the merchant's storefront: made by each
//! node, the storefront is read as many times over for one answer kept.
//! So the node that writes the claim first checks, and the others wait
//! for what it records on the country's launch. The claim is a lease: a
//! node that dies while it checks loses the check to the next node that
//! looks once [`MARKET_CHECK_PATIENCE_SECS`] passed, which is also when a
//! member may ask again.

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};
use timada_core::{Claim, Claimant};

use crate::aggregator::{CheckClaimed, MarketChecking};
use crate::error::LaunchError;
use crate::value_object::{MARKET_CHECK_PATIENCE_SECS, market_checking_id, normalize_country};

/// Reload-and-retry budget for a claim that raced another node's.
const CLAIM_ATTEMPTS: usize = 3;

/// Who took the check of a country's market. No stream is no claim yet.
#[evento::projection(id = id, name = "timada-launch/MarketCheckingState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct MarketCheckingState {
    pub id: String,
    /// The node that took it.
    pub by: String,
    /// Unix seconds until when it is its own.
    pub until: u64,
}

impl MarketCheckingState {
    /// What `node` should do with the check at `now` (unix seconds).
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

pub fn market_checking_projection<E: Executor>() -> Projection<E, MarketCheckingState> {
    Projection::new::<MarketChecking>()
        .handler(on_check_claimed())
        .strict()
}

#[evento::handler]
async fn on_check_claimed(
    event: Event<CheckClaimed>,
    state: &mut MarketCheckingState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.by = event.data.by.clone();
    state.until = event.data.until;
    Ok(())
}

impl<E: Executor> super::Command<E> {
    /// Who took the check of the market of `country`, once a node did.
    pub async fn load_market_checking(
        &self,
        country: &str,
    ) -> anyhow::Result<Option<MarketCheckingState>> {
        market_checking_projection()
            .load(market_checking_id(country))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Takes, for `claimant`, the check of the market of `country` that is
    /// asked for. `true` when this node checks: it took the claim, or
    /// holds it already (the check asked for again, or a pass it retries),
    /// and has it from now for as long again; `false` while another node
    /// holds it.
    pub async fn claim_market_check(
        &self,
        country: &str,
        claimant: Claimant<'_>,
        routing_key: Option<String>,
    ) -> Result<bool, LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        let Claimant { node, now } = claimant;
        let id = market_checking_id(&country);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let state = self.load_market_checking(&country).await?;
            if state
                .as_ref()
                .is_some_and(|state| state.claim(node, now) == Claim::Leave)
            {
                return Ok(false);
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
                .event(&CheckClaimed {
                    country: country.clone(),
                    by: node.to_owned(),
                    until: now + MARKET_CHECK_PATIENCE_SECS,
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
