use evento::Evento;
use timada_catalog::{CreateCategory, CreateProduct, TranslationKind, TranslationText};
use timada_launch::MARKET_CHECKS;
use timada_orders::NewShippingMethod;
use timada_tenancy::CreateTenant;

use super::*;
use crate::google::tests::StandIn;

const ALICE: &str = "user-alice";

#[test]
fn a_pages_price_currency_is_read_from_what_it_tells_search_engines() {
    assert_eq!(
        price_currency(r#"<script type="application/ld+json">{"offers":{"price":"49.90","priceCurrency":"EUR"}}</script>"#)
            .as_deref(),
        Some("EUR")
    );
    assert_eq!(
        price_currency(r#"{"priceCurrency" : "GBP"}"#).as_deref(),
        Some("GBP")
    );
    assert_eq!(price_currency("<p>49,90 €</p>"), None);
    assert_eq!(price_currency(r#"{"priceCurrency":"eu"}"#), None);
    let many: Vec<String> = (1..=7).map(|n| format!("/p{n} (404)")).collect();
    assert_eq!(
        listed(&many),
        "/p1 (404), /p2 (404), /p3 (404), /p4 (404), /p5 (404) and 2 more"
    );
    assert_eq!(
        path_of("https://shop.example/de/a", "https://shop.example"),
        "/de/a"
    );
    assert_eq!(path_of("https://shop.example", "https://shop.example"), "/");
}

/// A French shop that opens Germany: a category and a product in it, both
/// worded in German, delivered there. Its storefront is the stand-in.
async fn shop(turso: &evento::Turso, storefront: &str) -> timada_tenancy::TenantState {
    let store = Evento::new(turso.clone());
    let tenant = timada_tenancy::Command(store.clone())
        .create_tenant(CreateTenant {
            name: "Acme".to_owned(),
            owner_user_id: ALICE.to_owned(),
        })
        .await
        .unwrap();
    let catalog = timada_catalog::Command::new(store.clone(), &tenant.id);
    let cats = catalog
        .create_category(
            ALICE,
            CreateCategory {
                name: "Chats".to_owned(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let tree = catalog
        .create_product(
            ALICE,
            CreateProduct {
                name: "Arbre".to_owned(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .categorize_product(ALICE, &tree.id, &cats.id)
        .await
        .unwrap();
    catalog
        .price_product(ALICE, &tree.id, 4_990, "EUR")
        .await
        .unwrap();
    catalog.publish_product(ALICE, &tree.id).await.unwrap();
    let named = |name: &str| TranslationText {
        name: name.to_owned(),
        ..Default::default()
    };
    catalog
        .translate(
            ALICE,
            TranslationKind::Category,
            &cats.id,
            "de",
            named("Katzen"),
        )
        .await
        .unwrap();
    catalog
        .translate(
            ALICE,
            TranslationKind::Product,
            &tree.id,
            "de",
            named("Kratzbaum"),
        )
        .await
        .unwrap();
    timada_pages::Command::new(store.clone(), &tenant.id)
        .set_languages(ALICE, "fr", &["de".to_owned()])
        .await
        .unwrap();
    let orders = timada_orders::Command::new(store.clone(), &tenant.id);
    orders
        .set_storefront_address(ALICE, Some(storefront))
        .await
        .unwrap();
    orders
        .add_shipping_method(
            ALICE,
            NewShippingMethod {
                name: "Paket".to_owned(),
                price_cents: 690,
                currency: "EUR".to_owned(),
                countries: vec!["DE".to_owned()],
                free_above_cents: Some(5_000),
            },
        )
        .await
        .unwrap();
    timada_catalog::read_model_subscription::<evento::Turso>(Db::from(turso.clone()))
        .run_once(turso)
        .await
        .unwrap();
    tenant
}

fn found<'a>(lines: &'a [Line], key: &str) -> (bool, &'a str) {
    let (_, holds, found) = lines
        .iter()
        .find(|(named, ..)| named == key)
        .unwrap_or_else(|| panic!("no line {key}"));
    (*holds, found.as_str())
}

#[tokio::test]
async fn a_market_is_read_as_a_shopper_there_finds_it() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    // A storefront that speaks French only: the German addresses are not
    // there, though the feed names them.
    let german = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let storefront = StandIn::start({
        let german = german.clone();
        move |request| {
            let speaks = german.load(std::sync::atomic::Ordering::SeqCst);
            match request.line.as_str() {
                "GET /de/katzen HTTP/1.1" if speaks => (200, "<h1>Katzen</h1>".to_owned()),
                "GET /de/katzen/kratzbaum?country=DE HTTP/1.1" if speaks => (
                    200,
                    r#"<script type="application/ld+json">{"offers":{"priceCurrency":"EUR"}}</script>"#
                        .to_owned(),
                ),
                _ => (404, "Not found".to_owned()),
            }
        }
    })
    .await;
    let tenant = shop(&turso, &storefront.url).await;
    let checker = Checker::new(true).unwrap();

    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    let keys: Vec<&str> = lines.iter().map(|(key, ..)| key.as_str()).collect();
    assert_eq!(keys, MARKET_CHECKS);
    assert_eq!(
        found(&lines, MARKET_FEED),
        (true, "The feed lists 1 product.")
    );
    assert_eq!(
        found(&lines, MARKET_CURRENCY),
        (true, "Every price and delivery is in EUR.")
    );
    assert_eq!(
        found(&lines, MARKET_DELIVERY),
        (true, "« Paket »: 6.90 €, free from 50.00 €.")
    );
    assert_eq!(
        found(&lines, MARKET_PAYMENTS),
        (false, "The shop takes no payments: a shopper cannot pay.")
    );
    assert_eq!(
        found(&lines, MARKET_ADDRESSES),
        (
            false,
            "2 of 2 addresses do not answer: /de/katzen (404), /de/katzen/kratzbaum?country=DE (404)."
        )
    );
    // Asked for as a browser going to the page asks, so a storefront that
    // would send a shopper elsewhere sends the check too (#1136).
    for request in storefront.requests.lock().unwrap().iter() {
        let head = request.head.to_lowercase();
        assert!(head.contains("sec-fetch-mode: navigate"), "{head}");
        assert!(head.contains("application/xhtml+xml"), "{head}");
    }
    // Each address was asked for as the feed names it, once: a product's
    // names the country, though the shop does not price it apart.
    let mut asked = storefront.lines();
    asked.sort();
    assert_eq!(
        asked,
        vec![
            "GET /de/katzen HTTP/1.1",
            "GET /de/katzen/kratzbaum?country=DE HTTP/1.1"
        ]
    );

    // The storefront speaks German: every address answers, in euros.
    german.store(true, std::sync::atomic::Ordering::SeqCst);
    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_ADDRESSES),
        (true, "All 2 addresses answer (1 products, 1 categories).")
    );
    assert_eq!(
        found(&lines, MARKET_PRICES),
        (true, "The product pages say their prices in EUR.")
    );

    // A country the shop has no feed for: said, with nothing fetched.
    let before = storefront.lines().len();
    let lines = check(&store, &db, &checker, &tenant, "NL").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_FEED),
        (
            false,
            "The storefront is not read in a language of Netherlands (Kingdom of the): it has no feed there."
        )
    );
    assert!(!found(&lines, MARKET_ADDRESSES).0);
    assert_eq!(storefront.lines().len(), before);
}

#[tokio::test]
async fn a_check_asked_for_is_answered_once_and_shows_on_the_countrys_path() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    let storefront = StandIn::start(|_| (200, "<h1>Da</h1>".to_owned())).await;
    let tenant = shop(&turso, &storefront.url).await;
    let checker = std::sync::Arc::new(Checker::new(true).unwrap());
    let step = async || {
        crate::launch_path::country::country_path(&store, &db, &tenant, "DE")
            .await
            .unwrap()
            .steps
            .into_iter()
            .find(|step| step.key == crate::launch_path::country::STEP_MARKET_CHECK)
            .unwrap()
    };
    assert!(step().await.detail.starts_with("Not checked yet."));

    let launches = timada_launch::Command::new(store.clone(), &tenant.id);
    launches
        .request_market_check(ALICE, "DE", crate::auth::now())
        .await
        .unwrap();
    assert!(step().await.detail.starts_with("Being checked"));
    let run_as = async |node: &str| {
        subscription::<evento::Turso>(store.clone(), db.clone(), checker.clone(), node.to_owned())
            .ephemeral()
            .no_retry()
            .run_once(&turso)
            .await
            .unwrap();
    };
    let run = async || run_as("node-0").await;
    // The nodes of a cluster each hear the asking: one of them reads the
    // storefront, and the others wait for its answer.
    tokio::join!(run_as("node-0"), run_as("node-1"), run_as("node-2"));
    let fetched = storefront.lines().len();
    assert_eq!(fetched, 2);
    let claim = launches.load_market_checking("DE").await.unwrap().unwrap();
    assert!(claim.by.starts_with("node-"), "{}", claim.by);
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(germany.market_asked, None);
    let market = germany.market.unwrap();
    // Everything but the payments the shop does not take yet.
    let failed: Vec<&str> = market
        .lines
        .iter()
        .filter(|(_, holds, _)| !holds)
        .map(|(key, ..)| key.as_str())
        .collect();
    assert_eq!(failed, vec![MARKET_PAYMENTS]);
    let said = step().await;
    assert_eq!(said.state, crate::launch_path::State::ToDo);
    assert!(said.before_ads);
    assert!(
        said.detail
            .ends_with("The shop takes no payments: a shopper cannot pay."),
        "{}",
        said.detail
    );
    // Read again from the start, the asking is answered already.
    run().await;
    assert_eq!(storefront.lines().len(), fetched);
}

/// A country the shop prices apart is checked at its own prices: the feed
/// lists what has a price there, in the market's currency, and each
/// product page is asked for at the address the feed gives, which names
/// the country.
#[tokio::test]
async fn a_country_priced_apart_is_checked_at_its_own_prices() {
    use timada_catalog::{HandPrice, Market, PriceEnding, SAME_PRICE_BPS};

    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    let storefront = StandIn::start(|request| match request.line.as_str() {
        "GET /de/katzen HTTP/1.1" => (200, "<h1>Katzen</h1>".to_owned()),
        "GET /de/katzen/kratzbaum?country=DE HTTP/1.1" => (
            200,
            r#"<script type="application/ld+json">{"offers":{"priceCurrency":"EUR"}}</script>"#
                .to_owned(),
        ),
        _ => (404, "Not found".to_owned()),
    })
    .await;
    let tenant = shop(&turso, &storefront.url).await;
    let catalog = timada_catalog::Command::new(store.clone(), &tenant.id);
    catalog
        .open_market(
            ALICE,
            Market {
                country: "DE".to_owned(),
                currency: "EUR".to_owned(),
                multiplier_bps: SAME_PRICE_BPS,
                ending: PriceEnding::Whole,
            },
        )
        .await
        .unwrap();
    let catch_up = async || {
        timada_catalog::read_model_subscription::<evento::Turso>(Db::from(turso.clone()))
            .run_once(&turso)
            .await
            .unwrap();
    };
    catch_up().await;
    let checker = Checker::new(true).unwrap();

    // Nothing has a price in Germany yet: its feed is empty.
    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_FEED),
        (false, "The feed is empty: no published product is on sale.")
    );

    // Priced there: listed, and asked for at the address that names the
    // country.
    let tree = timada_catalog::product_ids_after(&db, &tenant.id, "", 10)
        .await
        .unwrap()
        .pop()
        .unwrap();
    catalog
        .set_country_prices(
            ALICE,
            &tree,
            "DE",
            &[HandPrice {
                variant_id: None,
                amount_cents: Some(5_500),
                compare_at_cents: None,
            }],
        )
        .await
        .unwrap();
    catch_up().await;
    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_FEED),
        (true, "The feed lists 1 product.")
    );
    assert_eq!(
        found(&lines, MARKET_CURRENCY),
        (true, "Every price and delivery is in EUR.")
    );
    assert_eq!(
        found(&lines, MARKET_ADDRESSES),
        (true, "All 2 addresses answer (1 products, 1 categories).")
    );
    assert_eq!(
        found(&lines, MARKET_PRICES),
        (true, "The product pages say their prices in EUR.")
    );
    assert!(
        storefront
            .lines()
            .contains(&"GET /de/katzen/kratzbaum?country=DE HTTP/1.1".to_owned())
    );
}
