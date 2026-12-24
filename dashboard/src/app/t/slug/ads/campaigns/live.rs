use serde::Deserialize;
use timada_tenancy::PERMISSION_ADS_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, not_found, see_other},
        route,
    },
};

use super::{campaigns_url, known};
use crate::app::t::slug::google::google;
use crate::app::t::slug::require_tenant;
use crate::campaigns::held;

#[derive(Deserialize)]
pub struct LiveForm {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    country: String,
}

/// Asks for a country's paused campaign to run. The member's click is the
/// yes; Google Ads is told after, by `crate::campaigns::subscription`, and
/// the page says how it went.
#[route(POST)]
pub async fn live(cx: &Cx, Form(form): Form<LiveForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access.require_permission(cx, PERMISSION_ADS_MANAGE).await?;
    let kind = known(&form.kind).ok_or_else(not_found)?;
    let slug = access.tenant.slug.as_str();
    let country = form.country.trim().to_ascii_uppercase();
    let campaign = held(access.executor()?, access.tenant_id(), kind, &country)
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .ok_or_else(not_found)?;
    match google(cx).request_live(&access.user_id, &campaign.id).await {
        Ok(()) => Ok(see_other(campaigns_url(
            cx,
            slug,
            &country,
            None,
            Some("Google Ads is being told to run the campaign."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(campaigns_url(
            cx,
            slug,
            &country,
            err.code(),
            None,
        ))),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
