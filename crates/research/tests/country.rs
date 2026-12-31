mod common;

use common::*;
use timada_core::db::Db;
use timada_research::{
    CountrySeed, CountryStudy, FetchStatus, MAX_SEEDS, ResearchError, Sale, SetInputs,
    read_model_subscription, studies_of_family, studies_of_user, study_row,
};

async fn catch_up(executor: &evento::Turso, db: &Db) {
    read_model_subscription::<evento::Turso>(db.clone())
        .run_once(executor)
        .await
        .unwrap();
}

/// A study for `country`, whose seeds are `(what the country searches, the
/// source's seed it stands for)`.
fn abroad(name: &str, country: &str, language: &str, seeds: &[(&str, &str)]) -> CountryStudy {
    CountryStudy {
        name: name.to_owned(),
        country: country.to_owned(),
        language: language.to_owned(),
        seeds: seeds
            .iter()
            .map(|(seed, from)| CountrySeed {
                seed: seed.to_string(),
                from: Some(from.to_string()).filter(|from| !from.is_empty()),
            })
            .collect(),
        excluded_words: None,
        vat_bps: None,
    }
}

/// What the owner said of the source's sale.
fn said() -> SetInputs {
    SetInputs {
        sale: Sale {
            currency: "EUR".into(),
            price_cents: Some(6_000),
            cost_cents: Some(1_500),
            shipping_cents: 400,
            import_cents: 0,
            import_bps: 250,
            vat_bps: 2_000,
            fixed_cents: 100,
            payment_fee_bps: 150,
            payment_fee_cents: 25,
        },
        brands: vec!["Trixie".into()],
        excluded_words: vec!["pas cher".into()],
        supplier_products: Some(240),
        usd_micros: Some(1_085_000),
    }
}

#[tokio::test]
async fn a_study_made_for_a_country_takes_the_seeds_given_and_the_sources_checks() {
    let research = command().await;
    let source = study(&research, &["arbre à chat", "griffoir"]).await;
    research
        .set_inputs(ALICE, &source.id, said())
        .await
        .unwrap();

    let mut input = abroad(
        " Kratzbäume ",
        "de",
        "DE",
        &[
            ("Kratzbaum", "Arbre à  chat"),
            ("", "griffoir"),
            ("kratzbaum", "griffoir"),
            ("Kratzbrett", "griffoir"),
            ("katzenbaum", ""),
            ("katzenmöbel", "no such seed"),
        ],
    );
    input.excluded_words = Some(vec!["billig".into(), " ".into()]);
    input.vat_bps = Some(1_900);
    let german = research
        .study_for_country(ALICE, &source.id, input)
        .await
        .unwrap();
    assert_ne!(german.id, source.id);
    assert_eq!(german.owner, ALICE);
    assert_eq!(german.name, "Kratzbäume");
    assert_eq!(
        (german.country.as_str(), german.language.as_str()),
        ("DE", "de")
    );
    assert_eq!(
        german
            .seeds
            .iter()
            .map(|seed| seed.seed.as_str())
            .collect::<Vec<_>>(),
        ["kratzbaum", "kratzbrett", "katzenbaum", "katzenmöbel"]
    );
    // Nothing is fetched until asked for, as for any study.
    assert!(
        german
            .seeds
            .iter()
            .all(|seed| seed.status == FetchStatus::Never)
    );
    // Each seed names the source's seed it stands for; one the country has
    // of its own, or said to stand for a seed the source does not hold,
    // names none.
    let made = german.country_of.as_ref().unwrap();
    assert_eq!(made.source, source.id);
    assert_eq!(made.origin, source.id);
    assert_eq!(made.stands_for("kratzbaum"), Some("arbre à chat"));
    assert_eq!(made.stands_for("kratzbrett"), Some("griffoir"));
    assert_eq!(made.stands_for("katzenbaum"), None);
    assert_eq!(made.stands_for("katzenmöbel"), None);
    assert_eq!(german.origin(), source.id);
    assert_eq!(german.narrowed_from, None);
    // The sale, the brands and the count of products are the source's, to
    // start from; the VAT and the excluded words are the country's.
    let mut sale = said().sale;
    sale.vat_bps = 1_900;
    assert_eq!(german.inputs.sale, sale);
    assert_eq!(german.inputs.brands, ["Trixie"]);
    assert_eq!(german.inputs.excluded_words, ["billig"]);
    assert_eq!(german.inputs.supplier_products, Some(240));
    assert_eq!(german.inputs.usd_micros, Some(1_085_000));
    // No search of first results is taken over.
    assert!(german.checks.is_empty());

    // The source is as it was, and is its own niche's first study.
    let after = research.require_owned(&source.id, ALICE).await.unwrap();
    assert_eq!(after.aggregate_version, 4);
    assert_eq!(after.country_of, None);
    assert_eq!(after.origin(), source.id);
    assert_eq!(after.inputs.sale.vat_bps, 2_000);
}

#[tokio::test]
async fn what_the_source_said_is_kept_when_the_country_says_nothing_else() {
    let research = command().await;
    let source = study(&research, &["arbre à chat"]).await;
    research
        .set_inputs(ALICE, &source.id, said())
        .await
        .unwrap();
    let belgian = research
        .study_for_country(
            ALICE,
            &source.id,
            abroad("Belgique", "BE", "fr", &[("arbre à chat", "arbre à chat")]),
        )
        .await
        .unwrap();
    assert_eq!(belgian.inputs.sale, said().sale);
    assert_eq!(belgian.inputs.excluded_words, ["pas cher"]);

    // A source nothing was said of gives a bare study, which can keep no
    // excluded words: given some, it is refused rather than made without
    // them and nothing said (#1115).
    let bare = study(&research, &["griffoir"]).await;
    let mut input = abroad("Kratzbretter", "DE", "de", &[("kratzbrett", "griffoir")]);
    input.vat_bps = Some(1_900);
    let mut with_words = input.clone();
    with_words.excluded_words = Some(vec!["billig".into()]);
    let err = research
        .study_for_country(ALICE, &bare.id, with_words)
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::WordsWithoutSale), "{err}");
    assert_eq!(err.code(), Some("study_words_without_sale"));
    // An empty list is no word.
    input.excluded_words = Some(vec![" ".into()]);
    let german = research
        .study_for_country(ALICE, &bare.id, input)
        .await
        .unwrap();
    assert_eq!(german.inputs_set_at, None);
    assert_eq!(
        german.country_of.as_ref().unwrap().stands_for("kratzbrett"),
        Some("griffoir")
    );
}

#[tokio::test]
async fn only_its_owner_makes_a_study_again_and_somewhere_else() {
    let research = command().await;
    let source = study(&research, &["arbre à chat"]).await;
    let german = || abroad("Kratzbäume", "DE", "de", &[("kratzbaum", "arbre à chat")]);
    let err = research
        .study_for_country(MALLORY, &source.id, german())
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    let err = research
        .study_for_country(ALICE, "no-such-study", german())
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    // The same country in the same language is the study itself.
    let err = research
        .study_for_country(
            ALICE,
            &source.id,
            abroad("Encore", "fr", "FR", &[("arbre à chat", "arbre à chat")]),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::SamePlace), "{err}");
    // Another language of the same country is another study.
    research
        .study_for_country(
            ALICE,
            &source.id,
            abroad("Breton", "FR", "br", &[("gwezenn-gazh", "arbre à chat")]),
        )
        .await
        .unwrap();
    let err = research
        .study_for_country(ALICE, &source.id, abroad("Kratzbäume", "DE", "de", &[]))
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NoSeed), "{err}");
    let err = research
        .study_for_country(
            ALICE,
            &source.id,
            abroad(" ", "DE", "de", &[("kratzbaum", "")]),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::InvalidName), "{err}");
    let err = research
        .study_for_country(
            ALICE,
            &source.id,
            abroad("Kratzbäume", "Germany", "de", &[("kratzbaum", "")]),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::InvalidPlace), "{err}");
    let mut taxed = german();
    taxed.vat_bps = Some(10_001);
    let err = research
        .study_for_country(ALICE, &source.id, taxed)
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::InvalidRate), "{err}");
    let many: Vec<String> = (0..=MAX_SEEDS).map(|n| format!("kratzbaum {n}")).collect();
    let many: Vec<(&str, &str)> = many.iter().map(|seed| (seed.as_str(), "")).collect();
    let err = research
        .study_for_country(ALICE, &source.id, abroad("Kratzbäume", "DE", "de", &many))
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::TooManySeeds), "{err}");

    // A deleted study is made again no more.
    research.delete_study(ALICE, &source.id).await.unwrap();
    let err = research
        .study_for_country(ALICE, &source.id, german())
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
}

#[tokio::test]
async fn the_studies_of_one_niche_stand_together() {
    let (executor, db) = executor_with_pool().await;
    let research = timada_research::Command(executor.clone());
    let french = study(&research, &["arbre à chat"]).await;
    let other = study(&research, &["griffoir"]).await;
    let german = research
        .study_for_country(
            ALICE,
            &french.id,
            abroad("Kratzbäume", "DE", "de", &[("kratzbaum", "arbre à chat")]),
        )
        .await
        .unwrap();
    // Made from the German one: the niche is still the French study's.
    let austrian = research
        .study_for_country(
            ALICE,
            &german.id,
            abroad("Österreich", "AT", "de", &[("kratzbaum", "kratzbaum")]),
        )
        .await
        .unwrap();
    assert_eq!(
        austrian.country_of.as_ref().unwrap().source,
        german.id.as_str()
    );
    assert_eq!(austrian.origin(), french.id);
    catch_up(&executor, &db).await;

    let ids = |rows: Vec<timada_research::StudyRow>| -> Vec<String> {
        rows.into_iter().map(|row| row.id).collect()
    };
    // The first study, then the others, the oldest first (two made within
    // one second come in the order of their ids).
    let family = studies_of_family(&db, &french.id, 10).await.unwrap();
    assert_eq!(family.len(), 3);
    assert_eq!(family[0].id, french.id);
    assert_eq!(family[0].family, "");
    assert!(family.iter().all(|row| row.origin() == french.id));
    let made_from = |id: &str| {
        family
            .iter()
            .find(|row| row.id == id)
            .map(|row| (row.country.clone(), row.country_of.clone()))
            .unwrap()
    };
    assert_eq!(made_from(&german.id), ("DE".to_owned(), french.id.clone()));
    assert_eq!(
        made_from(&austrian.id),
        ("AT".to_owned(), german.id.clone())
    );
    // A study that is nobody's country stands alone, and no row answers
    // for the empty id.
    assert_eq!(
        ids(studies_of_family(&db, &other.id, 10).await.unwrap()),
        std::slice::from_ref(&other.id)
    );
    assert!(studies_of_family(&db, "", 10).await.unwrap().is_empty());
    assert_eq!(studies_of_user(&db, ALICE, 10).await.unwrap().len(), 4);

    // One deleted is gone, the first included: the others still stand
    // together.
    research.delete_study(ALICE, &french.id).await.unwrap();
    catch_up(&executor, &db).await;
    let mut left = ids(studies_of_family(&db, &french.id, 10).await.unwrap());
    left.sort();
    let mut expected = vec![german.id.clone(), austrian.id.clone()];
    expected.sort();
    assert_eq!(left, expected);
    let row = study_row(&db, &austrian.id).await.unwrap().unwrap();
    assert_eq!(row.origin(), french.id);
}
