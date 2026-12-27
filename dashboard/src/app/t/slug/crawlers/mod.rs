//! `/t/{slug}/crawlers`: what the storefront's `robots.txt` tells the
//! crawlers of AI companies, for members with `pages:read`; those with
//! `pages:manage` set it (#974). Three kinds of crawler read a shop: the
//! search engines', which the shop welcomes as it always did; the ones an
//! AI assistant sends to answer a question, welcome too, since they are
//! what brings an assistant's user to the shop; and the ones that gather
//! pages to train models, which bring nobody and are the merchant's choice.
//! Read from the tenant's own stream, so a change shows at once here; the
//! storefront follows a moment later.

pub mod set;

use timada_pages::{ASSISTANT_CRAWLERS, TRAINING_CRAWLERS};
use timada_tenancy::{PERMISSION_PAGES_MANAGE, PERMISSION_PAGES_READ};
use topcoat::{
    Result,
    context::Cx,
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::announcements::pages;
use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::auth::Flash;
use crate::components::button::button;
use crate::components::checkbox::checkbox;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::ui::{Shell, Tone, document, notice, page_header, section_card, status_badge};

#[topcoat::router::query_params(error = bad_request)]
struct CrawlersQuery {
    error: Option<String>,
    message: Option<String>,
}

/// The page, with a flash error code or message.
pub fn crawlers_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access.require_permission(cx, PERMISSION_PAGES_READ).await?;
    let query = query_params::<CrawlersQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let can_manage = access.can(cx, PERMISSION_PAGES_MANAGE).await?;
    let settings = pages(&access)?
        .crawlers()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let title = format!("AI crawlers · {}", tenant.name);
    let training = if settings.training_refused {
        "refused"
    } else {
        "welcome"
    };
    let assistants = ASSISTANT_CRAWLERS.join(", ");
    let trainers = TRAINING_CRAWLERS.join(", ");

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "crawlers"),
            page_header(
                title: "AI crawlers",
                subtitle: Some("What the storefront's robots.txt tells the programs that read it for a search engine or an AI company. The file is a request: the crawlers named here say they follow it."),
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            section_card(
                title: Some("Who reads the shop"),
                description: Some("Every crawler stays out of the cart, the checkout, the accounts and the listings narrowed by a filter, whatever it is here for."),
                attrs: attributes! { data-crawlers-training=(training) },
                table(
                    table_header(
                        table_row(
                            table_head("Crawlers")
                            table_head("What they are for")
                            table_head("The shop")
                        )
                    )
                    table_body(
                        table_row(
                            attrs: attributes! { data-crawlers="search" },
                            table_cell("Search engines, and every crawler not named below")
                            table_cell("List the shop's pages in a search engine's results.")
                            table_cell(status_badge(tone: Tone::Success, "Welcome"))
                        )
                        table_row(
                            attrs: attributes! { data-crawlers="assistants" },
                            table_cell(
                                "AI assistants"
                                <span class="block text-xs text-muted-foreground">(&assistants)</span>
                            )
                            table_cell("Read a page when an assistant looks for an answer or a product for its user: what lets it name the shop and send them there.")
                            table_cell(status_badge(tone: Tone::Success, "Welcome"))
                        )
                        table_row(
                            attrs: attributes! { data-crawlers="training" },
                            table_cell(
                                "AI training"
                                <span class="block text-xs text-muted-foreground">(&trainers)</span>
                            )
                            table_cell("Gather pages to train AI models. They send no visitor.")
                            table_cell(
                                if settings.training_refused {
                                    status_badge(tone: Tone::Neutral, "Asked to stay out")
                                } else {
                                    status_badge(tone: Tone::Success, "Welcome")
                                }
                            )
                        )
                    )
                )
            )

            section_card(
                title: Some("Your choice"),
                description: Some("Whether the shop's texts and pictures may be gathered to train AI models. It changes nothing to what search engines and AI assistants read, nor to the sales they bring: those are on the sales report, by kind of channel."),
                <form method="post" action=(href!(set::set, slug: slug.clone())) class="flex max-w-2xl flex-col gap-4">
                    <fieldset class="contents" disabled=(!can_manage)>
                        <label class="flex items-center gap-2 text-sm font-medium">
                            checkbox(attrs: attributes! { name="training_refused" value="on" checked=(settings.training_refused) })
                            "Ask the crawlers that train AI models to stay out of the shop"
                        </label>
                        if can_manage {
                            <div>button(attrs: attributes! { type="submit" }, "Save the choice")</div>
                        }
                    </fieldset>
                </form>
            )
        )
    })
}
