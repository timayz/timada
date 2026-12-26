use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{company_url, require_owned};
use crate::app::tenants::{error_code, tenancy};

#[derive(serde::Deserialize)]
pub struct UkVatForm {
    /// Blank when the company is not registered there.
    vat_number: String,
}

/// Says whether the company is registered for the United Kingdom's VAT:
/// its number there, or blank for none.
#[route(POST)]
pub async fn uk_vat(cx: &Cx, Form(form): Form<UkVatForm>) -> Result<SeeOther> {
    let (company, user_id) = require_owned(cx).await?;
    let registered = !form.vat_number.trim().is_empty();
    match tenancy(cx)
        .set_company_uk_vat(&user_id, &company.id, Some(&form.vat_number))
        .await
    {
        Ok(()) => Ok(see_other(company_url(
            cx,
            &company.id,
            None,
            Some(if registered {
                "United Kingdom VAT number saved."
            } else {
                "The company is no longer said to be registered for United Kingdom VAT."
            }),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(company_url(
            cx,
            &company.id,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
