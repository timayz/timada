//! What the shop tells the crawlers of AI companies, as the merchant set it
//! in the back office (`timada-pages`): whether the ones that gather pages
//! to train models are asked to stay out. The catalog subscription copies
//! it into `storefront_crawlers`; [`robots_txt_for`](crate::robots_txt_for)
//! writes it into `robots.txt`. A shop that never said welcomes every
//! crawler.

use evento::{Executor, metadata::RawEvent, subscription::Context};
use timada_core::db::Db;
use timada_pages::aggregator::Crawlers;
use timada_pages::crawlers_projection;
use topcoat_core::context::Cx;
use topcoat_core::error::{Error, Result};

use crate::context::store;

/// What a shop's `robots.txt` tells the crawlers of AI companies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CrawlerRules {
    /// Whether the crawlers that gather pages to train AI models are asked
    /// to stay out of the whole shop.
    pub training_refused: bool,
}

/// The rules as the storefront's copy has them: every crawler welcome
/// while the shop never said.
pub async fn shop_crawler_rules(db: &Db) -> anyhow::Result<CrawlerRules> {
    let row: Option<(bool,)> = db
        .fetch_optional("SELECT training_refused FROM storefront_crawlers", ())
        .await?;
    Ok(CrawlerRules {
        training_refused: row.is_some_and(|(refused,)| refused),
    })
}

/// The rules of the shop this request is for; see [`shop_crawler_rules`].
pub async fn crawler_rules(cx: &Cx) -> Result<CrawlerRules> {
    shop_crawler_rules(store(cx).db())
        .await
        .map_err(Error::from_anyhow)
}

/// Copies what the shop tells crawlers.
#[evento::subscription_all]
pub(crate) async fn on_crawlers_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Crawlers>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let settings = crawlers_projection()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
        .map(|state| state.settings)
        .unwrap_or_default();
    db.execute(
        "INSERT INTO storefront_crawlers (id, training_refused) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET training_refused = excluded.training_refused",
        (settings.training_refused,),
    )
    .await?;
    Ok(())
}
