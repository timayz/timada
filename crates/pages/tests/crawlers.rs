mod common;

use common::*;
use timada_pages::CrawlerSettings;

#[tokio::test]
async fn every_crawler_is_welcome_until_the_merchant_says_otherwise() {
    let pages = command().await;
    assert_eq!(pages.crawlers().await.unwrap(), CrawlerSettings::default());
    assert!(pages.load_crawlers().await.unwrap().is_none());

    let refused = CrawlerSettings {
        training_refused: true,
    };
    pages.set_crawlers(ALICE, refused).await.unwrap();
    assert_eq!(pages.crawlers().await.unwrap(), refused);

    // The same choice again writes nothing.
    let version = |state: Option<timada_pages::CrawlersState>| state.unwrap().aggregate_version;
    let before = version(pages.load_crawlers().await.unwrap());
    pages.set_crawlers(ALICE, refused).await.unwrap();
    assert_eq!(version(pages.load_crawlers().await.unwrap()), before);

    // And it is taken back.
    pages
        .set_crawlers(ALICE, CrawlerSettings::default())
        .await
        .unwrap();
    assert!(!pages.crawlers().await.unwrap().training_refused);
}
