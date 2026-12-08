//! A member's search at the supplier, against the stand-in: what a page
//! and its deliveries cost of the app's day, and what is kept.

use timada_aliexpress::{SearchQuery, SearchSort};
use timada_catalog::DeliveryDays;

use super::*;
use crate::aliexpress::search::{Delivered, Filters, NoSearch};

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
    assert!(within(12).keeps_delivered(deliveries[0].as_ref()));
    assert!(!within(11).keeps_delivered(deliveries[0].as_ref()));
    assert!(within(11).keeps_delivered(deliveries[2].as_ref()));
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
