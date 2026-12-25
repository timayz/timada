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

use super::{MarketForm, error_code, markets_url};
use crate::app::t::slug::products::catalog;
use crate::app::t::slug::require_tenant;

/// Prices a country apart, or changes how, and lands back on the list.
#[route(POST)]
pub async fn open(cx: &Cx, Form(form): Form<MarketForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let opened = match form.market() {
        Ok(market) => catalog(&access)?.open_market(&access.user_id, market).await,
        Err(err) => Err(err),
    };
    match opened {
        Ok(()) => Ok(see_other(markets_url(
            cx,
            slug,
            None,
            Some("Country priced apart. Its prices are being worked out."),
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
