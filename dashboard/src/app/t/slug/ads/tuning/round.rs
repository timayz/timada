use serde::Deserialize;
use timada_tenancy::PERMISSION_ADS_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::tuning_url;
use crate::app::t::slug::google::google;
use crate::app::t::slug::require_tenant;
use crate::tuning::{may_tune, tuned_in};

#[derive(Deserialize)]
pub struct RoundForm {
    #[serde(default)]
    country: String,
}

/// Asks for a tuning round of a country's campaign. The numbers are read
/// and the proposals prepared after, by `crate::tuning::subscription`; the
/// page says what came of it. Refused while the campaign is in its first
/// weeks.
#[route(POST)]
pub async fn round(cx: &Cx, Form(form): Form<RoundForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access.require_permission(cx, PERMISSION_ADS_MANAGE).await?;
    let slug = access.tenant.slug.as_str();
    let (country, campaign, id) = tuned_in(
        access.executor()?,
        access.tenant_id(),
        Some(form.country.as_str()),
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?;
    let back = |error, message| see_other(tuning_url(cx, slug, &country, error, message));
    if let Err(err) = may_tune(campaign.as_ref(), crate::auth::now()) {
        return Ok(back(err.code(), None));
    }
    match google(cx)
        .request_round(&access.user_id, &id, access.tenant_id())
        .await
    {
        Ok(_) => Ok(back(None, Some("The round is being prepared."))),
        Err(err) if err.is_user_facing() => Ok(back(err.code(), None)),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
