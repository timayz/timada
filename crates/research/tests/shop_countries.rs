mod common;

use common::*;
use timada_core::db::Db;
use timada_research::{
    CountrySeed, CountryStudy, CreateIn, PlanCategory, RESEARCH_ACTOR, ResearchError,
    category_name, category_slug, read_model_subscription, shop_studies, study_of_shop,
    study_of_shop_in,
};

async fn catch_up(executor: &evento::Turso, db: &Db) {
    read_model_subscription::<evento::Turso>(db.clone())
        .run_once(executor)
        .await
        .unwrap();
}

/// Two links are told apart by their time: one millisecond is enough.
async fn tick() {
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
}

async fn abroad(research: &Research, source: &str, country: &str, language: &str) -> String {
    research
        .study_for_country(
            ALICE,
            source,
            CountryStudy {
                name: format!("Arbres à chat {country}"),
                country: country.to_owned(),
                language: language.to_owned(),
                seeds: vec![CountrySeed {
                    seed: format!("kratzbaum {country}"),
                    from: Some("arbre à chat".to_owned()),
                }],
                excluded_words: None,
                vat_bps: None,
            },
        )
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn a_shop_goes_by_one_study_a_country_the_last_linked() {
    let (executor, db) = executor_with_pool().await;
    let research = timada_research::Command(executor.clone());
    let french = study(&research, &["arbre à chat"]).await.id;
    let german = abroad(&research, &french, "DE", "de").await;
    let german_again = abroad(&research, &french, "DE", "de").await;
    let belgian = abroad(&research, &french, "BE", "nl").await;

    research
        .link_own_study(ALICE, &french, "shop-1")
        .await
        .unwrap();
    tick().await;
    research
        .link_own_study(ALICE, &german, "shop-1")
        .await
        .unwrap();
    // Linked already: nothing is written.
    let before = research.require_owned(&german, ALICE).await.unwrap();
    research
        .link_own_study(ALICE, &german, "shop-1")
        .await
        .unwrap();
    let after = research.require_owned(&german, ALICE).await.unwrap();
    assert_eq!(after.aggregate_version, before.aggregate_version);
    assert_eq!(after.shop.as_deref(), Some("shop-1"));
    catch_up(&executor, &db).await;

    // The shop started with the French study, and a country's study does
    // not take its place.
    assert_eq!(
        study_of_shop(&db, "shop-1").await.unwrap().unwrap().id,
        french
    );
    let there = |country: &'static str, language: &'static str| {
        let db = db.clone();
        async move {
            study_of_shop_in(&db, "shop-1", country, language)
                .await
                .unwrap()
                .map(|row| row.id)
        }
    };
    assert_eq!(there("FR", "fr").await, Some(french.clone()));
    assert_eq!(there("DE", "de").await, Some(german.clone()));
    assert_eq!(there("BE", "nl").await, None);
    // Another language of a country is another study.
    assert_eq!(there("DE", "fr").await, None);

    // The last linked of a country is the one the shop goes by there; the
    // others keep theirs.
    tick().await;
    research
        .link_own_study(ALICE, &german_again, "shop-1")
        .await
        .unwrap();
    tick().await;
    research
        .link_own_study(ALICE, &belgian, "shop-1")
        .await
        .unwrap();
    catch_up(&executor, &db).await;
    assert_eq!(there("DE", "de").await, Some(german_again.clone()));
    assert_eq!(there("BE", "nl").await, Some(belgian.clone()));
    assert_eq!(
        study_of_shop(&db, "shop-1").await.unwrap().unwrap().id,
        french
    );
    let places: Vec<(String, String)> = shop_studies(&db, "shop-1")
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.country, row.id))
        .collect();
    assert_eq!(
        places,
        [
            ("FR".to_owned(), french.clone()),
            ("DE".to_owned(), german_again.clone()),
            ("BE".to_owned(), belgian.clone()),
        ]
    );

    // Taken off, the one linked before it answers again; a study with no
    // shop is left as it is.
    research.unlink_shop(ALICE, &german_again).await.unwrap();
    research.unlink_shop(ALICE, &german_again).await.unwrap();
    catch_up(&executor, &db).await;
    assert_eq!(there("DE", "de").await, Some(german.clone()));
    let state = research.require_owned(&german_again, ALICE).await.unwrap();
    assert_eq!((state.shop, state.shop_linked_at), (None, None));

    // A deleted study is no shop's, and another shop has none of these.
    research.delete_study(ALICE, &german).await.unwrap();
    catch_up(&executor, &db).await;
    assert_eq!(there("DE", "de").await, None);
    assert!(study_of_shop(&db, "shop-2").await.unwrap().is_none());
    assert!(shop_studies(&db, "").await.unwrap().is_empty());
}

#[tokio::test]
async fn only_its_owner_links_a_study_and_one_that_created_categories_stays() {
    let research = command().await;
    let id = study(&research, &["gants moto"]).await.id;
    let err = research
        .link_own_study(MALLORY, &id, "shop-1")
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    let err = research.unlink_shop(MALLORY, &id).await.unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    let err = research.link_own_study(ALICE, &id, " ").await.unwrap_err();
    assert!(matches!(err, ResearchError::InvalidShop), "{err}");

    // Linked by hand, it moves to another shop while it created nothing.
    research.link_own_study(ALICE, &id, "shop-1").await.unwrap();
    research.link_own_study(ALICE, &id, "shop-2").await.unwrap();
    let state = research.require_owned(&id, ALICE).await.unwrap();
    assert_eq!(state.shop.as_deref(), Some("shop-2"));

    // Once it created a category there, it stays that shop's.
    research
        .place_category(ALICE, &id, "gants moto", None)
        .await
        .unwrap();
    research
        .request_creation(
            ALICE,
            &id,
            CreateIn::Shop("shop-2".into()),
            &[PlanCategory {
                keyword: "gants moto".into(),
                name: category_name("gants moto"),
                slug: category_slug("gants moto"),
                meta_title: category_name("gants moto"),
                out_of_ads: false,
            }],
        )
        .await
        .unwrap();
    // While the categories are being created, the link holds.
    let err = research.unlink_shop(ALICE, &id).await.unwrap_err();
    assert!(matches!(err, ResearchError::CreationPending), "{err}");
    let creation = research
        .require_owned(&id, ALICE)
        .await
        .unwrap()
        .creation
        .unwrap();
    let planned = &creation.planned[0];
    assert!(
        research
            .record_category(RESEARCH_ACTOR, &id, &creation.request, &planned.keyword,)
            .await
            .unwrap()
    );
    let err = research.unlink_shop(ALICE, &id).await.unwrap_err();
    assert!(matches!(err, ResearchError::ShopHoldsCategories), "{err}");
    let err = research
        .link_own_study(ALICE, &id, "shop-3")
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::ShopHoldsCategories), "{err}");
    let state = research.require_owned(&id, ALICE).await.unwrap();
    assert_eq!(state.shop.as_deref(), Some("shop-2"));
}
