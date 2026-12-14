//! `/preview/go`: puts the browser in front of a cart, an order or an
//! account of the sample shop, then sends it to the page to look at. What a
//! shopper's browser holds is in its cookies, so a link of the preview's
//! list sets them as a visit would have left them.

use timada_storefront::browser::{
    PaymentInProgress, SignInFlow, forget_cart, forget_consent, forget_payment, forget_shopper,
    forget_sign_in_flow, remember_order, set_cart_id, set_payment_in_progress, set_shopper_token,
    set_sign_in_flow,
};
use timada_storefront::{site_path, store};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{SeeOther, not_found, see_other},
        href, query_params, route,
    },
};

/// Nothing held: no cart, nobody signed in.
pub const NONE: &str = "none";

/// What the browser is to hold, and where it goes then. A part left out is
/// left as the browser has it.
#[topcoat::router::query_params(error = bad_request)]
#[derive(serde::Serialize, Default)]
pub struct Scene {
    /// The cart's id, or [`NONE`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cart: Option<String>,
    /// The session token of who is signed in, or [`NONE`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shopper: Option<String>,
    /// An order this browser placed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    /// The request to pay for `cart` that the browser waits on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paying: Option<String>,
    /// The address a sign-in code was sent to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_sent_to: Option<String>,
    /// Forgets the answer to the cookie banner, so it asks again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask_consent: Option<String>,
    /// The page to look at, as a path on this site.
    pub to: String,
}

#[route(GET)]
pub async fn go(cx: &Cx) -> Result<SeeOther> {
    if store(cx).sample().is_none() {
        return Err(not_found().into());
    }
    let scene = query_params::<Scene>(cx)?;
    match scene.cart.as_deref() {
        Some(NONE) => forget_cart(cx),
        Some(cart_id) => set_cart_id(cx, cart_id)?,
        None => {}
    }
    match scene.shopper.as_deref() {
        Some(NONE) => forget_shopper(cx),
        Some(token) => set_shopper_token(cx, token)?,
        None => {}
    }
    if let Some(order_id) = scene.order.as_deref() {
        remember_order(cx, order_id)?;
    }
    match (scene.cart.as_deref(), scene.paying.as_deref()) {
        (Some(cart_id), Some(request_id)) => set_payment_in_progress(
            cx,
            PaymentInProgress {
                cart_id: cart_id.to_owned(),
                request_id: request_id.to_owned(),
            },
        )?,
        _ => forget_payment(cx),
    }
    match scene.code_sent_to.as_deref() {
        Some(email) => set_sign_in_flow(
            cx,
            SignInFlow {
                email: email.to_owned(),
                next: href!(crate::app::account::index).resolve(cx),
            },
        )?,
        None => forget_sign_in_flow(cx),
    }
    if scene.ask_consent.is_some() {
        forget_consent(cx);
    }
    // The fragment opens the cart's drawer: kept when it is a plain name.
    let (path, fragment) = scene.to.split_once('#').unwrap_or((&scene.to, ""));
    let mut to = site_path(path).to_owned();
    if !fragment.is_empty() && fragment.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        to = format!("{to}#{fragment}");
    }
    Ok(see_other(to))
}
