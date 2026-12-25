use evento::{Evento, Turso};
use timada_catalog::{CreateProduct, SAME_PRICE_BPS};
use timada_discounts::CreateOffer;
use timada_invoicing::rates::RateTable;

use super::*;

const ALICE: &str = "user-alice";
const TENANT: &str = "acme";
/// 2026-06-15T12:00:00Z.
const NOW: u64 = 1_781_524_800;

/// 0.8671 pounds a euro, as published on the day of `NOW`.
fn rates() -> RateTable {
    RateTable::from_ecb_xml(&format!(
        "<Envelope><Cube>
        <Cube time='{}'><Cube currency='GBP' rate='0.8671'/></Cube>
        </Cube></Envelope>",
        timada_core::civil::format_date(NOW)
    ))
    .unwrap()
}

async fn store() -> Executor {
    Evento::new(Turso::in_memory_concurrent().await.unwrap())
}

fn market(country: &str, currency: &str, multiplier_bps: u32, ending: PriceEnding) -> Market {
    Market {
        country: country.to_owned(),
        currency: currency.to_owned(),
        multiplier_bps,
        ending,
    }
}

async fn open(store: &Executor, market: Market) {
    timada_catalog::Command::new(store.clone(), TENANT)
        .open_market(ALICE, market)
        .await
        .unwrap();
}

/// A tracker at 30.00 € with an offer of one at 12.00 €, for a cart whose
/// rest is worth `min` at least.
async fn offer(store: &Executor, name: &str, min: Option<u64>) -> String {
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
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
        .price_product(ALICE, &product.id, 3000, "EUR")
        .await
        .unwrap();
    timada_discounts::Command::new(store.clone(), TENANT)
        .create_offer(
            ALICE,
            CreateOffer {
                product_id: product.id,
                price_cents: 1200,
                currency: "EUR".to_owned(),
                min_subtotal_cents: min,
                ..Default::default()
            },
        )
        .await
        .unwrap()
}

/// What the offer costs in the country, and its minimum there.
async fn held(store: &Executor, offer_id: &str, country: &str) -> Option<(u64, Option<u64>)> {
    timada_discounts::Command::new(store.clone(), TENANT)
        .offers()
        .await
        .unwrap()
        .into_iter()
        .find(|offer| offer.id == offer_id)
        .and_then(|offer| {
            offer
                .country(country)
                .and_then(|held| held.worked.clone())
                .map(|worked| (worked.price_cents, worked.min_subtotal_cents))
        })
}

#[tokio::test]
async fn an_offer_is_priced_in_each_market_by_its_rule_and_keeps_its_price() {
    let store = store().await;
    let tracker = offer(&store, "Tracker", Some(5000)).await;
    let rates = rates();

    // No market: nothing is worked out.
    work_out(&store, &rates, TENANT, None, None, NOW)
        .await
        .unwrap();
    assert_eq!(held(&store, &tracker, "GB").await, None);

    open(
        &store,
        market("GB", "GBP", SAME_PRICE_BPS, PriceEnding::NinetyNine),
    )
    .await;
    // Germany in euros, a tenth dearer, on whole prices.
    open(&store, market("DE", "EUR", 11_000, PriceEnding::Whole)).await;
    work_out(&store, &rates, TENANT, Some(&tracker), None, NOW)
        .await
        .unwrap();
    // 12 € is 10.41 £, sold 10.99 £, from 43.36 £ said 44 £; 13.20 €, sold
    // 14 €, from 55 €.
    assert_eq!(held(&store, &tracker, "GB").await, Some((1099, Some(4400))));
    assert_eq!(held(&store, &tracker, "DE").await, Some((1400, Some(5500))));

    // The pound moves: the price does not.
    let mut later = RateTable::default();
    later.insert("2026-06-16", "GBP", "0.5000");
    work_out(&store, &later, TENANT, None, None, NOW + 86_400)
        .await
        .unwrap();
    assert_eq!(held(&store, &tracker, "GB").await, Some((1099, Some(4400))));

    // The country's rule moves: its price follows, at the day's rate, and
    // only where asked.
    open(&store, market("GB", "GBP", 20_000, PriceEnding::Whole)).await;
    open(
        &store,
        market("DE", "EUR", SAME_PRICE_BPS, PriceEnding::Whole),
    )
    .await;
    work_out(&store, &later, TENANT, None, Some("GB"), NOW + 86_400)
        .await
        .unwrap();
    // 12 € at 0.50 is 6 £, twice is 12 £; from 25 £ twice, 50 £.
    assert_eq!(held(&store, &tracker, "GB").await, Some((1200, Some(5000))));
    assert_eq!(held(&store, &tracker, "DE").await, Some((1400, Some(5500))));
}

#[tokio::test]
async fn a_currency_without_a_rate_is_left_and_rates_out_of_reach_fail_the_pass() {
    let store = store().await;
    let tracker = offer(&store, "Tracker", None).await;
    open(
        &store,
        market("GB", "GBP", SAME_PRICE_BPS, PriceEnding::NinetyNine),
    )
    .await;
    open(
        &store,
        market("PL", "PLN", SAME_PRICE_BPS, PriceEnding::NinetyNine),
    )
    .await;

    // The Bank publishes no zloty in this table: pounds are still worked
    // out.
    work_out(&store, &rates(), TENANT, None, None, NOW)
        .await
        .unwrap();
    assert_eq!(held(&store, &tracker, "PL").await, None);
    assert_eq!(held(&store, &tracker, "GB").await, Some((1099, None)));

    let other = offer(&store, "Collar", None).await;
    assert!(
        work_out(
            &store,
            &RateTable::default(),
            TENANT,
            Some(&other),
            None,
            NOW
        )
        .await
        .is_err()
    );
    assert_eq!(held(&store, &other, "GB").await, None);
}
