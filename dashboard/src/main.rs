mod account_invitation_mails;
mod ads_passes;
mod aliexpress;
mod app;
mod auth;
mod authz;
mod automations;
mod best_sellers;
mod campaigns;
mod checkpoints;
mod cli;
mod code_mails;
mod components;
mod db;
mod export;
mod feed;
mod hold_reminders;
mod idle_carts;
mod invitation_mails;
mod invoicing;
mod launch_path;
mod mail;
mod mail_fault;
mod mailroom;
mod margins;
mod mcp;
mod merchant_notices;
mod merchant_passes;
mod message_keys;
mod message_notifications;
mod meta_conversions;
mod metrics;
mod newsletter;
mod newsletter_confirmations;
mod newsletter_keys;
mod newsletter_sends;
mod order_mails;
mod peer_port;
mod promotions;
mod proposals;
mod read_only_store;
mod readiness;
mod research;
mod review_requests;
mod sales_report;
mod sales_tax;
mod scheduled_exports;
mod search_passes;
mod shop_mail;
mod shopper_erasure;
mod shopper_keys;
mod store_api;
mod store_carts;
mod store_copy;
mod study_shop;
mod tuning;
mod ui;
mod vies;
mod writer;

use anyhow::Result;
use clap::{Parser, Subcommand};
// What every area shares lives in the kernel crate, below this one (#893).
// Named here so the areas go on reaching it as `crate::…`, as they did
// while it was this crate's own.
use timada_dashboard_kernel::{
    cluster, config, ecb, key_vault, keywords, live, net, peers, rate_limit, reads, saga_fault,
    seal, workers,
};
// The areas that left this crate for one of their own (#894), under the
// names they had here.
use timada_dashboard_google as google;
use timada_dashboard_media::{self as media, images as media_images};
use timada_dashboard_payments as payments;
use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt, util::SubscriberInitExt};

use crate::config::Config;

/// Timada dashboard
#[derive(Parser)]
#[command(name = "timada-dashboard", about = "Timada back-office", long_about = None)]
struct Cli {
    /// Configuration file. Omitted: built-in defaults plus TIMADA__* environment variables.
    #[arg(long, global = true, env = "TIMADA_CONFIG")]
    config: Option<String>,

    /// Defaults to `serve`, so `topcoat dev` (which passes no arguments) works.
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the HTTP server
    Serve {
        /// Bind address (overrides server.host)
        #[arg(long)]
        host: Option<String>,

        /// Port (overrides server.port)
        #[arg(long)]
        port: Option<u16>,
    },
    /// Create the databases if needed and apply pending migrations
    Migrate,
    /// Mark the store for a copy from another node at the next start (server
    /// stopped): after the other nodes gave this one up, a lost store file,
    /// or a node left out when the cluster began again from one node's copy
    Rejoin(cli::RejoinArgs),
    /// Empty a read model and forget its cursor (server stopped); the next
    /// start fills it again from the store before serving
    Rebuild(cli::RebuildArgs),
    /// Load a catalogue snapshot into a tenant (server stopped), then print
    /// the settings of a storefront for it
    Seed(cli::SeedArgs),
    /// Keep the platform (store, read models, pictures, shopper keys) in a
    /// directory, or put a kept one back (server stopped)
    Snapshot(cli::SnapshotArgs),
    /// Read AliExpress's lists of places again, into the file the build embeds
    AliexpressPlaces(cli::AliexpressPlacesArgs),
    /// Ask the keyword source for a seed's keywords and print them with what
    /// the call cost, or list the countries it has keywords for
    Keywords(cli::KeywordsArgs),
    /// Read a password on the standard input and print its hash, for
    /// `auth.root.password_hash` (needs no configuration)
    HashPassword,
    /// Drop the databases and recreate them from scratch (debug builds only)
    #[cfg(debug_assertions)]
    Reset,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // Makes a value the configuration needs, so it runs without one.
    if matches!(cli.command, Some(Commands::HashPassword)) {
        return cli::hash_password().await;
    }
    let config = Config::load(cli.config.as_deref())?;

    init_tracing(&config.monitoring)?;

    match cli.command.unwrap_or(Commands::Serve {
        host: None,
        port: None,
    }) {
        Commands::Serve { host, port } => cli::serve(config, host, port).await,
        Commands::Migrate => cli::migrate(config).await,
        Commands::Rejoin(args) => cli::rejoin(config, args).await,
        Commands::Rebuild(args) => cli::rebuild(config, args).await,
        Commands::Seed(args) => cli::seed(config, args).await,
        Commands::Snapshot(args) => cli::snapshot(config, args).await,
        Commands::AliexpressPlaces(args) => cli::aliexpress_places(config, args).await,
        Commands::Keywords(args) => cli::keywords(config, args).await,
        Commands::HashPassword => cli::hash_password().await,
        #[cfg(debug_assertions)]
        Commands::Reset => cli::reset(config).await,
    }
}

fn init_tracing(monitoring: &config::MonitoringConfig) -> Result<()> {
    let env_filter = EnvFilter::new(&monitoring.log_level);
    if monitoring.log_json {
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .json()
                    .flatten_event(true)
                    .with_target(monitoring.log_target)
                    .with_line_number(monitoring.log_line_number)
                    .with_filter(env_filter),
            )
            .try_init()?;
    } else {
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(monitoring.log_target)
                    .with_line_number(monitoring.log_line_number)
                    .with_filter(env_filter),
            )
            .try_init()?;
    }
    Ok(())
}
