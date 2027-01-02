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
use crate::keywords::KeywordError;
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

/// What a volume test says where it can neither pass nor fail (#927).
const TOO_SMALL: &str = "The keyword source holds search volumes alone for this country and no keyword reaches 1,000 searches a month: the market is too small for this threshold to judge the niche. It waits for nothing, and the verdict stays incomplete: decide on the other tests.";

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
    // What the keywords came without, so nothing was dropped for it.
    let not_checked: Vec<&str> = [
        tally.difficulty_unchecked().then_some(
            "difficulty: the keyword source has none for this country, so no keyword was dropped as too difficult",
        ),
        tally.intent_unchecked().then_some(
            "intent: the keyword source does not say what the searcher is after for this country, so only keywords holding a question word were dropped as informational",
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    let tests: Vec<Value> = Test::ALL
        .into_iter()
        .map(|test| {
            let state = judgement.test(test);
            json!({
                "test": test.as_str(),
                "state": state.as_str(),
                "waits_for": (state == TestState::NotChecked).then(|| waits_for(test)),
                "too_small": (state == TestState::TooSmall).then_some(TOO_SMALL),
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
    // The study it was made from for another country, while it exists.
    let country_of = match &study.country_of {
        Some(made) => {
            let source = study_row(db, &made.source)
                .await?
                .filter(|row| row.owner_id == caller.user_id);
            Some(json!({
                "id": made.source,
                "name": source.as_ref().map(|row| row.name.as_str()),
                "country": source.as_ref().map(|row| row.country.as_str()),
                "language": source.as_ref().map(|row| row.language.as_str()),
            }))
        }
        None => None,
    };
    // The countries the niche is studied in, side by side, once there are
    // two: each as it was last scored, and seed by seed.
    let read =
        crate::study_countries::read_countries(caller.store, db, caller.user_id, study.origin())
            .await?;
    let countries: Vec<Value> = if read.len() < 2 {
        Vec::new()
    } else {
        read.iter()
            .map(|country| {
                let row = &country.row;
                let sale = country.judgement.sale;
                json!({
                    "study_id": row.id,
                    "name": row.name,
                    "country": row.country,
                    "language": row.language,
                    "verdict": country.judgement.verdict.as_str(),
                    "main": row.main_count,
                    "long_tail": row.long_tail_count,
                    "searches_a_month_kept": row.kept_volume,
                    "cost_per_click": row.avg_cpc_millis.map(|millis| json!({
                        "amount": millis as f64 / 100_000.0,
                        "currency": country.click_currency,
                    })),
                    "difficulty_of_main_keywords": country.main_difficulty,
                    "sale": sale.map(|sale| json!({
                        "currency": country.currency,
                        "leaves": sale.margin.margin_cents() as f64 / 100.0,
                        "break_even_return_on_ad_spend": sale.margin.break_even_roas().map(|even| even as f64 / 100.0),
                        "price_per_click_needed": sale.needed_price_per_click.map(|needed| needed as f64 / 100.0),
                    })),
                    "price_per_click": country.judgement.price_per_click.map(|ratio| ratio as f64 / 100.0),
                    "first_results": {
                        "competition": row.competition,
                        "main_keywords_searched": row.searched_count,
                        "held_by": country.holders.iter().map(|site| json!({
                            "domain": site.domain,
                            "main_keywords": site.keywords,
                            "marked": match site.specialist {
                                Some(true) => "specialist",
                                Some(false) => "generalist",
                                None => "not_marked",
                            },
                        })).collect::<Vec<_>>(),
                    },
                    "seeds": country.seeds.iter().map(|seed| json!({
                        "seed": seed.seed,
                        "stands_for_in_the_first_study": seed.stands_for,
                        "searches_a_month": seed.figures.as_ref().and_then(|figures| figures.volume),
                        "cost_per_click_usd": seed.figures.as_ref().and_then(|figures| figures.cpc_usd_cents).map(|cents| cents as f64 / 100.0),
                        "difficulty": seed.figures.as_ref().and_then(|figures| figures.difficulty),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect()
    };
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
        "shop_id": study.shop,
        "to_link_a_shop": "propose_study_link prepares linking this study to a shop: once a member approves it, the shop goes by it for this study's country and language, beside the studies it has for other countries.",
        "country_of": country_of,
        "countries": countries,
        "to_other_country": "fetch_keywords with « country_of » set to this study's id, a name, a country and a language starts the same study there: give as « seeds » what that country searches for each seed of this one (the word shoppers type there, which is not always the dictionary's), and as « stand_for » the seed of this study each stands for. It takes this study's sale, brands and count of products at the supplier to start from; first results are searched again there. The same call without « seeds » (and without a name) fetches nothing and starts nothing: the writer drafts what that country would search for each seed, for you to check first.",
        "seeds": study.seeds.iter().map(|seed| json!({
            "seed": seed.seed,
            "stands_for": study.country_of.as_ref().and_then(|made| made.stands_for(&seed.seed)),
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
            "most_searched": tally.top_volume,
            "not_checked": not_checked,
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
        // The sale an agent suggested that the owner has not answered.
        "suggested_sale": study.suggested_sale.as_ref().map(|suggested| json!({
            "by": suggested.source,
            "currency": suggested.sale.currency,
            "price": amount(suggested.sale.price_cents),
            "supplier_cost": amount(suggested.sale.cost_cents),
            "reason": suggested.reason,
        })),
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

/// Where a study may be searched: the countries the keyword source has
/// every figure for, each with its languages, and the languages any other
/// country may be asked in.
pub async fn places(caller: &Caller<'_>) -> Result<Value, Refused> {
    let unavailable = |err: KeywordError| Refused::Tool(format!("Not listed: {err}."));
    let Some(source) = caller
        .deps
        .keywords
        .and_then(|keywords| keywords.0.as_ref())
    else {
        return Err(Refused::Tool(
            "Keyword research is not set up on this platform.".to_owned(),
        ));
    };
    let places = source.places().await.map_err(unavailable)?;
    let others = source.other_languages().await.map_err(unavailable)?;
    Ok(json!({
        "every_figure": places.iter().map(|place| json!({
            "country": place.country,
            "name": place.name,
            "languages": place.languages.iter().map(|l| l.code.as_str()).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "other_countries": {
            "languages": others.iter().map(|l| json!({ "language": l.code, "name": l.name })).collect::<Vec<_>>(),
            "note": "Any other country Google has search volumes for, by its two letters (MQ for Martinique), in one of these languages. The keyword source has search volumes and costs per click alone there: get_study names difficulty and intent under « not_checked », and where no keyword reaches 1,000 searches a month the volume tests are « too_small » to judge and the verdict stays incomplete. fetch_keywords says so before it starts a study where the source has nothing.",
        },
    }))
}

/// Refuses a study where the keyword source has nothing: asked before the
/// study is started, the source says for free whether it has anything for
/// the two.
async fn covered(
    keywords: &crate::keywords::Keywords,
    country: &str,
    language: &str,
) -> Result<(), Refused> {
    let Some(source) = &keywords.0 else {
        return Ok(());
    };
    match source.coverage(country, language).await {
        Ok(_) => Ok(()),
        Err(KeywordError::Refused(reason)) => Err(Refused::Tool(format!(
            "No study started: {reason}. list_keyword_places names the countries and languages the keyword source has."
        ))),
        Err(err) => Err(Refused::Tool(format!("No study started: {err}."))),
    }
}

/// What another country would search for the seeds of the study `source`
/// of the key's user, drafted by the writer (#1208): `fetch_keywords`
/// with `country_of`, a country and a language, and no seed. One paid
/// call to the writer for the whole list, counted in the day's spending
/// on text drafts. Nothing is fetched from the keyword source and no
/// study is started: the agent checks the draft and calls again with the
/// seeds.
async fn country_seeds(
    caller: &Caller<'_>,
    keywords: &crate::keywords::Keywords,
    source: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let (Some(writer), Some(spending)) = (
        caller.deps.writers.and_then(|writers| writers.0.as_ref()),
        caller.deps.writing,
    ) else {
        return Err(Refused::Tool(format!(
            "{} Give « seeds »: what that country searches for each seed of the study, in your own words.",
            crate::writer::drafts::NO_WRITER
        )));
    };
    let source = owned(caller, source).await?;
    let country =
        timada_research::normalize_country(needed(arguments, "country")?).map_err(refused)?;
    let language =
        timada_research::normalize_language(needed(arguments, "language")?).map_err(refused)?;
    covered(keywords, &country, &language).await?;
    if language == source.language {
        return Err(Refused::Tool(format!(
            "Nothing to draft: {country} is searched in {language}, the language of this study. Give its own seeds as « seeds », changed where that country says otherwise."
        )));
    }
    let drafted = crate::writer::seeds::draft(
        writer.as_ref(),
        caller.store,
        spending,
        &source,
        (&country, &language),
        caller.now,
    )
    .await?;
    let drafted = match drafted {
        Ok(drafted) => drafted,
        Err((reason, cost)) => {
            caller.spend(cost);
            return Err(Refused::Tool(format!("No seed drafted: {reason}")));
        }
    };
    caller.spend(drafted.cost_usd_micros);
    let not_drafted: Vec<&str> = source
        .seeds
        .iter()
        .map(|seed| seed.seed.as_str())
        .filter(|seed| !drafted.seeds.iter().any(|(from, _)| from == seed))
        .collect();
    Ok(json!({
        "country_of": source.id,
        "country": country,
        "language": language,
        "drafted": drafted
            .seeds
            .iter()
            .map(|(from, there)| json!({ "seed": there, "stands_for": from }))
            .collect::<Vec<_>>(),
        "not_drafted": not_drafted,
        "cost_usd": drafted.cost_usd_micros as f64 / 1_000_000.0,
        "note": "A machine's draft of what a shopper there would type for each seed, which is not always the dictionary's word: check each. Nothing was fetched from the keyword source and no study was started. To start it, call fetch_keywords again with country_of, name, country, language, « seeds » (these, corrected) and « stand_for » (the « stands_for » of each, in the same order).",
    }))
}

/// Fetches the keywords of seeds for a study of the key's user: an
/// existing one (`study_id`), or one started here, on its own, narrowed
/// from another of theirs (`narrowed_from`) or made from another of theirs
/// for another country (`country_of`). Each seed is a paid call, made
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
    let source = text(arguments, "country_of");
    // Made for another country with no seed given: the writer drafts what
    // that country searches, and nothing is fetched (#1208).
    if let (Some(source), true) = (source, seeds.is_empty()) {
        return Box::pin(country_seeds(caller, keywords, source, arguments)).await;
    }
    // A study made for another country takes every seed at once, so each
    // keeps the seed it stands for; the first ones are fetched now.
    let most = if source.is_some() {
        timada_research::MAX_SEEDS
    } else {
        MAX_FETCHED_SEEDS
    };
    if seeds.is_empty() || seeds.len() > most {
        return Err(Refused::Arguments(format!(
            "Give « seeds »: one to {most} seed keywords."
        )));
    }
    let stand_for = texts(arguments, "stand_for")?;
    if !stand_for.is_empty() && (source.is_none() || stand_for.len() != seeds.len()) {
        return Err(Refused::Arguments(
            "« stand_for » goes with « country_of », and names one seed of that study for each of « seeds », in their order: an empty text for a seed that stands for none.".to_owned(),
        ));
    }
    let studies = studies(caller);
    let parent = text(arguments, "narrowed_from");
    if source.is_some() && (parent.is_some() || text(arguments, "study_id").is_some()) {
        return Err(Refused::Arguments(
            "« country_of » starts a study: leave « study_id » and « narrowed_from » out."
                .to_owned(),
        ));
    }
    // A study started by this call is not left behind empty when not one
    // of its seeds could be fetched (#927).
    let started = text(arguments, "study_id").is_none();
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
        None if source.is_some() => {
            let source = owned(caller, source.unwrap_or_default()).await?;
            let name = needed(arguments, "name")?;
            let country = timada_research::normalize_country(needed(arguments, "country")?)
                .map_err(refused)?;
            let language = timada_research::normalize_language(needed(arguments, "language")?)
                .map_err(refused)?;
            covered(keywords, &country, &language).await?;
            let excluded = match &arguments["words_excluded"] {
                Value::Null => None,
                _ => Some(texts(arguments, "words_excluded")?),
            };
            studies
                .study_for_country(
                    caller.user_id,
                    &source.id,
                    timada_research::CountryStudy {
                        name: name.to_owned(),
                        vat_bps: crate::app::research::study_id::country::vat_there(&country),
                        country,
                        language,
                        seeds: seeds
                            .iter()
                            .enumerate()
                            .map(|(at, seed)| timada_research::CountrySeed {
                                seed: seed.clone(),
                                from: stand_for
                                    .get(at)
                                    .filter(|from| !from.trim().is_empty())
                                    .cloned(),
                            })
                            .collect(),
                        excluded_words: excluded,
                    },
                )
                .await
                .map_err(refused)?
        }
        None => {
            let name = needed(arguments, "name")?;
            let country = timada_research::normalize_country(needed(arguments, "country")?)
                .map_err(refused)?;
            let language = timada_research::normalize_language(needed(arguments, "language")?)
                .map_err(refused)?;
            covered(keywords, &country, &language).await?;
            studies
                .create_study(
                    caller.user_id,
                    CreateStudy {
                        name: name.to_owned(),
                        seeds: seeds.clone(),
                        country,
                        language,
                    },
                )
                .await
                .map_err(refused)?
        }
    };
    let before = study.cost_usd_micros;
    let mut asked = Vec::new();
    // The seeds past the first ones of a study made for another country
    // are its own already, and wait for another call.
    let later: Vec<String> = seeds
        .iter()
        .skip(MAX_FETCHED_SEEDS)
        .filter_map(|seed| timada_research::normalize_seed(seed).ok())
        .collect();
    for seed in seeds.iter().take(MAX_FETCHED_SEEDS) {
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
        if started {
            let reason = failures[0].to_owned();
            studies
                .delete_study(caller.user_id, &study.id)
                .await
                .map_err(refused)?;
            return Err(Refused::Tool(format!(
                "Not fetched, and no study started: {reason}"
            )));
        }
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
        "not_fetched_yet": later,
        "to_fetch_the_rest": (!later.is_empty()).then_some("The study holds these seeds, not fetched yet: call fetch_keywords again with « study_id » and up to five of them as « seeds »."),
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

/// The amount `name` (`19.90`), in minor units; `None` when left out.
fn sum(arguments: &Value, name: &str) -> Result<Option<u64>, Refused> {
    match text(arguments, name).map(str::trim) {
        None | Some("") => Ok(None),
        Some(typed) => timada_catalog::parse_amount(typed).map(Some).map_err(|_| {
            Refused::Arguments(format!(
                "« {name} » is an amount as text, as 19.90: not « {typed} »."
            ))
        }),
    }
}

/// The percentage `name` (`20`, `2.9`), in basis points; nothing when left
/// out.
fn percent(arguments: &Value, name: &str) -> Result<u32, Refused> {
    sum(arguments, name)?
        .map(u32::try_from)
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|_| Refused::Arguments(format!("« {name} » is a percentage, as 20 or 2.9.")))
}

/// Suggests the typical sale a study is scored from to its owner: the
/// price, what the supplier charges, and what a sale costs beyond the
/// goods. It waits on the study's page, as the hand checks do.
pub async fn suggest_sale(caller: &Caller<'_>, arguments: &Value) -> Result<Value, Refused> {
    let study = owned(caller, needed(arguments, "study_id")?).await?;
    // The currency the study is in already, when the call names none.
    let currency = match text(arguments, "currency").map(str::trim) {
        None | Some("") if !study.inputs.sale.currency.is_empty() => {
            study.inputs.sale.currency.clone()
        }
        None | Some("") => return Err(Refused::Arguments("Give « currency ».".to_owned())),
        Some(currency) => currency.to_owned(),
    };
    let sale = timada_research::Sale {
        currency,
        price_cents: Some(sum(arguments, "price")?.ok_or_else(|| {
            Refused::Arguments("Give « price »: what a shopper would pay.".to_owned())
        })?),
        cost_cents: Some(sum(arguments, "supplier_cost")?.ok_or_else(|| {
            Refused::Arguments("Give « supplier_cost »: what the supplier charges.".to_owned())
        })?),
        shipping_cents: sum(arguments, "delivery")?.unwrap_or_default(),
        import_cents: sum(arguments, "border_charge")?.unwrap_or_default(),
        import_bps: percent(arguments, "border_share_percent")?,
        vat_bps: percent(arguments, "vat_percent")?,
        fixed_cents: sum(arguments, "fixed_costs")?.unwrap_or_default(),
        payment_fee_bps: percent(arguments, "payment_fee_percent")?,
        payment_fee_cents: sum(arguments, "payment_fee_fixed")?.unwrap_or_default(),
    };
    let leaves = sale.margin().map(|margin| {
        let cents = margin.margin_cents();
        let sign = if cents < 0 { "-" } else { "" };
        format!("{sign}{}", timada_core::format_amount(cents.unsigned_abs()))
    });
    let loses = sale
        .margin()
        .is_some_and(|margin| margin.margin_cents() < 0);
    studies(caller)
        .suggest_sale(
            caller.user_id,
            &study.id,
            timada_research::SuggestSale {
                sale,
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
        // What one such sale would leave, before any ad.
        "a_sale_would_leave": leaves,
        "at_a_loss": loses,
        "note": "Suggested. It waits on the study's own page, under Research: the margin and cost-per-click tests are read from it only once its owner takes it there. A new suggestion replaces one that still waits.",
    }))
}

/// Asks for the first results of a study's main keywords: those that
/// still want theirs, or the ones the call names. Each is a paid search,
/// made off the call by the node's own saga, within the user's cap of the
/// day and the platform's, as the study's page asks for them.
pub async fn first_results(caller: &Caller<'_>, arguments: &Value) -> Result<Value, Refused> {
    caller.may_spend()?;
    if !caller
        .deps
        .keywords
        .is_some_and(|keywords| keywords.enabled())
    {
        return Err(Refused::Tool(
            "Keyword research is not set up on this platform.".to_owned(),
        ));
    }
    let study = owned(caller, needed(arguments, "study_id")?).await?;
    let again = match &arguments["again"] {
        Value::Null => false,
        Value::Bool(again) => *again,
        _ => return Err(Refused::Arguments("« again » is true or false.".to_owned())),
    };
    // The main keywords as the score names them now.
    caller.read_models_shown().await;
    let mains = main_keywords(caller.db, &study.id).await?;
    let named = texts(arguments, "keywords")?;
    let asked: Vec<String> = if named.is_empty() {
        mains.clone()
    } else {
        let mut asked = Vec::with_capacity(named.len());
        for keyword in named {
            let keyword = timada_research::normalize_keyword(&keyword).map_err(refused)?;
            if !mains.contains(&keyword) {
                return Err(Refused::Tool(format!(
                    "Not asked: « {keyword} » is not one of the study's main keywords. get_study names them."
                )));
            }
            asked.push(keyword);
        }
        asked
    };
    if asked.is_empty() {
        return Err(Refused::Tool(
            "Not asked: the study has no main keyword yet. Its keywords are fetched and scored first."
                .to_owned(),
        ));
    }
    let before = study.cost_usd_micros;
    let requested = studies(caller)
        .request_results(caller.user_id, &study.id, &asked, again)
        .await
        .map_err(refused)?;
    // The searches are made by the node that takes each on: a few are
    // waited for, the rest come while the agent reads on.
    let now = caller.now;
    let mut study = owned(caller, &study.id).await?;
    let on_their_way = |study: &StudyState| {
        asked
            .iter()
            .filter_map(|keyword| study.check(keyword))
            .filter(|check| check.is_fetching(now))
            .count()
    };
    for _ in 0..WAITS {
        if on_their_way(&study) == 0 {
            break;
        }
        tokio::time::sleep(WAIT).await;
        study = owned(caller, &study.id).await?;
    }
    let cost = study.cost_usd_micros.saturating_sub(before);
    caller.spend(cost);
    let (mut searched, mut failed) = (0, Vec::new());
    for check in asked.iter().filter_map(|keyword| study.check(keyword)) {
        match check.status {
            FetchStatus::Fetched => searched += 1,
            FetchStatus::Failed => failed.push(json!({
                "keyword": check.keyword,
                "why": check.last_error,
            })),
            _ => {}
        }
    }
    let waiting = on_their_way(&study);
    Ok(json!({
        "study_id": study.id,
        "asked_for": requested,
        // Of the keywords asked about, with those searched before.
        "searched": searched,
        "on_their_way": waiting,
        "failed": failed,
        "cost_so_far": format_usd(cost),
        "cost_so_far_usd": cost as f64 / 1_000_000.0,
        "note": if waiting > 0 {
            "Asked for. Some searches are still being made, one after the other: get_study says who holds the first results as they come, and what they cost is counted on the study and against the day's cap."
        } else {
            "Searched: get_study says who holds the first results, site by site and keyword by keyword."
        },
    }))
}

/// The proposal that links a study of the key's user to a shop, so the
/// shop's launch path reads its verdict. A study is its user's; which one
/// a shop goes by is the shop's to say, so a member approves it.
pub async fn link(
    caller: &Caller<'_>,
    arguments: &Value,
) -> Result<crate::proposals::Draft, Refused> {
    let study = owned(caller, needed(arguments, "study_id")?).await?;
    let row = study_row(caller.db, &study.id).await?;
    let mut facts = vec![(
        "Searched in".to_owned(),
        format!("{} · {}", study.country, study.language),
    )];
    if let Some(row) = &row {
        facts.push(("Its verdict".to_owned(), row.verdict.clone()));
    }
    Ok(crate::proposals::Draft {
        kind: timada_proposals::KIND_STUDY_LINK.to_owned(),
        subject_id: study.id,
        values: vec![(
            timada_proposals::FIELD_LINK.to_owned(),
            timada_proposals::LINKED.to_owned(),
        )],
        reason: needed(arguments, "reason")?.to_owned(),
        facts,
        ..Default::default()
    })
}
