//! `/t/{slug}/languages`: the languages the storefront is read in, for
//! members with `pages:read`; those with `pages:manage` set them. The main
//! one is what the products, the categories, the pages and the articles are
//! written in; each of the others has its translations beside them. Read
//! from the tenant's own stream, so a change shows at once here; the
//! storefront follows a moment later.
//!
//! A language may also be worded for one country (`en-gb`): one more set
//! of addresses (`/en-gb/…`), which search engines are told is that
//! country's, and which says only what the country says differently.
//!
//! Below the form, each of the other languages lists the pages the
//! storefront shows that it does not say yet ([`crate::language_pages`]):
//! a language is shown as soon as it is saved, whatever is left to write,
//! so the list is the warning.

pub mod set;

use timada_core::db::Db;
use timada_core::languages::{LANGUAGES, countries, hreflang, language_name, wording_name};
use timada_pages::{MAX_LANGUAGE_COUNTRIES, MAX_OTHER_LANGUAGES};
use timada_tenancy::{PERMISSION_PAGES_MANAGE, PERMISSION_PAGES_READ};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::announcements::pages;
use super::pages::page_id::{page_id, translations};
use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::auth::Flash;
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::button;
use crate::components::checkbox::checkbox;
use crate::components::field::{field, field_description, field_label};
use crate::components::select::select;
use crate::language_pages::{self, ToWrite};
use crate::ui::{
    LINK, Shell, Tone, document, icons, notice, page_header, section_card, status_badge,
};
use topcoat::icon::icon;

#[topcoat::router::query_params(error = bad_request)]
struct LanguagesQuery {
    error: Option<String>,
    message: Option<String>,
}

/// The page, with a flash error code or message.
pub fn languages_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access.require_permission(cx, PERMISSION_PAGES_READ).await?;
    let query = query_params::<LanguagesQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let can_manage = access.can(cx, PERMISSION_PAGES_MANAGE).await?;
    let languages = pages(&access)?
        .languages()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let state = if languages.is_some() { "set" } else { "none" };
    let main = languages
        .as_ref()
        .map(|languages| languages.main.clone())
        .unwrap_or_default();
    let languages = languages.unwrap_or_default();
    let others = languages.others.clone();
    // A country's wording reads its language's pages: the languages are
    // what there is to write, the one of a country alone among them.
    let mut pages_left = language_pages::to_write(
        access.executor()?,
        context::<Db>(cx),
        access.tenant_id(),
        &languages.spoken(),
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?;
    // The main language first, when a seed's words still stand in it:
    // every visitor without a translation reads them.
    if state == "set"
        && let Some(seeded) = language_pages::main_to_write(
            access.executor()?,
            context::<Db>(cx),
            access.tenant_id(),
            &main,
        )
        .await
        .map_err(topcoat::Error::from_anyhow)?
    {
        pages_left.insert(0, seeded);
    }
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let title = format!("Languages · {}", tenant.name);
    // The mails follow these languages until the shop picks their own:
    // said here, where a language is opened, once theirs leave one out.
    let not_mailed = (state == "set")
        .then(|| crate::mail::not_mailed_notice(&tenant, &languages))
        .flatten();
    let mail_url = super::mail::mail_tab_url(cx, &slug, super::mail::Tab::Mails, None, None);
    let for_countries = languages.countries;
    let country_limit = format!(
        "Up to {MAX_LANGUAGE_COUNTRIES}. Each has its own addresses, which search engines are told are that country's, and shows the country's prices where you price it apart. It says only what the country says differently: the rest is read from its language, whether your storefront is read in that one alone or not. Taken off, its addresses lead to the same pages in its language, still at the country's prices."
    );
    let limit = format!(
        "Up to {MAX_OTHER_LANGUAGES}. A language taken off keeps its translations for the day it comes back; until then its addresses lead to the same products and categories in the main language."
    );

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "languages"),
            page_header(
                title: "Languages",
                subtitle: Some("The languages your storefront is read in. Your products, categories, pages and articles are written in the main one, and translated into the others; where a translation is missing, a visitor reads the main wording."),
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            section_card(
                title: Some("Storefront languages"),
                <form method="post" action=(href!(set::set, slug: slug.clone())) class="flex flex-col gap-4" data-shop-languages=(state)>
                    <fieldset class="contents" disabled=(!can_manage)>
                        field(
                            attrs: attributes! { class="max-w-xs" },
                            field_label(attrs: attributes! { for="shop-main-language" }, "Main language")
                            field_description(attrs: attributes! { id="shop-main-language-hint" }, "The one everything is written in today. Its addresses carry no language; the others' start with theirs, as in " <code>"/en/…"</code> ".")
                            select(
                                attrs: attributes! { id="shop-main-language" name="main" aria-describedby="shop-main-language-hint" required="" },
                                if state == "none" {
                                    <option value="" selected="">"Choose…"</option>
                                }
                                for (code, name) in LANGUAGES {
                                    <option value=(code) selected=(*code == main)>(name)</option>
                                }
                            )
                        )
                        <fieldset class="min-w-0" aria-describedby="shop-other-languages-hint">
                            <legend class="text-sm font-medium">"Translated into"</legend>
                            <p id="shop-other-languages-hint" class="mt-1 text-sm text-muted-foreground">(limit)</p>
                            <div class="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 sm:grid-cols-3 md:grid-cols-4">
                                for (code, name) in LANGUAGES {
                                    <label class="flex items-center gap-2 py-0.5 text-sm" data-language-option=(code)>
                                        checkbox(attrs: attributes! {
                                            name=(format!("{}{code}", set::LANGUAGE_FIELD_PREFIX)) value="on"
                                            checked=(others.iter().any(|other| other == code))
                                        })
                                        (name)
                                    </label>
                                }
                            </div>
                        </fieldset>
                        <fieldset class="min-w-0" aria-describedby="shop-language-countries-hint" data-language-countries=(for_countries.len())>
                            <legend class="text-sm font-medium">"Worded for a country"</legend>
                            <p id="shop-language-countries-hint" class="mt-1 text-sm text-muted-foreground">(country_limit)</p>
                            if !for_countries.is_empty() {
                                <ul class="mt-2 flex flex-col gap-1">
                                    for code in &for_countries {
                                        <li>
                                            <label class="flex flex-wrap items-center gap-2 py-0.5 text-sm" data-language-country=(code)>
                                                checkbox(attrs: attributes! {
                                                    name=(format!("{}{code}", set::LANGUAGE_FIELD_PREFIX)) value="on" checked=""
                                                })
                                                (wording_name(code))
                                                <span class="text-muted-foreground">"at " <code>(format!("/{code}/…"))</code> ", told to search engines as " <code>(hreflang(code))</code></span>
                                            </label>
                                        </li>
                                    }
                                </ul>
                            }
                            <div class="mt-3 flex flex-wrap items-end gap-3">
                                field(
                                    attrs: attributes! { class="w-48" },
                                    field_label(attrs: attributes! { for="shop-add-language" }, "Add a language")
                                    select(
                                        attrs: attributes! { id="shop-add-language" name=(set::ADD_LANGUAGE_FIELD) },
                                        <option value="" selected="">"Choose…"</option>
                                        for (code, name) in LANGUAGES {
                                            <option value=(code)>(name)</option>
                                        }
                                    )
                                )
                                field(
                                    attrs: attributes! { class="w-64" },
                                    field_label(attrs: attributes! { for="shop-add-country" }, "as read in")
                                    select(
                                        attrs: attributes! { id="shop-add-country" name=(set::ADD_COUNTRY_FIELD) },
                                        <option value="" selected="">"Choose a country…"</option>
                                        for (code, name) in countries() {
                                            <option value=(code)>(name)</option>
                                        }
                                    )
                                )
                            </div>
                        </fieldset>
                        if can_manage {
                            <div>button(attrs: attributes! { type="submit" }, "Save the languages")</div>
                        }
                    </fieldset>
                </form>
            )

            if let Some(not_mailed) = &not_mailed {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="note" class="mb-6" data-languages-not-mailed="" },
                    icon(data: icons::WARNING)
                    alert_description((not_mailed) " " <a class=(LINK) href=(&mail_url)>"Choose the mails' languages"</a>)
                )
            }

            if !pages_left.is_empty() {
                section_card(
                    title: Some("Pages to write"),
                    description: Some("A language is shown as soon as it is saved. Until a page is written in it, its visitors read the main language's text, or the placeholder a seed left, which says what to write and is no legal text. A country may ask for its own legal notice and terms of sale: in Germany, an Impressum and a Widerrufsbelehrung."),
                    attrs: attributes! { data-pages-to-write="" },
                    <div class="flex flex-col gap-5 px-6">
                        for language in &pages_left {
                            <div data-language-pages=(&language.language) data-pages-left=(language.to_write.len())>
                                <h3 class="text-sm font-medium">(language_name(&language.language).unwrap_or(&language.language))</h3>
                                if language.shown == 0 {
                                    <p class="mt-1 text-sm text-muted-foreground">"Your storefront shows no page of yours yet."</p>
                                } else if language.to_write.is_empty() {
                                    <p class="mt-1 text-sm text-muted-foreground">
                                        (if language.shown == 1 { "Its one page is written.".to_owned() } else { format!("Its {} pages are written.", language.shown) })
                                    </p>
                                } else {
                                    <p class="mt-1 text-sm text-muted-foreground">
                                        (format!("{} of {} still to write:", language.to_write.len(), language.shown))
                                    </p>
                                    <ul class="mt-2 flex flex-col gap-1.5">
                                        for page in &language.to_write {
                                            <li class="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm" data-page-to-write=(page.why.as_str())>
                                                // A page to write in the main
                                                // language is written on its own
                                                // form, another on its card there.
                                                <a class=(LINK) lang=(&main) href=(if language.language == main {
                                                    href!(super::pages::page_id::index, slug: slug.clone(), page_id: page.id.clone()).resolve(cx).to_string()
                                                } else {
                                                    format!(
                                                        "{}#translation-{}",
                                                        href!(translations::index, slug: slug.clone(), page_id: page.id.clone()).resolve(cx),
                                                        language.language
                                                    )
                                                })>(&page.title)</a>
                                                status_badge(
                                                    tone: match page.why { ToWrite::Missing => Tone::Warning, ToWrite::Placeholder => Tone::Danger },
                                                    (page.why.label())
                                                )
                                            </li>
                                        }
                                    </ul>
                                }
                            </div>
                        }
                    </div>
                )
            }
        )
    })
}
