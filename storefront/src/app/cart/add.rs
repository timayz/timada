use std::collections::HashMap;

use timada_storefront::{CartAddition, OFFER_ENDED, add_from_form, drawer_url};
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        href, route,
    },
};

use super::back_url;

/// Adds what the product page's form names: `slug`, `quantity`, and one
/// `option:<id>` per menu, which pick the variant (or `variant_id`, from a
/// form that knows it already). The shopper comes back to `from` (the
/// product page when absent) with the cart drawer open; a refusal goes back
/// to the product page. A form sent from elsewhere says so in `back`
/// (`checkout` for an offer's card), and the shopper comes back there; with
/// `offer`, an offer that no longer prices the item is told.
#[route(POST)]
pub async fn add(cx: &Cx, Form(form): Form<HashMap<String, String>>) -> Result<SeeOther> {
    let field = |name: &str| form.get(name).map(String::as_str).unwrap_or_default();
    let (slug, back, from) = (field("slug").to_owned(), field("back"), field("from"));
    Ok(see_other(match add_from_form(cx, &form).await? {
        CartAddition::Added { offer_ended } if !back.is_empty() => {
            back_url(cx, back, from, offer_ended.then_some(OFFER_ENDED))
        }
        CartAddition::Added { .. } => {
            let product_page =
                href!(crate::app::p::slug::index, crate::app::p::slug::slug: slug).resolve(cx);
            let from = Some(from)
                .filter(|from| !from.is_empty())
                .unwrap_or(&product_page);
            drawer_url(from, None)
        }
        CartAddition::Refused(error) if !back.is_empty() => back_url(cx, back, from, error),
        CartAddition::Refused(error) => {
            #[derive(serde::Serialize)]
            struct Link<'a> {
                error: Option<&'a str>,
            }
            href!(crate::app::p::slug::index, crate::app::p::slug::slug: slug)
                .query(Link { error })
                .resolve(cx)
        }
    }))
}
