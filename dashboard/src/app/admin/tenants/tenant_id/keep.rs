use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{SeeOther, see_other},
        route,
    },
};

use super::{admin_tenant_url, tenant_id};
use crate::app::admin::require_admin;
use crate::app::tenants::{error_code, tenancy};

/// An administrator takes back a request to delete the tenant, whoever
/// made it: the tenant is as it was before (suspended still, if it was).
#[route(POST)]
pub async fn keep(cx: &Cx) -> Result<SeeOther> {
    let admin = require_admin(cx).await?;
    let id = tenant_id(cx);
    match tenancy(cx)
        .cancel_tenant_deletion_by_platform(&admin.id, id)
        .await
    {
        Ok(()) => Ok(see_other(admin_tenant_url(
            cx,
            id,
            None,
            Some("The tenant is kept."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(admin_tenant_url(
            cx,
            id,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
