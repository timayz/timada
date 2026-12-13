//! The tools about a niche study of the key's user: reading one whole,
//! fetching the keywords of its seeds, and suggesting the checks its owner
//! makes by hand.
//!
//! A study belongs to a user and to no shop, so these take no shop. A
//! fetch costs money: the key must be one its user let spend, and the call
//! is counted against that user's cap of the day and the platform's, by the
//! same code that fetches for the study's page ([`crate::research`]). What
//! an agent suggests for the hand checks waits on the study itself, where
//! its owner takes it or dismisses it.

use serde_json::{Value, json};
use timada_core::page::PageFrom;
use timada_research::{
    CreateStudy, DropReason, FetchStatus, Holder, KeywordRecord, NarrowStudy, ResearchError,
    StudyState, SuggestChecks, Test, TestState, Thresholds, Tier, VARIANT, competition,
    domains_of_study, holder, judge, keywords_by_site, keywords_of_outcome, main_keywords,
    outcome_counts, results_of_study, studies_narrowed_from, study_row,
};

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::research::{fetch_seed, format_usd};

/// How many keywords of a kind `get_study` lists.
const LISTED: i64 = 100;
/// How many of the keywords a reason dropped it names.
const DROPPED_NAMED: i64 = 20;
/// How many of the studies narrowed from it it names.
const NARROWED_NAMED: i64 = 50;
/// How many seeds one call fetches: each is a paid call.
pub const MAX_FETCHED_SEEDS: usize = 5;
/// How long, and how often, a call waits for a fetch another node took on.
const WAIT: std::time::Duration = std::time::Duration::from_millis(500);
const WAITS: usize = 40;

/// The research of the platform.
fn studies(caller: &Caller<'_>) -> timada_research::Command<crate::cluster::Executor> {
    timada_research::Command(caller.store.clone())
}

/// What a refusal of the research is to the agent: its words, or a fault.
fn refused(err: ResearchError) -> Refused {
    if err.is_user_facing() {
        Refused::Tool(format!("Not done: {err}."))
    } else {
        Refused::Fault(err.into())
    }
}

/// The study `study_id` when the key's user owns it.
async fn owned(caller: &Caller<'_>, study_id: &str) -> Result<StudyState, Refused> {
    studies(caller)
        .load_study(study_id)
        .await?
        .filter(|study| !study.deleted && study.is_owner(caller.user_id))
        .ok_or_else(|| {
            Refused::Tool("No such study of the key's user. list_studies names them.".to_owned())
        })
}

/// The texts of a list argument.
fn texts(arguments: &Value, name: &str) -> Result<Vec<String>, Refused> {
    match &arguments[name] {
        Value::Null => Ok(Vec::new()),
        Value::Array(list) => {
            list.iter()
                .map(|entry| {
                    entry.as_str().map(str::to_owned).ok_or_else(|| {
                        Refused::Arguments(format!("« {name} » is a list of texts."))
                    })
                })
                .collect()
        }
        _ => Err(Refused::Arguments(format!(
            "« {name} » is a list of texts."
        ))),
    }
}

fn keyword(row: &KeywordRecord) -> Value {
    json!({
        "keyword": row.keyword,
        "searches_a_month": row.volume,
        "cost_per_click_usd": row.cpc_usd_cents.map(|cents| cents as f64 / 100.0),
        "difficulty": row.difficulty,
        "intent": row.intent,
        "seed": row.seed,
    })
}

/// What a test not checked yet waits for.
fn waits_for(test: Test) -> &'static str {
    match test {
        Test::MainKeywords | Test::LongTail => {
            "No keyword was fetched yet: fetch_keywords fetches a seed's."
        }
        Test::Margin => "The sale's price and what the supplier charges are not said.",
        Test::PricePerClick => {
            "It needs the sale's price and cost, and kept keywords with a cost per click."
        }
        Test::SupplierProducts => {
            "How many good products the supplier has was not entered: propose_study_checks may suggest a count."
        }
        Test::NoSpecialist => {
            "The first results of every main keyword must be searched (on the study's page) and each site found for several marked a specialist or a generalist: propose_study_checks may suggest the marks."
        }
    }
}

/// One study whole: its seeds, what its keywords came to, the kept and the
/// dropped, its score and what the score still waits for.
pub async fn get(caller: &Caller<'_>, arguments: &Value) -> Result<Value, Refused> {
    let study = owned(caller, needed(arguments, "study_id")?).await?;
    // The seeds are the stream's and the score is the read model's, a
    // moment behind: asked right after a fetch, on this node or another,
    // it would say « fetched » beside no keyword scored (#843).
    caller.read_models_shown().await;
    let db = caller.db;
    let row = study_row(db, &study.id).await?;
    let tally = row.as_ref().map(|row| row.tally()).unwrap_or_default();
    let mains = main_keywords(db, &study.id).await?;
    let found = domains_of_study(db, &study.id).await?;
    let results = results_of_study(db, &study.id).await?;
    let by_site = keywords_by_site(&results);
    let marks = studies(caller).load_marks(caller.user_id).await?;
    let marked = |domain: &str| {
        marks.specialist(domain).map(|specialist| {
            if specialist {
                "specialist"
            } else {
                "generalist"
            }
        })
    };
    // Who holds each main keyword searched, in the order of `results`.
    let holders: Vec<Option<Holder>> = results
        .iter()
        .map(|keyword| {
            keyword
                .sites
                .as_ref()
                .map(|sites| holder(sites.iter().map(|site| marks.specialist(&site.domain))))
        })
        .collect();
    let (searched, owed) = row.as_ref().map_or((0, mains.len() as i64), |row| {
        (row.searched_count, row.owed_count)
    });
    let stands = competition(
        searched as u32,
        owed as u32,
        found
            .iter()
            .map(|site| (site.keywords as u32, marks.specialist(&site.domain))),
    );
    let thresholds = Thresholds::default();
    let judgement = judge(&tally, stands.state, &study.inputs, &thresholds);
    let tests: Vec<Value> = Test::ALL
        .into_iter()
        .map(|test| {
            let state = judgement.test(test);
            json!({
                "test": test.as_str(),
                "state": state.as_str(),
                "waits_for": (state == TestState::NotChecked).then(|| waits_for(test)),
            })
        })
        .collect();
    let mut kept = serde_json::Map::new();
    for tier in [Tier::Main, Tier::LongTail] {
        let page =
            keywords_of_outcome(db, &study.id, tier.as_str(), PageFrom::First, LISTED).await?;
        kept.insert(
            tier.as_str().to_owned(),
            json!({
                "keywords": page.rows.iter().map(keyword).collect::<Vec<_>>(),
                "more": page.older.is_some(),
            }),
        );
    }
    let counts = outcome_counts(db, &study.id).await?;
    let count_of = |outcome: &str| {
        counts
            .iter()
            .find(|(named, _)| named == outcome)
            .map_or(0, |(_, count)| *count)
    };
    let mut dropped = Vec::new();
    for reason in DropReason::ALL
        .map(DropReason::as_str)
        .into_iter()
        .chain([VARIANT])
    {
        let count = count_of(reason);
        if count == 0 {
            continue;
        }
        let page =
            keywords_of_outcome(db, &study.id, reason, PageFrom::First, DROPPED_NAMED).await?;
        dropped.push(json!({
            "why": reason,
            "count": count,
            "most_searched": page.rows.iter().map(|row| row.keyword.as_str()).collect::<Vec<_>>(),
        }));
    }
    let said = &study.inputs;
    let amount = |cents: Option<u64>| cents.map(timada_core::format_amount);
    // The study it was narrowed from, by its name while it exists, and the
    // studies narrowed from it, each with its own verdict.
    let narrowed_from = match &study.narrowed_from {
        Some(parent) => {
            let name = study_row(db, parent)
                .await?
                .filter(|row| row.owner_id == caller.user_id)
                .map(|row| row.name);
            Some(json!({ "id": parent, "name": name }))
        }
        None => None,
    };
    let narrowed = studies_narrowed_from(db, &study.id, NARROWED_NAMED).await?;
    Ok(json!({
        "id": study.id,
        "name": study.name,
        "country": study.country,
        "language": study.language,
        "narrowed_from": narrowed_from,
        "narrowed": narrowed.iter().map(|row| json!({
            "id": row.id,
            "name": row.name,
            "verdict": row.verdict,
        })).collect::<Vec<_>>(),
        "seeds": study.seeds.iter().map(|seed| json!({
            "seed": seed.seed,
            "status": seed.status.as_str(),
            "keywords": seed.keywords,
            "fetched_at": seed.fetched_at,
            "error": seed.last_error,
        })).collect::<Vec<_>>(),
        "cost_usd": study.cost_usd_micros as f64 / 1_000_000.0,
        "verdict": judgement.verdict.as_str(),
        "tests": tests,
        "keywords": {
            "scored": tally.keywords,
            "main": tally.main,
            "long_tail": tally.long_tail,
            "searches_a_month_kept": tally.kept_volume,
        },
        "sale": {
            "currency": said.sale.currency,
            "price": amount(said.sale.price_cents),
            "supplier_cost": amount(said.sale.cost_cents),
            "break_even_return_on_ad_spend": row
                .as_ref()
                .and_then(|row| row.break_even_roas)
                .map(|even| even as f64 / 100.0),
        },
        "brands_dropped": said.brands,
        "words_excluded": said.excluded_words,
        "products_at_the_supplier": said.supplier_products,
        "kept": kept,
        "dropped": dropped,
        "first_results": {
            "main_keywords_searched": searched,
            "still_to_search": owed,
            "sites": found.iter().map(|site| json!({
                "domain": site.domain,
                "main_keywords": site.keywords,
                "best_place": site.best,
                "marked": marked(&site.domain),
                "found_for": by_site.get(site.domain.as_str()).map(|keywords| {
                    keywords.iter().map(|(keyword, place)| json!({
                        "keyword": keyword,
                        "place": place,
                    })).collect::<Vec<_>>()
                }),
            })).collect::<Vec<_>>(),
            // The other way round: who holds each main keyword. One whose
            // results hold no specialist is where a narrower niche could
            // start from.
            "by_keyword": results.iter().zip(&holders).map(|(keyword, holder)| json!({
                "keyword": keyword.keyword,
                "holder": holder.map_or("not_searched", Holder::as_str),
                "sites": keyword.sites.as_ref().map(|sites| {
                    sites.iter().map(|site| json!({
                        "place": site.position,
                        "domain": site.domain,
                        "marked": marked(&site.domain),
                    })).collect::<Vec<_>>()
                }),
            })).collect::<Vec<_>>(),
            "without_specialist": results.iter().zip(&holders)
                .filter(|(_, holder)| **holder == Some(Holder::NoSpecialist))
                .map(|(keyword, _)| keyword.keyword.as_str())
                .collect::<Vec<_>>(),
            "to_narrow": "fetch_keywords with « narrowed_from » set to this study's id and keywords of « without_specialist » as its seeds starts a narrower study: same country and language, this study's sale to start from, and a link back here. The first results of its main keywords are searched again there: a search is not shared between studies.",
        },
        // What an agent suggested that the owner has not answered.
        "suggested": study.suggested.as_ref().map(|suggested| json!({
            "by": suggested.source,
            "brands": suggested.brands,
            "products_at_the_supplier": suggested.supplier_products,
            "sites": suggested.sites.iter().map(|site| json!({
                "domain": site.domain,
                "specialist": site.specialist,
            })).collect::<Vec<_>>(),
        })),
    }))
}

/// Fetches the keywords of seeds for a study of the key's user: an
/// existing one (`study_id`), or one started here, on its own or narrowed
/// from another of theirs (`narrowed_from`). Each seed is a paid call, made
/// now, within the user's cap of the day and the platform's.
pub async fn fetch(caller: &Caller<'_>, arguments: &Value) -> Result<Value, Refused> {
    caller.may_spend()?;
    let Some(keywords) = caller.deps.keywords.filter(|keywords| keywords.enabled()) else {
        return Err(Refused::Tool(
            "Keyword research is not set up on this platform.".to_owned(),
        ));
    };
    let Some(spending) = caller.deps.research else {
        return Err(Refused::Tool(
            "Keyword research is not set up on this platform.".to_owned(),
        ));
    };
    let seeds = texts(arguments, "seeds")?;
    if seeds.is_empty() || seeds.len() > MAX_FETCHED_SEEDS {
        return Err(Refused::Arguments(format!(
            "Give « seeds »: one to {MAX_FETCHED_SEEDS} seed keywords."
        )));
    }
    let studies = studies(caller);
    let parent = text(arguments, "narrowed_from");
    let study = match text(arguments, "study_id") {
        Some(_) if parent.is_some() => {
            return Err(Refused::Arguments(
                "« narrowed_from » starts a study: leave « study_id » out.".to_owned(),
            ));
        }
        Some(study_id) => {
            let study = owned(caller, study_id).await?;
            for seed in &seeds {
                studies
                    .add_seed(caller.user_id, &study.id, seed)
                    .await
                    .map_err(refused)?;
            }
            study
        }
        None if parent.is_some() => {
            // In the parent's country and language, whatever the call says.
            let parent = owned(caller, parent.unwrap_or_default()).await?;
            studies
                .narrow_study(
                    caller.user_id,
                    &parent.id,
                    NarrowStudy {
                        name: needed(arguments, "name")?.to_owned(),
                        seeds: seeds.clone(),
                    },
                )
                .await
                .map_err(refused)?
        }
        None => studies
            .create_study(
                caller.user_id,
                CreateStudy {
                    name: needed(arguments, "name")?.to_owned(),
                    seeds: seeds.clone(),
                    country: needed(arguments, "country")?.to_owned(),
                    language: needed(arguments, "language")?.to_owned(),
                },
            )
            .await
            .map_err(refused)?,
    };
    let before = study.cost_usd_micros;
    let mut asked = Vec::new();
    for seed in &seeds {
        let seed = timada_research::normalize_seed(seed).map_err(refused)?;
        match studies
            .request_fetch(caller.user_id, &study.id, Some(&seed))
            .await
        {
            Ok(_) => {}
            // Asked for a moment ago: its fetch is on its way.
            Err(ResearchError::Fetching) => {}
            Err(err) => return Err(refused(err)),
        }
        // The fetch itself, as the saga would make it: whichever takes it
        // on first makes the call, and the study says what came of it.
        fetch_seed(
            keywords,
            caller.store,
            caller.db,
            spending,
            &study.id,
            &seed,
            caller.user_id,
            caller.now,
        )
        .await?;
        asked.push(seed);
    }
    // A node that took a fetch on before this call did is waited for: a
    // fetch takes a few seconds.
    let mut study = owned(caller, &study.id).await?;
    for _ in 0..WAITS {
        let on_its_way = asked
            .iter()
            .filter_map(|seed| study.seed(seed))
            .any(|seed| matches!(seed.status, FetchStatus::Requested | FetchStatus::Fetching));
        if !on_its_way {
            break;
        }
        tokio::time::sleep(WAIT).await;
        study = owned(caller, &study.id).await?;
    }
    let cost = study.cost_usd_micros.saturating_sub(before);
    caller.spend(cost);
    let outcomes: Vec<Value> = asked
        .iter()
        .filter_map(|seed| study.seed(seed))
        .map(|seed| {
            json!({
                "seed": seed.seed,
                "status": match seed.status {
                    // Another node took it on: its rows come in a moment.
                    FetchStatus::Requested | FetchStatus::Fetching => "on its way",
                    status => status.as_str(),
                },
                "keywords": seed.keywords,
                "error": seed.last_error,
            })
        })
        .collect();
    // Every seed turned away by a cap: said as a refusal, the cap named.
    let failures: Vec<&str> = asked
        .iter()
        .filter_map(|seed| study.seed(seed))
        .filter(|seed| seed.status == FetchStatus::Failed)
        .filter_map(|seed| seed.last_error.as_deref())
        .collect();
    if !asked.is_empty() && failures.len() == asked.len() {
        return Err(Refused::Tool(format!(
            "Not fetched (study {}): {}",
            study.id, failures[0]
        )));
    }
    Ok(json!({
        "study_id": study.id,
        "seeds": outcomes,
        "cost": format_usd(cost),
        "cost_usd": cost as f64 / 1_000_000.0,
        "note": "The keywords are scored a moment after they are fetched: get_study reads the study whole. A seed fetched not long ago for the same country and language is answered from then, at no cost.",
    }))
}

/// Suggests the hand checks of a study to its owner: brands to drop, how
/// many products the supplier has, who holds the first results.
pub async fn suggest_checks(caller: &Caller<'_>, arguments: &Value) -> Result<Value, Refused> {
    let study = owned(caller, needed(arguments, "study_id")?).await?;
    let supplier_products = match &arguments["products_at_the_supplier"] {
        Value::Null => None,
        Value::Number(count) => Some(
            count
                .as_u64()
                .and_then(|count| u32::try_from(count).ok())
                .ok_or_else(|| {
                    Refused::Arguments("« products_at_the_supplier » is a whole number.".to_owned())
                })?,
        ),
        _ => {
            return Err(Refused::Arguments(
                "« products_at_the_supplier » is a whole number.".to_owned(),
            ));
        }
    };
    let mut sites: Vec<(String, bool)> = Vec::new();
    for (name, specialist) in [("specialists", true), ("generalists", false)] {
        for domain in texts(arguments, name)? {
            sites.push((domain, specialist));
        }
    }
    studies(caller)
        .suggest_checks(
            caller.user_id,
            &study.id,
            SuggestChecks {
                brands: texts(arguments, "brands")?,
                supplier_products,
                sites,
                reason: needed(arguments, "reason")?.to_owned(),
                source: caller.source(),
            },
        )
        .await
        .map_err(refused)?;
    Ok(json!({
        "study_id": study.id,
        "status": "waiting",
        "waits_at": format!("/research/{}", study.id),
        "note": "Suggested. A study belongs to its user and to no shop, so this waits on the study's own page, under Research: nothing of it counts until its owner takes it there. A new suggestion replaces one that still waits.",
    }))
}
