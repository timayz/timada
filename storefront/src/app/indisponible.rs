//! `/indisponible`: what a shopper sees when the dashboard is away.
//!
//! The catalogue is served from the shop's own copy, so a dashboard that is
//! down leaves browsing untouched. The cart, the checkout, the account, a
//! review, a message and the newsletter go through it and cannot work
//! meanwhile: the library fails such a call with
//! [`StoreUnavailable`](timada_storefront::StoreUnavailable), and the
//! [`UnavailablePage`](timada_storefront::UnavailablePage) layer turns that failure, wherever a page met it,
//! into this page (a 503, not to be cached or indexed) instead of the
//! router's bare 500. The shell is the shop's, so the shopper keeps the
//! menu and the search, and the cart drawer says the cart is the part that
//! is away.
//!
//! The page is reached by an internal rewrite only: a browser asking for it
//! outright is sent home.

use timada_storefront::{STORE_UNAVAILABLE, StoreAway, menu};
use topcoat::{
    Result,
    context::{Cx, try_context},
    router::{error::see_other, href, page},
    view::{View, view},
};

use crate::app::{document, say, words::t};

/// Where the library's layer sends a request the dashboard could not
/// answer: this page's route.
pub const PATH: &str = "/indisponible";

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let Some(away) = try_context::<StoreAway>(cx) else {
        return Err(see_other(href!(crate::app::index).resolve(cx)).into());
    };
    let nav = menu(cx).await?;
    let title = t!(misc_unavailable_title).resolve(cx);
    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            <div class="wrap unavailable" data-store-unavailable="">
                <h1>(t!(misc_unavailable_heading))</h1>
                <p class="notice" role="alert">(say(STORE_UNAVAILABLE))</p>
                <p>(t!(misc_unavailable_text))</p>
                <p class="actions">
                    if let Some(retry) = &away.retry {
                        <a class="primary" href=(retry)>(t!(misc_unavailable_retry))</a>
                    }
                    <a href=(href!(crate::app::index))>(t!(misc_unavailable_home))</a>
                </p>
            </div>
        )
    })
}
