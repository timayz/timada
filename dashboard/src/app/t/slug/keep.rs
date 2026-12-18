use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{SeeOther, see_other},
        route,
    },
};

use super::{require_tenant, tenant_url};
use crate::app::tenants::{error_code, tenancy};
use crate::auth::require_user;

/// An owner takes back the request to delete the shop: it is online again,
/// as it was. The domain refuses anyone else, and a request an
/// administrator made.
#[route(POST)]
pub async fn keep(cx: &Cx) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let access = require_tenant(cx).await?;
    let slug = access.tenant.slug.as_str();
    match tenancy(cx)
        .cancel_tenant_deletion(&user.id, &access.tenant.id)
        .await
    {
        Ok(()) => Ok(see_other(tenant_url(
            cx,
            slug,
            None,
            Some("The shop is kept, and online again."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(tenant_url(
            cx,
            slug,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
