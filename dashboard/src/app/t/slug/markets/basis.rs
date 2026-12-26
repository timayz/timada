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
pub struct BasisForm {
    country: String,
    /// `cost`: from what the supplier asks for the item delivered there;
    /// anything else, from the shop's price.
    from: String,
}

/// Says what a market's rule starts from for the products linked to an
/// item of the supplier's.
#[route(POST)]
pub async fn basis(cx: &Cx, Form(form): Form<BasisForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let from_cost = form.from == "cost";
    match catalog(&access)?
        .set_market_cost_basis(&access.user_id, &form.country, from_cost)
        .await
    {
        Ok(()) => Ok(see_other(markets_url(
            cx,
            slug,
            None,
            Some(if from_cost {
                "Imported products are priced there from the supplier's cost for the country, from their next read on."
            } else {
                "Imported products are priced there from the shop's price again."
            }),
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
