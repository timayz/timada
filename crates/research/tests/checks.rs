mod common;

use common::*;
use timada_research::{ResearchError, Sale, SetInputs, SuggestChecks};

fn suggestion() -> SuggestChecks {
    SuggestChecks {
        brands: vec![" Zolux ".to_owned(), "trixie".to_owned()],
        supplier_products: Some(64),
        sites: vec![
            ("www.Zooplus.fr".to_owned(), false),
            ("arbre-a-chat.example".to_owned(), true),
            // The last word on a site given twice stands.
            ("zooplus.fr".to_owned(), true),
        ],
        reason: " Read from the first results of the twelve main keywords. ".to_owned(),
        source: "agent Claude".to_owned(),
    }
}

#[tokio::test]
async fn a_suggestion_waits_on_the_study_until_its_owner_answers() {
    let research = command().await;
    let study = study(&research, &["arbre à chat"]).await;
    research
        .set_inputs(
            ALICE,
            &study.id,
            SetInputs {
                brands: vec!["trixie".to_owned(), "kerbl".to_owned()],
                supplier_products: Some(12),
                sale: Sale {
                    currency: "EUR".to_owned(),
                    price_cents: Some(4990),
                    ..Sale::default()
                },
                ..SetInputs::default()
            },
        )
        .await
        .unwrap();

    // Only the owner's agent suggests, and a suggestion says something.
    let err = research
        .suggest_checks(MALLORY, &study.id, suggestion())
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    for empty in [
        SuggestChecks {
            reason: String::new(),
            ..suggestion()
        },
        SuggestChecks {
            reason: "x".to_owned(),
            source: "agent".to_owned(),
            ..SuggestChecks::default()
        },
    ] {
        let err = research
            .suggest_checks(ALICE, &study.id, empty)
            .await
            .unwrap_err();
        assert!(matches!(err, ResearchError::EmptySuggestion), "{err}");
    }
    let err = research
        .suggest_checks(
            ALICE,
            &study.id,
            SuggestChecks {
                sites: vec![("not a site".to_owned(), true)],
                ..suggestion()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ResearchError::InvalidDomain), "{err}");
    let err = research.take_checks(ALICE, &study.id).await.unwrap_err();
    assert!(matches!(err, ResearchError::NothingSuggested), "{err}");

    research
        .suggest_checks(ALICE, &study.id, suggestion())
        .await
        .unwrap();
    let waiting = research.require_owned(&study.id, ALICE).await.unwrap();
    let suggested = waiting.suggested.as_ref().unwrap();
    assert_eq!(suggested.brands, ["Zolux", "trixie"]);
    assert_eq!(suggested.supplier_products, Some(64));
    assert_eq!(
        suggested
            .sites
            .iter()
            .map(|site| (site.domain.as_str(), site.specialist))
            .collect::<Vec<_>>(),
        [("arbre-a-chat.example", true), ("zooplus.fr", true)]
    );
    assert_eq!(
        suggested.reason,
        "Read from the first results of the twelve main keywords."
    );
    assert_eq!(suggested.source, "agent Claude");
    // Nothing of it counts yet.
    assert_eq!(waiting.inputs.brands, ["trixie", "kerbl"]);
    assert_eq!(waiting.inputs.supplier_products, Some(12));

    // Dismissed, nothing changed; dismissing again is a no-op.
    research.dismiss_checks(ALICE, &study.id).await.unwrap();
    research.dismiss_checks(ALICE, &study.id).await.unwrap();
    let dismissed = research.require_owned(&study.id, ALICE).await.unwrap();
    assert!(dismissed.suggested.is_none());
    assert_eq!(dismissed.inputs, waiting.inputs);

    // Taken: its brands join the owner's, its count replaces theirs, in
    // the write that ends it; the rest of what the owner said stands.
    research
        .suggest_checks(ALICE, &study.id, suggestion())
        .await
        .unwrap();
    let err = research.take_checks(MALLORY, &study.id).await.unwrap_err();
    assert!(matches!(err, ResearchError::NotFound), "{err}");
    research.take_checks(ALICE, &study.id).await.unwrap();
    let taken = research.require_owned(&study.id, ALICE).await.unwrap();
    assert!(taken.suggested.is_none());
    assert_eq!(taken.inputs.brands, ["trixie", "kerbl", "Zolux"]);
    assert_eq!(taken.inputs.supplier_products, Some(64));
    assert_eq!(taken.inputs.sale, waiting.inputs.sale);
    let err = research.take_checks(ALICE, &study.id).await.unwrap_err();
    assert!(matches!(err, ResearchError::NothingSuggested), "{err}");
}

#[tokio::test]
async fn a_suggestion_taken_on_a_study_nothing_was_said_of_starts_its_inputs() {
    let research = command().await;
    let study = study(&research, &["arbre à chat"]).await;
    research
        .suggest_checks(
            ALICE,
            &study.id,
            SuggestChecks {
                supplier_products: None,
                sites: Vec::new(),
                ..suggestion()
            },
        )
        .await
        .unwrap();
    research.take_checks(ALICE, &study.id).await.unwrap();
    let taken = research.require_owned(&study.id, ALICE).await.unwrap();
    assert_eq!(taken.inputs.brands, ["Zolux", "trixie"]);
    assert_eq!(taken.inputs.supplier_products, None);
    assert!(taken.inputs_set_at.is_some());
    assert!(!taken.inputs.sale.currency.is_empty());
}
