use std::collections::HashMap;

use timada_launch::{COUNTRY_THRESHOLDS, THRESHOLDS};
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

/// Sets the thresholds the shop's checkpoints are judged on, or, with a
/// `country`, the ones that country's are where they are not the shop's:
/// a field left empty there follows the shop's.
#[route(POST)]
pub async fn thresholds(cx: &Cx, Form(form): Form<HashMap<String, String>>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_TENANT_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let country = form
        .get("country")
        .map(|country| country.trim().to_ascii_uppercase())
        .unwrap_or_default();
    let given = |names: &[&str]| -> Vec<(String, String)> {
        names
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), form.get(*name)?.clone())))
            .collect()
    };
    let launches = launches(&access)?;
    let (set, said) = if country.is_empty() {
        let names: Vec<&str> = THRESHOLDS.iter().map(|(name, _)| *name).collect();
        (
            launches
                .set_thresholds(&access.user_id, given(&names))
                .await,
            "Thresholds saved.",
        )
    } else {
        let theirs = given(&COUNTRY_THRESHOLDS);
        let none = theirs.iter().all(|(_, value)| value.trim().is_empty());
        (
            launches
                .set_country_thresholds(&access.user_id, &country, theirs)
                .await,
            if none {
                "Thresholds saved: the country is judged on the shop's."
            } else {
                "Thresholds saved."
            },
        )
    };
    let country = timada_launch::normalize_country(&country).unwrap_or_default();
    match set {
        Ok(()) => Ok(see_other(checkpoints_url(
            cx,
            slug,
            &country,
            None,
            Some(said),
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
