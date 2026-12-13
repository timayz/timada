//! What the store's database holds on this platform: the read model of every
//! context and the dashboard's own tables, listed for the store the kernel
//! opens ([`timada_dashboard_kernel::db`]). A context is added here the day
//! its crate is.

use std::path::Path;

use anyhow::Result;
use evento::turso::migrate::Migrations;
#[allow(unused_imports)]
pub use timada_dashboard_kernel::db::{
    Connection, Db, ReadModel, Schema, Store, check_temp_dir, prepare_dir, rebuild_read_model,
    remove_store, store_files, with_suffix,
};

/// The read models and the node's own tables, as [`migrate_store`] creates
/// them.
pub static SCHEMA: Schema = Schema {
    read_models: STORE_READ_MODELS,
    node_tables: NODE_TABLES,
};

/// Creates the store at `path` if needed and applies the pending migrations
/// of its schema: what the `migrate` command does.
pub async fn migrate_store(path: &Path) -> Result<Store> {
    timada_dashboard_kernel::db::migrate_store(path, &SCHEMA).await
}

/// Opens the store at `path` as [`migrate_store`] left it, and changes
/// nothing in its schema.
pub async fn open_store(path: &Path) -> Result<Store> {
    timada_dashboard_kernel::db::open_store(path, &SCHEMA).await
}

/// Applies the pending migrations of the read models in the store, and of
/// this node's own tables (what [`migrate_store`] does; for a store a test
/// built in memory).
#[allow(dead_code)]
pub async fn migrate_store_read_models(store: &Store) -> Result<()> {
    timada_dashboard_kernel::db::migrate_store_read_models(store, &SCHEMA).await
}

/// Empties the read models in the store, as the node does before it copies
/// the store from a peer.
#[cfg(test)]
pub async fn reset_store_read_models(store: &Store) -> Result<()> {
    timada_dashboard_kernel::db::reset_store_read_models(store, &SCHEMA).await
}

/// The read models the `rebuild` command knows, by name.
pub fn read_models() -> impl Iterator<Item = &'static ReadModel> {
    SCHEMA.read_models()
}

/// The read model called `name`, if any.
pub fn read_model(name: &str) -> Option<&'static ReadModel> {
    SCHEMA.read_model(name)
}

const STORE_READ_MODELS: &[ReadModel] = &[
    ReadModel {
        name: Some("identity"),
        subscriptions: &[timada_identity::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_identity::MIGRATIONS,
        tables: timada_identity::TABLES,
    },
    ReadModel {
        name: Some("tenancy"),
        subscriptions: &[
            timada_tenancy::READ_MODEL_SUBSCRIPTION,
            timada_tenancy::MEMBER_AUDIT_SUBSCRIPTION,
            timada_tenancy::ALIEXPRESS_ACCOUNTS_SUBSCRIPTION,
        ],
        sagas: &[],
        migrations: &timada_tenancy::MIGRATIONS,
        tables: timada_tenancy::TABLES,
    },
    ReadModel {
        name: Some("catalog"),
        subscriptions: &[timada_catalog::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_catalog::MIGRATIONS,
        tables: timada_catalog::TABLES,
    },
    ReadModel {
        name: Some("pages"),
        subscriptions: &[timada_pages::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_pages::MIGRATIONS,
        tables: timada_pages::TABLES,
    },
    ReadModel {
        name: Some("reviews"),
        subscriptions: &[timada_reviews::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_reviews::MIGRATIONS,
        tables: timada_reviews::TABLES,
    },
    ReadModel {
        name: Some("discounts"),
        subscriptions: &[timada_discounts::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_discounts::MIGRATIONS,
        tables: timada_discounts::TABLES,
    },
    ReadModel {
        name: Some("support"),
        subscriptions: &[timada_support::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_support::MIGRATIONS,
        tables: timada_support::TABLES,
    },
    ReadModel {
        name: Some("orders"),
        subscriptions: &[timada_orders::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_orders::MIGRATIONS,
        tables: timada_orders::TABLES,
    },
    // The dashboard's own: the mails its sagas owe (`mailroom/schema.rs`).
    ReadModel {
        name: None,
        subscriptions: &[],
        sagas: &[],
        migrations: &crate::mailroom::MIGRATIONS,
        tables: crate::mailroom::TABLES,
    },
    // The pictures' files, as the store knows them (`media/schema.rs`),
    // filled from the catalog's, the pages', the reviews' and the tenants'
    // streams.
    ReadModel {
        name: Some("media"),
        subscriptions: &[crate::media::SUBSCRIPTION, crate::media::LOGO_SUBSCRIPTION],
        sagas: &[],
        migrations: &crate::media::MIGRATIONS,
        tables: crate::media::TABLES,
    },
    ReadModel {
        name: Some("shoppers"),
        subscriptions: &[timada_shoppers::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_shoppers::MIGRATIONS,
        tables: timada_shoppers::TABLES,
    },
    ReadModel {
        name: Some("invoicing"),
        subscriptions: &[timada_invoicing::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_invoicing::MIGRATIONS,
        tables: timada_invoicing::TABLES,
    },
    ReadModel {
        name: Some("newsletter"),
        subscriptions: &[timada_newsletter::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_newsletter::MIGRATIONS,
        tables: timada_newsletter::TABLES,
    },
    ReadModel {
        name: Some("automations"),
        subscriptions: &[timada_automations::READ_MODEL_SUBSCRIPTION],
        // The subscription that starts runs keeps the listeners, the
        // checkouts and the starts left to other nodes among these tables.
        sagas: &[timada_automations::TRIGGER_SUBSCRIPTION],
        migrations: &timada_automations::MIGRATIONS,
        tables: timada_automations::TABLES,
    },
    ReadModel {
        name: Some("aliexpress"),
        subscriptions: &[timada_aliexpress::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_aliexpress::MIGRATIONS,
        tables: timada_aliexpress::TABLES,
    },
    ReadModel {
        name: Some("research"),
        subscriptions: &[timada_research::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_research::MIGRATIONS,
        tables: timada_research::TABLES,
    },
    ReadModel {
        name: Some("google"),
        subscriptions: &[timada_google::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_google::MIGRATIONS,
        tables: timada_google::TABLES,
    },
    ReadModel {
        name: Some("proposals"),
        subscriptions: &[timada_proposals::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_proposals::MIGRATIONS,
        tables: timada_proposals::TABLES,
    },
    ReadModel {
        name: Some("writer"),
        subscriptions: &[timada_writer::READ_MODEL_SUBSCRIPTION],
        sagas: &[],
        migrations: &timada_writer::MIGRATIONS,
        tables: timada_writer::TABLES,
    },
];

/// The tables that are this node's own in the store's database
/// ([`Schema::node_tables`]).
const NODE_TABLES: &[&Migrations<'static>] = &[
    &timada_aliexpress::NODE_MIGRATIONS,
    &crate::media::NODE_MIGRATIONS,
];

#[cfg(test)]
mod tests {
    use evento::Turso;
    use evento::turso::migrate::MIGRATIONS_TABLE;

    use super::*;

    /// After a reset the read-model tables are there again, empty, with
    /// their indexes and the rows their migrations put in (the totals), and
    /// the migrations are recorded again, so the next `open_store` finds
    /// nothing left to apply.
    #[tokio::test]
    async fn a_reset_recreates_the_read_models_empty() {
        let store = Turso::in_memory_concurrent().await.unwrap();
        migrate_store_read_models(&store).await.unwrap();
        let db = Db::from(store.clone());
        let schema_before = schema(&db).await;
        let migrations_before: i64 = db
            .fetch_scalar(&format!("SELECT count(*) FROM {MIGRATIONS_TABLE}"), ())
            .await
            .unwrap();
        db.execute(
            "INSERT INTO identity_users (id, account, label, is_admin, deleted, registered_at, \
             sign_in_count, oauth2_count, passkey_count, has_password, account_search, label_search) \
             VALUES ('u1', 'ada@example.com', 'Ada', 0, 0, 1, 0, 0, 0, 1, 'ada', 'ada')",
            (),
        )
        .await
        .unwrap();
        db.execute("UPDATE identity_totals SET users = 1 WHERE id = 1", ())
            .await
            .unwrap();

        reset_store_read_models(&store).await.unwrap();

        let users: i64 = db
            .fetch_scalar("SELECT count(*) FROM identity_users", ())
            .await
            .unwrap();
        assert_eq!(users, 0, "the rows are gone");
        let totals: i64 = db
            .fetch_scalar("SELECT users FROM identity_totals WHERE id = 1", ())
            .await
            .unwrap();
        assert_eq!(totals, 0, "the totals row is back at zero");
        assert_eq!(
            schema(&db).await,
            schema_before,
            "tables and indexes as before"
        );
        let migrations_after: i64 = db
            .fetch_scalar(&format!("SELECT count(*) FROM {MIGRATIONS_TABLE}"), ())
            .await
            .unwrap();
        assert_eq!(
            migrations_after, migrations_before,
            "every migration recorded again"
        );
        // Nothing left for the next open to apply.
        migrate_store_read_models(&store).await.unwrap();
    }

    /// Each read model's list of tables is what its migrations create, no
    /// more and no less: a table left off the list would survive a copy of
    /// the store with stale rows, and its migration would fail to run again.
    #[tokio::test]
    async fn every_read_model_lists_the_tables_its_migrations_create() {
        for read_model in STORE_READ_MODELS {
            let store = Turso::in_memory_concurrent().await.unwrap();
            let mut conn = store.connect().unwrap();
            read_model
                .migrations
                .to_latest(&mut conn)
                .await
                .map_err(|(_, err)| err)
                .unwrap();
            let mut created: Vec<String> = schema(&Db::from(store))
                .await
                .into_iter()
                .filter(|(kind, _)| kind == "table")
                .map(|(_, name)| name)
                .collect();
            created.sort();
            let mut listed: Vec<String> = read_model.tables.iter().map(|t| t.to_string()).collect();
            listed.sort();
            assert_eq!(created, listed, "{}", read_model.migrations.app());
        }
    }

    /// A rebuilt read model is empty and its subscription, cursor forgotten
    /// (work group prefix and all), fills it again from the start of the store.
    #[tokio::test]
    async fn a_rebuilt_read_model_is_filled_again_from_the_start() {
        use evento::Evento;
        use timada_tenancy::{Command, CreateTenant, active_tenant_ids};

        let turso = Turso::in_memory_concurrent().await.unwrap();
        migrate_store_read_models(&turso).await.unwrap();
        let store = Evento::new(turso.clone()).default_routing_key("eu");
        let db = Db::from(turso.clone());
        let tenant = Command(store.clone())
            .create_tenant(CreateTenant {
                name: "acme".into(),
                owner_user_id: "alice".into(),
            })
            .await
            .unwrap();
        let mut subscription = timada_tenancy::read_model_subscription::<Evento>(db.clone());
        subscription.run_once(&store).await.unwrap();
        assert!(active_tenant_ids(&db).await.unwrap().contains(&tenant.id));
        let key = format!("eu.{}", timada_tenancy::READ_MODEL_SUBSCRIPTION);
        let cursors = |key: String| {
            let db = db.clone();
            async move {
                db.fetch_scalar::<i64>("SELECT count(*) FROM subscriber WHERE key = ?1", [key])
                    .await
                    .unwrap()
            }
        };
        assert_eq!(
            cursors(key.clone()).await,
            1,
            "the cursor carries the work group"
        );

        rebuild_read_model(&turso, read_model("tenancy").unwrap())
            .await
            .unwrap();

        assert!(active_tenant_ids(&db).await.unwrap().is_empty(), "emptied");
        assert_eq!(cursors(key.clone()).await, 0, "the cursor is forgotten");
        let mut subscription = timada_tenancy::read_model_subscription::<Evento>(db.clone());
        subscription.run_once(&store).await.unwrap();
        assert!(
            active_tenant_ids(&db).await.unwrap().contains(&tenant.id),
            "filled again from the start"
        );
        assert_eq!(cursors(key).await, 1);
        assert!(
            read_model("mailroom").is_none(),
            "the sagas' tables are not rebuilt alone"
        );
    }

    /// A rebuild also forgets the cursor of a saga that keeps tables among
    /// the read model's (the automations' listeners): it fills them again
    /// from the start of the store, rather than leave them empty.
    #[tokio::test]
    async fn a_rebuild_forgets_the_sagas_that_keep_its_tables() {
        use evento::Evento;

        let turso = Turso::in_memory_concurrent().await.unwrap();
        migrate_store_read_models(&turso).await.unwrap();
        let store = Evento::new(turso.clone()).default_routing_key("eu");
        let db = Db::from(turso.clone());
        let automations = timada_automations::Command::new(store.clone(), "acme");
        let id = automations
            .create_scenario("alice", "Big orders")
            .await
            .unwrap();
        automations.archive_scenario("alice", &id).await.unwrap();
        timada_automations::read_model_subscription::<Evento>(db.clone())
            .run_once(&store)
            .await
            .unwrap();
        timada_automations::listener_subscription::<Evento>(db.clone())
            .run_once(&store)
            .await
            .unwrap();
        let cursor = |key: &str| {
            let db = db.clone();
            let key = format!("eu.{key}");
            async move {
                db.fetch_scalar::<i64>("SELECT count(*) FROM subscriber WHERE key = ?1", [key])
                    .await
                    .unwrap()
            }
        };
        assert_eq!(cursor(timada_automations::TRIGGER_SUBSCRIPTION).await, 1);

        rebuild_read_model(&turso, read_model("automations").unwrap())
            .await
            .unwrap();

        assert_eq!(cursor(timada_automations::READ_MODEL_SUBSCRIPTION).await, 0);
        assert_eq!(
            cursor(timada_automations::TRIGGER_SUBSCRIPTION).await,
            0,
            "the saga's cursor is forgotten with its tables"
        );
    }

    /// Every table and index of the read models, by name: what is neither
    /// the store's own nor the migrations' record.
    async fn schema(db: &Db) -> Vec<(String, String)> {
        let mut rows: Vec<(String, String)> = db
            .fetch_all(
                "SELECT type, name FROM sqlite_schema \
                 WHERE type IN ('table', 'index') AND name NOT LIKE 'sqlite_%' \
                 AND name NOT LIKE '\\_evento%' ESCAPE '\\' \
                 AND name NOT LIKE '\\_\\_turso\\_internal%' ESCAPE '\\' \
                 AND name NOT IN ('event', 'snapshot', 'subscriber', 'dead_letter', 'meta') \
                 AND name NOT LIKE 'idx\\_%' ESCAPE '\\' AND name NOT LIKE 'cluster\\_%' ESCAPE '\\'",
                (),
            )
            .await
            .unwrap();
        rows.sort();
        rows
    }

    /// A fresh directory under the test's own temporary directory, which
    /// exists; the test removes it when it needs one that is gone.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("timada-db-tests-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A server never creates its store: the first start of a deployment
    /// is `migrate`'s.
    #[tokio::test]
    async fn open_store_refuses_a_store_that_is_not_there() {
        let dir = scratch("open-missing");
        let path = dir.join("timada.db");

        let err = open_store(&path).await.unwrap_err().to_string();

        assert!(err.contains("there is no store"), "{err}");
        assert!(err.contains("timada-dashboard migrate"), "{err}");
        assert!(!path.exists(), "nothing was created");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A store with migrations left to apply is refused as it stands, and
    /// the refusal names the lists behind and the command; once migrated it
    /// opens, for several writers still, with its schema untouched.
    #[tokio::test]
    async fn open_store_refuses_pending_migrations_and_applies_none() {
        let dir = scratch("open-pending");
        let path = dir.join("timada.db");
        // The events' schema alone: the journal's and the read models' are
        // still to apply.
        drop(Turso::open_concurrent(&path).await.unwrap());

        let err = open_store(&path).await.unwrap_err().to_string();

        assert!(err.contains("has migrations to apply"), "{err}");
        assert!(err.contains("evento-cluster: 1"), "{err}");
        assert!(err.contains(timada_identity::MIGRATIONS.app()), "{err}");
        assert!(err.contains("timada-dashboard migrate"), "{err}");
        let store = Turso::open_concurrent(&path).await.unwrap();
        let identity = timada_identity::MIGRATIONS
            .applied(&store.connect().unwrap())
            .await
            .unwrap();
        assert!(identity.is_empty(), "the refusal applied nothing");
        drop(store);

        let schema_migrated = schema(&Db::from(migrate_store(&path).await.unwrap())).await;
        let store = open_store(&path).await.unwrap();
        assert_eq!(
            store.write_mode(),
            evento::turso::WriteMode::Concurrent,
            "still opened for several writers"
        );
        assert_eq!(schema(&Db::from(store)).await, schema_migrated);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
