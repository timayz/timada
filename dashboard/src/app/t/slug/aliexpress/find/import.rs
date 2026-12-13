use std::collections::BTreeMap;
use std::sync::Arc;

use timada_aliexpress::{AliexpressError, LinkStatus, SEARCH_PAGE_SIZE, parse_product_id};
use timada_tenancy::PERMISSION_ALIEXPRESS_MANAGE;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        href, route,
    },
};

use super::FindLink;
use crate::aliexpress::Aliexpress;
use crate::aliexpress::search::NoSearch;
use crate::app::auth::Flash;
use crate::app::t::slug::{require_tenant, slug};
use crate::cluster::Executor;

/// The prefix of the fields naming a ticked result. The form cannot know
/// the rows in advance, so it posts `product:<number>` for each and the
/// handler reads them back out.
pub const PRODUCT_FIELD: &str = "product:";

/// Everything the form posts: `category` (where the drafts are filed, or
/// nothing), where the search stood ([`super::FindLink`]'s fields), plus one
/// `product:<number>` a ticked row.
pub type FoundForm = BTreeMap<String, String>;

/// A field of the form, when it was filled in.
pub fn sent<'a>(form: &'a FoundForm, name: &str) -> Option<&'a str> {
    form.get(name).map(String::as_str).filter(|v| !v.is_empty())
}

/// Back to the search where the form says it stood, with a flash error code
/// or message.
pub fn back(cx: &Cx, form: &FoundForm, error: Option<&str>, message: Option<&str>) -> SeeOther {
    see_other(
        href!(super::index, slug: slug(cx).to_owned())
            .query(FindLink {
                q: sent(form, "q"),
                category: sent(form, "category"),
                ae_category: sent(form, "ae_category"),
                sort: sent(form, "sort"),
                page: sent(form, "page").and_then(|page| page.parse().ok()),
                min_price: sent(form, "min_price"),
                max_price: sent(form, "max_price"),
                min_rating: sent(form, "min_rating"),
                within_days: sent(form, "within_days"),
                ships_from: sent(form, "ships_from"),
                no_border: sent(form, "no_border"),
                delivery: sent(form, "delivery"),
                study: sent(form, "study"),
                flash: Some(Flash { error, message }),
            })
            .resolve(cx),
    )
}

/// Asks for every ticked result to be imported, each as a draft filed in
/// the category chosen, and comes back to the search where it stood.
///
/// The imports are asked for here, one after the other, rather than by a
/// saga behind an intent of its own: they are a page of results at most,
/// each asks for one item alone (one the shop sells or is importing
/// already is passed over), and the import itself is the saga's that every
/// import goes through. A write that fails stops there; the items before
/// it are on their way and the same form sent again asks for the rest.
#[route(POST)]
pub async fn import_found(cx: &Cx, Form(form): Form<FoundForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ALIEXPRESS_MANAGE)
        .await?;
    let back = |error: Option<&str>, message: Option<&str>| back(cx, &form, error, message);
    let aliexpress = context::<Arc<Aliexpress>>(cx);
    let able = aliexpress
        .searcher(context::<Executor>(cx), &access.tenant)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    match able {
        Ok(_) => {}
        Err(NoSearch::NotConfigured) => return Ok(back(Some("aliexpress_not_configured"), None)),
        Err(NoSearch::NoCompany) => return Ok(back(Some("aliexpress_no_company"), None)),
        Err(_) => return Ok(back(Some("aliexpress_not_connected"), None)),
    }
    let ticked: Vec<&str> = form
        .keys()
        .filter_map(|key| key.strip_prefix(PRODUCT_FIELD))
        .collect();
    if ticked.is_empty() {
        return Ok(back(Some("no_product_ticked"), None));
    }
    let numbers: Option<Vec<String>> = ticked.iter().map(|typed| parse_product_id(typed)).collect();
    let Some(numbers) = numbers.filter(|numbers| numbers.len() <= SEARCH_PAGE_SIZE as usize) else {
        return Ok(back(Some("invalid_aliexpress_product"), None));
    };
    let store = access.executor()?.clone();
    let tenant_id = access.tenant_id();
    let category_id = sent(&form, "category");
    if let Some(category_id) = category_id {
        let category = timada_catalog::Command::new(store.clone(), tenant_id)
            .load_category(category_id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        if category.is_none_or(|category| category.archived) {
            return Ok(back(Some("category_not_found"), None));
        }
    }
    let links = timada_aliexpress::Command::new(store, tenant_id);
    let actor = access.user_id.as_str();
    let (mut started, mut held) = (0usize, 0usize);
    for number in &numbers {
        // Asked first, so no category is left wanted for an item the shop
        // has: the next import of it would be filed there.
        let link = links
            .load_link(number)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        if link
            .is_some_and(|link| matches!(link.status, LinkStatus::Linked | LinkStatus::Importing))
        {
            held += 1;
            continue;
        }
        let asked = async {
            if let Some(category_id) = category_id {
                links.want_import_filed(actor, number, category_id).await?;
            }
            links.request_import(actor, number).await
        };
        match asked.await {
            Ok(_) => started += 1,
            Err(AliexpressError::AlreadyLinked | AliexpressError::Importing) => held += 1,
            Err(err) => {
                return match err.code() {
                    Some(code) => Ok(back(Some(code), None)),
                    None => Err(topcoat::Error::from_anyhow(err.into())),
                };
            }
        }
    }
    let mut message = match started {
        0 => "Nothing to import".to_owned(),
        1 => "1 import started: the draft shows on the AliExpress page in a moment".to_owned(),
        started => {
            format!("{started} imports started: the drafts show on the AliExpress page in a moment")
        }
    };
    match held {
        0 => message.push('.'),
        1 => message.push_str("; 1 is in the shop already."),
        held => message.push_str(&format!("; {held} are in the shop already.")),
    }
    Ok(back(None, Some(&message)))
}
