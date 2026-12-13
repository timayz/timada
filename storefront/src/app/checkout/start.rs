//! `POST /checkout/start`: the page's script asks to pay here, then
//! confirms the payment with Stripe.

use std::borrow::Cow;

use topcoat::{
    Result,
    context::Cx,
    router::{
        content::{Form, Json},
        route,
    },
};

use timada_storefront::{Asked, CheckoutForm, ask_to_pay};

use super::back;
use crate::app::say;

/// What the page's script reads back.
#[derive(Debug, Default, serde::Serialize)]
pub struct Started {
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
    /// Why not, as the shopper reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Cow<'static, str>>,
    /// Where to go instead: the cart, or this page priced afresh.
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect: Option<String>,
}

/// Asks to pay for the page's script, which confirms with Stripe next.
#[route(POST)]
pub async fn start(cx: &Cx, Form(form): Form<CheckoutForm>) -> Result<Json<Started>> {
    let asked = ask_to_pay(cx, form).await?;
    let started = match &asked {
        Asked::Open(client_secret) => Started {
            client_secret: Some(client_secret.clone()),
            ..Started::default()
        },
        // What the page shows no longer stands (a price, the shipping
        // methods, the cart on a refusal it fixes): load it again.
        refused if refused.is_stale() => Started {
            // A script follows it: no link of a page, so turned here.
            redirect: Some(
                timada_storefront::speaking(cx)
                    .await
                    .path(&back(cx, &asked)),
            ),
            ..Started::default()
        },
        Asked::Refused { code, .. } => Started {
            error: code.map(|code| say(code).resolve(cx)),
            ..Started::default()
        },
    };
    Ok(Json(started))
}
