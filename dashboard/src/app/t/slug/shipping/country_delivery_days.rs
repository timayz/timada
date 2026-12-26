use serde::Deserialize;
use timada_tenancy::PERMISSION_SHIPPING_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::shipping_url;
use crate::app::t::slug::products::{catalog, error_code};
use crate::app::t::slug::require_tenant;

/// A country's delivery time as typed: both numbers empty goes back to the
/// shop's usual.
#[derive(Deserialize)]
pub struct CountryDaysForm {
    country: String,
    #[serde(default)]
    min: String,
    #[serde(default)]
    max: String,
}

/// Sets the delivery time to a country of the products that give none
/// there.
#[route(POST)]
pub async fn country_delivery_days(cx: &Cx, Form(form): Form<CountryDaysForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_SHIPPING_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let set = match timada_catalog::DeliveryDays::parse(&form.min, &form.max) {
        Ok(days) => catalog(&access)?
            .set_country_default_delivery_days(&access.user_id, &form.country, days)
            .await
            .map(|()| days.is_some()),
        Err(err) => Err(err),
    };
    match set {
        Ok(said) => Ok(see_other(shipping_url(
            cx,
            slug,
            None,
            Some(if said {
                "The country's delivery time is set."
            } else {
                "The country takes the shop's usual delivery time."
            }),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(shipping_url(
            cx,
            slug,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
