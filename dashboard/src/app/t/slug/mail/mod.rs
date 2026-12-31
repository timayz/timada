//! `/t/{slug}/mail`, for members with `mail:manage`: the shop's own mail
//! servers and which one sends what, then the wording and look of its
//! mails. The mails to its shoppers go out through the server picked for
//! them, else through the platform's server under the shop's name; its
//! marketing only ever goes out through the server picked for it.

pub mod branding;
pub mod languages;
pub mod parcel_mails;
pub mod servers;
pub mod templates;

use std::sync::Arc;

use timada_core::Rendition;

use timada_identity::UserState;
use timada_tenancy::{
    LANGUAGES, MAIL_SECURITY_STARTTLS, MAX_MAIL_FOOTER_LEN, MAX_MAIL_SERVERS, MailServerSettings,
    MailWording, PERMISSION_MAIL_MANAGE, ShopMailKind, language_name,
};
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::auth::Flash;
use crate::auth::{require_user, user_labels};
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::checkbox::checkbox;
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::components::textarea::textarea;
use crate::media::Media;
use crate::shop_mail::ShopMail;
use crate::ui::{
    LINK, PageTab, Shell, Tone, document, empty_row, fact, facts, format_time, icons, notice,
    page_header, page_tabs, section_card, status_badge,
};

#[topcoat::router::query_params(error = bad_request)]
struct MailQuery {
    tab: Option<String>,
    error: Option<String>,
    message: Option<String>,
}

/// The part of the page shown, named in the URL so that an action comes back
/// to the tab it was sent from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// The servers, and which one sends what.
    Servers,
    /// The languages, the parcel news and the wording of each mail.
    Mails,
    /// The logo, the colour and the footer every mail carries.
    Look,
}

impl Tab {
    /// What `?tab=` says; nothing for the tab the page opens on.
    fn key(self) -> Option<&'static str> {
        match self {
            Self::Servers => None,
            Self::Mails => Some("mails"),
            Self::Look => Some("look"),
        }
    }

    fn of(key: Option<&str>) -> Self {
        [Self::Mails, Self::Look]
            .into_iter()
            .find(|tab| tab.key() == key)
            .unwrap_or(Self::Servers)
    }
}

#[derive(serde::Serialize)]
struct TabQuery<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    tab: Option<&'a str>,
    #[serde(flatten)]
    flash: Flash<'a>,
}

/// The page on its tab of servers.
pub fn mail_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    mail_tab_url(cx, slug, Tab::Servers, error, message)
}

/// The page on one of its tabs.
pub fn mail_tab_url(
    cx: &Cx,
    slug: &str,
    tab: Tab,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    href!(index, slug: slug.to_owned())
        .query(TabQuery {
            tab: tab.key(),
            flash: Flash { error, message },
        })
        .resolve(cx)
}

/// Where a member's test mails go unless they say otherwise: their own
/// address.
pub fn own_address(user: &UserState) -> String {
    user.password
        .as_ref()
        .map(|password| password.email.clone())
        .or_else(|| {
            user.oauth2_accounts
                .iter()
                .find_map(|account| account.email.clone())
        })
        .unwrap_or_default()
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_MAIL_MANAGE)
        .await?;
    let query = query_params::<MailQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let user = require_user(cx).await?;
    let test_to = own_address(user);
    let storefront_languages = super::announcements::pages(&access)?
        .languages()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let TenantAccess { tenant, .. } = access;
    let enabled = context::<ShopMail>(cx).enabled();
    let slug = tenant.slug.clone();
    let title = format!("Mail · {}", tenant.name);
    // What goes out through which server here: with shop servers off, the
    // shop's mails through the platform's and no marketing.
    let shop_mails = tenant.shop_mails_server().filter(|_| enabled).cloned();
    let marketing = tenant.marketing_server().filter(|_| enabled).cloned();
    // What the merchant picked, for the form.
    let picked_shop_mails = tenant.shop_mails_server().map(|server| server.id.clone());
    let picked_marketing = tenant.marketing_server().map(|server| server.id.clone());
    let servers: Vec<(MailServerSettings, bool, bool)> = tenant
        .mail_servers
        .iter()
        .map(|server| {
            let (shop_mails, marketing) = servers::picked_for(&tenant, &server.id);
            (server.clone(), shop_mails, marketing)
        })
        .collect();
    let add_title = if servers.is_empty() {
        "Send from your own server"
    } else {
        "Add a server"
    };
    let full = servers.len() >= MAX_MAIL_SERVERS;
    // The form below, while one more server can be added.
    let add_link = (enabled && !full).then(|| ("Add a server", "#mail-add-server".to_owned()));
    let add_action = href!(servers::add::add, slug: slug.clone()).resolve(cx);
    let blank = MailServerSettings {
        port: 587,
        security: MAIL_SECURITY_STARTTLS.to_owned(),
        ..Default::default()
    };
    let shop_languages: Vec<String> = tenant
        .mail_languages()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let default_language = tenant.mail_default_language().to_owned();
    let worded_in: Vec<&str> = ShopMailKind::WORDED_IN
        .iter()
        .map(|code| language_name(code).unwrap_or(code))
        .collect();
    let languages_hint = format!(
        "Your shop mails each shopper in the language they browse in when it is one of these, and in the default language otherwise. Every mail has a built-in wording in {}: ticking one of them is enough, and its readers get that wording unless you write your own in their language. In another language a mail goes out in the wording you wrote in the default language, and in the built-in English one until you write any.",
        worded_in.join(", ")
    );
    // Whether the list below is the storefront's, no other having been saved.
    let follows_storefront = tenant.mails_follow_storefront();
    // The storefront's languages the mails do not follow.
    let not_mailed = storefront_languages
        .as_ref()
        .and_then(|languages| crate::mail::not_mailed_notice(&tenant, languages));
    let parcel_mails: Vec<(ShopMailKind, bool)> = ShopMailKind::PARCEL_MAILS
        .into_iter()
        .map(|kind| (kind, tenant.sends_parcel_mail(kind)))
        .collect();
    let editors: Vec<String> = ShopMailKind::ALL
        .iter()
        .flat_map(|kind| {
            shop_languages
                .iter()
                .filter_map(|language| tenant.mail_template_in(*kind, language))
        })
        .map(|template| template.saved_by.clone())
        .collect();
    let labels = user_labels(cx, &editors).await?;
    let branding = tenant.mail_branding.clone().unwrap_or_default();
    let logo_url = branding
        .logo
        .as_ref()
        .map(|logo| context::<Arc<Media>>(cx).url(&tenant.id, &logo.id, Rendition::Listing));
    let max_footer = MAX_MAIL_FOOTER_LEN.to_string();
    // Each mail, and for each language the shop mails in, who worded it.
    // Whose wording goes out when the merchant wrote none in the language.
    type Wording = (String, &'static str, Option<(String, u64)>, String);
    let mails: Vec<(ShopMailKind, Vec<Wording>)> = ShopMailKind::ALL
        .into_iter()
        .map(|kind| {
            let wordings = shop_languages
                .iter()
                .map(|language| {
                    let edited = tenant.mail_template_in(kind, language).map(|template| {
                        let by = labels
                            .get(&template.saved_by)
                            .cloned()
                            .unwrap_or_else(|| template.saved_by.clone());
                        (by, template.saved_at)
                    });
                    let out = match tenant.mail_wording_for(kind, language) {
                        MailWording::DefaultLanguage(default) => format!(
                            "Your {} wording goes out: none is written in this language",
                            language_name(default).unwrap_or(default)
                        ),
                        MailWording::BuiltInEnglish => "Built-in wording, in English".to_owned(),
                        MailWording::Own | MailWording::BuiltIn => "Built-in wording".to_owned(),
                    };
                    (
                        language.clone(),
                        language_name(language).unwrap_or("Unknown"),
                        edited,
                        out,
                    )
                })
                .collect();
            (kind, wordings)
        })
        .collect();
    let tab = Tab::of(query.tab.as_deref());
    let page_tab = |of: Tab, label: &'static str, count: Option<usize>| PageTab {
        label,
        href: mail_tab_url(cx, &slug, of, None, None),
        count,
        current: tab == of,
    };
    let tabs = [
        page_tab(Tab::Servers, "Servers", Some(servers.len())),
        page_tab(Tab::Mails, "Mails to shoppers", None),
        page_tab(Tab::Look, "Look", None),
    ];

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "mail"),
            page_header(title: "Mail", subtitle: Some("The servers your shop's mails go out through, and what those mails say."))
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            if !enabled {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-6" },
                    icon(data: icons::WARNING)
                    alert_description(
                        "Shop mail servers are not enabled on this platform: the operator has to set them up first."
                    )
                )
            }

            page_tabs(label: "Mail sections", tabs: &tabs)

            if tab == Tab::Servers {
                section_card(
                    title: Some("Mail servers"),
                    description: Some("The servers your shop sends through, and which one sends what. Without one picked, the mails to your shoppers go out through the platform's server; marketing never does."),
                    action: add_link,
                    attrs: attributes! { data-mail-servers="" },
                    facts(
                        fact(
                            term: "Shop mails go out through",
                            attrs: attributes! { data-mail-server=(if shop_mails.is_some() { "own" } else { "platform" }) },
                            if let Some(server) = &shop_mails {
                                <span data-mail-from="">(server.from_name.as_deref().unwrap_or(&tenant.name)) " <" (&server.from_address) ">"</span>
                                " · " <code data-mail-host="">(&server.host) ":" (server.port)</code>
                            } else {
                                "The platform's server, under the name " <strong>(&tenant.name)</strong>
                            }
                        )
                        fact(
                            term: "Marketing goes out through",
                            attrs: attributes! { data-mail-marketing=(if marketing.is_some() { "own" } else { "none" }) },
                            if let Some(server) = &marketing {
                                (server.from_name.as_deref().unwrap_or(&tenant.name)) " <" (&server.from_address) ">"
                                " · " <code>(&server.host) ":" (server.port)</code>
                            } else {
                                "No server: newsletter campaigns and automated mails wait until you pick one."
                            }
                        )
                    )
                    <div class="mt-4">
                        table(
                            table_header(
                                table_row(
                                    table_head("Name")
                                    table_head("Sends from")
                                    table_head("Host")
                                    table_head("Picked for")
                                )
                            )
                            table_body(
                                if servers.is_empty() {
                                    empty_row(colspan: 4, text: "No server yet.")
                                }
                                for (server, shop_mails, marketing) in &servers {
                                    table_row(
                                        attrs: attributes! { data-mail-server-row=(&server.id) },
                                        table_cell(
                                            <a class=(LINK) href=(href!(servers::server_id::index, slug: slug.clone(), servers::server_id::server_id: server.id.clone()))>(server.label())</a>
                                        )
                                        table_cell((&server.from_address))
                                        table_cell(<code>(&server.host) ":" (server.port)</code>)
                                        table_cell(
                                            <div class="flex flex-wrap gap-1">
                                                if *shop_mails {
                                                    status_badge(tone: Tone::Success, attrs: attributes! { data-sends="shop-mails" }, "Shop mails")
                                                }
                                                if *marketing {
                                                    status_badge(tone: Tone::Info, attrs: attributes! { data-sends="marketing" }, "Marketing")
                                                }
                                            </div>
                                        )
                                    )
                                }
                            )
                        )
                    </div>
                )

                if !servers.is_empty() {
                    section_card(
                        title: Some("Which server sends what"),
                        description: Some("The mails to your shoppers can go through any of your servers, or the platform's. Marketing only ever goes through one of yours."),
                        attrs: attributes! { data-mail-picks="" },
                        <form method="post" action=(href!(servers::pick::pick, slug: slug.clone())) class="grid max-w-3xl gap-4 md:grid-cols-2">
                            field(
                                field_label(attrs: attributes! { for="mail-shop-mails" }, "Shop mails go through")
                                select(
                                    attrs: attributes! { id="mail-shop-mails" name="shop_mails" },
                                    <option value=(servers::pick::PLATFORM) selected=(picked_shop_mails.is_none())>"The platform's server, under the shop's name"</option>
                                    for (server, _, _) in &servers {
                                        <option value=(&server.id) selected=(picked_shop_mails.as_deref() == Some(server.id.as_str()))>
                                            (server.label()) " · " (&server.host)
                                        </option>
                                    }
                                )
                                <p class="text-sm text-muted-foreground">"Order confirmations, review requests, sign-in codes and newsletter confirmations."</p>
                            )
                            field(
                                field_label(attrs: attributes! { for="mail-marketing" }, "Marketing goes through")
                                select(
                                    attrs: attributes! { id="mail-marketing" name="marketing" },
                                    <option value=(servers::pick::NONE) selected=(picked_marketing.is_none())>"None: campaigns and automated mails wait"</option>
                                    for (server, _, _) in &servers {
                                        <option value=(&server.id) selected=(picked_marketing.as_deref() == Some(server.id.as_str()))>
                                            (server.label()) " · " (&server.host)
                                        </option>
                                    }
                                )
                                <p class="text-sm text-muted-foreground">"Newsletter campaigns and the automated mails of your scenarios."</p>
                            )
                            <div class="md:col-span-2">
                                button(attrs: attributes! { type="submit" }, "Save choices")
                            </div>
                        </form>
                    )
                }

                if enabled && !full {
                    section_card(
                        title: Some(add_title),
                        description: Some("Your mail provider gives these settings for sending (SMTP). Saving sends a test mail through them first: they are kept only if it goes out."),
                        attrs: attributes! { id="mail-add-server" class="scroll-mt-20" },
                        servers::server_form(action: add_action, current: &blank, shop_name: &tenant.name, test_to: &test_to)
                    )
                } else if enabled {
                    section_card(
                        title: Some("Add a server"),
                        <p class="text-sm text-muted-foreground">"Your shop keeps at most ten mail servers: delete one to add another."</p>
                    )
                }
            }

            if tab == Tab::Mails {
                section_card(
                    title: Some("Languages"),
                    description: Some(languages_hint.as_str()),
                    attrs: attributes! { data-mail-languages="" },
                    if let Some(not_mailed) = &not_mailed {
                        alert(
                            variant: AlertVariant::Warning,
                            attrs: attributes! { role="note" class="mb-4" data-mail-not-mailed="" },
                            icon(data: icons::WARNING)
                            alert_description((not_mailed) " Tick them below for their shoppers to be mailed in their language.")
                        )
                    }
                    if follows_storefront {
                        <p class="mb-4 text-sm text-muted-foreground" data-mail-follows-storefront="">
                            "These are the languages your storefront is read in: your mails follow them, and a language you open there becomes one of these. Saving a list here ends that: your mails then keep the languages you saved."
                        </p>
                    }
                    <form method="post" action=(href!(languages::save, slug: slug.clone())) class="flex flex-col gap-4">
                        field(
                            attrs: attributes! { class="max-w-xs" },
                            field_label(attrs: attributes! { for="mail-default-language" }, "Default language")
                            select(
                                attrs: attributes! { id="mail-default-language" name="default" },
                                for (code, name) in LANGUAGES {
                                    <option value=(code) selected=(*code == default_language)>(name)</option>
                                }
                            )
                        )
                        <fieldset class="min-w-0">
                            <legend class="text-sm font-medium">"Also in"</legend>
                            <div class="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 sm:grid-cols-3 md:grid-cols-4">
                                for (code, name) in LANGUAGES {
                                    <label class="flex items-center gap-2 py-0.5 text-sm" data-language-option=(code)>
                                        checkbox(attrs: attributes! {
                                            name=(format!("{}{code}", languages::LANGUAGE_FIELD_PREFIX)) value="on"
                                            checked=(*code != default_language && shop_languages.iter().any(|language| language == code))
                                        })
                                        (name)
                                    </label>
                                }
                            </div>
                        </fieldset>
                        <div>
                            button(attrs: attributes! { type="submit" }, "Save languages")
                        </div>
                    </form>
                )

                section_card(
                    title: Some("Parcel news"),
                    description: Some("Mail your shoppers when a parcel followed for them gets this far, once per parcel, and its news while it is on its way, at most once a day. All go out unless you untick them, in the built-in wording of the shopper's language until you word them your way below."),
                    attrs: attributes! { data-parcel-mails="" },
                    <form method="post" action=(href!(parcel_mails::save, slug: slug.clone())) class="flex flex-col gap-4">
                        <div class="flex flex-col gap-1">
                            for (kind, on) in &parcel_mails {
                                <label class="flex items-center gap-2 py-0.5 text-sm" data-parcel-mail=(kind.key())>
                                    checkbox(attrs: attributes! {
                                        name=(format!("{}{}", parcel_mails::MAIL_FIELD_PREFIX, kind.key())) value="on"
                                        checked=(*on)
                                    })
                                    (kind.label())
                                    <span class="text-muted-foreground">(kind.description())</span>
                                </label>
                            }
                        </div>
                        <div>
                            button(attrs: attributes! { type="submit" }, "Save parcel news")
                        </div>
                    </form>
                )

                section_card(
                    title: Some("Mails to shoppers"),
                    description: Some("Word the mails your shop sends in your own way, in each of its languages. A mail you have not changed goes out as below."),
                    attrs: attributes! { data-mail-templates="" },
                    <ul class="divide-y divide-border">
                        for (kind, wordings) in &mails {
                            <li class="py-3" data-mail-template=(kind.key())>
                                <a class=(LINK)
                                    href=(href!(templates::kind::index, slug: slug.clone(), templates::kind::kind: kind.key().to_owned()))>
                                    (kind.label())
                                </a>
                                <p class="text-sm text-muted-foreground">(kind.description())</p>
                                <ul class="mt-2 space-y-1">
                                    for (code, name, edited, out) in wordings {
                                        <li class="flex items-center justify-between gap-4 text-sm" data-language=(code)>
                                            <a class=(LINK)
                                                href=(href!(templates::kind::language::index, slug: slug.clone(), templates::kind::kind: kind.key().to_owned(), templates::kind::language::language: code.clone()))>
                                                (name)
                                            </a>
                                            <span class="text-muted-foreground">
                                                if let Some((by, at)) = edited {
                                                    "Edited by " (by) " on " <time datetime=(at)>(format_time(*at))</time>
                                                } else {
                                                    <span data-mail-wording-out="">(out)</span>
                                                }
                                            </span>
                                        </li>
                                    }
                                </ul>
                            </li>
                        }
                    </ul>
                )
            }

            if tab == Tab::Look {
                section_card(
                    title: Some("Look of your mails"),
                    attrs: attributes! { data-mail-branding="" },
                    <p class="mb-4 text-sm text-muted-foreground">
                        "A logo, an accent colour and a footer, shared by all your mails. In your own wording, use "
                        <code>"{{ shop.logo_url }}"</code> ", " <code>"{{ shop.accent }}"</code> " and " <code>"{{ shop.footer }}"</code> "."
                    </p>
                    <form method="post" enctype="multipart/form-data" action=(href!(branding::save, slug: slug.clone())) class="flex max-w-xl flex-col gap-4">
                        if let Some(logo_url) = &logo_url {
                            <img src=(logo_url) alt="Your logo" data-mail-logo="" class="max-h-16 self-start rounded-lg border border-border bg-card p-1">
                            <label class="flex items-center gap-2 text-sm">
                                checkbox(attrs: attributes! { name="remove_logo" value="1" })
                                "Remove the logo"
                            </label>
                        }
                        field(
                            field_label(
                                attrs: attributes! { for="mail-logo" },
                                if logo_url.is_some() { "Replace the logo" } else { "Logo" }
                            )
                            input(attrs: attributes! { id="mail-logo" name="logo" type="file" accept="image/png,image/jpeg,image/webp,image/gif" })
                        )
                        field(
                            field_label(attrs: attributes! { for="mail-accent" }, "Accent colour")
                            input(attrs: attributes! {
                                id="mail-accent" name="accent" maxlength="7" placeholder="#1a73e8" pattern="#[0-9a-fA-F]{6}"
                                value=(branding.accent.as_deref().unwrap_or_default()) class="w-40 font-mono"
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="mail-footer" }, "Footer")
                            textarea(
                                attrs: attributes! {
                                    id="mail-footer" name="footer" rows="3" maxlength=(&max_footer)
                                    placeholder="Your shop's address, a line about returns…"
                                },
                                (branding.footer.as_deref().unwrap_or_default())
                            )
                        )
                        <div>
                            button(attrs: attributes! { type="submit" }, "Save the look")
                        </div>
                    </form>
                    if tenant.mail_branding.is_some() {
                        <form method="post" class="mt-4" action=(href!(branding::clear::clear, slug: slug.clone()))>
                            button(variant: ButtonVariant::Destructive, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Back to the plain look")
                        </form>
                    }
                )
            }
        )
    })
}
