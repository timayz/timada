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

use super::launch_url;
use crate::app::t::slug::require_tenant;

#[derive(Deserialize)]
pub struct ConfirmForm {
    #[serde(default)]
    step: String,
    #[serde(default)]
    holds: String,
    /// The country whose path the step is of; empty for the shop's own.
    #[serde(default)]
    country: String,
}

/// Says that a step timada cannot check holds, or takes that word back.
/// The page keeps who said so. A step of a country's path is kept on that
/// country's own stream.
#[route(POST)]
pub async fn confirm(cx: &Cx, Form(form): Form<ConfirmForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_TENANT_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let holds = form.holds == "yes";
    let launches = timada_launch::Command::new(access.executor()?.clone(), access.tenant_id());
    let country = form.country.trim().to_ascii_uppercase();
    let said = if country.is_empty() {
        launches
            .confirm_step(&access.user_id, &form.step, holds)
            .await
    } else {
        launches
            .confirm_country_step(&access.user_id, &country, &form.step, holds)
            .await
    };
    // A country that is none leads back to the shop's own path.
    let country = timada_launch::normalize_country(&country).unwrap_or_default();
    match said {
        Ok(()) => Ok(see_other(launch_url(
            cx,
            slug,
            &country,
            None,
            Some(if holds {
                "Noted: it holds."
            } else {
                "Taken back."
            }),
        ))),
        Err(err) if err.is_user_facing() => {
            Ok(see_other(launch_url(cx, slug, &country, err.code(), None)))
        }
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
