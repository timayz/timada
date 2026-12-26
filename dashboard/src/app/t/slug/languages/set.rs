//! `POST /t/{slug}/languages/set`: the storefront's languages, the main one
//! and any others, each a checkbox named `language:<code>`; a language
//! worded for a country is one of them (`language:en-gb`), and two lists
//! add one more. A language is
//! saved whatever pages are left to write in it: the answer names the ones
//! that have some.

use std::collections::HashMap;

use serde::Deserialize;
use timada_core::db::Db;
use timada_tenancy::PERMISSION_PAGES_MANAGE;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::languages_url;
use crate::app::t::slug::announcements::{error_code, pages};
use crate::app::t::slug::require_tenant;
use crate::language_pages;

/// What the checkboxes of the other languages are named after, and those
/// of the languages worded for a country (`language:en-gb`).
pub const LANGUAGE_FIELD_PREFIX: &str = "language:";

/// The two lists that add a language worded for a country: the language,
/// and the country's two letters.
pub const ADD_LANGUAGE_FIELD: &str = "add_language";
pub const ADD_COUNTRY_FIELD: &str = "add_country";

#[derive(Deserialize)]
pub struct LanguagesForm {
    #[serde(default)]
    main: String,
    /// The ticked language checkboxes, among anything else posted.
    #[serde(flatten)]
    fields: HashMap<String, String>,
}

/// Saves the languages; a code not in the list is refused.
#[route(POST)]
pub async fn set(cx: &Cx, Form(form): Form<LanguagesForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PAGES_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let mut others: Vec<String> = form
        .fields
        .keys()
        .filter_map(|key| key.strip_prefix(LANGUAGE_FIELD_PREFIX))
        .map(str::to_owned)
        .collect();
    // One more language worded for a country, when both lists say so.
    let added = |field: &str| {
        form.fields
            .get(field)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    };
    match (added(ADD_LANGUAGE_FIELD), added(ADD_COUNTRY_FIELD)) {
        (Some(language), Some(country)) => {
            others.push(format!("{language}-{}", country.to_ascii_lowercase()));
        }
        (None, None) => {}
        _ => {
            return Ok(see_other(languages_url(
                cx,
                slug,
                Some("language_country_invalid"),
                None,
            )));
        }
    }
    let gateway = pages(&access)?;
    match gateway
        .set_languages(&access.user_id, &form.main, &others)
        .await
    {
        Ok(()) => {
            // The languages as they were kept: the main one is not among
            // the others, and each counts once.
            let kept = gateway
                .languages()
                .await
                .map_err(topcoat::Error::from_anyhow)?
                .map(|languages| languages.spoken())
                .unwrap_or_default();
            let left = language_pages::to_write(
                access.executor()?,
                context::<Db>(cx),
                access.tenant_id(),
                &kept,
            )
            .await
            .map_err(topcoat::Error::from_anyhow)?;
            let left = language_pages::named(&left);
            let message = if left.is_empty() {
                "Languages saved: the storefront follows in a moment.".to_owned()
            } else {
                format!(
                    "Languages saved: the storefront follows in a moment. Pages are still to write in {left}: see « Pages to write » below."
                )
            };
            Ok(see_other(languages_url(cx, slug, None, Some(&message))))
        }
        Err(err) if err.is_user_facing() => Ok(see_other(languages_url(
            cx,
            slug,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
