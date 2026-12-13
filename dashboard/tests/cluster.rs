//! The consensus node on three nodes in one process: a tenant's write lands
//! on every node in that tenant's streams only, a node that missed writes
//! catches up on its own, a node away longer than its peers wait for it is
//! told so and copies the store back at its next start, a node at its write
//! backlog refuses writes, the nodes up know who they are, a key cut off
//! through one node loses its store connections on another, a cluster begins
//! again from one node's store copied while it served, and a node
//! alone still serves the reads that need no quorum: a storefront's key and
//! catalog, a shopper's answered request to pay and their order.
//!
//! The dashboard is a binary crate, so the runtime is reached through the
//! binary's own test harness (`#[path]` includes of the modules under test),
//! which drags in items this test never calls.
#![allow(dead_code)]

#[path = "../src/db.rs"]
mod db;
#[path = "../src/mailroom/schema.rs"]
mod mailroom;
#[path = "../src/media/schema.rs"]
mod media;
#[path = "common/ports.rs"]
mod ports;
#[path = "../src/read_only_store.rs"]
mod read_only_store;
#[path = "../src/store_api.rs"]
mod store_api;
#[path = "../src/store_carts.rs"]
mod store_carts;
#[path = "../src/store_copy.rs"]
mod store_copy;

// The kernel's modules, named here so the included ones reach them as
// `crate::…`, as they do in the binary.
use timada_dashboard_kernel::{cluster, config};

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use evento::metadata::Event;
use evento::remote::{Client, ServerHandle};
use evento::subscription::{Context, SubscriptionBuilder};
use timada_catalog::{CreateProduct, ProductState};
use timada_tenancy::aggregator::{Created, Renamed};
use timada_tenancy::{
    Command, CreateApiKey, CreateTenant, SCOPE_STORE_CHECKOUT, SCOPE_STORE_READ,
    read_model_subscription,
};

use cluster::{Cluster, Executor, NodeId};
use config::{ClusterConfig, StoreApiConfig};
use store_api::StoreConnections;

struct Node {
    cluster: Arc<Cluster>,
    store: Executor,
    /// The same store, read from this node's file.
    local: cluster::LocalReads,
    /// The read models in the store's database.
    db: db::Db,
    dir: PathBuf,
    /// The tenant catalog's worker; dropping the handle would stop it.
    catalog: evento::subscription::Subscription,
}

/// The `[cluster]` knobs a test runs the nodes with.
#[derive(Clone, Copy)]
struct Tuning {
    /// `absent_after_secs`; 0 never gives a node up.
    absent_after_secs: u64,
    /// `write_backlog`.
    write_backlog: usize,
    /// `founders`: how many of the peers found the cluster; `None`, all.
    founders: Option<u64>,
    /// Whether the nodes talk over mutual TLS, each with the certificate in
    /// its `tls` directory ([`Authority::issue_to`]); in clear otherwise.
    tls: bool,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            absent_after_secs: 0,
            write_backlog: 100_000,
            founders: None,
            tls: false,
        }
    }
}

/// The authority a test cluster's certificates are issued by.
struct Authority {
    params: rcgen::CertificateParams,
    key: rcgen::KeyPair,
    pem: String,
}

impl Authority {
    fn new() -> Self {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let pem = params.self_signed(&key).unwrap().pem();
        Self { params, key, pem }
    }

    /// Writes a certificate for `name` (a host, or an address) where node
    /// `id` reads its own, in place of what was there.
    fn issue_to(&self, root: &Path, id: u64, name: &str) {
        let files = tls_files(root, id);
        std::fs::create_dir_all(files.cert.parent().unwrap()).unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap();
        let issuer = rcgen::Issuer::from_params(&self.params, &self.key);
        let cert = params.signed_by(&key, &issuer).unwrap();
        std::fs::write(&files.ca, &self.pem).unwrap();
        std::fs::write(&files.key, key.serialize_pem()).unwrap();
        std::fs::write(&files.cert, cert.pem()).unwrap();
    }
}

/// Where node `id` keeps its certificate, as `[cluster.tls]` names it.
fn tls_files(root: &Path, id: u64) -> evento::cluster::TlsSettings {
    let dir = root.join(format!("node{id}")).join("tls");
    evento::cluster::TlsSettings {
        ca: dir.join("ca.crt"),
        cert: dir.join("tls.crt"),
        key: dir.join("tls.key"),
    }
}

impl Node {
    fn store_path(root: &Path, id: u64) -> PathBuf {
        root.join(format!("node{id}")).join("timada.db")
    }

    /// Opens node `id` over its own files; a fresh node migrates them first.
    async fn start(root: &Path, id: u64, peers: &[SocketAddr], tuning: Tuning) -> Self {
        Self::start_in(root, id, peers, tuning, None, &[], false).await
    }

    /// [`start`](Self::start) for a node serving `work_group`, and doing the
    /// work of the work groups of `also_works_for` too, and with `ungrouped` the
    /// work on what was written without one.
    async fn start_in(
        root: &Path,
        id: u64,
        peers: &[SocketAddr],
        tuning: Tuning,
        work_group: Option<&str>,
        also_works_for: &[&str],
        ungrouped: bool,
    ) -> Self {
        let dir = root.join(format!("node{id}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = Self::store_path(root, id);
        let store = db::migrate_store(&path).await.unwrap();
        let store_db = db::Db::from(store.clone());
        let config = ClusterConfig {
            node_id: id,
            peers: peers.iter().copied().map(Into::into).collect(),
            founders: tuning.founders,
            listen: None,
            web_peers: Vec::new(),
            web_listen: None,
            tls: tuning.tls.then(|| tls_files(root, id)),
            absent_after_secs: tuning.absent_after_secs,
            write_backlog: tuning.write_backlog,
        };
        // As `serve` does: the certificate read once, and given to the node.
        let tls = cluster::node_tls(Some(&config)).unwrap();
        let (cluster, store, local) = cluster::open(
            Some(&config),
            tls,
            work_group,
            &also_works_for
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
            ungrouped,
            &path,
            store,
            &db::SCHEMA,
        )
        .await
        .unwrap();
        // The platform's catalog of tenants, in this node's read models.
        let catalog = read_model_subscription::<Executor>(store_db.clone())
            .start(&store)
            .await
            .unwrap();
        Self {
            cluster,
            store,
            local,
            db: store_db,
            dir,
            catalog,
        }
    }

    /// Stops the node and closes its files.
    async fn stop(self) {
        self.catalog.stop();
        self.catalog.stopped().await;
        self.cluster.shutdown().await;
    }

    fn catalog(&self, tenant: &timada_tenancy::TenantState) -> timada_catalog::Command<Executor> {
        timada_catalog::Command::new(self.store.clone(), &tenant.id)
    }
}

/// Three addresses for the nodes of a test to talk on.
async fn free_addrs() -> Vec<SocketAddr> {
    ports::free_addrs(3)
}

/// One number out of a node's store file: Turso keeps one database per path
/// in a process, so this reads what the node (running or stopped) has.
async fn count_in(path: &Path, sql: &str, params: impl evento::turso::turso::IntoParams) -> i64 {
    let db = evento::turso::turso::Builder::new_local(path.to_str().unwrap())
        .build()
        .await
        .unwrap();
    let conn = db.connect().unwrap();
    let mut rows = conn.query(sql, params).await.unwrap();
    rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap()
}

/// Events of `tenant` (every tenant with `None`) in a node's store file.
async fn events_in(path: &Path, tenant: Option<&str>) -> i64 {
    if !path.exists() {
        return 0;
    }
    match tenant {
        Some(tenant) => {
            count_in(
                path,
                "SELECT COUNT(*) FROM event WHERE tenant = ?1",
                (tenant,),
            )
            .await
        }
        None => count_in(path, "SELECT COUNT(*) FROM event", ()).await,
    }
}

/// Consensus commands the journal still holds (not compacted).
async fn commands_in(path: &Path) -> i64 {
    count_in(path, "SELECT COUNT(*) FROM cluster_commands", ()).await
}

async fn await_events(path: &Path, tenant: Option<&str>, expected: i64, what: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while events_in(path, tenant).await < expected {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!("{what}: {} events, expected {expected}", 0);
    });
}

async fn await_compacted(paths: &[PathBuf], what: &str) {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let mut done = true;
            for path in paths {
                done &= commands_in(path).await == 0;
            }
            if done {
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: the nodes never tidied the writes up"));
}

/// Starts the three nodes together: each waits for a quorum of the others.
async fn start_all(root: &Path, addrs: &[SocketAddr], tuning: Tuning) -> [Node; 3] {
    let (a, b, c) = tokio::join!(
        Node::start(root, 0, addrs, tuning),
        Node::start(root, 1, addrs, tuning),
        Node::start(root, 2, addrs, tuning),
    );
    [a, b, c]
}

/// Creates a tenant through node 0 and waits for every node's catalog to
/// list it.
async fn create_everywhere(nodes: &[Node; 3], name: &str) -> timada_tenancy::TenantState {
    let tenant = Command(nodes[0].store.clone())
        .create_tenant(CreateTenant {
            name: name.into(),
            owner_user_id: "alice".into(),
        })
        .await
        .unwrap();
    for node in nodes {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if timada_tenancy::active_tenant_ids(&node.db)
                    .await
                    .unwrap()
                    .contains(&tenant.id)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("node {} never listed {name}", node.dir.display()));
    }
    tenant
}

fn temp_root(test: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("timada-cluster-{test}-{}", ulid::Ulid::generate()));
    std::fs::create_dir_all(&root).unwrap();
    root
}

async fn create_product(
    node: &Node,
    tenant: &timada_tenancy::TenantState,
    name: &str,
) -> ProductState {
    node.catalog(tenant)
        .create_product(
            "alice",
            CreateProduct {
                name: name.into(),
                slug: None,
            },
        )
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tenants_write_lands_on_every_node_in_its_own_streams() {
    let root = temp_root("streams");
    let addrs = free_addrs().await;
    let nodes = start_all(&root, &addrs, Tuning::default()).await;
    let acme = create_everywhere(&nodes, "acme").await;
    let zeta = create_everywhere(&nodes, "zeta").await;

    // The same product id in two tenants is two products.
    let mug = create_product(&nodes[0], &acme, "Mug").await;
    let zeta_cmd = nodes[1].catalog(&zeta);
    assert!(
        zeta_cmd.load_product(&mug.id).await.unwrap().is_none(),
        "zeta sees nothing of acme's product"
    );
    let mug_events = events_in(&Node::store_path(&root, 0), Some(&acme.id)).await;
    assert!(
        mug_events >= 2,
        "the slug claim and the creation: {mug_events}"
    );
    for id in 0..3 {
        await_events(
            &Node::store_path(&root, id),
            Some(&acme.id),
            mug_events,
            "acme's events reach every node",
        )
        .await;
        assert_eq!(
            events_in(&Node::store_path(&root, id), Some(&zeta.id)).await,
            0
        );
    }
    // Loaded in acme on another node: the same product.
    let seen = nodes[2].catalog(&acme).load_product(&mug.id).await.unwrap();
    assert_eq!(seen.map(|p| p.name), Some("Mug".to_owned()));

    for node in nodes {
        node.stop().await;
    }
}

/// The nodes talk over mutual TLS with the certificates the configuration
/// names (#726). A node whose certificate names no node is refused, and its
/// peers say so instead of taking it for away; once its files are replaced,
/// it is let in and catches up, nothing restarted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_nodes_let_each_other_in_by_their_certificates() {
    let root = temp_root("tls");
    let addrs = free_addrs().await;
    let authority = Authority::new();
    authority.issue_to(&root, 0, "127.0.0.1");
    authority.issue_to(&root, 1, "127.0.0.1");
    authority.issue_to(&root, 2, "stranger.example");
    let tuning = Tuning {
        tls: true,
        ..Tuning::default()
    };
    // Nodes 0 and 1 are the majority. Node 2 runs bare: a read model of its
    // own could not start before a majority hears it.
    let (n0, n1, n2) = tokio::join!(
        Node::start(&root, 0, &addrs, tuning),
        Node::start(&root, 1, &addrs, tuning),
        bare_node(&root, 2, &addrs),
    );
    Command(n0.store.clone())
        .create_tenant(CreateTenant {
            name: "acme".into(),
            owner_user_id: "alice".into(),
        })
        .await
        .unwrap();
    let written = events_in(&Node::store_path(&root, 0), None).await;
    eventually("node 0 says node 2's certificate is refused", async || {
        n0.cluster
            .health()
            .peers
            .iter()
            .any(|peer| peer.id == NodeId(2) && peer.refused.is_some())
    })
    .await;
    assert!(events_in(&Node::store_path(&root, 2), None).await < written);

    // Node 2's files replaced: it is let in, and catches up.
    authority.issue_to(&root, 2, "127.0.0.1");
    await_events(
        &Node::store_path(&root, 2),
        None,
        written,
        "node 2, let in, catches up",
    )
    .await;
    eventually("node 0 no longer says node 2 is refused", async || {
        n0.cluster
            .health()
            .peers
            .iter()
            .any(|peer| peer.id == NodeId(2) && peer.refused.is_none())
    })
    .await;

    for node in [n0, n1] {
        node.stop().await;
    }
    n2.shutdown().await;
}

/// Node `id` of `peers` over mutual TLS with its certificate, and nothing
/// else: no read model behind it.
async fn bare_node(root: &Path, id: u64, peers: &[SocketAddr]) -> Arc<Cluster> {
    let path = Node::store_path(root, id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let store = db::migrate_store(&path).await.unwrap();
    let config = ClusterConfig {
        node_id: id,
        peers: peers.iter().copied().map(Into::into).collect(),
        founders: None,
        listen: None,
        web_peers: Vec::new(),
        web_listen: None,
        tls: Some(tls_files(root, id)),
        absent_after_secs: 0,
        write_backlog: 100_000,
    };
    let tls = cluster::node_tls(Some(&config)).unwrap();
    let (cluster, _, _) = cluster::open(
        Some(&config),
        tls,
        None,
        &[],
        false,
        &path,
        store,
        &db::SCHEMA,
    )
    .await
    .unwrap();
    cluster
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_that_missed_writes_catches_up_when_it_returns() {
    let root = temp_root("catch-up");
    let addrs = free_addrs().await;
    let nodes = start_all(&root, &addrs, Tuning::default()).await;
    let acme = create_everywhere(&nodes, "acme").await;
    let [n0, n1, n2] = nodes;
    // Node 2 is down while the writes go through.
    n2.stop().await;
    let before = events_in(&Node::store_path(&root, 2), None).await;
    create_product(&n0, &acme, "Mug").await;
    create_product(&n1, &acme, "Plate").await;
    let on_0 = events_in(&Node::store_path(&root, 0), None).await;
    assert!(on_0 > before);

    // Node 2 comes back and gets what it missed, without anything asking.
    let n2 = Node::start(&root, 2, &addrs, Tuning::default()).await;
    await_events(
        &Node::store_path(&root, 2),
        None,
        on_0,
        "node 2 catches up on its own",
    )
    .await;
    for node in [n0, n1, n2] {
        node.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_away_too_long_copies_the_store_back_at_its_next_start() {
    let root = temp_root("rejoin");
    let addrs = free_addrs().await;
    let tuning = Tuning {
        absent_after_secs: 2,
        ..Tuning::default()
    };
    let nodes = start_all(&root, &addrs, tuning).await;
    let acme = create_everywhere(&nodes, "acme").await;
    let [n0, n1, n2] = nodes;
    // Node 2 goes down; the others write past its absence and tidy up.
    n2.stop().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    for i in 0..5 {
        create_product(&n0, &acme, &format!("Thing {i}")).await;
    }
    await_compacted(
        &[Node::store_path(&root, 0), Node::store_path(&root, 1)],
        "the two nodes tidy up without node 2",
    )
    .await;
    let on_0 = events_in(&Node::store_path(&root, 0), None).await;

    // Back with its old file: told to rejoin, it marks the store for a copy.
    let n2 = Node::start(&root, 2, &addrs, tuning).await;
    let marker = cluster::rejoin_mark(&Node::store_path(&root, 2));
    tokio::time::timeout(Duration::from_secs(30), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("node 2 is told to rejoin and marks its store");
    assert!(n2.cluster.health().rejoin_required);
    n2.stop().await;

    // The next start copies the store from a peer and serves again.
    let n2 = Node::start(&root, 2, &addrs, tuning).await;
    assert!(!marker.exists(), "the mark goes once the copy finished");
    assert!(n2.cluster.health().joined_at_start);
    await_events(
        &Node::store_path(&root, 2),
        None,
        on_0,
        "node 2 holds the copied store",
    )
    .await;
    let after = create_product(&n2, &acme, "After").await;
    assert_eq!(after.name, "After");
    for node in [n0, n1, n2] {
        node.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_at_its_write_backlog_refuses_writes() {
    let root = temp_root("backlog");
    let addrs = free_addrs().await;
    let tuning = Tuning {
        write_backlog: 3,
        ..Tuning::default()
    };
    let nodes = start_all(&root, &addrs, tuning).await;
    let acme = create_everywhere(&nodes, "acme").await;
    let [n0, n1, n2] = nodes;
    // Node 2 stays down for good: every write is kept for it.
    n2.stop().await;
    let mut refused = None;
    for i in 0..20 {
        match n0
            .catalog(&acme)
            .create_product(
                "alice",
                CreateProduct {
                    name: format!("Thing {i}"),
                    slug: None,
                },
            )
            .await
        {
            Ok(_) => {}
            Err(err) => {
                refused = Some(err);
                break;
            }
        }
    }
    let err = refused.expect("the backlog cap refuses a write");
    assert_eq!(
        timada_core::write_refusal(match &err {
            timada_catalog::CatalogError::Write(err) => err,
            other => panic!("not a write error: {other}"),
        }),
        Some(timada_core::WRITES_PAUSED),
        "{err}"
    );
    let (kept, limit) = n0.cluster.health().backlog;
    assert_eq!(limit, 3);
    assert!(kept >= 3, "{kept}");
    for node in [n0, n1] {
        node.stop().await;
    }
}

/// A store API on one node, with the subscription that ends its
/// connections when a key or a tenant is cut off on any node.
struct StoreApi {
    connections: Arc<StoreConnections>,
    addr: SocketAddr,
    server: ServerHandle,
    closing: evento::subscription::Subscription,
}

impl StoreApi {
    async fn start(node: &Node) -> Self {
        let connections = StoreConnections::new();
        // Before the listener, as `serve` starts it: no connection is older.
        let closing = store_api::closing_subscription::<Executor>(connections.clone())
            .start(&node.store)
            .await
            .unwrap();
        // The ephemeral port is only known from a listener.
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);
        let config = StoreApiConfig {
            listen: addr,
            public_addr: None,
            tls_cert: None,
            tls_key: None,
        };
        let server = store_api::serve(
            Some(&config),
            node.store.clone(),
            node.local.clone(),
            connections.clone(),
        )
        .await
        .unwrap()
        .unwrap();
        Self {
            connections,
            addr,
            server,
            closing,
        }
    }

    /// Connects with `token`, once the node knows the key.
    async fn connect(&self, token: &str) -> Client {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            match Client::builder(self.addr).token(token).connect().await {
                Ok(client) => return client,
                Err(err) => assert!(
                    tokio::time::Instant::now() < deadline,
                    "never connected: {err:#}"
                ),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The error a new connection with `token` is refused with.
    async fn refused(&self, token: &str) -> String {
        match Client::builder(self.addr).token(token).connect().await {
            Ok(_) => panic!("the connection must be refused"),
            Err(err) => format!("{err:#}"),
        }
    }

    async fn stop(self) {
        self.closing.stop();
        self.closing.stopped().await;
        self.server.shutdown().await;
    }
}

/// Waits up to thirty seconds for `ok`.
async fn eventually(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !ok().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// What reading how the shop takes payment through `client` says: a key that
/// may sell reads it, one that may only read the catalog is told it may not.
async fn reads_how_the_shop_sells(client: &Client) -> Result<usize, String> {
    use evento::{Aggregate as _, Executor as _};
    let payment_method = timada_orders::aggregator::PaymentMethod::aggregate_type();
    client
        .read(
            Some(Arc::from(vec![evento::EventFilter {
                aggregate_type: payment_method.to_owned(),
                aggregate_id: None,
                name: None,
            }])),
            None,
            evento::TenantFilter::All,
            evento::cursor::Args::forward(10, None),
            None,
        )
        .await
        .map(|page| page.edges.len())
        .map_err(|err| format!("{err:#}"))
}

/// A storefront connects to node 1 while the merchant and the operator work
/// on node 0: what they cut off there ends the connection on node 1, which
/// is checked only when a connection opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_cut_off_through_one_node_ends_its_connections_on_another() {
    let root = temp_root("store-api");
    let addrs = free_addrs().await;
    let nodes = start_all(&root, &addrs, Tuning::default()).await;
    let acme = create_everywhere(&nodes, "acme").await;
    let api = StoreApi::start(&nodes[1]).await;
    let platform = Command(nodes[0].store.clone());
    let new_key = async |scopes: &[&str]| {
        platform
            .create_api_key(
                "alice",
                CreateApiKey {
                    tenant_id: acme.id.clone(),
                    label: "Shop".into(),
                    scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
                },
                1_800_000_000,
            )
            .await
            .unwrap()
    };

    let seller = new_key(&[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT]).await;
    let client = api.connect(&seller.token).await;
    assert_eq!(api.connections.count(&seller.key.id), 1);
    assert_eq!(reads_how_the_shop_sells(&client).await, Ok(0));

    // Narrowed to reading on node 0: node 1 ends the connection, and the
    // store comes back under the new scopes.
    platform
        .change_api_key_scopes(
            "alice",
            &seller.key.id,
            vec![SCOPE_STORE_READ.into()],
            1_800_000_001,
        )
        .await
        .unwrap();
    eventually(
        "the connection comes back under the new scopes",
        async || {
            reads_how_the_shop_sells(&client)
                .await
                .is_err_and(|err| err.contains("may not read"))
        },
    )
    .await;

    // Revoked on node 0: node 1 ends the connection for good.
    platform
        .revoke_api_key("alice", &seller.key.id, 1_800_000_002)
        .await
        .unwrap();
    eventually("node 1 ends the revoked key's connection", async || {
        api.connections.count(&seller.key.id) == 0
    })
    .await;
    drop(client);
    let err = api.refused(&seller.token).await;
    assert!(err.contains("unauthorized"), "{err}");

    // Suspended on node 0: node 1 ends every connection of the tenant.
    let reader = new_key(&[SCOPE_STORE_READ]).await;
    let client = api.connect(&reader.token).await;
    assert_eq!(api.connections.count_tenant(&acme.id), 1);
    platform.suspend_tenant(&acme.id, "unpaid").await.unwrap();
    eventually(
        "node 1 ends the suspended tenant's connections",
        async || api.connections.count_tenant(&acme.id) == 0,
    )
    .await;
    drop(client);
    let err = api.refused(&reader.token).await;
    assert!(err.contains("suspended"), "{err}");

    api.stop().await;
    for node in nodes {
        node.stop().await;
    }
}

/// How many events of the product `product_id` reading it by its id
/// through `client` gives, as a storefront's load of it asks.
async fn reads_product(client: &Client, product_id: &str) -> Result<usize, String> {
    use evento::{Aggregate as _, Executor as _};
    let product = timada_catalog::aggregator::Product::aggregate_type();
    client
        .read(
            Some(Arc::from(vec![evento::EventFilter {
                aggregate_type: product.to_owned(),
                aggregate_id: Some(product_id.to_owned()),
                name: None,
            }])),
            None,
            evento::TenantFilter::All,
            evento::cursor::Args::forward(10, None),
            None,
        )
        .await
        .map(|page| page.edges.len())
        .map_err(|err| format!("{err:#}"))
}

/// A cart of a mug through node 0, asked to be paid for and refused, and
/// the order a cart of it became: the cart's id, the request's, and the
/// order's.
async fn a_shoppers_cart(
    node: &Node,
    tenant: &timada_tenancy::TenantState,
) -> (String, String, String) {
    use timada_orders::{CartItem, Checkout, STOREFRONT_ACTOR, ShippingAddress};
    let mug = create_product(node, tenant, "Mug").await;
    let catalog = node.catalog(tenant);
    catalog
        .price_product("alice", &mug.id, 1250, "EUR")
        .await
        .unwrap();
    catalog.publish_product("alice", &mug.id).await.unwrap();
    let orders = store_carts::gateway(node.store.clone(), &tenant.id);
    let item = CartItem {
        product_id: mug.id.clone(),
        variant_id: None,
        quantity: 1,
    };
    let cart_id = orders
        .start_cart(STOREFRONT_ACTOR, item.clone())
        .await
        .unwrap();
    let checkout = Checkout {
        email: "ada@example.org".into(),
        shipping: ShippingAddress {
            name: "Ada Lovelace".into(),
            line1: "1 rue de la Paix".into(),
            postal_code: "75002".into(),
            city: "Paris".into(),
            country: "FR".into(),
            phone: Some("06 12 34 56 78".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let request_id = orders
        .request_checkout(STOREFRONT_ACTOR, &cart_id, checkout)
        .await
        .unwrap();
    assert!(
        orders
            .refuse_payment_request(
                "timada-dashboard",
                &cart_id,
                &request_id,
                "payments_unavailable"
            )
            .await
            .unwrap()
    );
    let order_id = timada_orders::order_id(&cart_id);
    evento::append(&order_id)
        .tenant(&tenant.id)
        .original_version(0)
        .event(&timada_orders::aggregator::Placed {
            reference: "K7Q4-MZP2".into(),
            cart_id: cart_id.clone(),
            email: "ada@example.org".into(),
            shipping: Default::default(),
            note: None,
            lines: Vec::new(),
            currency: "EUR".into(),
            total_cents: 1250,
            payment: Default::default(),
            supplier: None,
            placed_by: STOREFRONT_ACTOR.into(),
        })
        .commit(&node.store)
        .await
        .unwrap();
    (cart_id, request_id, order_id)
}

/// A node whose peers are away still checks a storefront's key and serves
/// its reads, from its own file (#466), and answers the shopper's request to
/// pay once it holds the answer, and the order their cart became (#533). A
/// read of one aggregate through the store waits for a quorum instead, and
/// fails without one; so does a key the node does not know, or a request or
/// an order it does not hold, which are asked of the cluster before they are
/// refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_alone_checks_keys_and_serves_storefronts_from_its_own_file() {
    let root = temp_root("local-reads");
    let addrs = free_addrs().await;
    let nodes = start_all(&root, &addrs, Tuning::default()).await;
    let acme = create_everywhere(&nodes, "acme").await;
    let key = Command(nodes[0].store.clone())
        .create_api_key(
            "alice",
            CreateApiKey {
                tenant_id: acme.id.clone(),
                label: "Shop".into(),
                scopes: vec![SCOPE_STORE_READ.to_owned()],
            },
            1_800_000_000,
        )
        .await
        .unwrap();
    let mug = create_product(&nodes[0], &acme, "Mug").await;
    let (cart_id, request_id, order_id) = a_shoppers_cart(&nodes[0], &acme).await;
    let api = StoreApi::start(&nodes[1]).await;
    let client = api.connect(&key.token).await;
    eventually("node 1 holds the mug", async || {
        reads_product(&client, &mug.id).await == Ok(1)
    })
    .await;
    let here = timada_orders::Command::new(nodes[1].local.0.clone(), &acme.id);
    eventually("node 1 holds the answer and the order", async || {
        let answered = here
            .load_cart(&cart_id)
            .await
            .unwrap()
            .and_then(|cart| cart.request(&request_id).cloned())
            .is_some_and(|request| request.answer.is_some());
        answered && here.load_order(&order_id).await.unwrap().is_some()
    })
    .await;

    // The peers go away: no quorum can be reached any more.
    let [n0, n1, n2] = nodes;
    n0.stop().await;
    n2.stop().await;

    let access = store_api::authenticate(&n1.local, &n1.store, &key.token)
        .await
        .unwrap();
    assert_eq!(access.tenant.id, acme.id);
    let alone = api.connect(&key.token).await;
    assert_eq!(reads_product(&alone, &mug.id).await, Ok(1));
    assert_eq!(reads_product(&client, &mug.id).await, Ok(1));
    let orders = store_carts::gateway(n1.store.clone(), &acme.id);
    let (status, answer) = store_carts::request(&orders, &n1.local, &cart_id, &request_id)
        .await
        .unwrap();
    assert_eq!(status, topcoat::router::StatusCode::OK, "{answer}");
    let answer: timada_orders::wire::RequestAnswer = serde_json::from_value(answer).unwrap();
    assert_eq!(
        answer.answer,
        Some(timada_orders::PaymentAnswer::Refused(
            "payments_unavailable".into()
        ))
    );
    let (status, order) = store_carts::order_of_cart(&orders, &n1.local, &cart_id)
        .await
        .unwrap();
    assert_eq!(status, topcoat::router::StatusCode::OK, "{order}");
    assert_eq!(order["id"], order_id.as_str());
    for read in [
        store_carts::parcels(&orders, &n1.local, &order_id).await,
        store_carts::documents(&orders, &n1.local, &order_id).await,
    ] {
        assert_eq!(read.unwrap().0, topcoat::router::StatusCode::OK);
    }

    let platform = Command(n1.store.clone());
    let (through_store, unknown, no_request, no_order) = tokio::join!(
        platform.load_tenant(&acme.id),
        store_api::authenticate(&n1.local, &n1.store, "tk_nobody"),
        store_carts::request(&orders, &n1.local, &cart_id, "no-such-request"),
        store_carts::order_of_cart(&orders, &n1.local, "01J00000000000000000000000"),
    );
    // A failure with a name: the node could not confirm the read, which a
    // request answers as the store being away for a moment (#730).
    let unconfirmed = through_store.expect_err("a read through the store waits for a quorum");
    assert!(
        timada_core::is_read_unconfirmed(unconfirmed.as_ref()),
        "{unconfirmed:#}"
    );
    assert!(
        matches!(&unknown, Err(err) if timada_core::is_read_unconfirmed(err)),
        "an unknown key is asked of the cluster before it is refused: {:?}",
        unknown.map(|access| access.key.id)
    );
    assert!(
        no_request.is_err(),
        "a request the node does not hold is asked of the cluster: {:?}",
        no_request.map(|(status, _)| status)
    );
    assert!(
        no_order.is_err(),
        "an order the node does not hold is asked of the cluster: {:?}",
        no_order.map(|(status, _)| status)
    );

    drop((client, alone));
    api.stop().await;
    n1.stop().await;
}

/// How long a node may go unheard in the tests of who is up.
const LIVE_WITHIN: Duration = Duration::from_secs(5);

/// Waits until `node` takes `place` among the nodes heard from within
/// [`LIVE_WITHIN`] that `among` names. Under load a node may stall for a
/// moment: each comes to see it, and a node never heard from since it
/// started would not.
async fn sees(node: &Node, among: cluster::Among<'_>, place: (u64, u64)) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while cluster::live_place(&node.cluster, LIVE_WITHIN, among) != place {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{:?} for {among:?}, not {place:?}",
            cluster::live_place(&node.cluster, LIVE_WITHIN, among)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Work spread over the nodes goes by who is up: idle nodes still hear from
/// each other, so each has its place among all three; one that stops is left
/// out once it has been silent long enough. A work group's work is shared among
/// the nodes serving it, which each node learns from the others' gossip
/// (#442): node 0 serves `eu`, node 1 `us`, node 2 `eu` and also `us`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_nodes_up_share_out_what_they_do() {
    use cluster::Among;

    let root = temp_root("live");
    let addrs = free_addrs().await;
    let tuning = Tuning::default();
    let (n0, n1, n2) = tokio::join!(
        Node::start_in(&root, 0, &addrs, tuning, Some("eu"), &[], false),
        Node::start_in(&root, 1, &addrs, tuning, Some("us"), &[], false),
        Node::start_in(&root, 2, &addrs, tuning, Some("eu"), &["us"], false),
    );
    let (eu, us) = (Among::WorkGroup(Some("eu")), Among::WorkGroup(Some("us")));

    // Nothing is written: gossip alone keeps them in sight of each other.
    tokio::time::sleep(LIVE_WITHIN + Duration::from_secs(1)).await;
    sees(&n0, Among::All, (0, 3)).await;
    sees(&n1, Among::All, (1, 3)).await;
    sees(&n2, Among::All, (2, 3)).await;
    // eu's work is nodes 0 and 2's, us's nodes 1 and 2's.
    sees(&n0, eu, (0, 2)).await;
    sees(&n2, eu, (1, 2)).await;
    sees(&n1, us, (0, 2)).await;
    sees(&n2, us, (1, 2)).await;

    n1.stop().await;
    sees(&n0, Among::All, (0, 2)).await;
    sees(&n2, Among::All, (1, 2)).await;
    // Node 2 does us's work alone now.
    sees(&n2, us, (0, 1)).await;
    sees(&n2, eu, (1, 2)).await;

    for node in [n0, n2] {
        node.stop().await;
    }
}

/// A node that reaches none of the others is not one a write goes through
/// (#700). Started alone over an empty journal it has nothing for the
/// others to confirm, so nothing it says of itself tells: it is in touch
/// with a majority once another node is up, and no longer once that one
/// has been silent long enough.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_reaches_a_majority_only_while_it_hears_another() {
    let root = temp_root("majority");
    let addrs = free_addrs().await;
    let tuning = Tuning::default();
    let n0 = Node::start(&root, 0, &addrs, tuning).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let alone = n0.cluster.health();
    assert!(alone.serving(), "an empty journal waits for nobody");
    assert!(!cluster::reaches_majority(&alone), "{:?}", alone.peers);

    let n1 = Node::start(&root, 1, &addrs, tuning).await;
    eventually("the two nodes hear each other", async || {
        cluster::reaches_majority(&n0.cluster.health())
            && cluster::reaches_majority(&n1.cluster.health())
    })
    .await;

    n1.stop().await;
    tokio::time::sleep(cluster::IN_TOUCH_WITHIN).await;
    eventually("node 0 stops counting the node that left", async || {
        !cluster::reaches_majority(&n0.cluster.health())
    })
    .await;
    n0.stop().await;
}

/// While some nodes have no work group yet (#512): they alone see the events
/// written without one, and share out that work among themselves, which
/// each node learns from their empty label; a work group's work stays with the
/// nodes serving it. Nodes 0 and 2 have no work group, node 1 serves `eu`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_nodes_without_a_work_group_share_the_work_on_events_without_one() {
    use cluster::Among;

    let root = temp_root("keyless");
    let addrs = free_addrs().await;
    let tuning = Tuning::default();
    let (n0, n1, n2) = tokio::join!(
        Node::start_in(&root, 0, &addrs, tuning, None, &[], false),
        Node::start_in(&root, 1, &addrs, tuning, Some("eu"), &[], false),
        Node::start_in(&root, 2, &addrs, tuning, None, &[], false),
    );
    let (keyless, eu) = (Among::WorkGroup(None), Among::WorkGroup(Some("eu")));

    tokio::time::sleep(LIVE_WITHIN + Duration::from_secs(1)).await;
    sees(&n0, keyless, (0, 2)).await;
    sees(&n2, keyless, (1, 2)).await;
    // Node 1 alone sees eu's events: the nodes without a work group never do.
    sees(&n1, eu, (0, 1)).await;
    sees(&n1, Among::All, (1, 3)).await;

    n2.stop().await;
    // Node 0 does the work on the events without a work group alone now.
    sees(&n0, keyless, (0, 1)).await;
    sees(&n0, Among::All, (0, 2)).await;

    for node in [n0, n1] {
        node.stop().await;
    }
}

/// Many requests at once on one node, each loading then writing its own
/// streams: a version check must never see a version behind a commit that
/// returned (the pages load an aggregate right after writing it).
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_writers_never_see_stale_versions() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
    let root = temp_root("stress");
    let path = root.join("timada.db");
    let store = db::migrate_store(&path).await.unwrap();
    let (cluster, store, _) =
        cluster::open(None, None, None, &[], false, &path, store, &db::SCHEMA)
            .await
            .unwrap();
    let mut tasks = tokio::task::JoinSet::new();
    for t in 0..64 {
        let store = store.clone();
        tasks.spawn(async move {
            let catalog = timada_catalog::Command::new(store, format!("tenant-{t}"));
            for i in 0..6 {
                let product = catalog
                    .create_product(
                        "alice",
                        CreateProduct {
                            name: format!("Thing {i}"),
                            slug: None,
                        },
                    )
                    .await
                    .unwrap_or_else(|err| panic!("tenant {t} create {i}: {err}"));
                for j in 0..3 {
                    catalog
                        .rename_product("alice", &product.id, &format!("Thing {i}.{j}"))
                        .await
                        .unwrap_or_else(|err| panic!("tenant {t} rename {i}.{j}: {err}"));
                }
            }
        });
    }
    while let Some(done) = tasks.join_next().await {
        done.unwrap();
    }
    cluster.shutdown().await;
}

/// The tenants a node's saga saw, by name.
#[derive(Clone, Default)]
struct Seen(Arc<std::sync::Mutex<Vec<String>>>);

impl Seen {
    fn names(&self) -> Vec<String> {
        let mut names = self.0.lock().unwrap().clone();
        names.sort();
        names
    }
}

#[evento::subscription]
async fn on_created<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Created>,
) -> anyhow::Result<()> {
    let seen: Seen = context.extract();
    seen.0.lock().unwrap().push(event.data.name.clone());
    Ok(())
}

#[evento::subscription]
async fn on_renamed<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Renamed>,
) -> anyhow::Result<()> {
    let seen: Seen = context.extract();
    seen.0.lock().unwrap().push(event.data.name.clone());
    Ok(())
}

/// A saga as `serve` builds one: no routing key of its own, so it follows the
/// node's work group; `.routing_key(r)` for a work group the node also serves, and
/// `.no_routing_key()` for the events written without a work group.
fn saga(seen: &Seen) -> SubscriptionBuilder<Executor> {
    SubscriptionBuilder::new("test/created-saga")
        .data(seen.clone())
        .handler(on_created())
        .handler(on_renamed())
}

/// Giving work groups to a cluster that ran without them (#517). A stream keeps
/// the key it was created with, even none, so a tenant created before is
/// still written to without a work group afterwards. All three nodes come back
/// serving `eu`, and node 2 also serves what has no work group: its copy of the
/// saga sees the old tenant's rename, from where the saga stopped before the
/// work groups (the creation is not seen again), and no work group's saga does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_with_a_work_group_follows_the_streams_created_without_one() {
    let root = temp_root("no-work group");
    let addrs = free_addrs().await;
    let tuning = Tuning::default();
    let (n0, n1, n2) = tokio::join!(
        Node::start_in(&root, 0, &addrs, tuning, None, &[], false),
        Node::start_in(&root, 1, &addrs, tuning, None, &[], false),
        Node::start_in(&root, 2, &addrs, tuning, None, &[], false),
    );
    let nodes = [n0, n1, n2];
    let before = Seen::default();
    let saga_before = saga(&before).start(&nodes[2].store).await.unwrap();
    let acme = create_everywhere(&nodes, "acme").await;
    eventually(
        "node 2 sees the tenant created without a work group",
        async || before.names() == ["acme"],
    )
    .await;
    saga_before.shutdown().await.unwrap();
    for node in nodes {
        node.stop().await;
    }

    let (n0, n1, n2) = tokio::join!(
        Node::start_in(&root, 0, &addrs, tuning, Some("eu"), &[], false),
        Node::start_in(&root, 1, &addrs, tuning, Some("eu"), &[], false),
        Node::start_in(&root, 2, &addrs, tuning, Some("eu"), &[], true),
    );
    let nodes = [n0, n1, n2];
    let seen: [Seen; 3] = Default::default();
    let ungrouped = Seen::default();
    let mut sagas = Vec::new();
    for (node, seen) in nodes.iter().zip(&seen) {
        sagas.push(saga(seen).start(&node.store).await.unwrap());
    }
    sagas.push(
        saga(&ungrouped)
            .no_routing_key()
            .start(&nodes[2].store)
            .await
            .unwrap(),
    );

    // The old tenant's stream has no work group; the new tenant is eu's.
    // The nodes just came back together: a first write can come before
    // they hear each other.
    let tenancy = Command(nodes[0].store.clone());
    eventually("the old tenant is renamed", async || {
        tenancy
            .rename_tenant("alice", &acme.id, "acme again")
            .await
            .is_ok()
    })
    .await;
    create_everywhere(&nodes, "globex").await;
    eventually("node 2 sees the old tenant renamed", async || {
        ungrouped.names() == ["acme again"]
    })
    .await;
    eventually("every node sees eu's tenant", async || {
        seen.iter().all(|seen| seen.names() == ["globex"])
    })
    .await;
    // Enough passes for a wrongly routed event to have shown up.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        ungrouped.names(),
        ["acme again"],
        "the rename alone, from where the saga stopped"
    );
    for (id, seen) in seen.iter().enumerate() {
        assert_eq!(
            seen.names(),
            ["globex"],
            "node {id}'s eu saga sees eu alone"
        );
    }

    for saga in sagas {
        saga.shutdown().await.unwrap();
    }
    for node in nodes {
        node.stop().await;
    }
}

/// Decision 1 of the CQRS review: a saga runs on the nodes of the event's
/// work group. Node 0 serves `eu`, node 1 `us`, node 2 `eu` and also `us` (the
/// `also_works_for` copy, filtered on `us` with a cursor of its own). A tenant
/// created through node 0 is `eu`'s, one through node 1 `us`'s: node 0's saga
/// sees the first, node 1's the second, node 2's both, and nothing twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saga_runs_on_the_nodes_of_its_work_group_and_where_it_is_also_served() {
    let root = temp_root("work groups");
    let addrs = free_addrs().await;
    let tuning = Tuning::default();
    let (n0, n1, n2) = tokio::join!(
        Node::start_in(&root, 0, &addrs, tuning, Some("eu"), &[], false),
        Node::start_in(&root, 1, &addrs, tuning, Some("us"), &[], false),
        Node::start_in(&root, 2, &addrs, tuning, Some("eu"), &["us"], false),
    );
    let nodes = [n0, n1, n2];
    let seen: [Seen; 3] = Default::default();
    let mut sagas = Vec::new();
    for (node, seen) in nodes.iter().zip(&seen) {
        sagas.push(saga(seen).start(&node.store).await.unwrap());
    }
    // Node 2 also serves `us`.
    sagas.push(
        saga(&seen[2])
            .routing_key("us")
            .start(&nodes[2].store)
            .await
            .unwrap(),
    );
    // Each node tells the others the work groups its sagas follow.
    eventually("node 0 hears what the others serve", async || {
        let live = nodes[0].cluster.live(cluster::LIVE_WITHIN);
        let keys = |id: u64| {
            live.iter()
                .find(|node| node.id.0 == id)
                .and_then(|node| node.keys.clone())
        };
        keys(0) == Some(vec![Some("eu".to_owned())])
            && keys(1) == Some(vec![Some("us".to_owned())])
            && keys(2) == Some(vec![Some("eu".to_owned()), Some("us".to_owned())])
    })
    .await;

    let acme = create_everywhere(&nodes, "acme").await;
    Command(nodes[1].store.clone())
        .create_tenant(CreateTenant {
            name: "globex".into(),
            owner_user_id: "bob".into(),
        })
        .await
        .unwrap();
    eventually("node 2 sees both work groups' tenants", async || {
        seen[2].names() == ["acme", "globex"]
    })
    .await;
    // Each of the two others saw its own: only what must not come is left to
    // wait for.
    eventually(
        "nodes 0 and 1 see their own work group's tenant",
        async || seen[0].names() == ["acme"] && seen[1].names() == ["globex"],
    )
    .await;
    // Enough passes for a wrongly routed event to have shown up.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(seen[0].names(), ["acme"], "node 0 serves eu alone");
    assert_eq!(seen[1].names(), ["globex"], "node 1 serves us alone");
    assert_eq!(
        seen[2].names(),
        ["acme", "globex"],
        "node 2 serves eu and us, once each"
    );
    assert_eq!(acme.name, "acme");

    for saga in sagas {
        saga.shutdown().await.unwrap();
    }
    for node in nodes {
        node.stop().await;
    }
}

/// What a node runs to take on the work groups without a node, as `serve` does
/// with its sagas: the test saga, looking five times a second for a work group
/// silent eight seconds (above the silences between two nodes that are both
/// up, which reach seconds while the tests share a disk), under a lease of
/// six.
fn cover(node: &Node, seen: &Seen) -> evento::cluster::Covering {
    let seen = seen.clone();
    node.cluster
        .cover(node.local.0.clone())
        .after(Duration::from_secs(8))
        .every(Duration::from_millis(200))
        .lease(Duration::from_secs(6))
        .subscription("test saga", move |_work_group: &str| saga(&seen))
        .start()
}

/// The work groups whose sagas a node runs for a node that is away.
fn covered(covering: &evento::cluster::Covering) -> Vec<String> {
    covering
        .covered()
        .into_iter()
        .map(|covered| covered.key)
        .collect()
}

/// Issue #709: each node has a work group of its own (`a`, `b`, `c`), as the
/// chart's pods do, set on the wrapper around its executor and told to the
/// others (`cluster::open`). Node 1 goes away: one of the two left, and one
/// only, takes `b` on and sees what is written to `b`'s tenant meanwhile.
/// Node 1 comes back: its own saga goes on from where it stopped, the other
/// node stops following `b`, and what is written to the tenant afterwards
/// is node 1's alone again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_work_group_whose_node_is_away_is_taken_on_by_one_of_the_others() {
    let root = temp_root("cover");
    let addrs = free_addrs().await;
    let tuning = Tuning::default();
    let (n0, n1, n2) = tokio::join!(
        Node::start_in(&root, 0, &addrs, tuning, Some("a"), &[], false),
        Node::start_in(&root, 1, &addrs, tuning, Some("b"), &[], false),
        Node::start_in(&root, 2, &addrs, tuning, Some("c"), &[], false),
    );
    let seen: [Seen; 3] = Default::default();
    let saga_0 = saga(&seen[0]).start(&n0.store).await.unwrap();
    let saga_1 = saga(&seen[1]).start(&n1.store).await.unwrap();
    let saga_2 = saga(&seen[2]).start(&n2.store).await.unwrap();
    let cover_0 = cover(&n0, &seen[0]);
    let cover_1 = cover(&n1, &seen[1]);
    let cover_2 = cover(&n2, &seen[2]);

    let globex = Command(n1.store.clone())
        .create_tenant(CreateTenant {
            name: "globex".into(),
            owner_user_id: "bob".into(),
        })
        .await
        .unwrap();
    eventually("node 1 sees its tenant", async || {
        seen[1].names() == ["globex"]
    })
    .await;
    // Longer than a work group goes silent before it is taken on: every work group
    // has its node, so nothing is.
    tokio::time::sleep(Duration::from_secs(9)).await;
    assert!(covered(&cover_0).is_empty() && covered(&cover_2).is_empty());
    assert!(seen[0].names().is_empty() && seen[2].names().is_empty());

    cover_1.shutdown().await;
    saga_1.shutdown().await.unwrap();
    n1.stop().await;
    let through_0 = Command(n0.store.clone());
    through_0
        .rename_tenant("bob", &globex.id, "globex while away")
        .await
        .unwrap();
    let away = "globex while away".to_owned();
    eventually("one node takes work group b on", async || {
        seen[0].names().contains(&away) || seen[2].names().contains(&away)
    })
    .await;
    // Enough looks for the other node to have taken it on too.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (taker, other) = if seen[0].names().contains(&away) {
        (0, 2)
    } else {
        (2, 0)
    };
    assert!(
        seen[other].names().is_empty(),
        "one node only takes it on: the other saw {:?}",
        seen[other].names()
    );
    let (taking, idle) = if taker == 0 {
        (&cover_0, &cover_2)
    } else {
        (&cover_2, &cover_0)
    };
    assert_eq!(covered(taking), ["b"]);
    assert!(covered(idle).is_empty());

    let n1 = Node::start_in(&root, 1, &addrs, tuning, Some("b"), &[], false).await;
    let saga_1 = saga(&seen[1]).start(&n1.store).await.unwrap();
    let cover_1 = cover(&n1, &seen[1]);
    eventually("node 1 sees what it missed", async || {
        seen[1].names() == ["globex", "globex while away"]
    })
    .await;
    eventually("work group b is handed back", async || {
        covered(taking).is_empty()
    })
    .await;
    let seen_while_away = seen[taker].names();
    through_0
        .rename_tenant("bob", &globex.id, "globex back")
        .await
        .unwrap();
    eventually("node 1 sees its tenant renamed", async || {
        seen[1].names() == ["globex", "globex back", "globex while away"]
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(seen[taker].names(), seen_while_away);
    assert!(
        seen[other].names().is_empty(),
        "the other node saw {:?}",
        seen[other].names()
    );

    for covering in [cover_0, cover_1, cover_2] {
        covering.shutdown().await;
    }
    for saga in [saga_0, saga_1, saga_2] {
        saga.shutdown().await.unwrap();
    }
    for node in [n0, n1, n2] {
        node.stop().await;
    }
}

/// Issue #712: a value is claimed by creating its index stream, under the
/// work group of whoever claims. Three nodes of three work groups claim the same
/// slug at the same moment, as a form posted twice lands on two pods: one
/// gets it, the others are refused and take a suffixed one, and every node
/// reads the slug as the winner's afterwards. (Two creations of one stream
/// under two routing keys were both taken once, and the stream was read by
/// no one from then on: timayz/evento#563.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slug_claimed_at_once_through_three_work_groups_goes_to_one() {
    let root = temp_root("claims");
    let addrs = free_addrs().await;
    let tuning = Tuning::default();
    let (n0, n1, n2) = tokio::join!(
        Node::start_in(&root, 0, &addrs, tuning, Some("a"), &[], false),
        Node::start_in(&root, 1, &addrs, tuning, Some("b"), &[], false),
        Node::start_in(&root, 2, &addrs, tuning, Some("c"), &[], false),
    );
    let nodes = [n0, n1, n2];
    // The nodes hear each other before the claims race.
    create_everywhere(&nodes, "first").await;

    for round in 0..5 {
        let name = format!("shop{round}");
        let create = async |node: &Node| {
            Command(node.store.clone())
                .create_tenant(CreateTenant {
                    name: name.clone(),
                    owner_user_id: "alice".into(),
                })
                .await
        };
        let (a, b, c) = tokio::join!(create(&nodes[0]), create(&nodes[1]), create(&nodes[2]));
        let tenants = [a.unwrap(), b.unwrap(), c.unwrap()];
        let winners: Vec<_> = tenants.iter().filter(|t| t.slug == name).collect();
        assert_eq!(winners.len(), 1, "round {round}: one tenant holds the slug");
        let slugs: std::collections::BTreeSet<_> = tenants.iter().map(|t| &t.slug).collect();
        assert_eq!(
            slugs.len(),
            3,
            "round {round}: each tenant has a slug of its own"
        );
        for node in &nodes {
            let held = Command(node.store.clone())
                .load_tenant_by_slug(&name)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(held.id, winners[0].id, "round {round}");
        }
    }
    for node in nodes {
        node.stop().await;
    }
}

/// Issue #710: a cluster founded with three nodes takes a fourth while it
/// runs. Node 3 is listed after the founders and started over an empty
/// store: it waits. A member adds it (what the cluster page does): it
/// copies the store, its read models fill from the copy, and it takes
/// writes the others see. Removed again, it counts no more and says so, and
/// the three go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_is_added_to_a_running_cluster_then_removed() {
    let root = temp_root("members");
    let addrs = ports::free_addrs(4);
    let tuning = Tuning {
        founders: Some(3),
        ..Tuning::default()
    };
    let (n0, n1, n2) = tokio::join!(
        Node::start(&root, 0, &addrs, tuning),
        Node::start(&root, 1, &addrs, tuning),
        Node::start(&root, 2, &addrs, tuning),
    );
    assert_eq!(
        n0.cluster.members().nodes,
        [NodeId(0), NodeId(1), NodeId(2)]
    );
    let acme = Command(n0.store.clone())
        .create_tenant(CreateTenant {
            name: "acme".into(),
            owner_user_id: "alice".into(),
        })
        .await
        .unwrap();

    // Node 3 starts and waits to be added.
    let joining = tokio::spawn({
        let (root, addrs) = (root.clone(), addrs.clone());
        async move { Node::start(&root, 3, &addrs, tuning).await }
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!joining.is_finished(), "a node nobody added does not open");

    n1.cluster.add_node(NodeId(3), addrs[3]).await.unwrap();
    let n3 = tokio::time::timeout(Duration::from_secs(60), joining)
        .await
        .expect("node 3 opens once it is added")
        .unwrap();
    eventually("every node counts four members", async || {
        [&n0, &n1, &n2, &n3].iter().all(|node| {
            let members = node.cluster.members();
            members.nodes.len() == 4 && members.change.is_none()
        })
    })
    .await;
    assert!(n3.cluster.health().joined_at_start);
    eventually("node 3's read models fill from the copy", async || {
        timada_tenancy::active_tenant_ids(&n3.db)
            .await
            .unwrap()
            .contains(&acme.id)
    })
    .await;
    let globex = Command(n3.store.clone())
        .create_tenant(CreateTenant {
            name: "globex".into(),
            owner_user_id: "bob".into(),
        })
        .await
        .unwrap();
    eventually("node 0 sees what node 3 wrote", async || {
        timada_tenancy::active_tenant_ids(&n0.db)
            .await
            .unwrap()
            .contains(&globex.id)
    })
    .await;

    n0.cluster.remove_node(NodeId(3)).await.unwrap();
    eventually(
        "the three count three again, and node 3 is told",
        async || {
            let members = n0.cluster.members();
            members.nodes.len() == 3 && members.change.is_none() && !n3.cluster.health().member
        },
    )
    .await;
    eventually("the three go on taking writes", async || {
        Command(n2.store.clone())
            .rename_tenant("alice", &acme.id, "acme of three")
            .await
            .is_ok()
    })
    .await;

    for node in [n0, n1, n2, n3] {
        node.stop().await;
    }
}

/// Puts the store kept at `kept` in place of node `id`'s, marked as what a
/// new cluster begins with: what `snapshot restore --from-one-node` does to
/// a node's store.
fn put_back_to_begin_again(root: &Path, id: u64, kept: &Path) {
    let path = Node::store_path(root, id);
    db::remove_store(&path).unwrap();
    cluster::mark_for_founding(&path).unwrap();
    for (source, target) in db::store_files(kept).iter().zip(db::store_files(&path)) {
        if source.is_file() {
            std::fs::copy(source, target).unwrap();
        }
    }
}

/// Issue #597: one node's store, copied while the cluster served, holds
/// that node's journal alone, which no node may go on from. Put back on two
/// of the three and marked, it is what a new cluster begins with: the two
/// serve the copy's events and write on. The third, left with the old
/// cluster's files, is of another cluster and refuses writes until it
/// copies the store from the two, its own journal dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cluster_begins_again_from_one_nodes_copy_taken_while_it_served() {
    let root = temp_root("found");
    let addrs = free_addrs().await;
    let tuning = Tuning::default();
    let nodes = start_all(&root, &addrs, tuning).await;
    let acme = create_everywhere(&nodes, "acme").await;
    create_product(&nodes[0], &acme, "Kept").await;
    let written = events_in(&Node::store_path(&root, 0), None).await;
    await_events(
        &Node::store_path(&root, 1),
        None,
        written,
        "node 1 holds what node 0 wrote",
    )
    .await;

    // Node 1's store is copied while the three serve, and they write on.
    let kept = root.join("kept.db");
    store_copy::copy(nodes[1].db.store(), &Node::store_path(&root, 1), &kept)
        .await
        .unwrap();
    let lost = create_product(&nodes[2], &acme, "Written after the copy").await;
    for node in nodes {
        node.stop().await;
    }

    // The copy goes under nodes 0 and 1; node 2 keeps the old cluster's.
    for id in [0, 1] {
        put_back_to_begin_again(&root, id, &kept);
    }
    let (n0, n1) = tokio::join!(
        Node::start(&root, 0, &addrs, tuning),
        Node::start(&root, 1, &addrs, tuning),
    );
    for (id, node) in [(0, &n0), (1, &n1)] {
        assert!(node.cluster.health().founded_at_start);
        // Each serves once it heard the other opened over the same events.
        eventually("the two confirm one another", async || {
            node.cluster.health().serving()
        })
        .await;
        let path = Node::store_path(&root, id);
        assert!(!cluster::founding_mark(&path).exists());
        assert_eq!(
            events_in(&path, None).await,
            written,
            "node {id} holds the copy's events and no other"
        );
        // The read models came with the store, and the cursors with them.
        assert!(
            timada_tenancy::active_tenant_ids(&node.db)
                .await
                .unwrap()
                .contains(&acme.id)
        );
    }
    assert!(
        n0.catalog(&acme)
            .load_product(&lost.id)
            .await
            .unwrap()
            .is_none(),
        "what was written after the copy is gone"
    );
    let after = create_product(&n1, &acme, "After the new beginning").await;
    let written = events_in(&Node::store_path(&root, 1), None).await;
    await_events(
        &Node::store_path(&root, 0),
        None,
        written,
        "node 0 holds what node 1 wrote since",
    )
    .await;

    // Node 2 comes back over the old cluster's files: of another cluster.
    let n2 = Node::start(&root, 2, &addrs, tuning).await;
    eventually("node 2 finds itself of another cluster", async || {
        n2.cluster.health().founded_apart
    })
    .await;
    assert!(!n2.cluster.health().serving());
    assert!(
        n2.catalog(&acme)
            .create_product(
                "alice",
                CreateProduct {
                    name: "Refused".into(),
                    slug: None,
                },
            )
            .await
            .is_err(),
        "a node of another cluster takes no write"
    );
    assert!(n0.cluster.health().serving() && n1.cluster.health().serving());
    n2.stop().await;

    // Its store and its journal dropped, it copies the two's and serves.
    cluster::mark_for_rejoin_without_journal(&Node::store_path(&root, 2)).unwrap();
    let n2 = Node::start(&root, 2, &addrs, tuning).await;
    let health = n2.cluster.health();
    assert!(
        health.joined_at_start && !health.founded_apart,
        "{health:?}"
    );
    await_events(
        &Node::store_path(&root, 2),
        None,
        written,
        "node 2 holds the new cluster's store",
    )
    .await;
    eventually("node 2 serves", async || n2.cluster.health().serving()).await;
    let seen = n2.catalog(&acme).load_product(&after.id).await.unwrap();
    assert!(seen.is_some(), "node 2 reads what the two wrote without it");
    create_product(&n2, &acme, "Through node 2").await;
    for node in [n0, n1, n2] {
        node.stop().await;
    }
}
