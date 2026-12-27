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
pub struct IossForm {
    /// Blank when the company is not registered with the scheme.
    number: String,
}

/// Says whether the company is registered with the EU's Import One-Stop
/// Shop: its number there, or blank for none.
#[route(POST)]
pub async fn ioss(cx: &Cx, Form(form): Form<IossForm>) -> Result<SeeOther> {
    let (company, user_id) = require_owned(cx).await?;
    let registered = !form.number.trim().is_empty();
    match tenancy(cx)
        .set_company_ioss(&user_id, &company.id, Some(&form.number))
        .await
    {
        Ok(()) => Ok(see_other(company_url(
            cx,
            &company.id,
            None,
            Some(if registered {
                "IOSS number recorded."
            } else {
                "The company is no longer said to be registered with the Import One-Stop Shop."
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
