use std::sync::Arc;

use serde::Deserialize;
use timada_tenancy::DeletionOutcome;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, forbidden, see_other},
        href, route,
    },
};

use super::{require_tenant, tenant_url};
use crate::app::auth::Flash;
use crate::app::tenants::{error_code, tenancy};
use crate::auth::{now, require_user};
use crate::db::Db;
use crate::store_api::StoreConnections;
use crate::ui::format_time;

#[derive(Deserialize)]
struct DeleteForm {
    /// The shop's name, typed to confirm.
    name: String,
}

/// An owner asks for the shop to be deleted (#925). Refused while something
/// is still open in it ([`crate::shop_deletion::Standing::holds`]; the page
/// lists what). The shop goes offline at once, its storefronts'
/// connections to this node ended (the other nodes end theirs through
/// their [`closing_subscription`](crate::store_api::closing_subscription)),
/// and is deleted thirty days later; one that holds nothing yet is deleted
/// now, and its owner sent back to their shops.
#[route(POST)]
pub async fn delete(cx: &Cx, Form(form): Form<DeleteForm>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let access = require_tenant(cx).await?;
    if !access.is_owner() {
        return Err(forbidden().into());
    }
    let tenant = &access.tenant;
    let slug = tenant.slug.as_str();
    let at = now();
    let standing = crate::shop_deletion::standing(context::<Db>(cx), &tenant.id, at)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    if standing.is_held() {
        return Ok(see_other(tenant_url(cx, slug, Some("shop_held"), None)));
    }
    match tenancy(cx)
        .request_tenant_deletion(&user.id, &tenant.id, &form.name, standing.empty, at)
        .await
    {
        Ok(outcome) => {
            context::<Arc<StoreConnections>>(cx).close_tenant(&tenant.id);
            Ok(see_other(match outcome {
                DeletionOutcome::Deleted => {
                    let message = format!("{} is deleted.", tenant.name);
                    href!(crate::app::home)
                        .query(Flash {
                            error: None,
                            message: Some(&message),
                        })
                        .resolve(cx)
                }
                DeletionOutcome::Asked { delete_at } => {
                    let message = format!(
                        "The shop is offline and will be deleted on {}.",
                        format_time(delete_at)
                    );
                    tenant_url(cx, slug, None, Some(&message))
                }
            }))
        }
        Err(err) if err.is_user_facing() => Ok(see_other(tenant_url(
            cx,
            slug,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
