//! Erases what a deleted shop held (#925), on every node.
//!
//! The events of a deleted shop stay in the store, as every event does: a
//! log is not rewritten. What is erased is everything that makes them
//! readable or shows them:
//!
//! - **its data keys** ([`crate::key_vault`]): the personal data of its
//!   customers, of who wrote to it and of its newsletter's subscribers was
//!   sealed under them, and is noise for good once they are destroyed;
//! - **its rows in the read models** and in this node's own tables
//!   ([`crate::db::forget_tenant`]), all but its invoices, which the law
//!   has the company keep;
//! - **its pictures** ([`crate::media::Media::remove_all_of`]).
//!
//! Each node holds a copy of the three, so each node erases its own: the
//! subscription runs on every node, with a cursor of its own. Every step
//! finds nothing left when asked again.
//!
//! What was never sealed stays in the log, unread: the shop's catalog, its
//! pages and its settings, with the credentials it was trusted with, which
//! are sealed under the platform's key and bound to a tenant no reader
//! finds any more.

use std::sync::Arc;
use std::time::Duration;

use evento::subscription::{Context, SubscriptionBuilder};
use evento::{Executor, metadata::Event};
use timada_tenancy::aggregator::Deleted;

use crate::db::Db;
use crate::key_vault::KeyVault;
use crate::media::Media;

pub use crate::db::SHOP_ERASURE_SUBSCRIPTION as SUBSCRIPTION;

/// How long after a deletion the rows are erased once more. A read model is
/// a moment behind the store: a row about what the shop did in its last
/// second may be written after the first pass. Thirty days offline leave
/// none; a shop deleted at once, minutes after it was made, may.
const SECOND_PASS_AFTER: Duration = Duration::from_secs(60);

/// What the handler erases from.
#[derive(Clone)]
pub struct Erasure {
    pub db: Db,
    pub keys: Arc<KeyVault>,
    pub media: Arc<Media>,
}

impl Erasure {
    /// Erases what this node holds of `tenant_id`.
    pub async fn erase(&self, tenant_id: &str) -> anyhow::Result<()> {
        let keys = self.keys.destroy_all(tenant_id).await?;
        let rows = crate::db::forget_tenant(&self.db, tenant_id).await?;
        let pictures = self.media.remove_all_of(tenant_id).await?;
        tracing::info!(
            tenant = %tenant_id,
            keys,
            rows,
            pictures,
            "a deleted shop's keys, rows and pictures erased on this node"
        );
        Ok(())
    }
}

/// Follows the tenants (the platform's own streams, the default tenant) and
/// erases each one deleted.
pub fn subscription<E: Executor>(erasure: Erasure) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(erasure)
        .handler(on_deleted())
        .any_routing_key()
        // A shop's store key may write any event in the shop's own tenant,
        // under any id: such a `Deleted` is never read.
        .tenant("")
        .retry(5)
}

#[evento::subscription]
async fn on_deleted<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Deleted>,
) -> anyhow::Result<()> {
    let erasure: Erasure = context.extract();
    let tenant_id = event.aggregate_id.to_owned();
    erasure.erase(&tenant_id).await?;
    // Not durable, and need not be: a node that stops in that minute stops
    // its read models too, and what they write on the way back is erased by
    // the next rebuild at the latest.
    tokio::spawn(async move {
        tokio::time::sleep(SECOND_PASS_AFTER).await;
        if let Err(err) = crate::db::forget_tenant(&erasure.db, &tenant_id).await {
            tracing::warn!(tenant = %tenant_id, error = %format!("{err:#}"), "a deleted shop's rows not erased a second time");
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use evento::Turso;
    use timada_core::keys::Key;
    use timada_tenancy::{Command, CreateTenant, DeletionOutcome};

    use super::*;
    use crate::media::test_support::{png, rendered};

    /// A shop deleted and one kept, each with a key, a picture, a row in a
    /// read model and an invoice's: after the subscription's pass the
    /// deleted one keeps its invoice alone, and the other everything.
    #[tokio::test]
    async fn a_deleted_shop_loses_its_keys_rows_and_pictures_on_the_node() {
        let store = Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&store).await.unwrap();
        let db = Db::from(store.clone());
        let keys = crate::key_vault::tests::vault(None);
        let (media, _dir) = crate::media::tests::media_in(None);
        let media = Arc::new(media);
        let tenancy = Command(store.clone());
        let mut shops = Vec::new();
        for name in ["Gone", "Kept"] {
            let shop = tenancy
                .create_tenant(CreateTenant {
                    name: name.to_owned(),
                    owner_user_id: "alice".to_owned(),
                })
                .await
                .unwrap();
            keys.for_tenant(&shop.id)
                .put("k1", &Key::generate())
                .await
                .unwrap();
            media
                .keep(&shop.id, "i1", rendered(&png(90, 60, [1, 2, 3, 255])))
                .await
                .unwrap();
            for table in ["shoppers_tallies", "invoicing_tallies"] {
                db.execute(
                    &format!("INSERT INTO {table} (tenant_id, name, n) VALUES (?1, 'n', 1)"),
                    (shop.id.as_str(),),
                )
                .await
                .unwrap();
            }
            shops.push(shop.id);
        }
        let (gone, kept) = (shops[0].as_str(), shops[1].as_str());
        let now = timada_core::unix_now();
        let outcome = tenancy
            .request_tenant_deletion("alice", gone, "Gone", true, now)
            .await
            .unwrap();
        assert_eq!(outcome, DeletionOutcome::Deleted);

        let erasure = Erasure {
            db: db.clone(),
            keys: keys.clone(),
            media: media.clone(),
        };
        subscription::<Turso>(erasure)
            .run_once(&store)
            .await
            .unwrap();

        let rows = |table: &'static str| {
            let db = db.clone();
            async move {
                let rows: Vec<(String,)> = db
                    .fetch_all(&format!("SELECT tenant_id FROM {table}"), ())
                    .await
                    .unwrap();
                rows.into_iter().map(|(tenant,)| tenant).collect::<Vec<_>>()
            }
        };
        assert_eq!(rows("shoppers_tallies").await, [kept]);
        let mut invoices = rows("invoicing_tallies").await;
        invoices.sort();
        let mut both = vec![gone.to_owned(), kept.to_owned()];
        both.sort();
        assert_eq!(invoices, both, "invoices are kept");
        assert_eq!(keys.for_tenant(gone).get("k1").await.unwrap(), None);
        assert!(keys.for_tenant(kept).get("k1").await.unwrap().is_some());
        assert_eq!(media.remove_all_of(gone).await.unwrap(), 0, "none left");
        assert_eq!(media.remove_all_of(kept).await.unwrap(), 2);
    }
}
