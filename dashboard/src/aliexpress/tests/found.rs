//! A member's search at the supplier, against the stand-in: what a page
//! and its deliveries cost of the app's day, and what is kept.

use serde_json::{Value, json};
use timada_aliexpress::{SearchQuery, SearchSort};
use timada_catalog::DeliveryDays;
use timada_tenancy::{
    MintAgentKey, PERMISSION_ALIEXPRESS_MANAGE, PERMISSION_PRODUCTS_READ,
    PERMISSION_PROPOSALS_PREPARE,
};

use super::*;
use crate::aliexpress::search::{Delivered, Filters, NoSearch};
use crate::mcp::{Deps, handle};
use crate::rate_limit::RateLimiter;

fn keyword(page: u32) -> SearchQuery {
    SearchQuery {
        keyword: "cat tunnel".to_owned(),
        category_id: None,
        sort: SearchSort::Relevance,
        page,
    }
}

#[tokio::test]
async fn a_page_is_one_call_and_is_kept_for_the_next_look() {
    let shop = Shop::new().await;
    let searcher = shop
        .aliexpress
        .searcher(&shop.store, &shop.tenant)
        .await
        .unwrap()
        .unwrap();
    let searches = || shop.stand_in.searches.load(Ordering::SeqCst);

    let page = searcher.page(&keyword(1)).await.unwrap();
    assert_eq!(page.total, 3);
    let titles: Vec<&str> = page.results.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(titles, ["Cat Tunnel", "Cat Tunnel Mini", "Cat Tunnel XL"]);
    assert_eq!(page.results[0].product_id, AE_PRODUCT);
    assert_eq!(page.results[0].price_cents, Some(431));
    assert_eq!(page.results[0].currency, "EUR");
    assert_eq!(searches(), 1);

    // Read again, worded another way: the answer kept, no call.
    let again = SearchQuery {
        keyword: "  Cat Tunnel ".to_owned(),
        ..keyword(1)
    };
    assert_eq!(searcher.page(&again).await.unwrap(), page);
    assert_eq!(searches(), 1);

    // Another page, another sort: each a search of its own.
    assert!(searcher.page(&keyword(2)).await.unwrap().results.is_empty());
    let sorted = SearchQuery {
        sort: SearchSort::Orders,
        ..keyword(1)
    };
    searcher.page(&sorted).await.unwrap();
    assert_eq!(searches(), 3);
}

#[tokio::test]
async fn a_delivery_is_one_call_a_result_and_is_kept() {
    let shop = Shop::new().await;
    *shop.stand_in.ships_from.lock().unwrap() = Some("CN".to_owned());
    let searcher = shop
        .aliexpress
        .searcher(&shop.store, &shop.tenant)
        .await
        .unwrap()
        .unwrap();
    let page = searcher.page(&keyword(1)).await.unwrap();
    let results: Vec<_> = page.results.iter().collect();
    let freights = || shop.stand_in.freights.load(Ordering::SeqCst);
    let before = freights();

    let (deliveries, wait) = searcher.deliveries(&results).await;
    let offered = Delivered::Offered {
        fee_cents: 0,
        days: Some(DeliveryDays::new(7, 12).unwrap()),
        ships_from: Some("CN".to_owned()),
    };
    // The third names no combination to ask about: unread, and no call.
    assert_eq!(
        deliveries,
        vec![Some(offered.clone()), Some(offered.clone()), None]
    );
    assert_eq!(wait, None);
    assert_eq!(freights(), before + 2);

    // Asked again, nothing is.
    let (again, _) = searcher.deliveries(&results).await;
    assert_eq!(again, deliveries);
    assert_eq!(freights(), before + 2);

    // What was read passes a filter or not; what was not stays.
    let within = |days| Filters {
        within_days: Some(days),
        ..Filters::default()
    };
    assert!(within(12).keeps_delivered(deliveries[0].as_ref(), "FR"));
    assert!(!within(11).keeps_delivered(deliveries[0].as_ref(), "FR"));
    assert!(within(11).keeps_delivered(deliveries[2].as_ref(), "FR"));
}

/// Ten calls a day leave the searches one: the second search is told how
/// long to wait, and the deliveries of a page are read as far as the lane
/// goes.
#[tokio::test]
async fn a_search_past_its_part_of_the_day_is_told_to_come_back() {
    let shop = Shop::spending(10).await;
    let searcher = shop
        .aliexpress
        .searcher(&shop.store, &shop.tenant)
        .await
        .unwrap()
        .unwrap();
    let page = searcher.page(&keyword(1)).await.unwrap();
    assert_eq!(page.results.len(), 3);

    // A day's tenth is one call: the next comes a day later.
    let refused = searcher.page(&keyword(2)).await.unwrap_err();
    assert!(
        matches!(refused, NoSearch::Wait(secs) if secs > 80_000),
        "{refused:?}"
    );
    assert_eq!(shop.stand_in.searches.load(Ordering::SeqCst), 1);
    // The page kept still answers.
    assert_eq!(searcher.page(&keyword(1)).await.unwrap(), page);

    let before = shop.stand_in.freights.load(Ordering::SeqCst);
    let results: Vec<_> = page.results.iter().collect();
    let (deliveries, wait) = searcher.deliveries(&results).await;
    assert_eq!(deliveries, vec![None, None, None]);
    assert!(wait.is_some_and(|secs| secs > 80_000), "{wait:?}");
    assert_eq!(shop.stand_in.freights.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn a_shop_that_buys_nothing_yet_cannot_search() {
    let shop = Shop::new().await;
    let mut tenant = shop.tenant.clone();
    tenant.aliexpress = None;
    let refused = shop
        .aliexpress
        .searcher(&shop.store, &tenant)
        .await
        .unwrap()
        .err();
    assert_eq!(refused, Some(NoSearch::NotConfigured));
    tenant = shop.tenant.clone();
    tenant.company = None;
    let refused = shop
        .aliexpress
        .searcher(&shop.store, &tenant)
        .await
        .unwrap()
        .err();
    assert_eq!(refused, Some(NoSearch::NoCompany));
}

/// Calls `search_supplier` with a key of the owner's: whether it was
/// refused, and what it answered.
async fn search_as_agent(shop: &Shop, token: &str, mut arguments: Value) -> (bool, Value) {
    arguments["shop"] = json!(shop.tenant.slug);
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "search_supplier", "arguments": arguments },
    });
    let answer = handle(
        &shop.store,
        &shop.db,
        &RateLimiter::new(None),
        Deps {
            aliexpress: Some(shop.aliexpress.as_ref()),
            ..Deps::default()
        },
        Some(&format!("Bearer {token}")),
        body.to_string().as_bytes(),
        crate::auth::now(),
    )
    .await
    .unwrap();
    let body = answer.body.unwrap();
    // Arguments that do not fit the tool are the protocol's own error.
    if let Some(why) = body["error"]["message"].as_str() {
        return (true, json!(why));
    }
    let result = &body["result"];
    let said = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text in {body}"));
    (
        result["isError"].as_bool().unwrap(),
        serde_json::from_str(said).unwrap_or_else(|_| json!(said)),
    )
}

/// A key of the owner's holding `permissions` in the shop.
async fn agent_key(shop: &Shop, permissions: &[&str]) -> String {
    timada_tenancy::Command(shop.store.clone())
        .mint_agent_key(
            ALICE,
            MintAgentKey {
                label: "Claude".to_owned(),
                shops: vec![(
                    shop.tenant.id.clone(),
                    permissions.iter().map(|held| (*held).to_owned()).collect(),
                )],
                ..MintAgentKey::default()
            },
        )
        .await
        .unwrap()
        .token
}

#[tokio::test]
async fn an_agent_searches_the_supplier_and_is_told_what_the_shop_sells_already() {
    let shop = Shop::new().await;
    let searches = || shop.stand_in.searches.load(Ordering::SeqCst);
    let freights = || shop.stand_in.freights.load(Ordering::SeqCst);

    // A key that prepares proposals does not search: the search is the
    // AliExpress page's, and asks what it asks.
    let preparing = agent_key(
        &shop,
        &[PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE],
    )
    .await;
    let (refused, why) =
        search_as_agent(&shop, &preparing, json!({ "keyword": "cat tunnel" })).await;
    assert!(refused, "{why}");
    assert_eq!(searches(), 0);

    let token = agent_key(&shop, &[PERMISSION_ALIEXPRESS_MANAGE]).await;
    let (refused, answer) =
        search_as_agent(&shop, &token, json!({ "keyword": "cat tunnel" })).await;
    assert!(!refused, "{answer}");
    assert_eq!(searches(), 1);
    assert_eq!(answer["total"], 3);
    assert_eq!(answer["pages"], 1);
    assert_eq!(answer["read"], 3);
    assert_eq!(answer["currency"], "EUR");
    assert_eq!(answer["ships_to"], "FR");
    assert_eq!(answer["sort"], "relevance");
    let results = answer["results"].as_array().unwrap();
    assert_eq!(results.len(), 3, "{answer}");
    // The first is the one the shop sells; the others are to import.
    assert_eq!(results[0]["ae_product_id"], AE_PRODUCT);
    assert_eq!(results[0]["in_shop"], "linked");
    assert_eq!(results[0]["product_id"], json!(shop.product_id));
    assert_eq!(results[0]["title"], "Cat Tunnel");
    assert_eq!(results[0]["price"], "4.31");
    assert_eq!(results[0]["orders"], "1,000+");
    assert_eq!(results[0]["rating"], "4.8");
    assert_eq!(results[0]["good_reviews_percent"], "96.0");
    assert_eq!(results[0]["ae_category"], "200003696");
    assert_eq!(results[1]["in_shop"], "no");
    assert_eq!(results[1]["product_id"], Value::Null);
    assert_eq!(results[1]["rating"], Value::Null);
    // The delivery was not asked for: nothing is said of it, nor read.
    assert_eq!(results[0].get("delivery"), None);
    assert_eq!(answer["delivery_unread"], Value::Null);

    // Narrowed, with the deliveries: the page kept answers, and a delivery
    // is read for what the rating left only.
    let before = freights();
    let (refused, answer) = search_as_agent(
        &shop,
        &token,
        json!({ "keyword": "Cat Tunnel", "min_rating": "4.5", "max_price": "10.00", "delivery": true }),
    )
    .await;
    assert!(!refused, "{answer}");
    assert_eq!(searches(), 1);
    assert_eq!(freights(), before + 1);
    let results = answer["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{answer}");
    assert_eq!(answer["read"], 3);
    assert_eq!(
        results[0]["delivery"],
        json!({
            "read": true, "offered": true, "fee": "0.00",
            "days_min": 7, "days_max": 12, "ships_from": null,
        })
    );
    assert_eq!(answer["delivery_unread"], 0);

    // The one that names no combination is listed, its delivery unread.
    let (_, answer) = search_as_agent(
        &shop,
        &token,
        json!({ "keyword": "cat tunnel", "min_price": "15.00", "within_days": 12 }),
    )
    .await;
    let results = answer["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{answer}");
    assert_eq!(results[0]["title"], "Cat Tunnel XL");
    assert_eq!(results[0]["delivery"], json!({ "read": false }));
    assert_eq!(answer["delivery_unread"], 1);

    // What does not read is refused, and asks AliExpress nothing.
    for arguments in [
        json!({}),
        json!({ "keyword": "cat tunnel", "sort": "price" }),
        json!({ "keyword": "cat tunnel", "page": 0 }),
        json!({ "keyword": "cat tunnel", "min_price": "cheap" }),
        json!({ "keyword": "cat tunnel", "min_price": "9.00", "max_price": "5.00" }),
        json!({ "keyword": "cat tunnel", "min_rating": "6" }),
        json!({ "keyword": "cat tunnel", "ships_from": "China" }),
        json!({ "keyword": "cat tunnel", "ae_category": "toys" }),
        json!({ "keyword": "cat tunnel", "delivery": "yes" }),
    ] {
        let (refused, why) = search_as_agent(&shop, &token, arguments.clone()).await;
        assert!(refused, "{arguments}: {why}");
    }
    assert_eq!(searches(), 1);
}

/// Ten calls a day leave the searches one: an agent draws on the lane the
/// members' searches draw on, and is told when it has a call again.
#[tokio::test]
async fn an_agent_past_the_searches_part_of_the_day_is_told_to_come_back() {
    let shop = Shop::spending(10).await;
    let token = agent_key(&shop, &[PERMISSION_ALIEXPRESS_MANAGE]).await;
    let (refused, answer) =
        search_as_agent(&shop, &token, json!({ "keyword": "cat tunnel" })).await;
    assert!(!refused, "{answer}");

    let (refused, why) =
        search_as_agent(&shop, &token, json!({ "keyword": "cat tunnel", "page": 2 })).await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("search again in"), "{why}");
    assert_eq!(shop.stand_in.searches.load(Ordering::SeqCst), 1);

    // The page kept still answers; its deliveries are left unread, with
    // how long until one can be.
    let (refused, answer) = search_as_agent(
        &shop,
        &token,
        json!({ "keyword": "cat tunnel", "delivery": true }),
    )
    .await;
    assert!(!refused, "{answer}");
    assert_eq!(answer["delivery_unread"], 3);
    assert!(
        answer["wait_seconds"]
            .as_u64()
            .is_some_and(|secs| secs > 80_000),
        "{answer}"
    );
}
