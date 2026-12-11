use std::collections::HashMap;

use timada_tenancy::ChangeAgentKey;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, not_found, see_other},
        route,
    },
};

use super::{SPENDS, agent_keys_url, grants_of};
use crate::app::tenants::{error_code, tenancy};
use crate::auth::require_user;
use crate::config::Config;

/// Changes what one of the user's keys covers, from the form (`key_id`,
/// one `grant:{shop}:{permission}` field a ticked box, and `spends` when
/// it may spend): all of what it covers from now on. Its token stays, and
/// an assistant presenting it is answered by the change from the next
/// call on.
#[route(POST)]
pub async fn change(cx: &Cx, Form(form): Form<HashMap<String, String>>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    if !context::<Config>(cx).mcp.enabled {
        return Err(not_found().into());
    }
    let key_id = form.get("key_id").map(String::as_str).unwrap_or_default();
    let cmd = ChangeAgentKey {
        shops: grants_of(&form),
        // A box left unticked is not sent.
        spends: form.contains_key(SPENDS),
    };
    match tenancy(cx).change_agent_key(&user.id, key_id, cmd).await {
        Ok(_) => Ok(see_other(agent_keys_url(cx, None, Some("Key changed.")))),
        Err(err) if err.is_user_facing() => {
            Ok(see_other(agent_keys_url(cx, Some(error_code(&err)), None)))
        }
        Err(err) => Err(err.into()),
    }
}
