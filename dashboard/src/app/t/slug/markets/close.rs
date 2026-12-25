use serde::Deserialize;
use timada_tenancy::PERMISSION_PRODUCTS_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{error_code, markets_url};
use crate::app::t::slug::products::catalog;
use crate::app::t::slug::require_tenant;

#[derive(Deserialize)]
pub struct CloseForm {
    country: String,
}

/// The country pays the shop's own price again.
#[route(POST)]
pub async fn close(cx: &Cx, Form(form): Form<CloseForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    match catalog(&access)?
        .close_market(&access.user_id, &form.country)
        .await
    {
        Ok(()) => Ok(see_other(markets_url(
            cx,
            slug,
            None,
            Some("The country pays the shop's price again."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(markets_url(
            cx,
            slug,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
