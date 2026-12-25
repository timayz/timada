use evento::{Evento, Turso};
use timada_catalog::{Market, PriceEnding, SAME_PRICE_BPS};
use timada_discounts::CreateDiscount;
use timada_invoicing::rates::RateTable;

use super::*;

const ALICE: &str = "user-alice";
const TENANT: &str = "acme";
/// 2026-06-15T12:00:00Z.
const NOW: u64 = 1_781_524_800;

/// 0.8671 pounds and 11.2240 kronor a euro, as published on the day of
/// `NOW`.
fn rates() -> RateTable {
    RateTable::from_ecb_xml(&format!(
        "<Envelope><Cube>
        <Cube time='{}'><Cube currency='SEK' rate='11.2240'/><Cube currency='GBP' rate='0.8671'/></Cube>
        </Cube></Envelope>",
        timada_core::civil::format_date(NOW)
    ))
    .unwrap()
}

/// A store with the discounts' read model, and its handles.
async fn store() -> (Turso, Executor, Db) {
    let turso = Turso::in_memory_concurrent().await.unwrap();
    let mut conn = turso.connect().unwrap();
    timada_discounts::MIGRATIONS
        .to_latest(&mut conn)
        .await
        .map_err(|(_, err)| err)
        .unwrap();
    (turso.clone(), Evento::new(turso.clone()), Db::from(turso))
}

async fn read_models(turso: &Turso) {
    timada_discounts::read_model_subscription::<Turso>(Db::from(turso.clone()))
        .run_once(turso)
        .await
        .unwrap();
}

async fn open(store: &Executor, country: &str, currency: &str) {
    timada_catalog::Command::new(store.clone(), TENANT)
        .open_market(
            ALICE,
            Market {
                country: country.to_owned(),
                currency: currency.to_owned(),
                // A discount's amount follows the currency, not the
                // country's rule.
                multiplier_bps: 2 * SAME_PRICE_BPS,
                ending: PriceEnding::NinetyNine,
            },
        )
        .await
        .unwrap();
}

async fn discount(
    discounts: &timada_discounts::Command<Executor>,
    code: &str,
    value: DiscountValue,
) -> String {
    discounts
        .create_discount(
            ALICE,
            CreateDiscount {
                code: code.to_owned(),
                value,
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id
}

fn euros(cents: u64) -> DiscountValue {
    DiscountValue::Amount {
        cents,
        currency: "EUR".to_owned(),
    }
}

async fn worth(
    discounts: &timada_discounts::Command<Executor>,
    discount_id: &str,
    currency: &str,
) -> Option<u64> {
    discounts
        .load_discount(discount_id)
        .await
        .unwrap()
        .unwrap()
        .amount_in(currency)
        .and_then(|amount| amount.cents())
}

#[tokio::test]
async fn a_fixed_amount_is_worked_out_in_each_currency_sold_in_and_kept() {
    let (_, store, _) = store().await;
    let discounts = timada_discounts::Command::new(store.clone(), TENANT);
    let five = discount(&discounts, "FIVE", euros(500)).await;
    let ten = discount(&discounts, "TEN", DiscountValue::Percent(1000)).await;
    let rates = rates();

    // No market: nothing to work out.
    work_out(&store, &rates, TENANT, &five, None, NOW)
        .await
        .unwrap();
    assert!(
        discounts
            .load_discount(&five)
            .await
            .unwrap()
            .unwrap()
            .amounts
            .is_empty()
    );

    open(&store, "GB", "GBP").await;
    open(&store, "SE", "SEK").await;
    // Two countries of one currency, and one of the discount's own.
    open(&store, "IE", "EUR").await;
    open(&store, "IM", "GBP").await;
    for id in [&five, &ten] {
        work_out(&store, &rates, TENANT, id, None, NOW)
            .await
            .unwrap();
    }
    // 5 € is 4.34 £, said 4 £; 56.12 kr, said 56 kr.
    assert_eq!(worth(&discounts, &five, "GBP").await, Some(400));
    assert_eq!(worth(&discounts, &five, "SEK").await, Some(5600));
    let held = discounts.load_discount(&five).await.unwrap().unwrap();
    assert_eq!(held.amounts.len(), 2);
    let pounds = held.amount_in("GBP").unwrap().worked.as_ref().unwrap();
    assert_eq!(
        (pounds.rate_micros, pounds.rate_day.as_str()),
        (867_100, "2026-06-15")
    );
    // A percentage is the same everywhere.
    assert!(
        discounts
            .load_discount(&ten)
            .await
            .unwrap()
            .unwrap()
            .amounts
            .is_empty()
    );

    // The pound moves: the amount does not.
    let mut later = RateTable::default();
    later.insert("2026-06-16", "GBP", "0.5000");
    later.insert("2026-06-16", "SEK", "11.2240");
    work_out(&store, &later, TENANT, &five, None, NOW + 86_400)
        .await
        .unwrap();
    assert_eq!(worth(&discounts, &five, "GBP").await, Some(400));

    // A typed amount stands, and the one worked out is kept under it.
    discounts
        .set_discount_amount(ALICE, &five, "GBP", Some(450))
        .await
        .unwrap();
    work_out(&store, &later, TENANT, &five, None, NOW + 86_400)
        .await
        .unwrap();
    assert_eq!(worth(&discounts, &five, "GBP").await, Some(450));
}

#[tokio::test]
async fn a_market_that_opens_prices_the_discounts_made_before() {
    let (turso, store, db) = store().await;
    let discounts = timada_discounts::Command::new(store.clone(), TENANT);
    let five = discount(&discounts, "FIVE", euros(500)).await;
    let small = discount(&discounts, "SMALL", euros(20)).await;
    let pounds = discount(
        &discounts,
        "QUID",
        DiscountValue::Amount {
            cents: 300,
            currency: "GBP".to_owned(),
        },
    )
    .await;
    let gone = discount(&discounts, "GONE", euros(500)).await;
    discounts.archive_discount(ALICE, &gone).await.unwrap();
    read_models(&turso).await;
    let rates = rates();

    open(&store, "GB", "GBP").await;
    work_out_currency(&store, &db, &rates, TENANT, "GBP", NOW)
        .await
        .unwrap();
    assert_eq!(worth(&discounts, &five, "GBP").await, Some(400));
    // Never nothing off: one unit at least.
    assert_eq!(worth(&discounts, &small, "GBP").await, Some(100));
    assert_eq!(worth(&discounts, &pounds, "GBP").await, None);
    assert_eq!(worth(&discounts, &gone, "GBP").await, None);
    // Only the currency asked for.
    open(&store, "SE", "SEK").await;
    work_out_currency(&store, &db, &rates, TENANT, "GBP", NOW)
        .await
        .unwrap();
    assert_eq!(worth(&discounts, &five, "SEK").await, None);
}

#[tokio::test]
async fn a_currency_without_a_rate_is_left_and_rates_out_of_reach_fail_the_pass() {
    let (_, store, _) = store().await;
    let discounts = timada_discounts::Command::new(store.clone(), TENANT);
    let five = discount(&discounts, "FIVE", euros(500)).await;
    open(&store, "GB", "GBP").await;
    open(&store, "PL", "PLN").await;

    // The Bank publishes no zloty in this table: pounds are still worked
    // out.
    work_out(&store, &rates(), TENANT, &five, None, NOW)
        .await
        .unwrap();
    assert_eq!(worth(&discounts, &five, "PLN").await, None);
    assert_eq!(worth(&discounts, &five, "GBP").await, Some(400));

    let ten = discount(&discounts, "TEN-EUR", euros(1000)).await;
    assert!(
        work_out(&store, &RateTable::default(), TENANT, &ten, None, NOW)
            .await
            .is_err()
    );
    assert_eq!(worth(&discounts, &ten, "GBP").await, None);
}
