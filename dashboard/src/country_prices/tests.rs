use evento::{Evento, Turso};
use timada_catalog::{CreateProduct, HandPrice, PriceEnding, SAME_PRICE_BPS};
use timada_invoicing::rates::RateTable;

use super::*;

const ALICE: &str = "user-alice";
const TENANT: &str = "acme";
/// 2026-06-15T12:00:00Z.
const NOW: u64 = 1_781_524_800;

/// 0.8671 pounds and 1.25 dollars a euro, as published on the day of `NOW`.
fn rates() -> RateTable {
    RateTable::from_ecb_xml(&format!(
        "<Envelope><Cube>
        <Cube time='{}'><Cube currency='USD' rate='1.2500'/><Cube currency='GBP' rate='0.8671'/></Cube>
        </Cube></Envelope>",
        timada_core::civil::format_date(NOW)
    ))
    .unwrap()
}

/// A store with the catalog's read model, and its two handles.
async fn store() -> (Turso, Executor, Db) {
    let turso = Turso::in_memory_concurrent().await.unwrap();
    let mut conn = turso.connect().unwrap();
    timada_catalog::MIGRATIONS
        .to_latest(&mut conn)
        .await
        .map_err(|(_, err)| err)
        .unwrap();
    // A market's pass asks which products are linked to the supplier.
    timada_aliexpress::MIGRATIONS
        .to_latest(&mut conn)
        .await
        .map_err(|(_, err)| err)
        .unwrap();
    timada_aliexpress::NODE_MIGRATIONS
        .to_latest(&mut conn)
        .await
        .map_err(|(_, err)| err)
        .unwrap();
    (turso.clone(), Evento::new(turso.clone()), Db::from(turso))
}

async fn read_models(turso: &Turso) {
    timada_catalog::read_model_subscription::<Turso>(Db::from(turso.clone()))
        .run_once(turso)
        .await
        .unwrap();
}

fn market(country: &str, currency: &str, ending: PriceEnding) -> Market {
    Market {
        country: country.to_owned(),
        currency: currency.to_owned(),
        multiplier_bps: SAME_PRICE_BPS,
        ending,
    }
}

async fn product(catalog: &timada_catalog::Command<Executor>, name: &str, cents: u64) -> String {
    let product = catalog
        .create_product(
            ALICE,
            CreateProduct {
                name: name.to_owned(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product(ALICE, &product.id, cents, "EUR")
        .await
        .unwrap();
    product.id
}

async fn price_in(
    catalog: &timada_catalog::Command<Executor>,
    product_id: &str,
    country: &str,
) -> Option<u64> {
    catalog
        .load_country_price(product_id, country)
        .await
        .unwrap()
        .and_then(|held| held.amount_of(None).map(|amount| amount.amount_cents))
}

#[tokio::test]
async fn one_currency_is_worth_another_through_the_euro() {
    let rates = rates();
    let day = timada_core::civil::format_date(NOW);
    let pounds = cross(&rates, "EUR", "GBP", &day).await.unwrap();
    assert_eq!(pounds.micros, 867_100);
    assert_eq!(pounds.day, day);
    assert_eq!(pounds.convert(4990), Some(4327));
    // 1.25 dollars a euro and 0.8671 pounds a euro: 0.69368 pounds a dollar.
    let from_dollars = cross(&rates, "USD", "GBP", &day).await.unwrap();
    assert_eq!(from_dollars.micros, 693_680);
    assert_eq!(
        cross(&rates, "GBP", "EUR", &day).await.unwrap().micros,
        // 1 / 0.8671 is 1.1532695…
        1_153_270
    );
    let same = cross(&rates, "EUR", "EUR", &day).await.unwrap();
    assert_eq!((same.micros, same.day.as_str()), (1_000_000, ""));
    assert_eq!(
        cross(&rates, "EUR", "SEK", &day).await,
        Err(NoCross::NoSuchCurrency("SEK".to_owned()))
    );
    assert!(matches!(
        cross(&RateTable::default(), "EUR", "GBP", &day).await,
        Err(NoCross::Unavailable(_))
    ));
}

#[tokio::test]
async fn a_product_is_priced_in_each_market_and_keeps_its_price() {
    let (_, store, _) = store().await;
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
    let mug = product(&catalog, "Mug", 4990).await;
    let rates = rates();

    // No market: nothing is worked out.
    work_out(&store, &rates, TENANT, &mug, None, NOW, false)
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, None);

    catalog
        .open_market(ALICE, market("GB", "GBP", PriceEnding::Ninety))
        .await
        .unwrap();
    catalog
        .open_market(ALICE, market("US", "USD", PriceEnding::NinetyNine))
        .await
        .unwrap();
    // Germany in euros, a tenth dearer, on whole prices.
    catalog
        .open_market(
            ALICE,
            Market {
                multiplier_bps: 11_000,
                ..market("DE", "EUR", PriceEnding::Whole)
            },
        )
        .await
        .unwrap();
    work_out(&store, &rates, TENANT, &mug, None, NOW, false)
        .await
        .unwrap();
    // 49.90 € is 43.27 £, sold 43.90 £; 62.38 $, sold 62.99 $; 54.89 €,
    // sold 55 € in Germany.
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(4390));
    assert_eq!(price_in(&catalog, &mug, "US").await, Some(6299));
    assert_eq!(price_in(&catalog, &mug, "DE").await, Some(5500));
    let held = catalog
        .load_country_price(&mug, "GB")
        .await
        .unwrap()
        .unwrap();
    let basis = held.basis.unwrap();
    assert_eq!(
        (basis.rate_micros, basis.rate_day.as_str()),
        (867_100, "2026-06-15")
    );

    // The pound moves: the price does not.
    let mut later = RateTable::default();
    later.insert("2026-06-16", "GBP", "0.9500");
    later.insert("2026-06-16", "USD", "1.2500");
    work_out(&store, &later, TENANT, &mug, None, NOW + 86_400, false)
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(4390));

    // The shop's price moves: the countries' follow, at the day's rate.
    catalog
        .price_product(ALICE, &mug, 5990, "EUR")
        .await
        .unwrap();
    work_out(
        &store,
        &later,
        TENANT,
        &mug,
        Some("GB"),
        NOW + 86_400,
        false,
    )
    .await
    .unwrap();
    // 59.90 € at 0.95 is 56.91 £, sold 57.90 £.
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5790));
    // Only the country asked for.
    assert_eq!(price_in(&catalog, &mug, "US").await, Some(6299));
}

#[tokio::test]
async fn a_typed_price_stays_and_rates_out_of_reach_fail_the_pass() {
    let (_, store, _) = store().await;
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
    let mug = product(&catalog, "Mug", 4990).await;
    catalog
        .open_market(ALICE, market("GB", "GBP", PriceEnding::Ninety))
        .await
        .unwrap();
    catalog
        .set_country_prices(
            ALICE,
            &mug,
            "GB",
            &[HandPrice {
                variant_id: None,
                amount_cents: Some(3999),
                compare_at_cents: None,
            }],
        )
        .await
        .unwrap();

    // No rates read: the pass fails, to be run again.
    let nothing = RateTable::default();
    assert!(
        work_out(&store, &nothing, TENANT, &mug, None, NOW, false)
            .await
            .is_err()
    );

    work_out(&store, &rates(), TENANT, &mug, None, NOW, false)
        .await
        .unwrap();
    let held = catalog
        .load_country_price(&mug, "GB")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 3999);
    assert_eq!(held.worked[0].amount_cents, 4390);

    // A currency the Bank has no rate for is left to be typed.
    catalog
        .open_market(ALICE, market("SE", "SEK", PriceEnding::Nine))
        .await
        .unwrap();
    work_out(&store, &rates(), TENANT, &mug, None, NOW, false)
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "SE").await, None);
}

#[tokio::test]
async fn a_market_that_opens_prices_the_whole_catalog() {
    let (turso, store, db) = store().await;
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
    let mug = product(&catalog, "Mug", 4990).await;
    let cup = product(&catalog, "Cup", 990).await;
    // Not priced yet: nothing to work out.
    let draft = catalog
        .create_product(
            ALICE,
            CreateProduct {
                name: "Draft".to_owned(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .open_market(ALICE, market("GB", "GBP", PriceEnding::Ninety))
        .await
        .unwrap();
    read_models(&turso).await;

    work_out_market(&store, &db, &rates(), TENANT, "GB", NOW)
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(4390));
    // 9.90 € is 8.58 £, sold 8.90 £.
    assert_eq!(price_in(&catalog, &cup, "GB").await, Some(890));
    assert_eq!(price_in(&catalog, &draft.id, "GB").await, None);
}

#[tokio::test]
async fn a_linked_product_is_priced_from_the_suppliers_cost_where_the_market_says_so() {
    let (_, store, _) = store().await;
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
    let mug = product(&catalog, "Mug", 4990).await;
    let pounds = market("GB", "GBP", PriceEnding::Ninety);
    catalog.open_market(ALICE, pounds.clone()).await.unwrap();
    let rates = rates();
    // What the shop's rule makes of the mug delivered to the United
    // Kingdom: 59.90 €, dearer than at home.
    let there = |cents: u64| {
        vec![CountryAmount {
            variant_id: None,
            amount_cents: cents,
            compare_at_cents: None,
        }]
    };
    let from_cost = async |cents: u64, rates: &RateTable| {
        work_out_from_cost(
            &store,
            rates,
            TENANT,
            &mug,
            &pounds,
            "EUR",
            there(cents),
            NOW,
        )
        .await
        .unwrap()
    };

    // The market starts from the shop's price: the supplier's cost there
    // changes nothing.
    work_out(&store, &rates, TENANT, &mug, None, NOW, false)
        .await
        .unwrap();
    assert!(!from_cost(5990, &rates).await);
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(4390));

    catalog
        .set_market_cost_basis(ALICE, "GB", true)
        .await
        .unwrap();
    // 59.90 € is 51.94 £, sold 52.90 £, once.
    assert!(from_cost(5990, &rates).await);
    assert!(!from_cost(5990, &rates).await);
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5290));
    // The pound moves: the price does not.
    let mut later = RateTable::default();
    later.insert("2026-06-15", "GBP", "0.5000");
    assert!(!from_cost(5990, &later).await);
    // Rates out of reach leave the prices to the next read.
    assert!(!from_cost(6990, &RateTable::default()).await);
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5290));

    // The shop's own price moves: a linked product's price there stays
    // the supplier's reads' to work out.
    catalog
        .price_product(ALICE, &mug, 3990, "EUR")
        .await
        .unwrap();
    work_out(&store, &rates, TENANT, &mug, None, NOW, true)
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5290));
    // One no longer linked follows the shop's price again: 39.90 € is
    // 34.60 £, sold 34.90 £.
    work_out(&store, &rates, TENANT, &mug, None, NOW, false)
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(3490));

    // The cost there moves: the price follows.
    assert!(from_cost(6990, &rates).await);
    // 69.90 € is 60.61 £, sold 60.90 £.
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(6090));
    // Back to the shop's price for the whole market.
    catalog
        .set_market_cost_basis(ALICE, "GB", false)
        .await
        .unwrap();
    work_out(&store, &rates, TENANT, &mug, None, NOW, true)
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(3490));
}
