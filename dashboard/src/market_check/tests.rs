use evento::Evento;
use timada_catalog::{CreateCategory, CreateProduct, TranslationKind, TranslationText};
use timada_launch::MARKET_CHECKS;
use timada_orders::NewShippingMethod;
use timada_tenancy::CreateTenant;

use super::*;
use crate::google::tests::StandIn;

/// No source of rates: every country here pays in the shop's currency.
const NO_RATES: timada_invoicing::rates::RateTable = timada_invoicing::rates::RateTable::new();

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
        crate::launch_path::country::country_path(&store, (&db, &NO_RATES), &tenant, "DE")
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
        said.detail.ends_with(
            "The shop takes no payments: a shopper cannot pay. Put it right and check again, or say the campaign goes on as it is."
        ),
        "{}",
        said.detail
    );
    // Read again from the start, the asking is answered already.
    run().await;
    assert_eq!(storefront.lines().len(), fetched);

    // A member passes over what the check found: the step holds, and says
    // who said so (#1098).
    assert!(said.confirms);
    launches
        .confirm_country_step(ALICE, "DE", timada_launch::STEP_COUNTRY_MARKET, true)
        .await
        .unwrap();
    let passed_over = step().await;
    assert_eq!(passed_over.state, crate::launch_path::State::Done);
    assert_eq!(
        passed_over.confirmed.as_ref().map(|(by, _)| by.as_str()),
        Some(ALICE)
    );
    assert!(
        passed_over.detail.contains("The shop takes no payments")
            && passed_over.detail.ends_with(
                "A member said the campaign goes on as it is, until the market is checked again."
            ),
        "{}",
        passed_over.detail
    );
    // Their word was on that check: the next one that fails is theirs to
    // read again.
    launches
        .request_market_check(ALICE, "DE", crate::auth::now())
        .await
        .unwrap();
    assert!(step().await.detail.starts_with("Being checked"));
    run().await;
    let again = step().await;
    assert_eq!(again.state, crate::launch_path::State::ToDo);
    assert_eq!(again.confirmed, None);
    assert!(again.confirms);
}

/// Only a check that failed is passed over, and the country the shop
/// started in has none: its path is the shop's own.
#[tokio::test]
async fn nothing_is_passed_over_before_a_check_failed_and_home_has_no_check() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let store = Evento::new(turso.clone());
    let storefront = StandIn::start(|_| (200, "<h1>Da</h1>".to_owned())).await;
    let tenant = shop(&turso, &storefront.url).await;
    let launches = timada_launch::Command::new(store.clone(), &tenant.id);
    assert!(matches!(
        launches
            .confirm_country_step(ALICE, "DE", timada_launch::STEP_COUNTRY_MARKET, true)
            .await,
        Err(timada_launch::LaunchError::NoFailedMarketCheck)
    ));
    ask(&store, &tenant.id, ALICE, "DE", crate::auth::now())
        .await
        .unwrap();
    // Asked for and not answered yet: nothing to pass over.
    assert!(matches!(
        launches
            .confirm_country_step(ALICE, "DE", timada_launch::STEP_COUNTRY_MARKET, true)
            .await,
        Err(timada_launch::LaunchError::NoFailedMarketCheck)
    ));
    let home = crate::campaigns::home_country(&store, &tenant.id)
        .await
        .unwrap();
    assert!(matches!(
        ask(
            &store,
            &tenant.id,
            ALICE,
            &home.to_lowercase(),
            crate::auth::now()
        )
        .await,
        Err(timada_launch::LaunchError::MarketCheckAtHome)
    ));
    assert!(launches.load_country_launch(&home).await.unwrap().is_none());
}

/// A shop that sells in euros where another currency is paid: told, and
/// the check holds. Czechia pays in a currency timada cannot price in,
/// Switzerland in one the shop could price it in (#1098).
#[tokio::test]
async fn a_currency_other_than_the_countrys_is_told_and_holds() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    let euros = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let storefront = StandIn::start({
        let euros = euros.clone();
        move |_| {
            let currency = if euros.load(std::sync::atomic::Ordering::SeqCst) {
                "EUR"
            } else {
                "CHF"
            };
            (
                200,
                format!(r#"{{"offers":{{"priceCurrency":"{currency}"}}}}"#),
            )
        }
    })
    .await;
    let tenant = shop(&turso, &storefront.url).await;
    timada_orders::Command::new(store.clone(), &tenant.id)
        .add_shipping_method(
            ALICE,
            NewShippingMethod {
                name: "Abroad".to_owned(),
                price_cents: 990,
                currency: "EUR".to_owned(),
                countries: vec!["CZ".to_owned(), "CH".to_owned()],
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    let checker = Checker::new(true).unwrap();

    let lines = check(&store, &db, &checker, &tenant, "CZ").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_CURRENCY),
        (
            true,
            "Every price and delivery is in EUR; Czechia pays in CZK, which timada does not price in."
        )
    );
    assert_eq!(
        found(&lines, MARKET_PRICES),
        (true, "The product pages say their prices in EUR.")
    );
    // Nothing but the payments the shop does not take yet.
    let failed: Vec<&str> = lines
        .iter()
        .filter(|(_, holds, _)| !holds)
        .map(|(key, ..)| key.as_str())
        .collect();
    assert_eq!(failed, vec![MARKET_PAYMENTS]);

    let lines = check(&store, &db, &checker, &tenant, "CH").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_CURRENCY),
        (
            true,
            "Every price and delivery is in EUR; Switzerland pays in CHF, which the shop can price it in on the Markets page."
        )
    );
    assert!(found(&lines, MARKET_PRICES).0);

    // A page that says another currency than the feed is still held
    // against it: the feed says euros.
    euros.store(false, std::sync::atomic::Ordering::SeqCst);
    let lines = check(&store, &db, &checker, &tenant, "CH").await.unwrap();
    let (holds, said) = found(&lines, MARKET_PRICES);
    assert!(!holds);
    assert!(
        said.starts_with("1 product pages do not say their price in EUR, as the feed does:"),
        "{said}"
    );
}

/// A storefront that hangs: the check reads for the time it has, and says
/// what it did not read (#1098).
#[tokio::test]
async fn a_check_stops_reading_when_its_time_is_over() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    // Answers the category, and never the product.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answers = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    tokio::spawn({
        let answers = answers.clone();
        async move {
            let mut held = Vec::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = vec![0u8; 4096];
                let n = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]).into_owned();
                if answers.load(std::sync::atomic::Ordering::SeqCst)
                    && request.starts_with("GET /de/katzen HTTP/1.1")
                {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                        )
                        .await;
                } else {
                    held.push(socket);
                }
            }
        }
    });
    let tenant = shop(&turso, &url).await;
    let checker = Checker::new(true)
        .unwrap()
        .reading_for(Duration::from_millis(1_500));

    let started = std::time::Instant::now();
    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        found(&lines, MARKET_ADDRESSES),
        (
            true,
            "All 1 addresses answer (1 products, 1 categories); 1 more were not read, 1 of them for lack of time (a check reads for 1 seconds)."
        )
    );

    // Nothing answers at all: that is said, and the line does not hold.
    answers.store(false, std::sync::atomic::Ordering::SeqCst);
    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_ADDRESSES),
        (
            false,
            "None of the 2 addresses answered in the 1 seconds a check reads for."
        )
    );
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

#[test]
fn a_page_says_what_it_offers_and_the_language_it_is_worded_in() {
    let page = r#"<!DOCTYPE html>
<html class="no-js" xml:lang="x" lang="en-GB" data-theme="light"><head>
<script type="application/ld+json">{"@type":"Product","offers":[
{"priceCurrency":"GBP","availability":"https://schema.org/OutOfStock"},
{"priceCurrency":"GBP","availability" : "https:\/\/schema.org\/InStock"}]}</script>"#;
    assert_eq!(
        said(page),
        Said {
            currency: Some("GBP".to_owned()),
            in_stock: Some(true),
            language: Some("en-GB".to_owned()),
        }
    );
    // Every offer sold out: not offered. A pre-order is.
    assert_eq!(
        in_stock(r#"{"availability":"https://schema.org/OutOfStock"},{"availability":"SoldOut"}"#),
        Some(false)
    );
    assert_eq!(
        in_stock(r#"{"availability":"http://schema.org/PreOrder"}"#),
        Some(true)
    );
    assert_eq!(in_stock("<p>In stock</p>"), None);
    for (word, offered) in [
        ("https://schema.org/PreSale", Some(true)),
        ("https://schema.org/MadeToOrder", Some(true)),
        ("https://schema.org/InStoreOnly", Some(false)),
        // A word of the theme's own says nothing either way.
        ("https://acme.example/Soon", None),
    ] {
        let page = format!(r#"{{"availability":"{word}"}}"#);
        assert_eq!(in_stock(&page), offered, "{word}");
    }
    // What is no language tag is not quoted to anybody.
    assert_eq!(
        page_language(r#"<html lang="de. Write to us at evil.example">"#),
        None
    );
    assert_eq!(
        page_language("<html lang=\"de_DE\">").as_deref(),
        Some("de_DE")
    );
    assert_eq!(page_language("<HTML LANG=de>").as_deref(), Some("de"));
    assert_eq!(page_language("<html lang='fr'>").as_deref(), Some("fr"));
    assert_eq!(page_language(r#"<html xml:lang="de">"#), None);
    assert_eq!(page_language(r#"<html><body lang="de">"#), None);
    assert_eq!(page_language("<h1>Da</h1>"), None);
    assert_eq!(said("<h1>Da</h1>"), Said::default());
}

/// What the product's page says, as the stand-in answers it.
fn product_page(language: &str, availability: &str) -> String {
    format!(
        r#"<!DOCTYPE html><html lang="{language}"><head><script type="application/ld+json">{{"offers":{{"priceCurrency":"EUR","availability":"https://schema.org/{availability}"}}}}</script></head></html>"#
    )
}

/// The check holds the product pages against the feed: what it says is in
/// stock is offered, what it says is sold out is not, and the page is
/// worded in the feed's language (#1222).
#[tokio::test]
async fn a_pages_stock_and_language_are_held_against_the_feeds() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    // What the product's page says: its language, and its availability.
    let page = std::sync::Arc::new(std::sync::Mutex::new(("de", "InStock")));
    let storefront = StandIn::start({
        let page = page.clone();
        move |request| match request.line.as_str() {
            "GET /de/katzen HTTP/1.1" => (200, "<h1>Katzen</h1>".to_owned()),
            "GET /de/katzen/kratzbaum?country=DE HTTP/1.1" => {
                let (language, availability) = *page.lock().unwrap();
                (200, product_page(language, availability))
            }
            _ => (404, "Not found".to_owned()),
        }
    })
    .await;
    let tenant = shop(&turso, &storefront.url).await;
    let checker = Checker::new(true).unwrap();

    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_STOCK),
        (
            true,
            "The product pages offer what the feed says is in stock, and nothing it says is sold out."
        )
    );
    assert_eq!(
        found(&lines, MARKET_LANGUAGE),
        (true, "The product pages are worded in de, as the feed is.")
    );

    // A storefront that answers the German address in French, and shows
    // the product as sold out: both are said, with the address.
    *page.lock().unwrap() = ("fr", "OutOfStock");
    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_STOCK),
        (
            false,
            "1 of 1 product pages do not say what the feed says of their stock: /de/katzen/kratzbaum?country=DE (in stock in the feed, sold out on the page)."
        )
    );
    assert_eq!(
        found(&lines, MARKET_LANGUAGE),
        (
            false,
            "1 product pages are not worded in de, as the feed is: /de/katzen/kratzbaum?country=DE (fr)."
        )
    );
    // The addresses and the prices still hold: the page answers, in euros.
    assert!(found(&lines, MARKET_ADDRESSES).0);
    assert!(found(&lines, MARKET_PRICES).0);

    // The shop counts the product and has none left: the feed says sold
    // out, and a page that says the same holds; one that offers it does
    // not.
    let tree = timada_catalog::product_ids_after(&db, &tenant.id, "", 10)
        .await
        .unwrap()
        .pop()
        .unwrap();
    timada_catalog::Command::new(store.clone(), &tenant.id)
        .set_stock(ALICE, &tree, None, 0)
        .await
        .unwrap();
    timada_catalog::read_model_subscription::<evento::Turso>(Db::from(turso.clone()))
        .run_once(&turso)
        .await
        .unwrap();
    *page.lock().unwrap() = ("DE", "OutOfStock");
    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert!(found(&lines, MARKET_STOCK).0, "{lines:?}");
    assert!(found(&lines, MARKET_LANGUAGE).0, "{lines:?}");
    *page.lock().unwrap() = ("de", "InStock");
    let lines = check(&store, &db, &checker, &tenant, "DE").await.unwrap();
    assert_eq!(
        found(&lines, MARKET_STOCK),
        (
            false,
            "1 of 1 product pages do not say what the feed says of their stock: /de/katzen/kratzbaum?country=DE (sold out in the feed, offered on the page)."
        )
    );
}

/// A shop whose owner has an address to be mailed at.
async fn with_owner_mail(turso: &evento::Turso, db: &Db) {
    let store = Evento::new(turso.clone());
    evento::append(ALICE)
        .original_version(0)
        .event(&timada_identity::aggregator::EmailRegistered {
            email: "alice@example.org".to_owned(),
            label: "alice@example.org".to_owned(),
            password_hash: String::new(),
        })
        .commit(&store)
        .await
        .unwrap();
    timada_identity::read_model_subscription::<Evento>(db.clone())
        .run_once(&store)
        .await
        .unwrap();
}

/// A country the shop words its language for (`en-gb` for the United
/// Kingdom) has pages that say so, `en-GB`: that is the feed's English. So
/// is a page that names a country of its own accord (#1222).
#[tokio::test]
async fn a_countrys_own_wording_is_in_the_feeds_language() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    let page = std::sync::Arc::new(std::sync::Mutex::new(timada_core::languages::hreflang(
        "en-gb",
    )));
    let storefront = StandIn::start({
        let page = page.clone();
        move |request| {
            if request.line.starts_with("GET /en-gb/") {
                (200, product_page(&page.lock().unwrap(), "InStock"))
            } else {
                (404, "Not found".to_owned())
            }
        }
    })
    .await;
    let tenant = shop(&turso, &storefront.url).await;
    timada_pages::Command::new(store.clone(), &tenant.id)
        .set_languages(ALICE, "fr", &["en-gb".to_owned()])
        .await
        .unwrap();
    timada_orders::Command::new(store.clone(), &tenant.id)
        .add_shipping_method(
            ALICE,
            NewShippingMethod {
                name: "Royal Mail".to_owned(),
                price_cents: 690,
                currency: "EUR".to_owned(),
                countries: vec!["GB".to_owned()],
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    let checker = Checker::new(true).unwrap();
    let wording = async || {
        let lines = check(&store, &db, &checker, &tenant, "GB").await.unwrap();
        assert!(found(&lines, MARKET_ADDRESSES).0, "{lines:?}");
        let (holds, said) = found(&lines, MARKET_LANGUAGE);
        (holds, said.to_owned())
    };
    let holds = (
        true,
        "The product pages are worded in en, as the feed is.".to_owned(),
    );
    assert_eq!(wording().await, holds);
    for same in ["en", "EN", "en-US"] {
        *page.lock().unwrap() = same.to_owned();
        assert_eq!(wording().await, holds, "{same}");
    }
    // Another language is said as the page writes it.
    *page.lock().unwrap() = "fr-FR".to_owned();
    let (holds, said) = wording().await;
    assert!(!holds);
    assert!(
        said.starts_with("1 product pages are not worded in en, as the feed is: /en-gb/")
            && said.ends_with(" (fr-FR)."),
        "{said}"
    );
}

/// A storefront that states a new build has its markets checked again once
/// its deployment had the time to roll: on the new storefront's pages, once
/// however many nodes hear it, and the members who may answer are mailed
/// what failed, once. While it rolls nothing is read: the instances it
/// takes the place of still answer. The first build a shop states, a
/// country never checked, and a check a member asked for, are told to
/// nobody (#1222).
#[tokio::test]
async fn a_new_storefront_has_its_markets_checked_again_and_a_failure_is_mailed_once() {
    use timada_launch::{BUILD_ROLL_SECS, BuildHeard};

    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    // The storefront that answers: the pages of the second build answer the
    // German address in French.
    let page = std::sync::Arc::new(std::sync::Mutex::new("de"));
    let storefront = StandIn::start({
        let page = page.clone();
        move |request| match request.line.as_str() {
            "GET /de/katzen HTTP/1.1" => (200, "<h1>Katzen</h1>".to_owned()),
            "GET /de/katzen/kratzbaum?country=DE HTTP/1.1" => {
                (200, product_page(*page.lock().unwrap(), "InStock"))
            }
            _ => (404, "Not found".to_owned()),
        }
    })
    .await;
    with_owner_mail(&turso, &db).await;
    let tenant = shop(&turso, &storefront.url).await;
    // Austria has a path too, and was never checked.
    timada_orders::Command::new(store.clone(), &tenant.id)
        .add_shipping_method(
            ALICE,
            NewShippingMethod {
                name: "Post".to_owned(),
                price_cents: 790,
                currency: "EUR".to_owned(),
                countries: vec!["AT".to_owned()],
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    let checker = std::sync::Arc::new(Checker::new(true).unwrap());
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let run_as = async |node: &str| {
        for saga in [
            subscription::<evento::Turso>,
            release_subscription::<evento::Turso>,
        ] {
            saga(store.clone(), db.clone(), checker.clone(), node.to_owned())
                .ephemeral()
                .no_retry()
                .run_once(&turso)
                .await
                .unwrap();
        }
        notices::tests::node(node, &db, &store, &sent)
            .run_once(&store)
            .await
            .unwrap();
    };
    let launches = timada_launch::Command::new(store.clone(), &tenant.id);
    let germany = async || launches.load_country_launch("DE").await.unwrap().unwrap();
    // The storefront states `build`, so many seconds after the one that
    // stands was first stated.
    let states = async |build: &str, after: u64| {
        let since = launches
            .load_storefront()
            .await
            .unwrap()
            .map_or_else(crate::auth::now, |standing| standing.stated_at);
        launches
            .state_storefront_build(build, since + after)
            .await
            .unwrap()
            .what
    };

    // A member's check, which fails on the payments the shop does not
    // take: theirs to read, mailed to nobody.
    ask(&store, &tenant.id, ALICE, "DE", crate::auth::now())
        .await
        .unwrap();
    run_as("node-0").await;
    let first = germany().await.market.unwrap();
    assert!(!first.passed() && !first.after_release());
    assert!(sent.lock().unwrap().is_empty());

    // The storefront states its build for the first time: the dashboard
    // learns which one runs, nothing was deployed.
    assert_eq!(states("0.4.0+aaaa", 0).await, BuildHeard::Kept);
    assert_eq!(
        states("0.4.0+aaaa", BUILD_ROLL_SECS).await,
        BuildHeard::Settled
    );
    let fetched = storefront.lines().len();
    tokio::join!(run_as("node-0"), run_as("node-1"));
    assert_eq!(storefront.lines().len(), fetched);
    assert_eq!(germany().await.market.unwrap(), first);

    // A new one is deployed. Its first instance says so before it answers
    // anybody: read now, the market would be read on the old pages.
    assert_eq!(
        states("0.4.0+bbbb", BUILD_ROLL_SECS).await,
        BuildHeard::Kept
    );
    run_as("node-0").await;
    assert_eq!(states("0.4.0+aaaa", 60).await, BuildHeard::Known);
    run_as("node-0").await;
    assert_eq!(storefront.lines().len(), fetched);
    assert_eq!(germany().await.market.unwrap(), first);

    // It took the place of the other, and is still stated: its pages are
    // the ones read, and they are in French.
    *page.lock().unwrap() = "fr";
    assert_eq!(
        states("0.4.0+bbbb", BUILD_ROLL_SECS).await,
        BuildHeard::Settled
    );
    // A node hears it and asks: the one that made the check before, whose
    // claim still stands. Then every node hears both.
    run_as("node-0").await;
    tokio::join!(run_as("node-0"), run_as("node-1"), run_as("node-2"));
    // Read once: the two addresses of Germany, nothing of Austria.
    assert_eq!(storefront.lines().len(), fetched + 2);
    assert!(launches.load_country_launch("AT").await.unwrap().is_none());
    let again = germany().await.market.unwrap();
    assert!(again.after_release());
    assert!(again.failure_told_at.is_some());
    let failed: Vec<&str> = again
        .lines
        .iter()
        .filter(|(_, holds, _)| !holds)
        .map(|(key, ..)| key.as_str())
        .collect();
    assert_eq!(failed, vec![MARKET_PAYMENTS, MARKET_LANGUAGE]);
    assert_eq!(
        sent.lock().unwrap().clone(),
        vec![notices::tests::Sent {
            country: "DE".to_owned(),
            found: vec![
                "1 product pages are not worded in de, as the feed is: /de/katzen/kratzbaum?country=DE (fr)."
                    .to_owned(),
            ],
            // Said by the member's check already.
            before: vec!["The shop takes no payments: a shopper cannot pay.".to_owned()],
            recipients: vec!["alice@example.org".to_owned()],
            link: format!(
                "https://dashboard.example/t/{}/launch?country=DE",
                tenant.slug
            ),
        }]
    );
    // The country's path says what the check was made for.
    let step = crate::launch_path::country::country_path(&store, (&db, &NO_RATES), &tenant, "DE")
        .await
        .unwrap()
        .steps
        .into_iter()
        .find(|step| step.key == crate::launch_path::country::STEP_MARKET_CHECK)
        .unwrap();
    assert!(
        step.detail
            .contains(", after a new storefront was deployed. "),
        "{}",
        step.detail
    );

    // Heard again from the start, and stated on, nothing more is read or
    // mailed.
    assert_eq!(
        states("0.4.0+bbbb", 2 * BUILD_ROLL_SECS).await,
        BuildHeard::Known
    );
    tokio::join!(run_as("node-3"), run_as("node-0"));
    assert_eq!(storefront.lines().len(), fetched + 2);
    assert_eq!(sent.lock().unwrap().len(), 1);
}

/// The addresses a line names fit the sentence a check keeps, however long
/// they are, and the ones left out are counted.
#[test]
fn a_line_names_as_many_addresses_as_fit() {
    let long: Vec<String> = (0..9)
        .map(|nth| format!("/de/{}/{nth}", "kategorie-".repeat(12)))
        .collect();
    let said = listed(&long);
    assert!(said.chars().count() < 400, "{said}");
    assert!(said.ends_with(" and 7 more"), "{said}");
    let short: Vec<String> = (0..7).map(|nth| format!("/de/{nth}")).collect();
    assert_eq!(
        listed(&short),
        "/de/0, /de/1, /de/2, /de/3, /de/4 and 2 more"
    );
}
