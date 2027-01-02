//! Write side: the command gateway and the strict write models it loads.
//!
//! The write models fold *all* events of their aggregate (`strict()`), so
//! the version they observe, and `write()` sends as `original_version`,
//! never goes stale. Neither is snapshotted: a launch is a few dozen
//! events at most.
//!
//! The launch's stream is written by the merchant and by the host (a
//! checkpoint read on every node that sees the day come), so a write that
//! lost to another is no verdict: every command loads the launch again
//! and decides again ([`WRITE_ATTEMPTS`] times).

mod checking;
mod notice;
mod release;

pub use checking::*;
pub use release::*;

use std::ops::Deref;

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};
use timada_core::Sending;

use crate::aggregator::{
    CheckpointReached, CountryCheckpointReached, DecisionRecorded, Figure, Launch, MailClaimed,
    MailDeferred, MailFailed, MailSent, MailUndeliverable, MarketCheckRequested, MarketChecked,
    MarketFailureTold, MarketLine, Notice, Owed, OwedIn, PathTargetsSet, StepConfirmed,
    StepUnconfirmed, TargetSet, ThresholdsSet,
};
use crate::error::LaunchError;
use crate::value_object::{
    ADVICES, CHECKPOINTS, CONFIRMED_COUNTRY_STEPS, CONFIRMED_STEPS, COUNTRY_CHECKPOINTS,
    COUNTRY_THRESHOLDS, DEFAULT_PRODUCTS, DEFAULT_PRODUCTS_PER_CATEGORY,
    MARKET_CHECK_PATIENCE_SECS, MARKET_CHECKS, MAX_MARKET_FOUND_LEN, MAX_NOTE_LEN, Reading,
    STEP_COUNTRY_MARKET, THRESHOLDS, Thresholds, checkpoint_at, country_launch_id, judge,
    launch_id, normalize_country, normalize_threshold, thresholds_of,
};

/// The command gateway. Cheap to clone when `E` is.
pub struct Command<E: Executor> {
    executor: E,
    tenant: String,
}

impl<E: Executor> Command<E> {
    /// The gateway of one tenant: every stream it writes or loads is that
    /// tenant's. `tenant` must not be empty (the default tenant holds the
    /// platform's own streams).
    pub fn new(executor: E, tenant: impl Into<String>) -> Self {
        let tenant = tenant.into();
        debug_assert!(!tenant.is_empty(), "a tenant gateway needs a tenant");
        Self { executor, tenant }
    }

    /// The tenant every call acts in.
    pub fn tenant(&self) -> &str {
        &self.tenant
    }
}

impl<E: Executor> Deref for Command<E> {
    type Target = E;

    fn deref(&self) -> &Self::Target {
        &self.executor
    }
}

/// How many times a command decides again when another write to the
/// launch came in between its load and its write.
const WRITE_ATTEMPTS: usize = 5;

/// What the shop is to reach.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    /// A month's profit once the ads are paid, in hundredths.
    pub monthly_profit_cents: u64,
    pub currency: String,
    /// `2027-06-30`.
    pub by_day: String,
    pub set_by: String,
    /// Unix seconds.
    pub set_at: u64,
}

/// What a merchant decided at a checkpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decision {
    /// One of [`ADVICES`].
    pub decision: String,
    pub note: String,
    pub decided_by: String,
    /// Unix seconds.
    pub decided_at: u64,
}

/// A checkpoint as it was read on its day.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reached {
    pub checkpoint: u32,
    /// Unix seconds the days were counted from.
    pub started_at: u64,
    /// Unix seconds it was read at.
    pub reached_at: u64,
    /// The numbers: each name with its value.
    pub figures: Vec<(String, String)>,
    /// One of [`ADVICES`].
    pub advice: String,
    pub why: String,
    pub decision: Option<Decision>,
}

/// `text` in `max` characters at most: cut after a whole word, and said to
/// be cut.
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max.saturating_sub(2)).collect();
    let whole = match kept.rsplit_once(char::is_whitespace) {
        Some((words, _)) if !words.is_empty() => words.trim_end_matches([',', ' ']),
        _ => kept.as_str(),
    };
    format!("{whole} …")
}

/// A country's market as it was last checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarketCheck {
    /// Unix seconds.
    pub checked_at: u64,
    /// Each thing looked at: its name, whether it holds, what was found.
    pub lines: Vec<(String, bool, String)>,
    /// Who asked for it: a member, an agent's key, or
    /// [`RELEASE_ACTOR`](crate::RELEASE_ACTOR) for the one made because a
    /// new storefront was deployed.
    pub asked_by: String,
    /// Unix seconds the members who may answer were told it failed, when
    /// they were.
    pub failure_told_at: Option<u64>,
    /// What the check before this one found wrong, a sentence each.
    pub failed_before: Vec<String>,
}

impl MarketCheck {
    /// Whether everything looked at holds.
    pub fn passed(&self) -> bool {
        !self.lines.is_empty() && self.lines.iter().all(|(_, holds, _)| *holds)
    }

    /// What does not hold and was not said by the check before, in the same
    /// words: what came with the storefront deployed in between. A line
    /// that failed otherwise before (one address lost, then all of them) is
    /// said again.
    pub fn newly_failed(&self) -> Vec<&str> {
        self.failed(|found| !self.failed_before.contains(found))
    }

    /// What does not hold, and did not before either.
    pub fn still_failed(&self) -> Vec<&str> {
        self.failed(|found| self.failed_before.contains(found))
    }

    fn failed(&self, kept: impl Fn(&String) -> bool) -> Vec<&str> {
        self.lines
            .iter()
            .filter(|(_, holds, found)| !holds && kept(found))
            .map(|(_, _, found)| found.as_str())
            .collect()
    }

    /// Whether it was made because a new storefront was deployed.
    pub fn after_release(&self) -> bool {
        self.asked_by == crate::RELEASE_ACTOR
    }
}

/// The write model of a shop's launch.
#[evento::projection(id = id, name = "timada-launch/LaunchState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct LaunchState {
    pub id: String,
    /// Every target set, the oldest first: the last one stands.
    pub targets: Vec<Target>,
    /// The thresholds set, each name with its value; empty for the
    /// defaults. On a country's stream: the ones the country said for
    /// itself, the shop's standing for the others.
    pub thresholds: Vec<(String, String)>,
    /// The checkpoints read so far, in the order of their days.
    pub reached: Vec<Reached>,
    /// The steps of the launch path a member said hold: the step, who
    /// said so, and when (unix seconds).
    pub confirmed: Vec<(String, String, u64)>,
    /// What the launch path holds the catalog to, once the shop said:
    /// products a category at the bottom of the tree, and products in all.
    pub path_targets: Option<(u32, u32)>,
    /// On a country's stream: who asked for its market to be checked and
    /// when (unix seconds), while the answer has not come.
    pub market_asked: Option<(String, u64)>,
    /// On a country's stream: when its market was last asked to be
    /// checked (unix milliseconds), answered or not.
    pub market_last_asked_ms: Option<u64>,
    /// On a country's stream: its market as it was last checked.
    pub market: Option<MarketCheck>,
}

impl LaunchState {
    /// The target that stands; `None` before one was set.
    pub fn target(&self) -> Option<&Target> {
        self.targets.last()
    }

    /// The thresholds as a checkpoint is judged on them.
    pub fn thresholds(&self) -> Thresholds {
        thresholds_of(
            self.thresholds
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        )
        .unwrap_or_default()
    }

    /// What the stream says of the threshold `name`, as it is kept; `None`
    /// for one it left alone. On a country's stream: what the country said
    /// for itself.
    pub fn said(&self, name: &str) -> Option<&str> {
        self.thresholds
            .iter()
            .find(|(named, _)| named == name)
            .map(|(_, value)| value.as_str())
    }

    /// Who said the step `step` holds, and when; `None` while nobody did.
    pub fn confirmed(&self, step: &str) -> Option<(&str, u64)> {
        self.confirmed
            .iter()
            .find(|(held, ..)| held == step)
            .map(|(_, by, at)| (by.as_str(), *at))
    }

    /// How many products a category at the bottom of the tree is to hold,
    /// and how many the shop.
    pub fn path_targets(&self) -> (u32, u32) {
        self.path_targets
            .unwrap_or((DEFAULT_PRODUCTS_PER_CATEGORY, DEFAULT_PRODUCTS))
    }

    /// Keeps a checkpoint as it was just read. A campaign started again
    /// elsewhere reads its checkpoints again: the new reading stands in
    /// place of the old.
    fn read(&mut self, reached: Reached) {
        self.reached
            .retain(|held| held.checkpoint != reached.checkpoint);
        self.reached.push(reached);
        self.reached.sort_by_key(|reached| reached.checkpoint);
    }

    /// The checkpoint of day `checkpoint`, once read.
    pub fn reached(&self, checkpoint: u32) -> Option<&Reached> {
        self.reached
            .iter()
            .find(|reached| reached.checkpoint == checkpoint)
    }
}

/// The checkpoint to read at `now` for a campaign that started at
/// `started_at`: the first whose day came and that `launch` does not hold
/// for that start. `None` when every one that came was read.
pub fn checkpoint_due(launch: Option<&LaunchState>, started_at: u64, now: u64) -> Option<u32> {
    due_among(&CHECKPOINTS, launch, started_at, now)
}

/// [`checkpoint_due`], for a country opened beside the first: `launch` is
/// that country's, `started_at` the start of its own campaign.
pub fn country_checkpoint_due(
    launch: Option<&LaunchState>,
    started_at: u64,
    now: u64,
) -> Option<u32> {
    due_among(&COUNTRY_CHECKPOINTS, launch, started_at, now)
}

/// [`checkpoint_ahead`], for a country opened beside the first.
pub fn country_checkpoint_ahead(started_at: u64, now: u64) -> Option<(u32, u64)> {
    COUNTRY_CHECKPOINTS
        .into_iter()
        .map(|checkpoint| (checkpoint, checkpoint_at(started_at, checkpoint)))
        .find(|(_, at)| now < *at)
}

fn due_among(
    checkpoints: &[u32],
    launch: Option<&LaunchState>,
    started_at: u64,
    now: u64,
) -> Option<u32> {
    checkpoints.iter().copied().find(|checkpoint| {
        now >= checkpoint_at(started_at, *checkpoint)
            && !launch.is_some_and(|launch| {
                launch
                    .reached(*checkpoint)
                    .is_some_and(|reached| reached.started_at == started_at)
            })
    })
}

/// The next checkpoint whose day has not come at `now`, with its moment
/// (unix seconds); `None` once the last one came.
pub fn checkpoint_ahead(started_at: u64, now: u64) -> Option<(u32, u64)> {
    CHECKPOINTS
        .into_iter()
        .map(|checkpoint| (checkpoint, checkpoint_at(started_at, checkpoint)))
        .find(|(_, at)| now < *at)
}

pub fn launch_projection<E: Executor>() -> Projection<E, LaunchState> {
    Projection::new::<Launch>()
        .handler(on_target_set())
        .handler(on_thresholds_set())
        .handler(on_checkpoint_reached())
        .handler(on_country_checkpoint_reached())
        .handler(on_decision_recorded())
        .handler(on_step_confirmed())
        .handler(on_step_unconfirmed())
        .handler(on_path_targets_set())
        .handler(on_market_check_requested())
        .handler(on_market_checked())
        .handler(on_market_failure_told())
        .strict()
}

#[evento::handler]
async fn on_target_set(event: Event<TargetSet>, launch: &mut LaunchState) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    launch.targets.push(Target {
        monthly_profit_cents: event.data.monthly_profit_cents,
        currency: event.data.currency.to_owned(),
        by_day: event.data.by_day.to_owned(),
        set_by: event.data.set_by.to_owned(),
        set_at: event.timestamp,
    });
    Ok(())
}

#[evento::handler]
async fn on_thresholds_set(
    event: Event<ThresholdsSet>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    launch.thresholds = event
        .data
        .thresholds
        .iter()
        .map(|figure| (figure.name.clone(), figure.value.clone()))
        .collect();
    Ok(())
}

#[evento::handler]
async fn on_checkpoint_reached(
    event: Event<CheckpointReached>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    launch.read(Reached {
        checkpoint: event.data.checkpoint,
        started_at: event.data.started_at,
        reached_at: event.timestamp,
        figures: event
            .data
            .figures
            .iter()
            .map(|figure| (figure.name.clone(), figure.value.clone()))
            .collect(),
        advice: event.data.advice.to_owned(),
        why: event.data.why.to_owned(),
        decision: None,
    });
    Ok(())
}

#[evento::handler]
async fn on_country_checkpoint_reached(
    event: Event<CountryCheckpointReached>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    launch.read(Reached {
        checkpoint: event.data.checkpoint,
        started_at: event.data.started_at,
        reached_at: event.timestamp,
        figures: event
            .data
            .figures
            .iter()
            .map(|figure| (figure.name.clone(), figure.value.clone()))
            .collect(),
        advice: event.data.advice.to_owned(),
        why: event.data.why.to_owned(),
        decision: None,
    });
    Ok(())
}

#[evento::handler]
async fn on_decision_recorded(
    event: Event<DecisionRecorded>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    if let Some(reached) = launch
        .reached
        .iter_mut()
        .find(|reached| reached.checkpoint == event.data.checkpoint)
    {
        reached.decision = Some(Decision {
            decision: event.data.decision.to_owned(),
            note: event.data.note.to_owned(),
            decided_by: event.data.decided_by.to_owned(),
            decided_at: event.timestamp,
        });
    }
    Ok(())
}

/// Where the notice of a checkpoint stands. No stream is no claim yet.
#[evento::projection(id = id, name = "timada-launch/NoticeState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct NoticeState {
    pub id: String,
    /// The country the checkpoint is of, its two letters; empty for the
    /// shop's own.
    pub country: String,
    pub checkpoint: u32,
    /// Unix seconds: no retry is made past it.
    pub expires_at: u64,
    pub sending: Sending,
    /// Unix seconds of the last event.
    pub updated_at: u64,
}

pub fn notice_projection<E: Executor>() -> Projection<E, NoticeState> {
    Projection::new::<Notice>()
        .handler(on_notice_owed())
        .handler(on_notice_owed_in())
        .handler(on_notice_claimed())
        .handler(on_notice_sent())
        .handler(on_notice_undeliverable())
        .handler(on_notice_deferred())
        .handler(on_notice_failed())
        .strict()
}

#[evento::handler]
async fn on_notice_owed(event: Event<Owed>, state: &mut NoticeState) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.checkpoint = event.data.checkpoint;
    state.expires_at = event.data.expires_at;
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_notice_owed_in(event: Event<OwedIn>, state: &mut NoticeState) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.country = event.data.country.to_owned();
    state.checkpoint = event.data.checkpoint;
    state.expires_at = event.data.expires_at;
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_notice_claimed(
    event: Event<MailClaimed>,
    state: &mut NoticeState,
) -> anyhow::Result<()> {
    state.sending = state.sending.claimed(&event.data.by, event.data.until);
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_notice_sent(event: Event<MailSent>, state: &mut NoticeState) -> anyhow::Result<()> {
    state.sending = Sending::Sent;
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_notice_undeliverable(
    event: Event<MailUndeliverable>,
    state: &mut NoticeState,
) -> anyhow::Result<()> {
    state.sending = Sending::Undeliverable {
        reason: event.data.reason.clone(),
    };
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_notice_deferred(
    event: Event<MailDeferred>,
    state: &mut NoticeState,
) -> anyhow::Result<()> {
    state.sending = Sending::Deferred {
        retry_at: event.data.retry_at,
        attempts: event.data.attempts,
        reason: event.data.reason.clone(),
    };
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_notice_failed(event: Event<MailFailed>, state: &mut NoticeState) -> anyhow::Result<()> {
    state.sending = Sending::Failed {
        reason: event.data.reason.clone(),
        attempts: event.data.attempts,
    };
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_step_confirmed(
    event: Event<StepConfirmed>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    launch
        .confirmed
        .retain(|(step, ..)| *step != event.data.step);
    launch.confirmed.push((
        event.data.step.to_owned(),
        event.data.confirmed_by.to_owned(),
        event.timestamp,
    ));
    Ok(())
}

#[evento::handler]
async fn on_step_unconfirmed(
    event: Event<StepUnconfirmed>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch
        .confirmed
        .retain(|(step, ..)| *step != event.data.step);
    Ok(())
}

#[evento::handler]
async fn on_market_check_requested(
    event: Event<MarketCheckRequested>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    launch.market_asked = Some((event.data.requested_by.to_owned(), event.timestamp));
    launch.market_last_asked_ms = Some(event.timestamp * 1000 + u64::from(event.timestamp_subsec));
    Ok(())
}

#[evento::handler]
async fn on_market_failure_told(
    event: Event<MarketFailureTold>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    if let Some(market) = &mut launch.market {
        market.failure_told_at = Some(event.timestamp);
    }
    Ok(())
}

#[evento::handler]
async fn on_market_checked(
    event: Event<MarketChecked>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    let asked_by = launch
        .market_asked
        .take()
        .map(|(by, _)| by)
        .unwrap_or_default();
    // A member's word passed over the check before, not over this one.
    launch
        .confirmed
        .retain(|(step, ..)| step != STEP_COUNTRY_MARKET);
    let failed_before = launch
        .market
        .take()
        .map(|before| {
            before
                .lines
                .into_iter()
                .filter(|(_, holds, _)| !holds)
                .map(|(_, _, found)| found)
                .collect()
        })
        .unwrap_or_default();
    launch.market = Some(MarketCheck {
        checked_at: event.timestamp,
        lines: event
            .data
            .lines
            .iter()
            .map(|line| (line.key.clone(), line.holds, line.found.clone()))
            .collect(),
        asked_by,
        failure_told_at: None,
        failed_before,
    });
    Ok(())
}

#[evento::handler]
async fn on_path_targets_set(
    event: Event<PathTargetsSet>,
    launch: &mut LaunchState,
) -> anyhow::Result<()> {
    launch.id = event.aggregate_id.to_owned();
    launch.path_targets = Some((event.data.products_per_category, event.data.products));
    Ok(())
}

impl<E: Executor> Command<E> {
    /// The shop's launch; `None` before anything was set or read.
    pub async fn load_launch(&self) -> anyhow::Result<Option<LaunchState>> {
        self.load_stream(&launch_id()).await
    }

    /// What the shop holds about opening `country` (two letters, upper
    /// case), on that country's own stream; `None` before a member said
    /// anything of it.
    pub async fn load_country_launch(&self, country: &str) -> anyhow::Result<Option<LaunchState>> {
        self.load_stream(&country_launch_id(country)).await
    }

    /// The thresholds the checkpoints of `country` (two letters, upper
    /// case) are judged on: what the country said for itself, and the
    /// shop's for the rest ([`Thresholds::in_country`]). Two reads.
    pub async fn country_thresholds(&self, country: &str) -> anyhow::Result<Thresholds> {
        let shop = self
            .load_launch()
            .await?
            .as_ref()
            .map(LaunchState::thresholds)
            .unwrap_or_default();
        let theirs = self.load_country_launch(country).await?;
        Ok(shop.in_country(
            theirs
                .iter()
                .flat_map(|launch| &launch.thresholds)
                .map(|(name, value)| (name.as_str(), value.as_str())),
        ))
    }

    async fn load_stream(&self, id: &str) -> anyhow::Result<Option<LaunchState>> {
        launch_projection()
            .load(id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// Loads the launch, lets `decide` say what to write, and writes it;
    /// again when another write came in between. Whether something was
    /// written.
    async fn settle<F>(&self, routing_key: Option<String>, decide: F) -> Result<bool, LaunchError>
    where
        F: Fn(Option<&LaunchState>, &mut evento::WriteBuilder) -> Result<bool, LaunchError>,
    {
        self.settle_on(&launch_id(), routing_key, decide).await
    }

    /// [`settle`](Self::settle), on the stream `id`: the shop's launch or
    /// a country's.
    async fn settle_on<F>(
        &self,
        id: &str,
        routing_key: Option<String>,
        decide: F,
    ) -> Result<bool, LaunchError>
    where
        F: Fn(Option<&LaunchState>, &mut evento::WriteBuilder) -> Result<bool, LaunchError>,
    {
        for _ in 0..WRITE_ATTEMPTS {
            let loaded = self.load_stream(id).await?;
            let mut write = match &loaded {
                Some(launch) => launch.write()?,
                None => {
                    let mut write = evento::append(id);
                    write.original_version(0);
                    write
                }
            };
            if !decide(loaded.as_ref(), &mut write)? {
                return Ok(false);
            }
            write.routing_key_opt(routing_key.clone());
            match write.tenant(&self.tenant).commit(&self.executor).await {
                Ok(_) => return Ok(true),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Sets what the shop is to reach: `monthly_profit_cents` of profit
    /// after ads a month, in `currency`, by `by_day` (`2027-06-30`, after
    /// `now`). The one before stays in the stream; the same again is a
    /// no-op.
    pub async fn set_target(
        &self,
        actor_user_id: &str,
        monthly_profit_cents: u64,
        currency: &str,
        by_day: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        let currency =
            timada_core::normalize_currency(currency).ok_or(LaunchError::InvalidTarget)?;
        if monthly_profit_cents == 0 || monthly_profit_cents > 100_000_000_000 {
            return Err(LaunchError::InvalidTarget);
        }
        let by_day = by_day.trim();
        let day = timada_core::civil::parse_date(by_day)
            .filter(|_| by_day.len() == 10)
            .ok_or(LaunchError::InvalidTargetDay)?;
        if day <= now {
            return Err(LaunchError::InvalidTargetDay);
        }
        self.settle(routing_key, |launch, write| {
            let same = launch.and_then(LaunchState::target).is_some_and(|target| {
                target.monthly_profit_cents == monthly_profit_cents
                    && target.currency == currency
                    && target.by_day == by_day
            });
            if same {
                return Ok(false);
            }
            write.event(&TargetSet {
                monthly_profit_cents,
                currency: currency.clone(),
                by_day: by_day.to_owned(),
                set_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Sets the thresholds the checkpoints are judged on: each of
    /// [`THRESHOLDS`] with its value, the default for one left out. The
    /// same again is a no-op. What was read already stays as it was read.
    pub async fn set_thresholds(
        &self,
        actor_user_id: &str,
        thresholds: Vec<(String, String)>,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        let mut kept = Vec::with_capacity(THRESHOLDS.len());
        for (name, default) in THRESHOLDS {
            let value = thresholds
                .iter()
                .find(|(named, _)| named == name)
                .map_or(default, |(_, value)| value.as_str());
            kept.push((name.to_owned(), normalize_threshold(name, value)?));
        }
        // Together: the bar to go on is never under the bar to stop.
        thresholds_of(
            kept.iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        )?;
        self.settle(routing_key, |launch, write| {
            if launch.is_some_and(|launch| launch.thresholds == kept) {
                return Ok(false);
            }
            write.event(&ThresholdsSet {
                thresholds: kept
                    .iter()
                    .map(|(name, value)| Figure {
                        name: name.clone(),
                        value: value.clone(),
                    })
                    .collect(),
                set_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Sets the thresholds the checkpoints of `country` are judged on
    /// where they are not the shop's: each of [`COUNTRY_THRESHOLDS`] given
    /// with a value, whole. One left out or left empty follows the shop's
    /// again, and all of them do when none is given. Refused when, with
    /// the shop's for the rest, the bar to stop would stand above the bar
    /// to go on. The same again is a no-op. What was read already stays
    /// as it was read.
    pub async fn set_country_thresholds(
        &self,
        actor_user_id: &str,
        country: &str,
        thresholds: Vec<(String, String)>,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        let mut kept = Vec::new();
        for name in COUNTRY_THRESHOLDS {
            let Some(value) = thresholds
                .iter()
                .find(|(named, _)| named == name)
                .map(|(_, value)| value.trim())
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            kept.push((name.to_owned(), normalize_threshold(name, value)?));
        }
        // Together with the shop's, as they stand today. The clicks, the
        // share and the positions hold whatever the shop says.
        let shop = self
            .load_launch()
            .await?
            .as_ref()
            .map(LaunchState::thresholds)
            .unwrap_or_default();
        let said = |name: &str| -> Option<i64> {
            let (_, value) = kept.iter().find(|(named, _)| named == name)?;
            crate::value_object::parse_hundredths(value).map(|value| value as i64)
        };
        if said(crate::D21_STOP).unwrap_or(shop.d21_stop)
            > said(crate::D21_GO).unwrap_or(shop.d21_go)
        {
            return Err(LaunchError::InvalidThreshold);
        }
        self.settle_on(
            &country_launch_id(&country),
            routing_key,
            |launch, write| {
                let held = launch.map_or(&[][..], |launch| launch.thresholds.as_slice());
                if held == kept.as_slice() {
                    return Ok(false);
                }
                write.event(&ThresholdsSet {
                    thresholds: kept
                        .iter()
                        .map(|(name, value)| Figure {
                            name: name.clone(),
                            value: value.clone(),
                        })
                        .collect(),
                    set_by: actor_user_id.to_owned(),
                });
                Ok(true)
            },
        )
        .await?;
        Ok(())
    }

    /// Records the checkpoint `reading` is of, for a campaign that started
    /// at `started_at`: its numbers, and what they say against the shop's
    /// thresholds. Whether it was written: one read already for that start
    /// (by another node) is left as it is.
    pub async fn record_checkpoint(
        &self,
        actor: &str,
        started_at: u64,
        reading: Reading,
        routing_key: Option<String>,
    ) -> Result<bool, LaunchError> {
        let checkpoint = reading.checkpoint();
        self.settle(routing_key, |launch, write| {
            let read = launch.is_some_and(|launch| {
                launch
                    .reached(checkpoint)
                    .is_some_and(|reached| reached.started_at == started_at)
            });
            if read {
                return Ok(false);
            }
            let thresholds = launch.map(LaunchState::thresholds).unwrap_or_default();
            let (advice, why) = judge(&thresholds, &reading);
            write.event(&CheckpointReached {
                checkpoint,
                started_at,
                figures: reading
                    .figures()
                    .into_iter()
                    .map(|(name, value)| Figure { name, value })
                    .collect(),
                advice: advice.to_owned(),
                why,
                reached_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records what the merchant decided at `checkpoint`, and why. Said
    /// again, the last word stands; the same again is a no-op.
    pub async fn record_decision(
        &self,
        actor_user_id: &str,
        checkpoint: u32,
        decision: &str,
        note: &str,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        if !CHECKPOINTS.contains(&checkpoint) {
            return Err(LaunchError::UnknownCheckpoint);
        }
        self.decide_on(
            &launch_id(),
            (actor_user_id, checkpoint, decision, note),
            routing_key,
        )
        .await
    }
}

impl<E: Executor> Command<E> {
    /// Records a decision at a checkpoint read on the stream `id`: the
    /// shop's launch or a country's.
    async fn decide_on(
        &self,
        id: &str,
        (actor_user_id, checkpoint, decision, note): (&str, u32, &str, &str),
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        if !ADVICES.contains(&decision) {
            return Err(LaunchError::InvalidDecision);
        }
        let note = note.trim();
        if note.chars().count() > MAX_NOTE_LEN {
            return Err(LaunchError::NoteTooLong);
        }
        self.settle_on(id, routing_key, |launch, write| {
            let reached = launch
                .and_then(|launch| launch.reached(checkpoint))
                .ok_or(LaunchError::NotReached)?;
            let same = reached
                .decision
                .as_ref()
                .is_some_and(|held| held.decision == decision && held.note == note);
            if same {
                return Ok(false);
            }
            write.event(&DecisionRecorded {
                checkpoint,
                decision: decision.to_owned(),
                note: note.to_owned(),
                decided_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Says, for a member, that the step `step` of the launch path holds
    /// (`holds`), or takes that word back. One of [`CONFIRMED_STEPS`]; the
    /// same again is a no-op.
    pub async fn confirm_step(
        &self,
        actor_user_id: &str,
        step: &str,
        holds: bool,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        if !CONFIRMED_STEPS.contains(&step) {
            return Err(LaunchError::UnknownStep);
        }
        self.settle(routing_key, |launch, write| {
            let held = launch.is_some_and(|launch| launch.confirmed(step).is_some());
            if held == holds {
                return Ok(false);
            }
            if holds {
                write.event(&StepConfirmed {
                    step: step.to_owned(),
                    confirmed_by: actor_user_id.to_owned(),
                });
            } else {
                write.event(&StepUnconfirmed {
                    step: step.to_owned(),
                    unconfirmed_by: actor_user_id.to_owned(),
                });
            }
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Records the checkpoint `reading` is of for `country`, whose own
    /// campaign started at `started_at`: its numbers, and what they say
    /// against the country's thresholds (its own, the shop's where it said
    /// none: [`country_thresholds`](Self::country_thresholds)), on the
    /// country's stream. One of
    /// [`COUNTRY_CHECKPOINTS`]. Whether it was written: one read already
    /// for that start is left as it is.
    pub async fn record_country_checkpoint(
        &self,
        actor: &str,
        country: &str,
        started_at: u64,
        reading: Reading,
        routing_key: Option<String>,
    ) -> Result<bool, LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        let checkpoint = reading.checkpoint();
        if !COUNTRY_CHECKPOINTS.contains(&checkpoint) {
            return Err(LaunchError::UnknownCheckpoint);
        }
        // What the country said for itself, the shop's for the rest.
        let thresholds = self.country_thresholds(&country).await?;
        let (advice, why) = judge(&thresholds, &reading);
        self.settle_on(
            &country_launch_id(&country),
            routing_key,
            |launch, write| {
                let read = launch.is_some_and(|launch| {
                    launch
                        .reached(checkpoint)
                        .is_some_and(|reached| reached.started_at == started_at)
                });
                if read {
                    return Ok(false);
                }
                write.event(&CountryCheckpointReached {
                    country: country.clone(),
                    checkpoint,
                    started_at,
                    figures: reading
                        .figures()
                        .into_iter()
                        .map(|(name, value)| Figure { name, value })
                        .collect(),
                    advice: advice.to_owned(),
                    why: why.clone(),
                    reached_by: actor.to_owned(),
                });
                Ok(true)
            },
        )
        .await
    }

    /// Records what the merchant decided at `checkpoint` of `country`, and
    /// why, as [`record_decision`](Self::record_decision) does for the
    /// shop's own.
    pub async fn record_country_decision(
        &self,
        actor_user_id: &str,
        country: &str,
        checkpoint: u32,
        decision: &str,
        note: &str,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        if !COUNTRY_CHECKPOINTS.contains(&checkpoint) {
            return Err(LaunchError::UnknownCheckpoint);
        }
        self.decide_on(
            &country_launch_id(&country),
            (actor_user_id, checkpoint, decision, note),
            routing_key,
        )
        .await
    }

    /// Asks, for `actor`, for the market of `country` to be checked as a
    /// shopper there finds it. Refused while one asked for less than
    /// [`MARKET_CHECK_PATIENCE_SECS`] before `now` has not been answered;
    /// past that, the one before is taken as lost and asked again.
    pub async fn request_market_check(
        &self,
        actor: &str,
        country: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        self.settle_on(
            &country_launch_id(&country),
            routing_key,
            |launch, write| {
                let running = launch
                    .and_then(|launch| launch.market_asked.as_ref())
                    .is_some_and(|(_, at)| now < at + MARKET_CHECK_PATIENCE_SECS);
                if running {
                    return Err(LaunchError::MarketCheckRunning);
                }
                write.event(&MarketCheckRequested {
                    country: country.clone(),
                    requested_by: actor.to_owned(),
                });
                Ok(true)
            },
        )
        .await?;
        Ok(())
    }

    /// Records what a check of the market of `country` found: `lines`,
    /// each `(name, holds, found)`, kept in the order of
    /// [`MARKET_CHECKS`]. Whether it was written: with no check asked for
    /// (another node answered already), nothing is.
    pub async fn record_market_check(
        &self,
        country: &str,
        lines: Vec<(String, bool, String)>,
        routing_key: Option<String>,
    ) -> Result<bool, LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        let lines: Vec<MarketLine> = MARKET_CHECKS
            .iter()
            .filter_map(|key| lines.iter().find(|(named, ..)| named == key))
            .map(|(key, holds, found)| MarketLine {
                key: key.clone(),
                holds: *holds,
                found: cut(found, MAX_MARKET_FOUND_LEN),
            })
            .collect();
        self.settle_on(
            &country_launch_id(&country),
            routing_key,
            |launch, write| {
                if launch.is_none_or(|launch| launch.market_asked.is_none()) {
                    return Ok(false);
                }
                write.event(&MarketChecked {
                    country: country.clone(),
                    lines: lines.clone(),
                });
                Ok(true)
            },
        )
        .await
    }

    /// Says, for a member, that the step `step` of the path of `country`
    /// holds (`holds`), or takes that word back. One of
    /// [`CONFIRMED_COUNTRY_STEPS`]; the same again is a no-op. The word is
    /// kept on the country's own stream: what holds in one country says
    /// nothing of the next. The word on [`STEP_COUNTRY_MARKET`] passes
    /// over the last check of the market: it is taken only of one that
    /// failed and is not being made again, and the next check drops it.
    pub async fn confirm_country_step(
        &self,
        actor_user_id: &str,
        country: &str,
        step: &str,
        holds: bool,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        let country = normalize_country(country).ok_or(LaunchError::InvalidCountry)?;
        if !CONFIRMED_COUNTRY_STEPS.contains(&step) {
            return Err(LaunchError::UnknownStep);
        }
        self.settle_on(
            &country_launch_id(&country),
            routing_key,
            |launch, write| {
                let held = launch.is_some_and(|launch| launch.confirmed(step).is_some());
                if held == holds {
                    return Ok(false);
                }
                if holds && step == STEP_COUNTRY_MARKET {
                    let failed = launch.is_some_and(|launch| {
                        launch.market_asked.is_none()
                            && launch
                                .market
                                .as_ref()
                                .is_some_and(|market| !market.passed())
                    });
                    if !failed {
                        return Err(LaunchError::NoFailedMarketCheck);
                    }
                }
                if holds {
                    write.event(&StepConfirmed {
                        step: step.to_owned(),
                        confirmed_by: actor_user_id.to_owned(),
                    });
                } else {
                    write.event(&StepUnconfirmed {
                        step: step.to_owned(),
                        unconfirmed_by: actor_user_id.to_owned(),
                    });
                }
                Ok(true)
            },
        )
        .await?;
        Ok(())
    }

    /// Sets what the launch path holds the catalog to: `per_category`
    /// products in every category at the bottom of the tree, `products` in
    /// the shop. The same again is a no-op.
    pub async fn set_path_targets(
        &self,
        actor_user_id: &str,
        per_category: u32,
        products: u32,
        routing_key: Option<String>,
    ) -> Result<(), LaunchError> {
        let sane = |n: u32| (1..=100_000).contains(&n);
        if !sane(per_category) || !sane(products) {
            return Err(LaunchError::InvalidPathTarget);
        }
        self.settle(routing_key, |launch, write| {
            if launch.is_some_and(|launch| launch.path_targets() == (per_category, products)) {
                return Ok(false);
            }
            write.event(&PathTargetsSet {
                products_per_category: per_category,
                products,
                set_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }
}
