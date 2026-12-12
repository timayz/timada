//! Queries over `research_domains` and `research_checks`, for a study's
//! page: who holds the first results of its main keywords, site by site and
//! keyword by keyword.

use std::collections::HashMap;

use timada_core::db::{Db, FromRow};

use crate::score::Tier;
use crate::value_object::{MAX_CHECKED_KEYWORDS, MAX_RESULTS};

/// One row of `research_domains`: a site found in the first results of a
/// study's main keywords.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct DomainRow {
    pub domain: String,
    /// For how many of the main keywords it was found.
    pub keywords: i64,
    /// Its best place among them, from 1.
    pub best: i64,
    /// Its place for each of those keywords, the best first: `1, 3, 3`.
    pub positions: String,
}

/// The statement of [`main_keywords`].
pub(super) const MAIN_KEYWORDS: &str =
    "SELECT keyword FROM research_keywords INDEXED BY research_keywords_outcome
     WHERE study_id = ?1 AND outcome = ?2 ORDER BY sort_volume DESC, id DESC LIMIT ?3";

/// The main keywords of a study whose first results are looked at: the
/// most searched, [`MAX_CHECKED_KEYWORDS`] at most.
pub async fn main_keywords(db: &Db, study_id: &str) -> anyhow::Result<Vec<String>> {
    let rows: Vec<(String,)> = db
        .fetch_all(
            MAIN_KEYWORDS,
            (study_id, Tier::Main.as_str(), MAX_CHECKED_KEYWORDS as i64),
        )
        .await?;
    Ok(rows.into_iter().map(|(keyword,)| keyword).collect())
}

/// The statement of [`domains_of_study`].
pub(super) const DOMAINS: &str = "SELECT domain, keywords, best, positions
     FROM research_domains INDEXED BY research_domains_listed
     WHERE study_id = ?1 ORDER BY keywords DESC, best ASC, domain ASC LIMIT ?2";

/// The sites found in the first results of a study's main keywords: first
/// the ones found for the most keywords, then the best placed. Every one of
/// them: the keywords looked at and the results kept of each bound the
/// list.
pub async fn domains_of_study(db: &Db, study_id: &str) -> anyhow::Result<Vec<DomainRow>> {
    db.fetch_all(
        DOMAINS,
        (study_id, (MAX_CHECKED_KEYWORDS * MAX_RESULTS) as i64),
    )
    .await
}

/// The sites of one search as `research_checks` holds them (one line each,
/// `position domain`), in order: a site with two results counts once, at
/// its best place.
pub(super) fn places(results: &str) -> Vec<(u8, &str)> {
    let mut places: Vec<(u8, &str)> = Vec::new();
    for line in results.lines() {
        let Some((position, domain)) = line.split_once(' ') else {
            continue;
        };
        let Ok(position) = position.parse::<u8>() else {
            continue;
        };
        match places.iter_mut().find(|(_, held)| *held == domain) {
            Some(held) => held.0 = held.0.min(position),
            None => places.push((position, domain)),
        }
    }
    places.sort_unstable();
    places
}

/// A site in the first results of one keyword.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// Its best place for the keyword, from 1.
    pub position: u8,
    pub domain: String,
}

/// The first results of one main keyword of a study.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeywordResults {
    pub keyword: String,
    /// The sites of its last search in order, each once; `None` until it
    /// was searched.
    pub sites: Option<Vec<Place>>,
}

/// The first results of each main keyword of a study, the most searched
/// keyword first: the same keywords and the same results `research_domains`
/// is worked out from, so the two say the same once the read model is
/// current.
pub async fn results_of_study(db: &Db, study_id: &str) -> anyhow::Result<Vec<KeywordResults>> {
    let mains = main_keywords(db, study_id).await?;
    let mut checks: HashMap<String, String> = db
        .fetch_all::<(String, String)>(super::read_model::CHECKS, (study_id,))
        .await?
        .into_iter()
        .collect();
    Ok(mains
        .into_iter()
        .map(|keyword| {
            let sites = checks.remove(&keyword).map(|results| {
                places(&results)
                    .into_iter()
                    .map(|(position, domain)| Place {
                        position,
                        domain: domain.to_owned(),
                    })
                    .collect()
            });
            KeywordResults { keyword, sites }
        })
        .collect())
}

/// The main keywords each site was found for, each with the site's place,
/// in the order of `results`: the most searched keyword first.
pub fn keywords_by_site(results: &[KeywordResults]) -> HashMap<&str, Vec<(&str, u8)>> {
    let mut by_site: HashMap<&str, Vec<(&str, u8)>> = HashMap::new();
    for keyword in results {
        for place in keyword.sites.iter().flatten() {
            by_site
                .entry(place.domain.as_str())
                .or_default()
                .push((keyword.keyword.as_str(), place.position));
        }
    }
    by_site
}
