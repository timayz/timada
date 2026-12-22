//! The countries of one niche, side by side (#961): the studies made from
//! one another for other countries, each with what its keywords come to,
//! what one sale leaves at that country's costs, who holds its first
//! results, and its seeds beside the seeds they stand for.
//!
//! Everything is read: the rows and the keywords from this node's read
//! model, a moment behind, and what the owner said of each study (its sale,
//! which seed stands for which) from the study's own stream. A niche is a
//! handful of countries, so each study is loaded: [`MAX_COUNTRIES`] at the
//! most.

use std::collections::HashMap;

use timada_core::page::PageFrom;
use timada_research::{
    CPC_CURRENCY, Command, Judgement, KeywordFigures, StudyRow, StudyState, TestState, Thresholds,
    Tier, domains_of_study, judge, keyword_figures, keywords_of_outcome, studies_of_family,
};

use crate::cluster::Executor;
use crate::db::Db;

/// How many countries of a niche are read side by side.
pub const MAX_COUNTRIES: i64 = 12;

/// How many of the sites that hold a country's first results are named.
pub const HOLDERS_NAMED: usize = 3;

/// How many main keywords a country's difficulty is averaged over: the
/// most searched.
const MAIN_READ: i64 = 50;

/// One seed of a country's study.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedReading {
    pub seed: String,
    /// The seed of the niche's first study it stands for, through every
    /// study in between; `None` for a seed the country has of its own.
    pub stands_for: Option<String>,
    /// Its own row among the study's keywords; `None` until it is fetched,
    /// or when the source gave no row for the seed itself.
    pub figures: Option<KeywordFigures>,
}

/// A site that holds first results in a country.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderReading {
    pub domain: String,
    /// For how many main keywords it was found.
    pub keywords: i64,
    /// A specialist shop, a generalist, or not marked yet.
    pub specialist: Option<bool>,
}

/// One country of a niche.
#[derive(Debug, Clone)]
pub struct CountryReading {
    /// The study's row, as it was last scored.
    pub row: StudyRow,
    /// Its tests and its sale, judged from the row and from what the owner
    /// said of it.
    pub judgement: Judgement,
    /// The currency of its sale; empty until the owner said one.
    pub currency: String,
    /// What its costs per click are in: the sale's currency once
    /// converted, US dollars otherwise.
    pub click_currency: String,
    /// The difficulty of its main keywords, averaged over the ones that
    /// came with one; `None` when none did.
    pub main_difficulty: Option<u8>,
    /// The sites found for the most main keywords, the first first.
    pub holders: Vec<HolderReading>,
    /// In the order the study holds them.
    pub seeds: Vec<SeedReading>,
}

/// The seed of the niche's first study that `seed` of `study` stands for,
/// followed from study to study; `None` when one of them has it of its
/// own. A study whose source is gone answers with that source's seed: the
/// countries made from it still line up.
fn root_seed(
    study: &StudyState,
    seed: &str,
    states: &HashMap<String, StudyState>,
) -> Option<String> {
    let mut study = study;
    let mut seed = seed.to_owned();
    // A chain is as long as the niche has countries.
    for _ in 0..=MAX_COUNTRIES {
        let Some(made) = &study.country_of else {
            return Some(seed);
        };
        seed = made.stands_for(&seed)?.to_owned();
        match states.get(&made.source) {
            Some(source) => study = source,
            None => return Some(seed),
        }
    }
    None
}

/// The countries of the niche first studied in `origin`, for their owner
/// `user_id`: the first study, then the others, the oldest first. Empty
/// when none is left.
pub async fn read_countries(
    store: &Executor,
    db: &Db,
    user_id: &str,
    origin: &str,
) -> anyhow::Result<Vec<CountryReading>> {
    let rows: Vec<StudyRow> = studies_of_family(db, origin, MAX_COUNTRIES)
        .await?
        .into_iter()
        .filter(|row| row.owner_id == user_id)
        .collect();
    let studies = Command(store.clone());
    let mut states: HashMap<String, StudyState> = HashMap::with_capacity(rows.len());
    for row in &rows {
        if let Some(state) = studies.load_study(&row.id).await? {
            states.insert(row.id.clone(), state);
        }
    }
    let marks = studies.load_marks(user_id).await?;
    let thresholds = Thresholds::default();
    let mut countries = Vec::with_capacity(rows.len());
    for row in rows {
        // Deleted since the row was written: gone.
        let Some(state) = states.get(&row.id) else {
            continue;
        };
        let judgement = judge(
            &row.tally(),
            TestState::parse(&row.competition),
            &state.inputs,
            &thresholds,
        );
        let currency = state.inputs.sale.currency.clone();
        let click_currency = if judgement.cpc_converted && !currency.is_empty() {
            currency.clone()
        } else {
            CPC_CURRENCY.to_owned()
        };
        let mains =
            keywords_of_outcome(db, &row.id, Tier::Main.as_str(), PageFrom::First, MAIN_READ)
                .await?;
        let difficulties: Vec<i64> = mains.rows.iter().filter_map(|row| row.difficulty).collect();
        let main_difficulty = (!difficulties.is_empty()).then(|| {
            let mean = difficulties.iter().sum::<i64>() as f64 / difficulties.len() as f64;
            mean.round().clamp(0.0, 100.0) as u8
        });
        let holders = domains_of_study(db, &row.id)
            .await?
            .into_iter()
            .take(HOLDERS_NAMED)
            .map(|site| HolderReading {
                specialist: marks.specialist(&site.domain),
                domain: site.domain,
                keywords: site.keywords,
            })
            .collect();
        let own: Vec<String> = state.seeds.iter().map(|seed| seed.seed.clone()).collect();
        let mut figures = keyword_figures(db, &row.id, &own).await?;
        let seeds = own
            .into_iter()
            .map(|seed| SeedReading {
                stands_for: root_seed(state, &seed, &states),
                figures: figures.remove(&seed),
                seed,
            })
            .collect();
        countries.push(CountryReading {
            row,
            judgement,
            currency,
            click_currency,
            main_difficulty,
            holders,
            seeds,
        });
    }
    Ok(countries)
}

/// The seeds of a niche, one line each: the seed of its first study, or one
/// a country has of its own, with for each country (in `countries`' order)
/// the seed that stands for it there.
pub fn seed_lines(countries: &[CountryReading]) -> Vec<(String, Vec<Option<&SeedReading>>)> {
    let mut lines: Vec<(String, Vec<Option<&SeedReading>>)> = Vec::new();
    // The seeds that stand for one of the first study's, in the order the
    // countries hold them: the first study's own come first.
    for (at, country) in countries.iter().enumerate() {
        for seed in &country.seeds {
            let Some(root) = &seed.stands_for else {
                continue;
            };
            let line = match lines.iter().position(|(key, _)| key == root) {
                Some(line) => line,
                None => {
                    lines.push((root.clone(), vec![None; countries.len()]));
                    lines.len() - 1
                }
            };
            if lines[line].1[at].is_none() {
                lines[line].1[at] = Some(seed);
            }
        }
    }
    // Then what each country has of its own.
    for (at, country) in countries.iter().enumerate() {
        for seed in country
            .seeds
            .iter()
            .filter(|seed| seed.stands_for.is_none())
        {
            let mut cells = vec![None; countries.len()];
            cells[at] = Some(seed);
            lines.push((String::new(), cells));
        }
    }
    lines
}
