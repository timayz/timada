use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{require_tenant, tenant_url};
use crate::app::tenants::{error_code, tenancy};
use crate::auth::require_user;

#[derive(Deserialize)]
struct AddressForm {
    slug: String,
}

/// Members with `tenant:manage` move the tenant to another address; the
/// domain refuses everyone else. The answer goes to the new address: the
/// one it left leads there too, for a while (#922).
#[route(POST)]
pub async fn address(cx: &Cx, Form(form): Form<AddressForm>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let access = require_tenant(cx).await?;
    match tenancy(cx)
        .change_tenant_slug(&user.id, &access.tenant.id, &form.slug)
        .await
    {
        Ok(slug) => Ok(see_other(tenant_url(
            cx,
            &slug,
            None,
            Some("Address changed."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(tenant_url(
            cx,
            access.tenant.slug.as_str(),
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
