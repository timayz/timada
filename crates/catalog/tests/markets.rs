mod common;

use common::*;
use timada_catalog::{
    CatalogError, Command, CountryAmount, DefineVariant, HandPrice, MAX_MARKETS, Market,
    OptionSelection, PriceBasis, PriceEnding, SAME_PRICE_BPS, WorkedPrices,
};

fn pounds() -> Market {
    Market {
        country: "GB".into(),
        currency: "GBP".into(),
        multiplier_bps: SAME_PRICE_BPS,
        ending: PriceEnding::Ninety,
    }
}

fn typed(variant_id: Option<&str>, amount_cents: Option<u64>) -> HandPrice {
    HandPrice {
        variant_id: variant_id.map(str::to_owned),
        amount_cents,
        compare_at_cents: None,
    }
}

/// What the saga keeps for a product in `market`, at 0.8671 pound a euro.
async fn work_out(cmd: &Command<evento::Turso>, product_id: &str, market: &Market) -> bool {
    let product = cmd.load_product(product_id).await.unwrap().unwrap();
    let shop = product.shop_amounts();
    let amounts = market
        .work_out(&shop, |cents| Some(cents * 8671 / 10_000))
        .unwrap();
    cmd.keep_worked_prices(
        "saga",
        product_id,
        WorkedPrices {
            country: market.country.clone(),
            currency: market.currency.clone(),
            amounts,
            basis: PriceBasis {
                currency: product.currency().unwrap().to_owned(),
                amounts: shop,
                multiplier_bps: market.multiplier_bps,
                ending: market.ending.as_str().to_owned(),
                rate_micros: 867_100,
                rate_day: "2026-12-24".into(),
            },
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_shop_opens_changes_and_closes_a_market() {
    let cmd = command().await;
    assert!(cmd.load_markets().await.unwrap().is_empty());

    cmd.open_market(
        ALICE,
        Market {
            country: " gb ".into(),
            currency: "gbp".into(),
            ..pounds()
        },
    )
    .await
    .unwrap();
    assert_eq!(cmd.load_markets().await.unwrap(), vec![pounds()]);
    // The same again writes nothing; another rule replaces the first.
    cmd.open_market(ALICE, pounds()).await.unwrap();
    let dearer = Market {
        multiplier_bps: 11_000,
        ending: PriceEnding::Whole,
        ..pounds()
    };
    cmd.open_market(ALICE, dearer.clone()).await.unwrap();
    assert_eq!(cmd.load_markets().await.unwrap(), vec![dearer]);

    for (market, refused) in [
        (
            Market {
                country: "GBR".into(),
                ..pounds()
            },
            CatalogError::InvalidCountry,
        ),
        (
            Market {
                currency: "JPY".into(),
                ..pounds()
            },
            CatalogError::InvalidCurrency,
        ),
        (
            Market {
                multiplier_bps: 4_999,
                ..pounds()
            },
            CatalogError::InvalidMarketMultiplier,
        ),
    ] {
        let err = cmd.open_market(ALICE, market).await.unwrap_err();
        assert_eq!(err.code(), refused.code());
    }

    cmd.close_market(ALICE, "GB").await.unwrap();
    cmd.close_market(ALICE, "GB").await.unwrap();
    assert!(cmd.load_markets().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_shop_prices_a_bounded_number_of_countries_apart() {
    let cmd = command().await;
    let letters = (b'A'..=b'Z').map(char::from);
    let countries: Vec<String> = letters
        .clone()
        .flat_map(|first| {
            letters
                .clone()
                .map(move |second| format!("{first}{second}"))
        })
        .take(MAX_MARKETS + 1)
        .collect();
    for country in &countries[..MAX_MARKETS] {
        cmd.open_market(
            ALICE,
            Market {
                country: country.clone(),
                ..pounds()
            },
        )
        .await
        .unwrap();
    }
    let err = cmd
        .open_market(
            ALICE,
            Market {
                country: countries[MAX_MARKETS].clone(),
                ..pounds()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CatalogError::TooManyMarkets));
    // One already open still changes.
    cmd.open_market(
        ALICE,
        Market {
            country: countries[0].clone(),
            ending: PriceEnding::Whole,
            ..pounds()
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_country_price_is_worked_out_once_and_kept() {
    let cmd = command().await;
    let mug = create_product(&cmd, "Blue Mug").await;
    let id = mug.id.as_str();
    cmd.price_product(ALICE, id, 4990, "EUR").await.unwrap();

    // No market yet: nothing to keep.
    assert!(!work_out(&cmd, id, &pounds()).await);
    cmd.open_market(ALICE, pounds()).await.unwrap();
    assert!(work_out(&cmd, id, &pounds()).await);
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.currency, "GBP");
    // 49.90 € at 0.8671 is 43.27 £, sold 43.90 £.
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 4390);
    assert!(!held.is_by_hand(None));

    // Same amounts, same rule: the prices stand whatever the rate became.
    let product = cmd.load_product(id).await.unwrap().unwrap();
    let kept = cmd
        .keep_worked_prices(
            "saga",
            id,
            WorkedPrices {
                country: "GB".into(),
                currency: "GBP".into(),
                amounts: vec![CountryAmount {
                    variant_id: None,
                    amount_cents: 4590,
                    compare_at_cents: None,
                }],
                basis: PriceBasis {
                    currency: "EUR".into(),
                    amounts: product.shop_amounts(),
                    multiplier_bps: SAME_PRICE_BPS,
                    ending: "90".into(),
                    rate_micros: 910_000,
                    rate_day: "2027-01-10".into(),
                },
            },
        )
        .await
        .unwrap();
    assert!(!kept);

    // The shop's price moves: the country's is worked out again.
    cmd.price_product(ALICE, id, 5990, "EUR").await.unwrap();
    assert!(work_out(&cmd, id, &pounds()).await);
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 5290);

    // So does it when the market's rule does.
    let whole = Market {
        ending: PriceEnding::Whole,
        ..pounds()
    };
    cmd.open_market(ALICE, whole.clone()).await.unwrap();
    // Worked out by the rule the market had before: not kept.
    assert!(!work_out(&cmd, id, &pounds()).await);
    assert!(work_out(&cmd, id, &whole).await);
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 5200);
}

#[tokio::test]
async fn a_price_typed_for_a_country_stands_before_the_one_worked_out() {
    let cmd = command().await;
    let mug = create_product(&cmd, "Blue Mug").await;
    let id = mug.id.as_str();
    cmd.price_product(ALICE, id, 4990, "EUR").await.unwrap();

    // Not a market: nothing to type.
    let err = cmd
        .set_country_prices(ALICE, id, "GB", &[typed(None, Some(3999))])
        .await
        .unwrap_err();
    assert!(matches!(err, CatalogError::MarketNotFound));

    cmd.open_market(ALICE, pounds()).await.unwrap();
    assert!(work_out(&cmd, id, &pounds()).await);
    cmd.set_country_prices(ALICE, id, "gb", &[typed(None, Some(3999))])
        .await
        .unwrap();
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 3999);
    assert!(held.is_by_hand(None));

    // The shop's price moves: the typed one stays.
    cmd.price_product(ALICE, id, 5990, "EUR").await.unwrap();
    assert!(work_out(&cmd, id, &pounds()).await);
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 3999);

    // A reduction is shown against a price above.
    let reduced = HandPrice {
        compare_at_cents: Some(3999),
        ..typed(None, Some(3999))
    };
    let err = cmd
        .set_country_prices(ALICE, id, "GB", std::slice::from_ref(&reduced))
        .await
        .unwrap_err();
    assert!(matches!(err, CatalogError::InvalidCountryCompareAt));
    cmd.set_country_prices(
        ALICE,
        id,
        "GB",
        &[HandPrice {
            compare_at_cents: Some(4999),
            ..reduced
        }],
    )
    .await
    .unwrap();
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.amount_of(None).unwrap().compare_at_cents, Some(4999));

    // Left to the rule again.
    cmd.set_country_prices(ALICE, id, "GB", &[typed(None, None)])
        .await
        .unwrap();
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 5290);
    assert!(!held.is_by_hand(None));

    // A variant the product does not have.
    let err = cmd
        .set_country_prices(ALICE, id, "GB", &[typed(Some("nope"), Some(100))])
        .await
        .unwrap_err();
    assert!(matches!(err, CatalogError::VariantNotFound));
}

/// A reduction in a country is measured from what its shoppers were asked
/// over the thirty days before its price there began, as the shop's own
/// is: also one announced after the price was lowered, and never from what
/// a draft would have cost.
#[tokio::test]
async fn a_reduction_in_a_country_is_measured_from_what_it_was_shown() {
    let cmd = command().await;
    let mug = create_product(&cmd, "Blue Mug").await;
    let id = mug.id.as_str();
    cmd.price_product(ALICE, id, 4990, "EUR").await.unwrap();
    cmd.open_market(ALICE, pounds()).await.unwrap();
    // The most a reduction there is measured from, at a price of `cents`.
    let most = async |cents: u64| {
        let product = cmd.load_product(id).await.unwrap().unwrap();
        let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
        held.compare_at_ceiling(None, cents, product.updated_at, product.on_sale_since(None))
    };
    let typed_at = async |cents: u64, compare_at_cents: Option<u64>| {
        let price = HandPrice {
            compare_at_cents,
            ..typed(None, Some(cents))
        };
        cmd.set_country_prices(ALICE, id, "GB", &[price])
            .await
            .unwrap();
    };

    // A draft costs 43.90 £ there from the day it is priced, then 39.99 £:
    // nobody was asked either.
    assert!(work_out(&cmd, id, &pounds()).await);
    typed_at(3999, None).await;
    assert_eq!(most(2999).await, Some(2999));
    // On sale: shoppers there pay 39.99 £, and never paid 43.90 £.
    cmd.publish_product(ALICE, id).await.unwrap();
    assert_eq!(most(2999).await, Some(3999));
    // A price counts once it stood a second past the one it went on sale
    // in: what the store's clock tells apart.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    // The price it has is no reduction of itself.
    assert_eq!(most(3999).await, Some(3999));

    // Lowered: a reduction said after is measured from 39.99 £ still, and
    // a further one from the 29.99 £ asked since.
    typed_at(2999, None).await;
    assert_eq!(most(2999).await, Some(3999));
    assert_eq!(most(2499).await, Some(2999));
    // While one is on, it goes on from what it was measured from.
    typed_at(2999, Some(3999)).await;
    assert_eq!(most(2499).await, Some(3999));

    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.compare_at_ceiling(Some("nope"), 100, 0, Some(0)), None);
    // In another currency since: nothing there was ever asked in it.
    let euros = Market {
        currency: "EUR".into(),
        ..pounds()
    };
    cmd.open_market(ALICE, euros).await.unwrap();
    typed_at(3499, None).await;
    assert_eq!(most(2999).await, Some(3499));
}

#[tokio::test]
async fn a_market_that_changes_currency_forgets_its_prices() {
    let cmd = command().await;
    let mug = create_product(&cmd, "Blue Mug").await;
    let id = mug.id.as_str();
    cmd.price_product(ALICE, id, 4990, "EUR").await.unwrap();
    cmd.open_market(ALICE, pounds()).await.unwrap();
    cmd.set_country_prices(ALICE, id, "GB", &[typed(None, Some(3999))])
        .await
        .unwrap();

    let euros = Market {
        currency: "EUR".into(),
        ..pounds()
    };
    cmd.open_market(ALICE, euros.clone()).await.unwrap();
    // What it holds is in pounds: no price of the market any more.
    assert!(cmd.load_market_price(id, &euros).await.unwrap().is_none());
    let product = cmd.load_product(id).await.unwrap().unwrap();
    let shop = product.shop_amounts();
    let amounts = euros.work_out(&shop, Some).unwrap();
    assert!(
        cmd.keep_worked_prices(
            "saga",
            id,
            WorkedPrices {
                country: "GB".into(),
                currency: "EUR".into(),
                amounts,
                basis: PriceBasis {
                    currency: "EUR".into(),
                    amounts: shop,
                    multiplier_bps: SAME_PRICE_BPS,
                    ending: "90".into(),
                    rate_micros: 1_000_000,
                    rate_day: String::new(),
                },
            },
        )
        .await
        .unwrap()
    );
    let held = cmd.load_market_price(id, &euros).await.unwrap().unwrap();
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 4990);
    assert!(held.by_hand.is_empty());
}

#[tokio::test]
async fn each_variant_has_its_price_in_a_country() {
    let cmd = command().await;
    let harness = create_product(&cmd, "Cat Harness").await;
    let id = harness.id.as_str();
    let colour = cmd
        .define_option(ALICE, id, "Colour", vec!["Beige".into(), "Blue".into()])
        .await
        .unwrap();
    let mut variants = Vec::new();
    for (value, amount_cents) in [("Beige", 1990), ("Blue", 2490)] {
        variants.push(
            cmd.define_variant(
                ALICE,
                id,
                DefineVariant {
                    selections: vec![OptionSelection {
                        option_id: colour.clone(),
                        value: value.to_owned(),
                    }],
                    sku: None,
                    amount_cents,
                    currency: "EUR".into(),
                    image_id: None,
                },
            )
            .await
            .unwrap(),
        );
    }
    cmd.open_market(ALICE, pounds()).await.unwrap();
    assert!(work_out(&cmd, id, &pounds()).await);
    // The product itself is not a thing to price once it has variants.
    let err = cmd
        .set_country_prices(ALICE, id, "GB", &[typed(None, Some(1500))])
        .await
        .unwrap_err();
    assert!(matches!(err, CatalogError::VariantNotFound));
    cmd.set_country_prices(ALICE, id, "GB", &[typed(Some(&variants[1]), Some(1999))])
        .await
        .unwrap();
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    // 19.90 € is 17.26 £, sold 17.90 £; the blue one as typed.
    assert_eq!(
        held.amount_of(Some(&variants[0])).unwrap().amount_cents,
        1790
    );
    assert_eq!(
        held.amount_of(Some(&variants[1])).unwrap().amount_cents,
        1999
    );
    assert!(held.is_by_hand(Some(&variants[1])));
    assert!(!held.is_by_hand(Some(&variants[0])));
}

/// What the supplier's read keeps for a product in `market`: `amounts` in
/// euros, what the shop's rule makes of the item delivered there.
async fn work_out_from_cost(
    cmd: &Command<evento::Turso>,
    product_id: &str,
    market: &Market,
    amounts: Vec<CountryAmount>,
) -> bool {
    let worked = market
        .work_out(&amounts, |cents| Some(cents * 8671 / 10_000))
        .unwrap();
    cmd.keep_cost_prices(
        "supplier",
        product_id,
        WorkedPrices {
            country: market.country.clone(),
            currency: market.currency.clone(),
            amounts: worked,
            basis: PriceBasis {
                currency: "EUR".into(),
                amounts,
                multiplier_bps: market.multiplier_bps,
                ending: market.ending.as_str().to_owned(),
                rate_micros: 867_100,
                rate_day: "2026-12-24".into(),
            },
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_market_starts_from_the_suppliers_cost_once_the_shop_says_so() {
    let cmd = command().await;
    let mug = create_product(&cmd, "Mug").await;
    let id = mug.id.as_str();
    cmd.price_product(ALICE, id, 4990, "EUR").await.unwrap();
    let dearer = |cents: u64| {
        vec![CountryAmount {
            variant_id: None,
            amount_cents: cents,
            compare_at_cents: None,
        }]
    };

    // A country that is no market has nothing to start from.
    let err = cmd
        .set_market_cost_basis(ALICE, "GB", true)
        .await
        .unwrap_err();
    assert!(matches!(err, CatalogError::MarketNotFound));
    cmd.open_market(ALICE, pounds()).await.unwrap();
    assert!(work_out(&cmd, id, &pounds()).await);
    // From the shop's price while the shop said nothing else.
    assert!(!work_out_from_cost(&cmd, id, &pounds(), dearer(5990)).await);
    assert!(cmd.load_cost_based_markets().await.unwrap().is_empty());

    cmd.set_market_cost_basis(ALICE, "gb", true).await.unwrap();
    cmd.set_market_cost_basis(ALICE, "GB", true).await.unwrap();
    assert_eq!(cmd.load_cost_based_markets().await.unwrap(), ["GB"]);
    // 59.90 € is 51.93 £, sold 52.90 £; the same amounts again write
    // nothing.
    assert!(work_out_from_cost(&cmd, id, &pounds(), dearer(5990)).await);
    assert!(!work_out_from_cost(&cmd, id, &pounds(), dearer(5990)).await);
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert!(held.from_cost);
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 5290);
    // A typed price still stands before it.
    cmd.set_country_prices(ALICE, id, "GB", &[typed(None, Some(4999))])
        .await
        .unwrap();
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 4999);
    cmd.set_country_prices(ALICE, id, "GB", &[typed(None, None)])
        .await
        .unwrap();

    // Back to the shop's price: worked out from it again, even though the
    // prices held came from other amounts of the same rule.
    cmd.set_market_cost_basis(ALICE, "GB", false).await.unwrap();
    assert!(cmd.load_cost_based_markets().await.unwrap().is_empty());
    assert!(work_out(&cmd, id, &pounds()).await);
    let held = cmd.load_country_price(id, "GB").await.unwrap().unwrap();
    assert!(!held.from_cost);
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 4390);

    // A market closed and opened again starts from the shop's price.
    cmd.set_market_cost_basis(ALICE, "GB", true).await.unwrap();
    cmd.close_market(ALICE, "GB").await.unwrap();
    cmd.open_market(ALICE, pounds()).await.unwrap();
    assert!(cmd.load_cost_based_markets().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_market_opened_from_the_suppliers_cost_is_one_write() {
    let cmd = command().await;
    cmd.open_market_from(ALICE, pounds(), true).await.unwrap();
    assert_eq!(cmd.load_markets().await.unwrap(), [pounds()]);
    assert_eq!(cmd.load_cost_based_markets().await.unwrap(), ["GB"]);
    // Said again, and with the rule or the basis alone moved.
    cmd.open_market_from(ALICE, pounds(), true).await.unwrap();
    let dearer = Market {
        multiplier_bps: 12_000,
        ..pounds()
    };
    cmd.open_market_from(ALICE, dearer.clone(), true)
        .await
        .unwrap();
    assert_eq!(cmd.load_cost_based_markets().await.unwrap(), ["GB"]);
    cmd.open_market_from(ALICE, dearer.clone(), false)
        .await
        .unwrap();
    assert_eq!(cmd.load_markets().await.unwrap(), [dearer]);
    assert!(cmd.load_cost_based_markets().await.unwrap().is_empty());
}
