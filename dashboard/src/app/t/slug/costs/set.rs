use serde::Deserialize;
use timada_catalog::{CatalogError, ShopCosts, parse_amount};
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

/// The shop's sale costs as the merchant fills them in; a field left
/// empty is nothing.
#[derive(Deserialize)]
pub struct CostsForm {
    currency: String,
    #[serde(default)]
    shipping: String,
    #[serde(default)]
    import: String,
    #[serde(default)]
    import_share: String,
    #[serde(default)]
    supplier_tax: String,
    #[serde(default)]
    fixed: String,
    #[serde(default)]
    fee_percent: String,
    #[serde(default)]
    fee_fixed: String,
}

impl CostsForm {
    fn costs(self) -> std::result::Result<ShopCosts, CatalogError> {
        let amount = |text: &str| match text.trim() {
            "" => Ok(0),
            text => parse_amount(text),
        };
        let payment_fee_bps = match self.fee_percent.trim() {
            "" => 0,
            text => parse_percent(text).ok_or(CatalogError::InvalidFee)?,
        };
        let import_bps = match self.import_share.trim() {
            "" => 0,
            text => parse_percent(text).ok_or(CatalogError::InvalidImportShare)?,
        };
        let supplier_tax_bps = match self.supplier_tax.trim() {
            "" => 0,
            text => parse_percent(text).ok_or(CatalogError::InvalidSupplierTax)?,
        };
        Ok(ShopCosts {
            shipping_cents: amount(&self.shipping)?,
            import_cents: amount(&self.import)?,
            import_bps,
            supplier_tax_bps,
            fixed_cents: amount(&self.fixed)?,
            payment_fee_bps,
            payment_fee_cents: amount(&self.fee_fixed)?,
            conversion_bps: 0,
            currency: self.currency,
        })
    }
}

/// Says what a sale costs the shop beyond the goods.
#[route(POST)]
pub async fn set(cx: &Cx, Form(form): Form<CostsForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let catalog = catalog(&access)?;
    // Costs told in another currency forget the amounts each country said
    // in the one left: said here, with which countries (#1106).
    let said = catalog
        .load_sale_costs()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let was_in = said.costs.as_ref().map(|costs| costs.currency.clone());
    let forgotten: Vec<&str> = said
        .countries_told_in_another(&form.currency)
        .into_iter()
        .map(timada_core::languages::country_name)
        .collect();
    let set = match form.costs() {
        Ok(costs) => catalog.set_sale_costs(&access.user_id, costs).await,
        Err(err) => Err(err),
    };
    let message = match (forgotten.is_empty(), was_in) {
        (false, Some(was_in)) => format!(
            "Costs saved. The amounts said for {} were in {was_in}: they are forgotten, and the shop's usual counts there until they are said again.",
            forgotten.join(", ")
        ),
        _ => "Costs saved.".to_owned(),
    };
    match set {
        Ok(()) => Ok(see_other(costs_url(cx, slug, None, Some(&message)))),
        Err(err) if err.is_user_facing() => {
            Ok(see_other(costs_url(cx, slug, Some(error_code(&err)), None)))
        }
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
