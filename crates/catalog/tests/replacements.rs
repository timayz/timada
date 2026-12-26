mod common;

use common::*;
use timada_catalog::{Replaced, read_model_subscription, replacement_candidates};

/// What could go in place of a product comes from its shelves: on sale, in
/// its currency, with enough left, the nearest in price first.
#[tokio::test]
async fn candidates_come_from_the_same_shelves_nearest_in_price_first() {
    let (executor, pool) = executor_with_pool().await;
    let cmd = timada_catalog::Command::new(executor.clone(), TENANT);
    let beds = create_category(&cmd, "Beds").await;
    let toys = create_category(&cmd, "Toys").await;

    let sold = async |name: &str, cents: u64, currency: &str, category: Option<&str>| {
        let product = create_product(&cmd, name).await;
        cmd.price_product(ALICE, &product.id, cents, currency)
            .await
            .unwrap();
        cmd.publish_product(ALICE, &product.id).await.unwrap();
        if let Some(category) = category {
            cmd.categorize_product(ALICE, &product.id, category)
                .await
                .unwrap();
        }
        product.id
    };
    let gone = sold("Basket", 3000, "EUR", Some(&beds.id)).await;
    let cushion = sold("Cushion", 2800, "EUR", Some(&beds.id)).await;
    let hammock = sold("Hammock", 4500, "EUR", Some(&beds.id)).await;
    let igloo = sold("Igloo", 3100, "EUR", Some(&beds.id)).await;
    // Not candidates: another shelf, another currency, off sale, too few
    // left.
    sold("Mouse", 3000, "EUR", Some(&toys.id)).await;
    sold("Dollar bed", 3000, "USD", Some(&beds.id)).await;
    let draft = create_product(&cmd, "Draft bed").await;
    cmd.price_product(ALICE, &draft.id, 3000, "EUR")
        .await
        .unwrap();
    cmd.categorize_product(ALICE, &draft.id, &beds.id)
        .await
        .unwrap();
    let last = sold("Last mat", 3000, "EUR", Some(&beds.id)).await;
    cmd.set_stock(ALICE, &last, None, 1).await.unwrap();
    cmd.set_stock(ALICE, &hammock, None, 5).await.unwrap();
    cmd.set_cost(ALICE, &cushion, Some(900)).await.unwrap();

    read_model_subscription::<evento::Turso>(pool.clone())
        .run_once(&executor)
        .await
        .unwrap();

    let replaced = Replaced {
        product_id: &gone,
        variant_id: None,
        variant_label: None,
        currency: "EUR",
        country: "",
        unit_cents: 3000,
        quantity: 2,
    };
    let found = replacement_candidates(&pool, TENANT, replaced, 10)
        .await
        .unwrap();
    let names: Vec<_> = found
        .iter()
        .map(|candidate| (candidate.name.as_str(), candidate.amount_cents))
        .collect();
    assert_eq!(
        names,
        vec![("Igloo", 3100), ("Cushion", 2800), ("Hammock", 4500)]
    );
    assert_eq!(found[0].product_id, igloo);
    assert_eq!(found[1].unit_cost_cents, Some(900));
    assert_eq!(found[2].on_hand, Some(5));

    // One is enough of the last mat.
    let one = replacement_candidates(
        &pool,
        TENANT,
        Replaced {
            quantity: 1,
            ..replaced
        },
        2,
    )
    .await
    .unwrap();
    let names: Vec<_> = one
        .iter()
        .map(|candidate| candidate.name.as_str())
        .collect();
    assert_eq!(names, vec!["Last mat", "Igloo"]);

    // A product filed nowhere has no shelf to look on.
    let alone = sold("Alone", 3000, "EUR", None).await;
    read_model_subscription::<evento::Turso>(pool.clone())
        .run_once(&executor)
        .await
        .unwrap();
    let none = replacement_candidates(
        &pool,
        TENANT,
        Replaced {
            product_id: &alone,
            ..replaced
        },
        10,
    )
    .await
    .unwrap();
    assert!(none.is_empty());

    // The United Kingdom is priced apart, in pounds: an order paid there is
    // offered what has a price there, at that price.
    cmd.open_market(
        ALICE,
        timada_catalog::Market {
            country: "GB".into(),
            currency: "GBP".into(),
            multiplier_bps: timada_catalog::SAME_PRICE_BPS,
            ending: timada_catalog::PriceEnding::Cent,
        },
    )
    .await
    .unwrap();
    cmd.set_country_prices(
        ALICE,
        &cushion,
        "GB",
        &[timada_catalog::HandPrice {
            variant_id: None,
            amount_cents: Some(2500),
            compare_at_cents: None,
        }],
    )
    .await
    .unwrap();
    read_model_subscription::<evento::Turso>(pool.clone())
        .run_once(&executor)
        .await
        .unwrap();
    let there = replacement_candidates(
        &pool,
        TENANT,
        Replaced {
            currency: "GBP",
            country: "GB",
            unit_cents: 2600,
            ..replaced
        },
        10,
    )
    .await
    .unwrap();
    let names: Vec<_> = there
        .iter()
        .map(|candidate| (candidate.name.as_str(), candidate.amount_cents))
        .collect();
    assert_eq!(names, vec![("Cushion", 2500)]);

    // An order paid in euros before the country was priced apart is
    // replaced at the shop's own prices.
    let before = replacement_candidates(
        &pool,
        TENANT,
        Replaced {
            country: "GB",
            ..replaced
        },
        10,
    )
    .await
    .unwrap();
    let names: Vec<_> = before
        .iter()
        .map(|candidate| candidate.name.as_str())
        .collect();
    assert_eq!(names, vec!["Igloo", "Cushion", "Hammock"]);
}
