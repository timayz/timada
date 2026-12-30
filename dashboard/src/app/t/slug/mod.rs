//! `/t/{slug}`: a tenant's home, for its members. Child modules add the
//! members and roles pages; every one of them starts with [`require_tenant`]
//! and then asks the [`TenantAccess`] for the permission it needs.

pub mod address;
pub mod ads;
pub mod aliexpress;
pub mod announcements;
pub mod api_keys;
pub mod articles;
pub mod automations;
pub mod carts;
pub mod categories;
pub mod checkpoints;
pub mod costs;
pub mod crawlers;
pub mod customers;
pub mod delete;
pub mod discounts;
pub mod export_schedule;
pub mod feed;
pub mod google;
pub mod google_tag;
pub mod invoices;
pub mod invoicing;
pub mod keep;
pub mod languages;
pub mod launch;
pub mod live;
pub mod mail;
pub mod markets;
pub mod members;
pub mod merchant_center;
pub mod messages;
pub mod meta_pixel;
pub mod newsletter;
pub mod newsletter_popup;
pub mod offers;
pub mod orders;
pub mod pages;
pub mod payments;
pub mod products;
pub mod proposals;
pub mod redirects;
pub mod rename;
pub mod reviews;
pub mod roles;
pub mod sales;
pub mod search_console;
pub mod shipping;
pub mod time_zone;
pub mod writer;

use std::sync::Arc;

use timada_catalog::product_count;
use timada_invoicing::count_documents;
use timada_orders::{count_open_carts, order_count};
use timada_reviews::{ReviewFilter, ReviewStatus, count_reviews};
use timada_shoppers::count_shoppers;
use timada_support::{MessageFilter, MessageStatus, count_messages};
use timada_tenancy::count_open_invitations_of_tenant;
use timada_tenancy::{
    Command, PERMISSION_ALIEXPRESS_MANAGE, PERMISSION_API_KEYS_MANAGE, PERMISSION_AUTOMATIONS_READ,
    PERMISSION_CUSTOMERS_READ, PERMISSION_DISCOUNTS_READ, PERMISSION_MAIL_MANAGE,
    PERMISSION_MEMBERS_READ, PERMISSION_NEWSLETTER_READ, PERMISSION_ORDERS_READ,
    PERMISSION_PAGES_READ, PERMISSION_PAYMENTS_MANAGE, PERMISSION_PRODUCTS_READ,
    PERMISSION_PROPOSALS_APPROVE, PERMISSION_PROPOSALS_PREPARE, PERMISSION_REVIEWS_READ,
    PERMISSION_ROLES_MANAGE, PERMISSION_SHIPPING_MANAGE, PERMISSION_SUPPORT_READ,
    PERMISSION_TENANT_MANAGE, ROLE_OWNER, TenantState,
};
use topcoat::{
    Result,
    context::{Cx, context},
    icon::{IconData, icon},
    router::{
        error::{forbidden, not_found, redirect},
        href, module_param, page, query_params,
        request::uri,
    },
    view::{View, attributes, view},
};

use crate::app::auth::Flash;
use crate::auth::{now, require_user};
use crate::authz::Authorizer;
use crate::cluster::Executor;
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::badge::{BadgeVariant, badge};
use crate::components::button::{ButtonVariant, button};
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::db::Db;
use crate::store_api::StoreConnections;
use crate::ui::{
    Shell, Tone, chrome::section_url, document, fact, facts, format_time, icons, notice,
    section_card, stat_tile, status_badge,
};

module_param!(pub slug);

/// The tenant of the request and the member looking at it.
pub struct TenantAccess {
    pub tenant: TenantState,
    /// The signed-in member, or the root account.
    pub user_id: String,
    /// The role the signed-in user holds in it; root is an owner of every
    /// tenant, member or not.
    pub role: String,
    /// The store, while the tenant is not offline (suspended, or waiting to
    /// be deleted).
    store: Option<Executor>,
}

impl TenantAccess {
    pub fn is_owner(&self) -> bool {
        self.role == ROLE_OWNER
    }

    /// Whether the member holds `permission` (`resource:action`).
    pub async fn can(&self, cx: &Cx, permission: &str) -> Result<bool> {
        context::<Arc<Authorizer>>(cx)
            .allows(&self.tenant, &self.user_id, permission)
            .await
            .map_err(topcoat::Error::from_anyhow)
    }

    /// 403 unless the member holds `permission`.
    pub async fn require_permission(&self, cx: &Cx, permission: &str) -> Result<()> {
        if self.can(cx, permission).await? {
            Ok(())
        } else {
            Err(forbidden().into())
        }
    }

    /// The store, or 403 while the tenant is offline: every write to the
    /// tenant's own data (its catalog) goes through it, in the tenant's
    /// streams (`tenant_id`).
    pub fn executor(&self) -> Result<&Executor> {
        self.store.as_ref().ok_or_else(|| forbidden().into())
    }

    /// The tenant every gateway built from this access acts in.
    pub fn tenant_id(&self) -> &str {
        &self.tenant.id
    }
}

/// The tenant named in the URL, for a signed-in member or the root account:
/// 404 for an unknown slug, 403 for everyone else. At an address the tenant
/// left, they are sent to the same page at the one it moved to (#922).
///
/// Every tenant page asks, so the tenant is read as the session is
/// ([`crate::reads::first`]): from this node's file, and from the cluster
/// before the member is turned away or kept from writing (a tenant created
/// or renamed, an invitation accepted, a suspension lifted, a moment ago on
/// another node).
pub async fn require_tenant(cx: &Cx) -> Result<TenantAccess> {
    let user = require_user(cx).await?;
    let slug = slug(cx);
    let tenant = crate::reads::first(
        cx,
        |store| async move { Command(store).load_tenant_by_slug(slug).await },
        |tenant| {
            matches!(tenant, Ok(Some(tenant))
                if role_in(tenant, user).is_some() && !tenant.is_offline())
        },
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?;
    let Some(tenant) = tenant else {
        return Err(not_found().into());
    };
    let Some(role) = role_in(&tenant, user) else {
        return Err(forbidden().into());
    };
    // Only once they are known to belong: the address a tenant moved to is
    // not for everyone who knew the one it left. 307 keeps the method, so a
    // form sent from a tab opened before the move still arrives.
    if tenant.slug != slug {
        let asked = uri(cx);
        return Err(redirect(moved_uri(asked.path(), asked.query(), slug, &tenant.slug)).into());
    }
    let role = role.to_owned();
    let store = (!tenant.is_offline()).then(|| context::<Executor>(cx).clone());
    Ok(TenantAccess {
        tenant,
        user_id: user.id.clone(),
        role,
        store,
    })
}

/// `path` and `query` with the tenant's address `from` replaced by `to`; the
/// tenant's home at `to` when the path does not hold `/t/{from}`.
fn moved_uri(path: &str, query: Option<&str>, from: &str, to: &str) -> String {
    let left = format!("/t/{from}");
    let moved = path
        .find(&left)
        .map(|start| (&path[..start], &path[start + left.len()..]))
        .filter(|(_, rest)| rest.is_empty() || rest.starts_with('/'))
        .map_or_else(
            || format!("/t/{to}"),
            |(before, rest)| format!("{before}/t/{to}{rest}"),
        );
    match query {
        Some(query) => format!("{moved}?{query}"),
        None => moved,
    }
}

/// The role `user` acts with in `tenant`: their seat's, or an owner's for the
/// root account, which needs none.
fn role_in<'a>(tenant: &'a TenantState, user: &timada_identity::UserState) -> Option<&'a str> {
    if user.is_root() {
        return Some(ROLE_OWNER);
    }
    tenant.role_of(&user.id)
}

/// How a role is shown: its label for a custom role, the name otherwise.
pub fn role_label(tenant: &TenantState, role: &str) -> String {
    tenant
        .roles
        .get(role)
        .map(|def| def.label.clone())
        .unwrap_or_else(|| role.to_owned())
}

#[topcoat::router::query_params(error = bad_request)]
struct TenantQuery {
    error: Option<String>,
    message: Option<String>,
}

pub fn tenant_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

/// The sections of the tenant the member may see; the rail lists them.
pub struct TenantNav {
    pub products: bool,
    pub categories: bool,
    pub proposals: bool,
    pub writer: bool,
    pub orders: bool,
    pub carts: bool,
    pub customers: bool,
    pub discounts: bool,
    pub offers: bool,
    pub reviews: bool,
    pub messages: bool,
    pub newsletter: bool,
    pub automations: bool,
    pub pages: bool,
    pub invoices: bool,
    pub payments: bool,
    pub aliexpress: bool,
    pub shipping: bool,
    pub mail: bool,
    pub invoicing: bool,
    pub members: bool,
    pub roles: bool,
    pub api_keys: bool,
}

impl TenantNav {
    pub async fn of(cx: &Cx, access: &TenantAccess) -> Result<Self> {
        let products = access.can(cx, PERMISSION_PRODUCTS_READ).await?;
        let orders = access.can(cx, PERMISSION_ORDERS_READ).await?;
        let discounts = access.can(cx, PERMISSION_DISCOUNTS_READ).await?;
        Ok(Self {
            products,
            // The catalog is one section of the back office: whoever sees the
            // products sees the categories they are filed under.
            categories: products,
            // Whoever prepares changes or answers them sees what waits.
            proposals: access.can(cx, PERMISSION_PROPOSALS_APPROVE).await?
                || access.can(cx, PERMISSION_PROPOSALS_PREPARE).await?,
            // Text drafts, while the platform has a writer: for whoever
            // prepares proposals about a catalog they see.
            writer: products
                && context::<crate::writer::Writers>(cx).enabled()
                && access.can(cx, PERMISSION_PROPOSALS_PREPARE).await?,
            // Sales are one section too: the open carts are the orders not
            // placed yet.
            orders,
            carts: orders,
            customers: access.can(cx, PERMISSION_CUSTOMERS_READ).await?,
            discounts,
            // Checkout offers are discounts of another shape.
            offers: discounts,
            reviews: access.can(cx, PERMISSION_REVIEWS_READ).await?,
            messages: access.can(cx, PERMISSION_SUPPORT_READ).await?,
            newsletter: access.can(cx, PERMISSION_NEWSLETTER_READ).await?,
            automations: access.can(cx, PERMISSION_AUTOMATIONS_READ).await?,
            pages: access.can(cx, PERMISSION_PAGES_READ).await?,
            // Invoices are what the orders were billed as.
            invoices: orders,
            payments: access.can(cx, PERMISSION_PAYMENTS_MANAGE).await?,
            aliexpress: access.can(cx, PERMISSION_ALIEXPRESS_MANAGE).await?,
            shipping: access.can(cx, PERMISSION_SHIPPING_MANAGE).await?,
            mail: access.can(cx, PERMISSION_MAIL_MANAGE).await?,
            invoicing: access.can(cx, PERMISSION_TENANT_MANAGE).await?,
            members: access.can(cx, PERMISSION_MEMBERS_READ).await?,
            roles: access.can(cx, PERMISSION_ROLES_MANAGE).await?,
            api_keys: access.can(cx, PERMISSION_API_KEYS_MANAGE).await?,
        })
    }
}

/// One figure of the tenant's home: what a section counts, read from the
/// shared read model so a suspended tenant's home still shows it.
struct Tile {
    label: &'static str,
    value: String,
    symbol: IconData,
    href: String,
    tone: Tone,
    hint: Option<String>,
}

/// The tiles the member may see, in the order of the rail. A figure that
/// asks for attention (reviews or messages waiting) is drawn in the warning
/// colour while it is above zero.
async fn tiles(cx: &Cx, tenant: &TenantState, nav: &TenantNav) -> Result<Vec<Tile>> {
    let pool = context::<Db>(cx);
    let id = tenant.id.as_str();
    let link = |key: &str| section_url(cx, &tenant.slug, key);
    let attention = |n: u64| if n > 0 { Tone::Warning } else { Tone::Neutral };
    let mut tiles = Vec::new();
    if nav.products {
        let n = product_count(pool, id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        tiles.push(Tile {
            label: "Products",
            value: n.to_string(),
            symbol: icons::PRODUCTS,
            href: link("products"),
            tone: Tone::Primary,
            hint: None,
        });
    }
    if nav.proposals {
        let n = timada_proposals::count_waiting(pool, id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        // Nothing waiting is the usual state: no tile for it.
        if n > 0 {
            tiles.push(Tile {
                label: "Waiting proposals",
                value: n.to_string(),
                symbol: icons::PROPOSALS,
                href: link("proposals"),
                tone: attention(n),
                hint: None,
            });
        }
    }
    if nav.orders {
        // Where the launch stands, once the first campaign runs.
        let launch = crate::checkpoints::standing(
            context::<crate::cluster::Executor>(cx),
            (
                pool,
                context::<std::sync::Arc<dyn crate::ecb::EuroRates>>(cx).as_ref(),
            ),
            id,
            crate::auth::now(),
        )
        .await
        .map_err(topcoat::Error::from_anyhow)?;
        if let Some(started) = launch.started_at {
            let last =
                timada_launch::Command::new(context::<crate::cluster::Executor>(cx).clone(), id)
                    .load_launch()
                    .await
                    .map_err(topcoat::Error::from_anyhow)?;
            let target = last.as_ref().and_then(|launch| launch.target());
            let read = last.as_ref().and_then(|launch| {
                launch
                    .reached
                    .iter()
                    .rev()
                    .find(|reached| reached.started_at == started)
            });
            let mut hint = Vec::new();
            if let Some(read) = read {
                hint.push(format!(
                    "{}: {}",
                    crate::checkpoints::checkpoint_label(read.checkpoint),
                    crate::checkpoints::advice_label(&read.advice).to_lowercase()
                ));
            }
            if let Some(percent) =
                target.and_then(|target| launch.progress_percent(target.monthly_profit_cents))
            {
                hint.push(format!("{percent} % of the target"));
            }
            tiles.push(Tile {
                label: "Next checkpoint",
                value: match launch.ahead {
                    Some((checkpoint, at)) => format!(
                        "{} · {}",
                        crate::checkpoints::checkpoint_label(checkpoint),
                        timada_core::civil::format_date(at)
                    ),
                    None => "All read".to_owned(),
                },
                symbol: icons::CHECKPOINTS,
                href: link("checkpoints"),
                tone: match read.map(|read| read.advice.as_str()) {
                    Some(timada_launch::STOP | timada_launch::FIX) => Tone::Warning,
                    _ => Tone::Neutral,
                },
                hint: (!hint.is_empty()).then(|| hint.join(" · ")),
            });
        }
        let n = order_count(pool, id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        tiles.push(Tile {
            label: "Orders",
            value: n.to_string(),
            symbol: icons::ORDERS,
            href: link("orders"),
            tone: Tone::Info,
            hint: None,
        });
        let n = count_open_carts(pool, id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        tiles.push(Tile {
            label: "Open carts",
            value: n.to_string(),
            symbol: icons::CARTS,
            href: link("carts"),
            tone: Tone::Neutral,
            hint: None,
        });
    }
    if nav.customers {
        let n = count_shoppers(pool, id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        tiles.push(Tile {
            label: "Customers",
            value: n.to_string(),
            symbol: icons::CUSTOMERS,
            href: link("customers"),
            tone: Tone::Primary,
            hint: None,
        });
    }
    if nav.reviews {
        let filter = ReviewFilter {
            status: Some(ReviewStatus::Pending),
            ..ReviewFilter::default()
        };
        let n = count_reviews(context::<Db>(cx), id, &filter)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        tiles.push(Tile {
            label: "Pending reviews",
            value: n.to_string(),
            symbol: icons::REVIEWS,
            href: link("reviews"),
            tone: attention(n),
            hint: None,
        });
    }
    if nav.messages {
        let filter = MessageFilter {
            status: Some(MessageStatus::Open),
        };
        let n = count_messages(context::<Db>(cx), id, &filter)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        tiles.push(Tile {
            label: "Open messages",
            value: n.to_string(),
            symbol: icons::MESSAGES,
            href: link("messages"),
            tone: attention(n),
            hint: None,
        });
    }
    if nav.invoices {
        let n = count_documents(pool, id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        tiles.push(Tile {
            label: "Invoices",
            value: n.to_string(),
            symbol: icons::INVOICES,
            href: link("invoices"),
            tone: Tone::Success,
            hint: None,
        });
    }
    if nav.members {
        let invitations = count_open_invitations_of_tenant(context::<Db>(cx), id, now())
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        tiles.push(Tile {
            label: "Members",
            value: tenant.members.len().to_string(),
            symbol: icons::MEMBERS,
            href: link("members"),
            tone: Tone::Neutral,
            hint: Some(match invitations {
                0 => "No open invitation".to_owned(),
                1 => "1 open invitation".to_owned(),
                n => format!("{n} open invitations"),
            }),
        });
    }
    Ok(tiles)
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    let query = query_params::<TenantQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let can_manage = access.can(cx, PERMISSION_TENANT_MANAGE).await?;
    let is_owner = access.is_owner();
    let TenantAccess { tenant, role, .. } = access;
    let closing = tenant.closing().cloned();
    // What keeps the shop from being deleted, for the owner who may ask.
    let may_delete = is_owner && closing.is_none() && !tenant.is_suspended();
    let standing = if may_delete {
        crate::shop_deletion::standing(context::<Db>(cx), &tenant.id, now())
            .await
            .map_err(topcoat::Error::from_anyhow)?
    } else {
        crate::shop_deletion::Standing::default()
    };
    let holds = standing.holds();
    // What was paused at Google Ads when the deletion was asked.
    let paused = if closing.is_some() {
        crate::shop_withdrawal::paused_campaigns(context::<Executor>(cx), &tenant.id)
            .await
            .map_err(topcoat::Error::from_anyhow)?
    } else {
        Vec::new()
    };
    let role = role_label(&tenant, &role);
    let connections = context::<Arc<StoreConnections>>(cx).count_tenant(&tenant.id);
    let tiles = tiles(cx, &tenant, &nav).await?;
    let zones = timada_core::time_zones();
    // What ties the name to one language or country, for a shop that
    // opens others (#1062).
    let name_tied = crate::naming::tied(&tenant.name);
    // The addresses the tenant left that still lead to it, with until when.
    let former: Vec<(String, u64)> = tenant
        .former_slugs
        .iter()
        .filter(|(slug, _)| tenant.answers_at(slug, now()))
        .map(|(slug, left_at)| {
            (
                slug.to_owned(),
                left_at + timada_tenancy::FORMER_SLUG_KEEP_SECS,
            )
        })
        .collect();
    let members = match tenant.members.len() {
        1 => "1 member".to_owned(),
        n => format!("{n} members"),
    };

    Ok(view! {
        document(
            title: &tenant.name,
            shell: Shell::tenant(&tenant, &nav, "home").follows("orders catalog reviews support shoppers invoicing newsletter tenancy proposals launch google"),
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            if let Some(reason) = &tenant.suspended {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-6" },
                    icon(data: icons::WARNING)
                    alert_description(
                        "This tenant is suspended by the platform: " (reason) ". Its data is offline until an administrator resumes it."
                    )
                )
            }

            if let Some(asked) = &closing {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-6" data-shop-closing="" },
                    icon(data: icons::WARNING)
                    alert_description(
                        "This shop will be deleted on "
                        <time datetime=(asked.delete_at)>(format_time(asked.delete_at))</time>
                        ". It is offline until then: nothing is sold, sent or changed."
                        if !paused.is_empty() {
                            <ul class="mt-2 list-disc space-y-1 pl-5" data-closing-campaigns="">
                                for campaign in &paused {
                                    if let Some(error) = &campaign.error {
                                        <li data-closing-campaign="failed">
                                            (campaign.label) " « " (&campaign.name) " » was not paused at Google Ads and may still be spending: pause it there. " (error)
                                        </li>
                                    } else {
                                        <li data-closing-campaign="paused">
                                            (campaign.label) " « " (&campaign.name) " » is paused at Google Ads. Kept, the shop does not set it running again: you do, from its page."
                                        </li>
                                    }
                                }
                            </ul>
                        }
                        if asked.by_platform {
                            " An administrator of the platform asked for it."
                        } else if is_owner {
                            <form method="post" action=(href!(keep::keep, slug: tenant.slug.clone())) class="mt-3">
                                button(attrs: attributes! { type="submit" }, "Keep the shop")
                            </form>
                        } else {
                            " An owner can take the request back until then."
                        }
                    )
                )
            }

            section_card(
                <div class="flex flex-wrap items-start justify-between gap-x-10 gap-y-6">
                    <div class="min-w-0">
                        <div class="flex flex-wrap items-center gap-3">
                            <h1 class="text-2xl font-bold tracking-tight md:text-3xl">(&tenant.name)</h1>
                            if tenant.is_suspended() {
                                status_badge(tone: Tone::Warning, "suspended")
                            }
                            if closing.is_some() {
                                status_badge(tone: Tone::Warning, "being deleted")
                            }
                        </div>
                        <p class="mt-2 text-sm text-muted-foreground">
                            <code class="rounded-md bg-muted px-1.5 py-0.5 font-mono text-xs text-foreground">"/t/" (&tenant.slug)</code>
                            " · " (&members)
                        </p>
                    </div>
                    <div class="w-full lg:w-auto lg:min-w-[26rem]">
                        facts(
                            fact(term: "Your role", badge(variant: BadgeVariant::Tinted, (&role)))
                            fact(term: "Created", <time datetime=(tenant.created_at)>(format_time(tenant.created_at))</time>)
                            fact(
                                term: "Store",
                                attrs: attributes! {
                                    data-tenant-status=(if closing.is_some() { "closing" } else if tenant.is_suspended() { "suspended" } else { "active" })
                                },
                                (match (tenant.is_offline(), connections) {
                                    (true, _) if closing.is_some() => "Offline until it is deleted".to_owned(),
                                    (true, _) => "Offline while suspended".to_owned(),
                                    (false, 0) => "No storefront connected".to_owned(),
                                    (false, 1) => "1 storefront connected".to_owned(),
                                    (false, n) => format!("{n} storefronts connected"),
                                })
                            )
                        )
                    </div>
                </div>
            )

            if !tiles.is_empty() {
                <div class="mb-6 grid grid-cols-2 gap-4 xl:grid-cols-4">
                    for tile in &tiles {
                        stat_tile(
                            label: tile.label,
                            value: tile.value.clone(),
                            symbol: tile.symbol.clone(),
                            href: tile.href.clone(),
                            tone: tile.tone,
                            hint: tile.hint.as_deref(),
                        )
                    }
                </div>
            }

            if can_manage {
                section_card(
                    title: Some("Settings"),
                    description: Some("The name members and the platform see this tenant under, its address, and where the shop lives."),
                    <form method="post" action=(href!(rename::rename, slug: tenant.slug.clone())) class="flex max-w-xl flex-col gap-4">
                        field(
                            field_label(attrs: attributes! { for="tenant-name" }, "Name")
                            input(attrs: attributes! {
                                id="tenant-name" name="name" type="text"
                                maxlength=(timada_tenancy::MAX_NAME_LEN) required="" value=(&tenant.name)
                                aria-describedby="tenant-name-hint"
                            })
                            <p id="tenant-name-hint" class="text-sm text-muted-foreground">
                                "Renaming changes the name only: the address below stays as it is."
                            </p>
                            if let Some(tied) = &name_tied {
                                <p class="text-sm text-muted-foreground" data-name-tied="">(tied)</p>
                            }
                        )
                        <div>
                            button(attrs: attributes! { type="submit" }, "Rename")
                        </div>
                    </form>
                    <form method="post" action=(href!(address::address, slug: tenant.slug.clone())) class="mt-8 flex max-w-xl flex-col gap-4" data-tenant-address="">
                        field(
                            field_label(attrs: attributes! { for="tenant-slug" }, "Address")
                            input(attrs: attributes! {
                                id="tenant-slug" name="slug" type="text"
                                maxlength=(timada_tenancy::MAX_SLUG_LEN) required="" value=(&tenant.slug)
                                autocapitalize="none" spellcheck="false" aria-describedby="tenant-slug-hint"
                            })
                            <p id="tenant-slug-hint" class="text-sm text-muted-foreground">
                                "What comes after /t/ in this dashboard's address, and what agents name the shop by: 2 to 32 lowercase letters, digits and dashes. After a change the former address keeps leading here for 90 days, then anyone may take it."
                            </p>
                            if !former.is_empty() {
                                <p class="text-sm text-muted-foreground" data-former-addresses="">
                                    "Still leading here: "
                                    for (index, (slug, until)) in former.iter().enumerate() {
                                        if index > 0 { ", " }
                                        <code class="font-mono text-xs">"/t/" (slug)</code>
                                        " until "
                                        <time datetime=(*until)>(format_time(*until))</time>
                                    }
                                    "."
                                </p>
                            }
                        )
                        <div>
                            button(attrs: attributes! { type="submit" }, "Change the address")
                        </div>
                    </form>
                    <form method="post" action=(href!(time_zone::time_zone, slug: tenant.slug.clone())) class="mt-8 flex max-w-xl flex-col gap-4" data-shop-time-zone="">
                        field(
                            field_label(attrs: attributes! { for="tenant-time-zone" }, "Time zone")
                            select(
                                attrs: attributes! { id="tenant-time-zone" name="time_zone" aria-describedby="tenant-time-zone-hint" },
                                for zone in &zones {
                                    <option value=(zone) selected=(zone == tenant.shop_time_zone())>(zone)</option>
                                }
                            )
                            <p id="tenant-time-zone-hint" class="text-sm text-muted-foreground">
                                "Where the shop lives. A newsletter scheduled for 9:00 reaches each subscriber at 9:00 where they are; those whose zone is unknown get it at 9:00 here."
                            </p>
                        )
                        <div>
                            button(attrs: attributes! { type="submit" }, "Save the time zone")
                        </div>
                    </form>
                )
            }

            if may_delete {
                section_card(
                    title: Some("Delete this shop"),
                    description: Some("The shop goes offline at once and is deleted thirty days later, for good: until then an owner can take the request back. A shop with no order, no customer and nothing published is deleted now. Its address is then kept thirty days for its owners to make a shop at again."),
                    attrs: attributes! { class="border-destructive/30" data-shop-deletion="" },
                    <ul class="mb-4 list-disc space-y-1 pl-5 text-sm text-muted-foreground" data-deletion-terms="">
                        <li>"Erased: the personal data of its customers, of who wrote to it and of its newsletter's subscribers, its pictures, and everything these pages list (products, orders, pages, members, keys)."</li>
                        <li>"Kept: its invoices, which the law has the company that issued them keep."</li>
                        <li>"Withdrawn for you at Google: the campaigns made from here are paused in your Google Ads account as soon as you ask, so no ad leads to a shop that is offline; they are paused, not removed. When the shop is deleted, the access your Google account gave is withdrawn at Google, unless another shop is connected to the same Google account: Google would disconnect that one too."</li>
                        <li>"Left to you: the keys you pasted from your payment provider and from Meta are forgotten here and stay valid there, so delete them where you made them. The AliExpress account is connected to the company, not to this shop, and stays connected for it: take it off on the company's page."</li>
                    </ul>
                    if !holds.is_empty() {
                        <p class="text-sm" data-deletion-holds="">
                            "The shop cannot be deleted while something is open in it: "
                            (holds.join(", ")) "."
                        </p>
                    } else {
                        <form method="post" action=(href!(delete::delete, slug: tenant.slug.clone())) class="flex max-w-xl flex-col gap-4">
                            field(
                                field_label(attrs: attributes! { for="delete-name" }, "To confirm, type what the shop is called")
                                input(attrs: attributes! {
                                    id="delete-name" name="name" type="text" required="" autocomplete="off"
                                    aria-describedby="delete-name-hint"
                                })
                                <p id="delete-name-hint" class="text-sm text-muted-foreground">
                                    "Type " <strong>(&tenant.name)</strong> " as it is written."
                                </p>
                            )
                            <div>
                                button(variant: ButtonVariant::Destructive, attrs: attributes! { type="submit" }, "Delete the shop")
                            </div>
                        </form>
                    }
                )
            }
        )
    })
}

#[cfg(test)]
mod tests {
    use super::moved_uri;

    #[test]
    fn a_page_at_the_address_a_tenant_left_is_the_same_page_where_it_moved() {
        assert_eq!(moved_uri("/t/acme", None, "acme", "globex"), "/t/globex");
        assert_eq!(
            moved_uri(
                "/t/acme/products/01J",
                Some("page=2&q=mug"),
                "acme",
                "globex"
            ),
            "/t/globex/products/01J?page=2&q=mug"
        );
        // Another tenant's address that starts the same is not it, and a
        // later segment that reads the same stays.
        assert_eq!(
            moved_uri("/t/acme/pages/t/acme", None, "acme", "globex"),
            "/t/globex/pages/t/acme"
        );
        assert_eq!(
            moved_uri("/t/acme-shop/products", None, "acme", "globex"),
            "/t/globex"
        );
        assert_eq!(
            moved_uri("/elsewhere", Some("a=1"), "acme", "globex"),
            "/t/globex?a=1"
        );
    }
}
