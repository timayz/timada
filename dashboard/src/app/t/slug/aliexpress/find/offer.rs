use std::sync::Arc;

use timada_research::SuggestChecks;
use timada_tenancy::PERMISSION_ALIEXPRESS_MANAGE;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::import::{FoundForm, back, sent};
use super::search_of;
use crate::aliexpress::Aliexpress;
use crate::aliexpress::search::{NoSearch, SOURCE_SEARCH};
use crate::app::research::study_id::study_url;
use crate::app::research::{error_code, research};
use crate::app::t::slug::require_tenant;
use crate::cluster::Executor;

/// Offers the count AliExpress gives for the search the form stood at to
/// the study it names, as its "products at the supplier": a suggestion on
/// the study, which its owner takes or dismisses on its page. Nothing of it
/// counts before, and it takes the place of a suggestion that still waited.
///
/// The count is read here, not taken from the form: the search again, which
/// the node kept when the page was read a moment ago.
#[route(POST)]
pub async fn offer_count(cx: &Cx, Form(form): Form<FoundForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ALIEXPRESS_MANAGE)
        .await?;
    let back = |error: Option<&str>, message: Option<&str>| back(cx, &form, error, message);
    let Some(study_id) = sent(&form, "study") else {
        return Ok(back(Some("study_not_found"), None));
    };
    let study = match research(cx).require_owned(study_id, &access.user_id).await {
        Ok(study) => study,
        Err(err) if err.is_user_facing() => return Ok(back(Some(error_code(&err)), None)),
        Err(err) => return Err(err.into()),
    };
    let aliexpress = context::<Arc<Aliexpress>>(cx);
    let searcher = match aliexpress
        .searcher(context::<Executor>(cx), &access.tenant)
        .await
        .map_err(topcoat::Error::from_anyhow)?
    {
        Ok(searcher) => searcher,
        Err(NoSearch::NotConfigured) => return Ok(back(Some("aliexpress_not_configured"), None)),
        Err(NoSearch::NoCompany) => return Ok(back(Some("aliexpress_no_company"), None)),
        Err(_) => return Ok(back(Some("aliexpress_not_connected"), None)),
    };
    // The count is the search's, whatever page of it was read.
    let search = search_of(
        sent(&form, "q"),
        sent(&form, "ae_category"),
        sent(&form, "sort"),
        sent(&form, "page").and_then(|page| page.parse().ok()),
    );
    if search.keyword.is_empty() && search.category_id.is_none() {
        return Ok(back(Some("aliexpress_nothing_searched"), None));
    }
    let found = match searcher.page(&search).await {
        Ok(found) => found,
        Err(why) => return Ok(back(None, Some(&why.message()))),
    };
    if found.total == 0 {
        return Ok(back(Some("aliexpress_nothing_found"), None));
    }
    let products = u32::try_from(found.total).unwrap_or(u32::MAX);
    let market = searcher.market();
    let mut reason = format!("AliExpress finds {products} results");
    if !search.keyword.is_empty() {
        reason.push_str(&format!(" for « {} »", search.keyword));
    }
    if let Some(category) = &search.category_id {
        reason.push_str(&format!(" in its category {category}"));
    }
    reason.push_str(&format!(
        ", for {} in {}, with the account of {}. It counts what matches the keyword, loosely: not what is good, nor what a price or a delay would keep.",
        market.ship_to_country.to_ascii_uppercase(),
        market.currency.to_ascii_uppercase(),
        access.tenant.name,
    ));
    let offered = research(cx)
        .suggest_checks(
            &access.user_id,
            &study.id,
            SuggestChecks {
                supplier_products: Some(products),
                reason,
                source: SOURCE_SEARCH.to_owned(),
                ..SuggestChecks::default()
            },
        )
        .await;
    match offered {
        Ok(()) => Ok(see_other(study_url(
            cx,
            &study.id,
            None,
            Some("Offered: take it or dismiss it below."),
        ))),
        Err(err) if err.is_user_facing() => Ok(back(Some(error_code(&err)), None)),
        Err(err) => Err(err.into()),
    }
}
