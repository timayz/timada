use serde::Deserialize;
use timada_tenancy::PERMISSION_TENANT_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{checkpoints_url, launches};
use crate::app::t::slug::require_tenant;

#[derive(Deserialize)]
pub struct DecideForm {
    #[serde(default)]
    checkpoint: u32,
    #[serde(default)]
    decision: String,
    #[serde(default)]
    note: String,
    /// The country whose checkpoint it is; empty for the shop's own.
    #[serde(default)]
    country: String,
}

/// Records what the merchant decided at a checkpoint, and why. Nothing
/// follows from it by itself: a "stop" switches nothing off.
#[route(POST)]
pub async fn decide(cx: &Cx, Form(form): Form<DecideForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_TENANT_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let country = form.country.trim().to_ascii_uppercase();
    let recorded = if country.is_empty() {
        launches(&access)?
            .record_decision(&access.user_id, form.checkpoint, &form.decision, &form.note)
            .await
    } else {
        launches(&access)?
            .record_country_decision(
                &access.user_id,
                &country,
                form.checkpoint,
                &form.decision,
                &form.note,
            )
            .await
    };
    let country = timada_launch::normalize_country(&country).unwrap_or_default();
    match recorded {
        Ok(()) => Ok(see_other(checkpoints_url(
            cx,
            slug,
            &country,
            None,
            Some("Decision recorded."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(checkpoints_url(
            cx,
            slug,
            &country,
            err.code(),
            None,
        ))),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
