use serde::Deserialize;
use timada_pages::CrawlerSettings;
use timada_tenancy::PERMISSION_PAGES_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::crawlers_url;
use crate::app::t::slug::announcements::{error_code, pages};
use crate::app::t::slug::require_tenant;

/// The choice as the merchant fills it in; a box left unticked posts
/// nothing.
#[derive(Deserialize)]
pub struct CrawlersForm {
    #[serde(default)]
    training_refused: String,
}

/// Sets what the shop tells crawlers as the form says and lands back on
/// the page.
#[route(POST)]
pub async fn set(cx: &Cx, Form(form): Form<CrawlersForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PAGES_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let training_refused = !form.training_refused.is_empty();
    let set = pages(&access)?
        .set_crawlers(&access.user_id, CrawlerSettings { training_refused })
        .await;
    match set {
        Ok(()) if training_refused => Ok(see_other(crawlers_url(
            cx,
            slug,
            None,
            Some(
                "Saved: the storefront's robots.txt asks the training crawlers to stay out, in a moment.",
            ),
        ))),
        Ok(()) => Ok(see_other(crawlers_url(
            cx,
            slug,
            None,
            Some("Saved: the storefront's robots.txt welcomes the training crawlers, in a moment."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(crawlers_url(
            cx,
            slug,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
