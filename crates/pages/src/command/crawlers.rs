use evento::{Executor, ProjectionAggregate, metadata::Event};

use crate::aggregator::CrawlersSet;
use crate::error::PageError;
use crate::value_object::crawlers_id;

/// What the shop tells the crawlers of AI companies, as the merchant set
/// it. Before they say anything, every crawler is welcome, as it was before
/// there was a choice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CrawlerSettings {
    /// Whether the crawlers that gather pages to train AI models
    /// ([`TRAINING_CRAWLERS`](crate::TRAINING_CRAWLERS)) are asked to stay
    /// out of the whole shop.
    pub training_refused: bool,
}

/// The write model of what the shop tells crawlers, and what a storefront
/// copies of it.
#[evento::projection(id = id, name = "timada-pages/CrawlersState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CrawlersState {
    pub id: String,
    pub settings: CrawlerSettings,
}

pub fn crawlers_projection<E: Executor>() -> evento::Projection<E, CrawlersState> {
    crawlers_reading().strict()
}

/// [`crawlers_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn crawlers_reading<E: Executor>() -> evento::Projection<E, CrawlersState> {
    evento::Projection::new::<crate::aggregator::Crawlers>().handler(on_crawlers_set())
}

#[evento::handler]
async fn on_crawlers_set(
    event: Event<CrawlersSet>,
    state: &mut CrawlersState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.settings = CrawlerSettings {
        training_refused: event.data.training_refused,
    };
    Ok(())
}

impl<E: Executor> super::Command<E> {
    /// What the shop tells crawlers; `None` before it is first set.
    pub async fn load_crawlers(&self) -> anyhow::Result<Option<CrawlersState>> {
        crawlers_projection()
            .load(crawlers_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// What the shop tells crawlers as it is set: every one welcome before
    /// the first time.
    pub async fn crawlers(&self) -> anyhow::Result<CrawlerSettings> {
        Ok(self
            .load_crawlers()
            .await?
            .map(|state| state.settings)
            .unwrap_or_default())
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Sets what the shop tells crawlers as `settings` say, whole. Settings
    /// that change nothing write nothing.
    pub async fn set_crawlers(
        &self,
        actor: &str,
        settings: CrawlerSettings,
        routing_key: Option<String>,
    ) -> Result<(), PageError> {
        let state = self.load_crawlers().await?;
        let was = state
            .as_ref()
            .map(|state| state.settings)
            .unwrap_or_default();
        if was == settings {
            return Ok(());
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(crawlers_id());
                write.original_version(0);
                write
            }
        };
        write
            .routing_key_opt(routing_key)
            .event(&CrawlersSet {
                training_refused: settings.training_refused,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }
}
