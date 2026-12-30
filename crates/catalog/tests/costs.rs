mod common;

use common::*;
use evento::ProjectionAggregate;
use timada_catalog::{
    CatalogError, Command, CountryCosts, DefineVariant, MAX_AMOUNT_CENTS, MAX_FEE_BPS,
    MAX_IMPORT_BPS, MarginTiers, OptionSelection, OwnCosts, ProductCosts, ShopCosts, SupplierCosts,
    UnitCosts, VariantCost, feed_products, product_cost_id, product_costs, read_model_subscription,
    unit_cost,
};

/// A product's own sending and border amounts, its share of the border left
/// to the shop's.
fn own(shipping_cents: Option<u64>, import_cents: Option<u64>) -> OwnCosts {
    OwnCosts {
        shipping_cents,
        import_cents,
        import_bps: None,
    }
}

/// How many events the product's cost stream holds.
async fn cost_events(cmd: &Command<evento::Turso>, product_id: &str) -> u16 {
    timada_catalog::product_cost_projection()
        .load(product_cost_id(product_id))
        .tenant(TENANT)
        .execute(cmd.executor())
        .await
        .unwrap()
        .map_or(0, |state| state.aggregate_version().unwrap())
}

/// A product varying by colour, with the ids of its two variants.
async fn harness(cmd: &Command<evento::Turso>) -> (String, String, String) {
    let product = create_product(cmd, "Cat Harness").await;
    let colour = cmd
        .define_option(
            ALICE,
            &product.id,
            "Colour",
            vec!["Beige".into(), "Blue".into()],
        )
        .await
        .unwrap();
    let mut variants = Vec::new();
    for value in ["Beige", "Blue"] {
        let variant = cmd
            .define_variant(
                ALICE,
                &product.id,
                DefineVariant {
                    selections: vec![OptionSelection {
                        option_id: colour.clone(),
                        value: value.to_owned(),
                    }],
                    sku: None,
                    amount_cents: 1990,
                    currency: "EUR".into(),
                    image_id: None,
                },
            )
            .await
            .unwrap();
        variants.push(variant);
    }
    let blue = variants.pop().unwrap();
    (product.id, variants.pop().unwrap(), blue)
}

fn cost(variant_id: &str, amount_cents: Option<u64>) -> VariantCost {
    VariantCost {
        variant_id: variant_id.to_owned(),
        amount_cents,
    }
}

#[tokio::test]
async fn a_product_sold_as_is_says_what_it_costs() {
    let cmd = command().await;
    let mug = create_product(&cmd, "Blue Mug").await;
    let id = mug.id.as_str();

    assert_eq!(
        cmd.load_product_costs(id).await.unwrap(),
        ProductCosts::default()
    );
    cmd.set_cost(ALICE, id, Some(400)).await.unwrap();
    let known = cmd.load_product_costs(id).await.unwrap();
    assert_eq!(known.cost_cents, Some(400));
    assert_eq!(
        known.unit_costs(None),
        UnitCosts {
            cost_cents: Some(400),
            ..UnitCosts::default()
        }
    );
    // What the shop pays is no storefront's business: the product's own
    // stream, which a storefront reads, says nothing of it.
    let product = cmd.load_product(id).await.unwrap().unwrap();
    assert_eq!(product.aggregate_version().unwrap(), 1);

    // The same again writes nothing.
    cmd.set_cost(ALICE, id, Some(400)).await.unwrap();
    assert_eq!(cost_events(&cmd, id).await, 1);

    cmd.set_cost(ALICE, id, None).await.unwrap();
    let forgotten = cmd.load_product_costs(id).await.unwrap();
    assert_eq!(forgotten.cost_cents, None);

    assert!(matches!(
        cmd.set_cost(ALICE, id, Some(MAX_AMOUNT_CENTS + 1)).await,
        Err(CatalogError::InvalidAmount)
    ));
    assert!(matches!(
        cmd.set_cost(ALICE, "nope", Some(1)).await,
        Err(CatalogError::NotFound)
    ));
}

#[tokio::test]
async fn combinations_are_costed_together_in_one_event() {
    let cmd = command().await;
    let (id, beige, blue) = harness(&cmd).await;

    // A product sold through its combinations has no cost of its own.
    assert!(matches!(
        cmd.set_cost(ALICE, &id, Some(400)).await,
        Err(CatalogError::CostOnVariants)
    ));

    let set = cmd
        .set_variant_costs(
            ALICE,
            &id,
            &[cost(&beige, Some(700)), cost(&blue, Some(650))],
        )
        .await
        .unwrap();
    assert!(set);
    assert_eq!(cost_events(&cmd, &id).await, 1, "one event");
    let known = cmd.load_product_costs(&id).await.unwrap();
    assert_eq!(known.cost_of(Some(&beige)), Some(700));
    assert_eq!(known.cost_of(Some(&blue)), Some(650));

    // Only what moved is written, and nothing when nothing did.
    let set = cmd
        .set_variant_costs(ALICE, &id, &[cost(&beige, Some(700)), cost(&blue, None)])
        .await
        .unwrap();
    assert!(set);
    let known = cmd.load_product_costs(&id).await.unwrap();
    assert_eq!(known.cost_of(Some(&beige)), Some(700));
    assert_eq!(known.cost_of(Some(&blue)), None);
    let set = cmd
        .set_variant_costs(ALICE, &id, &[cost(&beige, Some(700))])
        .await
        .unwrap();
    assert!(!set);
    assert_eq!(cost_events(&cmd, &id).await, 2);

    // One that is not the product's sets none of them.
    assert!(matches!(
        cmd.set_variant_costs(ALICE, &id, &[cost(&beige, Some(1)), cost("nope", Some(1))])
            .await,
        Err(CatalogError::VariantNotFound)
    ));
    let untouched = cmd.load_product_costs(&id).await.unwrap();
    assert_eq!(untouched.cost_of(Some(&beige)), Some(700));

    // One cost for everything it sells.
    cmd.set_every_cost(ALICE, &id, Some(500)).await.unwrap();
    let known = cmd.load_product_costs(&id).await.unwrap();
    assert_eq!(known.cost_of(Some(&beige)), Some(500));
    assert_eq!(known.cost_of(Some(&blue)), Some(500));
    let mug = create_product(&cmd, "Blue Mug").await;
    cmd.set_every_cost(ALICE, &mug.id, Some(300)).await.unwrap();
    let mug = cmd.load_product_costs(&mug.id).await.unwrap();
    assert_eq!(mug.cost_cents, Some(300));
}

#[tokio::test]
async fn a_product_has_sending_and_import_costs_of_its_own() {
    let cmd = command().await;
    let (id, beige, _) = harness(&cmd).await;

    cmd.set_own_costs(ALICE, &id, own(Some(0), Some(500)))
        .await
        .unwrap();
    let known = cmd.load_product_costs(&id).await.unwrap();
    assert_eq!(
        known.unit_costs(Some(&beige)),
        UnitCosts {
            cost_cents: None,
            shipping_cents: Some(0),
            import_cents: Some(500),
            ..UnitCosts::default()
        }
    );
    cmd.set_own_costs(ALICE, &id, own(Some(0), Some(500)))
        .await
        .unwrap();
    assert_eq!(cost_events(&cmd, &id).await, 1);

    // Its share of the border is an event of its own, written when it
    // moves and not otherwise.
    let with_share = OwnCosts {
        import_bps: Some(2_550),
        ..own(Some(0), Some(500))
    };
    cmd.set_own_costs(ALICE, &id, with_share).await.unwrap();
    assert_eq!(cost_events(&cmd, &id).await, 2);
    let known = cmd.load_product_costs(&id).await.unwrap();
    assert_eq!(known.own_import_bps, Some(2_550));
    assert_eq!(known.own_import_cents, Some(500));
    cmd.set_own_costs(ALICE, &id, with_share).await.unwrap();
    assert_eq!(cost_events(&cmd, &id).await, 2);
    assert!(matches!(
        cmd.set_own_costs(
            ALICE,
            &id,
            OwnCosts {
                import_bps: Some(MAX_IMPORT_BPS + 1),
                ..with_share
            }
        )
        .await,
        Err(CatalogError::InvalidImportShare)
    ));

    cmd.set_own_costs(ALICE, &id, own(None, None))
        .await
        .unwrap();
    let back = cmd.load_product_costs(&id).await.unwrap();
    assert!(back.is_empty());

    // What a supplier's read found of the border is kept apart from what
    // the merchant says, and written once.
    cmd.set_border_free(ALICE, &id, false).await.unwrap();
    assert_eq!(cost_events(&cmd, &id).await, 4);
    cmd.set_border_free(ALICE, &id, true).await.unwrap();
    cmd.set_border_free(ALICE, &id, true).await.unwrap();
    assert_eq!(cost_events(&cmd, &id).await, 5);
    let free = cmd.load_product_costs(&id).await.unwrap();
    assert!(free.border_free && free.unit_costs(None).border_free);
    cmd.set_border_free(ALICE, &id, false).await.unwrap();
    assert!(cmd.load_product_costs(&id).await.unwrap().is_empty());
    // And so is its being shipped from inside the country.
    let before = cost_events(&cmd, &id).await;
    cmd.set_shipped_inside(ALICE, &id, false).await.unwrap();
    cmd.set_shipped_inside(ALICE, &id, true).await.unwrap();
    cmd.set_shipped_inside(ALICE, &id, true).await.unwrap();
    assert_eq!(cost_events(&cmd, &id).await, before + 1);
    let inside = cmd.load_product_costs(&id).await.unwrap();
    assert!(inside.shipped_inside && inside.unit_costs(None).inside);
    cmd.set_shipped_inside(ALICE, &id, false).await.unwrap();
    assert!(cmd.load_product_costs(&id).await.unwrap().is_empty());
    // Where the shop sends it from is the merchant's word, written once.
    // It counts while no supplier's item stands behind the product, whose
    // reads say otherwise.
    let before = cost_events(&cmd, &id).await;
    cmd.set_sent_from_outside(ALICE, &id, false).await.unwrap();
    cmd.set_sent_from_outside(ALICE, &id, true).await.unwrap();
    cmd.set_sent_from_outside(ALICE, &id, true).await.unwrap();
    assert_eq!(cost_events(&cmd, &id).await, before + 1);
    let outside = cmd.load_product_costs(&id).await.unwrap();
    assert!(outside.sent_from_outside);
    assert!(outside.leaves_from_outside(false));
    assert!(outside.leaves_from_outside(true));
    let read_inside = timada_catalog::ProductCosts {
        border_free: true,
        ..outside.clone()
    };
    assert!(!read_inside.leaves_from_outside(true));
    assert!(read_inside.leaves_from_outside(false));
    cmd.set_sent_from_outside(ALICE, &id, false).await.unwrap();
    let own_goods = cmd.load_product_costs(&id).await.unwrap();
    assert!(own_goods.is_empty());
    assert!(!own_goods.leaves_from_outside(false));
    assert!(own_goods.leaves_from_outside(true));

    cmd.archive_product(ALICE, &id).await.unwrap();
    assert!(matches!(
        cmd.set_own_costs(ALICE, &id, own(Some(1), None)).await,
        Err(CatalogError::Archived)
    ));
    assert!(matches!(
        cmd.set_variant_costs(ALICE, &id, &[cost(&beige, Some(1))])
            .await,
        Err(CatalogError::Archived)
    ));
}

#[tokio::test]
async fn a_shop_says_what_a_sale_costs_it_and_grades_its_margins() {
    let cmd = command().await;
    let nothing = cmd.load_sale_costs().await.unwrap();
    assert_eq!(nothing.costs, None);
    assert_eq!(nothing.tiers(), MarginTiers::default());

    let costs = ShopCosts {
        currency: "eur".into(),
        shipping_cents: 400,
        import_cents: 500,
        import_bps: 0,
        supplier_tax_bps: 0,
        fixed_cents: 100,
        payment_fee_bps: 150,
        payment_fee_cents: 25,
        conversion_bps: 0,
    };
    cmd.set_sale_costs(ALICE, costs.clone()).await.unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert_eq!(
        known.costs,
        Some(ShopCosts {
            currency: "EUR".into(),
            ..costs.clone()
        })
    );
    let version = known.aggregate_version().unwrap();
    cmd.set_sale_costs(ALICE, costs.clone()).await.unwrap();
    let again = cmd.load_sale_costs().await.unwrap();
    assert_eq!(again.aggregate_version().unwrap(), version);

    // The border's share of the goods' value is an event of its own: one
    // more when it alone moves, and it stays through a change of the rest.
    let with_share = ShopCosts {
        currency: "EUR".into(),
        import_bps: 2_550,
        ..costs.clone()
    };
    cmd.set_sale_costs(ALICE, with_share.clone()).await.unwrap();
    let shared = cmd.load_sale_costs().await.unwrap();
    assert_eq!(shared.costs, Some(with_share.clone()));
    assert_eq!(shared.aggregate_version().unwrap(), version + 1);
    let dearer = ShopCosts {
        shipping_cents: 450,
        ..with_share.clone()
    };
    cmd.set_sale_costs(ALICE, dearer.clone()).await.unwrap();
    let moved = cmd.load_sale_costs().await.unwrap();
    assert_eq!(moved.costs, Some(dearer));
    assert_eq!(moved.aggregate_version().unwrap(), version + 2);
    assert!(matches!(
        cmd.set_sale_costs(
            ALICE,
            ShopCosts {
                import_bps: MAX_IMPORT_BPS + 1,
                ..with_share
            }
        )
        .await,
        Err(CatalogError::InvalidImportShare)
    ));
    cmd.set_sale_costs(ALICE, costs.clone()).await.unwrap();

    // And so is the tax a supplier adds on goods shipped from inside the
    // country (#887).
    let version = cmd
        .load_sale_costs()
        .await
        .unwrap()
        .aggregate_version()
        .unwrap();
    let taxed = ShopCosts {
        currency: "EUR".into(),
        supplier_tax_bps: 800,
        ..costs.clone()
    };
    cmd.set_sale_costs(ALICE, taxed.clone()).await.unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert_eq!(known.costs, Some(taxed.clone()));
    assert_eq!(known.aggregate_version().unwrap(), version + 1);
    cmd.set_sale_costs(
        ALICE,
        ShopCosts {
            fixed_cents: 120,
            ..taxed.clone()
        },
    )
    .await
    .unwrap();
    let moved = cmd.load_sale_costs().await.unwrap();
    assert_eq!(moved.costs.map(|costs| costs.supplier_tax_bps), Some(800));
    assert!(matches!(
        cmd.set_sale_costs(
            ALICE,
            ShopCosts {
                supplier_tax_bps: 10_001,
                ..taxed
            }
        )
        .await,
        Err(CatalogError::InvalidSupplierTax)
    ));
    cmd.set_sale_costs(ALICE, costs.clone()).await.unwrap();

    assert!(matches!(
        cmd.set_sale_costs(
            ALICE,
            ShopCosts {
                payment_fee_bps: 10_001,
                ..costs.clone()
            }
        )
        .await,
        Err(CatalogError::InvalidFee)
    ));
    assert!(matches!(
        cmd.set_sale_costs(
            ALICE,
            ShopCosts {
                currency: "nope".into(),
                ..costs.clone()
            }
        )
        .await,
        Err(CatalogError::InvalidCurrency)
    ));

    let tiers = MarginTiers {
        medium_from_bps: 1_500,
        high_from_bps: 3_000,
        feed_label: Some(4),
    };
    cmd.set_margin_tiers(ALICE, tiers).await.unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert_eq!(known.tiers(), tiers);
    assert!(known.costs.is_some(), "the costs stay");

    // One label says one thing: what is kept out of ads takes another.
    assert_eq!(cmd.load_feed_ads_label().await.unwrap(), None);
    assert!(matches!(
        cmd.set_feed_ads_label(ALICE, Some(4)).await,
        Err(CatalogError::FeedLabelTaken)
    ));
    assert!(matches!(
        cmd.set_feed_ads_label(ALICE, Some(5)).await,
        Err(CatalogError::InvalidFeedLabel)
    ));
    cmd.set_feed_ads_label(ALICE, Some(3)).await.unwrap();
    assert_eq!(cmd.load_feed_ads_label().await.unwrap(), Some(3));
    assert!(matches!(
        cmd.set_margin_tiers(
            ALICE,
            MarginTiers {
                feed_label: Some(3),
                ..tiers
            }
        )
        .await,
        Err(CatalogError::FeedLabelTaken)
    ));
    cmd.set_feed_ads_label(ALICE, None).await.unwrap();
    assert_eq!(cmd.load_feed_ads_label().await.unwrap(), None);
    for refused in [
        MarginTiers {
            medium_from_bps: 3_000,
            ..tiers
        },
        MarginTiers {
            high_from_bps: 10_000,
            ..tiers
        },
        MarginTiers {
            medium_from_bps: 0,
            ..tiers
        },
        MarginTiers {
            feed_label: Some(5),
            ..tiers
        },
    ] {
        assert!(matches!(
            cmd.set_margin_tiers(ALICE, refused).await,
            Err(CatalogError::InvalidMarginTiers)
        ));
    }
}

/// A shop may grade its margins before it said any cost: the stream's
/// first event is either.
/// #1106: the shop's costs told in another currency. What a country said
/// as an amount was in the one left: 4.00 € is not 4.00 $. It is
/// forgotten, the shop's usual counts for it; a share, and an amount that
/// is nothing, are the same in any currency and stay.
#[tokio::test]
async fn costs_told_in_another_currency_forget_the_amounts_each_country_said() {
    let cmd = command().await;
    let shop = ShopCosts {
        currency: "EUR".into(),
        shipping_cents: 400,
        import_cents: 500,
        payment_fee_bps: 150,
        payment_fee_cents: 25,
        ..ShopCosts::default()
    };
    cmd.set_sale_costs(ALICE, shop.clone()).await.unwrap();
    let britain = CountryCosts {
        shipping_cents: Some(400),
        import_cents: Some(0),
        payment_fee_bps: Some(325),
        conversion_bps: 200,
        ..CountryCosts::default()
    };
    cmd.set_country_costs(ALICE, "GB", britain).await.unwrap();
    // Germany says an amount and nothing else.
    let germany = CountryCosts {
        shipping_cents: Some(250),
        ..CountryCosts::default()
    };
    cmd.set_country_costs(ALICE, "DE", germany).await.unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert!(known.countries_told_in_another("eur").is_empty());
    assert_eq!(known.countries_told_in_another("USD"), ["DE", "GB"]);

    // A change within the currency leaves every country as it said.
    cmd.set_sale_costs(
        ALICE,
        ShopCosts {
            shipping_cents: 450,
            ..shop.clone()
        },
    )
    .await
    .unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert_eq!(known.countries.get("GB"), Some(&britain));
    assert_eq!(known.countries.get("DE"), Some(&germany));

    cmd.set_sale_costs(
        ALICE,
        ShopCosts {
            currency: "USD".into(),
            ..shop.clone()
        },
    )
    .await
    .unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    // The United Kingdom keeps its shares and its border of nothing; a
    // parcel sent there costs the shop's usual again, in dollars.
    assert_eq!(
        known.countries.get("GB"),
        Some(&CountryCosts {
            shipping_cents: None,
            ..britain
        })
    );
    let there = known.costs_in("GB").unwrap();
    assert_eq!(
        (there.currency.as_str(), there.shipping_cents),
        ("USD", 400)
    );
    assert_eq!((there.import_cents, there.payment_fee_bps), (0, 325));
    // Germany said nothing else: it is the shop's usual again.
    assert_eq!(known.countries.get("DE"), None);
    assert!(known.countries_told_in_another("EUR").is_empty());
}

/// A country says what a sale there costs where that is not the shop's
/// usual (#970): one event a country, whole; nothing said forgets it.
#[tokio::test]
async fn a_country_says_what_a_sale_there_costs() {
    let cmd = command().await;
    let britain = CountryCosts {
        shipping_cents: Some(250),
        import_cents: Some(0),
        payment_fee_bps: Some(325),
        conversion_bps: 200,
        ..CountryCosts::default()
    };
    // The shop's own costs come first: a country's are read against them.
    assert!(matches!(
        cmd.set_country_costs(ALICE, "gb", britain).await,
        Err(CatalogError::SaleCostsMissing)
    ));
    let shop = ShopCosts {
        currency: "EUR".into(),
        shipping_cents: 400,
        import_cents: 500,
        fixed_cents: 100,
        payment_fee_bps: 150,
        payment_fee_cents: 25,
        ..ShopCosts::default()
    };
    cmd.set_sale_costs(ALICE, shop.clone()).await.unwrap();
    let version = cmd
        .load_sale_costs()
        .await
        .unwrap()
        .aggregate_version()
        .unwrap();

    cmd.set_country_costs(ALICE, " gb ", britain).await.unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert_eq!(known.aggregate_version().unwrap(), version + 1);
    assert_eq!(known.countries.get("GB"), Some(&britain));
    let there = known.costs_in("gb").unwrap();
    assert_eq!(there.shipping_cents, 250);
    assert_eq!(there.import_cents, 0);
    assert_eq!(there.payment_fee_bps, 325);
    assert_eq!(there.payment_fee_cents, 25);
    assert_eq!(there.fixed_cents, 100);
    assert_eq!(there.conversion_bps, 200);
    // A country that said nothing, and a sale whose country is not known,
    // cost the shop's usual.
    assert_eq!(known.costs_in("DE"), Some(shop.clone()));
    assert_eq!(known.costs_for(None), Some(shop.clone()));
    assert_eq!(known.costs_for(Some("GB")), Some(there));

    // The same again writes nothing; the shop's own change leaves it.
    cmd.set_country_costs(ALICE, "GB", britain).await.unwrap();
    cmd.set_sale_costs(
        ALICE,
        ShopCosts {
            shipping_cents: 450,
            ..shop.clone()
        },
    )
    .await
    .unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert_eq!(known.aggregate_version().unwrap(), version + 2);
    assert_eq!(known.costs_in("GB").unwrap().shipping_cents, 250);
    assert_eq!(known.costs_in("DE").unwrap().shipping_cents, 450);

    for (costs, refused) in [
        (
            CountryCosts {
                payment_fee_bps: Some(MAX_FEE_BPS + 1),
                ..britain
            },
            "invalid_fee",
        ),
        (
            CountryCosts {
                import_bps: Some(MAX_IMPORT_BPS + 1),
                ..britain
            },
            "invalid_import_share",
        ),
        (
            CountryCosts {
                conversion_bps: MAX_FEE_BPS + 1,
                ..britain
            },
            "invalid_conversion",
        ),
    ] {
        let err = cmd.set_country_costs(ALICE, "GB", costs).await.unwrap_err();
        assert_eq!(err.code(), Some(refused));
    }
    assert!(matches!(
        cmd.set_country_costs(ALICE, "GBR", britain).await,
        Err(CatalogError::InvalidCountry)
    ));

    // Nothing said: the shop's usual again, and once only.
    cmd.set_country_costs(ALICE, "GB", CountryCosts::default())
        .await
        .unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert!(known.countries.is_empty());
    assert_eq!(known.aggregate_version().unwrap(), version + 3);
    cmd.set_country_costs(ALICE, "GB", CountryCosts::default())
        .await
        .unwrap();
    let again = cmd.load_sale_costs().await.unwrap();
    assert_eq!(again.aggregate_version().unwrap(), version + 3);
}

/// What a supplier asks for a product delivered to a country is kept apart
/// from its own costs, a stream a product and a country (#970).
#[tokio::test]
async fn a_supplier_s_read_says_what_a_product_costs_in_a_country() {
    let cmd = command().await;
    let (product_id, beige, blue) = harness(&cmd).await;
    cmd.set_variant_costs(
        ALICE,
        &product_id,
        &[cost(&beige, Some(400)), cost(&blue, Some(420))],
    )
    .await
    .unwrap();
    let read = |beige_cents: u64| SupplierCosts {
        currency: "eur".into(),
        costs: vec![unit_cost(Some(&beige), beige_cents)],
        border_free: false,
        shipped_inside: false,
    };
    assert_eq!(
        cmd.load_supplier_costs(&product_id, "GB").await.unwrap(),
        None
    );
    assert!(
        cmd.record_supplier_costs("aliexpress", &product_id, "gb", read(310), 100)
            .await
            .unwrap()
    );
    let there = cmd
        .load_supplier_costs(&product_id, "GB")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(there.currency, "EUR");
    assert_eq!(there.cost_of(Some(&beige)), Some(310));
    // In that country: the beige at what the supplier asks there, the blue,
    // which it does not quote there, without a cost.
    let british = cmd.load_product_costs_in(&product_id, "gb").await.unwrap();
    assert_eq!(british.cost_of(Some(&beige)), Some(310));
    assert_eq!(british.cost_of(Some(&blue)), None);
    // Everywhere else, and at home, its own.
    let own = cmd.load_product_costs(&product_id).await.unwrap();
    assert_eq!(own.cost_of(Some(&beige)), Some(400));
    assert_eq!(
        cmd.load_product_costs_in(&product_id, "DE").await.unwrap(),
        own
    );

    // Within the tolerance of what is kept: nothing written. Past it, or
    // at another border, a new read.
    assert!(
        !cmd.record_supplier_costs("aliexpress", &product_id, "GB", read(313), 100)
            .await
            .unwrap()
    );
    assert!(
        cmd.record_supplier_costs("aliexpress", &product_id, "GB", read(330), 100)
            .await
            .unwrap()
    );
    assert!(
        cmd.record_supplier_costs(
            "aliexpress",
            &product_id,
            "GB",
            SupplierCosts {
                border_free: true,
                ..read(330)
            },
            100
        )
        .await
        .unwrap()
    );
    assert!(
        cmd.load_product_costs_in(&product_id, "GB")
            .await
            .unwrap()
            .border_free
    );

    // The supplier no longer delivers there: the product's own again.
    cmd.forget_supplier_costs("aliexpress", &product_id, "GB")
        .await
        .unwrap();
    cmd.forget_supplier_costs("aliexpress", &product_id, "GB")
        .await
        .unwrap();
    assert_eq!(
        cmd.load_product_costs_in(&product_id, "GB").await.unwrap(),
        own
    );
    // A country nothing was kept for has nothing to forget.
    cmd.forget_supplier_costs("aliexpress", &product_id, "US")
        .await
        .unwrap();
}

#[tokio::test]
async fn the_tiers_may_come_before_the_costs() {
    let cmd = command().await;
    let tiers = MarginTiers {
        medium_from_bps: 1_000,
        high_from_bps: 2_000,
        feed_label: None,
    };
    cmd.set_margin_tiers(ALICE, tiers).await.unwrap();
    cmd.set_sale_costs(
        ALICE,
        ShopCosts {
            currency: "EUR".into(),
            ..ShopCosts::default()
        },
    )
    .await
    .unwrap();
    let known = cmd.load_sale_costs().await.unwrap();
    assert_eq!(known.tiers(), tiers);
    assert_eq!(known.costs.unwrap().currency, "EUR");
}

/// The rows a feed grades its margins from follow the cost streams, and go
/// with the costs and with the product.
#[tokio::test]
async fn the_rows_carry_the_costs_to_the_feed() {
    let (executor, pool) = executor_with_pool().await;
    let cmd = Command::new(executor.clone(), TENANT);
    let catch_up = async || {
        read_model_subscription::<evento::Turso>(pool.clone())
            .run_once(&executor)
            .await
            .unwrap();
    };
    let (id, beige, _) = harness(&cmd).await;
    cmd.publish_product(ALICE, &id).await.unwrap();
    cmd.set_variant_costs(ALICE, &id, &[cost(&beige, Some(700))])
        .await
        .unwrap();
    cmd.set_own_costs(ALICE, &id, own(Some(250), None))
        .await
        .unwrap();
    let mug = create_product(&cmd, "Blue Mug").await;
    cmd.price_product(ALICE, &mug.id, 1250, "EUR")
        .await
        .unwrap();
    cmd.publish_product(ALICE, &mug.id).await.unwrap();
    catch_up().await;

    let wanted = cmd.load_product_costs(&id).await.unwrap();
    assert_eq!(product_costs(&pool, TENANT, &id).await.unwrap(), wanted);
    let page = feed_products(&pool, TENANT, None, 10).await.unwrap();
    let of = |product_id: &str| page.iter().find(|p| p.id == product_id).unwrap();
    assert_eq!(of(&id).costs, wanted);
    assert_eq!(of(&id).costs.unit_costs(Some(&beige)).cost_cents, Some(700));
    assert!(of(&mug.id).costs.is_empty(), "nothing said, no row");

    // What a supplier asks for it delivered to a country has a row of its
    // own, which the feed of that country grades it with (#970).
    let there = SupplierCosts {
        currency: "EUR".into(),
        costs: vec![unit_cost(Some(&beige), 610)],
        border_free: true,
        shipped_inside: false,
    };
    cmd.record_supplier_costs("aliexpress", &id, "GB", there.clone(), 0)
        .await
        .unwrap();
    catch_up().await;
    assert_eq!(
        timada_catalog::supplier_costs(&pool, TENANT, &id, "GB")
            .await
            .unwrap(),
        Some(there.clone())
    );
    assert_eq!(
        timada_catalog::supplier_costs(&pool, TENANT, &id, "DE")
            .await
            .unwrap(),
        None
    );
    // Every country a read said something of, for one product.
    assert_eq!(
        timada_catalog::supplier_costs_by_country(&pool, TENANT, &id)
            .await
            .unwrap(),
        vec![("GB".to_owned(), there.clone())]
    );
    assert!(
        timada_catalog::supplier_costs_by_country(&pool, TENANT, &mug.id)
            .await
            .unwrap()
            .is_empty()
    );
    let british = of(&id).clone().costed_in(&there);
    assert_eq!(british.costs.unit_costs(Some(&beige)).cost_cents, Some(610));
    assert!(british.costs.border_free);
    assert_eq!(british.costs.own_shipping_cents, Some(250));
    cmd.forget_supplier_costs("aliexpress", &id, "GB")
        .await
        .unwrap();
    catch_up().await;
    assert_eq!(
        timada_catalog::supplier_costs(&pool, TENANT, &id, "GB")
            .await
            .unwrap(),
        None
    );

    // Costs forgotten leave no row behind.
    cmd.set_variant_costs(ALICE, &id, &[cost(&beige, None)])
        .await
        .unwrap();
    cmd.set_own_costs(ALICE, &id, own(None, None))
        .await
        .unwrap();
    cmd.set_cost(ALICE, &mug.id, Some(400)).await.unwrap();
    catch_up().await;
    let rows: Vec<(String,)> = pool
        .fetch_all(
            "SELECT product_id FROM catalog_product_costs WHERE tenant_id = ?1",
            (TENANT,),
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![(mug.id.clone(),)]);

    // A deleted product takes its row with it.
    cmd.delete_product(ALICE, &mug.id).await.unwrap();
    catch_up().await;
    assert!(
        product_costs(&pool, TENANT, &mug.id)
            .await
            .unwrap()
            .is_empty()
    );
}
