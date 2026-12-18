use std::sync::Arc;

use serde::Deserialize;
use timada_tenancy::DeletionOutcome;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{admin_tenant_url, tenant_id};
use crate::app::admin::require_admin;
use crate::app::tenants::{error_code, tenancy};
use crate::auth::now;
use crate::db::Db;
use crate::store_api::StoreConnections;
use crate::ui::format_time;

#[derive(Deserialize)]
struct DeleteForm {
    /// The tenant's name, typed to confirm.
    name: String,
}

/// An administrator asks for the tenant to be deleted (#925), suspended or
/// not, under the rules an owner's request follows: refused while something
/// is still open in it, at once for a tenant that holds nothing, thirty
/// days later for any other. Only an administrator takes it back.
#[route(POST)]
pub async fn delete(cx: &Cx, Form(form): Form<DeleteForm>) -> Result<SeeOther> {
    let admin = require_admin(cx).await?;
    let id = tenant_id(cx);
    let at = now();
    let standing = crate::shop_deletion::standing(context::<Db>(cx), id, at)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    if standing.is_held() {
        return Ok(see_other(admin_tenant_url(cx, id, Some("shop_held"), None)));
    }
    match tenancy(cx)
        .request_tenant_deletion_by_platform(&admin.id, id, &form.name, standing.empty, at)
        .await
    {
        Ok(outcome) => {
            context::<Arc<StoreConnections>>(cx).close_tenant(id);
            Ok(see_other(match outcome {
                DeletionOutcome::Deleted => super::super::tenants_url(cx, "Tenant deleted."),
                DeletionOutcome::Asked { delete_at } => {
                    let message = format!(
                        "The tenant is offline and will be deleted on {}.",
                        format_time(delete_at)
                    );
                    admin_tenant_url(cx, id, None, Some(&message))
                }
            }))
        }
        Err(err) if err.is_user_facing() => Ok(see_other(admin_tenant_url(
            cx,
            id,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
