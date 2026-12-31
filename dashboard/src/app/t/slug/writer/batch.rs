//! Asks for the texts of a category's products to be drafted, one draft
//! per product, [`BATCH_MOST`] at a time: their texts in the shop's main
//! language, or, with a language, what they say in that one.

use serde::Deserialize;
use timada_catalog::{ProductFilter, products_of_tenant};
use timada_core::page::PageFrom;
use timada_proposals::{
    KIND_CATEGORY, KIND_CATEGORY_TRANSLATION, KIND_PRODUCT, KIND_PRODUCT_TRANSLATION,
    translation_subject,
};
use timada_writer::latest_draft_of;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{Asked, ask, require_drafter, writer_url};
use crate::auth::now;
use crate::db::Db;
use crate::writer::Writers;

/// The most drafts one click asks for.
pub const BATCH_MOST: usize = 50;

/// The products read at a time, and the most pages walked to find
/// [`BATCH_MOST`] to draft.
const PAGE: i64 = 100;
const MOST_PAGES: usize = 10;

/// A product drafted since this long is passed over, and so is one whose
/// draft was paid for and not kept: asking again for a category goes on
/// where the last click stopped, and pays for nothing twice.
const RECENT_SECS: u64 = 24 * 60 * 60;

#[derive(Deserialize)]
pub struct BatchForm {
    category: String,
    #[serde(default)]
    with_category: Option<String>,
    /// One of the shop's other languages, to draft translations; empty
    /// for the texts of the main language.
    #[serde(default)]
    language: String,
}

/// The thing a draft's subject names: itself, or what comes before a
/// translation's language.
fn id_of(subject: &str) -> &str {
    timada_proposals::translated(subject).map_or(subject, |(thing_id, _)| thing_id)
}

#[route(POST)]
pub async fn batch(cx: &Cx, Form(form): Form<BatchForm>) -> Result<SeeOther> {
    let access = require_drafter(cx).await?;
    let slug = access.tenant.slug.clone();
    if !context::<Writers>(cx).enabled() {
        return Ok(see_other(writer_url(cx, &slug, Some("writer_off"), None)));
    }
    let db = context::<Db>(cx);
    let tenant_id = access.tenant_id().to_owned();
    let since = now().saturating_sub(RECENT_SECS);
    let language = form.language.trim();
    let translating = !language.is_empty();
    if translating
        && !crate::translating::is_other_language(access.executor()?, &tenant_id, language)
            .await
            .map_err(topcoat::Error::from_anyhow)?
    {
        return Ok(see_other(writer_url(
            cx,
            &slug,
            Some("proposal_subject_missing"),
            None,
        )));
    }
    let (product_kind, category_kind) = if translating {
        (KIND_PRODUCT_TRANSLATION, KIND_CATEGORY_TRANSLATION)
    } else {
        (KIND_PRODUCT, KIND_CATEGORY)
    };
    // Whether a draft was asked for the thing `id`: one drafted lately, or
    // on its way, is passed over, and so is one that says everything in
    // the language already.
    let request = async |kind: &str, id: &str| -> Result<bool> {
        let subject = if translating {
            translation_subject(id, language)
        } else {
            id.to_owned()
        };
        let id = subject.as_str();
        if translating {
            let store = access.executor()?;
            let said = crate::translating::source(store, &tenant_id, kind, id_of(id))
                .await
                .map_err(topcoat::Error::from_anyhow)?;
            let held = crate::translating::subject(store, &tenant_id, kind, id)
                .await
                .map_err(topcoat::Error::from_anyhow)?;
            let left = match (&said, &held) {
                (Some(said), Some(held)) => {
                    !crate::translating::untranslated(said, held).is_empty()
                }
                _ => false,
            };
            if !left {
                return Ok(false);
            }
        }
        let recent = latest_draft_of(db, &tenant_id, id, since)
            .await
            .map_err(topcoat::Error::from_anyhow)?
            // One that was paid for and not kept is not paid for again
            // by a batch: a person asks for it alone, having read why.
            .is_some_and(|row| {
                row.is_open(now()) || !row.proposal_id.is_empty() || row.cost_usd_micros > 0
            });
        if recent {
            return Ok(false);
        }
        match ask(cx, &access, kind, id, "").await {
            Ok(Asked::Requested) => Ok(true),
            Ok(_) => Ok(false),
            Err(err) if err.is_user_facing() => Ok(false),
            Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
        }
    };
    let (mut asked, mut passed) = (0, 0);
    let mut count = |was_asked: bool| {
        if was_asked {
            asked += 1;
        } else {
            passed += 1;
        }
    };
    let mut drafted = 0;
    if form.with_category.is_some() {
        count(request(category_kind, &form.category).await?);
    }
    let filter = ProductFilter::default().category(Some(&form.category));
    let mut from = None;
    'pages: for _ in 0..MOST_PAGES {
        let page = products_of_tenant(
            db,
            &tenant_id,
            &filter,
            from.as_ref().map_or(PageFrom::First, PageFrom::Older),
            PAGE,
        )
        .await
        .map_err(topcoat::Error::from_anyhow)?;
        for product in page.rows.iter().filter(|row| row.status != "archived") {
            if drafted >= BATCH_MOST {
                break 'pages;
            }
            let was_asked = request(product_kind, &product.id).await?;
            drafted += usize::from(was_asked);
            count(was_asked);
        }
        match page.older {
            Some(older) => from = Some(older),
            None => break,
        }
    }
    let message = match (asked, passed) {
        (0, 0) => "Nothing to draft: the category holds no product.".to_owned(),
        (0, _) if translating => "Nothing to draft: every product says everything in this language already, was drafted in the last day or is on its way."
            .to_owned(),
        (0, _) => "Nothing to draft: every product was drafted in the last day or is on its way."
            .to_owned(),
        (_, 0) => format!("{asked} asked for: they will wait under Proposals as they are written."),
        _ if translating => format!(
            "{asked} asked for: they will wait under Proposals as they are written. {passed} passed over, translated already, drafted in the last day or on their way."
        ),
        _ => format!(
            "{asked} asked for: they will wait under Proposals as they are written. {passed} passed over, drafted in the last day or on their way."
        ),
    };
    Ok(see_other(writer_url(cx, &slug, None, Some(&message))))
}
