//! `POST /t/{slug}/mail/parcel_mails`: the mails about a parcel's journey
//! the shop sends its shoppers, each a checkbox named `mail:<key>`.

use std::collections::HashMap;

use serde::Deserialize;
use timada_tenancy::PERMISSION_MAIL_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{Tab, mail_tab_url};
use crate::app::t::slug::require_tenant;
use crate::app::tenants::{error_code, tenancy};

/// What the checkboxes of the mails are named after.
pub const MAIL_FIELD_PREFIX: &str = "mail:";

#[derive(Deserialize)]
pub struct ParcelMailsForm {
    /// The ticked mail checkboxes, among anything else posted.
    #[serde(flatten)]
    fields: HashMap<String, String>,
}

/// Saves which of a parcel's mails go out; a key that is none of them is
/// refused.
#[route(POST)]
pub async fn save(cx: &Cx, Form(form): Form<ParcelMailsForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_MAIL_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let mails: Vec<String> = form
        .fields
        .keys()
        .filter_map(|key| key.strip_prefix(MAIL_FIELD_PREFIX))
        .map(str::to_owned)
        .collect();
    match tenancy(cx)
        .set_parcel_mails(&access.user_id, &access.tenant.id, &mails)
        .await
    {
        Ok(()) => Ok(see_other(mail_tab_url(
            cx,
            slug,
            Tab::Mails,
            None,
            Some(if mails.is_empty() {
                "Saved: your shoppers are not mailed about their parcels' journey."
            } else {
                "Saved: your shoppers are mailed these steps of their parcels' journey."
            }),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(mail_tab_url(
            cx,
            slug,
            Tab::Mails,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
