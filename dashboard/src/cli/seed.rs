//! `seed`: fills a tenant with a catalogue snapshot, with the server
//! stopped. Makes the tenant when it is missing, loads the categories and
//! products through the catalog's commands (copying their pictures from the
//! snapshot into this node's media directory, or fetching from the shop the
//! ones the snapshot lacks), gives the shop one delivery method and a
//! promo code so a storefront can sell right away, writes and publishes the
//! shop's own pages from a directory of Markdown files when given one, then
//! mints a key for that storefront and prints its settings.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use timada_catalog_import::{Images, ImportOptions, NoImages, Snapshot};
use timada_tenancy::{CreateApiKey, CreateTenant, SCOPE_STORE_CHECKOUT, SCOPE_STORE_READ};

use crate::cluster::{self, Executor};
use crate::config::Config;
use crate::db;
use crate::media::Media;
use crate::media_images::MediaImages;

#[derive(Args, Debug)]
pub struct SeedArgs {
    /// The catalogue to load: a snapshot directory (catalog.json.gz and its
    /// pictures)
    #[arg(long)]
    pub snapshot: PathBuf,
    /// The tenant's name; created when no tenant has its slug
    #[arg(long)]
    pub tenant: String,
    /// The tenant's URL handle; derived from the name when omitted
    #[arg(long)]
    pub slug: Option<String>,
    /// E-mail of a registered user, who owns the tenant when it is created
    #[arg(long)]
    pub owner: String,
    /// Load at most this many products
    #[arg(long)]
    pub limit: Option<usize>,
    /// Leave the pictures out
    #[arg(long)]
    pub skip_images: bool,
    /// Return as soon as the catalogue is in, without bringing the back
    /// office's catalogue and pages lists up to date: `serve` does that on
    /// start, so a storefront can be started right away
    #[arg(long)]
    pub no_catch_up: bool,
    /// Pictures copied or fetched at once
    #[arg(long, default_value_t = 8)]
    pub concurrency: usize,
    /// Where the shop's storefront is reached, as its mails link to it
    #[arg(long)]
    pub storefront_url: Option<String>,
    /// Do not mint a storefront key
    #[arg(long)]
    pub no_key: bool,
    /// A directory of the shop's own pages, one Markdown file each, published
    /// under the file's name (see `read_pages`); a page whose address is
    /// taken already is left alone. A directory in it named after a
    /// language (`de`) holds the same pages worded in that language
    #[arg(long)]
    pub pages: Option<PathBuf>,
    /// Registers the owner with this password when no user has their
    /// address yet, without mailing a code: for a throwaway platform (the
    /// load test's), never a real one
    #[arg(long)]
    pub owner_password: Option<String>,
    /// Links the shop to a test company, registered once, unless it already
    /// sells as one: what its invoices and AliExpress connection need, for a
    /// development platform, never a real one
    #[arg(long)]
    pub test_company: bool,
    /// Makes the shop sell for pretend: the test company and the Stripe test
    /// keys of `TEST_PAYMENTS`, for a stand-in for Stripe (the load test's)
    #[arg(long, conflicts_with = "stripe_file")]
    pub test_payments: bool,
    /// Connects the shop to the Stripe account of this TOML file, over any
    /// it has: `publishable_key`, `secret_key` and `webhook_secret`. Keep the
    /// file out of git, as `*.local.toml` is
    #[arg(long)]
    pub stripe_file: Option<PathBuf>,
    /// Also write the storefront's settings it prints to this file, for a
    /// script, or a snapshot to keep (`snapshot save --also`)
    #[arg(long)]
    pub env_file: Option<PathBuf>,
}

/// The delivery method and the code the seeded shop opens with, the code
/// announced in the storefront's top bar.
const SHIPPING_METHOD: &str = "Livraison avec suivi";
const SHIPPING_CENTS: u64 = 490;
const FREE_ABOVE_CENTS: u64 = 6_500;
const SHIPPING_COUNTRIES: &[&str] = &["FR", "BE", "CH"];
const PROMO_CODE: &str = "BIENVENUE10";
/// Basis points: 10 %.
const PROMO_PERCENT: u32 = 1_000;
/// How long the seed waits for the other nodes of a cluster to answer.
const PEERS_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
/// The keys `--test-payments` connects: what the stand-in for Stripe the
/// load test runs signs its webhooks with.
const TEST_PUBLISHABLE_KEY: &str = "pk_test_load";
const TEST_SECRET_KEY: &str = "sk_test_load";
const TEST_WEBHOOK_SECRET: &str = "whsec_load";

pub async fn seed(config: Config, args: SeedArgs) -> Result<()> {
    super::refuse_if_serving(&config).await?;
    // Before the long part: a catalogue takes a while to find out about these.
    let stripe = if args.test_payments {
        Some(StripeKeys {
            publishable_key: TEST_PUBLISHABLE_KEY.into(),
            secret_key: TEST_SECRET_KEY.into(),
            webhook_secret: TEST_WEBHOOK_SECRET.into(),
        })
    } else {
        args.stripe_file
            .as_deref()
            .map(StripeKeys::read)
            .transpose()?
    };
    if stripe.is_some() {
        crate::seal::payments_sealer(&config)
            .context("connecting Stripe needs payments enabled (a [payments] section)")?;
    }
    let snapshot = Snapshot::read(&args.snapshot)?;
    let pictures = snapshot.images().count();
    tracing::info!(
        source = %snapshot.source,
        categories = snapshot.categories.len(),
        products = snapshot.products.len(),
        pictures,
        pictures_in_snapshot = snapshot.images().filter(|i| i.file.is_some()).count(),
        "snapshot read"
    );
    super::migrate(config.clone()).await?;

    let store = db::open_store(&config.database.path).await?;
    // One certificate for the node and the pictures copied to the others.
    let tls = cluster::node_tls(config.cluster.as_ref())?;
    let (cluster, platform, _) = cluster::open(
        config.cluster.as_ref(),
        tls.clone(),
        config.server.work_group.as_deref(),
        &config.server.also_works_for,
        config.server.also_works_for_ungrouped,
        &config.database.path,
        store.clone(),
    )
    .await?;
    let store_db = db::Db::from(store);
    let peers =
        crate::peers::Peers::from_cluster(config.cluster.as_ref(), tls.as_ref())?.map(Arc::new);
    let media = Arc::new(Media::open(&config.media, peers)?);

    cluster.until_confirmed(PEERS_WAIT).await?;

    // The owner, by the address they registered with.
    let identity =
        timada_identity::Command::new(platform.clone(), crate::seal::email_codes(&config).0);
    let email = timada_identity::normalize_email(&args.owner)
        .map_err(|_| anyhow::anyhow!("{:?} is not an e-mail address", args.owner))?;
    ensure!(
        !config.auth.root.has_email(&email),
        "{email} is the root account's address: a shop is owned by a registered user"
    );
    // The first read waits for a quorum, which a node just opened may not
    // reach until it hears from its peers.
    let started = tokio::time::Instant::now();
    let registered = loop {
        match identity.load_email_account(&email).await {
            Ok(account) => break account.is_some(),
            Err(err) if started.elapsed() < PEERS_WAIT => {
                tracing::info!(%err, "waiting for the other nodes");
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            Err(err) => return Err(err),
        }
    };
    if let Some(password) = &args.owner_password
        && !registered
    {
        register_owner(&identity, &email, password).await?;
    }
    let account = identity
        .load_email_account(&email)
        .await?
        .with_context(|| format!("no user is registered with {email}: register first"))?;
    let owner = identity
        .load_user(&account.user_id)
        .await?
        .context("the owner's account was deleted")?;

    // The tenant, made unless it is there.
    let tenancy = timada_tenancy::Command(platform.clone());
    let slug = args
        .slug
        .clone()
        .unwrap_or_else(|| timada_tenancy::slugify(&args.tenant));
    let tenant = match tenancy.load_tenant_by_slug(&slug).await? {
        Some(tenant) => {
            ensure!(!tenant.is_offline(), "tenant {slug} is suspended");
            ensure!(
                tenant.members.contains_key(&owner.id),
                "{email} is not a member of tenant {slug}"
            );
            tracing::info!(%slug, "tenant exists");
            tenant
        }
        None => {
            let tenant = tenancy
                .create_tenant(CreateTenant {
                    name: args.tenant.clone(),
                    owner_user_id: owner.id.clone(),
                })
                .await?;
            ensure!(
                tenant.slug == slug,
                "the tenant got slug {} instead of {slug}: pass --slug",
                tenant.slug
            );
            tracing::info!(%slug, id = %tenant.id, "tenant created");
            tenant
        }
    };
    if args.test_company || args.test_payments {
        test_company(&tenancy, &tenant, &owner.id).await?;
    }
    // So the back office lists them right away.
    timada_tenancy::read_model_subscription::<Executor>(store_db.clone())
        .run_once(&platform)
        .await?;

    let executor = platform.clone();

    let images: Arc<dyn Images> = if args.skip_images {
        Arc::new(NoImages)
    } else {
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        // The operator names the snapshot: its addresses may be anywhere.
        Arc::new(MediaImages::new(
            reqwest::Client::builder()
                .user_agent("timada-dashboard seed")
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            media.clone(),
            &tenant,
            false,
            Arc::new(crate::media::Quota::new(
                store_db.clone(),
                config.media.default_quota(),
            )),
        ))
    };
    let report = timada_catalog_import::import(
        &timada_catalog::Command::new(executor.clone(), &tenant.id),
        &owner.id,
        &snapshot,
        images,
        &ImportOptions {
            limit: args.limit,
            concurrency: args.concurrency,
            ..Default::default()
        },
    )
    .await?;
    for warning in &report.warnings {
        tracing::warn!("{warning}");
    }
    tracing::info!(
        categories_created = report.categories_created,
        categories_skipped = report.categories_skipped,
        products_created = report.products_created,
        products_skipped = report.products_skipped,
        variants = report.variants,
        pictures = report.images,
        warnings = report.warnings.len(),
        "catalogue loaded"
    );

    open_shop(
        &executor,
        &tenant.id,
        &owner.id,
        args.storefront_url.as_deref(),
    )
    .await?;
    // So the catalogue pages show the products without waiting for `serve`,
    // unless the operator would rather not wait for this.
    if !args.no_catch_up {
        timada_catalog::read_model_subscription::<Executor>(store_db.clone())
            .run_once(&platform)
            .await?;
    }

    if let Some(stripe) = &stripe {
        connect_stripe(&config, &tenancy, &executor, &tenant.id, &owner.id, stripe).await?;
    }

    if let Some(dir) = &args.pages {
        let pages = timada_pages::Command::new(executor.clone(), &tenant.id);
        let (created, skipped, marked) = seed_pages(&pages, &owner.id, dir).await?;
        tracing::info!(
            created,
            skipped,
            marked,
            "pages loaded, as placeholders to write over"
        );
        let (translated, kept, marked) = seed_page_translations(&pages, &owner.id, dir).await?;
        tracing::info!(
            translated,
            kept,
            marked,
            "pages worded in other languages, as placeholders to write over"
        );
        if !args.no_catch_up {
            timada_pages::read_model_subscription::<Executor>(store_db.clone())
                .run_once(&platform)
                .await?;
        }
    }

    let key = if args.no_key {
        None
    } else {
        Some(
            tenancy
                .create_api_key(
                    &owner.id,
                    CreateApiKey {
                        tenant_id: tenant.id.clone(),
                        label: "Storefront (seed)".into(),
                        scopes: vec![SCOPE_STORE_READ.into(), SCOPE_STORE_CHECKOUT.into()],
                    },
                    crate::auth::now(),
                )
                .await?,
        )
    };

    cluster.shutdown().await;

    let mut settings = Vec::new();
    if let Some(key) = key {
        settings.push(format!("STORE_TOKEN={}", key.token));
        settings.push(format!("STORE_MEDIA_URL={}", media.tenant_url(&tenant.id)));
        settings.push(format!(
            "STORE_API_URL={}",
            config.server.url.trim_end_matches('/')
        ));
    }
    // The address `stripe listen` forwards to ends with this id.
    settings.push(format!("STORE_TENANT_ID={}", tenant.id));
    // The command's answer, for the shell that runs the storefront.
    for line in &settings {
        println!("{line}");
    }
    if let Some(file) = &args.env_file {
        std::fs::write(file, settings.join("\n") + "\n")
            .with_context(|| format!("cannot write {}", file.display()))?;
    }
    Ok(())
}

/// Registers `email` as a user with `password`, issuing and burning the
/// registration code in place of the mail that would carry it.
async fn register_owner(
    identity: &timada_identity::Command<Executor>,
    email: &str,
    password: &str,
) -> Result<()> {
    let now = crate::auth::now();
    let issued = identity
        .issue_email_code(
            email,
            timada_identity::ChallengePurpose::Register,
            None,
            now,
        )
        .await?;
    identity
        .register_with_password(
            timada_identity::RegisterWithPassword {
                email: issued.email,
                code: issued.code,
                password_hash: timada_identity::hash_password(password).await?,
                context: timada_identity::LoginContext::default(),
            },
            now,
        )
        .await?;
    tracing::info!(%email, "owner registered");
    Ok(())
}

/// The test company the shop sells as, registered once. A shop that already
/// sells as a company keeps it.
async fn test_company(
    tenancy: &timada_tenancy::Command<Executor>,
    tenant: &timada_tenancy::TenantState,
    owner_id: &str,
) -> Result<()> {
    if tenant.company.is_some() {
        return Ok(());
    }
    let identity = timada_tenancy::LegalIdentity {
        legal_name: "Test Shop SAS".into(),
        legal_form: "SAS".into(),
        siret: "12002701600092".into(),
        line1: "1 rue de la Paix".into(),
        postal_code: "75002".into(),
        city: "Paris".into(),
        country: "FR".into(),
        contact_email: "shop@example.org".into(),
        vat_number: Some("FR85120027016".into()),
        ..Default::default()
    };
    let company_id = match tenancy.load_company_siren(identity.siren()).await? {
        Some(siren) if !siren.released => siren.company_id,
        _ => tenancy.create_company(owner_id, identity).await?.id,
    };
    tenancy
        .link_tenant(owner_id, &company_id, &tenant.id, None)
        .await?;
    tracing::info!(%company_id, "test company linked");
    Ok(())
}

/// A Stripe account's keys, deliberately not `Debug`: they stay out of logs.
#[derive(serde::Deserialize)]
struct StripeKeys {
    publishable_key: String,
    secret_key: String,
    webhook_secret: String,
}

impl StripeKeys {
    /// Reads and checks a `--stripe-file`, as the payments page checks what
    /// is pasted in, without asking Stripe.
    fn read(path: &std::path::Path) -> Result<Self> {
        let keys: Self = config::Config::builder()
            .add_source(config::File::from(path))
            .build()
            .and_then(config::Config::try_deserialize)
            .with_context(|| format!("cannot read {}", path.display()))?;
        keys.check()
            .with_context(|| format!("{} is not a Stripe account's keys", path.display()))?;
        Ok(keys)
    }

    fn check(&self) -> Result<()> {
        ensure!(
            self.publishable_key.trim().starts_with("pk_"),
            "publishable_key must start with pk_"
        );
        let secret_key = self.secret_key.trim();
        ensure!(
            secret_key.starts_with("sk_") || secret_key.starts_with("rk_"),
            "secret_key must start with sk_ or rk_"
        );
        ensure!(
            self.webhook_secret.trim().starts_with("whsec_"),
            "webhook_secret must start with whsec_"
        );
        Ok(())
    }
}

/// The keys, sealed as the payments page seals them; then the setup the
/// storefront reads, as the payments subscription would write it.
async fn connect_stripe(
    config: &Config,
    tenancy: &timada_tenancy::Command<Executor>,
    executor: &Executor,
    tenant_id: &str,
    owner_id: &str,
    keys: &StripeKeys,
) -> Result<()> {
    let sealer = crate::seal::payments_sealer(config)
        .context("connecting Stripe needs payments enabled (a [payments] section)")?;
    let publishable_key = keys.publishable_key.trim();
    tenancy
        .configure_payments(
            owner_id,
            tenant_id,
            timada_tenancy::ConfigurePayments {
                provider: timada_orders::PROVIDER_STRIPE.into(),
                publishable_key: publishable_key.into(),
                secret_key_sealed: sealer.seal_for(tenant_id, keys.secret_key.trim())?,
                webhook_secret_sealed: sealer.seal_for(tenant_id, keys.webhook_secret.trim())?,
            },
        )
        .await?;
    timada_orders::Command::new(executor.clone(), tenant_id)
        .set_payment_method(
            crate::payments::DASHBOARD_ACTOR,
            Some(timada_orders::PaymentSetup {
                provider: timada_orders::PROVIDER_STRIPE.into(),
                publishable_key: publishable_key.into(),
            }),
        )
        .await?;
    // The address `stripe listen` forwards to ends with this id.
    tracing::info!(%tenant_id, "Stripe connected");
    Ok(())
}

/// What a storefront needs to sell what was loaded: a way to deliver, the
/// address it is reached at and the code the shop advertises. Each is
/// left alone when the shop already has it.
async fn open_shop(
    executor: &Executor,
    tenant_id: &str,
    actor: &str,
    storefront_url: Option<&str>,
) -> Result<()> {
    let orders = timada_orders::Command::new(executor.clone(), tenant_id);
    let has_method = orders
        .load_shipping_methods()
        .await?
        .is_some_and(|state| state.methods.iter().any(|m| m.name == SHIPPING_METHOD));
    if !has_method {
        orders
            .add_shipping_method(
                actor,
                timada_orders::NewShippingMethod {
                    name: SHIPPING_METHOD.into(),
                    price_cents: SHIPPING_CENTS,
                    currency: "EUR".into(),
                    countries: SHIPPING_COUNTRIES.iter().map(|c| (*c).to_owned()).collect(),
                    free_above_cents: Some(FREE_ABOVE_CENTS),
                },
            )
            .await?;
        tracing::info!(method = SHIPPING_METHOD, "delivery method added");
    }
    if let Some(url) = storefront_url {
        orders.set_storefront_address(actor, Some(url)).await?;
    }
    let discounts = timada_discounts::Command::new(executor.clone(), tenant_id);
    if discounts.load_discount_by_code(PROMO_CODE).await?.is_none() {
        discounts
            .create_discount(
                actor,
                timada_discounts::CreateDiscount {
                    code: PROMO_CODE.into(),
                    value: timada_discounts::DiscountValue::Percent(PROMO_PERCENT),
                    starts_at: None,
                    ends_at: None,
                    max_uses: None,
                    once_per_email: false,
                },
            )
            .await?;
        tracing::info!(code = PROMO_CODE, "promo code added");
    }
    let pages = timada_pages::Command::new(executor.clone(), tenant_id);
    if pages.announcements().await?.is_empty() {
        pages
            .add_announcement(
                actor,
                timada_pages::NewAnnouncement {
                    text: format!("-10% maintenant avec le code **{PROMO_CODE}**"),
                    starts_at: None,
                    ends_at: None,
                },
            )
            .await?;
        tracing::info!(code = PROMO_CODE, "promo code announced");
    }
    Ok(())
}

/// One page of a `--pages` directory.
#[derive(Debug, Default, PartialEq, Eq)]
struct SeedPage {
    slug: String,
    title: String,
    meta_title: String,
    meta_description: String,
    body: String,
}

/// Reads the pages of a directory: each `{slug}.md` opens with a header
/// between `---` lines of `key: value` (`title`, required; `meta_title`,
/// and `meta_description`), and the
/// Markdown body follows. In file-name order.
fn read_pages(dir: &std::path::Path) -> Result<Vec<SeedPage>> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let slug = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default()
                .to_owned();
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            parse_page(slug, &text).with_context(|| format!("in {}", path.display()))
        })
        .collect()
}

fn parse_page(slug: String, text: &str) -> Result<SeedPage> {
    let Some(rest) = text.strip_prefix("---\n") else {
        bail!("a page opens with a `---` header");
    };
    let Some((header, body)) = rest.split_once("\n---\n") else {
        bail!("the header ends with a `---` line");
    };
    let mut page = SeedPage {
        slug,
        body: body.trim().to_owned(),
        ..Default::default()
    };
    for line in header.lines().filter(|line| !line.trim().is_empty()) {
        let Some((key, value)) = line.split_once(':') else {
            bail!("{line:?} is not `key: value`");
        };
        let value = value.trim().to_owned();
        match key.trim() {
            "title" => page.title = value,
            "meta_title" => page.meta_title = value,
            "meta_description" => page.meta_description = value,
            other => bail!("unknown header {other:?}"),
        }
    }
    ensure!(!page.title.is_empty(), "a page has a title");
    Ok(page)
}

/// Writes and publishes the pages of `dir`, leaving alone those whose
/// address is taken: how many it created, skipped, and marked among those
/// skipped. What it writes says what to write, in the main language as in
/// the others ([`seed_page_translations`]): it is marked a placeholder, so
/// the back office and the writer tell it from the merchant's own text
/// (#1119). A page an earlier run left unmarked that still reads as its
/// file is marked by this one.
async fn seed_pages(
    pages: &timada_pages::Command<Executor>,
    actor: &str,
    dir: &std::path::Path,
) -> Result<(usize, usize, usize)> {
    let (mut created, mut skipped, mut marked) = (0, 0, 0);
    for page in read_pages(dir)? {
        if let Some(held) = pages.load_page_by_slug(&page.slug).await? {
            let as_the_file = held.title == page.title.trim()
                && timada_pages::normalize_body(&page.body).is_ok_and(|body| held.body == body);
            if as_the_file && !pages.page_is_placeholder(&held).await? {
                pages.mark_page_placeholder(actor, &held.id).await?;
                marked += 1;
            }
            skipped += 1;
            continue;
        }
        let id = pages
            .create_page(
                actor,
                timada_pages::CreatePage {
                    slug: page.slug.clone(),
                    title: page.title,
                    body: page.body,
                },
            )
            .await?;
        pages
            .set_page_seo(actor, &id, &page.meta_title, &page.meta_description)
            .await?;
        pages.publish_page(actor, &id).await?;
        pages.mark_page_placeholder(actor, &id).await?;
        created += 1;
    }
    Ok((created, skipped, marked))
}

/// The directories of `dir` named after a language a shop may pick, with
/// the code each is named after: where the pages worded in that language
/// are. In the order of their names.
fn language_directories(dir: &std::path::Path) -> Result<Vec<(String, PathBuf)>> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.to_owned();
            timada_core::languages::is_language(&name).then_some((name, path))
        })
        .collect();
    found.sort();
    Ok(found)
}

/// Words the pages of `dir` in each language it has a directory for, from
/// the file of the same name there: ready for the day the shop is read in
/// that language, which it need not be yet. What it writes says what to
/// write, and is marked a placeholder for the back office to tell from
/// the merchant's own text. A page the shop does not have, and one already
/// worded in the language, are left alone; one that still reads as the
/// file does and is not marked (an earlier run's, from before the mark or
/// stopped short of it) is marked. How many it worded, left, and marked
/// among those left.
async fn seed_page_translations(
    pages: &timada_pages::Command<Executor>,
    actor: &str,
    dir: &std::path::Path,
) -> Result<(usize, usize, usize)> {
    let (mut translated, mut kept, mut marked) = (0, 0, 0);
    let kind = timada_pages::TextKind::Page;
    for (language, dir) in language_directories(dir)? {
        for page in read_pages(&dir)? {
            let Some(held) = pages.load_page_by_slug(&page.slug).await? else {
                kept += 1;
                continue;
            };
            if let Some(worded) = pages
                .load_text_translation(kind, &held.id, &language)
                .await?
            {
                if !worded.placeholder && reads_as_the_file(&worded, &page) {
                    pages
                        .mark_text_placeholder(actor, kind, &held.id, &language)
                        .await?;
                    marked += 1;
                }
                kept += 1;
                continue;
            }
            let slug = page.slug;
            pages
                .translate_text(
                    actor,
                    kind,
                    &held.id,
                    &language,
                    timada_pages::TextTranslation {
                        title: page.title,
                        slug: None,
                        summary: String::new(),
                        body: page.body,
                        meta_title: page.meta_title,
                        meta_description: page.meta_description,
                    },
                )
                .await
                .with_context(|| format!("the page {slug} in {language}"))?;
            pages
                .mark_text_placeholder(actor, kind, &held.id, &language)
                .await
                .with_context(|| format!("the page {slug} in {language}"))?;
            translated += 1;
        }
    }
    Ok((translated, kept, marked))
}

/// Whether a translation still holds the title and the text of the seed
/// file it came from, as the shop keeps them.
fn reads_as_the_file(worded: &timada_pages::TextTranslationState, page: &SeedPage) -> bool {
    worded.title == page.title.trim()
        && timada_pages::normalize_body(&page.body).is_ok_and(|body| worded.body == body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stripe_file_is_checked_as_the_payments_page_checks_the_form() {
        let keys = |publishable_key: &str, secret_key: &str, webhook_secret: &str| StripeKeys {
            publishable_key: publishable_key.into(),
            secret_key: secret_key.into(),
            webhook_secret: webhook_secret.into(),
        };
        assert!(keys("pk_test_a", " sk_test_b\n", "whsec_c").check().is_ok());
        assert!(keys("pk_test_a", "rk_test_b", "whsec_c").check().is_ok());
        assert!(keys("sk_test_b", "sk_test_b", "whsec_c").check().is_err());
        assert!(keys("pk_test_a", "pk_test_a", "whsec_c").check().is_err());
        assert!(keys("pk_test_a", "sk_test_b", "sk_test_b").check().is_err());
    }

    #[tokio::test]
    async fn a_seeded_translation_is_a_placeholder_until_it_is_written_over() {
        let dir = std::env::temp_dir().join(format!("timada-seed-{}", ulid::Ulid::generate()));
        let file = |path: &str, title: &str, body: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("---\ntitle: {title}\n---\n{body}\n")).unwrap();
        };
        file("mentions-legales.md", "Mentions légales", "Qui vend.");
        file("cgv.md", "Conditions de vente", "Le contrat.");
        file("de/mentions-legales.md", "Impressum", "Wer verkauft.");
        file("de/cgv.md", "AGB", "Der Vertrag.");
        let store = evento::Evento::new(evento::Turso::in_memory_concurrent().await.unwrap());
        let pages = timada_pages::Command::new(store, "shop");
        let kind = timada_pages::TextKind::Page;
        seed_pages(&pages, "owner", &dir).await.unwrap();
        let notice = pages
            .load_page_by_slug("mentions-legales")
            .await
            .unwrap()
            .unwrap();
        let terms = pages.load_page_by_slug("cgv").await.unwrap().unwrap();
        // One an earlier run wrote, before placeholders were marked, and
        // one the merchant wrote over since.
        let text = |title: &str, body: &str| timada_pages::TextTranslation {
            title: title.to_owned(),
            body: body.to_owned(),
            ..Default::default()
        };
        pages
            .translate_text(
                "owner",
                kind,
                &notice.id,
                "de",
                text("Impressum", "Wer verkauft."),
            )
            .await
            .unwrap();
        pages
            .translate_text(
                "owner",
                kind,
                &terms.id,
                "de",
                text("AGB", "Muster GmbH verkauft."),
            )
            .await
            .unwrap();
        assert_eq!(
            seed_page_translations(&pages, "owner", &dir).await.unwrap(),
            (0, 2, 1)
        );
        let held = async |id: &str| {
            pages
                .load_text_translation(kind, id, "de")
                .await
                .unwrap()
                .unwrap()
                .placeholder
        };
        assert!(held(&notice.id).await);
        assert!(!held(&terms.id).await);
        // Marked once.
        assert_eq!(
            seed_page_translations(&pages, "owner", &dir).await.unwrap(),
            (0, 2, 0)
        );

        // A page with no wording yet is worded and marked at once.
        pages
            .drop_text_translation("owner", kind, &terms.id, "de")
            .await
            .unwrap();
        assert_eq!(
            seed_page_translations(&pages, "owner", &dir).await.unwrap(),
            (1, 1, 0)
        );
        assert!(held(&terms.id).await);

        // The main language's pages are a seed's words too (#1119): marked
        // when written, until the merchant writes over them, and by a later
        // run for one an earlier run left unmarked.
        let seeded = async |slug: &str| {
            let page = pages.load_page_by_slug(slug).await.unwrap().unwrap();
            pages.page_is_placeholder(&page).await.unwrap()
        };
        assert!(seeded("mentions-legales").await);
        assert!(seeded("cgv").await);
        pages
            .edit_page(
                "owner",
                &terms.id,
                "Conditions de vente",
                "Muster SARL vend.",
            )
            .await
            .unwrap();
        assert!(!seeded("cgv").await);
        assert_eq!(seed_pages(&pages, "owner", &dir).await.unwrap(), (0, 2, 0));
        assert!(
            !seeded("cgv").await,
            "the merchant's text is not marked again"
        );
        let earlier = pages
            .create_page(
                "owner",
                timada_pages::CreatePage {
                    slug: "retours".into(),
                    title: "Retours".into(),
                    body: "Comment rendre.".into(),
                },
            )
            .await
            .unwrap();
        file("retours.md", "Retours", "Comment rendre.");
        assert!(!seeded("retours").await);
        assert_eq!(seed_pages(&pages, "owner", &dir).await.unwrap(), (0, 3, 1));
        assert!(seeded("retours").await);
        let _ = earlier;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_page_file_is_a_header_and_markdown() {
        let page = parse_page(
            "cgv".into(),
            "---\ntitle: Conditions : vente\nmeta_description: Les règles.\n---\n## Prix\n\nEn euros.\n",
        )
        .unwrap();
        assert_eq!(
            page,
            SeedPage {
                slug: "cgv".into(),
                title: "Conditions : vente".into(),
                meta_title: String::new(),
                meta_description: "Les règles.".into(),
                body: "## Prix\n\nEn euros.".into(),
            }
        );
        assert!(parse_page("x".into(), "no header").is_err());
        assert!(parse_page("x".into(), "---\nmeta_title: T\n---\nbody").is_err());
    }

    #[test]
    fn the_storefront_pages_read() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../storefront/pages");
        let pages = read_pages(&dir).unwrap();
        assert_eq!(pages.len(), 6);
        assert!(
            pages
                .iter()
                .all(|page| timada_pages::normalize_slug(&page.slug).is_ok())
        );
        // Each language the storefront speaks besides French words the
        // same six pages, under the same names.
        let slugs = |pages: &[SeedPage]| -> Vec<String> {
            pages.iter().map(|page| page.slug.clone()).collect()
        };
        let worded = language_directories(&dir).unwrap();
        assert_eq!(
            worded
                .iter()
                .map(|(code, _)| code.as_str())
                .collect::<Vec<_>>(),
            ["de", "en", "es", "it", "nl"]
        );
        for (language, dir) in worded {
            let theirs = read_pages(&dir).unwrap();
            assert_eq!(slugs(&theirs), slugs(&pages), "{language}");
            for (page, french) in theirs.iter().zip(&pages) {
                assert_ne!(page.title, french.title, "{language} {}", page.slug);
                assert!(
                    timada_pages::normalize_seo(&page.meta_title, &page.meta_description).is_ok(),
                    "{language} {}",
                    page.slug
                );
            }
        }
    }
}
