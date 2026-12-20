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

use crate::app::admin::users::invitations_url;
use crate::app::admin::{error_code, require_admin};
use crate::auth::{identity, now};

#[derive(Deserialize)]
struct RevokeForm {
    invitation_id: String,
}

/// Withdraws an invitation still waiting; its link stops working.
#[route(POST)]
pub async fn revoke(cx: &Cx, Form(form): Form<RevokeForm>) -> Result<SeeOther> {
    let me = require_admin(cx).await?;
    match identity(cx)
        .revoke_account_invitation(&me.id, &form.invitation_id, now())
        .await
    {
        Ok(()) => Ok(see_other(invitations_url(
            cx,
            None,
            Some("Invitation withdrawn."),
        ))),
        Err(err) if err.is_user_facing() => {
            Ok(see_other(invitations_url(cx, Some(error_code(&err)), None)))
        }
        Err(err) => Err(err.into()),
    }
}
