//! Asks for the texts of one product or one category to be drafted, from
//! its own page, and lands back on it. From a translations page, with a
//! language, what is asked for is what the thing says in that language.

use serde::Deserialize;
use timada_proposals::KIND_PRODUCT;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        href, route,
    },
};

use super::{Asked, ask};
use crate::app::auth::Flash;
use crate::app::t::slug::{categories::category_id, products::product_id, require_tenant, slug};
use crate::writer::Writers;

#[derive(Deserialize)]
pub struct DraftForm {
    kind: String,
    subject: String,
    #[serde(default)]
    keyword: String,
    /// The language a translation is asked in; with it, `kind` is the
    /// kind of a translation and `subject` the thing's id.
    #[serde(default)]
    language: Option<String>,
}

/// What a draft on its way is told with, on the page it was asked from.
pub const ASKED: &str = "Asked: the draft will wait under Proposals in a moment.";

#[route(POST)]
pub async fn draft(cx: &Cx, Form(form): Form<DraftForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, timada_tenancy::PERMISSION_PROPOSALS_PREPARE)
        .await?;
    // What reading the thing asks: the catalog's, or the pages'.
    let reads = crate::translating::permissions(&form.kind)
        .map_or(timada_tenancy::PERMISSION_PRODUCTS_READ, |(reads, _)| reads);
    access.require_permission(cx, reads).await?;
    let slug = access.tenant.slug.clone();
    // A translation is about the thing and the language.
    let subject = match form.language.as_deref().map(str::trim) {
        Some(language) if crate::translating::is_kind(&form.kind) => {
            timada_proposals::translation_subject(&form.subject, language)
        }
        _ => form.subject.clone(),
    };
    let back = |error: Option<&str>, message: Option<&str>| {
        let flash = Flash { error, message };
        // A translation is asked from the thing's translations page.
        if crate::translating::is_kind(&form.kind) {
            let (slug, id) = (slug.clone(), form.subject.clone());
            return match form.kind.as_str() {
                timada_proposals::KIND_PRODUCT_TRANSLATION => product_id::product_tab_url(
                    cx,
                    &slug,
                    &id,
                    product_id::Tab::Translations,
                    error,
                    message,
                ),
                timada_proposals::KIND_CATEGORY_TRANSLATION => {
                    href!(category_id::translations::index, slug: slug, category_id::category_id: id)
                        .query(flash)
                        .resolve(cx)
                }
                timada_proposals::KIND_PAGE_TRANSLATION => {
                    use crate::app::t::slug::pages::page_id;
                    href!(page_id::translations::index, slug: slug, page_id::page_id: id)
                        .query(flash)
                        .resolve(cx)
                }
                _ => {
                    use crate::app::t::slug::articles::article_id;
                    href!(article_id::translations::index, slug: slug, article_id::article_id: id)
                        .query(flash)
                        .resolve(cx)
                }
            };
        }
        if form.kind == KIND_PRODUCT {
            href!(product_id::index, slug: slug.clone(), product_id::product_id: form.subject.clone())
                .query(flash)
                .resolve(cx)
        } else {
            href!(category_id::index, slug: slug.clone(), category_id::category_id: form.subject.clone())
                .query(flash)
                .resolve(cx)
        }
    };
    if !context::<Writers>(cx).enabled() {
        return Ok(see_other(back(Some("writer_off"), None)));
    }
    match ask(cx, &access, &form.kind, &subject, &form.keyword).await {
        Ok(Asked::Requested) => Ok(see_other(back(None, Some(ASKED)))),
        Ok(Asked::OnItsWay) => Ok(see_other(back(Some("writer_on_its_way"), None))),
        Ok(Asked::Missing) => Ok(see_other(back(Some("proposal_subject_missing"), None))),
        Err(err) if err.is_user_facing() => Ok(see_other(back(err.code(), None))),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
