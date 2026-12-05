//! Where an item's import is to be filed, by the item
//! ([`crate::aggregator::filing`]): what an import asked for with a
//! category says before it asks, and what the node that imports the item
//! reads once the draft is there.

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};

use crate::aggregator::filing::{Filed, ImportFiling, Wanted};
use crate::error::AliexpressError;
use crate::value_object::{aliexpress_product_id, import_filing_id};

/// How many times the stream is written again when another write to it
/// landed at the same moment.
const WRITE_ATTEMPTS: usize = 3;

/// Where the import of one item is filed.
#[evento::projection(id = id, name = "timada-aliexpress/ImportFilingState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ImportFilingState {
    pub id: String,
    /// The category last wanted for it.
    pub category_id: String,
    /// Whether an import has yet to file its draft there.
    pub pending: bool,
}

pub fn import_filing_projection<E: Executor>() -> Projection<E, ImportFilingState> {
    Projection::new::<ImportFiling>()
        .handler(on_wanted())
        .handler(on_filed())
        .strict()
}

#[evento::handler]
async fn on_wanted(event: Event<Wanted>, filing: &mut ImportFilingState) -> anyhow::Result<()> {
    filing.id = event.aggregate_id.to_owned();
    filing.category_id = event.data.category_id.to_owned();
    filing.pending = true;
    Ok(())
}

#[evento::handler]
async fn on_filed(_event: Event<Filed>, filing: &mut ImportFilingState) -> anyhow::Result<()> {
    filing.pending = false;
    Ok(())
}

impl<E: Executor> super::Command<E> {
    /// Where the import of the item `ae_product_id` is filed; `None` for an
    /// item no import was asked for with a category.
    pub async fn load_import_filing(
        &self,
        ae_product_id: &str,
    ) -> anyhow::Result<Option<ImportFilingState>> {
        import_filing_projection()
            .load(import_filing_id(&aliexpress_product_id(ae_product_id)))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Says the draft the import of `ae_product_id` makes goes in
    /// `category_id`. Wanted there already and not filed yet, nothing is
    /// written.
    pub async fn want_import_filed(
        &self,
        actor: &str,
        ae_product_id: &str,
        category_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), AliexpressError> {
        let wanted = Wanted {
            category_id: category_id.to_owned(),
            wanted_by: actor.to_owned(),
        };
        let id = import_filing_id(&aliexpress_product_id(ae_product_id));
        for attempt in 1..=WRITE_ATTEMPTS {
            let written = match self.load_import_filing(ae_product_id).await? {
                Some(filing) if filing.pending && filing.category_id == category_id => {
                    return Ok(());
                }
                Some(filing) => {
                    filing
                        .write()?
                        .routing_key_opt(routing_key.clone())
                        .event(&wanted)
                        .tenant(&self.tenant)
                        .commit(&self.executor)
                        .await
                }
                None => {
                    evento::append(&id)
                        .original_version(0)
                        .routing_key_opt(routing_key.clone())
                        .event(&wanted)
                        .tenant(&self.tenant)
                        .commit(&self.executor)
                        .await
                }
            };
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }

    /// Records that the import of `ae_product_id` filed its draft
    /// `product_id` where it was wanted. Whether it was written: nothing
    /// pending is left alone.
    pub async fn record_import_filed(
        &self,
        actor: &str,
        ae_product_id: &str,
        product_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, AliexpressError> {
        let Some(filing) = self.load_import_filing(ae_product_id).await? else {
            return Ok(false);
        };
        if !filing.pending {
            return Ok(false);
        }
        let written = filing
            .write()?
            .routing_key_opt(routing_key)
            .event(&Filed {
                product_id: product_id.to_owned(),
                filed_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await;
        match written {
            Ok(_) => Ok(true),
            // Another node filed it, or it was wanted elsewhere since.
            Err(WriteError::InvalidOriginalVersion) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }
}
