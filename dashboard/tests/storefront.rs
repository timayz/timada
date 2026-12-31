//! The headless storefront library against the store API on one node: a
//! `Store` follows its tenant's catalog into a local database, keeps its
//! cursor there and nowhere else, resumes from it after a restart, is cut
//! off with its key, connects over TLS, and carries the category tree the
//! products are filed under. Selling goes through the dashboard's
//! `/store/carts/*` side, stood in for here over a socket, since the key
//! reads neither carts nor orders through the store API.
//!
//! The dashboard is a binary crate, so the modules are reached through the
//! binary's own test harness (`#[path]` includes), which drags in items this
//! test never calls.
#![allow(dead_code)]

#[path = "../src/cluster.rs"]
mod cluster;
#[path = "../src/config.rs"]
mod config;
#[path = "../src/db.rs"]
mod db;
#[path = "../src/mailroom/schema.rs"]
mod mailroom;
#[path = "../src/media/schema.rs"]
mod media;
#[path = "../src/peers.rs"]
mod peers;
#[path = "../src/rate_limit.rs"]
mod rate_limit;
#[path = "../src/read_only_store.rs"]
mod read_only_store;
#[path = "../src/store_api.rs"]
mod store_api;
#[path = "../src/store_carts.rs"]
mod store_carts;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use evento::remote::ServerHandle;
use serde_json::{Value, json};
use timada_catalog::{
    AddImage, CreateCategory, CreateProduct, DefineVariant, OptionSelection, categories_of_tenant,
};
use timada_core::db::Db;
use timada_core::{Picture, Rendition, RenditionFile};
use timada_storefront::{
    CATALOG_SUBSCRIPTION, MovedProduct, ProductQuery, ProductSort, Seo, Store, StoreConfig,
    StoreTls, StoreUnavailable, SubscriptionState, category_ancestors, find_category,
    is_unavailable, live_announcements, menu_of, moved_page_slug, moved_product_slug,
    published_categories, published_category_by_slug, published_category_hub,
    published_category_seo, published_option_values, published_page, published_product_by_slug,
    published_product_categories, published_product_seo, published_products,
    published_related_products, redirect_target, search_published_pages,
};
use timada_tenancy::{
    Command, CreateApiKey, CreateTenant, SCOPE_STORE_CHECKOUT, SCOPE_STORE_READ, TenantState,
    read_model_subscription,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use topcoat::router::StatusCode;

use cluster::Cluster;
use config::StoreApiConfig;
use store_api::StoreConnections;

const NOW: u64 = 1_800_000_000;

struct Harness {
    cluster: Arc<Cluster>,
    platform: Command<cluster::Executor>,
    /// The same store, read from the node's file.
    local: cluster::LocalReads,
    /// The store's file, read directly for what the node recorded in it.
    store: db::Store,
    /// The read models in the store's database.
    db: db::Db,
    dir: PathBuf,
    connections: Arc<StoreConnections>,
    addr: SocketAddr,
    _server: ServerHandle,
}

/// A self-signed `localhost` certificate as PEM files in `dir`, and a client
/// connector trusting exactly it.
fn tls_files(dir: &std::path::Path) -> (PathBuf, PathBuf, TlsConnector) {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let key = rcgen::KeyPair::generate().unwrap();
    let params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    let cert = params.self_signed(&key).unwrap();
    let cert_path = dir.join("store-api.crt");
    let key_path = dir.join("store-api.key");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key.serialize_pem()).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.der().clone()).unwrap();
    let client = ClientConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    (cert_path, key_path, TlsConnector::from(Arc::new(client)))
}

async fn harness(tls: Option<(PathBuf, PathBuf)>) -> Harness {
    let dir = std::env::temp_dir().join(format!("timada-storefront-{}", ulid::Ulid::generate()));
    std::fs::create_dir_all(&dir).unwrap();
    // The store in memory (a file would fsync every commit of the thirty-odd
    // tests running at once), the read models in it.
    let store = evento::Turso::in_memory_concurrent().await.unwrap();
    db::migrate_store_read_models(&store).await.unwrap();
    let store_db = db::Db::from(store.clone());
    let (cluster, platform, local) = cluster::open(
        None,
        None,
        None,
        &[],
        false,
        &dir.join("timada.db"),
        store.clone(),
    )
    .await
    .unwrap();
    let connections = StoreConnections::new();
    let (tls_cert, tls_key) = match tls {
        Some((cert, key)) => (Some(cert), Some(key)),
        None => (None, None),
    };
    let config = StoreApiConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        public_addr: None,
        tls_cert,
        tls_key,
    };
    // The ephemeral port is only known from the listener; bind here and
    // hand the real address to the config the module reads.
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);
    let config = StoreApiConfig {
        listen: addr,
        ..config
    };
    let server = store_api::serve(
        Some(&config),
        platform.clone(),
        local.clone(),
        connections.clone(),
    )
    .await
    .unwrap()
    .unwrap();
    Harness {
        cluster,
        platform: Command(platform),
        local,
        store,
        db: store_db,
        dir,
        connections,
        addr,
        _server: server,
    }
}

impl Harness {
    async fn create(&self, slug: &str) -> TenantState {
        let tenant = self
            .platform
            .create_tenant(CreateTenant {
                name: slug.into(),
                owner_user_id: "alice".into(),
            })
            .await
            .unwrap();
        read_model_subscription::<cluster::Executor>(self.db.clone())
            .run_once(&self.platform.0)
            .await
            .unwrap();
        tenant
    }

    async fn key(&self, tenant: &TenantState) -> (String, String) {
        self.key_with(tenant, &[SCOPE_STORE_READ]).await
    }

    async fn key_with(&self, tenant: &TenantState, scopes: &[&str]) -> (String, String) {
        let created = self
            .platform
            .create_api_key(
                "alice",
                CreateApiKey {
                    tenant_id: tenant.id.clone(),
                    label: "Shop".into(),
                    scopes: scopes.iter().map(|s| s.to_string()).collect(),
                },
                NOW,
            )
            .await
            .unwrap();
        (created.token, created.key.id)
    }

    /// A local database for one storefront replica, in memory: every clone
    /// of it is the same database, as a file's would be.
    async fn local_db(&self, _name: &str) -> Db {
        Db::from(evento::Turso::in_memory_concurrent().await.unwrap())
    }

    fn config(&self, token: &str) -> StoreConfig {
        StoreConfig::new(self.addr, token).request_timeout(Duration::from_secs(2))
    }

    /// The catalog gateway in the tenant's streams, as the dashboard pages
    /// use it.
    fn catalog(&self, tenant: &TenantState) -> timada_catalog::Command<cluster::Executor> {
        timada_catalog::Command::new(self.platform.clone(), &tenant.id)
    }

    /// The pages gateway in the tenant's streams.
    fn pages(&self, tenant: &TenantState) -> timada_pages::Command<cluster::Executor> {
        timada_pages::Command::new(self.platform.clone(), &tenant.id)
    }

    /// The subscription cursors recorded in the store.
    async fn store_cursors(&self) -> Vec<String> {
        let conn = self.store.connect().unwrap();
        let mut rows = conn
            .query("SELECT key FROM subscriber ORDER BY key", ())
            .await
            .unwrap();
        let mut keys = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            keys.push(row.get::<String>(0).unwrap());
        }
        keys
    }

    /// How many storefronts of the tenant are connected.
    fn connected(&self, tenant: &TenantState) -> usize {
        self.connections.count_tenant(&tenant.id)
    }

    async fn wait_for(&self, what: &str, mut ok: impl FnMut(&Self) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !ok(self) {
            assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn finish(self) {
        self._server.shutdown().await;
        self.cluster.shutdown().await;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn local_cursors(db: &Db) -> Vec<String> {
    db.fetch_all::<(String,)>("SELECT key FROM subscriber ORDER BY key", ())
        .await
        .unwrap()
        .into_iter()
        .map(|(key,)| key)
        .collect()
}

/// Polls `check` until it holds or ten seconds pass.
async fn eventually<F>(what: &str, mut check: F)
where
    F: AsyncFnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn published(db: &Db) -> Vec<String> {
    published_products(db, &ProductQuery::default())
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|p| p.name)
        .collect()
}

#[tokio::test]
async fn a_store_follows_its_tenant_catalog_locally() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let zeta = h.create("zeta").await;
    let (token, _) = h.key(&acme).await;

    // Acme has one published product and one draft; zeta has its own.
    let catalog = h.catalog(&acme);
    let mug = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Blue Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &mug.id, 1250, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &mug.id).await.unwrap();
    catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Draft Plate".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    h.catalog(&zeta)
        .create_product(
            "bob",
            CreateProduct {
                name: "Zeta Thing".into(),
                slug: None,
            },
        )
        .await
        .unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("the published product is in the local copy", async || {
        published(&db).await == vec!["Blue Mug".to_owned()]
    })
    .await;
    let found = published_product_by_slug(&db, "blue-mug")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.price().as_deref(), Some("12.50 €"));
    assert!(
        published_product_by_slug(&db, "draft-plate")
            .await
            .unwrap()
            .is_none(),
        "a draft is not for sale"
    );
    assert!(
        published_product_by_slug(&db, "zeta-thing")
            .await
            .unwrap()
            .is_none(),
        "another tenant's catalog never shows"
    );

    // A change on the store reaches the copy by push, well under the poll
    // interval.
    catalog
        .rename_product("alice", &mug.id, "Big Blue Mug")
        .await
        .unwrap();
    let started = std::time::Instant::now();
    eventually("the rename reaches the local copy", async || {
        published(&db).await == vec!["Big Blue Mug".to_owned()]
    })
    .await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    // The slug moved with the name: the old address leads nowhere.
    assert_eq!(
        published_product_by_slug(&db, "big-blue-mug")
            .await
            .unwrap()
            .unwrap()
            .id,
        mug.id
    );
    assert!(
        published_product_by_slug(&db, "blue-mug")
            .await
            .unwrap()
            .is_none()
    );

    // The cursor is local; the store has no cursor of ours.
    assert_eq!(
        local_cursors(&db).await,
        vec![CATALOG_SUBSCRIPTION.to_owned()]
    );
    assert!(
        !h.store_cursors()
            .await
            .iter()
            .any(|key| key.contains(CATALOG_SUBSCRIPTION)),
        "{:?}",
        h.store_cursors().await
    );
    let status = store.status().await;
    assert!(status.connected);
    assert_eq!(status.subscription, SubscriptionState::Running);
    assert_eq!(status.products, 1);
    assert!(status.last_event_at.is_some());
    assert!(
        status.lag_seconds.is_some_and(|lag| lag <= 5),
        "a copy that has caught up says so: {status:?}"
    );
    assert_eq!(h.connected(&acme), 1, "the connection is registered");

    store.shutdown().await;
    h.wait_for("the connection is released", |h| h.connected(&acme) == 0)
        .await;
    h.finish().await;
}

#[tokio::test]
async fn a_restarted_store_resumes_from_its_local_cursor() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let first = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "First".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &first.id, 100, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &first.id).await.unwrap();

    let db = h.local_db("replica").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("the first product arrives", async || {
        published(&db).await.len() == 1
    })
    .await;
    let before = store.status().await.last_event_at;
    store.shutdown().await;

    // While the replica is down, the catalog moves on.
    let second = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Second".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &second.id, 200, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &second.id).await.unwrap();

    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("the second product arrives after the restart", async || {
        published(&db).await.len() == 2
    })
    .await;
    assert_eq!(local_cursors(&db).await.len(), 1, "one cursor, resumed");
    assert!(store.status().await.last_event_at >= before);

    store.shutdown().await;
    h.finish().await;
}

#[tokio::test]
async fn a_revoked_key_disconnects_the_store() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, key_id) = h.key(&acme).await;
    let db = h.local_db("revoked").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    assert!(store.status().await.connected);

    h.platform
        .revoke_api_key("alice", &key_id, NOW + 1)
        .await
        .unwrap();
    assert_eq!(h.connections.close_key(&key_id), 1);
    eventually("the store reports the lost connection", async || {
        !store.status().await.connected
    })
    .await;
    let err = match Store::connect(h.config(&token), h.local_db("again").await).await {
        Ok(_) => panic!("a revoked key must be refused"),
        Err(err) => format!("{err:#}"),
    };
    assert!(err.contains("unauthorized"), "{err}");

    store.shutdown().await;
    h.finish().await;
}

/// A store that says it cannot serve the key's shop right now (here the
/// tenant is suspended; a store that cannot check the key answers the same)
/// does not stop the shop from starting: it opens on its copy, says what it
/// waits for, and connects once the store takes the key again.
#[tokio::test]
async fn a_store_that_cannot_serve_the_shop_yet_is_waited_for() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    h.platform.suspend_tenant(&acme.id, "unpaid").await.unwrap();
    let store = Store::connect(h.config(&token), h.local_db("suspended").await)
        .await
        .unwrap();
    let status = store.status().await;
    assert!(!status.connected);
    match &status.subscription {
        SubscriptionState::Connecting { error } => {
            assert!(error.contains("suspended"), "{error}");
        }
        other => panic!("{other:?}"),
    }

    h.platform.resume_tenant(&acme.id).await.unwrap();
    eventually("the shop connects once the store takes it", async || {
        let status = store.status().await;
        status.connected && status.subscription == SubscriptionState::Running
    })
    .await;

    store.shutdown().await;
    h.finish().await;
}

#[tokio::test]
async fn the_store_connects_over_tls() {
    let dir =
        std::env::temp_dir().join(format!("timada-storefront-tls-{}", ulid::Ulid::generate()));
    std::fs::create_dir_all(&dir).unwrap();
    let (cert, key, _connector) = tls_files(&dir);
    let h = harness(Some((cert.clone(), key))).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let mug = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Secure Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &mug.id, 999, "USD")
        .await
        .unwrap();
    catalog.publish_product("alice", &mug.id).await.unwrap();

    // Plain TCP against a TLS listener never gets an answer: to the shop
    // that is a store it cannot reach, so it opens and keeps trying rather
    // than failing (the status says what is wrong).
    let plain = Store::connect(h.config(&token), h.local_db("plain").await)
        .await
        .unwrap();
    let status = plain.status().await;
    assert!(!status.connected);
    assert!(
        matches!(status.subscription, SubscriptionState::Connecting { .. }),
        "{:?}",
        status.subscription
    );
    plain.shutdown().await;

    let db = h.local_db("tls").await;
    let tls = StoreTls::from_ca_pem(&cert, "localhost").unwrap();
    let store = Store::connect(h.config(&token).tls(tls), db.clone())
        .await
        .unwrap();
    eventually("the product arrives over TLS", async || {
        published(&db).await == vec!["Secure Mug".to_owned()]
    })
    .await;

    store.shutdown().await;
    h.finish().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A published product of `name` priced at `amount_cents`, filed under every
/// category of `categories`.
async fn stock(
    catalog: &timada_catalog::Command<cluster::Executor>,
    name: &str,
    amount_cents: u64,
    categories: &[&str],
) -> String {
    let product = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: name.to_owned(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &product.id, amount_cents, "EUR")
        .await
        .unwrap();
    for category in categories {
        catalog
            .categorize_product("alice", &product.id, category)
            .await
            .unwrap();
    }
    catalog.publish_product("alice", &product.id).await.unwrap();
    product.id
}

#[tokio::test]
async fn a_store_shows_search_engines_the_merchants_words_or_the_pages_own() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let mats = catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Mats".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    catalog
        .describe_category("alice", &mats.id, "Soft mats\nfor every cat.")
        .await
        .unwrap();
    let wool = stock(&catalog, "Wool Mat", 1990, &[&mats.id]).await;
    let long = format!("Warm in winter. {}", "A mat of real wool. ".repeat(20));
    catalog
        .describe_product("alice", &wool, &long)
        .await
        .unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("the described product reaches the copy", async || {
        published_product_by_slug(&db, "wool-mat")
            .await
            .unwrap()
            .is_some_and(|product| product.description.starts_with("Warm"))
    })
    .await;
    eventually("and so does the category", async || {
        published_category_by_slug(&db, "mats")
            .await
            .unwrap()
            .is_some_and(|category| !category.description.is_empty())
    })
    .await;

    // Nothing set: the name, and the description on one line, cut at a word
    // where a search engine would cut it.
    let product = published_product_by_slug(&db, "wool-mat")
        .await
        .unwrap()
        .unwrap();
    let seo = published_product_seo(&db, &product).await.unwrap();
    assert_eq!(seo.title, "Wool Mat");
    assert!(
        seo.description
            .starts_with("Warm in winter. A mat of real wool.")
    );
    assert!(seo.description.ends_with('…'), "{}", seo.description);
    assert!(seo.description.chars().count() <= 160);
    let category = published_category_by_slug(&db, "mats")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        published_category_seo(&db, &category).await.unwrap(),
        Seo {
            title: "Mats".into(),
            description: "Soft mats for every cat.".into(),
        }
    );

    // The merchant's own words replace them, and leave what a shopper reads.
    catalog
        .set_product_seo("alice", &wool, "Wool cat mat | Acme", "A warm mat.")
        .await
        .unwrap();
    catalog
        .set_category_seo("alice", &mats.id, "Cat mats | Acme", "")
        .await
        .unwrap();
    eventually("the product's reach the copy", async || {
        published_product_seo(&db, &product).await.unwrap().title == "Wool cat mat | Acme"
    })
    .await;
    eventually("the category's too", async || {
        published_category_seo(&db, &category).await.unwrap().title == "Cat mats | Acme"
    })
    .await;
    assert_eq!(
        published_product_seo(&db, &product)
            .await
            .unwrap()
            .description,
        "A warm mat."
    );
    assert_eq!(
        published_category_seo(&db, &category)
            .await
            .unwrap()
            .description,
        "Soft mats for every cat.",
        "a description left empty keeps the page's own"
    );
    let shown = published_product_by_slug(&db, "wool-mat")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(shown.name, "Wool Mat");

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_knows_where_an_old_address_went() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    // A key that only reads: the redirects are part of what a shop shows.
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let pages = h.pages(&acme);
    let mugs = catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Mugs".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let blue = stock(&catalog, "Blue Mug", 1250, &[&mugs.id]).await;
    let old = stock(&catalog, "Old Mug", 990, &[&mugs.id]).await;
    let about = pages
        .create_page(
            "alice",
            timada_pages::CreatePage {
                title: "About us".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    pages.publish_page("alice", &about).await.unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("the products reach the copy", async || {
        published(&db).await.len() == 2
    })
    .await;
    assert_eq!(moved_product_slug(&db, "blue-mug").await.unwrap(), None);

    // Renamed: the slug it left leads to the one it has.
    catalog
        .rename_product("alice", &blue, "Tea Cup")
        .await
        .unwrap();
    eventually("the old slug leads to the new one", async || {
        moved_product_slug(&db, "blue-mug").await.unwrap()
            == Some(MovedProduct::Product("tea-cup".into()))
    })
    .await;
    // Renamed back: the slug is its own again, and the other one is old.
    catalog
        .rename_product("alice", &blue, "Blue Mug")
        .await
        .unwrap();
    eventually("the slug it took back is no longer old", async || {
        moved_product_slug(&db, "blue-mug").await.unwrap().is_none()
            && moved_product_slug(&db, "tea-cup").await.unwrap()
                == Some(MovedProduct::Product("blue-mug".into()))
    })
    .await;

    // Archived: its address leads to the category it was filed under.
    catalog.archive_product("alice", &old).await.unwrap();
    eventually("an archived product leads to its category", async || {
        moved_product_slug(&db, "old-mug").await.unwrap()
            == Some(MovedProduct::Category("mugs".into()))
    })
    .await;

    // A page moved to another slug, and the merchant's own list.
    pages
        .rename_page("alice", &about, "qui-sommes-nous")
        .await
        .unwrap();
    eventually("the page's old slug leads to the new one", async || {
        moved_page_slug(&db, "about-us").await.unwrap().as_deref() == Some("qui-sommes-nous")
    })
    .await;
    let redirect = pages
        .add_redirect("alice", "/products/blue-mug", "/p/blue-mug")
        .await
        .unwrap();
    eventually("the merchant's redirect reaches the copy", async || {
        redirect_target(&db, "/products/blue-mug")
            .await
            .unwrap()
            .as_deref()
            == Some("/p/blue-mug")
    })
    .await;
    pages.remove_redirect("alice", &redirect).await.unwrap();
    eventually("and leaves it when deleted", async || {
        redirect_target(&db, "/products/blue-mug")
            .await
            .unwrap()
            .is_none()
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_knows_who_makes_a_product_and_under_which_numbers() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let mug = stock(&catalog, "Blue Mug", 1250, &[]).await;
    let collar = stock(&catalog, "Collar", 990, &[]).await;
    let colour = catalog
        .define_option("alice", &collar, "Colour", vec!["Red".into()])
        .await
        .unwrap();
    let red = catalog
        .define_variant(
            "alice",
            &collar,
            timada_catalog::DefineVariant {
                selections: vec![timada_catalog::OptionSelection {
                    option_id: colour.clone(),
                    value: "Red".into(),
                }],
                sku: None,
                amount_cents: 990,
                currency: "EUR".into(),
                image_id: None,
            },
        )
        .await
        .unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("both products reach the copy", async || {
        published_product_by_slug(&db, "collar")
            .await
            .unwrap()
            .is_some_and(|collar| collar.variants.len() == 1)
            && published_product_by_slug(&db, "blue-mug")
                .await
                .unwrap()
                .is_some()
    })
    .await;
    // Nothing said yet.
    let plain = published_product_by_slug(&db, "blue-mug")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((plain.brand, plain.gtin, plain.mpn), (None, None, None));

    catalog
        .identify_product(
            "alice",
            &mug,
            timada_catalog::Identify {
                brand: Some("Acme".into()),
                gtin: Some("4006381333931".into()),
                mpn: Some("MUG-01".into()),
                no_identifier: false,
            },
        )
        .await
        .unwrap();
    catalog
        .identify_variant("alice", &collar, &red, Some("036000291452"), Some("C-RED"))
        .await
        .unwrap();
    catalog
        .set_option_kind("alice", &collar, &colour, Some("color"))
        .await
        .unwrap();
    // What only a feed reads stays out of the shop's copy and off its pages.
    catalog
        .set_feed_label("alice", &mug, 0, "high margin")
        .await
        .unwrap();

    eventually("the mug's numbers reach the copy", async || {
        published_product_by_slug(&db, "blue-mug")
            .await
            .unwrap()
            .is_some_and(|mug| mug.gtin.is_some())
    })
    .await;
    let mug = published_product_by_slug(&db, "blue-mug")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mug.brand.as_deref(), Some("Acme"));
    assert_eq!(mug.gtin.as_deref(), Some("4006381333931"));
    assert_eq!(mug.mpn.as_deref(), Some("MUG-01"));
    eventually("the collar's option says what it is", async || {
        published_product_by_slug(&db, "collar")
            .await
            .unwrap()
            .is_some_and(|collar| collar.options[0].kind.is_some())
    })
    .await;
    let collar = published_product_by_slug(&db, "collar")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(collar.options[0].kind.as_deref(), Some("color"));
    assert_eq!(collar.variants[0].gtin.as_deref(), Some("036000291452"));
    assert_eq!(collar.variants[0].mpn.as_deref(), Some("C-RED"));
    assert_eq!(collar.brand, None);

    // A reduction reaches the copy with the price it is down from, and
    // leaves it when the price catches up.
    assert_eq!(mug.compare_at_cents, None);
    catalog
        .price_product("alice", &mug.id, 990, "EUR")
        .await
        .unwrap();
    catalog
        .set_compare_at("alice", &mug.id, None, Some(1250))
        .await
        .unwrap();
    catalog
        .price_variant("alice", &collar.id, &red, 790, "EUR")
        .await
        .unwrap();
    catalog
        .set_compare_at("alice", &collar.id, Some(&red), Some(990))
        .await
        .unwrap();
    eventually("the reductions reach the copy", async || {
        let mug = published_product_by_slug(&db, "blue-mug")
            .await
            .unwrap()
            .unwrap();
        let collar = published_product_by_slug(&db, "collar")
            .await
            .unwrap()
            .unwrap();
        (mug.amount_cents, mug.compare_at_cents) == (Some(990), Some(1250))
            && collar.variants[0].compare_at_cents == Some(990)
    })
    .await;
    catalog
        .price_product("alice", &mug.id, 1250, "EUR")
        .await
        .unwrap();
    eventually("a price back where it was shows no reduction", async || {
        let mug = published_product_by_slug(&db, "blue-mug")
            .await
            .unwrap()
            .unwrap();
        (mug.amount_cents, mug.compare_at_cents) == (Some(1250), None)
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_follows_the_category_tree_its_products_are_filed_under() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);

    // Bedding > Mats, and Toys beside it.
    let bedding = catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Bedding".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mats = catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Mats".into(),
                slug: None,
                parent_id: Some(bedding.id.clone()),
            },
        )
        .await
        .unwrap();
    let toys = catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Toys".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    catalog
        .position_category("alice", &toys.id, 1)
        .await
        .unwrap();
    let cooling = stock(&catalog, "Cooling Mat", 2990, &[&mats.id]).await;
    let wool = stock(&catalog, "Wool Mat", 1990, &[&mats.id]).await;
    let wand = stock(&catalog, "Feather Wand", 990, &[&toys.id]).await;

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually(
        "every published product reaches the local copy",
        async || published(&db).await.len() == 3,
    )
    .await;
    eventually("and so does the category tree", async || {
        published_categories(&db).await.unwrap().len() == 2
    })
    .await;

    // The tree keeps its order and counts a subtree, not just one level.
    let tree = published_categories(&db).await.unwrap();
    assert_eq!(
        tree.iter()
            .map(|n| (n.category.name.as_str(), n.product_count))
            .collect::<Vec<_>>(),
        [("Bedding", 2), ("Toys", 1)]
    );
    assert_eq!(tree[0].children.len(), 1);
    assert_eq!(tree[0].children[0].category.name, "Mats");
    assert_eq!(tree[0].children[0].product_count, 2);
    assert_eq!(
        find_category(&tree, "mats").map(|n| n.product_count),
        Some(2)
    );

    // A breadcrumb reads top-level first.
    let mats_row = published_category_by_slug(&db, "mats")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        category_ancestors(&tree, &mats_row)
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["Bedding"]
    );

    // The text below a category's products reaches the store, apart from
    // the trees every page loads.
    catalog
        .write_category_body("alice", &mats.id, "How to pick a mat.")
        .await
        .unwrap();
    // So do the questions it answers and the products it puts first: of
    // those picked, the ones its page lists.
    catalog
        .set_category_questions(
            "alice",
            &mats.id,
            &[timada_catalog::CategoryQuestion {
                question: "Washable?".into(),
                answer: "Yes, at 30°.".into(),
            }],
        )
        .await
        .unwrap();
    catalog
        .pin_category_products(
            "alice",
            &mats.id,
            &[wool.clone(), wand.clone(), cooling.clone()],
        )
        .await
        .unwrap();
    eventually("the category's page reaches the store", async || {
        published_category_hub(&db, &mats.id, None)
            .await
            .unwrap()
            .pinned
            .len()
            == 2
    })
    .await;
    let hub = published_category_hub(&db, &mats.id, None).await.unwrap();
    assert_eq!(hub.guide_html.trim(), "<p>How to pick a mat.</p>");
    assert_eq!(hub.questions.len(), 1);
    assert_eq!(hub.questions[0].answer, "Yes, at 30°.");
    assert_eq!(
        hub.pinned.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        [wool.as_str(), cooling.as_str()]
    );
    let none = published_category_hub(&db, &toys.id, None).await.unwrap();
    assert!(none.guide_html.is_empty() && none.questions.is_empty() && none.pinned.is_empty());

    // A collection page asks for a subtree, in the order a shopper picked.
    let cheapest_first = published_products(
        &db,
        &ProductQuery::default()
            .in_category(bedding.id.clone())
            .sort(ProductSort::PriceAsc),
    )
    .await
    .unwrap();
    assert_eq!(
        cheapest_first
            .items
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["Wool Mat", "Cooling Mat"]
    );
    assert_eq!(cheapest_first.total, 2, "the toy is in another tree");
    let dearest_first = published_products(
        &db,
        &ProductQuery::default()
            .in_category(bedding.id.clone())
            .sort(ProductSort::PriceDesc),
    )
    .await
    .unwrap();
    assert_eq!(dearest_first.items[0].name, "Cooling Mat");
    let searched = published_products(
        &db,
        &ProductQuery::default()
            .in_category(bedding.id.clone())
            .search("wool"),
    )
    .await
    .unwrap();
    assert_eq!(searched.total, 1, "a search inside a category is counted");
    assert_eq!(searched.items[0].name, "Wool Mat");

    // A new price re-sorts a category's page though nothing was filed anew.
    catalog
        .price_product("alice", &wool, 3990, "EUR")
        .await
        .unwrap();
    eventually("the category page sorts by the new price", async || {
        published_products(
            &db,
            &ProductQuery::default()
                .in_category(bedding.id.clone())
                .sort(ProductSort::PriceAsc),
        )
        .await
        .unwrap()
        .items
        .iter()
        .map(|p| p.name.clone())
        .collect::<Vec<_>>()
            == ["Cooling Mat", "Wool Mat"]
    })
    .await;

    // Related products share a category and never include the product itself.
    let cooling_row = published_product_by_slug(&db, "cooling-mat")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        published_related_products(&db, &cooling_row, 4)
            .await
            .unwrap()
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["Wool Mat"]
    );
    assert_eq!(
        published_product_categories(&db, &cooling_row.id)
            .await
            .unwrap()
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["Mats"]
    );

    // Hiding Bedding from the menu takes Mats along; both pages stay.
    catalog
        .set_category_in_menu("alice", &bedding.id, false)
        .await
        .unwrap();
    eventually("a hidden category leaves the menu", async || {
        menu_of(&published_categories(&db).await.unwrap())
            .iter()
            .map(|n| n.category.name.clone())
            .collect::<Vec<_>>()
            == ["Toys"]
    })
    .await;
    let tree = published_categories(&db).await.unwrap();
    assert_eq!(tree.len(), 2, "the tree still holds it");
    assert!(find_category(&tree, "mats").is_some());
    assert!(
        published_category_by_slug(&db, "bedding")
            .await
            .unwrap()
            .is_some_and(|c| !c.in_menu),
        "its page is still found"
    );
    catalog
        .set_category_in_menu("alice", &bedding.id, true)
        .await
        .unwrap();
    eventually("and comes back", async || {
        menu_of(&published_categories(&db).await.unwrap()).len() == 2
    })
    .await;

    // Leaving a category and archiving one both reach the local copy.
    catalog
        .uncategorize_product("alice", &cooling, &mats.id)
        .await
        .unwrap();
    eventually("a product that left is no longer counted", async || {
        find_category(&published_categories(&db).await.unwrap(), "mats").map(|n| n.product_count)
            == Some(1)
    })
    .await;
    catalog.archive_category("alice", &toys.id).await.unwrap();
    eventually("an archived category leaves the tree", async || {
        published_categories(&db).await.unwrap().len() == 1
    })
    .await;
    assert!(
        published_category_by_slug(&db, "toys")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        published(&db).await.len(),
        3,
        "its products are still for sale"
    );

    // A draft is the back office's: the shop learns of it once published,
    // and forgets it when it is kept back again. A category made by hand
    // after it tells when the copy has read past the draft.
    assert!(
        catalog
            .create_draft_category(
                "alice",
                timada_catalog::DraftCategory {
                    id: "01GLOVES".into(),
                    name: "Gloves".into(),
                    slug: "gloves".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
    );
    catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Bowls".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    eventually("the category made after the draft arrives", async || {
        published_category_by_slug(&db, "bowls")
            .await
            .unwrap()
            .is_some()
    })
    .await;
    assert!(
        published_category_by_slug(&db, "gloves")
            .await
            .unwrap()
            .is_none(),
        "a draft has no page"
    );
    assert_eq!(published_categories(&db).await.unwrap().len(), 2);
    catalog
        .set_category_published("alice", "01GLOVES", true)
        .await
        .unwrap();
    eventually("a published category joins the tree", async || {
        published_categories(&db).await.unwrap().len() == 3
    })
    .await;
    catalog
        .set_category_published("alice", "01GLOVES", false)
        .await
        .unwrap();
    eventually("and leaves it when it is kept back", async || {
        published_category_by_slug(&db, "gloves")
            .await
            .unwrap()
            .is_none()
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_carries_the_gallery_with_the_address_it_is_loaded_from() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let mat = stock(&catalog, "Cooling Mat", 2990, &[]).await;
    for (id, alt) in [
        ("img-front", "Seen from the front"),
        ("img-cat", "A cat on it"),
    ] {
        catalog
            .add_image(
                "alice",
                &mat,
                AddImage {
                    image_id: id.into(),
                    picture: test_picture(1200, 800),
                    alt: alt.into(),
                },
            )
            .await
            .unwrap();
    }

    // The host says where its pictures are served from; the library turns
    // each one into an address a browser can load.
    let db = h.local_db("acme-shop").await;
    let config = h
        .config(&token)
        .media_url("https://cdn.example/media/acme/");
    let store = Store::connect(config, db.clone()).await.unwrap();
    eventually("the product reaches the local copy", async || {
        published_product_by_slug(&db, "cooling-mat")
            .await
            .unwrap()
            .is_some_and(|p| p.images.len() == 2)
    })
    .await;

    let mut product = published_product_by_slug(&db, "cooling-mat")
        .await
        .unwrap()
        .unwrap();
    // The rows hold the picture's id; the addresses of its two renditions
    // are added when a page reads it.
    assert_eq!(product.images[0].url, "");
    product.fill_urls(store.media_url());
    assert_eq!(
        product.images[0].url, "https://cdn.example/media/acme/1200/img-front.webp",
        "the trailing slash of the configured address is dropped"
    );
    assert_eq!(
        product.images[0].thumb_url,
        "https://cdn.example/media/acme/400/img-front.webp"
    );
    assert_eq!(product.images[0].alt, "Seen from the front");
    assert_eq!(
        (product.images[0].width, product.images[0].height),
        (1200, 800)
    );
    assert_eq!(
        (
            product.images[0].thumb_width,
            product.images[0].thumb_height
        ),
        (400, 266)
    );
    assert_eq!(
        product.image().map(|i| i.id.as_str()),
        Some("img-front"),
        "a listing shows the first one"
    );

    // Reordering and removing reach the copy too.
    catalog
        .reorder_images("alice", &mat, vec!["img-cat".into(), "img-front".into()])
        .await
        .unwrap();
    eventually("the new order reaches the local copy", async || {
        published_product_by_slug(&db, "cooling-mat")
            .await
            .unwrap()
            .and_then(|p| p.image().map(|i| i.id.clone()))
            == Some("img-cat".to_owned())
    })
    .await;
    catalog
        .remove_image("alice", &mat, "img-cat")
        .await
        .unwrap();
    eventually("and so does a removal", async || {
        published_product_by_slug(&db, "cooling-mat")
            .await
            .unwrap()
            .is_some_and(|p| p.images.len() == 1)
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_carries_the_variants_a_shopper_picks_from() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);

    // A harness in two colours and two sizes, priced per combination, and a
    // plain product beside it.
    let harness_id = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Cat Harness".into(),
                slug: None,
            },
        )
        .await
        .unwrap()
        .id;
    let colour = catalog
        .define_option(
            "alice",
            &harness_id,
            "Colour",
            vec!["Beige".into(), "Blue".into()],
        )
        .await
        .unwrap();
    let size = catalog
        .define_option("alice", &harness_id, "Size", vec!["S".into(), "M".into()])
        .await
        .unwrap();
    for (c, s, amount, sku) in [
        ("Beige", "S", 2290u64, "harness-beige-s"),
        ("Beige", "M", 2490, "harness-beige-m"),
        ("Blue", "S", 2290, "harness-blue-s"),
    ] {
        catalog
            .define_variant(
                "alice",
                &harness_id,
                DefineVariant {
                    selections: vec![
                        OptionSelection {
                            option_id: colour.clone(),
                            value: c.into(),
                        },
                        OptionSelection {
                            option_id: size.clone(),
                            value: s.into(),
                        },
                    ],
                    sku: Some(sku.into()),
                    amount_cents: amount,
                    currency: "EUR".into(),
                    image_id: None,
                },
            )
            .await
            .unwrap();
    }
    catalog
        .set_attribute("alice", &harness_id, "Material", "Nylon")
        .await
        .unwrap();
    // No price of its own: the variants are its price.
    catalog.publish_product("alice", &harness_id).await.unwrap();
    stock(&catalog, "Feather Wand", 990, &[]).await;

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("the varying product reaches the local copy", async || {
        published_product_by_slug(&db, "cat-harness")
            .await
            .unwrap()
            .is_some_and(|p| p.variants.len() == 3)
    })
    .await;
    eventually("and so does the plain one beside it", async || {
        published(&db).await.len() == 2
    })
    .await;

    let harness = published_product_by_slug(&db, "cat-harness")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        harness
            .options
            .iter()
            .map(|o| o.name.as_str())
            .collect::<Vec<_>>(),
        ["Colour", "Size"]
    );
    assert_eq!(harness.options[0].values, ["Beige", "Blue"]);
    // A listing shows what it may cost, not one of the amounts.
    assert_eq!(harness.price().as_deref(), Some("22.90–24.90 €"));
    let range = harness.price_range().unwrap();
    assert!(range.varies());
    assert_eq!((range.min_cents, range.max_cents), (2290, 2490));
    assert_eq!(
        harness.attributes,
        vec![timada_storefront::Attribute {
            name: "Material".into(),
            value: "Nylon".into(),
        }]
    );

    // The menus of a product page resolve to one variant, in any order.
    let picked = vec![
        (size.clone(), "M".to_owned()),
        (colour.clone(), "Beige".to_owned()),
    ];
    let variant = harness.variant(&picked).expect("that combination is sold");
    assert_eq!(variant.price(), "24.90 €");
    assert_eq!(variant.sku.as_deref(), Some("harness-beige-m"));
    assert_eq!(variant.value_of(&colour), Some("Beige"));
    assert!(
        harness
            .variant(&[(colour.clone(), "Blue".into()), (size.clone(), "M".into())])
            .is_none(),
        "the one combination they did not price is not sold"
    );

    // Labels are what the shop shows for an option and its values; the
    // name and values stay as given, so what an import matches on does not
    // move.
    catalog
        .label_option(
            "alice",
            &harness_id,
            &colour,
            timada_catalog::OptionLabels {
                label: Some("Couleur".into()),
                values: vec![("Beige".into(), Some("Sable".into()))],
            },
        )
        .await
        .unwrap();
    eventually("the labels reach the local copy", async || {
        published_product_by_slug(&db, "cat-harness")
            .await
            .unwrap()
            .is_some_and(|p| {
                let option = p.options.iter().find(|o| o.id == colour).unwrap();
                option.name == "Colour"
                    && option.display_name() == "Couleur"
                    && option.display_value("Beige") == "Sable"
                    && option.display_value("Blue") == "Blue"
                    && p.variant(&picked)
                        .is_some_and(|v| p.variant_label(v) == "Sable / M")
            })
    })
    .await;

    // Sorting goes by what a shopper would pay, not by the base price.
    let cheapest = published_products(&db, &ProductQuery::default().sort(ProductSort::PriceAsc))
        .await
        .unwrap();
    assert_eq!(
        cheapest
            .items
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["Feather Wand", "Cat Harness"]
    );
    let dearest = published_products(&db, &ProductQuery::default().sort(ProductSort::PriceDesc))
        .await
        .unwrap();
    assert_eq!(dearest.items[0].name, "Cat Harness");

    // A variant that goes narrows the range.
    catalog
        .remove_variant("alice", &harness_id, &harness.variants[1].id)
        .await
        .unwrap();
    eventually("the narrower range reaches the local copy", async || {
        published_product_by_slug(&db, "cat-harness")
            .await
            .unwrap()
            .and_then(|p| p.price())
            == Some("22.90 €".to_owned())
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_shows_only_what_a_hidden_option_leaves_on_sale() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);

    // A tunnel shipping from China in two colours, plenty of each, and from
    // France in one, sold out.
    let tunnel_id = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Cat Tunnel".into(),
                slug: None,
            },
        )
        .await
        .unwrap()
        .id;
    let from = catalog
        .define_option(
            "alice",
            &tunnel_id,
            "Ships From",
            vec!["China".into(), "France".into()],
        )
        .await
        .unwrap();
    let colour = catalog
        .define_option(
            "alice",
            &tunnel_id,
            "Colour",
            vec!["Rose".into(), "Blue".into()],
        )
        .await
        .unwrap();
    let mut french = String::new();
    for (warehouse, shade, amount, on_hand) in [
        ("China", "Rose", 1000u64, 9u32),
        ("China", "Blue", 1100, 9),
        ("France", "Rose", 1500, 0),
    ] {
        let variant = catalog
            .define_variant(
                "alice",
                &tunnel_id,
                DefineVariant {
                    selections: vec![
                        OptionSelection {
                            option_id: from.clone(),
                            value: warehouse.into(),
                        },
                        OptionSelection {
                            option_id: colour.clone(),
                            value: shade.into(),
                        },
                    ],
                    sku: None,
                    amount_cents: amount,
                    currency: "EUR".into(),
                    image_id: None,
                },
            )
            .await
            .unwrap();
        catalog
            .set_stock("alice", &tunnel_id, Some(&variant), on_hand)
            .await
            .unwrap();
        if warehouse == "France" {
            french = variant;
        }
    }
    catalog.publish_product("alice", &tunnel_id).await.unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("every combination reaches the local copy", async || {
        published_product_by_slug(&db, "cat-tunnel")
            .await
            .unwrap()
            .is_some_and(|p| p.variants.len() == 3 && p.stock.len() == 3)
    })
    .await;
    let facet = async |option: &str| -> Vec<String> {
        published_option_values(&db, &ProductQuery::default(), option)
            .await
            .unwrap()
            .into_iter()
            .map(|value| value.label)
            .collect()
    };
    assert_eq!(facet("Ships From").await, ["China", "France"]);

    catalog
        .hide_option("alice", &tunnel_id, &from, "France")
        .await
        .unwrap();
    eventually("the hidden option reaches the local copy", async || {
        published_product_by_slug(&db, "cat-tunnel")
            .await
            .unwrap()
            .is_some_and(|p| p.variants.len() == 1)
    })
    .await;
    let tunnel = published_product_by_slug(&db, "cat-tunnel")
        .await
        .unwrap()
        .unwrap();
    // The shop knows nothing of the option, nor of what it left off sale:
    // not its price, its colour, or its stock.
    assert_eq!(tunnel.options.len(), 1);
    assert_eq!(tunnel.options[0].name, "Colour");
    assert_eq!(tunnel.options[0].values, ["Rose"]);
    assert_eq!(tunnel.variants[0].id, french);
    assert_eq!(tunnel.variant_label(&tunnel.variants[0]), "Rose");
    assert_eq!(
        tunnel
            .variant(&[(colour.clone(), "Rose".to_owned())])
            .map(|v| v.id.as_str()),
        Some(french.as_str())
    );
    assert_eq!(tunnel.price().as_deref(), Some("15.00 €"));
    assert_eq!(tunnel.stock.len(), 1);
    assert_eq!(tunnel.left(Some(&french)), Some(0));
    assert!(!tunnel.in_stock, "the one on sale is sold out");
    assert!(facet("Ships From").await.is_empty());
    assert_eq!(facet("Colour").await, ["Rose"]);

    // Every option hidden, there is nothing to choose: one variant, named by
    // no pair at all.
    catalog
        .hide_option("alice", &tunnel_id, &colour, "Rose")
        .await
        .unwrap();
    eventually(
        "the second hidden option reaches the local copy",
        async || {
            published_product_by_slug(&db, "cat-tunnel")
                .await
                .unwrap()
                .is_some_and(|p| p.options.is_empty())
        },
    )
    .await;
    let tunnel = published_product_by_slug(&db, "cat-tunnel")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        tunnel.variant(&[]).map(|v| v.id.as_str()),
        Some(french.as_str())
    );
    assert_eq!(tunnel.variant_label(&tunnel.variants[0]), "");

    // Shown again, everything is back.
    for option in [&from, &colour] {
        catalog
            .show_option("alice", &tunnel_id, option)
            .await
            .unwrap();
    }
    eventually("the shown options reach the local copy", async || {
        published_product_by_slug(&db, "cat-tunnel")
            .await
            .unwrap()
            .is_some_and(|p| p.options.len() == 2 && p.variants.len() == 3 && p.in_stock)
    })
    .await;
    assert_eq!(facet("Ships From").await, ["China", "France"]);

    store.shutdown().await;
}

/// Answers the next request to pay of a cart as the dashboard does: a
/// payment for it, or the refusal it gets; returns the payment opened.
async fn answer_as_dashboard(
    merchant: &timada_orders::Command<cluster::Executor>,
    cart_id: &str,
) -> Option<timada_orders::Payment> {
    let mut request = None;
    eventually("the shopper asks to pay", async || {
        let cart = merchant.load_cart(cart_id).await.unwrap().unwrap();
        request = cart
            .requests
            .iter()
            .find(|r| r.answer.is_none())
            .map(|r| r.request_id.clone());
        request.is_some()
    })
    .await;
    let request_id = request.unwrap();
    match merchant.pending_payment(cart_id, &request_id).await {
        Ok(Some(pending)) => {
            let payment = timada_orders::Payment {
                provider: "stripe".into(),
                payment_id: format!("pi_{request_id}"),
                amount_cents: pending.total_cents,
                currency: pending.currency.clone(),
                capture_before: None,
            };
            merchant
                .record_payment_request(
                    "timada-dashboard",
                    cart_id,
                    pending,
                    timada_orders::OpenedPayment {
                        provider: "stripe".into(),
                        payment_id: payment.payment_id.clone(),
                        client_secret: "secret_for_test".into(),
                        publishable_key: "pk_test".into(),
                    },
                )
                .await
                .unwrap();
            Some(payment)
        }
        Ok(None) => None,
        Err(err) => {
            merchant
                .refuse_payment_request(
                    "timada-dashboard",
                    cart_id,
                    &request_id,
                    err.code().unwrap(),
                )
                .await
                .unwrap();
            None
        }
    }
}

/// What the back office would show for each category, by slug: the same
/// counting the shop does, read from the platform's own read model.
async fn dashboard_counts(h: &Harness, tenant: &TenantState) -> Vec<(String, i64)> {
    // The dashboard's read model is fed by the tenant's own subscription; in
    // this test nothing runs it, so catch it up by hand.
    let catalog = h.catalog(tenant);
    timada_catalog::read_model_subscription::<cluster::Executor>(h.db.clone())
        .run_once(catalog.executor())
        .await
        .unwrap();
    let mut out: Vec<(String, i64)> = categories_of_tenant(&h.db, &tenant.id)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.slug, row.subtree_count))
        .collect();
    out.sort();
    out
}

/// What the shop would show for each category, by slug.
async fn storefront_counts(db: &Db) -> Vec<(String, i64)> {
    fn walk(nodes: &[timada_storefront::CategoryNode], out: &mut Vec<(String, i64)>) {
        for node in nodes {
            out.push((node.category.slug.clone(), node.product_count));
            walk(&node.children, out);
        }
    }
    let mut out = Vec::new();
    walk(&published_categories(db).await.unwrap(), &mut out);
    out.sort();
    out
}

#[tokio::test]
async fn the_back_office_and_the_shop_count_a_category_the_same_way() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);

    let bedding = catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Bedding".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mats = catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Mats".into(),
                slug: None,
                parent_id: Some(bedding.id.clone()),
            },
        )
        .await
        .unwrap();
    // One filed only under the sub-category, one under both.
    let cooling = stock(&catalog, "Cooling Mat", 2990, &[&mats.id]).await;
    stock(&catalog, "Wool Mat", 1990, &[&bedding.id, &mats.id]).await;

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("both products reach the shop", async || {
        published(&db).await.len() == 2
    })
    .await;

    // A product in the sub-category counts for the parent's page, and one in
    // both is counted once rather than twice.
    let expected = vec![("bedding".to_owned(), 2), ("mats".to_owned(), 2)];
    assert_eq!(storefront_counts(&db).await, expected);
    assert_eq!(dashboard_counts(&h, &acme).await, expected);

    // Taking a product out of the parent changes neither page: it is still
    // filed under the sub-category, which the parent's page covers.
    let wool = published_product_by_slug(&db, "wool-mat")
        .await
        .unwrap()
        .unwrap();
    catalog
        .uncategorize_product("alice", &wool.id, &bedding.id)
        .await
        .unwrap();
    eventually("the removal reaches the shop", async || {
        published_product_categories(&db, &wool.id)
            .await
            .unwrap()
            .len()
            == 1
    })
    .await;
    assert_eq!(storefront_counts(&db).await, expected);
    assert_eq!(dashboard_counts(&h, &acme).await, expected);

    // Out of the sub-category as well, and it leaves both pages.
    catalog
        .uncategorize_product("alice", &wool.id, &mats.id)
        .await
        .unwrap();
    eventually("and so does the second removal", async || {
        storefront_counts(&db).await == vec![("bedding".to_owned(), 1), ("mats".to_owned(), 1)]
    })
    .await;
    assert_eq!(
        dashboard_counts(&h, &acme).await,
        vec![("bedding".to_owned(), 1), ("mats".to_owned(), 1)]
    );

    // Unpublished, the other mat leaves the pages (the back office still
    // counts it: it is not archived); published again, it is back.
    catalog.unpublish_product("alice", &cooling).await.unwrap();
    eventually("the unpublished mat leaves the pages", async || {
        storefront_counts(&db).await == vec![("bedding".to_owned(), 0), ("mats".to_owned(), 0)]
    })
    .await;
    catalog.publish_product("alice", &cooling).await.unwrap();
    eventually("and is back once published", async || {
        storefront_counts(&db).await == vec![("bedding".to_owned(), 1), ("mats".to_owned(), 1)]
    })
    .await;

    // Mats moved to the top: the bedding page no longer covers it.
    catalog
        .move_category("alice", &mats.id, None)
        .await
        .unwrap();
    eventually("the move reaches the shop", async || {
        storefront_counts(&db).await == vec![("bedding".to_owned(), 0), ("mats".to_owned(), 1)]
    })
    .await;
    assert_eq!(
        dashboard_counts(&h, &acme).await,
        vec![("bedding".to_owned(), 0), ("mats".to_owned(), 1)]
    );

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_shows_and_quotes_a_country_priced_apart_at_its_prices() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h
        .key_with(&acme, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;
    let catalog = h.catalog(&acme);
    let mug = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Blue Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &mug.id, 4990, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &mug.id).await.unwrap();
    // Germany a tenth dearer, on whole prices: 54.89 €, sold 55 €.
    let germany = timada_catalog::Market {
        country: "DE".into(),
        currency: "EUR".into(),
        multiplier_bps: 11_000,
        ending: timada_catalog::PriceEnding::Whole,
    };
    catalog.open_market("alice", germany.clone()).await.unwrap();
    let shop = catalog
        .load_product(&mug.id)
        .await
        .unwrap()
        .unwrap()
        .shop_amounts();
    let amounts = germany.work_out(&shop, Some).unwrap();
    assert!(
        catalog
            .keep_worked_prices(
                "saga",
                &mug.id,
                timada_catalog::WorkedPrices {
                    country: "DE".into(),
                    currency: "EUR".into(),
                    amounts,
                    basis: timada_catalog::PriceBasis {
                        currency: "EUR".into(),
                        amounts: shop,
                        multiplier_bps: 11_000,
                        ending: "whole".into(),
                        rate_micros: 1_000_000,
                        rate_day: String::new(),
                    },
                },
            )
            .await
            .unwrap()
    );

    let api = dashboard_endpoint(h.platform.0.clone(), h.db.clone()).await;
    let db = h.local_db("market-shop").await;
    let store = Store::connect(h.config(&token).api_url(&api), db.clone())
        .await
        .unwrap();
    // The shop's markets and the mug's price in Germany reach the copy,
    // through the key's read scope.
    eventually(
        "the market and its price are in the local copy",
        async || {
            let markets = timada_storefront::published_markets(&db).await.unwrap();
            let price = timada_storefront::published_country_prices(&db, &mug.id, "DE")
                .await
                .unwrap();
            markets.len() == 1 && price.is_some()
        },
    )
    .await;
    assert_eq!(
        timada_storefront::published_markets(&db).await.unwrap(),
        vec![timada_storefront::ShopMarket {
            country: "DE".into(),
            currency: "EUR".into(),
        }]
    );
    let (currency, amounts) = timada_storefront::published_country_prices(&db, &mug.id, "DE")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(currency, "EUR");
    assert_eq!(amounts[0].amount_cents, 5500);

    // How long delivery takes to Germany reaches the copy too (#970): the
    // shop's time for that country, then what was said of the mug there.
    let days = |min, max| Some(timada_catalog::DeliveryDays { min, max });
    let delivered_to = async |country: &str| {
        let mut listed = published_products(&db, &ProductQuery::default())
            .await
            .unwrap()
            .items;
        timada_storefront::products_delivered_to(&db, country, &mut listed)
            .await
            .unwrap();
        listed[0].delivery_days
    };
    assert_eq!(delivered_to("DE").await, None);
    catalog
        .set_country_default_delivery_days("alice", "DE", days(6, 9))
        .await
        .unwrap();
    eventually("the country's delivery time is in the copy", async || {
        delivered_to("DE").await == days(6, 9)
    })
    .await;
    catalog
        .set_country_delivery_days("aliexpress", &mug.id, "DE", days(4, 5))
        .await
        .unwrap();
    eventually("the mug's delivery time there is in the copy", async || {
        delivered_to("DE").await == days(4, 5)
    })
    .await;
    // Another country is shown what the shop usually says: nothing here.
    assert_eq!(delivered_to("FR").await, None);

    // A listing narrowed to 50 to 60 € holds the mug at its German price,
    // not at the shop's 49.90 €.
    let band = ProductQuery::default().priced_between(Some(5000), Some(6000));
    eventually("the mug is listed at its German price", async || {
        published_products(&db, &band.clone().priced_in("DE"))
            .await
            .unwrap()
            .total
            == 1
    })
    .await;
    assert_eq!(published_products(&db, &band).await.unwrap().total, 0);
    let cheapest = published_products(
        &db,
        &ProductQuery::default()
            .priced_in("DE")
            .sort(ProductSort::PriceAsc),
    )
    .await
    .unwrap();
    assert_eq!(cheapest.items.len(), 1);

    let cart_id = store
        .add_to_cart(None, &mug.id, None, 2, None)
        .await
        .unwrap()
        .unwrap();
    // The dashboard's own read model has the market a moment later.
    eventually("the cart is quoted Germany's price", async || {
        store
            .cart(&cart_id, Some("DE"))
            .await
            .unwrap()
            .unwrap()
            .priced_for
            .is_some()
    })
    .await;
    let there = store.cart(&cart_id, Some("DE")).await.unwrap().unwrap();
    assert_eq!(there.priced_for.as_deref(), Some("DE"));
    assert_eq!(there.markets, vec!["DE".to_owned()]);
    assert_eq!(there.total().as_deref(), Some("110.00 €"));
    assert!(there.sells_to("DE"));
    assert!(!there.sells_to("FR"));
    // Anywhere else is delivered once the cart is priced for it.
    assert!(there.priced_apart_in("FR"));
    assert!(!there.priced_apart_in("DE"));
    assert!(there.delivery_countries().any(|code| code == "FR"));

    // Anyone else, and a country the shop does not price apart, pays the
    // shop's own price, and is not delivered to Germany at it.
    for country in [None, Some("FR")] {
        let home = store.cart(&cart_id, country).await.unwrap().unwrap();
        assert_eq!(home.priced_for, None);
        assert_eq!(home.total().as_deref(), Some("99.80 €"));
        assert!(home.sells_to("FR"));
        assert!(!home.sells_to("DE"));
        assert_eq!(home.elsewhere, vec!["DE".to_owned()]);
        assert_eq!(home.delivery_window, None);
    }
    // The cart says Germany's delivery time, as the mug's page does.
    assert_eq!(there.delivery_window, days(4, 5));

    // Belgium pays the shop's own prices and waits longer (#1121): its
    // cart says so, as the product's page and the order's mail do.
    catalog
        .set_country_default_delivery_days("alice", "BE", days(6, 9))
        .await
        .unwrap();
    eventually("the cart says Belgium's delivery time", async || {
        store
            .cart(&cart_id, Some("BE"))
            .await
            .unwrap()
            .unwrap()
            .delivery_window
            == days(6, 9)
    })
    .await;
    let belgian = store.cart(&cart_id, Some("BE")).await.unwrap().unwrap();
    assert_eq!(belgian.priced_for, None);
    assert_eq!(belgian.total().as_deref(), Some("99.80 €"));
    assert!(belgian.sells_to("FR") && !belgian.sells_to("DE"));
    // A country the shop says nothing of keeps the usual time.
    let french = store.cart(&cart_id, Some("FR")).await.unwrap().unwrap();
    assert_eq!(french.delivery_window, None);

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_with_a_checkout_key_sells() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h
        .key_with(&acme, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;
    let (read_token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let mug = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Blue Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &mug.id, 1250, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &mug.id).await.unwrap();

    let api = dashboard_endpoint(h.platform.0.clone(), h.db.clone()).await;
    let db = h.local_db("selling-shop").await;
    let store = Store::connect(h.config(&token).api_url(&api), db.clone())
        .await
        .unwrap();
    eventually("the product is in the local copy", async || {
        published(&db).await == vec!["Blue Mug".to_owned()]
    })
    .await;

    // The first add makes the cart; the next ones go to it.
    let cart_id = store
        .add_to_cart(None, &mug.id, None, 2, None)
        .await
        .unwrap()
        .unwrap();
    let same = store
        .add_to_cart(Some(&cart_id), &mug.id, None, 1, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(same, cart_id);
    let refused = store
        .add_to_cart(Some(&cart_id), &mug.id, None, 0, None)
        .await
        .unwrap();
    assert!(
        matches!(refused, Err(timada_storefront::OrderError::InvalidQuantity)),
        "{refused:?}"
    );

    // Read back at once, priced from the dashboard's catalog read model,
    // illustrated from the copy.
    let cart = store.cart(&cart_id, None).await.unwrap().unwrap();
    assert_eq!(cart.item_count, 3);
    assert_eq!(cart.total().as_deref(), Some("37.50 €"));
    assert_eq!(cart.lines[0].slug.as_deref(), Some("blue-mug"));
    assert!(cart.can_check_out());

    // The price moves: the total the shopper saw is refused by the
    // dashboard, the new one gets a payment to confirm.
    catalog
        .price_product("alice", &mug.id, 1300, "EUR")
        .await
        .unwrap();
    let checkout = |expected| timada_storefront::Checkout {
        email: "ada@example.org".into(),
        shipping: timada_storefront::ShippingAddress {
            name: "Ada".into(),
            line1: "1 rue de la Paix".into(),
            postal_code: "75002".into(),
            city: "Paris".into(),
            region: None,
            country: "FR".into(),
            phone: Some("06 12 34 56 78".into()),
            ..Default::default()
        },
        note: None,
        expected_total_cents: Some(expected),
        vat_number: None,
        billing: None,
        shipping_method: None,
        language: None,
        newsletter: false,
        time_zone: None,
        source: None,
        browser: None,
    };
    let merchant = timada_orders::Command::new(catalog.executor().clone(), catalog.tenant());
    let asking = tokio::spawn({
        let store = store.clone();
        let cart_id = cart_id.clone();
        let checkout = checkout(cart.total_cents);
        async move { store.start_payment(&cart_id, checkout).await }
    });
    answer_as_dashboard(&merchant, &cart_id).await;
    let moved = asking.await.unwrap().unwrap();
    assert!(
        matches!(&moved, Err(err) if err.code() == Some("price_changed")),
        "{moved:?}"
    );
    let asking = tokio::spawn({
        let store = store.clone();
        let cart_id = cart_id.clone();
        let checkout = checkout(3900);
        async move { store.start_payment(&cart_id, checkout).await }
    });
    let payment = answer_as_dashboard(&merchant, &cart_id).await.unwrap();
    let session = asking.await.unwrap().unwrap().unwrap();
    assert_eq!(session.total(), "39.00 €");
    assert_eq!(session.client_secret, "secret_for_test");
    assert_eq!(
        store
            .payment_session(&cart_id, &session.request_id)
            .await
            .unwrap()
            .as_ref(),
        Some(&session)
    );
    assert!(store.order_of_cart(&cart_id).await.unwrap().is_none());

    // The provider confirms to the dashboard: the order exists, its money
    // held.
    let placed = merchant
        .place_order("timada-dashboard", &cart_id, payment, None)
        .await
        .unwrap();
    let order = store.order_of_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(order.reference, placed.reference);
    assert_eq!(order.total_cents, 3900);
    assert_eq!(order.status, timada_orders::OrderStatus::Authorized);
    let cart = store.cart(&cart_id, None).await.unwrap().unwrap();
    assert_eq!(cart.order_id.as_deref(), Some(placed.order_id.as_str()));
    // A cart already ordered: the next add starts a new one.
    let next = store
        .add_to_cart(Some(&cart_id), &mug.id, None, 1, None)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(next, cart_id);

    // The back office lists it.
    timada_orders::read_model_subscription::<cluster::Executor>(h.db.clone())
        .run_once(catalog.executor())
        .await
        .unwrap();
    let rows = timada_orders::orders_of_tenant(
        &h.db,
        &acme.id,
        &timada_orders::OrderFilter::default(),
        timada_core::page::PageFrom::First,
        10,
    )
    .await
    .unwrap()
    .rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].reference, placed.reference);
    assert_eq!(rows[0].total_label(), "39.00 €");

    // A read-only key shows the catalog but cannot sell: the dashboard
    // refuses it (403), and the store API would its reads.
    let read_db = h.local_db("window-shop").await;
    let window = Store::connect(h.config(&read_token).api_url(&api), read_db)
        .await
        .unwrap();
    let err = window
        .add_to_cart(None, &mug.id, None, 1, None)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("store:checkout"), "{err:#}");
    let err = window.order_of_cart(&cart_id).await.unwrap_err();
    assert!(format!("{err:#}").contains("store:checkout"), "{err:#}");

    window.shutdown().await;
    store.shutdown().await;
    h.finish().await;
}

#[tokio::test]
async fn a_checkout_knows_how_to_pay_and_the_vat_in_the_total() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h
        .key_with(&acme, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;
    let catalog = h.catalog(&acme);
    let sell = async |name: &str, cents: u64, tax_category: Option<&str>| {
        let product = catalog
            .create_product(
                "alice",
                CreateProduct {
                    name: name.into(),
                    slug: None,
                },
            )
            .await
            .unwrap();
        catalog
            .price_product("alice", &product.id, cents, "EUR")
            .await
            .unwrap();
        catalog
            .set_product_tax_category("alice", &product.id, tax_category)
            .await
            .unwrap();
        catalog.publish_product("alice", &product.id).await.unwrap();
        product.id
    };
    let mug = sell("Blue Mug", 1250, None).await;
    let book = sell("Cat Book", 1000, Some("books")).await;

    let api = dashboard_endpoint(h.platform.0.clone(), h.db.clone()).await;
    let db = h.local_db("vat-shop").await;
    let store = Store::connect(h.config(&token).api_url(api), db.clone())
        .await
        .unwrap();

    // No payments yet; once the dashboard says how, the store knows.
    assert_eq!(store.payment_setup().await.unwrap(), None);
    let setup = timada_storefront::PaymentSetup {
        provider: "stripe".into(),
        publishable_key: "pk_test_123".into(),
    };
    timada_orders::Command::new(catalog.executor().clone(), catalog.tenant())
        .set_payment_method("timada-dashboard", Some(setup.clone()))
        .await
        .unwrap();
    assert_eq!(store.payment_setup().await.unwrap(), Some(setup));

    // A mug: 20 % French VAT is in its price, and in Germany's too while
    // the merchant sells little abroad; none on an export.
    let cart_id = store
        .add_to_cart(None, &mug, None, 1, None)
        .await
        .unwrap()
        .unwrap();
    let cart = store.cart(&cart_id, None).await.unwrap().unwrap();
    assert_eq!(cart.lines[0].tax_category, "standard");
    let fr = cart.vat_estimate("FR").unwrap();
    assert_eq!((fr.vat_cents, fr.amount()), (208, "2.08 €".to_owned()));
    assert_eq!(fr.label(), "VAT FR 20%");
    assert_eq!(cart.vat_estimate("de").unwrap().label(), "VAT FR 20%");
    assert_eq!(cart.vat_estimate("US"), None);

    // With a book at 5.5 %, each rate on its own sum.
    store
        .add_to_cart(Some(&cart_id), &book, None, 1, None)
        .await
        .unwrap()
        .unwrap();
    let cart = store.cart(&cart_id, None).await.unwrap().unwrap();
    let line = cart.lines.iter().find(|line| line.product_id == book);
    assert_eq!(line.unwrap().tax_category, "books");
    let fr = cart.vat_estimate("FR").unwrap();
    assert_eq!((fr.rate_bps, fr.vat_cents), (None, 208 + 52));
    assert_eq!(fr.label(), "VAT FR");

    store.shutdown().await;
    h.finish().await;
}

/// The VAT a checkout says is the one the company's invoice will take
/// (#1073): the dashboard tells the storefront how the company stands and
/// which goods leave from outside the EU, which a company with the Import
/// One-Stop Shop taxes where they go, or not at all in a parcel worth more
/// than 150 €.
#[tokio::test]
async fn a_checkout_estimates_the_vat_of_goods_sent_from_outside_the_eu() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h
        .key_with(&acme, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;
    let company = h
        .platform
        .create_company(
            "alice",
            timada_tenancy::LegalIdentity {
                legal_name: "Acme SAS".into(),
                legal_form: "SAS".into(),
                siret: "12002701600092".into(),
                line1: "1 rue de la Paix".into(),
                postal_code: "75002".into(),
                city: "Paris".into(),
                country: "FR".into(),
                contact_email: "shop@example.org".into(),
                vat_number: Some("FR85120027016".into()),
                oss_registered: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    h.platform
        .link_tenant("alice", &company.id, &acme.id, None)
        .await
        .unwrap();
    let catalog = h.catalog(&acme);
    let sell = async |name: &str, cents: u64, outside: bool| {
        let product = catalog
            .create_product(
                "alice",
                CreateProduct {
                    name: name.into(),
                    slug: None,
                },
            )
            .await
            .unwrap();
        catalog
            .price_product("alice", &product.id, cents, "EUR")
            .await
            .unwrap();
        catalog
            .set_sent_from_outside("alice", &product.id, outside)
            .await
            .unwrap();
        catalog.publish_product("alice", &product.id).await.unwrap();
        product.id
    };
    // A mug the shop holds in France; a cat tree and a sofa it sends from
    // outside the EU.
    let mug = sell("Blue Mug", 1250, false).await;
    let tree = sell("Cat Tree", 6000, true).await;
    let sofa = sell("Cat Sofa", 24000, true).await;

    let api = dashboard_endpoint(h.platform.0.clone(), h.db.clone()).await;
    let db = h.local_db("ioss-shop").await;
    let store = Store::connect(h.config(&token).api_url(api), db.clone())
        .await
        .unwrap();
    let cart_of = async |products: &[&str]| {
        let mut cart_id: Option<String> = None;
        for product in products {
            let id = store
                .add_to_cart(cart_id.as_deref(), product, None, 1, None)
                .await
                .unwrap()
                .unwrap();
            cart_id.get_or_insert(id);
        }
        store.cart(&cart_id.unwrap(), None).await.unwrap().unwrap()
    };
    let said = |cart: &timada_storefront::CartView, country: &str| {
        cart.vat_estimate(country)
            .map(|estimate| (estimate.label(), estimate.vat_cents))
    };

    // Without an IOSS number, where the goods leave from changes nothing:
    // France's VAT, in Germany too while the company sells little abroad.
    let trees = cart_of(&[&tree]).await;
    assert_eq!(said(&trees, "DE"), Some(("VAT FR 20%".to_owned(), 1000)));

    h.platform
        .set_company_ioss("alice", &company.id, Some("IM2501234567"))
        .await
        .unwrap();
    // With one, they carry the VAT of where they go: 9.58 at Germany's
    // 19 %, France's in France, none outside the EU.
    let trees = cart_of(&[&tree]).await;
    assert_eq!(said(&trees, "DE"), Some(("VAT DE 19%".to_owned(), 958)));
    assert_eq!(said(&trees, "de"), Some(("VAT DE 19%".to_owned(), 958)));
    assert_eq!(said(&trees, "FR"), Some(("VAT FR 20%".to_owned(), 1000)));
    assert_eq!(said(&trees, "US"), None);
    // The mug beside them is taxed as before, at home: two countries' VAT
    // in one total to Germany, one rate in France.
    let both = cart_of(&[&mug, &tree]).await;
    assert_eq!(
        said(&both, "DE"),
        Some(("VAT FR + DE".to_owned(), 208 + 958))
    );
    assert_eq!(said(&both, "FR"), Some(("VAT FR 20%".to_owned(), 1208)));
    // A sofa worth more than 150 € without VAT is taxed when it is
    // imported: the total holds no VAT for it, in France either, and the
    // mug beside it keeps its own.
    let sofas = cart_of(&[&sofa]).await;
    assert_eq!(said(&sofas, "DE"), None);
    assert_eq!(said(&sofas, "FR"), None);
    let mixed = cart_of(&[&sofa, &mug]).await;
    assert_eq!(said(&mixed, "DE"), Some(("VAT FR 20%".to_owned(), 208)));
    // The goods sent from outside are one parcel: the tree with the sofa
    // is above the 150 € too.
    let parcel = cart_of(&[&sofa, &tree]).await;
    assert_eq!(said(&parcel, "DE"), None);
    // What the shopper is told before paying (#1094): taxes are asked for
    // at the door for the dear parcel, alone or beside the mug, and for
    // nothing the total holds the VAT of, nor outside the EU, where the
    // storefront's general word covers it.
    for (cart, country, asked) in [
        (&sofas, "DE", true),
        (&sofas, "FR", true),
        (&mixed, "DE", true),
        (&parcel, "de", true),
        (&trees, "DE", false),
        (&both, "FR", false),
        (&sofas, "US", false),
    ] {
        assert_eq!(cart.taxed_at_delivery(country, None), asked, "{country}");
    }

    store.shutdown().await;
    h.finish().await;
}

#[tokio::test]
async fn a_store_shows_the_checkout_offers_and_prices_one_unit() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h
        .key_with(&acme, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;
    let catalog = h.catalog(&acme);
    let sell = async |name: &str, cents: u64| {
        let product = catalog
            .create_product(
                "alice",
                CreateProduct {
                    name: name.into(),
                    slug: None,
                },
            )
            .await
            .unwrap();
        catalog
            .price_product("alice", &product.id, cents, "EUR")
            .await
            .unwrap();
        catalog.publish_product("alice", &product.id).await.unwrap();
        product.id
    };
    let mug = sell("Blue Mug", 1250).await;
    let tracker = sell("GPS Tracker", 3000).await;
    let offer_id = timada_discounts::Command::new(catalog.executor().clone(), catalog.tenant())
        .create_offer(
            "alice",
            timada_discounts::CreateOffer {
                product_id: tracker.clone(),
                price_cents: 1200,
                currency: "EUR".into(),
                title: Some("A tracker at 60% off".into()),
                requires_product_id: Some(mug.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let api = dashboard_endpoint(h.platform.0.clone(), h.db.clone()).await;
    let db = h.local_db("offer-shop").await;
    let store = Store::connect(h.config(&token).api_url(api), db.clone())
        .await
        .unwrap();
    eventually("both products are in the local copy", async || {
        published(&db).await.len() == 2
    })
    .await;

    // A mug in the cart: the tracker is offered, illustrated from the copy.
    let cart_id = store
        .add_to_cart(None, &mug, None, 1, None)
        .await
        .unwrap()
        .unwrap();
    let cart = store.cart(&cart_id, None).await.unwrap().unwrap();
    let [offer] = cart.offers.as_slice() else {
        panic!("one offer: {:?}", cart.offers);
    };
    assert_eq!(offer.offer_id, offer_id);
    assert_eq!(offer.slug.as_deref(), Some("gps-tracker"));
    assert_eq!(offer.heading(), "A tracker at 60% off");
    assert_eq!(
        (offer.price(), offer.offer_price(), offer.percent_off()),
        ("30.00 €".to_owned(), "12.00 €".to_owned(), 60)
    );

    // Two trackers added: one line, one unit of it at the offer.
    store
        .add_to_cart(Some(&cart_id), &tracker, None, 2, None)
        .await
        .unwrap()
        .unwrap();
    let cart = store.cart(&cart_id, None).await.unwrap().unwrap();
    assert!(cart.offers.is_empty());
    assert_eq!(cart.lines.len(), 2);
    let line = &cart.lines[1];
    assert_eq!(line.quantity, 2);
    assert_eq!(line.unit_amount_cents, Some(3000));
    assert_eq!(line.amount_cents, Some(4200));
    let applied = line.offer.as_ref().unwrap();
    assert_eq!(
        (applied.offer_id.as_str(), applied.unit_amount_cents),
        (offer_id.as_str(), 1200)
    );
    assert_eq!(cart.item_count, 3);
    assert_eq!(cart.total().as_deref(), Some("54.50 €"));
    assert_eq!(cart.vat_estimate("FR").unwrap().vat_cents, 908);

    store.shutdown().await;
    h.finish().await;
}

/// A paid order of one of each product, written as the payments webhook
/// would: what a review is written from.
async fn paid_order(
    executor: &cluster::Executor,
    tenant_id: &str,
    order_id: &str,
    products: &[(&str, &str)],
) {
    let lines = products
        .iter()
        .map(|(id, name)| timada_orders::OrderLine {
            product_id: (*id).to_owned(),
            name: (*name).to_owned(),
            unit_amount_cents: 1000,
            quantity: 1,
            ..Default::default()
        })
        .collect();
    evento::append(order_id)
        .tenant(tenant_id)
        .original_version(0)
        .event(&timada_orders::aggregator::Placed {
            reference: "ABCD-EFGH".into(),
            cart_id: format!("cart-{order_id}"),
            email: "ada@example.org".into(),
            shipping: timada_orders::ShippingAddress {
                name: "Ada Lovelace".into(),
                country: "FR".into(),
                ..Default::default()
            },
            note: None,
            lines,
            currency: "EUR".into(),
            total_cents: 1000 * products.len() as u64,
            payment: timada_orders::Payment {
                provider: "stripe".into(),
                payment_id: format!("pi-{order_id}"),
                amount_cents: 1000 * products.len() as u64,
                currency: "EUR".into(),
                capture_before: None,
            },
            supplier: None,
            placed_by: "storefront".into(),
        })
        .event(&timada_orders::aggregator::Paid {
            payment_id: format!("pi-{order_id}"),
            amount_cents: 1000 * products.len() as u64,
            paid_by: "timada-dashboard".into(),
        })
        .commit(executor)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_store_shows_the_published_reviews_and_sorts_by_them() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let kitchen = catalog
        .create_category(
            "alice",
            CreateCategory {
                name: "Kitchen".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mug = stock(&catalog, "Mug", 1000, &[&kitchen.id]).await;
    let plate = stock(&catalog, "Plate", 1000, &[&kitchen.id]).await;
    let bowl = stock(&catalog, "Bowl", 1000, &[&kitchen.id]).await;
    let executor = catalog.executor().clone();
    let reviews = timada_reviews::Command::new(executor.clone(), catalog.tenant());
    let write = |order: &str, product: &str, rating: u8| timada_reviews::SubmitReview {
        order_id: order.to_owned(),
        product_id: product.to_owned(),
        rating,
        title: None,
        body: format!("{rating} stars, honestly."),
        photos: vec![timada_reviews::ReviewPhoto {
            id: format!("photo-{order}-{rating}"),
            picture: test_picture(1, 1),
        }],
    };
    paid_order(
        &executor,
        catalog.tenant(),
        "order-1",
        &[(&mug, "Mug"), (&plate, "Plate")],
    )
    .await;
    paid_order(
        &executor,
        catalog.tenant(),
        "order-2",
        &[(&mug, "Mug"), (&bowl, "Bowl")],
    )
    .await;
    let mug_5 = reviews
        .submit_review("storefront", write("order-1", &mug, 5))
        .await
        .unwrap();
    let plate_3 = reviews
        .submit_review("storefront", write("order-1", &plate, 3))
        .await
        .unwrap();
    let mug_4 = reviews
        .submit_review("storefront", write("order-2", &mug, 4))
        .await
        .unwrap();
    // Waiting for the merchant: not on the shop.
    reviews
        .submit_review("storefront", write("order-2", &bowl, 5))
        .await
        .unwrap();
    for review in [&mug_5, &plate_3, &mug_4] {
        reviews.publish_review("alice", &review.id).await.unwrap();
    }

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(
        h.config(&token).media_url("https://media.example/acme"),
        db.clone(),
    )
    .await
    .unwrap();
    let rated = async |query: ProductQuery| -> Vec<(String, i64, Option<f64>)> {
        published_products(&db, &query.sort(ProductSort::TopRated))
            .await
            .unwrap()
            .items
            .into_iter()
            .map(|p| (p.name.clone(), p.review_count, p.rating()))
            .collect()
    };
    let expected = vec![
        ("Mug".to_owned(), 2, Some(4.5)),
        ("Plate".to_owned(), 1, Some(3.0)),
        ("Bowl".to_owned(), 0, None),
    ];
    eventually("the published reviews are counted", async || {
        rated(ProductQuery::default()).await == expected
    })
    .await;
    // A category's page sorts the same way, from its own copy.
    assert_eq!(
        rated(ProductQuery::default().in_category(&kitchen.id)).await,
        expected
    );
    let page = store.reviews_of(&mug, 1).await.unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(page.items[0].author_name, "Ada L.");
    assert_eq!(
        page.items[0].photos[0].url,
        format!(
            "https://media.example/acme/1200/{}.webp",
            page.items[0].photos[0].id
        )
    );
    assert_eq!(
        page.items[0].photos[0].thumb_url,
        format!(
            "https://media.example/acme/400/{}.webp",
            page.items[0].photos[0].id
        )
    );
    assert!(store.reviews_of(&bowl, 1).await.unwrap().items.is_empty());
    assert_eq!(page.items[0].reply, None);
    // The merchant's answer follows the review, rewritten or taken off.
    let reply_of = async |id: &str| -> Option<String> {
        store
            .reviews_of(&mug, 1)
            .await
            .unwrap()
            .items
            .into_iter()
            .find(|review| review.id == id)
            .and_then(|review| review.reply)
    };
    reviews
        .reply_to_review("alice", &mug_4.id, "Thank you!")
        .await
        .unwrap();
    reviews
        .reply_to_review("alice", &mug_4.id, "Thank you, Ada!")
        .await
        .unwrap();
    eventually("the reply is copied", async || {
        reply_of(&mug_4.id).await.as_deref() == Some("Thank you, Ada!")
    })
    .await;
    reviews
        .remove_review_reply("alice", &mug_4.id)
        .await
        .unwrap();
    eventually("the reply leaves", async || {
        reply_of(&mug_4.id).await.is_none()
    })
    .await;
    // The shopper's own review is read from the store, waiting or not.
    let own = store.review_of("order-2", &bowl).await.unwrap().unwrap();
    assert_eq!(own.status, timada_storefront::ReviewStatus::Pending);
    assert!(store.review_of("order-1", &bowl).await.unwrap().is_none());

    // Taken down, the mug's best review leaves and its average falls.
    reviews.reject_review("alice", &mug_5.id, "").await.unwrap();
    eventually("the rejected review leaves", async || {
        rated(ProductQuery::default()).await
            == vec![
                ("Mug".to_owned(), 1, Some(4.0)),
                ("Plate".to_owned(), 1, Some(3.0)),
                ("Bowl".to_owned(), 0, None),
            ]
    })
    .await;
    assert_eq!(store.reviews_of(&mug, 1).await.unwrap().total, 1);
    // Without the dashboard's address no review can be handed in.
    assert!(!store.takes_reviews());
    assert!(
        store
            .submit_review("order-1", &mug, Default::default())
            .await
            .is_err()
    );

    store.shutdown().await;
    h.finish().await;
}

/// The dashboard's `POST /store/shoppers/code` as far as its limits go: the
/// key is checked against the platform, then the request is held to the
/// same limits with the same inputs, and answered 202 or 429 as the
/// dashboard does. No mail goes out. Returns the address to give the store.
/// One HTTP request off `socket`: its head (the request line and headers)
/// and its body, read to `content-length`.
async fn read_request(socket: &mut TcpStream) -> (String, Vec<u8>) {
    use tokio::io::AsyncReadExt;

    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0, "the request ended before its headers did");
        request.extend_from_slice(&buf[..n]);
        if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&request[..head_end]).into_owned();
    let length: usize = header(&head, "content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while request.len() < head_end + length {
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0, "the request ended before its body did");
        request.extend_from_slice(&buf[..n]);
    }
    let body = request[head_end..].to_vec();
    (head, body)
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

/// Answers `status` with a JSON body and closes the connection.
async fn respond(mut socket: TcpStream, status: StatusCode, body: &Value) {
    use tokio::io::AsyncWriteExt;

    let body = body.to_string();
    let answer = format!(
        "HTTP/1.1 {} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        status.as_u16(),
        status.canonical_reason().unwrap_or(""),
        body.len()
    );
    socket.write_all(answer.as_bytes()).await.unwrap();
    socket.shutdown().await.ok();
}

/// The dashboard's `POST /store/shoppers/code`, as far as the limits go.
async fn code_endpoint(platform: cluster::Executor, limits: config::StoreConfig) -> String {
    let limiter = Arc::new(rate_limit::RateLimiter::new(None));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, peer)) = listener.accept().await else {
                return;
            };
            let (platform, limits, limiter) = (platform.clone(), limits.clone(), limiter.clone());
            tokio::spawn(async move {
                let (head, _body) = read_request(&mut socket).await;
                assert!(head.starts_with("POST /store/shoppers/code "), "{head}");
                let token = header(&head, "authorization").unwrap();
                let access = Command(platform)
                    .authenticate_api_key(token.strip_prefix("Bearer ").unwrap())
                    .await
                    .unwrap();
                let allowed = rate_limit::allow_shopper_code(
                    &limiter,
                    &limits,
                    &access.key.id,
                    &access.tenant.id,
                    header(&head, "x-shopper-ip").as_deref(),
                    Some(peer.ip()),
                )
                .await;
                let (status, body) = if allowed {
                    (StatusCode::ACCEPTED, json!({}))
                } else {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        json!({ "error": "too_many_requests" }),
                    )
                };
                respond(socket, status, &body).await;
            });
        }
    });
    url
}

/// The dashboard's `/store/carts/*` and `/store/orders/*` side, as the
/// library sees it: the key authenticated (401 unknown, 403 without
/// `store:checkout`) and the path handed to `store_carts` in the key's
/// tenant, over a socket of its own. A cart is priced from the catalog's
/// read model, which the dashboard's subscription keeps current; here
/// nothing runs it, so the stand-in catches it up before each answer.
async fn dashboard_endpoint(platform: cluster::Executor, db: Db) -> String {
    serve_dashboard(platform, db, None).await
}

/// [`dashboard_endpoint`], holding the carts started (`POST /store/carts`)
/// to `limits` as the route does.
async fn limited_dashboard_endpoint(
    platform: cluster::Executor,
    db: Db,
    limits: config::StoreConfig,
) -> String {
    serve_dashboard(platform, db, Some(limits)).await
}

async fn serve_dashboard(
    platform: cluster::Executor,
    db: Db,
    limits: Option<config::StoreConfig>,
) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let catching_up = Arc::new(tokio::sync::Mutex::new(()));
    let limiter = Arc::new(rate_limit::RateLimiter::new(None));
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, peer)) = listener.accept().await else {
                return;
            };
            let platform = platform.clone();
            let db = db.clone();
            let catching_up = catching_up.clone();
            let (limits, limiter) = (limits.clone(), limiter.clone());
            tokio::spawn(async move {
                {
                    let _one_at_a_time = catching_up.lock().await;
                    timada_catalog::read_model_subscription::<cluster::Executor>(db.clone())
                        .run_once(&platform)
                        .await
                        .unwrap();
                }
                let (head, body) = read_request(&mut socket).await;
                let mut request_line = head.lines().next().unwrap_or_default().split(' ');
                let method = request_line.next().unwrap_or_default().to_owned();
                let path = request_line.next().unwrap_or_default().to_owned();
                let token = header(&head, "authorization")
                    .and_then(|value| value.strip_prefix("Bearer ").map(str::to_owned));
                // One node: the store reads its own file through either
                // handle.
                let local = cluster::LocalReads(platform.clone());
                let access = match token {
                    Some(token) => store_api::authenticate(&local, &platform, &token).await,
                    None => Err(timada_tenancy::TenancyError::ApiKeyInvalid),
                };
                let (status, answer) = match access {
                    Err(_) => (StatusCode::UNAUTHORIZED, json!({})),
                    Ok(access) if !access.key.allows(SCOPE_STORE_CHECKOUT) => {
                        (StatusCode::FORBIDDEN, json!({}))
                    }
                    Ok(access) => {
                        let starts = method == "POST" && path == "/store/carts";
                        let allowed = match limits.as_ref().filter(|_| starts) {
                            Some(limits) => {
                                rate_limit::allow_new_cart(
                                    &limiter,
                                    limits,
                                    &access.key.id,
                                    &access.tenant.id,
                                    header(&head, "x-shopper-ip").as_deref(),
                                    Some(peer.ip()),
                                )
                                .await
                            }
                            None => true,
                        };
                        if allowed {
                            let orders = store_carts::gateway(platform, &access.tenant.id);
                            dispatch(&orders, &local, &db, &method, &path, &body)
                                .await
                                .unwrap()
                        } else {
                            (
                                StatusCode::TOO_MANY_REQUESTS,
                                json!({ "error": timada_orders::TOO_MANY_CARTS }),
                            )
                        }
                    }
                };
                respond(socket, status, &answer).await;
            });
        }
    });
    url
}

/// The routes under `/store/carts` and `/store/orders`, as
/// `dashboard/src/app/store` lays them out.
async fn dispatch(
    orders: &timada_orders::Command<cluster::Executor>,
    local: &cluster::LocalReads,
    db: &Db,
    method: &str,
    path: &str,
    body: &[u8],
) -> anyhow::Result<store_carts::Answer> {
    // A cart may be asked for a country: `/store/carts/{id}?country=DE`.
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let country = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("country="))
        .map(str::to_owned);
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    Ok(match (method, segments.as_slice()) {
        ("POST", ["store", "carts"]) => match store_carts::parse(body) {
            Some(item) => store_carts::start(orders, item).await?,
            None => store_carts::bad_request(),
        },
        ("GET", ["store", "carts", id]) => {
            store_carts::cart(orders, local, db, id, country.as_deref()).await?
        }
        ("POST", ["store", "carts", id, "items"]) => match store_carts::parse(body) {
            Some(item) => store_carts::add_item(orders, id, item).await?,
            None => store_carts::bad_request(),
        },
        ("POST", ["store", "carts", id, "quantity"]) => match store_carts::parse(body) {
            Some(item) => store_carts::set_quantity(orders, id, item).await?,
            None => store_carts::bad_request(),
        },
        ("POST", ["store", "carts", id, "discount"]) => {
            match store_carts::parse::<timada_orders::wire::DiscountCode>(body) {
                Some(code) => store_carts::apply_discount(orders, id, &code.code).await?,
                None => store_carts::bad_request(),
            }
        }
        ("POST", ["store", "carts", id, "discount", "remove"]) => {
            store_carts::remove_discount(orders, id).await?
        }
        ("POST", ["store", "carts", id, "checkout"]) => match store_carts::parse(body) {
            Some(checkout) => store_carts::checkout(orders, local, id, checkout).await?,
            None => store_carts::bad_request(),
        },
        ("GET", ["store", "carts", id, "requests", request_id]) => {
            store_carts::request(orders, local, id, request_id).await?
        }
        ("GET", ["store", "carts", id, "order"]) => {
            store_carts::order_of_cart(orders, local, id).await?
        }
        ("GET", ["store", "orders", id]) => store_carts::order(orders, local, id).await?,
        ("GET", ["store", "orders", id, "documents"]) => {
            store_carts::documents(orders, local, id).await?
        }
        _ => (StatusCode::NOT_FOUND, json!({ "error": "no_such_route" })),
    })
}

#[tokio::test]
async fn the_dashboard_answers_for_one_cart_or_order_of_the_key_tenant() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let globex = h.create("globex").await;
    let catalog = h.catalog(&acme);
    let mug = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Blue Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &mug.id, 1250, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &mug.id).await.unwrap();
    let acme_orders = store_carts::gateway(h.platform.0.clone(), &acme.id);
    let globex_orders = store_carts::gateway(h.platform.0.clone(), &globex.id);
    let item = timada_orders::CartItem {
        product_id: mug.id.clone(),
        variant_id: None,
        quantity: 1,
    };

    // Acme's storefront starts a cart; Globex's, holding the same id, is
    // told there is no such cart, as for any id the tenant has not.
    let (status, started) = store_carts::start(&acme_orders, item.clone())
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CREATED);
    let cart_id = started["id"].as_str().unwrap().to_owned();
    // The cart is priced from the catalog's read model.
    timada_catalog::read_model_subscription::<cluster::Executor>(h.db.clone())
        .run_once(&h.platform.0)
        .await
        .unwrap();
    let (status, answer) = store_carts::cart(&acme_orders, &h.local, &h.db, &cart_id, None)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["cart"]["id"], json!(cart_id));
    assert_eq!(answer["quote"]["total_cents"], json!(1250));
    for (status, answer) in [
        store_carts::cart(&globex_orders, &h.local, &h.db, &cart_id, None)
            .await
            .unwrap(),
        store_carts::cart(
            &acme_orders,
            &h.local,
            &h.db,
            "01J00000000000000000000000",
            None,
        )
        .await
        .unwrap(),
        store_carts::add_item(&globex_orders, &cart_id, item.clone())
            .await
            .unwrap(),
        store_carts::request(&globex_orders, &h.local, &cart_id, "req")
            .await
            .unwrap(),
    ] {
        assert_eq!(
            (status, &answer),
            (StatusCode::NOT_FOUND, &json!({ "error": "cart_not_found" }))
        );
    }
    // The request to pay is Acme's cart's too: its request is not Globex's.
    let (status, _) = store_carts::request(&acme_orders, &h.local, &cart_id, "req")
        .await
        .unwrap();
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A refusal travels with its code.
    let (status, answer) = store_carts::add_item(
        &acme_orders,
        &cart_id,
        timada_orders::CartItem {
            quantity: 0,
            ..item.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer, json!({ "error": "invalid_quantity" }));

    // An order Acme placed: Acme's storefront reads it by its id or its
    // cart's, Globex's is told there is none.
    paid_order(&h.platform.0, &acme.id, "order-1", &[(&mug.id, "Blue Mug")]).await;
    let (status, answer) = store_carts::order(&acme_orders, &h.local, "order-1")
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["reference"], json!("ABCD-EFGH"));
    for (status, answer) in [
        store_carts::order(&globex_orders, &h.local, "order-1")
            .await
            .unwrap(),
        store_carts::order(&acme_orders, &h.local, "order-2")
            .await
            .unwrap(),
        store_carts::order_of_cart(&acme_orders, &h.local, &cart_id)
            .await
            .unwrap(),
        store_carts::order_of_cart(&globex_orders, &h.local, "cart-order-1")
            .await
            .unwrap(),
    ] {
        assert_eq!(
            (status, &answer),
            (
                StatusCode::NOT_FOUND,
                &json!({ "error": "order_not_found" })
            )
        );
    }

    // What the order cost Acme stays with Acme, and so does what it left,
    // until Acme sends an ad platform its profit as the value of a sale:
    // then that one number travels, for the order's page to write (#622).
    let order = acme_orders.load_order("order-1").await.unwrap().unwrap();
    evento::ProjectionAggregate::write(&order)
        .unwrap()
        .event(&timada_orders::aggregator::CostsKept {
            costs: timada_orders::OrderCosts {
                unit_costs: vec![Some(400)],
                vat_cents: 167,
                ..Default::default()
            },
            kept_by: "storefront".into(),
        })
        .tenant(&acme.id)
        .commit(&h.platform.0)
        .await
        .unwrap();
    let told = || async {
        let (status, answer) = store_carts::order(&acme_orders, &h.local, "order-1")
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK);
        assert!(answer.get("costs").is_none(), "{answer}");
        answer.get("conversion_profit_cents").cloned()
    };
    assert_eq!(told().await, None);
    let pages = timada_pages::Command::new(h.platform.0.clone(), &acme.id);
    let tag = timada_pages::GoogleTagSettings {
        ads_id: Some("AW-123456789".into()),
        purchase_label: Some("SaLe".into()),
        ..Default::default()
    };
    pages.set_google_tag("alice", tag.clone()).await.unwrap();
    assert_eq!(told().await, None);
    pages
        .set_google_tag(
            "alice",
            timada_pages::GoogleTagSettings {
                profit_as_value: true,
                ..tag.clone()
            },
        )
        .await
        .unwrap();
    assert_eq!(told().await, Some(json!(1000 - 400 - 167)));
    // Back to the total for Google; Meta's pixel chooses for itself.
    pages.set_google_tag("alice", tag).await.unwrap();
    assert_eq!(told().await, None);
    pages
        .set_meta_pixel(
            "alice",
            Some("123456"),
            timada_pages::TokenChange::Keep,
            true,
        )
        .await
        .unwrap();
    assert_eq!(told().await, Some(json!(433)));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_codes_are_held_to_a_limit_per_shopper_and_per_key() {
    let h = harness(None).await;
    let tenant = h.create("acme").await;
    let (token, _) = h
        .key_with(&tenant, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;
    let api = code_endpoint(
        h.platform.0.clone(),
        config::StoreConfig {
            shopper_codes_per_ip: 2,
            shopper_codes_per_key: 4,
            shopper_codes_window_secs: 600,
            ..config::StoreConfig::default()
        },
    )
    .await;
    let store = Store::connect(h.config(&token).api_url(api), h.local_db("codes").await)
        .await
        .unwrap();
    let ask = async |ip: Option<&str>| {
        store
            .request_sign_in_code("ada@example.com", ip.map(|ip| ip.parse().unwrap()), None)
            .await
            .unwrap()
            .map_err(|refusal| refusal.code())
    };

    // One shopper gets their two codes, the third is refused, and the
    // shopper next to them still gets theirs.
    assert_eq!(ask(Some("203.0.113.7")).await, Ok(()));
    assert_eq!(ask(Some("203.0.113.7")).await, Ok(()));
    assert_eq!(ask(Some("203.0.113.7")).await, Err("too_many_requests"));
    assert_eq!(ask(Some("2001:db8::7")).await, Ok(()));
    // Without the shopper's address, the storefront's own counts.
    assert_eq!(ask(None).await, Ok(()));
    // The key has had four codes mailed (the refusal cost it none): no
    // more, whoever the shopper.
    assert_eq!(ask(Some("198.51.100.9")).await, Err("too_many_requests"));

    store.shutdown().await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn carts_started_are_held_to_a_limit_per_visitor_and_per_key() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h
        .key_with(&acme, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;
    let catalog = h.catalog(&acme);
    let mug = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Blue Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &mug.id, 1250, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &mug.id).await.unwrap();
    let api = limited_dashboard_endpoint(
        h.platform.0.clone(),
        h.db.clone(),
        config::StoreConfig {
            carts_per_ip: 2,
            carts_per_key: 4,
            carts_window_secs: 600,
            ..config::StoreConfig::default()
        },
    )
    .await;
    let store = Store::connect(h.config(&token).api_url(api), h.local_db("carts").await)
        .await
        .unwrap();
    let add = async |cart_id: Option<&str>, ip: Option<&str>| {
        store
            .add_to_cart(cart_id, &mug.id, None, 1, ip.map(|ip| ip.parse().unwrap()))
            .await
            .unwrap()
    };
    let too_many = |refused: &timada_storefront::Refusable<String>| {
        matches!(refused, Err(timada_storefront::OrderError::TooManyCarts))
    };

    // One visitor starts their two carts, the third is refused, and the
    // visitor next to them still starts theirs.
    let first = add(None, Some("203.0.113.7")).await.unwrap();
    add(None, Some("203.0.113.7")).await.unwrap();
    let refused = add(None, Some("203.0.113.7")).await;
    assert!(too_many(&refused), "{refused:?}");
    add(None, Some("2001:db8::7")).await.unwrap();
    // Past the limit, the visitor still fills the cart they have.
    assert_eq!(
        add(Some(first.as_str()), Some("203.0.113.7"))
            .await
            .unwrap(),
        first
    );
    // Without the visitor's address, the storefront's own counts.
    add(None, None).await.unwrap();
    // The key has started four carts (the refusal cost it none): no more,
    // whoever the visitor.
    let refused = add(None, Some("198.51.100.9")).await;
    assert!(too_many(&refused), "{refused:?}");

    store.shutdown().await;
    h.finish().await;
}

#[tokio::test]
async fn a_product_leaves_a_category_it_was_filed_under() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let catalog = h.catalog(&acme);
    let bedding = catalog
        .create_category(
            "alice",
            timada_catalog::CreateCategory {
                name: "Bedding".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mug = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .categorize_product("alice", &mug.id, &bedding.id)
        .await
        .unwrap();
    catalog
        .uncategorize_product("alice", &mug.id, &bedding.id)
        .await
        .unwrap();
    h.finish().await;
}

#[tokio::test]
async fn a_store_shows_the_published_pages() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let pages = h.pages(&acme);
    let page = |title: &str, body: &str| timada_pages::CreatePage {
        slug: String::new(),
        title: title.into(),
        body: body.into(),
    };
    let terms = pages
        .create_page(
            "alice",
            page("Conditions de vente", "## Prix\n\nEn **euros**."),
        )
        .await
        .unwrap();
    let legal = pages
        .create_page("alice", page("Mentions légales", "Édité par Acme."))
        .await
        .unwrap();
    pages
        .create_page("alice", page("Brouillon", "Pas encore."))
        .await
        .unwrap();
    let image = timada_pages::new_page_image_id();
    pages
        .add_page_image(
            "alice",
            &legal,
            timada_pages::AddPageImage {
                image_id: image.clone(),
                picture: test_picture(800, 600),
            },
        )
        .await
        .unwrap();
    pages
        .edit_page(
            "alice",
            &legal,
            "Mentions légales",
            &format!("Édité par Acme.\n\n![Le siège]({image}.webp)"),
        )
        .await
        .unwrap();
    pages.publish_page("alice", &terms).await.unwrap();
    pages.publish_page("alice", &legal).await.unwrap();
    pages
        .set_page_seo("alice", &terms, "CGV | Acme", "")
        .await
        .unwrap();

    let db = h.local_db("acme-shop").await;
    let config = h.config(&token).media_url("https://cdn.example/media/acme");
    let store = Store::connect(config, db.clone()).await.unwrap();
    // Both are waited for: the store orders two streams written in the same
    // millisecond either way, so the page made last can be copied first.
    eventually("the published pages reach the local copy", async || {
        published_page(&db, "mentions-legales", None)
            .await
            .unwrap()
            .is_some()
            && published_page(&db, "conditions-de-vente", None)
                .await
                .unwrap()
                .is_some()
    })
    .await;

    // The draft has no page.
    assert!(
        published_page(&db, "brouillon", None)
            .await
            .unwrap()
            .is_none()
    );

    let shown = published_page(&db, "conditions-de-vente", store.media_url())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(shown.title, "Conditions de vente");
    assert!(shown.html.contains("<h2>Prix</h2>"), "{}", shown.html);
    assert!(
        shown.html.contains("<strong>euros</strong>"),
        "{}",
        shown.html
    );
    assert_eq!(shown.meta_title, "CGV | Acme");
    assert_eq!(shown.meta_description, "Prix En euros.");
    let legal_page = published_page(&db, "mentions-legales", store.media_url())
        .await
        .unwrap()
        .unwrap();
    assert!(
        legal_page.html.contains(&format!(
            r#"src="https://cdn.example/media/acme/1200/{image}.webp""#
        )),
        "{}",
        legal_page.html
    );

    // Search matches the start of a word, title matches first.
    let found = search_published_pages(&db, "edit", 5).await.unwrap();
    assert_eq!(
        found
            .iter()
            .map(|link| link.slug.as_str())
            .collect::<Vec<_>>(),
        ["mentions-legales"]
    );

    // Unpublished, moved and deleted pages follow.
    pages.unpublish_page("alice", &terms).await.unwrap();
    pages.rename_page("alice", &legal, "legal").await.unwrap();
    eventually("a moved page is found at its new slug", async || {
        published_page(&db, "legal", None).await.unwrap().is_some()
            && published_page(&db, "conditions-de-vente", None)
                .await
                .unwrap()
                .is_none()
    })
    .await;
    assert!(
        published_page(&db, "mentions-legales", None)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        published_page(&db, "conditions-de-vente", None)
            .await
            .unwrap()
            .is_none()
    );
    pages.delete_page("alice", &legal).await.unwrap();
    eventually("a deleted page leaves the copy", async || {
        published_page(&db, "legal", None).await.unwrap().is_none()
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_shows_the_announcements_whose_window_is_open() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let pages = h.pages(&acme);
    let message = |text: &str, starts_at, ends_at| timada_pages::NewAnnouncement {
        text: text.into(),
        starts_at,
        ends_at,
    };
    let promo = pages
        .add_announcement("alice", message("Code **BIENVENUE10**", None, None))
        .await
        .unwrap();
    let sale = pages
        .add_announcement(
            "alice",
            message("[Soldes](/boutique)", Some(100), Some(200)),
        )
        .await
        .unwrap();
    let hidden = pages
        .add_announcement("alice", message("Bientôt", None, None))
        .await
        .unwrap();
    pages.hide_announcement("alice", &hidden).await.unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    let live = async |now| {
        live_announcements(&db, now)
            .await
            .unwrap()
            .into_iter()
            .map(|announcement| announcement.html)
            .collect::<Vec<_>>()
    };
    eventually("the announcements reach the local copy", async || {
        !live(0).await.is_empty()
    })
    .await;
    assert_eq!(live(0).await, ["Code <strong>BIENVENUE10</strong>"]);
    assert_eq!(
        live(150).await,
        [
            "Code <strong>BIENVENUE10</strong>",
            "<a href=\"/boutique\">Soldes</a>"
        ]
    );
    assert_eq!(live(200).await.len(), 1);

    // The order, a hidden one shown again, and a removed one follow.
    pages.move_announcement("alice", &sale, 0).await.unwrap();
    pages.show_announcement("alice", &hidden).await.unwrap();
    pages.remove_announcement("alice", &promo).await.unwrap();
    eventually("the copy follows the bar's changes", async || {
        live(150).await == ["<a href=\"/boutique\">Soldes</a>", "Bientôt"]
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_knows_the_languages_it_is_read_in() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let pages = h.pages(&acme);
    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    // Never set: the shop's own language, and no other.
    assert_eq!(
        timada_storefront::published_languages(&db).await.unwrap(),
        None
    );
    pages
        .set_languages("alice", "fr", &["de".to_owned(), "en".to_owned()])
        .await
        .unwrap();
    let read = async || {
        timada_storefront::published_languages(&db)
            .await
            .unwrap()
            .map(|languages| (languages.main, languages.others))
    };
    eventually("the languages reach the local copy", async || {
        read().await == Some(("fr".to_owned(), vec!["en".to_owned(), "de".to_owned()]))
    })
    .await;
    pages.set_languages("alice", "en", &[]).await.unwrap();
    eventually("the copy follows a change of languages", async || {
        read().await == Some(("en".to_owned(), Vec::new()))
    })
    .await;

    store.shutdown().await;
}

/// A shop that takes a release on the copy it had reads what its earlier
/// library passed by: the migration that comes with a newly followed stream
/// forgets the cursor, once, and the copy starts again (#1132). A restart
/// alone goes on from the cursor and learns nothing of it; `copy_again` is
/// the same, asked for by hand.
#[tokio::test]
async fn a_copy_starts_again_when_a_release_follows_one_more_stream() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let pages = h.pages(&acme);
    let db = h.local_db("acme-shop").await;
    let countries = async || {
        timada_storefront::published_languages(&db)
            .await
            .unwrap()
            .map(|languages| languages.countries)
    };
    let copied = async |store: &Store| {
        eventually("the copy is through what was written", async || {
            let status = store.status().await;
            status.subscription == SubscriptionState::Running && status.lag_seconds == Some(0)
        })
        .await;
    };
    // As an earlier library left the copy: the languages, and nothing of
    // the countries written meanwhile on a stream it did not follow.
    let pass_by = async || {
        db.execute("UPDATE storefront_languages SET countries_json = '[]'", ())
            .await
            .unwrap();
    };

    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    pages
        .set_languages("alice", "fr", &["en-gb".to_owned()])
        .await
        .unwrap();
    eventually("the countries reach the local copy", async || {
        countries().await == Some(vec!["en-gb".to_owned()])
    })
    .await;
    store.shutdown().await;

    // Started again on the copy it had: it goes on from its cursor.
    pass_by().await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    copied(&store).await;
    assert_eq!(countries().await, Some(Vec::new()));
    store.shutdown().await;

    // The release that follows the stream: its migration was never applied
    // to this copy, and applying it forgets the cursor.
    // (With the one after it, which a list applied in order needs gone too.)
    let schema = db.store().connect().unwrap();
    schema
        .execute("DROP TABLE storefront_passed_over", ())
        .await
        .unwrap();
    db.execute(
        "DELETE FROM _evento_turso_migrations WHERE app = 'storefront'
            AND name IN ('0007_copy_again', '0008_passed_over')",
        (),
    )
    .await
    .unwrap();
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("the copy started again reads the countries", async || {
        countries().await == Some(vec!["en-gb".to_owned()])
    })
    .await;
    store.shutdown().await;

    // And by hand, on a shop that is stopped.
    pass_by().await;
    timada_storefront::copy_again(&db).await.unwrap();
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually(
        "a copy asked to start again reads the countries",
        async || countries().await == Some(vec!["en-gb".to_owned()]),
    )
    .await;
    store.shutdown().await;
}

/// What a dashboard newer than the shop might write one day on a stream the
/// shop loads whole: an event its library has no handler for.
mod later {
    #[evento::aggregate(name = "timada-pages/Languages")]
    pub enum Languages {
        LaterSaid { said: String },
    }
}

/// A shop goes on copying past an event of a kind its library does not
/// know, which a dashboard newer than the shop wrote: it passes over it,
/// says so in its status, and copies what comes after on the same stream
/// (#1131).
#[tokio::test]
async fn a_store_passes_over_an_event_it_does_not_know_and_says_so() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let pages = h.pages(&acme);
    let db = h.local_db("acme-shop").await;
    let others = async || {
        timada_storefront::published_languages(&db)
            .await
            .unwrap()
            .map(|languages| languages.others)
    };
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    pages
        .set_languages("alice", "fr", &["en".to_owned()])
        .await
        .unwrap();
    eventually("the languages reach the local copy", async || {
        others().await == Some(vec!["en".to_owned()])
    })
    .await;
    assert!(store.status().await.passed_over.is_empty());

    let mut write = evento::append(timada_pages::languages_id());
    write
        .original_version(1)
        .event(&later::LaterSaid {
            said: "more".to_owned(),
        })
        .tenant(&acme.id)
        .commit(pages.executor())
        .await
        .unwrap();
    // What the library knows, written after it on the same stream, is
    // copied all the same.
    // (Written as the newer dashboard would: this one's own commands do
    // not get past the event either.)
    let mut write = evento::append(timada_pages::languages_id());
    write
        .original_version(2)
        .event(&timada_pages::aggregator::LanguagesSet {
            main: "fr".to_owned(),
            others: vec!["de".to_owned()],
            set_by: "alice".to_owned(),
        })
        .tenant(&acme.id)
        .commit(pages.executor())
        .await
        .unwrap();
    eventually("the copy goes on past the event", async || {
        others().await == Some(vec!["de".to_owned()])
    })
    .await;
    let passed = async |store: &Store| {
        let status = store.status().await;
        assert_eq!(status.subscription, SubscriptionState::Running);
        status
            .passed_over
            .into_iter()
            .map(|passed| (passed.event, passed.count, passed.stream, passed.version))
            .collect::<Vec<_>>()
    };
    let later_said = vec![(
        "timada-pages/Languages::LaterSaid".to_owned(),
        1,
        timada_pages::languages_id(),
        2,
    )];
    assert_eq!(passed(&store).await, later_said);
    store.shutdown().await;

    // A copy started again forgets what it noted, and notes once more what
    // its library still does not know.
    timada_storefront::copy_again(&db).await.unwrap();
    assert!(
        timada_storefront::published_languages(&db)
            .await
            .unwrap()
            .is_some()
    );
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    eventually("the copy started again notes the event", async || {
        !store.status().await.passed_over.is_empty()
    })
    .await;
    assert_eq!(passed(&store).await, later_said);
    store.shutdown().await;
}

/// A shop that does not get past an event says so at once in its status,
/// and which event (#1131). The worker itself calls that running for as
/// long as it tries again.
#[tokio::test]
async fn a_store_held_at_an_event_says_so_at_once() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let pages = h.pages(&acme);
    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    assert_eq!(
        store.status().await.subscription,
        SubscriptionState::Running
    );

    // The row the languages are copied into cannot be written.
    let schema = db.store().connect().unwrap();
    schema
        .execute(
            "ALTER TABLE storefront_languages RENAME TO storefront_languages_away",
            (),
        )
        .await
        .unwrap();
    pages
        .set_languages("alice", "fr", &["en".to_owned()])
        .await
        .unwrap();
    let mut held = None;
    eventually(
        "the status says where the copy stands",
        async || match store.status().await.subscription {
            SubscriptionState::Held(at) => {
                held = Some(at);
                true
            }
            _ => false,
        },
    )
    .await;
    let held = held.unwrap();
    assert_eq!(held.event, "timada-pages/Languages::LanguagesSet");
    assert_eq!(
        (held.stream.as_str(), held.version),
        (timada_pages::languages_id().as_str(), 1)
    );
    assert!(held.attempts >= 1 && held.since > 0);
    // The store itself answers: the shop is up, on the copy it has.
    assert!(store.status().await.connected);

    // Once the event goes through, the copy goes on.
    schema
        .execute(
            "ALTER TABLE storefront_languages_away RENAME TO storefront_languages",
            (),
        )
        .await
        .unwrap();
    eventually("the copy goes on", async || {
        store.status().await.subscription == SubscriptionState::Running
            && timada_storefront::published_languages(&db)
                .await
                .unwrap()
                .is_some()
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_carries_what_a_product_and_a_category_say_in_other_languages() {
    use timada_catalog::{TranslationKind, TranslationText};
    use timada_storefront::{translated_slug, translation_of};

    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let tree = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Arbre à chat".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    let cats = catalog
        .create_category(
            "alice",
            timada_catalog::CreateCategory {
                name: "Chats".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    catalog
        .translate(
            "alice",
            TranslationKind::Product,
            &tree.id,
            "en",
            TranslationText {
                name: "Cat Tree".into(),
                description: "Three floors.".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    catalog
        .translate(
            "alice",
            TranslationKind::Category,
            &cats.id,
            "en",
            TranslationText {
                name: "Cats".into(),
                questions: vec![timada_catalog::CategoryQuestion {
                    question: "Which size?".into(),
                    answer: "Measure your cat.".into(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    let english = async |kind, id: &str| translation_of(&db, kind, id, "en").await.unwrap();
    eventually("the translations reach the local copy", async || {
        english(TranslationKind::Product, &tree.id).await.is_some()
            && english(TranslationKind::Category, &cats.id).await.is_some()
    })
    .await;
    let product = english(TranslationKind::Product, &tree.id).await.unwrap();
    assert_eq!(product.name, "Cat Tree");
    assert_eq!(product.slug, "cat-tree");
    assert_eq!(product.description, "Three floors.");
    assert_eq!(product.meta_title, "");
    let category = english(TranslationKind::Category, &cats.id).await.unwrap();
    assert_eq!(category.slug, "cats");
    assert_eq!(category.questions[0].answer, "Measure your cat.");
    // Its address there, and nothing in a language it is not worded in.
    assert_eq!(
        translated_slug(&db, TranslationKind::Product, "en", "cat-tree")
            .await
            .unwrap(),
        Some(tree.id.clone())
    );
    assert_eq!(
        translated_slug(&db, TranslationKind::Category, "en", "cat-tree")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        translation_of(&db, TranslationKind::Product, &tree.id, "de")
            .await
            .unwrap(),
        None
    );

    // A new slug moves the address; a dropped translation leaves no row.
    catalog
        .translate(
            "alice",
            TranslationKind::Product,
            &tree.id,
            "en",
            TranslationText {
                name: "Cat Tree".into(),
                slug: Some("big-cat-tree".into()),
                description: "Three floors.".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    catalog
        .drop_translation("alice", TranslationKind::Category, &cats.id, "en")
        .await
        .unwrap();
    eventually("the copy follows the translations", async || {
        english(TranslationKind::Category, &cats.id).await.is_none()
            && english(TranslationKind::Product, &tree.id)
                .await
                .is_some_and(|product| product.slug == "big-cat-tree")
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_reads_a_countrys_wording_over_its_languages() {
    use timada_catalog::{TranslationKind, TranslationText};
    use timada_storefront::{translated_slug, translation_of};

    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let pages = h.pages(&acme);
    let tree = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Arbre à chat".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    let word = async |language: &str, name: &str, description: &str| {
        catalog
            .translate(
                "alice",
                TranslationKind::Product,
                &tree.id,
                language,
                TranslationText {
                    name: name.into(),
                    description: description.into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    };
    word("en", "Cat Tree", "Three floors.").await;
    // The United Kingdom says one thing its own way; Belgium, which reads
    // the main language, another.
    word("en-gb", "", "Three storeys.").await;
    word("fr-be", "", "Trois étages, livré en Belgique.").await;

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    let read = async |language: &str| {
        translation_of(&db, TranslationKind::Product, &tree.id, language)
            .await
            .unwrap()
            .map(|said| (said.name, said.slug, said.description))
    };
    let said = |name: &str, slug: &str, description: &str| {
        Some((name.to_owned(), slug.to_owned(), description.to_owned()))
    };
    // What a country says over what its language says, in one row; a
    // country of the main language has only its own, and the product's
    // own address.
    eventually("the countries' wordings reach the local copy", async || {
        read("en-gb").await == said("Cat Tree", "cat-tree", "Three storeys.")
            && read("fr-be").await == said("", "", "Trois étages, livré en Belgique.")
    })
    .await;
    assert_eq!(read("en-us").await, None);
    assert_eq!(
        translated_slug(&db, TranslationKind::Product, "en-gb", "cat-tree")
            .await
            .unwrap(),
        Some(tree.id.clone())
    );

    // Read in a country that says nothing of its own, the shop shows what
    // the language says there from the first day.
    pages
        .set_languages(
            "alice",
            "fr",
            &["en-us".to_owned(), "en-gb".to_owned(), "fr-be".to_owned()],
        )
        .await
        .unwrap();
    eventually(
        "a country reads its language from its first day",
        async || read("en-us").await == said("Cat Tree", "cat-tree", "Three floors."),
    )
    .await;
    let languages = timada_storefront::published_languages(&db)
        .await
        .unwrap()
        .unwrap();
    assert!(languages.others.is_empty());
    assert_eq!(languages.countries, ["en-gb", "en-us", "fr-be"]);
    assert_eq!(
        read("en-gb").await,
        said("Cat Tree", "cat-tree", "Three storeys.")
    );

    // What the language says next, its countries say too, each keeping
    // its own; and one may name the product its own way.
    word("en", "Cat Tower", "Three floors of sisal.").await;
    word("en-us", "Cat Condo", "").await;
    eventually("the countries follow their language", async || {
        read("en-gb").await == said("Cat Tower", "cat-tree", "Three storeys.")
            && read("en-us").await == said("Cat Condo", "cat-tree", "Three floors of sisal.")
    })
    .await;

    // Without the language's wording, a country keeps what it said, at
    // the product's own address; one that said nothing reads the main
    // language again.
    catalog
        .drop_translation("alice", TranslationKind::Product, &tree.id, "en")
        .await
        .unwrap();
    catalog
        .drop_translation("alice", TranslationKind::Product, &tree.id, "en-us")
        .await
        .unwrap();
    // The whole of it at once: an event still being copied may have read
    // the countries' rows ahead of the language's own.
    eventually("the countries follow a dropped translation", async || {
        read("en").await.is_none()
            && read("en-gb").await == said("", "", "Three storeys.")
            && read("en-us").await.is_none()
    })
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_store_carries_what_a_page_and_an_article_say_in_other_languages() {
    use timada_pages::{TextKind, TextTranslation};
    use timada_storefront::{text_translation_of, translated_article_slug};

    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let pages = h.pages(&acme);
    let terms = pages
        .create_page(
            "alice",
            timada_pages::CreatePage {
                slug: "conditions".into(),
                title: "Conditions de vente".into(),
                body: "Les ventes sont fermes.".into(),
            },
        )
        .await
        .unwrap();
    let guide = pages
        .create_article(
            "alice",
            timada_pages::CreateArticle {
                slug: String::new(),
                title: "Choisir sa taille".into(),
                summary: String::new(),
                body: "Du S au XL.".into(),
            },
        )
        .await
        .unwrap();
    pages
        .translate_text(
            "alice",
            TextKind::Page,
            &terms,
            "en",
            TextTranslation {
                title: "Terms of sale".into(),
                body: "Sales are final.".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    pages
        .translate_text(
            "alice",
            TextKind::Article,
            &guide,
            "en",
            TextTranslation {
                title: "Choosing a size".into(),
                summary: "In two minutes.".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    let english = async |kind, id: &str| text_translation_of(&db, kind, id, "en").await.unwrap();
    eventually("the translations reach the local copy", async || {
        english(TextKind::Page, &terms).await.is_some()
            && english(TextKind::Article, &guide).await.is_some()
    })
    .await;
    let page = english(TextKind::Page, &terms).await.unwrap();
    assert_eq!(page.title, "Terms of sale");
    assert_eq!(page.body, "Sales are final.");
    assert_eq!(page.slug, "");
    let article = english(TextKind::Article, &guide).await.unwrap();
    assert_eq!(article.slug, "choosing-a-size");
    assert_eq!(article.summary, "In two minutes.");
    assert_eq!(article.body, "");
    assert_eq!(
        translated_article_slug(&db, "en", "choosing-a-size")
            .await
            .unwrap(),
        Some(guide.clone())
    );
    // A page holds no slug, whatever is asked.
    assert_eq!(translated_article_slug(&db, "en", "").await.unwrap(), None);

    pages
        .drop_text_translation("alice", TextKind::Page, &terms, "en")
        .await
        .unwrap();
    eventually("a dropped translation leaves the copy", async || {
        english(TextKind::Page, &terms).await.is_none()
    })
    .await;

    store.shutdown().await;
}

/// A search read in another language matches what the merchant worded in
/// it: the copy indexes a translation as it does a product (#646).
#[tokio::test]
async fn a_search_in_another_language_finds_what_is_worded_in_it() {
    use timada_catalog::{TranslationKind, TranslationText};
    use timada_pages::{TextKind, TextTranslation};
    use timada_storefront::search_published_pages_in;

    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let pages = h.pages(&acme);
    let tree = stock(&catalog, "Arbre à chat", 4900, &[]).await;
    stock(&catalog, "Griffoir", 1900, &[]).await;
    catalog
        .translate(
            "alice",
            TranslationKind::Product,
            &tree,
            "en",
            TranslationText {
                name: "Cat Tree".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let delivery = pages
        .create_page(
            "alice",
            timada_pages::CreatePage {
                slug: "livraison".into(),
                title: "Livraison".into(),
                body: "Sous 48 h.".into(),
            },
        )
        .await
        .unwrap();
    pages.publish_page("alice", &delivery).await.unwrap();
    pages
        .translate_text(
            "alice",
            TextKind::Page,
            &delivery,
            "en",
            TextTranslation {
                title: "Shipping".into(),
                body: "Within two days.".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    let names = async |query: ProductQuery| -> Vec<String> {
        published_products(&db, &query)
            .await
            .unwrap()
            .items
            .into_iter()
            .map(|product| product.name)
            .collect()
    };
    let english = |q: &str| ProductQuery::default().search(q).read_in("en");
    eventually("the English words reach the index", async || {
        names(english("cat tree")).await == ["Arbre à chat"]
    })
    .await;
    // Worded in English, it is no longer found there by its French name;
    // the product that is not worded still is, and French is as before.
    assert!(names(english("arbre")).await.is_empty());
    assert_eq!(names(english("griff")).await, ["Griffoir"]);
    assert_eq!(
        names(ProductQuery::default().search("arbre")).await,
        ["Arbre à chat"]
    );
    assert!(
        names(ProductQuery::default().search("cat tree"))
            .await
            .is_empty()
    );

    // A page is found by, and listed under, its English title and text.
    let found = async |language: Option<&str>, q: &str| -> Vec<String> {
        search_published_pages_in(&db, language, q, 5)
            .await
            .unwrap()
            .into_iter()
            .map(|page| page.title)
            .collect()
    };
    eventually("the page's English words reach the copy", async || {
        found(Some("en"), "shipp").await == ["Shipping"]
    })
    .await;
    assert_eq!(found(Some("en"), "within").await, ["Shipping"]);
    assert!(found(Some("en"), "livrais").await.is_empty());
    assert_eq!(found(None, "livrais").await, ["Livraison"]);
    assert!(found(None, "shipp").await.is_empty());

    store.shutdown().await;
}

/// A translation's address that moved answers from where it went, in its
/// language (#647).
#[tokio::test]
async fn an_old_address_of_a_translation_leads_to_where_it_went() {
    use timada_catalog::{TranslationKind, TranslationText};
    use timada_pages::{TextKind, TextTranslation};
    use timada_storefront::{
        moved_article_slug_in, moved_category_slug_in, moved_product_slug_in, translation_of,
    };

    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let pages = h.pages(&acme);
    let cats = catalog
        .create_category(
            "alice",
            timada_catalog::CreateCategory {
                name: "Chats".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let tree = stock(&catalog, "Arbre à chat", 4900, &[&cats.id]).await;
    let guide = pages
        .create_article(
            "alice",
            timada_pages::CreateArticle {
                slug: String::new(),
                title: "Choisir sa taille".into(),
                summary: String::new(),
                body: "Du S au XL.".into(),
            },
        )
        .await
        .unwrap();
    pages.publish_article("alice", &guide).await.unwrap();

    let word = async |kind, id: &str, name: &str, slug: &str| {
        catalog
            .translate(
                "alice",
                kind,
                id,
                "en",
                TranslationText {
                    name: name.into(),
                    slug: Some(slug.into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    };
    let title = async |slug: &str| {
        pages
            .translate_text(
                "alice",
                TextKind::Article,
                &guide,
                "en",
                TextTranslation {
                    title: "Choosing a size".into(),
                    slug: Some(slug.into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    };
    word(TranslationKind::Product, &tree, "Cat Tree", "cat-tree").await;
    word(TranslationKind::Category, &cats.id, "Cats", "cats").await;
    title("choosing-a-size").await;
    // Each moves to another address in English.
    word(TranslationKind::Product, &tree, "Cat Tree", "big-cat-tree").await;
    word(TranslationKind::Category, &cats.id, "Cats", "felines").await;
    title("size-guide").await;

    let db = h.local_db("acme-shop").await;
    let store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    let product = async |slug: &str| moved_product_slug_in(&db, "en", slug).await.unwrap();
    eventually("the old addresses lead to the new ones", async || {
        product("cat-tree").await == Some(MovedProduct::Product("big-cat-tree".into()))
            && moved_category_slug_in(&db, "en", "cats")
                .await
                .unwrap()
                .as_deref()
                == Some("felines")
            && moved_article_slug_in(&db, "en", "choosing-a-size")
                .await
                .unwrap()
                .as_deref()
                == Some("size-guide")
    })
    .await;
    // In English alone: the main language and the others never went by it.
    assert_eq!(moved_product_slug(&db, "cat-tree").await.unwrap(), None);
    assert_eq!(
        moved_product_slug_in(&db, "de", "cat-tree").await.unwrap(),
        None
    );
    // Where it is now is no old address.
    assert_eq!(product("big-cat-tree").await, None);

    // A slug left in the main language leads to the English address too.
    catalog
        .rename_product("alice", &tree, "Grand arbre")
        .await
        .unwrap();
    eventually(
        "the main slug it left leads to its English address",
        async || {
            product("arbre-a-chat").await == Some(MovedProduct::Product("big-cat-tree".into()))
        },
    )
    .await;

    // A dropped translation: every address it had leads to the main slug.
    catalog
        .drop_translation("alice", TranslationKind::Product, &tree, "en")
        .await
        .unwrap();
    eventually(
        "a dropped translation's addresses lead to the main slug",
        async || {
            translation_of(&db, TranslationKind::Product, &tree, "en")
                .await
                .unwrap()
                .is_none()
                && product("big-cat-tree").await
                    == Some(MovedProduct::Product("grand-arbre".into()))
                && product("cat-tree").await == Some(MovedProduct::Product("grand-arbre".into()))
        },
    )
    .await;

    // Archived, it leads to its category, at the category's English address.
    catalog.archive_product("alice", &tree).await.unwrap();
    eventually(
        "an archived product leads to its category in English",
        async || product("big-cat-tree").await == Some(MovedProduct::Category("felines".into())),
    )
    .await;

    store.shutdown().await;
}

#[tokio::test]
async fn a_product_shows_its_own_delivery_time_else_the_shops_default() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h.key(&acme).await;
    let catalog = h.catalog(&acme);
    let mut ids = Vec::new();
    for name in ["Blue Mug", "Floor Lamp"] {
        let product = catalog
            .create_product(
                "alice",
                CreateProduct {
                    name: name.into(),
                    slug: None,
                },
            )
            .await
            .unwrap();
        catalog
            .price_product("alice", &product.id, 1250, "EUR")
            .await
            .unwrap();
        catalog.publish_product("alice", &product.id).await.unwrap();
        ids.push(product.id);
    }
    let days = |min, max| timada_catalog::DeliveryDays::new(min, max).unwrap();
    catalog
        .set_product_delivery_days("alice", &ids[1], Some(days(8, 15)))
        .await
        .unwrap();

    let db = h.local_db("acme-shop").await;
    let _store = Store::connect(h.config(&token), db.clone()).await.unwrap();
    let shown = async |slug: &str| {
        published_product_by_slug(&db, slug)
            .await
            .unwrap()
            .and_then(|product| product.delivery_days)
    };
    eventually("the lamp's own time reaches the copy", async || {
        shown("floor-lamp").await == Some(days(8, 15))
    })
    .await;
    assert_eq!(shown("blue-mug").await, None);

    // The default fills the products giving none, set before or after it.
    catalog
        .set_default_delivery_days("alice", Some(days(2, 4)))
        .await
        .unwrap();
    eventually("the default reaches the mug", async || {
        shown("blue-mug").await == Some(days(2, 4))
    })
    .await;
    assert_eq!(shown("floor-lamp").await, Some(days(8, 15)));

    // Clearing the lamp's own time falls back to the default.
    catalog
        .set_product_delivery_days("alice", &ids[1], None)
        .await
        .unwrap();
    eventually("the lamp falls back to the default", async || {
        shown("floor-lamp").await == Some(days(2, 4))
    })
    .await;

    // No default: nothing is shown.
    catalog
        .set_default_delivery_days("alice", None)
        .await
        .unwrap();
    eventually("the default leaves", async || {
        shown("blue-mug").await.is_none() && shown("floor-lamp").await.is_none()
    })
    .await;
}

/// An address nothing listens on: a port bound and released at once.
async fn free_addr() -> SocketAddr {
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);
    addr
}

/// A proxy answering for a dashboard that is not there: `status` with a
/// page of its own, whatever is asked; or, with a JSON `body`, a dashboard
/// refusing in its own words.
async fn gateway_endpoint(status: StatusCode, body: Value) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let body = body.clone();
            tokio::spawn(async move {
                let _ = read_request(&mut socket).await;
                match body {
                    Value::String(html) => {
                        use tokio::io::AsyncWriteExt;
                        let answer = format!(
                            "HTTP/1.1 {} {}\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{html}",
                            status.as_u16(),
                            status.canonical_reason().unwrap_or(""),
                            html.len()
                        );
                        socket.write_all(answer.as_bytes()).await.unwrap();
                        socket.shutdown().await.ok();
                    }
                    json => respond(socket, status, &json).await,
                }
            });
        }
    });
    url
}

#[tokio::test]
async fn a_shop_started_while_the_store_is_away_opens_and_catches_up_later() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h
        .key_with(&acme, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;
    let catalog = h.catalog(&acme);
    let mug = catalog
        .create_product(
            "alice",
            CreateProduct {
                name: "Blue Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product("alice", &mug.id, 1250, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &mug.id).await.unwrap();

    // Nothing answers at the store's address: the shop opens all the same,
    // on the catalog it has (none yet), and says so.
    let away = free_addr().await;
    let db = h.local_db("patient").await;
    let config = StoreConfig::new(away, &token).request_timeout(Duration::from_secs(2));
    let store = Store::connect(config, db.clone())
        .await
        .expect("a store that is away is no reason not to open the shop");
    let status = store.status().await;
    assert!(!status.connected);
    assert!(
        matches!(status.subscription, SubscriptionState::Connecting { .. }),
        "{:?}",
        status.subscription
    );
    assert_eq!(status.products, 0);
    assert!(published(&db).await.is_empty());

    // What needs the store says it is away, not that the shop failed.
    let err = store.payment_setup().await.unwrap_err();
    assert!(is_unavailable(&err), "{err:#}");
    assert!(err.downcast_ref::<StoreUnavailable>().is_some());

    // The store comes up at that address: the shop reaches it after its
    // delay and follows the catalog from the start.
    let config = StoreApiConfig {
        listen: away,
        public_addr: None,
        tls_cert: None,
        tls_key: None,
    };
    let server = store_api::serve(
        Some(&config),
        h.platform.0.clone(),
        h.local.clone(),
        h.connections.clone(),
    )
    .await
    .unwrap()
    .unwrap();
    eventually("the shop connects and the product arrives", async || {
        published(&db).await == vec!["Blue Mug".to_owned()]
    })
    .await;
    let status = store.status().await;
    assert!(status.connected);
    assert_eq!(status.subscription, SubscriptionState::Running);
    if let Err(err) = store.payment_setup().await {
        panic!("the store answers now: {err:#}");
    }

    store.shutdown().await;
    server.shutdown().await;
    h.finish().await;
}

#[tokio::test]
async fn a_dashboard_that_is_away_is_told_as_unavailable_not_as_a_failure() {
    let h = harness(None).await;
    let acme = h.create("acme").await;
    let (token, _) = h
        .key_with(&acme, &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT])
        .await;

    // Nothing answers at the dashboard's address.
    let dead = format!("http://{}", free_addr().await);
    let db = h.local_db("orphan").await;
    let store = Store::connect(h.config(&token).api_url(&dead), db.clone())
        .await
        .unwrap();
    assert!(
        store.status().await.connected,
        "the store API itself is fine"
    );
    for (what, err) in [
        ("the cart", store.cart("c1", None).await.err()),
        (
            "adding to it",
            store.add_to_cart(None, "p1", None, 1, None).await.err(),
        ),
        ("the shopper", store.shopper("tk").await.err()),
        ("an order", store.order("o1").await.err()),
    ] {
        let err = err.unwrap_or_else(|| panic!("{what} must fail with the dashboard away"));
        assert!(is_unavailable(&err), "{what}: {err:#}");
    }

    // A proxy answering for it with a page of its own is the same thing.
    let proxy = gateway_endpoint(
        StatusCode::SERVICE_UNAVAILABLE,
        Value::String("<html>503 Service Unavailable: no available server</html>".into()),
    )
    .await;
    let behind_proxy = Store::connect(
        h.config(&token).api_url(&proxy),
        h.local_db("proxied").await,
    )
    .await
    .unwrap();
    let err = behind_proxy.cart("c1", None).await.unwrap_err();
    assert!(is_unavailable(&err), "{err:#}");
    let err = behind_proxy.shopper("tk").await.unwrap_err();
    assert!(is_unavailable(&err), "{err:#}");

    // Whereas a 503 the dashboard wrote is a refusal, carried to the shopper.
    let paused = gateway_endpoint(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": timada_core::WRITES_PAUSED }),
    )
    .await;
    let paused_shop = Store::connect(
        h.config(&token).api_url(&paused),
        h.local_db("paused").await,
    )
    .await
    .unwrap();
    let refused = paused_shop
        .add_to_cart(None, "p1", None, 1, None)
        .await
        .expect("a refusal is not a failure")
        .unwrap_err();
    assert_eq!(refused.code(), Some(timada_core::WRITES_PAUSED));

    // And so is one write the dashboard did not take, with a code of its own.
    let not_taken = gateway_endpoint(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": timada_core::WRITE_NOT_TAKEN }),
    )
    .await;
    let not_taken_shop = Store::connect(
        h.config(&token).api_url(&not_taken),
        h.local_db("not-taken").await,
    )
    .await
    .unwrap();
    let refused = not_taken_shop
        .add_to_cart(None, "p1", None, 1, None)
        .await
        .expect("a refusal is not a failure")
        .unwrap_err();
    assert_eq!(refused.code(), Some(timada_core::WRITE_NOT_TAKEN));

    // The store API going away is told the same way, once the request has
    // waited its time.
    let away = free_addr().await;
    let config = StoreApiConfig {
        listen: away,
        public_addr: None,
        tls_cert: None,
        tls_key: None,
    };
    let server = store_api::serve(
        Some(&config),
        h.platform.0.clone(),
        h.local.clone(),
        h.connections.clone(),
    )
    .await
    .unwrap()
    .unwrap();
    let on_own_server = Store::connect(
        StoreConfig::new(away, &token).request_timeout(Duration::from_millis(500)),
        h.local_db("abandoned").await,
    )
    .await
    .unwrap();
    assert!(on_own_server.payment_setup().await.is_ok());
    server.shutdown().await;
    eventually("the store reports the lost connection", async || {
        !on_own_server.status().await.connected
    })
    .await;
    let err = on_own_server.payment_setup().await.unwrap_err();
    assert!(is_unavailable(&err), "{err:#}");

    on_own_server.shutdown().await;
    paused_shop.shutdown().await;
    behind_proxy.shutdown().await;
    store.shutdown().await;
    h.finish().await;
}

/// A picture as the host records one: an upload of `width` × `height`,
/// with its two renditions within their sides.
fn test_picture(width: u32, height: u32) -> Picture {
    let rendition = |rendition: Rendition| {
        let side = rendition.max_side();
        let (w, h) = if width <= side && height <= side {
            (width, height)
        } else if width >= height {
            (
                side,
                (u64::from(side) * u64::from(height) / u64::from(width)) as u32,
            )
        } else {
            (
                (u64::from(side) * u64::from(width) / u64::from(height)) as u32,
                side,
            )
        };
        RenditionFile {
            width: w,
            height: h,
            size: u64::from(w) * u64::from(h) / 8 + 1,
            sha256: [side as u8; 32],
        }
    };
    Picture {
        width,
        height,
        listing: rendition(Rendition::Listing),
        page: rendition(Rendition::Page),
    }
}
