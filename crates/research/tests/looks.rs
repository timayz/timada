mod common;

use common::*;
use timada_core::db::Db;
use timada_core::page::PageFrom;
use timada_research::aggregator::KeywordRow;
use timada_research::{
    FetchStatus, MAX_LOOKS, RESEARCH_ACTOR, ResearchError, Reusable, keywords_of_look,
    keywords_of_study, last_fetch, read_model_subscription, study_row,
};

async fn catch_up(executor: &evento::Turso, db: &Db) {
    read_model_subscription::<evento::Turso>(db.clone())
        .run_once(executor)
        .await
        .unwrap();
}

/// Asks for a look at `keyword`, takes it on and records `rows` for it, as
/// the host's saga does.
async fn look(research: &Research, study_id: &str, keyword: &str, rows: Vec<KeywordRow>) {
    research
        .request_look(ALICE, study_id, keyword, false)
        .await
        .unwrap();
    assert!(
        research
            .start_look(RESEARCH_ACTOR, study_id, keyword)
            .await
            .unwrap()
    );
    assert!(
        research
            .record_look(RESEARCH_ACTOR, study_id, keyword, rows, 12_600)
            .await
            .unwrap()
    );
}

/// The keywords of a look, the most searched first.
async fn looked(db: &Db, study_id: &str, keyword: &str) -> Vec<String> {
    keywords_of_look(db, study_id, keyword, PageFrom::First, 1_000)
        .await
        .unwrap()
        .rows
        .into_iter()
        .map(|row| row.keyword)
        .collect()
}

#[tokio::test]
async fn a_look_is_asked_for_taken_on_once_and_recorded() {
    let research = command().await;
    let study = study(&research, &["transat"]).await;

    // It goes by the keyword as a seed would be spelt.
    assert_eq!(
        research
            .request_look(ALICE, &study.id, " Transat  Bébé ", false)
            .await
            .unwrap(),
        "transat bébé"
    );
    let asked = research.load_study(&study.id).await.unwrap().unwrap();
    assert_eq!(asked.looks.len(), 1);
    assert_eq!(asked.looks[0].status, FetchStatus::Requested);
    assert!(asked.seed("transat bébé").is_none(), "a look is no seed");

    // Asked again while on its way, it is left as it is.
    let before = asked.aggregate_version;
    research
        .request_look(ALICE, &study.id, "transat bébé", true)
        .await
        .unwrap();
    let again = research.load_study(&study.id).await.unwrap().unwrap();
    assert_eq!(again.aggregate_version, before);

    assert!(
        research
            .start_look(RESEARCH_ACTOR, &study.id, "transat bébé")
            .await
            .unwrap()
    );
    assert!(
        !research
            .start_look(RESEARCH_ACTOR, &study.id, "transat bébé")
            .await
            .unwrap(),
        "the second node finds it taken"
    );
    assert!(
        research
            .record_look(
                RESEARCH_ACTOR,
                &study.id,
                "transat bébé",
                vec![row("transat bébé", Some(8_100)), row("  ", Some(1))],
                12_240,
            )
            .await
            .unwrap()
    );
    let fetched = research.load_study(&study.id).await.unwrap().unwrap();
    assert_eq!(fetched.looks[0].status, FetchStatus::Fetched);
    assert_eq!(fetched.looks[0].keywords, 1, "a blank keyword is no row");
    assert_eq!(fetched.cost_usd_micros, 12_240);
    assert_eq!(fetched.keywords(), 0, "its rows are not the study's");

    // Fetched, it is left alone unless asked for again.
    let before = fetched.aggregate_version;
    research
        .request_look(ALICE, &study.id, "transat bébé", false)
        .await
        .unwrap();
    let left = research.load_study(&study.id).await.unwrap().unwrap();
    assert_eq!(left.aggregate_version, before);
    research
        .request_look(ALICE, &study.id, "transat bébé", true)
        .await
        .unwrap();
    let asked = research.load_study(&study.id).await.unwrap().unwrap();
    assert_eq!(asked.looks[0].status, FetchStatus::Requested);

    // A failure says why, and the look is asked for again without `again`.
    research
        .start_look(RESEARCH_ACTOR, &study.id, "transat bébé")
        .await
        .unwrap();
    assert!(
        research
            .record_look_failure(RESEARCH_ACTOR, &study.id, "transat bébé", "No funds.")
            .await
            .unwrap()
    );
    let failed = research.load_study(&study.id).await.unwrap().unwrap();
    assert_eq!(failed.looks[0].status, FetchStatus::Failed);
    assert_eq!(failed.looks[0].last_error.as_deref(), Some("No funds."));
    research
        .request_look(ALICE, &study.id, "transat bébé", false)
        .await
        .unwrap();
    let asked = research.load_study(&study.id).await.unwrap().unwrap();
    assert_eq!(asked.looks[0].status, FetchStatus::Requested);
    assert_eq!(asked.looks[0].last_error, None);
}

#[tokio::test]
async fn a_look_is_its_owners_and_never_a_seeds() {
    let research = command().await;
    let study = study(&research, &["transat"]).await;

    let err = research
        .request_look(MALLORY, &study.id, "transat bébé", false)
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    let err = research
        .request_look(ALICE, &study.id, "Transat", false)
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::LookOfSeed), "{err}");
    let err = research
        .request_look(ALICE, &study.id, "  ", false)
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::InvalidSeed), "{err}");

    for n in 0..MAX_LOOKS {
        research
            .request_look(ALICE, &study.id, &format!("transat {n}"), false)
            .await
            .unwrap();
    }
    let err = research
        .request_look(ALICE, &study.id, "transat de trop", false)
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::TooManyLooks), "{err}");
    // One forgotten makes room; forgetting it twice changes nothing.
    research
        .forget_look(ALICE, &study.id, "transat 0")
        .await
        .unwrap();
    research
        .forget_look(ALICE, &study.id, "transat 0")
        .await
        .unwrap();
    research
        .request_look(ALICE, &study.id, "transat de trop", false)
        .await
        .unwrap();
    let err = research
        .forget_look(MALLORY, &study.id, "transat 1")
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    // A look forgotten while its fetch was on its way records nothing.
    research
        .forget_look(ALICE, &study.id, "transat 1")
        .await
        .unwrap();
    assert!(
        !research
            .record_look(RESEARCH_ACTOR, &study.id, "transat 1", vec![], 0)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn the_rows_of_a_look_are_kept_apart_from_the_score() {
    let (executor, db) = executor_with_pool().await;
    let research = timada_research::Command(executor.clone());
    let study = study(&research, &["transat"]).await;
    fetch(
        &research,
        &study.id,
        "transat",
        vec![
            row("transat", Some(40_500)),
            row("transat bébé", Some(8_100)),
        ],
    )
    .await;
    look(
        &research,
        &study.id,
        "transat bébé",
        vec![
            row("transat bébé evolutif", Some(1_900)),
            row("transat bébé", Some(8_100)),
            row("transat bébé bois", None),
        ],
    )
    .await;
    look(
        &research,
        &study.id,
        "transat jardin",
        vec![row("transat jardin", Some(6_600))],
    )
    .await;

    catch_up(&executor, &db).await;
    // Delivery may repeat: the rows do not drift.
    catch_up(&executor, &db).await;
    assert_eq!(
        looked(&db, &study.id, "transat bébé").await,
        ["transat bébé", "transat bébé evolutif", "transat bébé bois"]
    );
    assert_eq!(
        looked(&db, &study.id, "transat jardin").await,
        ["transat jardin"]
    );
    let own = keywords_of_study(&db, &study.id, PageFrom::First, 1_000)
        .await
        .unwrap();
    assert_eq!(own.rows.len(), 2, "the study's keywords are its seeds'");
    let scored = study_row(&db, &study.id).await.unwrap().unwrap();
    assert_eq!(scored.keyword_count, 2);
    assert_eq!(scored.scored_keywords, 2);

    // A new fetch of the look replaces its rows; the other look's stay.
    research
        .request_look(ALICE, &study.id, "transat bébé", true)
        .await
        .unwrap();
    research
        .start_look(RESEARCH_ACTOR, &study.id, "transat bébé")
        .await
        .unwrap();
    research
        .record_look_reuse(
            RESEARCH_ACTOR,
            &study.id,
            "transat bébé",
            Reusable {
                rows: vec![row("transat bébé pliable", Some(720))],
                fetched_at: 1_700_000_000,
            },
            "another-study",
        )
        .await
        .unwrap();
    catch_up(&executor, &db).await;
    assert_eq!(
        looked(&db, &study.id, "transat bébé").await,
        ["transat bébé pliable"]
    );
    let reused = research.load_study(&study.id).await.unwrap().unwrap();
    assert_eq!(reused.looks[0].fetched_at, Some(1_700_000_000));

    research
        .forget_look(ALICE, &study.id, "transat bébé")
        .await
        .unwrap();
    catch_up(&executor, &db).await;
    assert!(looked(&db, &study.id, "transat bébé").await.is_empty());
    assert_eq!(looked(&db, &study.id, "transat jardin").await.len(), 1);

    research.delete_study(ALICE, &study.id).await.unwrap();
    catch_up(&executor, &db).await;
    assert!(looked(&db, &study.id, "transat jardin").await.is_empty());
}

/// A paid look answers a later fetch of its keyword, as a seed or for
/// another look, the way a seed's fetch does.
#[tokio::test]
async fn a_paid_look_answers_a_later_fetch_of_its_keyword() {
    let (executor, db) = executor_with_pool().await;
    let research = timada_research::Command(executor.clone());
    let study = study(&research, &["transat"]).await;
    look(
        &research,
        &study.id,
        "transat bébé",
        vec![row("transat bébé", Some(8_100))],
    )
    .await;
    catch_up(&executor, &db).await;

    let found = last_fetch(&db, "FR", "fr", "transat bébé", 0)
        .await
        .unwrap()
        .expect("the look is where the keyword was last paid for");
    assert_eq!(found.study_id, study.id);
    let rows = research
        .fetched_rows(&study.id, "transat bébé", 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rows.rows, [row("transat bébé", Some(8_100))]);
    assert!(
        research
            .fetched_rows(&study.id, "transat bébé", rows.fetched_at + 1)
            .await
            .unwrap()
            .is_none(),
        "too old to answer"
    );
}

#[tokio::test]
async fn a_look_is_taken_into_the_study_with_the_rows_it_has() {
    let (executor, db) = executor_with_pool().await;
    let research = timada_research::Command(executor.clone());
    let study = study(&research, &["transat"]).await;
    fetch(
        &research,
        &study.id,
        "transat",
        vec![row("transat", Some(40_500))],
    )
    .await;

    let err = research
        .keep_look(ALICE, &study.id, "transat bébé")
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::UnknownLook), "{err}");
    research
        .request_look(ALICE, &study.id, "transat bébé", false)
        .await
        .unwrap();
    let err = research
        .keep_look(ALICE, &study.id, "transat bébé")
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::LookNotFetched), "{err}");
    research
        .start_look(RESEARCH_ACTOR, &study.id, "transat bébé")
        .await
        .unwrap();
    research
        .record_look(
            RESEARCH_ACTOR,
            &study.id,
            "transat bébé",
            vec![
                row("transat bébé", Some(8_100)),
                row("transat bébé bois", Some(1_300)),
            ],
            12_600,
        )
        .await
        .unwrap();
    let before = research.load_study(&study.id).await.unwrap().unwrap();

    research
        .keep_look(ALICE, &study.id, "transat bébé")
        .await
        .unwrap();
    let kept = research.load_study(&study.id).await.unwrap().unwrap();
    assert!(kept.looks.is_empty(), "the look is the seed now");
    let seed = kept.seed("transat bébé").expect("a seed of the study");
    assert_eq!(seed.status, FetchStatus::Fetched);
    assert_eq!(seed.keywords, 2);
    assert_eq!(seed.fetched_at, before.looks[0].fetched_at);
    assert_eq!(kept.cost_usd_micros, before.cost_usd_micros, "nothing paid");

    catch_up(&executor, &db).await;
    assert!(looked(&db, &study.id, "transat bébé").await.is_empty());
    let own = keywords_of_study(&db, &study.id, PageFrom::First, 1_000)
        .await
        .unwrap();
    assert_eq!(own.rows.len(), 3);
    let scored = study_row(&db, &study.id).await.unwrap().unwrap();
    assert_eq!(scored.scored_keywords, 3, "the study is scored with them");
}
