mod common;

use common::*;
use timada_core::db::Db;
use timada_research::{
    FetchStatus, MAX_SEEDS, NarrowStudy, ResearchError, Sale, SetInputs, read_model_subscription,
    studies_narrowed_from, studies_of_user, study_row,
};

async fn catch_up(executor: &evento::Turso, db: &Db) {
    read_model_subscription::<evento::Turso>(db.clone())
        .run_once(executor)
        .await
        .unwrap();
}

fn narrowed(name: &str, seeds: &[&str]) -> NarrowStudy {
    NarrowStudy {
        name: name.to_owned(),
        seeds: seeds.iter().map(|seed| seed.to_string()).collect(),
    }
}

/// What the owner said of the parent's sale.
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
        excluded_words: vec!["diy".into()],
        supplier_products: Some(240),
        usd_micros: Some(1_085_000),
    }
}

#[tokio::test]
async fn a_narrowed_study_starts_from_its_parents_place_and_sale() {
    let research = command().await;
    let parent = study(&research, &["arbre à chat"]).await;
    research
        .set_inputs(ALICE, &parent.id, said())
        .await
        .unwrap();

    let child = research
        .narrow_study(
            ALICE,
            &parent.id,
            narrowed(
                " Arbres à chat  muraux ",
                &[
                    "Arbre à chat mural",
                    "",
                    "arbre à chat  mural",
                    "griffoir mural",
                ],
            ),
        )
        .await
        .unwrap();
    assert_ne!(child.id, parent.id);
    assert_eq!(child.owner, ALICE);
    assert_eq!(child.name, "Arbres à chat muraux");
    assert_eq!(child.narrowed_from.as_deref(), Some(parent.id.as_str()));
    assert_eq!(
        (child.country.as_str(), child.language.as_str()),
        ("FR", "fr")
    );
    assert_eq!(
        child
            .seeds
            .iter()
            .map(|seed| seed.seed.as_str())
            .collect::<Vec<_>>(),
        ["arbre à chat mural", "griffoir mural"]
    );
    // Nothing is fetched until asked for, as for any study.
    assert!(
        child
            .seeds
            .iter()
            .all(|seed| seed.status == FetchStatus::Never)
    );
    // The sale, the brands and the excluded words are the parent's, to
    // start from; the count of products is the narrower niche's own.
    assert_eq!(child.inputs.sale, said().sale);
    assert_eq!(child.inputs.brands, ["Trixie"]);
    assert_eq!(child.inputs.excluded_words, ["diy"]);
    assert_eq!(child.inputs.supplier_products, None);
    assert_eq!(child.inputs.usd_micros, Some(1_085_000));
    assert!(child.inputs_set_at.is_some());

    // The parent is as it was, and a study started on its own names none.
    let after = research.require_owned(&parent.id, ALICE).await.unwrap();
    assert_eq!(after.aggregate_version, 3);
    assert_eq!(after.narrowed_from, None);

    // What is said of the child after is its own.
    let mut cheaper = said();
    cheaper.sale.price_cents = Some(3_000);
    research
        .set_inputs(ALICE, &child.id, cheaper)
        .await
        .unwrap();
    let after = research.require_owned(&parent.id, ALICE).await.unwrap();
    assert_eq!(after.inputs.sale.price_cents, Some(6_000));
}

#[tokio::test]
async fn a_parent_nothing_was_said_of_gives_a_bare_study() {
    let research = command().await;
    let parent = study(&research, &["arbre à chat"]).await;
    let child = research
        .narrow_study(
            ALICE,
            &parent.id,
            narrowed("Muraux", &["arbre à chat mural"]),
        )
        .await
        .unwrap();
    assert_eq!(child.inputs_set_at, None);
    assert_eq!(child.narrowed_from.as_deref(), Some(parent.id.as_str()));
}

#[tokio::test]
async fn only_its_owner_narrows_a_study_and_within_the_bounds() {
    let research = command().await;
    let parent = study(&research, &["arbre à chat"]).await;
    let err = research
        .narrow_study(MALLORY, &parent.id, narrowed("Muraux", &["griffoir"]))
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    let err = research
        .narrow_study(ALICE, "no-such-study", narrowed("Muraux", &["griffoir"]))
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    let err = research
        .narrow_study(ALICE, &parent.id, narrowed("Muraux", &[" "]))
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NoSeed), "{err}");
    let err = research
        .narrow_study(ALICE, &parent.id, narrowed(" ", &["griffoir"]))
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::InvalidName), "{err}");
    let many: Vec<String> = (0..=MAX_SEEDS).map(|n| format!("griffoir {n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let err = research
        .narrow_study(ALICE, &parent.id, narrowed("Muraux", &many))
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::TooManySeeds), "{err}");

    // A deleted study is narrowed no more.
    research.delete_study(ALICE, &parent.id).await.unwrap();
    let err = research
        .narrow_study(ALICE, &parent.id, narrowed("Muraux", &["griffoir"]))
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
}

#[tokio::test]
async fn a_parent_lists_the_studies_narrowed_from_it() {
    let (executor, db) = executor_with_pool().await;
    let research = timada_research::Command(executor.clone());
    let parent = study(&research, &["arbre à chat"]).await;
    let other = study(&research, &["griffoir"]).await;
    let mural = research
        .narrow_study(
            ALICE,
            &parent.id,
            narrowed("Muraux", &["arbre à chat mural"]),
        )
        .await
        .unwrap();
    let xxl = research
        .narrow_study(ALICE, &parent.id, narrowed("XXL", &["arbre à chat xxl"]))
        .await
        .unwrap();
    // A study narrowed from a narrowed one is its own parent's.
    let deeper = research
        .narrow_study(
            ALICE,
            &mural.id,
            narrowed("Muraux bois", &["arbre à chat mural bois"]),
        )
        .await
        .unwrap();
    catch_up(&executor, &db).await;
    catch_up(&executor, &db).await;

    let mut of_parent: Vec<String> = studies_narrowed_from(&db, &parent.id, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    of_parent.sort();
    let mut expected = vec![mural.id.clone(), xxl.id.clone()];
    expected.sort();
    assert_eq!(of_parent, expected);
    let of_mural = studies_narrowed_from(&db, &mural.id, 10).await.unwrap();
    assert_eq!(of_mural.len(), 1);
    assert_eq!(of_mural[0].id, deeper.id);
    assert_eq!(of_mural[0].narrowed_from, mural.id);
    assert!(
        studies_narrowed_from(&db, &other.id, 10)
            .await
            .unwrap()
            .is_empty()
    );
    // A study started on its own is narrowed from none: no row answers for
    // the empty id.
    assert!(studies_narrowed_from(&db, "", 10).await.unwrap().is_empty());
    assert_eq!(
        study_row(&db, &parent.id)
            .await
            .unwrap()
            .unwrap()
            .narrowed_from,
        ""
    );
    assert_eq!(
        study_row(&db, &xxl.id)
            .await
            .unwrap()
            .unwrap()
            .narrowed_from,
        parent.id
    );
    assert_eq!(studies_of_user(&db, ALICE, 10).await.unwrap().len(), 5);

    // One deleted is gone from its parent's; one whose parent is deleted
    // stays, and still names it.
    research.delete_study(ALICE, &xxl.id).await.unwrap();
    research.delete_study(ALICE, &mural.id).await.unwrap();
    catch_up(&executor, &db).await;
    assert!(
        studies_narrowed_from(&db, &parent.id, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let orphan = study_row(&db, &deeper.id).await.unwrap().unwrap();
    assert_eq!(orphan.narrowed_from, mural.id);
    assert!(study_row(&db, &mural.id).await.unwrap().is_none());
}
