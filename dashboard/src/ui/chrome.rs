//! The document every page renders into: the rail on the left with the
//! sections the visitor may open, the topbar with the product search and the
//! signed-in user, and the page below, edge to edge like Katalyst's. Signed-out
//! pages (sign-in, invitations) get the centred [`auth_document`] instead.
//!
//! The rail folds to icons on wide screens and slides over the page below
//! `md`; both states are runtime signals whose initial values come from the
//! server (the fold from a cookie, the sheet closed), so without the runtime
//! script the rail still renders, just without its toggles. The colour
//! scheme is a cookie too, set by a plain form in the rail's footer.

use timada_identity::UserState;
use timada_tenancy::TenantState;
use topcoat::{
    Result,
    asset::asset,
    context::Cx,
    icon::{IconData, icon},
    router::{href, request::uri},
    runtime::{Event, signal},
    tailwind,
    view::{Child, View, attributes, component, element_id, view},
};

use super::icons;
use super::theme::{self, Scheme};
use crate::app::t::slug::{TenantNav, slug};
use crate::auth::current_user;
use crate::components::avatar::{AvatarSize, avatar, avatar_fallback};
use crate::components::badge::{BadgeVariant, badge};
use crate::components::button::{ButtonSize, ButtonVariant, button, button_variants};
use crate::components::dropdown_menu::{
    dropdown_menu, dropdown_menu_content, dropdown_menu_item, dropdown_menu_separator,
    dropdown_menu_trigger,
};
use crate::components::floating::FloatingAlign;
use crate::components::sidebar::{
    SidebarCollapsible, sidebar, sidebar_content, sidebar_footer, sidebar_group,
    sidebar_group_content, sidebar_group_label, sidebar_inset, sidebar_menu, sidebar_menu_button,
    sidebar_menu_item, sidebar_provider, sidebar_trigger,
};

/// What the rail highlights: the key of the page being shown (one of the
/// [`SECTIONS`] keys on a tenant page, `"dashboard"`, `"companies"`, `"research"`,
/// `"account"`, `"admin_tenants"`, `"admin_users"`, `"admin_companies"`,
/// `"admin_research"`, `"admin_cluster"`, or
/// `""` for a page under none of them), and the tenant whose sections to
/// list.
#[derive(Clone, Copy)]
pub struct Shell<'a> {
    pub current: &'a str,
    pub tenant: Option<(&'a TenantState, &'a TenantNav)>,
    /// The topics whose changes the page's content shows without a reload
    /// ([`follows`](Self::follows)); empty for a page that stays as it loaded.
    pub follows: &'a str,
    /// Where the page listens for those changes when it is neither the
    /// shop's address nor the user's ([`listens`](Self::listens)).
    pub listens: Option<&'a str>,
}

impl<'a> Shell<'a> {
    pub fn page(current: &'a str) -> Self {
        Shell {
            current,
            tenant: None,
            follows: "",
            listens: None,
        }
    }

    pub fn tenant(tenant: &'a TenantState, nav: &'a TenantNav, current: &'a str) -> Self {
        Shell {
            current,
            tenant: Some((tenant, nav)),
            follows: "",
            listens: None,
        }
    }

    /// Keeps the page's content as the server would render it now: when
    /// something changes under one of `topics` (the parts of the platform,
    /// separated by spaces: `"orders invoicing"`), `live.js` reads the page
    /// again and puts what differs in place (`crate::live`). Not for a page
    /// whose content a reload would lose (a key shown once) or that a
    /// script of its own redraws: such a page marks the part to keep
    /// current with `data-follows` itself.
    pub fn follows(mut self, topics: &'a str) -> Self {
        self.follows = topics;
        self
    }

    /// Has the page listen at `at` instead of the user's own address: a
    /// company's page is told of every shop selling as the company, the
    /// user's or not.
    pub fn listens(mut self, at: &'a str) -> Self {
        self.listens = Some(at);
        self
    }
}

/// The groups of a tenant's rail.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Catalog,
    Sales,
    Marketing,
    Storefront,
    Settings,
}

impl Group {
    const ALL: [Group; 5] = [
        Group::Catalog,
        Group::Sales,
        Group::Marketing,
        Group::Storefront,
        Group::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Catalog => "Catalog",
            Self::Sales => "Sales",
            Self::Marketing => "Marketing",
            Self::Storefront => "Storefront",
            Self::Settings => "Settings",
        }
    }
}

struct Section {
    key: &'static str,
    label: &'static str,
    icon: IconData,
    group: Group,
}

/// A tenant's sections, in rail order. The labels are what the pages and
/// the browser tests call them.
static SECTIONS: [Section; 41] = [
    Section {
        key: "products",
        label: "Products",
        icon: icons::PRODUCTS,
        group: Group::Catalog,
    },
    Section {
        key: "categories",
        label: "Categories",
        icon: icons::CATEGORIES,
        group: Group::Catalog,
    },
    Section {
        key: "feed",
        label: "Shopping feed",
        icon: icons::FEED,
        group: Group::Catalog,
    },
    Section {
        key: "costs",
        label: "Costs",
        icon: icons::COSTS,
        group: Group::Catalog,
    },
    Section {
        key: "proposals",
        label: "Proposals",
        icon: icons::PROPOSALS,
        group: Group::Catalog,
    },
    Section {
        key: "writer",
        label: "Text drafts",
        icon: icons::WRITER,
        group: Group::Catalog,
    },
    Section {
        key: "orders",
        label: "Orders",
        icon: icons::ORDERS,
        group: Group::Sales,
    },
    Section {
        key: "carts",
        label: "Carts",
        icon: icons::CARTS,
        group: Group::Sales,
    },
    Section {
        key: "customers",
        label: "Customers",
        icon: icons::CUSTOMERS,
        group: Group::Sales,
    },
    Section {
        key: "invoices",
        label: "Invoices",
        icon: icons::INVOICES,
        group: Group::Sales,
    },
    Section {
        key: "sales",
        label: "Sales report",
        icon: icons::SALES,
        group: Group::Sales,
    },
    Section {
        key: "ads",
        label: "Google Ads",
        icon: icons::ADS,
        group: Group::Sales,
    },
    Section {
        key: "launch",
        label: "Launch path",
        icon: icons::LAUNCH,
        group: Group::Sales,
    },
    Section {
        key: "checkpoints",
        label: "Checkpoints",
        icon: icons::CHECKPOINTS,
        group: Group::Sales,
    },
    Section {
        key: "discounts",
        label: "Discounts",
        icon: icons::DISCOUNTS,
        group: Group::Marketing,
    },
    Section {
        key: "offers",
        label: "Offers",
        icon: icons::OFFERS,
        group: Group::Marketing,
    },
    Section {
        key: "reviews",
        label: "Reviews",
        icon: icons::REVIEWS,
        group: Group::Marketing,
    },
    Section {
        key: "messages",
        label: "Messages",
        icon: icons::MESSAGES,
        group: Group::Marketing,
    },
    Section {
        key: "newsletter",
        label: "Newsletter",
        icon: icons::NEWSLETTER,
        group: Group::Marketing,
    },
    Section {
        key: "automations",
        label: "Automations",
        icon: icons::AUTOMATIONS,
        group: Group::Marketing,
    },
    Section {
        key: "pages",
        label: "Pages",
        icon: icons::PAGES,
        group: Group::Storefront,
    },
    Section {
        key: "articles",
        label: "Blog",
        icon: icons::ARTICLES,
        group: Group::Storefront,
    },
    Section {
        key: "announcements",
        label: "Announcements",
        icon: icons::ANNOUNCEMENTS,
        group: Group::Storefront,
    },
    Section {
        key: "newsletter_popup",
        label: "Newsletter pop-up",
        icon: icons::NEWSLETTER_POPUP,
        group: Group::Storefront,
    },
    Section {
        key: "crawlers",
        label: "AI crawlers",
        icon: icons::CRAWLERS,
        group: Group::Storefront,
    },
    Section {
        key: "languages",
        label: "Languages",
        icon: icons::LANGUAGES,
        group: Group::Storefront,
    },
    Section {
        key: "redirects",
        label: "Redirects",
        icon: icons::REDIRECTS,
        group: Group::Storefront,
    },
    Section {
        key: "search_console",
        label: "Search Console",
        icon: icons::SEARCH_CONSOLE,
        group: Group::Storefront,
    },
    Section {
        key: "merchant_center",
        label: "Merchant Center",
        icon: icons::MERCHANT_CENTER,
        group: Group::Storefront,
    },
    Section {
        key: "google_tag",
        label: "Google tag",
        icon: icons::GOOGLE_TAG,
        group: Group::Storefront,
    },
    Section {
        key: "meta_pixel",
        label: "Meta pixel",
        icon: icons::META_PIXEL,
        group: Group::Storefront,
    },
    Section {
        key: "google",
        label: "Google account",
        icon: icons::GOOGLE,
        group: Group::Settings,
    },
    Section {
        key: "payments",
        label: "Payments",
        icon: icons::PAYMENTS,
        group: Group::Settings,
    },
    Section {
        key: "aliexpress",
        label: "AliExpress",
        icon: icons::ALIEXPRESS,
        group: Group::Settings,
    },
    Section {
        key: "shipping",
        label: "Shipping",
        icon: icons::SHIPPING,
        group: Group::Settings,
    },
    Section {
        key: "markets",
        label: "Markets",
        icon: icons::MARKETS,
        group: Group::Settings,
    },
    Section {
        key: "mail",
        label: "Mail",
        icon: icons::MAIL,
        group: Group::Settings,
    },
    Section {
        key: "invoicing",
        label: "Invoicing",
        icon: icons::INVOICING,
        group: Group::Settings,
    },
    Section {
        key: "members",
        label: "Members",
        icon: icons::MEMBERS,
        group: Group::Settings,
    },
    Section {
        key: "roles",
        label: "Roles",
        icon: icons::ROLES,
        group: Group::Settings,
    },
    Section {
        key: "api_keys",
        label: "API keys",
        icon: icons::API_KEYS,
        group: Group::Settings,
    },
];

/// Whether the member may see a section.
fn allowed(nav: &TenantNav, key: &str) -> bool {
    match key {
        "products" | "feed" | "costs" | "markets" => nav.products,
        "categories" => nav.categories,
        "proposals" => nav.proposals,
        "writer" => nav.writer,
        "orders" | "sales" | "ads" | "launch" | "checkpoints" => nav.orders,
        "carts" => nav.carts,
        "customers" => nav.customers,
        "invoices" => nav.invoices,
        "discounts" => nav.discounts,
        "offers" => nav.offers,
        "reviews" => nav.reviews,
        "messages" => nav.messages,
        "newsletter" => nav.newsletter,
        "automations" => nav.automations,
        "pages" | "articles" | "announcements" | "newsletter_popup" | "crawlers" | "languages"
        | "redirects" | "google_tag" | "meta_pixel" | "google" | "search_console"
        | "merchant_center" => nav.pages,
        "payments" => nav.payments,
        "aliexpress" => nav.aliexpress,
        "shipping" => nav.shipping,
        "mail" => nav.mail,
        "invoicing" => nav.invoicing,
        "members" => nav.members,
        "roles" => nav.roles,
        "api_keys" => nav.api_keys,
        _ => false,
    }
}

/// The address of a tenant's section.
pub fn section_url(cx: &Cx, slug: &str, key: &str) -> String {
    use crate::app::t::slug as t;
    match key {
        "products" => href!(t::products::index, t::slug: slug).resolve(cx),
        "categories" => href!(t::categories::index, t::slug: slug).resolve(cx),
        "feed" => href!(t::feed::index, t::slug: slug).resolve(cx),
        "costs" => href!(t::costs::index, t::slug: slug).resolve(cx),
        "proposals" => href!(t::proposals::index, t::slug: slug).resolve(cx),
        "writer" => href!(t::writer::index, t::slug: slug).resolve(cx),
        "orders" => href!(t::orders::index, t::slug: slug).resolve(cx),
        "sales" => href!(t::sales::index, t::slug: slug).resolve(cx),
        "ads" => href!(t::ads::index, t::slug: slug).resolve(cx),
        "checkpoints" => href!(t::checkpoints::index, t::slug: slug).resolve(cx),
        "launch" => href!(t::launch::index, t::slug: slug).resolve(cx),
        "carts" => href!(t::carts::index, t::slug: slug).resolve(cx),
        "customers" => href!(t::customers::index, t::slug: slug).resolve(cx),
        "invoices" => href!(t::invoices::index, t::slug: slug).resolve(cx),
        "discounts" => href!(t::discounts::index, t::slug: slug).resolve(cx),
        "offers" => href!(t::offers::index, t::slug: slug).resolve(cx),
        "reviews" => href!(t::reviews::index, t::slug: slug).resolve(cx),
        "messages" => href!(t::messages::index, t::slug: slug).resolve(cx),
        "newsletter" => href!(t::newsletter::index, t::slug: slug).resolve(cx),
        "automations" => href!(t::automations::index, t::slug: slug).resolve(cx),
        "pages" => href!(t::pages::index, t::slug: slug).resolve(cx),
        "articles" => href!(t::articles::index, t::slug: slug).resolve(cx),
        "announcements" => href!(t::announcements::index, t::slug: slug).resolve(cx),
        "newsletter_popup" => href!(t::newsletter_popup::index, t::slug: slug).resolve(cx),
        "crawlers" => href!(t::crawlers::index, t::slug: slug).resolve(cx),
        "languages" => href!(t::languages::index, t::slug: slug).resolve(cx),
        "redirects" => href!(t::redirects::index, t::slug: slug).resolve(cx),
        "search_console" => href!(t::search_console::index, t::slug: slug).resolve(cx),
        "merchant_center" => href!(t::merchant_center::index, t::slug: slug).resolve(cx),
        "google_tag" => href!(t::google_tag::index, t::slug: slug).resolve(cx),
        "meta_pixel" => href!(t::meta_pixel::index, t::slug: slug).resolve(cx),
        "google" => href!(t::google::index, t::slug: slug).resolve(cx),
        "payments" => href!(t::payments::index, t::slug: slug).resolve(cx),
        "aliexpress" => href!(t::aliexpress::index, t::slug: slug).resolve(cx),
        "shipping" => href!(t::shipping::index, t::slug: slug).resolve(cx),
        "markets" => href!(t::markets::index, t::slug: slug).resolve(cx),
        "mail" => href!(t::mail::index, t::slug: slug).resolve(cx),
        "invoicing" => href!(t::invoicing::index, t::slug: slug).resolve(cx),
        "members" => href!(t::members::index, t::slug: slug).resolve(cx),
        "roles" => href!(t::roles::index, t::slug: slug).resolve(cx),
        "api_keys" => href!(t::api_keys::index, t::slug: slug).resolve(cx),
        _ => href!(t::index, t::slug: slug).resolve(cx),
    }
}

/// The `<head>` both documents share. `live` is where a signed-in page
/// hears that something it shows has changed.
#[component]
async fn head(cx: &Cx, title: &str, #[default] live: Option<String>) -> Result<impl View> {
    Ok(view! {
        <head>
            <meta charset="utf-8">
            <meta name="viewport" content="width=device-width, initial-scale=1">
            <title>(title)</title>
            <link rel="stylesheet" href=(tailwind::stylesheet!())>
            topcoat::runtime::script()
            <script type="module" src=(asset!("../app/auth/auth.js"))></script>
            <script type="module" src=(asset!("../app/ui/search.js"))></script>
            if let Some(live) = &live {
                <meta name="timada-live" content=(live)>
                <script type="module" src=(asset!("../app/ui/live.js"))></script>
            }
            topcoat::dev::script()
        </head>
    })
}

/// One link of the rail.
#[component]
async fn nav_item(
    cx: &Cx,
    href: String,
    label: &str,
    symbol: IconData,
    #[default] active: bool,
) -> Result<impl View> {
    Ok(view! {
        sidebar_menu_item(
            sidebar_menu_button(
                href: Some(href.as_str()),
                active: active,
                tooltip: Some(label),
                <span class="flex size-8 shrink-0 items-center justify-center rounded-lg bg-sidebar-icon/10 text-sidebar-icon in-data-[active=true]:text-sidebar-icon-active [&>svg]:size-[18px]">
                    icon(data: symbol)
                </span>
                <span>(label)</span>
            )
        )
    })
}

/// The rail's groups: the tenant's sections first, then the visitor's own
/// pages, then the platform for administrators.
#[component]
async fn rail_groups(cx: &Cx, user: Option<&UserState>, shell: Shell<'_>) -> Result<impl View> {
    let current = shell.current;
    Ok(view! {
        if let Some((tenant, nav)) = shell.tenant {
            <div class="px-4 pt-1 md:group-data-[collapsible=icon]/sidebar:hidden">
                <a
                    href=(href!(crate::app::t::slug::index, slug: tenant.slug.clone()))
                    class="block truncate text-sm font-semibold text-sidebar-foreground hover:underline"
                    aria-current=((current == "home").then_some("page"))
                >
                    (&tenant.name)
                </a>
                if tenant.is_suspended() {
                    badge(variant: BadgeVariant::Warning, attrs: attributes! { class="mt-1" }, "suspended")
                }
            </div>
            for group in Group::ALL {
                if SECTIONS.iter().any(|s| s.group == group && allowed(nav, s.key)) {
                    sidebar_group(
                        sidebar_group_label((group.label()))
                        sidebar_group_content(
                            sidebar_menu(
                                for s in SECTIONS.iter().filter(|s| s.group == group && allowed(nav, s.key)) {
                                    nav_item(
                                        href: section_url(cx, &tenant.slug, s.key),
                                        label: s.label,
                                        symbol: s.icon.clone(),
                                        active: current == s.key,
                                    )
                                }
                            )
                        )
                    )
                }
            }
        }
        if user.is_some() {
            sidebar_group(
                sidebar_group_label("Workspace")
                sidebar_group_content(
                    sidebar_menu(
                        nav_item(href: href!(crate::app::home).resolve(cx), label: "Dashboard", symbol: icons::DASHBOARD, active: current == "dashboard")
                        nav_item(href: href!(crate::app::companies::index).resolve(cx), label: "Companies", symbol: icons::COMPANIES, active: current == "companies")
                        nav_item(href: href!(crate::app::research::index).resolve(cx), label: "Research", symbol: icons::RESEARCH, active: current == "research")
                        nav_item(href: href!(crate::app::auth::account::account).resolve(cx), label: "Account", symbol: icons::ACCOUNT, active: current == "account")
                    )
                )
            )
        }
        if user.is_some_and(|user| user.is_admin) {
            sidebar_group(
                sidebar_group_label("Platform")
                sidebar_group_content(
                    sidebar_menu(
                        nav_item(href: href!(crate::app::admin::tenants::tenants).resolve(cx), label: "Tenants", symbol: icons::TENANTS, active: current == "admin_tenants")
                        nav_item(href: href!(crate::app::admin::users::users).resolve(cx), label: "Users", symbol: icons::USERS, active: current == "admin_users")
                        nav_item(href: href!(crate::app::admin::companies::index).resolve(cx), label: "All companies", symbol: icons::COMPANIES, active: current == "admin_companies")
                        nav_item(href: href!(crate::app::admin::research::index).resolve(cx), label: "Research spend", symbol: icons::RESEARCH, active: current == "admin_research")
                        nav_item(href: href!(crate::app::admin::cluster::index).resolve(cx), label: "This node", symbol: icons::DASHBOARD, active: current == "admin_cluster")
                    )
                )
            )
        }
    })
}

/// Light / Dark / System, a form in the rail's footer.
#[component]
async fn theme_switch(cx: &Cx, scheme: Scheme, here: &str) -> Result<impl View> {
    Ok(view! {
        <form
            method="post"
            action=(href!(crate::app::ui::theme::theme))
            class="flex justify-center md:group-data-[collapsible=icon]/sidebar:hidden"
            aria-label="Theme"
        >
            <input type="hidden" name="next" value=(here)>
            <div class="flex rounded-2xl border border-sidebar-border p-0.5">
                for option in Scheme::ALL {
                    <button
                        name="scheme"
                        value=(option.as_str())
                        aria-pressed=(if option == scheme { "true" } else { "false" })
                        class="inline-flex items-center gap-1.5 rounded-xl px-2.5 py-1 text-xs font-medium text-sidebar-muted transition-colors hover:text-sidebar-foreground aria-pressed:bg-sidebar-accent aria-pressed:text-sidebar-foreground [&>svg]:size-3.5"
                    >
                        icon(data: option.icon())
                        <span>(option.label())</span>
                    </button>
                }
            </div>
        </form>
    })
}

/// The first letters of a user's label, for the avatar.
pub fn initials(label: &str) -> String {
    let mut letters: String = label
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect();
    if letters.is_empty() {
        letters.push('?');
    }
    letters.to_uppercase()
}

/// The topbar's search: a plain GET form onto the tenant's product list,
/// which Ctrl+K focuses (`search.js`). Its accessible name avoids the word
/// "Search" so a page's own search field stays the only one by that label.
#[component]
async fn search_box(cx: &Cx, action: &str) -> Result<impl View> {
    Ok(view! {
        <form role="search" method="get" action=(action) class="relative min-w-0 flex-1">
            <span class="pointer-events-none absolute inset-y-0 left-4 flex items-center text-muted-foreground [&>svg]:size-4">
                icon(data: icons::SEARCH)
            </span>
            <input
                id="topbar-search"
                name="q"
                type="search"
                aria-label="Find a product"
                placeholder="Search products…"
                autocomplete="off"
                class="h-11 w-full rounded-full border border-border bg-card pr-4 pl-11 text-sm text-foreground shadow-xs outline-none placeholder:text-muted-foreground focus-visible:ring-2 focus-visible:ring-ring sm:pr-16"
            >
            <kbd class="pointer-events-none absolute inset-y-0 right-3 my-auto hidden h-6 items-center rounded-md border border-border bg-muted px-1.5 font-sans text-[11px] text-muted-foreground sm:flex" aria-hidden="true">"Ctrl K"</kbd>
        </form>
    })
}

/// The right end of the topbar: the account menu behind the avatar, which
/// says who is signed in (its accessible name too, for the browser tests)
/// and holds the account link and the sign-out button. A native popover, so
/// it opens and signs out without scripts.
#[component]
async fn user_menu(cx: &Cx, user: Option<&UserState>) -> Result<impl View> {
    Ok(view! {
        if let Some(user) = user {
            let menu = element_id(cx);
            let signed_in_as = format!("Signed in as {}", user.label);
            dropdown_menu(
                dropdown_menu_trigger(
                    target: &menu,
                    attrs: attributes! { aria-label=(&signed_in_as) title=(&signed_in_as) class="rounded-full" },
                    <span class="relative inline-flex">
                        avatar(size: AvatarSize::Md, avatar_fallback(attrs: attributes! { class="bg-primary/15 text-primary" }, (initials(&user.label))))
                        <span class="absolute right-0 bottom-0 size-2.5 rounded-full border-2 border-background bg-success" aria-hidden="true"></span>
                    </span>
                )
                dropdown_menu_content(
                    id: &menu,
                    align: FloatingAlign::End,
                    attrs: attributes! { class="min-w-56" },
                    <p class="px-2 py-1.5">
                        <span class="block text-xs text-muted-foreground">"Signed in as"</span>
                        <span class="block truncate text-sm font-medium">(&user.label)</span>
                    </p>
                    dropdown_menu_separator()
                    dropdown_menu_item(close: Some(&menu), <a class="flex items-center gap-2" href=(href!(crate::app::auth::account::account))>icon(data: icons::ACCOUNT) "Account"</a>)
                    dropdown_menu_separator()
                    <form method="post" action=(href!(crate::app::auth::logout::logout))>
                        dropdown_menu_item(attrs: attributes! { type="submit" }, icon(data: icons::LOG_OUT) "Sign out")
                    </form>
                )
            )
        } else {
            <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(href!(crate::app::auth::login::login))>
                icon(data: icons::LOG_IN)
                "Sign in"
            </a>
        }
    })
}

/// The HTML document of a signed-in page: rail, topbar, content.
#[component]
pub async fn document(
    cx: &Cx,
    title: &str,
    shell: Shell<'_>,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    let user = current_user(cx).await;
    let scheme = theme::scheme(cx);
    let open = signal(cx, || theme::rail_open(cx));
    let mobile_open = signal(cx, || false);
    let here = uri(cx).path().to_owned();
    let search = shell
        .tenant
        .filter(|(_, nav)| nav.products)
        .map(|(tenant, _)| section_url(cx, &tenant.slug, "products"));
    let live = Some(match (shell.listens, shell.tenant) {
        (Some(at), _) => at.to_owned(),
        (None, Some((tenant, _))) => {
            href!(crate::app::t::slug::live::live, slug: tenant.slug.clone()).resolve(cx)
        }
        (None, None) => href!(crate::app::live::live).resolve(cx),
    });
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" class=(scheme.html_class())>
            head(title: title, live: live)
            <body class="min-h-svh bg-background text-foreground">
                sidebar_provider(
                    sidebar(
                        open: $(open.get()),
                        mobile_open: $(mobile_open.get()),
                        collapsible: SidebarCollapsible::Icon,
                        sheet_attrs: attributes! { id="app-sidebar" },
                        <div class="flex h-16 shrink-0 items-center justify-between gap-2 px-4 md:group-data-[collapsible=icon]/sidebar:h-auto md:group-data-[collapsible=icon]/sidebar:flex-col md:group-data-[collapsible=icon]/sidebar:px-0 md:group-data-[collapsible=icon]/sidebar:py-3">
                            <a href=(href!(crate::app::home)) class="flex min-w-0 items-center gap-2.5 text-lg font-semibold" aria-label="Timada">
                                <span class="flex size-9 shrink-0 items-center justify-center rounded-xl bg-primary text-primary-foreground [&>svg]:size-5">
                                    icon(data: icons::TENANTS)
                                </span>
                                <span class="truncate md:group-data-[collapsible=icon]/sidebar:hidden">"Timada"</span>
                            </a>
                            <span class="hidden md:contents">
                                <button
                                    type="button"
                                    data-sidebar="trigger"
                                    aria-label="Toggle sidebar"
                                    :aria-expanded=$(if open.get() { "true" } else { "false" })
                                    class="flex size-8 shrink-0 items-center justify-center rounded-full border border-sidebar-border text-sidebar-muted transition-colors hover:bg-sidebar-accent hover:text-sidebar-foreground focus-visible:ring-2 focus-visible:ring-sidebar-ring focus-visible:outline-none [&>svg]:size-4 md:group-data-[collapsible=icon]/sidebar:[&>svg]:rotate-180"
                                    @click=$(|_e: Event| {
                                        if open.get() {
                                            open.set(false);
                                            raw!("document.cookie = 'timada_rail=closed; Path=/; Max-Age=31536000; SameSite=Lax'")
                                        } else {
                                            open.set(true);
                                            raw!("document.cookie = 'timada_rail=open; Path=/; Max-Age=31536000; SameSite=Lax'")
                                        }
                                    })
                                >
                                    icon(data: icons::CHEVRON_LEFT)
                                </button>
                            </span>
                            button(
                                variant: ButtonVariant::Ghost,
                                size: ButtonSize::Icon,
                                attrs: attributes! {
                                    type="button"
                                    class="md:hidden"
                                    aria-label="Close menu"
                                    @click=$(|_e: Event| mobile_open.set(false))
                                },
                                icon(data: icons::CLOSE)
                            )
                        </div>
                        sidebar_content(
                            rail_groups(user: user, shell: shell)
                        )
                        sidebar_footer(
                            attrs: attributes! { class="border-t border-sidebar-border py-3" },
                            theme_switch(scheme: scheme, here: &here)
                        )
                    )
                    sidebar_inset(
                        <header class="sticky top-0 z-20 flex h-18 shrink-0 items-center gap-3 bg-background/90 px-4 text-foreground backdrop-blur">
                            sidebar_trigger(
                                open: $(mobile_open.get()),
                                attrs: attributes! {
                                    class="md:hidden"
                                    aria-controls="app-sidebar"
                                    @click=$(|_e: Event| mobile_open.set(true))
                                },
                            )
                            if let Some(action) = &search {
                                search_box(action: action)
                            } else {
                                <div class="min-w-0 flex-1"></div>
                            }
                            <div class="flex shrink-0 items-center gap-1 sm:gap-2">
                                user_menu(user: user)
                            </div>
                        </header>
                        <div class="w-full p-4 md:p-5" data-follows=((!shell.follows.is_empty()).then_some(shell.follows))>
                            (child)
                        </div>
                    )
                )
            </body>
        </html>
    })
}

/// The HTML document of a signed-out page: the content centred, no rail.
#[component]
pub async fn auth_document(cx: &Cx, title: &str, #[default] child: Child<'_>) -> Result<impl View> {
    let scheme = theme::scheme(cx);
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" class=(scheme.html_class())>
            head(title: title)
            <body class="min-h-svh bg-background text-foreground">
                <main class="flex min-h-svh flex-col items-center justify-center p-6">
                    <a href=(href!(crate::app::home)) class="mb-6 flex items-center gap-2 text-lg font-semibold" aria-label="Timada">
                        <span class="flex size-9 items-center justify-center rounded-lg bg-primary text-primary-foreground [&>svg]:size-5">
                            icon(data: icons::TENANTS)
                        </span>
                        "Timada"
                    </a>
                    <div class="w-full max-w-md">(child)</div>
                </main>
            </body>
        </html>
    })
}
