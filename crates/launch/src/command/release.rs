//! The storefront a shop runs, and what a new one asks of its markets
//! (#1222).
//!
//! A storefront states its build on its calls to the dashboard. The host
//! hands each one it hears to [`state_storefront_build`], which keeps the
//! one that stands and writes only when it changes: a shop rebuilt from a
//! later template may answer other addresses, other currencies, other
//! texts, so the host then asks for the check of each of its markets again
//! ([`request_release_check`]), and tells the members who may answer of
//! the ones that fail ([`claim_market_failure_notice`]).
//!
//! [`state_storefront_build`]: super::Command::state_storefront_build
//! [`request_release_check`]: super::Command::request_release_check
//! [`claim_market_failure_notice`]: super::Command::claim_market_failure_notice

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};

use crate::aggregator::{BuildStated, MarketCheckRequested, MarketFailureTold, Storefront};
use crate::error::LaunchError;
use crate::value_object::{
    BUILD_RETURN_SECS, MARKET_CHECK_PATIENCE_SECS, MAX_BUILDS_A_DAY, RELEASE_ACTOR,
    country_launch_id, normalize_build, normalize_country, storefront_id,
};

use super::WRITE_ATTEMPTS;

/// A day, in seconds.
const DAY_SECS: u64 = 86_400;

/// What became of a build a storefront stated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildHeard {
    /// Kept as a new one: the shop's markets are checked again.
    Kept,
    /// Nothing new: the one that stands, the one before it while a
    /// deployment rolls, or a word that is no build.
    Known,
    /// Another, with [`MAX_BUILDS_A_DAY`] kept in the day already: left
    /// out for now, to be stated again later.
    TooMany,
}

/// The storefront a shop runs. No stream: none ever stated its build.
#[evento::projection(id = id, name = "timada-launch/StorefrontState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct StorefrontState {
    pub id: String,
    /// The build that stands: the last one stated.
    pub build: String,
    /// Unix seconds it was first stated at.
    pub stated_at: u64,
    /// The same, in milliseconds: what a check asked for because of it is
    /// told from one asked for before
    /// ([`request_release_check`](super::Command::request_release_check)).
    pub stated_at_ms: u64,
    /// The build it took the place of; empty for the first.
    pub previous: String,
    /// Unix seconds of the statements kept in the day before the last
    /// one, and of it.
    pub kept: Vec<u64>,
}

impl StorefrontState {
    /// What to make of `build`, stated at `now` (unix seconds): kept in
    /// the place of the one that stands when it is another, not the one
    /// before still calling while a deployment rolls
    /// ([`BUILD_RETURN_SECS`]), and the day has room for it
    /// ([`MAX_BUILDS_A_DAY`]).
    pub fn hears(&self, build: &str, now: u64) -> BuildHeard {
        if build == self.build
            || (build == self.previous && now < self.stated_at + BUILD_RETURN_SECS)
        {
            return BuildHeard::Known;
        }
        let today = self.kept.iter().filter(|at| **at + DAY_SECS > now).count();
        if today >= MAX_BUILDS_A_DAY {
            BuildHeard::TooMany
        } else {
            BuildHeard::Kept
        }
    }
}

pub fn storefront_projection<E: Executor>() -> Projection<E, StorefrontState> {
    Projection::new::<Storefront>()
        .handler(on_build_stated())
        .strict()
}

#[evento::handler]
async fn on_build_stated(
    event: Event<BuildStated>,
    state: &mut StorefrontState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.build = event.data.build.clone();
    state.previous = event.data.previous.clone();
    state.stated_at = event.timestamp;
    state.kept.retain(|at| *at + DAY_SECS > event.timestamp);
    state.kept.push(event.timestamp);
    state.stated_at_ms = event.timestamp * 1000 + u64::from(event.timestamp_subsec);
    Ok(())
}

impl<E: Executor> super::Command<E> {
    /// The storefront the shop runs, once one stated its build.
    pub async fn load_storefront(&self) -> anyhow::Result<Option<StorefrontState>> {
        storefront_projection()
            .load(storefront_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Hears the shop's storefront state `build` at `now` (unix seconds),
    /// and says what became of it ([`BuildHeard`]): the same as the one
    /// that stands is nothing new, as is the one before it for
    /// [`BUILD_RETURN_SECS`] (the old instances of a rolling deployment),
    /// and a word that is no build ([`normalize_build`]); another is kept
    /// while the day has room for it ([`MAX_BUILDS_A_DAY`]).
    pub async fn state_storefront_build(
        &self,
        build: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<BuildHeard, LaunchError> {
        let Some(build) = normalize_build(build) else {
            return Ok(BuildHeard::Known);
        };
        let id = storefront_id();
        for _ in 0..WRITE_ATTEMPTS {
            let state = self.load_storefront().await?;
            match state.as_ref().map(|state| state.hears(&build, now)) {
                None | Some(BuildHeard::Kept) => {}
                Some(other) => return Ok(other),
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
                .event(&BuildStated {
                    build: build.clone(),
                    previous: state.map(|state| state.build).unwrap_or_default(),
                });
            match write.tenant(&self.tenant).commit(&self.executor).await {
                Ok(_) => return Ok(BuildHeard::Kept),
                // Another node heard it meanwhile: decide again on its word.
                Err(WriteError::InvalidOriginalVersion) => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }

    /// Asks for the market of `country` to be checked because a new
    /// storefront was stated at `since_ms` (unix milliseconds, the
    /// statement's own time). Whether it was asked: nothing is when a check was asked for
    /// since then (another node heard the same statement, or a member
    /// asked), when the country's market was never checked (its path has
    /// not come to it: nothing to check again), or while a check is being
    /// made (`now` against [`MARKET_CHECK_PATIENCE_SECS`]).
    pub async fn request_release_check(
        &self,
        country: &str,
        since_ms: u64,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<bool, LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        self.settle_on(
            &country_launch_id(&country),
            routing_key,
            |launch, write| {
                let Some(launch) = launch else {
                    return Ok(false);
                };
                if launch.market.is_none()
                    || launch.market_last_asked_ms.is_some_and(|at| at >= since_ms)
                    || launch
                        .market_asked
                        .as_ref()
                        .is_some_and(|(_, at)| now < at + MARKET_CHECK_PATIENCE_SECS)
                {
                    return Ok(false);
                }
                write.event(&MarketCheckRequested {
                    country: country.clone(),
                    requested_by: RELEASE_ACTOR.to_owned(),
                });
                Ok(true)
            },
        )
        .await
    }

    /// Takes, for `actor`, the telling of the last check of the market of
    /// `country`: `true` once, for a check that failed, was made because a
    /// new storefront was deployed, and was told to nobody yet. The caller
    /// mails then; a second caller, another node or the same event seen
    /// again, is answered `false`.
    pub async fn claim_market_failure_notice(
        &self,
        actor: &str,
        country: &str,
        routing_key: Option<String>,
    ) -> Result<bool, LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        self.settle_on(
            &country_launch_id(&country),
            routing_key,
            |launch, write| {
                let owed = launch
                    .filter(|launch| launch.market_asked.is_none())
                    .and_then(|launch| launch.market.as_ref())
                    .is_some_and(|market| {
                        market.after_release()
                            && !market.passed()
                            && market.failure_told_at.is_none()
                    });
                if !owed {
                    return Ok(false);
                }
                write.event(&MarketFailureTold {
                    country: country.clone(),
                    told_by: actor.to_owned(),
                });
                Ok(true)
            },
        )
        .await
    }
}
