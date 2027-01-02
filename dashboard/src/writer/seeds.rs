//! What another country searches for the seeds of a niche study, drafted
//! by the writer (#1208).
//!
//! A study made again for another country asks its owner what that
//! country searches, seed by seed: a word-for-word rendering is not what a
//! country types, so nothing was translated, and with twenty seeds in a
//! language the owner does not read the form stayed empty. The writer is
//! asked for the whole list in one paid call, and what it answers is a
//! draft: shown on the form, or given to an agent, for each to be checked.
//! Nothing is fetched from the keyword source on a draft alone, and no
//! study is started: the owner starts it as before.
//!
//! The call is counted in the day's spending on text drafts
//! (`timada-writer`'s `SpendDay`) as the other drafts are: to the shop the
//! study is linked to, or to its owner when it is linked to none, within
//! the cap a shop has, and within the platform's.

use timada_research::StudyState;

use super::drafts::{Paid, paid};
use super::{SeedsAsk, Spending, TextWriter};
use crate::cluster::Executor;

/// Seeds drafted for another country.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drafted {
    /// Each seed of the study with what that country would type for it,
    /// as a seed is written; a seed the writer found nothing for is not
    /// there.
    pub seeds: Vec<(String, String)>,
    /// In millionths of a US dollar.
    pub cost_usd_micros: u64,
}

/// What the day's spending counts the drafts of `study` to: the shop it is
/// linked to, its owner otherwise (a study belongs to its user and may be
/// of no shop yet).
pub fn counted_to(study: &StudyState) -> String {
    match &study.shop {
        Some(shop) => shop.clone(),
        None => format!("user:{}", study.owner),
    }
}

/// Asks the writer what `country` would search, in `language`, for each
/// seed of `study`: one paid call, within the day's caps. `Err` is what
/// the owner reads when the call was not made or gave nothing, with what
/// it cost all the same.
pub async fn draft(
    writer: &dyn TextWriter,
    store: &Executor,
    spending: Spending,
    study: &StudyState,
    (country, language): (&str, &str),
    now: u64,
) -> anyhow::Result<Result<Drafted, (String, u64)>> {
    let ask = SeedsAsk {
        from: (study.country.clone(), study.language.clone()),
        into: (country.to_owned(), language.to_owned()),
        seeds: study.seeds.iter().map(|seed| seed.seed.clone()).collect(),
    };
    if ask.seeds.is_empty() {
        return Ok(Err(("The study has no seed to draft.".to_owned(), 0)));
    }
    let payer = counted_to(study);
    let call = format!("seeds:{}:{country}:{language}", study.id);
    let answered = paid(store, writer, spending, &payer, &call, now, async || {
        let drafted = writer.seeds(&ask).await?;
        let cost = drafted.cost_usd_micros;
        Ok((drafted, cost))
    })
    .await?;
    Ok(match answered {
        Paid::Answered(drafted) => {
            // As a seed is written; one that cannot be a seed is left out.
            let seeds: Vec<(String, String)> = drafted
                .seeds
                .into_iter()
                .filter_map(|(seed, there)| {
                    Some((seed, timada_research::normalize_seed(&there).ok()?))
                })
                .collect();
            if seeds.is_empty() {
                Err((
                    "The writer found nothing that country would search for these seeds."
                        .to_owned(),
                    drafted.cost_usd_micros,
                ))
            } else {
                Ok(Drafted {
                    seeds,
                    cost_usd_micros: drafted.cost_usd_micros,
                })
            }
        }
        // The cap's sentence speaks of a shop: a study linked to none is
        // counted to its owner.
        Paid::Not(reason, cost) if study.shop.is_none() => {
            Err((reason.replacen("The shop's budget", "Your budget", 1), cost))
        }
        Paid::Not(reason, cost) => Err((reason, cost)),
    })
}
