//! The topcoat router. This module maps to `/`; child modules add paths.

pub mod admin;
pub mod aliexpress;
pub mod auth;
pub mod companies;
pub mod feeds;
pub mod google;
mod graft;
pub mod invitations;
pub mod live;
pub mod mcp;
pub mod research;
pub(crate) mod server_errors;
pub mod spike_link;
pub mod store;
pub mod stripe;
pub mod t;
pub mod tenants;
pub mod ui;
pub mod unavailable;

use std::sync::Arc;
use std::time::Duration;

use timada_tenancy::tenants_of_user;
use topcoat::{
    Result,
    asset::{AssetBundle, RouterBuilderAssetExt},
    context::{BaseUrl, Cx, context},
    cookie::{CookieLayer, Key},
    icon::icon,
    router::{
        Body, BodyLimit, LayerFn, LayerFuture, Method, Next, RouteFn, Router, TrustedProxies, href,
        page, query_params,
    },
    runtime::RuntimeLayer,
    session::SessionLifetime,
    view::{View, attributes, class, view},
};
use webauthn_rs::prelude::Webauthn;

use crate::auth::oidc::Providers;
use crate::authz::Authorizer;
use crate::cluster::Cluster;
use crate::cluster::{Executor, LocalReads};
use crate::components::avatar::{AvatarSize, avatar, avatar_fallback};
use crate::components::badge::{BadgeVariant, badge};
use crate::components::button::{ButtonSize, ButtonVariant, button_variants};
use crate::components::card::CARD;
use crate::config::Config;
use crate::db::Db;
use crate::key_vault::KeyVault;
use crate::mail::PlatformMailer;
use crate::media::{MEDIA_ROUTE, Media, media_route};
use crate::rate_limit::RateLimiter;
use crate::store_api::StoreConnections;
use crate::ui::chrome::initials;
use crate::ui::{Shell, Tone, document, empty_state, icons, notice, status_badge};

/// The key of the links that stop a shop's automated mails, when the
/// operator gave a secret ([`crate::seal::opt_out_key`]).
#[derive(Clone, Copy, Debug)]
pub struct OptOutLinks(pub Option<crate::seal::OptOutKey>);

/// What the scenarios' webhook steps are sealed and signed with, when the
/// operator gave a secret ([`crate::seal::webhook_keys`]), and whether a step
/// may name a host of this machine (`mail.allow_private_hosts`).
#[derive(Clone, Debug)]
pub struct WebhookSealing(pub Option<crate::seal::WebhookKeys>, pub bool);

/// What seals a shop's Conversions API token, when the operator gave a
/// secret ([`crate::seal::meta_sealer`]).
#[derive(Clone, Debug)]
pub struct ConversionsSealing(pub Option<crate::seal::Sealer>);

/// Everything the pages reach through the app context.
pub struct Services {
    pub executor: Executor,
    /// The same store read from this node's file, for what every request
    /// asks first (`crate::reads`).
    pub local: LocalReads,
    /// The read models in the store's database.
    pub db: Db,
    pub providers: Providers,
    pub webauthn: Webauthn,
    pub mailer: PlatformMailer,
    /// The consensus node, for the cluster page.
    pub cluster: Arc<Cluster>,
    pub authorizer: Arc<Authorizer>,
    /// Where the product pictures are kept and served from.
    pub media: Arc<Media>,
    /// How much disk a tenant's pictures may take.
    pub quota: Arc<crate::media::Quota>,
    /// Where the keys personal data is sealed under are kept.
    pub keys: Arc<KeyVault>,
    /// How often each client has been let through the limits, here and on
    /// the other nodes.
    pub limits: Arc<RateLimiter>,
    /// What checks the mailed codes of the platform's users and of the shops'
    /// shoppers.
    pub email_codes: crate::seal::EmailCodes,
    pub shopper_codes: crate::seal::ShopperCodes,
    /// What derives the invitation links' tokens.
    pub invitation_tokens: crate::seal::InvitationTokens,
    /// What signs the links to the parcels' pages, and checks them.
    pub parcel_links: crate::seal::ParcelLinks,
    /// The tenants' Stripe accounts and the provider they are reached through.
    pub payments: Arc<crate::payments::Payments>,
    /// The shops' own mail servers.
    pub shop_mail: crate::shop_mail::ShopMail,
    /// The shops' own AliExpress apps.
    pub aliexpress: Arc<crate::aliexpress::Aliexpress>,
    /// Where the studies' keywords come from, when the operator set a source.
    pub keywords: crate::keywords::Keywords,
    /// The model that drafts texts, when the operator set one, and what
    /// its drafts may spend in a day.
    pub writers: crate::writer::Writers,
    pub writer_spending: crate::writer::Spending,
    /// The application the shops connect their Google accounts to, when
    /// the operator set one.
    pub google: crate::google::Google,
    /// The euro reference rates, for a study to read a cost per click in
    /// its sale's currency.
    pub euro_rates: Arc<dyn crate::ecb::EuroRates>,
    /// The live store connections, so revoking a key ends them.
    pub store: Arc<StoreConnections>,
    /// The subscriptions this node runs, for the cluster page.
    pub workers: crate::workers::Workers,
    /// The requests to pay this node is answering, for the cluster page.
    pub checkouts: Arc<crate::payments::Checkouts>,
    /// What `/ready` answers the balancer.
    pub readiness: Arc<crate::readiness::Readiness>,
    /// Where the open pages hear that something they show has changed.
    pub live: crate::live::Hub,
    pub config: Config,
}

pub fn router(services: Services) -> Router {
    let Services {
        executor,
        local,
        db,
        providers,
        webauthn,
        mailer,
        cluster,
        authorizer,
        media,
        quota,
        keys,
        limits,
        email_codes,
        shopper_codes,
        invitation_tokens,
        parcel_links,
        payments,
        shop_mail,
        aliexpress,
        keywords,
        writers,
        writer_spending,
        google,
        euro_rates,
        store,
        workers,
        checkouts,
        readiness,
        live,
        config,
    } = services;
    // The bundle sits next to the binary; `topcoat dev` writes it after every
    // build. A bare `cargo run` has none, and rendering an asset without it
    // panics with a less helpful message than this one.
    let assets = AssetBundle::load().expect(
        "asset bundle missing: run `topcoat dev` or `topcoat asset bundle -p timada-dashboard`",
    );

    // A picture is at most 8 MiB, and a multipart body carries a little more
    // than the file it holds.
    const UPLOAD_LIMIT: usize = 10 * 1024 * 1024;
    // A review carries up to three of them.
    const REVIEW_LIMIT: usize = 26 * 1024 * 1024;

    // Spike: the pages of `timada-pages-spike` join this router.
    const SPIKE: &str = "timada_pages_spike::app";
    timada_pages_spike::link();
    let modules = topcoat::router::ModuleRouterBuilder::new(module_path!()).discover_segments();
    let modules = graft::segments(modules, SPIKE, module_path!())
        .discover_pages()
        .discover_layouts()
        .discover_routes()
        .discover_layers();
    topcoat::router::RouterBuilder::from(graft::handlers(modules, SPIKE, module_path!()))
        // Whether to send traffic here, for the balancer: unauthenticated,
        // never cached (`readiness.rs`).
        .route(RouteFn::new(
            Method::GET,
            "/ready",
            crate::readiness::ready_route,
        ))
        // Product pictures, from the storage the configuration names:
        // public, unauthenticated, cached forever. An id is an unguessable
        // ULID and the file at an address never changes.
        .route(RouteFn::new(Method::GET, MEDIA_ROUTE, media_route))
        .layer(body_limit("/t", UPLOAD_LIMIT))
        .layer(body_limit("/store/reviews", REVIEW_LIMIT))
        // Absolute URLs (the OIDC redirect URI) follow the public address.
        // Validated by `Config::load`.
        .with(BaseUrl::new(config.server.url.as_str()).expect("server.url"))
        // Validated by `Config::load`; `networks` panics on a bad entry.
        .trusted_proxies(TrustedProxies::new().networks(config.server.trusted_proxies.iter()))
        // Which browsers wrote a moment ago (`crate::reads`). Registered
        // before the cookie layer, so it runs inside it and what it adds is
        // written on the response.
        .layer(crate::reads::MarkWrites)
        // A page told of a change by another node is rendered once this
        // one shows as much (`live.rs`).
        .layer(live::ShownFirst)
        .layer(CookieLayer::new())
        .with(SessionLifetime(Duration::from_secs(
            config.auth.session_lifetime_secs,
        )))
        // Encrypts the in-flight sign-in cookies (`private_cookies`).
        .with(Key::derive_from(config.auth.secret_key.as_bytes()))
        .with(executor)
        .with(local)
        .with(db)
        .with(providers)
        .with(webauthn)
        .with(cluster)
        .with(authorizer)
        .with(media)
        .with(quota)
        .with(keys)
        .with(email_codes)
        .with(shopper_codes)
        .with(invitation_tokens)
        .with(parcel_links)
        .with(payments)
        .with(aliexpress)
        .with(keywords)
        .with(writers)
        .with(writer_spending)
        .with(google)
        .with(euro_rates)
        .with(store)
        .with(workers)
        .with(checkouts)
        .with(readiness)
        .with(live)
        .with(limits)
        // The transport behind `topcoat::mail::send`, and who the codes come from.
        .with(mailer.transport)
        .with(mailer.sender)
        .with(shop_mail)
        // Signs and checks the links that stop a shop's automated mails;
        // none without `secrets.key`.
        .with(OptOutLinks(crate::seal::opt_out_key(&config)))
        // Seals the addresses of the scenarios' webhooks and derives their
        // signing secrets; none without `secrets.key`.
        .with(WebhookSealing(
            crate::seal::webhook_keys(&config),
            config.mail.allow_private_hosts,
        ))
        // Seals the shops' Conversions API tokens; none without
        // `secrets.key`.
        .with(ConversionsSealing(crate::seal::meta_sealer(&config)))
        .with(config)
        .assets(assets)
        .layer(RuntimeLayer::new())
        // A read this node could not confirm is a 503 to try again after,
        // not a failure (`unavailable.rs`).
        .layer(unavailable::StoreAway)
        // Outside every other layer, so it sees what any of them failed with.
        .layer(server_errors::LogServerErrors)
        .build()
}

/// Raises the body limit to `max` bytes for the routes under `path`.
fn body_limit(path: &'static str, max: usize) -> LayerFn {
    fn pass<'a>(cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        next.run(cx, body)
    }
    LayerFn::new(Some(path), pass).with(BodyLimit::max(max))
}

#[topcoat::router::query_params(error = bad_request)]
struct HomeQuery {
    /// A confirmation from a redirect, e.g. after switching accounts.
    message: Option<String>,
}

#[page]
pub async fn home(cx: &Cx) -> Result<impl View> {
    let user = crate::auth::require_user(cx).await?;
    let query = query_params::<HomeQuery>(cx)?;
    let mine = tenants_of_user(context::<Db>(cx), &user.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let tenants_line = match mine.len() {
        0 => "You do not belong to any tenant yet.".to_owned(),
        1 => "You belong to one tenant.".to_owned(),
        n => format!("You belong to {n} tenants."),
    };
    Ok(view! {
        document(
            title: "Timada dashboard",
            shell: Shell::page("dashboard").follows("tenancy"),
            notice(message: query.message.as_deref())

            <section class=(class!(CARD, "mb-6 flex-row flex-wrap items-center gap-4 border-primary/20 bg-primary/5 px-6 py-5"))>
                avatar(
                    size: AvatarSize::Lg,
                    avatar_fallback(attrs: attributes! { class="bg-primary/10 text-base text-primary" }, (initials(&user.label)))
                )
                <div class="min-w-0 flex-1">
                    <h1 class="text-2xl font-bold tracking-tight">"Welcome back, " (&user.label) "!"</h1>
                    <p class="mt-0.5 text-sm text-muted-foreground">(tenants_line)</p>
                </div>
                <a class=(button_variants(ButtonVariant::Primary, ButtonSize::Md)) href=(href!(tenants::new::new))>
                    icon(data: icons::PLUS)
                    "Create a tenant"
                </a>
            </section>

            <h2 class="mb-3 text-base font-semibold">"Your tenants"</h2>
            if mine.is_empty() {
                <section class=(CARD)>
                    empty_state(
                        title: "No tenant yet",
                        hint: Some("Create one, or ask an owner to invite you."),
                        symbol: Some(icons::TENANTS),
                    )
                </section>
            } else {
                <ul class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                    for row in &mine {
                        <li>
                            <a
                                class=(class!(CARD, "h-full gap-3 px-5 py-5 transition-all hover:-translate-y-0.5 hover:border-primary/40 hover:shadow-lg motion-reduce:transition-none"))
                                href=(href!(t::slug::index, t::slug::slug: row.slug.clone()))
                            >
                                <span class="flex items-center gap-3">
                                    <span class="flex size-9 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-primary [&>svg]:size-4">
                                        icon(data: icons::TENANTS)
                                    </span>
                                    <span class="min-w-0 truncate font-semibold">(&row.name)</span>
                                </span>
                                <span class="flex flex-wrap items-center gap-2">
                                    badge(variant: BadgeVariant::Secondary, (&row.role))
                                    if row.suspended {
                                        status_badge(tone: Tone::Warning, "suspended")
                                    }
                                </span>
                            </a>
                        </li>
                    }
                </ul>
            }
        )
    })
}
