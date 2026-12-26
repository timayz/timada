use serde::Deserialize;
use timada_catalog::{CatalogError, CountryCosts, parse_amount};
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

use super::{costs_url, parse_percent};
use crate::app::t::slug::products::{catalog, error_code};
use crate::app::t::slug::require_tenant;

/// What a sale to one country costs as the merchant fills it in; a field
/// left empty is the shop's usual, and all of them empty forget the
/// country.
#[derive(Deserialize)]
pub struct CountryForm {
    country: String,
    #[serde(default)]
    shipping: String,
    #[serde(default)]
    import: String,
    #[serde(default)]
    import_share: String,
    #[serde(default)]
    fee_percent: String,
    #[serde(default)]
    fee_fixed: String,
    #[serde(default)]
    conversion: String,
}

impl CountryForm {
    fn costs(&self) -> std::result::Result<CountryCosts, CatalogError> {
        let amount = |text: &str| match text.trim() {
            "" => Ok(None),
            text => parse_amount(text).map(Some),
        };
        let percent = |text: &str, refused: CatalogError| match text.trim() {
            "" => Ok(None),
            text => parse_percent(text).map(Some).ok_or(refused),
        };
        Ok(CountryCosts {
            shipping_cents: amount(&self.shipping)?,
            import_cents: amount(&self.import)?,
            import_bps: percent(&self.import_share, CatalogError::InvalidImportShare)?,
            payment_fee_bps: percent(&self.fee_percent, CatalogError::InvalidFee)?,
            payment_fee_cents: amount(&self.fee_fixed)?,
            conversion_bps: percent(&self.conversion, CatalogError::InvalidConversion)?
                .unwrap_or(0),
        })
    }
}

/// Says what a sale to a country costs where that is not the shop's usual.
#[route(POST)]
pub async fn country(cx: &Cx, Form(form): Form<CountryForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let set = match form.costs() {
        Ok(costs) => catalog(&access)?
            .set_country_costs(&access.user_id, &form.country, costs)
            .await
            .map(|()| costs.is_empty()),
        Err(err) => Err(err),
    };
    match set {
        Ok(true) => Ok(see_other(costs_url(
            cx,
            slug,
            None,
            Some("The country counts the shop's usual costs."),
        ))),
        Ok(false) => Ok(see_other(costs_url(
            cx,
            slug,
            None,
            Some("The country's costs are saved."),
        ))),
        Err(err) if err.is_user_facing() => {
            Ok(see_other(costs_url(cx, slug, Some(error_code(&err)), None)))
        }
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
