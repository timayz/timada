use evento::{Evento, Turso};
use timada_catalog::{
    CreateProduct, DefineVariant, HandPrice, OptionSelection, PriceEnding, SAME_PRICE_BPS,
};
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
    work_out(&store, &rates, TENANT, &mug, None, NOW, None)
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
    work_out(&store, &rates, TENANT, &mug, None, NOW, None)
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
    work_out(&store, &later, TENANT, &mug, None, NOW + 86_400, None)
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(4390));

    // The shop's price moves: the countries' follow, at the day's rate.
    catalog
        .price_product(ALICE, &mug, 5990, "EUR")
        .await
        .unwrap();
    work_out(&store, &later, TENANT, &mug, Some("GB"), NOW + 86_400, None)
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
        work_out(&store, &nothing, TENANT, &mug, None, NOW, None)
            .await
            .is_err()
    );

    work_out(&store, &rates(), TENANT, &mug, None, NOW, None)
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
    work_out(&store, &rates(), TENANT, &mug, None, NOW, None)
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
            Exactly::Within(0),
        )
        .await
        .unwrap()
    };
    // The mug is the supplier's item, bought for France.
    let supplied = Supplied {
        things: vec![None],
        buys_for: "FR".to_owned(),
    };

    // The market starts from the shop's price: the supplier's cost there
    // changes nothing.
    work_out(&store, &rates, TENANT, &mug, None, NOW, None)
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
    work_out(&store, &rates, TENANT, &mug, None, NOW, Some(&supplied))
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5290));
    // One no longer linked follows the shop's price again: 39.90 € is
    // 34.60 £, sold 34.90 £.
    work_out(&store, &rates, TENANT, &mug, None, NOW, None)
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
    work_out(&store, &rates, TENANT, &mug, None, NOW, Some(&supplied))
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(3490));
}

fn amount(variant: Option<&str>, cents: u64) -> CountryAmount {
    CountryAmount {
        variant_id: variant.map(str::to_owned),
        amount_cents: cents,
        compare_at_cents: None,
    }
}

/// #1105: what a market from the supplier's cost starts from. A thing a
/// combination fills starts from its cost there; one none does, from the
/// shop's own price; one the supplier fills and does not quote there has
/// no price there.
#[test]
fn what_no_combination_prices_starts_from_the_shops_price() {
    let supplied = Supplied {
        things: vec![Some("red".into()), Some("blue".into())],
        buys_for: "FR".into(),
    };
    let shop = [
        amount(Some("red"), 1000),
        amount(Some("blue"), 1000),
        amount(Some("by-hand"), 1500),
    ];
    // Blue is not quoted for the country.
    let from_cost = [amount(Some("red"), 1290)];
    assert_eq!(
        supplied.amounts(&from_cost, &shop),
        Some(vec![
            amount(Some("red"), 1290),
            amount(Some("by-hand"), 1500)
        ])
    );
    // Nothing from the cost: the shop's price is all there is.
    assert_eq!(supplied.amounts(&[], &shop), None);
    assert!(supplied.prices_in("GB"));
    assert!(!supplied.prices_in("fr"));
}

/// #1105: in a market from the supplier's cost, a new multiplier or
/// ending is applied at once to the amounts the last read kept, without
/// waiting for the next read; and the shop's tolerance holds for these
/// prices as it does for the shop's own.
#[tokio::test]
async fn a_new_rule_is_applied_to_the_amounts_a_read_kept() {
    let (_, store, _) = store().await;
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
    let mug = product(&catalog, "Mug", 4990).await;
    let pounds = market("GB", "GBP", PriceEnding::Ninety);
    catalog.open_market(ALICE, pounds.clone()).await.unwrap();
    catalog
        .set_market_cost_basis(ALICE, "GB", true)
        .await
        .unwrap();
    let rates = rates();
    let supplied = Supplied {
        things: vec![None],
        buys_for: "FR".to_owned(),
    };
    let read = async |market: &Market, cents: u64, exactly: Exactly| {
        work_out_from_cost(
            &store,
            &rates,
            TENANT,
            &mug,
            market,
            "EUR",
            vec![amount(None, cents)],
            NOW,
            exactly,
        )
        .await
        .unwrap()
    };
    // 59.90 € is 51.94 £, sold 52.90 £.
    assert!(read(&pounds, 5990, Exactly::Within(200)).await);
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5290));

    // The cost moves by less than the shop's two percent: the price
    // stands, whatever the pound did. 61.20 € would be 53.90 £.
    assert!(!read(&pounds, 6100, Exactly::Within(200)).await);
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5290));
    // By more: it follows. 61.20 € is 53.07 £, sold 53.90 £.
    assert!(read(&pounds, 6120, Exactly::Within(200)).await);
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5390));
    // A member's read follows the rule to the cent.
    assert!(read(&pounds, 6100, Exactly::Within(0)).await);
    assert!(read(&pounds, 5990, Exactly::Within(0)).await);
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5290));

    // The country is now a tenth dearer, on whole prices: 51.94 £ a tenth
    // dearer is 57.14 £, sold 58 £, from the 59.90 € kept.
    let dearer = Market {
        multiplier_bps: 11_000,
        ..market("GB", "GBP", PriceEnding::Whole)
    };
    catalog.open_market(ALICE, dearer).await.unwrap();
    work_out(
        &store,
        &rates,
        TENANT,
        &mug,
        Some("GB"),
        NOW,
        Some(&supplied),
    )
    .await
    .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(5800));
    let held = catalog
        .load_country_price(&mug, "GB")
        .await
        .unwrap()
        .unwrap();
    assert!(held.from_cost);
    assert_eq!(held.basis.unwrap().amounts, vec![amount(None, 5990)]);
    // Rates out of reach fail the pass, which is run again: nothing else
    // would apply the rule before the next read.
    catalog
        .open_market(ALICE, market("GB", "GBP", PriceEnding::Ninety))
        .await
        .unwrap();
    assert!(
        work_out(
            &store,
            &RateTable::default(),
            TENANT,
            &mug,
            Some("GB"),
            NOW,
            Some(&supplied)
        )
        .await
        .is_err()
    );

    // The shop now buys for the United Kingdom: no read is made apart for
    // it, and its prices go back to the shop's. 49.90 € is 43.27 £, sold
    // 43.90 £.
    let buys_there = Supplied {
        buys_for: "GB".to_owned(),
        ..supplied.clone()
    };
    work_out(&store, &rates, TENANT, &mug, None, NOW, Some(&buys_there))
        .await
        .unwrap();
    assert_eq!(price_in(&catalog, &mug, "GB").await, Some(4390));
    let held = catalog
        .load_country_price(&mug, "GB")
        .await
        .unwrap()
        .unwrap();
    assert!(!held.from_cost);
}

/// #1105: a variant the merchant added by hand to an imported product is
/// on sale in a country priced from the supplier's cost, at the shop's
/// price by the country's rule, and follows the shop's price; the
/// supplier's combination beside it keeps the price its cost gave.
#[tokio::test]
async fn a_variant_added_by_hand_is_priced_where_the_market_starts_from_the_cost() {
    let (_, store, _) = store().await;
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
    let collar = catalog
        .create_product(
            ALICE,
            CreateProduct {
                name: "Collar".to_owned(),
                slug: None,
            },
        )
        .await
        .unwrap()
        .id;
    let colour = catalog
        .define_option(ALICE, &collar, "Colour", vec!["Red".into(), "Gold".into()])
        .await
        .unwrap();
    let variant = async |value: &str, cents: u64| {
        catalog
            .define_variant(
                ALICE,
                &collar,
                DefineVariant {
                    selections: vec![OptionSelection {
                        option_id: colour.clone(),
                        value: value.into(),
                    }],
                    sku: None,
                    amount_cents: cents,
                    currency: "EUR".into(),
                    image_id: None,
                },
            )
            .await
            .unwrap()
    };
    let red = variant("Red", 1000).await;
    // Germany in euros, from the supplier's cost.
    let germany = market("DE", "EUR", PriceEnding::Cent);
    catalog.open_market(ALICE, germany.clone()).await.unwrap();
    catalog
        .set_market_cost_basis(ALICE, "DE", true)
        .await
        .unwrap();
    let rates = RateTable::default();
    // Red is the supplier's combination: 12.90 € delivered to Germany.
    let supplied = Supplied {
        things: vec![Some(red.clone())],
        buys_for: "FR".to_owned(),
    };
    let product = catalog.load_product(&collar).await.unwrap().unwrap();
    let amounts = supplied
        .amounts(&[amount(Some(&red), 1290)], &product.shop_amounts())
        .unwrap();
    assert!(
        work_out_from_cost(
            &store,
            &rates,
            TENANT,
            &collar,
            &germany,
            "EUR",
            amounts,
            NOW,
            Exactly::Within(0),
        )
        .await
        .unwrap()
    );
    let price = async |variant: &str| {
        catalog
            .load_country_price(&collar, "DE")
            .await
            .unwrap()
            .unwrap()
            .amount_of(Some(variant))
            .map(|amount| amount.amount_cents)
    };
    assert_eq!(price(&red).await, Some(1290));

    // The merchant adds Gold by hand, at 15 €: on sale in Germany at once.
    let gold = variant("Gold", 1500).await;
    let again = async || {
        work_out(&store, &rates, TENANT, &collar, None, NOW, Some(&supplied))
            .await
            .unwrap()
    };
    again().await;
    assert_eq!(price(&gold).await, Some(1500));
    assert_eq!(price(&red).await, Some(1290));
    // Its price moves with the shop's; Red's stays the read's, whatever
    // the shop's own price for it does.
    catalog
        .price_variant(ALICE, &collar, &gold, 1700, "EUR")
        .await
        .unwrap();
    catalog
        .price_variant(ALICE, &collar, &red, 900, "EUR")
        .await
        .unwrap();
    again().await;
    assert_eq!(price(&gold).await, Some(1700));
    assert_eq!(price(&red).await, Some(1290));
    let held = catalog
        .load_country_price(&collar, "DE")
        .await
        .unwrap()
        .unwrap();
    assert!(held.from_cost);
}

/// #1106, Sweden. Sold 548.90 kr at 11.00 kr a euro; the shop reduces
/// 49.90 € to 39.90 € on a day at 11.50. Worked out at that day's rate the
/// price it is reduced from would be 573.90 kr, which Sweden was never
/// asked: what is crossed out is the 548.90 kr it paid until then.
#[tokio::test]
async fn a_reduction_is_shown_against_what_the_country_paid_until_then() {
    let (_, store, _) = store().await;
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
    let mug = product(&catalog, "Mug", 4990).await;
    // On sale: a reduction is measured from a price shoppers really had.
    catalog.publish_product(ALICE, &mug).await.unwrap();
    catalog
        .open_market(ALICE, market("SE", "SEK", PriceEnding::Ninety))
        .await
        .unwrap();
    let day = |after: u64| timada_core::civil::format_date(NOW + after * 86_400);
    let at = |after: u64, rate: &str| {
        let mut rates = RateTable::default();
        rates.insert(&day(after), "SEK", rate);
        rates
    };
    let shown = async || {
        let held = catalog
            .load_country_price(&mug, "SE")
            .await
            .unwrap()
            .unwrap();
        let amount = held.amount_of(None).unwrap();
        (amount.amount_cents, amount.compare_at_cents)
    };
    work_out(&store, &at(0, "11.0000"), TENANT, &mug, None, NOW, None)
        .await
        .unwrap();
    assert_eq!(shown().await, (54_890, None));

    // Reduced the day after, the krona lower.
    catalog
        .price_product(ALICE, &mug, 3990, "EUR")
        .await
        .unwrap();
    catalog
        .set_compare_at(ALICE, &mug, None, Some(4990))
        .await
        .unwrap();
    work_out(
        &store,
        &at(1, "11.5000"),
        TENANT,
        &mug,
        None,
        NOW + 86_400,
        None,
    )
    .await
    .unwrap();
    assert_eq!(shown().await, (45_890, Some(54_890)));

    // The country is made a tenth dearer while the reduction is on, the
    // krona lower still: 39.90 € is 478.80 kr, 526.90 kr a tenth dearer.
    // What is crossed out stays what Sweden was shown crossed out, not
    // the 658.90 kr the new rule would give.
    catalog
        .open_market(
            ALICE,
            Market {
                multiplier_bps: 11_000,
                ..market("SE", "SEK", PriceEnding::Ninety)
            },
        )
        .await
        .unwrap();
    work_out(
        &store,
        &at(2, "12.0000"),
        TENANT,
        &mug,
        None,
        NOW + 2 * 86_400,
        None,
    )
    .await
    .unwrap();
    assert_eq!(shown().await, (52_690, Some(54_890)));
}

/// The shop lowers its price, then says so: the country's price was worked
/// out at the lower one in between, and shows the reduction all the same,
/// from what its shoppers paid until the price was lowered.
#[tokio::test]
async fn a_reduction_said_after_the_price_was_lowered_shows_in_the_country() {
    let (_, store, _) = store().await;
    let catalog = timada_catalog::Command::new(store.clone(), TENANT);
    let mug = product(&catalog, "Mug", 4990).await;
    catalog.publish_product(ALICE, &mug).await.unwrap();
    // The store's clock tells seconds: 43.90 £ is to outlast the one the
    // product went on sale in.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    catalog
        .open_market(ALICE, market("GB", "GBP", PriceEnding::Ninety))
        .await
        .unwrap();
    let worked = async || {
        work_out(&store, &rates(), TENANT, &mug, None, NOW, None)
            .await
            .unwrap();
        let held = catalog
            .load_country_price(&mug, "GB")
            .await
            .unwrap()
            .unwrap();
        let amount = held.amount_of(None).unwrap();
        (amount.amount_cents, amount.compare_at_cents)
    };
    // 49.90 € at 0.8671 is 43.27 £.
    assert_eq!(worked().await, (4_390, None));
    catalog
        .price_product(ALICE, &mug, 3990, "EUR")
        .await
        .unwrap();
    assert_eq!(worked().await, (3_490, None));
    catalog
        .set_compare_at(ALICE, &mug, None, Some(4990))
        .await
        .unwrap();
    assert_eq!(worked().await, (3_490, Some(4_390)));
}
