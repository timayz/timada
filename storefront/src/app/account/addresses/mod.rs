//! `/account/addresses`: the delivery addresses the signed-in shopper saved
//! at the checkout, each with the way to forget it ([`remove`]).

pub mod remove;

use timada_storefront::menu;
use topcoat::{
    Result,
    context::Cx,
    router::{href, page, query_params},
    view::{View, view},
};

use crate::app::account::{AccountQuery, Part, SignedIn, account_head, signed_in};
use crate::app::document;
use crate::app::words::t;

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let SignedIn { shopper, .. } = signed_in(cx, Part::Addresses).await?;
    let query = query_params::<AccountQuery>(cx)?;
    let nav = menu(cx).await?;
    let title = Part::Addresses.title().resolve(cx);
    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            <div class="wrap" data-account-addresses="">
                account_head(part: Part::Addresses, query: &query)
                if shopper.addresses.is_empty() {
                    <p>(t!(account_addresses_empty))</p>
                } else {
                    <ul class="saved">
                        for saved in &shopper.addresses {
                            <li data-saved-address=(&saved.address.city)>
                                <strong>(&saved.address.name)</strong> ", "
                                (&saved.address.line1) ", "
                                (&saved.address.postal_code) " " (&saved.address.city) ", "
                                (&saved.address.country) " "
                                <form method="post" action=(href!(remove::remove))>
                                    <input type="hidden" name="address_id" value=(&saved.id)>
                                    <button>(t!(account_address_remove))</button>
                                </form>
                            </li>
                        }
                    </ul>
                }
            </div>
        )
    })
}
