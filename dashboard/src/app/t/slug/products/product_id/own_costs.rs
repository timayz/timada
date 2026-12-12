use timada_catalog::{CatalogError, OwnCosts, parse_amount};
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, route},
};

use super::{OwnCostsForm, Tab, act};

/// Says what sending one and importing one cost for this product; a field
/// left empty goes back to the shop's. The border is two fields, a share of
/// what one costs and an amount: one of them filled says both, the other
/// being nothing.
#[route(POST)]
pub async fn own_costs(cx: &Cx, Form(form): Form<OwnCostsForm>) -> Result<SeeOther> {
    act(
        cx,
        Tab::Margin,
        "Costs saved.",
        async |catalog, actor, id| {
            let amount = |text: &str| -> std::result::Result<Option<u64>, CatalogError> {
                match text.trim() {
                    "" => Ok(None),
                    text => parse_amount(text).map(Some),
                }
            };
            let import_bps = match form.import_share.trim() {
                "" => None,
                text => Some(
                    crate::app::t::slug::costs::parse_percent(text)
                        .ok_or(CatalogError::InvalidImportShare)?,
                ),
            };
            let own = OwnCosts {
                shipping_cents: amount(&form.shipping)?,
                import_cents: amount(&form.import)?,
                import_bps,
            };
            catalog.set_own_costs(actor, id, own).await
        },
    )
    .await
}
