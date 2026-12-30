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

use super::{costs_url, country_costs_url, parse_percent};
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
    /// The country the form was opened on, when it was.
    #[serde(default)]
    opened: String,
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
    let catalog = catalog(&access)?;
    // A country that said its costs already is changed from a form that
    // showed them: one fee recorded from a blank form would drop the rest,
    // each field left empty being the shop's usual (#1103). Forgetting a
    // country, every field empty, needs no such form.
    let country = form.country.trim().to_ascii_uppercase();
    let costs = form.costs();
    if !form.opened.trim().eq_ignore_ascii_case(&country)
        && costs.as_ref().is_ok_and(|costs| !costs.is_empty())
    {
        let said = catalog
            .load_sale_costs()
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        let differs = |there: &CountryCosts| costs.as_ref().is_ok_and(|costs| costs != there);
        if said.countries.get(&country).is_some_and(differs) {
            return Ok(see_other(country_costs_url(
                cx,
                slug,
                &country,
                "This country said its costs already: here they are. Change what you need, then record.",
            )));
        }
    }
    let set = match costs {
        Ok(costs) => catalog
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
