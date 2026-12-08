//! Looking around a keyword without making it a seed: the owner picks one
//! of the keywords a fetch gave and asks what is searched around it. The
//! look is fetched as a seed is (one node takes it on, a fetch made not
//! long ago answers at no cost, the day's caps hold), and its rows are kept
//! apart: the score reads none of them. A look the owner wants in the study
//! is taken as a seed with the rows it already has, at no cost; one they
//! are done with is forgotten.
//!
//! Any keyword may be looked around, whether a fetch gave it or not: the
//! rows are not the write model's to check it against, and the call is
//! inside the owner's cap either way.

use evento::Executor;
use timada_core::unix_now;

use crate::aggregator::{
    KeywordRow, KeywordsReused, LookFailed, LookFetched, LookForgotten, LookRequested, LookReused,
    LookStarted, SeedAdded, Study,
};
use crate::error::ResearchError;
use crate::value_object::{
    FetchStatus, MAX_LOOKS, MAX_REASON_LEN, MAX_SEEDS, MAX_STUDY_EVENTS, normalize_seed,
};

use super::fetch::{Reusable, kept_rows};
use super::{Command, Step};

impl<E: Executor> Command<E> {
    /// The rows the look at `keyword` holds on `study_id`: what its last
    /// fetch gave, or the earlier fetch that answered in its place.
    async fn look_rows(&self, study_id: &str, keyword: &str) -> anyhow::Result<Option<Reusable>> {
        let mut last: Option<(u16, Reusable)> = None;
        let fetches = evento::read::<Study>(study_id)
            .event::<LookFetched>()
            .execute(&self.0)
            .await?;
        for fetch in fetches.iter().rev() {
            let fetched = evento::metadata::Event::<LookFetched>::try_from(fetch)?;
            if fetched.data.keyword == keyword {
                last = Some((
                    fetch.version,
                    Reusable {
                        rows: fetched.data.rows,
                        fetched_at: fetch.timestamp,
                    },
                ));
                break;
            }
        }
        let reuses = evento::read::<Study>(study_id)
            .event::<LookReused>()
            .execute(&self.0)
            .await?;
        for reuse in reuses.iter().rev() {
            let reused = evento::metadata::Event::<LookReused>::try_from(reuse)?;
            if reused.data.keyword != keyword {
                continue;
            }
            if last.as_ref().is_none_or(|(at, _)| reuse.version > *at) {
                last = Some((
                    reuse.version,
                    Reusable {
                        rows: reused.data.rows,
                        fetched_at: reused.data.fetched_at,
                    },
                ));
            }
            break;
        }
        Ok(last.map(|(_, rows)| rows))
    }
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Asks what is searched around `keyword`, apart from the seeds; the
    /// keyword as the look goes by. A look the study already holds is left
    /// as it is, fetched or on its way, unless `again` asks for a new
    /// fetch of it; one whose fetch failed or stalled is asked for again.
    /// A seed of the study is `LookOfSeed`: its keywords are the study's.
    pub async fn request_look(
        &self,
        actor_user_id: &str,
        study_id: &str,
        keyword: &str,
        again: bool,
        routing_key: Option<String>,
    ) -> Result<String, ResearchError> {
        let keyword = normalize_seed(keyword)?;
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            let now = unix_now();
            if study.seed(&keyword).is_some() {
                return Err(ResearchError::LookOfSeed);
            }
            match study.look(&keyword) {
                Some(look) if look.is_fetching(now) => return Ok(Step::Leave(keyword.clone())),
                Some(look) if look.status == FetchStatus::Fetched && !again => {
                    return Ok(Step::Leave(keyword.clone()));
                }
                Some(_) => {}
                None if study.looks.len() >= MAX_LOOKS => {
                    return Err(ResearchError::TooManyLooks);
                }
                None => {}
            }
            // A look writes three events: asked for, taken on, answered.
            if MAX_STUDY_EVENTS.saturating_sub(study.aggregate_version) < 3 {
                return Err(ResearchError::TooManyChanges);
            }
            write.event(&LookRequested {
                keyword: keyword.clone(),
                requested_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(keyword.clone()))
        })
        .await
    }

    /// Takes the fetch of a look on; `false` when another node did first,
    /// or there is nothing to fetch any more (the study or the look is
    /// gone, the fetch is done).
    pub async fn start_look(
        &self,
        actor: &str,
        study_id: &str,
        keyword: &str,
        routing_key: Option<String>,
    ) -> Result<bool, ResearchError> {
        let taken = self
            .settle(study_id, routing_key, |study, write| {
                let requested = study
                    .look(keyword)
                    .is_some_and(|look| look.status == FetchStatus::Requested);
                if !requested {
                    return Ok(Step::Leave(false));
                }
                write.event(&LookStarted {
                    keyword: keyword.to_owned(),
                    started_by: actor.to_owned(),
                });
                Ok(Step::Write(true))
            })
            .await?;
        Ok(taken.unwrap_or(false))
    }

    /// Records what the source gave for the look at `keyword`, which
    /// replaces what an earlier fetch of it gave, and what the call cost;
    /// `false` when the study or the look is gone meanwhile.
    pub async fn record_look(
        &self,
        actor: &str,
        study_id: &str,
        keyword: &str,
        rows: Vec<KeywordRow>,
        cost_usd_micros: u64,
        routing_key: Option<String>,
    ) -> Result<bool, ResearchError> {
        let rows = kept_rows(rows);
        let recorded = self
            .settle(study_id, routing_key, |study, write| {
                if study.look(keyword).is_none() {
                    return Ok(Step::Leave(false));
                }
                write.event(&LookFetched {
                    keyword: keyword.to_owned(),
                    rows: rows.clone(),
                    cost_usd_micros,
                    fetched_by: actor.to_owned(),
                });
                Ok(Step::Write(true))
            })
            .await?;
        Ok(recorded.unwrap_or(false))
    }

    /// Records the rows an earlier fetch of `keyword` gave, on `from_study`
    /// at `fetched_at`, as the look's: nothing was paid. `false` when the
    /// study or the look is gone meanwhile.
    pub async fn record_look_reuse(
        &self,
        actor: &str,
        study_id: &str,
        keyword: &str,
        reused: Reusable,
        from_study: &str,
        routing_key: Option<String>,
    ) -> Result<bool, ResearchError> {
        let rows = kept_rows(reused.rows);
        let recorded = self
            .settle(study_id, routing_key, |study, write| {
                if study.look(keyword).is_none() {
                    return Ok(Step::Leave(false));
                }
                write.event(&LookReused {
                    keyword: keyword.to_owned(),
                    rows: rows.clone(),
                    from_study: from_study.to_owned(),
                    fetched_at: reused.fetched_at,
                    reused_by: actor.to_owned(),
                });
                Ok(Step::Write(true))
            })
            .await?;
        Ok(recorded.unwrap_or(false))
    }

    /// Records why the fetch of a look gave nothing; `false` when no fetch
    /// of it is on its way any more.
    pub async fn record_look_failure(
        &self,
        actor: &str,
        study_id: &str,
        keyword: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<bool, ResearchError> {
        let reason: String = reason.chars().take(MAX_REASON_LEN).collect();
        let recorded = self
            .settle(study_id, routing_key, |study, write| {
                let pending = study.look(keyword).is_some_and(|look| {
                    matches!(look.status, FetchStatus::Requested | FetchStatus::Fetching)
                });
                if !pending {
                    return Ok(Step::Leave(false));
                }
                write.event(&LookFailed {
                    keyword: keyword.to_owned(),
                    reason: reason.clone(),
                    failed_by: actor.to_owned(),
                });
                Ok(Step::Write(true))
            })
            .await?;
        Ok(recorded.unwrap_or(false))
    }

    /// Forgets the look at `keyword`, with its rows; one the study does
    /// not hold is a no-op.
    pub async fn forget_look(
        &self,
        actor_user_id: &str,
        study_id: &str,
        keyword: &str,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        let keyword = normalize_seed(keyword)?;
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            if study.look(&keyword).is_none() {
                return Ok(Step::Leave(()));
            }
            write.event(&LookForgotten {
                keyword: keyword.clone(),
                forgotten_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }

    /// Takes the look at `keyword` into the study as a seed, with the rows
    /// it holds: nothing is fetched, and nothing is paid. The study is
    /// scored again with them, and the look is gone. A look whose rows are
    /// not there yet is `LookNotFetched`.
    pub async fn keep_look(
        &self,
        actor_user_id: &str,
        study_id: &str,
        keyword: &str,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        let keyword = normalize_seed(keyword)?;
        let held = self.look_rows(study_id, &keyword).await?;
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            let look = study.look(&keyword).ok_or(ResearchError::UnknownLook)?;
            let (true, Some(held)) = (look.status == FetchStatus::Fetched, &held) else {
                return Err(ResearchError::LookNotFetched);
            };
            if study.seeds.len() >= MAX_SEEDS {
                return Err(ResearchError::TooManySeeds);
            }
            if MAX_STUDY_EVENTS.saturating_sub(study.aggregate_version) < 3 {
                return Err(ResearchError::TooManyChanges);
            }
            write
                .event(&SeedAdded {
                    seed: keyword.clone(),
                    added_by: actor_user_id.to_owned(),
                })
                .event(&KeywordsReused {
                    seed: keyword.clone(),
                    rows: held.rows.clone(),
                    from_study: study.id.clone(),
                    fetched_at: held.fetched_at,
                    reused_by: actor_user_id.to_owned(),
                })
                .event(&LookForgotten {
                    keyword: keyword.clone(),
                    forgotten_by: actor_user_id.to_owned(),
                });
            Ok(Step::Write(()))
        })
        .await
    }
}
