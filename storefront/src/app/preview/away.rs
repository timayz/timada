//! `/preview/away`: the page a shopper gets while the dashboard does not
//! answer ([`indisponible`](crate::app::indisponible)), which nothing else
//! of a preview leads to: its dashboard is always there.

use timada_storefront::{StoreUnavailable, store};
use topcoat::{
    Error, Result,
    context::Cx,
    router::{error::not_found, page},
    view::View,
};

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    if store(cx).sample().is_none() {
        return Err(not_found().into());
    }
    // What a call to a dashboard that is away fails with: the library's
    // layer answers it with the shop's page.
    Err::<(), _>(Error::from(StoreUnavailable::new(
        "the preview pretends the dashboard is away",
    )))
}
