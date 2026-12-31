use serde::Deserialize;
use timada_tenancy::PERMISSION_TENANT_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::launch_url;
use crate::app::t::slug::require_tenant;

#[derive(Deserialize)]
pub struct CheckForm {
    #[serde(default)]
    country: String,
}

/// Asks for a country's market to be checked as a shopper there finds it.
/// The member's click is the asking; the reading is done after, by
/// `crate::market_check::subscription`, and the page says what was found.
#[route(POST)]
pub async fn check(cx: &Cx, Form(form): Form<CheckForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_TENANT_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let asked = crate::market_check::ask(
        access.executor()?,
        access.tenant_id(),
        &access.user_id,
        &form.country,
        crate::auth::now(),
    )
    .await;
    // A country that is none leads back to the shop's own path.
    let country = timada_launch::normalize_country(&form.country).unwrap_or_default();
    match asked {
        Ok(()) => Ok(see_other(launch_url(
            cx,
            slug,
            &country,
            None,
            Some("The market is being checked."),
        ))),
        Err(err) if err.is_user_facing() => {
            Ok(see_other(launch_url(cx, slug, &country, err.code(), None)))
        }
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
