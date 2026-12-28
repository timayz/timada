//! A shop on the `timada-storefront` library, with no brand and no colours:
//! the structure to start your own from. It connects to a timada store with
//! an API key and serves the published catalogue in plain HTML. No asset
//! bundle, no stylesheet build: `cargo run -p storefront` is enough.
//!
//! `storefront --help` and `storefront serve --help` list the settings; each
//! can come from its environment variable instead of its flag.
//!
//! Selling (the cart and checkout) needs a key holding `store:checkout`; with
//! a read-only key the catalog shows but adding to the cart fails.
//!
//! `storefront preview` needs no store at all: it serves the pages on a
//! sample shop, and `/preview` lists them in each state they can be in
//! ([`app::preview`]).

mod app;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context as _;
use clap::{Parser, Subcommand};
use timada_storefront::{
    Preview, Store, StoreConfig, StoreDb, StoreTls, cookie_key, shutdown_signal, trusted_proxies,
};
use topcoat::router::RouterService;

/// How long the catalog subscription may take to stop once the server has.
const STORE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// A shop on a timada store
#[derive(Parser)]
#[command(name = "storefront", long_about = None)]
struct Cli {
    /// The local database file
    #[arg(long, global = true, env = "STORE_DB", default_value = "storefront.db")]
    db: String,

    /// Defaults to `serve`.
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Serve the shop
    Serve(Box<ServeArgs>),
    /// Prepare the local database and exit, without reaching the store
    Migrate,
    /// Make the copy of the shop start again at the next start, without
    /// reaching the store: every row is read from the store and written
    /// once more. For a shop that is stopped
    Resync,
    /// Serve the pages on a sample shop, with no store to connect to: every
    /// page in each state it can be in, listed at /preview
    Preview(PreviewArgs),
}

#[derive(Parser)]
struct PreviewArgs {
    /// The address to listen on
    #[arg(long, env = "HOST", default_value = "127.0.0.1")]
    host: String,

    /// The port to listen on
    #[arg(long, env = "PORT", default_value_t = 3457)]
    port: u16,

    /// The address the preview is reached at, when it is not the one
    /// listened on (behind a proxy): see `serve --public-url`
    #[arg(long, env = "PUBLIC_URL")]
    public_url: Option<String>,

    /// A Stripe publishable key (`pk_test_…`), for the checkout to show
    /// Stripe's form. Without one the sample shop takes no card and the
    /// checkout says so; paying is refused either way
    #[arg(long, env = "PREVIEW_STRIPE_KEY")]
    stripe_key: Option<String>,
}

#[derive(Parser)]
#[command(name = "storefront")]
struct ServeArgs {
    /// The store API: one node, or a host name in front of several (a load
    /// balancer, a geo-routed name), looked up again on every reconnect
    #[arg(long, env = "STORE_ADDR", default_value = "127.0.0.1:4321")]
    store_addr: String,

    /// The API key's token, from the tenant's API keys page
    #[arg(long, env = "STORE_TOKEN", hide_env_values = true)]
    store_token: String,

    /// The CA to check the store's TLS certificate against, for TLS to the
    /// store
    #[arg(long, env = "STORE_TLS_CA")]
    store_tls_ca: Option<PathBuf>,

    /// The name the store's TLS certificate must carry (the host of the store
    /// address by default)
    #[arg(long, env = "STORE_TLS_SERVER_NAME")]
    store_tls_server_name: Option<String>,

    /// Where the product pictures are loaded from, as the tenant's API keys
    /// page shows it
    #[arg(long, env = "STORE_MEDIA_URL")]
    store_media_url: Option<String>,

    /// The dashboard address the tenant's API keys page shows, where the shop
    /// sells (carts, payments, orders), hands in shoppers' reviews and signs
    /// shoppers in (without it the shop only shows its catalogue)
    #[arg(long, env = "STORE_API_URL")]
    store_api_url: Option<String>,

    /// At least 32 bytes the shopper cookies (cart, past orders, last address)
    /// are encrypted with; every replica of the app shares it. Unset, a random
    /// one is made at startup, so the cookies of a browser are lost on restart
    #[arg(long, env = "STORE_COOKIE_KEY", hide_env_values = true)]
    store_cookie_key: Option<String>,

    /// The address shoppers reach the shop at (`https://shop.example`), which
    /// the sitemap and `robots.txt` are written under. Over https, the
    /// shop's cookies are sent back over HTTPS only. Unset, it is the
    /// address listened on, over http
    #[arg(long, env = "PUBLIC_URL")]
    public_url: Option<String>,

    /// The address to listen on
    #[arg(long, env = "HOST", default_value = "127.0.0.1")]
    host: String,

    /// The port to listen on
    #[arg(long, env = "PORT", default_value_t = 3457)]
    port: u16,

    /// The reverse proxies in front of the app, as comma-separated addresses
    /// or CIDR networks (`10.0.0.0/8,fd00::/8`), whose `X-Forwarded-For` names
    /// the shopper. Unset, the connection's peer is the shopper. The dashboard
    /// holds each shopper's address to a limit of sign-in codes, so behind a
    /// proxy this must be set, or every shopper shares the proxy's
    #[arg(long, env = "TRUSTED_PROXIES")]
    trusted_proxies: Option<String>,

    /// How long the requests under way may take to finish once the shop is
    /// told to stop
    #[arg(
        long,
        env = "SHUTDOWN_TIMEOUT",
        default_value_t = 10,
        value_name = "SECONDS"
    )]
    shutdown_timeout: u64,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // Before anything is created: a missing setting leaves no database behind.
    let command = cli
        .command
        .unwrap_or_else(|| Commands::Serve(Box::new(ServeArgs::parse_from(["storefront"]))));

    // RUST_LOG overrides; the default keeps the search index and the store
    // engine to warnings, as both report routine work at `info`.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tantivy=warn,turso_core::mvcc=warn".into()),
        )
        .init();

    // A preview keeps nothing: it opens no file.
    if let Commands::Preview(args) = command {
        return preview(args).await;
    }
    let db = StoreDb::open(cli.db)
        .await
        .context("cannot open the local database")?;
    match command {
        Commands::Serve(args) => serve(db, *args).await,
        Commands::Migrate => {
            timada_storefront::migrate(db.db()).await?;
            tracing::info!("local database ready");
            Ok(())
        }
        Commands::Resync => {
            timada_storefront::migrate(db.db()).await?;
            timada_storefront::copy_again(db.db()).await?;
            tracing::info!("the copy of the shop starts again at the next start");
            Ok(())
        }
        Commands::Preview(_) => unreachable!("served above"),
    }
}

/// What the cookies of a preview are encrypted with: the same at every
/// start, so a browser still stands where it stood after a restart. No
/// secret: nothing in a preview is anyone's.
const PREVIEW_COOKIE_KEY: &str = "storefront preview: a sample shop, nobody's cookies";

async fn preview(args: PreviewArgs) -> anyhow::Result<()> {
    // Bound first: the sample shop asks this very address for its carts
    // and its orders.
    let listener = tokio::net::TcpListener::bind((args.host.as_str(), args.port))
        .await
        .with_context(|| format!("cannot bind {}:{}", args.host, args.port))?;
    let port = listener.local_addr()?.port();
    // An address that listens everywhere is reached on this machine.
    let own_host = match args.host.as_str() {
        "0.0.0.0" => "127.0.0.1".to_owned(),
        "::" | "[::]" => "[::1]".to_owned(),
        host if host.contains(':') && !host.starts_with('[') => format!("[{host}]"),
        host => host.to_owned(),
    };
    let own_url = format!("http://{own_host}:{port}");
    let mut preview = app::preview::pages(
        Preview::at(&own_url)
            .consent_mode(app::CONSENT_MODE)
            .public_url(
                args.public_url
                    .filter(|url| !url.trim().is_empty())
                    .unwrap_or_else(|| own_url.clone()),
            ),
    );
    if let Some(key) = args.stripe_key {
        preview = preview.stripe_key(key);
    }
    let store = Store::preview(preview).await?;
    let cookie_key = cookie_key(Some(PREVIEW_COOKIE_KEY))?;

    tracing::info!("every page, in each state: {own_url}/preview");
    let service = RouterService::new(app::router(store.clone(), cookie_key, Vec::new()))
        .shutdown_timeout(Duration::from_secs(2));
    topcoat::serve_until(listener, service, shutdown_signal()).await?;
    store.shutdown().await;
    Ok(())
}

async fn serve(db: StoreDb, args: ServeArgs) -> anyhow::Result<()> {
    let Some((store_host, _)) = args.store_addr.rsplit_once(':') else {
        anyhow::bail!("STORE_ADDR is not host:port: {:?}", args.store_addr);
    };
    let store_host = store_host.trim_matches(['[', ']']).to_owned();
    // How an amount is written is each request's: its language decides
    // (`Localized`).
    let mut config =
        StoreConfig::new(args.store_addr, args.store_token).consent_mode(app::CONSENT_MODE);
    if let Some(ca) = args.store_tls_ca {
        let server_name = args.store_tls_server_name.unwrap_or(store_host);
        config = config.tls(StoreTls::from_ca_pem(&ca, &server_name)?);
    }
    if let Some(media) = args.store_media_url {
        config = config.media_url(media);
    }
    if let Some(api) = args.store_api_url {
        config = config.api_url(api);
    }
    config = config.public_url(
        args.public_url
            .filter(|url| !url.trim().is_empty())
            .unwrap_or_else(|| format!("http://{}:{}", args.host, args.port)),
    );

    if args.store_cookie_key.is_none() {
        tracing::warn!(
            "STORE_COOKIE_KEY is not set: shopper cookies use a random key and are lost on restart"
        );
    }
    let cookie_key =
        cookie_key(args.store_cookie_key.as_deref()).context("STORE_COOKIE_KEY is not usable")?;

    let trusted_proxies = trusted_proxies(args.trusted_proxies.as_deref().unwrap_or_default())
        .context("TRUSTED_PROXIES is not usable")?;

    // One signal for the whole run: reaching the store can take a while, and
    // being told to stop then must not wait for it.
    let signal = shutdown_signal();
    tokio::pin!(signal);
    let store = tokio::select! {
        store = Store::connect(config, db) => store?,
        () = &mut signal => {
            tracing::info!("stopped before reaching the store");
            return Ok(());
        }
    };

    let listener = tokio::net::TcpListener::bind((args.host.as_str(), args.port))
        .await
        .with_context(|| format!("cannot bind {}:{}", args.host, args.port))?;
    tracing::info!("storefront at http://{}:{}/", args.host, args.port);
    let service = RouterService::new(app::router(store.clone(), cookie_key, trusted_proxies))
        .shutdown_timeout(Duration::from_secs(args.shutdown_timeout));
    topcoat::serve_until(listener, service, async {
        signal.await;
        tracing::info!("shutting down");
    })
    .await?;

    if tokio::time::timeout(STORE_SHUTDOWN_TIMEOUT, store.shutdown())
        .await
        .is_err()
    {
        tracing::warn!("the catalog subscription did not stop in time");
    }
    tracing::info!("stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_cli_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_database_flag_goes_before_or_after_the_subcommand() {
        for args in [
            ["storefront", "--db", "x.db", "migrate"],
            ["storefront", "migrate", "--db", "x.db"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(cli.db, "x.db");
            assert!(matches!(cli.command, Some(Commands::Migrate)));
        }
    }

    #[test]
    fn a_preview_asks_for_no_store() {
        let cli = Cli::try_parse_from(["storefront", "preview", "--port", "4000"]).unwrap();
        let Some(Commands::Preview(args)) = cli.command else {
            panic!("not a preview");
        };
        assert_eq!((args.host.as_str(), args.port), ("127.0.0.1", 4000));
        assert!(args.stripe_key.is_none());
    }

    #[test]
    fn a_port_that_is_not_one_is_refused() {
        let args = ["storefront", "--store-token", "t", "--port", "nope"];
        assert!(ServeArgs::try_parse_from(args).is_err());
    }
}
