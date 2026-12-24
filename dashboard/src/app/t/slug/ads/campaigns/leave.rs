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
pub struct LeaveForm {
    #[serde(default)]
    kind: String,
    /// The country the campaign stands for: the page it is shown on.
    #[serde(default)]
    country: String,
    /// The country it is to stop showing in.
    #[serde(default)]
    left: String,
}

/// Asks again for the campaign made before each country had its own to
/// stop showing in a country that has its own now, after Google Ads did
/// not take it the first time.
#[route(POST)]
pub async fn leave(cx: &Cx, Form(form): Form<LeaveForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access.require_permission(cx, PERMISSION_ADS_MANAGE).await?;
    let kind = known(&form.kind).ok_or_else(not_found)?;
    let slug = access.tenant.slug.as_str();
    let country = form.country.trim().to_ascii_uppercase();
    let left = form.left.trim().to_ascii_uppercase();
    let store = access.executor()?;
    let failed = topcoat::Error::from_anyhow;
    let campaign = held(store, access.tenant_id(), kind, &country)
        .await
        .map_err(failed)?
        .ok_or_else(not_found)?;
    // Only a country that has a campaign of its own is left to it.
    let own = held(store, access.tenant_id(), kind, &left)
        .await
        .map_err(failed)?
        .is_some_and(|own| own.id != campaign.id);
    if !own {
        return Err(not_found().into());
    }
    match google(cx)
        .request_leave(&access.user_id, &campaign.id, &left)
        .await
    {
        Ok(_) => Ok(see_other(campaigns_url(
            cx,
            slug,
            &country,
            None,
            Some("Google Ads is being told to take the campaign out of the country."),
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
