//! `/account/newsletter`: whether the signed-in shopper receives the shop's
//! newsletter, and the switch. `POST /account/newsletter`
//! (`subscribed=true|false`) puts them on it or takes them off it, then back
//! here. Their sign-in proved their address, so no confirmation link is
//! mailed.

use std::collections::HashMap;

use timada_storefront::{menu, set_shopper_newsletter, shopper_newsletter};
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        href, page, query_params, route,
    },
    view::{View, view},
};

use crate::app::account::{AccountQuery, Part, SignedIn, account_head, signed_in};
use crate::app::document;
use crate::app::words::t;
use timada_storefront::browser::{forget_shopper, shopper_token};

/// What the account page says once subscribed.
pub const SUBSCRIBED: &str = "newsletter_on";
/// What the account page says once unsubscribed.
pub const UNSUBSCRIBED: &str = "newsletter_off";

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let SignedIn { token, .. } = signed_in(cx, Part::Newsletter).await?;
    // Unknown (the dashboard refused to say) reads as not subscribed.
    let subscribed = shopper_newsletter(cx, &token).await?.unwrap_or(false);
    let query = query_params::<AccountQuery>(cx)?;
    let nav = menu(cx).await?;
    let title = Part::Newsletter.title().resolve(cx);
    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            <div class="wrap" data-account-newsletter=(if subscribed { "on" } else { "off" })>
                account_head(part: Part::Newsletter, query: &query)
                if subscribed {
                    <p>(t!(account_newsletter_on_text))</p>
                    <form method="post" action=(href!(newsletter))>
                        <input type="hidden" name="subscribed" value="false">
                        <button>(t!(account_newsletter_stop))</button>
                    </form>
                } else {
                    <p>(t!(account_newsletter_off_text))</p>
                    <form method="post" action=(href!(newsletter))>
                        <input type="hidden" name="subscribed" value="true">
                        <button>(t!(account_newsletter_start))</button>
                    </form>
                }
            </div>
        )
    })
}

#[route(POST)]
pub async fn newsletter(cx: &Cx, Form(form): Form<HashMap<String, String>>) -> Result<SeeOther> {
    let Some(token) = shopper_token(cx) else {
        return Ok(see_other(Part::Newsletter.url(cx, None)));
    };
    let subscribed = form.get("subscribed").is_some_and(|value| value == "true");
    match set_shopper_newsletter(cx, &token, subscribed).await? {
        Ok(()) => {
            if subscribed {
                timada_storefront::browser::note_subscribed(cx);
            }
            Ok(see_other(Part::Newsletter.done_url(
                cx,
                if subscribed { SUBSCRIBED } else { UNSUBSCRIBED },
            )))
        }
        Err(refusal) => {
            if refusal.is_signed_out() {
                forget_shopper(cx);
            }
            Ok(see_other(Part::Newsletter.url(cx, Some(refusal.code()))))
        }
    }
}
