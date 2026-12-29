//! The checkout, apart from its page: what the page opens on, the request
//! to pay a form makes, and what became of the payment once the shopper is
//! back from it.
//!
//! The host draws the page and words the refusals; what is sent to the
//! store, and what the browser keeps between the steps, is the same in
//! every shop.

use topcoat_core::{context::Cx, error::Result};

use crate::browser::{
    self, CheckoutDraft, PaymentInProgress, accounts_enabled, cart_id, checkout_draft, forget_cart,
    forget_payment, payment_in_progress, remember_order, remember_purchase, save_checkout_draft,
    set_payment_in_progress, shopper_token, signed_in,
};
use crate::{
    CartView, Checkout, OrderError, OrderStatus, ShippingOption, Shopper, accepts_business_buyers,
    cart_mark, checkout_browser, countries_for, country_of_dial, given_back_code, meta_pixel,
    order_of_cart, payment_returned, pixel_allowed, request_time_zone, save_address,
    shopper_language, start_payment,
};

/// The shop's pixel when this visitor's pages carry it: the shop set one
/// and the visitor allowed advertising.
pub async fn pixel_in_use(cx: &Cx) -> Result<Option<String>> {
    if !pixel_allowed(browser::consent(cx)) {
        return Ok(None);
    }
    meta_pixel(cx).await
}

/// The shop's shipping options, as Stripe's Express Checkout takes its
/// rates (with the countries each ships to): `[]` when shipping is
/// included.
pub fn express_rates(cart: &CartView) -> String {
    let rates: Vec<_> = cart
        .shipping_options
        .iter()
        .map(|option| {
            serde_json::json!({
                "id": option.id,
                "displayName": option.name,
                "amount": option.amount_cents,
                "countries": option.countries,
            })
        })
        .collect();
    serde_json::Value::Array(rates).to_string()
}

/// What the checkout's page opens on: the form as last filled, or as the
/// signed-in shopper's account fills it, and what follows from it.
#[derive(Debug, Clone)]
pub struct CheckoutOpening {
    /// What the fields show.
    pub draft: CheckoutDraft,
    /// The saved address the form ships to, if it is one.
    pub shipping_to: Option<String>,
    /// The saved address the form bills to, if it is one.
    pub billing_to: Option<String>,
    /// The delivery country: one the shop delivers to.
    pub country: String,
    /// The phone's calling code and national number, as the two fields
    /// show them.
    pub phone_code: String,
    pub phone_number: String,
    /// The country the calling code's picker shows.
    pub phone_country: &'static str,
    pub billing_country: String,
    /// The shipping method picked: the one picked last when it ships to
    /// the country, else the first that does.
    pub shipping: Option<ShippingOption>,
}

impl CheckoutOpening {
    /// `draft` is what the browser kept ([`checkout_draft`]); `shopper`,
    /// who is signed in; `address` and `billing`, the saved addresses the
    /// page's address asks to ship and to bill to; `default_country`, where
    /// a checkout starts when the shopper has not said.
    pub fn of(
        cart: &CartView,
        mut draft: CheckoutDraft,
        shopper: Option<&Shopper>,
        business: bool,
        address: Option<&str>,
        billing: Option<&str>,
        default_country: &'static str,
    ) -> Self {
        // A number kept from before the shop stopped selling to businesses.
        if !business {
            draft.vat_number.clear();
        }
        // Signed in: the account's address, and the saved address chosen (or
        // the latest one, when nothing was typed yet); the one chosen to
        // bill to.
        let mut shipping_to = None;
        let mut billing_to = None;
        if let Some(shopper) = shopper {
            draft.email = shopper.email.clone();
            let pick = match address {
                Some(id) => shopper.address(id),
                None if draft.line1.trim().is_empty() => shopper.addresses.first(),
                None => None,
            };
            if let Some(saved) = pick {
                shipping_to = Some(saved.id.clone());
                draft = draft.with_address(saved);
            }
            if let Some(saved) = billing.and_then(|id| shopper.address(id)) {
                billing_to = Some(saved.id.clone());
                draft = draft.with_billing_address(saved);
            }
        }
        let country = if draft.country.is_empty() {
            default_country.to_owned()
        } else {
            draft.country.to_ascii_uppercase()
        };
        // Only where the shop delivers: a saved address elsewhere starts on
        // the first country that is.
        let country = if cart.ships_to(&country) {
            country
        } else {
            countries_for(&cart.shipping_options)
                .find(|code| cart.ships_to(code))
                .map_or(country, |code| code.to_owned())
        };
        let (phone_code, phone_number) = draft.phone_parts();
        let phone_country = country_of_dial(&phone_code, &country).unwrap_or(default_country);
        let billing_country = if draft.billing_country.is_empty() {
            country.clone()
        } else {
            draft.billing_country.to_ascii_uppercase()
        };
        let shipping = cart
            .shipping_options_to(&country)
            .find(|option| option.id == draft.shipping_method)
            .or_else(|| cart.shipping_options_to(&country).next())
            .cloned();
        Self {
            draft,
            shipping_to,
            billing_to,
            country,
            phone_code,
            phone_number,
            phone_country,
            billing_country,
            shipping,
        }
    }
}

/// What a checkout's form posts: the draft's fields, and these.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CheckoutForm {
    // A string: `flatten` hands every field to serde as text.
    expected_total_cents: String,
    /// Signed in: keep the address on the account.
    #[serde(default)]
    save_address: String,
    /// Signed in: keep the billing address on the account too.
    #[serde(default)]
    save_billing_address: String,
    /// Ticked: the shopper asks for the shop's news (confirmed from a mail).
    #[serde(default)]
    newsletter: String,
    #[serde(flatten)]
    draft: CheckoutDraft,
}

/// How a request to pay ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// A payment is open; the browser confirms it with this secret.
    Open(String),
    /// Refused, with the reason; the cart is where some are fixed.
    Refused {
        code: Option<&'static str>,
        to_cart: bool,
    },
}

impl Asked {
    /// Whether the page that asked shows something that no longer stands,
    /// and is to be loaded again rather than told the refusal: its total
    /// and the amount Stripe's form holds (a price, or the shipping
    /// methods, changed), or the cart itself on a refusal it fixes.
    pub fn is_stale(&self) -> bool {
        matches!(
            self,
            Asked::Refused {
                code: Some("price_changed" | "shipping_unavailable"),
                ..
            } | Asked::Refused { to_cart: true, .. }
                | Asked::Refused { code: None, .. }
        )
    }
}

/// Asks to pay for the browser's cart. The details are kept first, so a
/// refused form comes back filled in; the payment opened for it is
/// remembered for the page the shopper comes back to
/// ([`payment_outcome`]).
pub async fn ask_to_pay(cx: &Cx, form: CheckoutForm) -> Result<Asked> {
    let Some(cart_id) = cart_id(cx) else {
        return Ok(Asked::Refused {
            code: None,
            to_cart: true,
        });
    };
    let mut draft = form.draft;
    // A signed-in shopper orders under their account's address, whatever
    // the form said.
    let token = shopper_token(cx).filter(|_| accounts_enabled(cx));
    if token.is_some()
        && let Some(shopper) = signed_in(cx).await
    {
        draft.email = shopper.email.clone();
    }
    save_checkout_draft(cx, draft.clone())?;
    let business = accepts_business_buyers(cx).await?;
    let checkout = Checkout {
        email: draft.email.clone(),
        shipping: draft.shipping(),
        note: Some(draft.note.clone()),
        // Unreadable means not shown: treat it as a price that moved.
        expected_total_cents: Some(form.expected_total_cents.trim().parse().unwrap_or(u64::MAX)),
        // A number kept from before the shop stopped selling to businesses
        // is not sent: the field is not shown any more.
        vat_number: business.then(|| draft.vat_number.clone()),
        billing: draft.billing(),
        shipping_method: Some(draft.shipping_method.clone()),
        // The shop mails about the order in the shopper's language, and
        // the order names its goods in it.
        language: shopper_language(cx),
        // A scheduled newsletter keeps the shopper's hours.
        time_zone: request_time_zone(cx),
        // What brought the shopper, as far as they allowed keeping it.
        source: browser::source(cx),
        // Their browser, when the shop has a pixel and they allowed
        // advertising: the sale is then told to it from the server too.
        browser: match pixel_in_use(cx).await? {
            Some(_) => checkout_browser(cx, browser::consent(cx)),
            None => None,
        },
        newsletter: !form.newsletter.is_empty(),
    };
    let err = match start_payment(cx, &cart_id, checkout).await? {
        Ok(session) => {
            // The addresses checked out: kept on the account for the next
            // order. A refusal (ten kept already) does not stop the payment.
            // The billing one first: the latest saved is the next delivery.
            if let Some(token) = &token {
                if let Some(billing) = draft
                    .billing()
                    .filter(|_| !form.save_billing_address.is_empty())
                {
                    let _ = save_address(cx, token, &billing).await?;
                }
                if !form.save_address.is_empty() {
                    let _ = save_address(cx, token, &draft.shipping()).await?;
                }
            }
            set_payment_in_progress(
                cx,
                PaymentInProgress {
                    cart_id,
                    request_id: session.request_id,
                },
            )?;
            return Ok(Asked::Open(session.client_secret));
        }
        Err(err) => err,
    };
    let code = err.code();
    let to_cart = matches!(err, OrderError::EmptyCart | OrderError::Unavailable { .. })
        // The cart is where the code is changed or taken off.
        || code.is_some_and(|code| code.starts_with("discount_"));
    Ok(Asked::Refused { code, to_cart })
}

/// What became of the payment this browser went away to confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaymentOutcome {
    /// The browser holds no payment under way: it came back too late, or
    /// never left.
    Unknown,
    /// The order is placed, under this id. The browser now holds it among
    /// its orders and starts its next cart afresh; the order's page counts
    /// the sale, once.
    Placed(String),
    /// The payment came too late for what the checkout held and was given
    /// back: the refusal's code, for the checkout to word (its hold gone
    /// back, or the money taken and being refunded).
    GivenBack(String),
    /// Nothing yet. `seen` is what the page is drawn with, for
    /// [`payment_moves`](crate::payment_moves) to say when it moved.
    Awaited { seen: String },
}

/// The payment methods the payment form leaves out, as the payment service
/// names them, joined by commas: the ones the dashboard leaves out of the
/// payment it opens ([`timada_core::PAYMENTS_LEFT_OUT`]), for the page that
/// builds the form (`excludedPaymentMethodTypes`).
pub fn payments_left_out() -> String {
    timada_core::PAYMENTS_LEFT_OUT.join(",")
}

/// Reads what became of the payment under way, and settles the browser's
/// cookies with it. The order exists once Stripe told the dashboard the
/// shopper confirmed the payment, which may take a moment longer than the
/// browser's way back. Goods the shop holds are paid for at once, so the
/// order is awaited until it shows paid (or the provider refused); goods a
/// supplier buys first wait for it, and the order shows saved.
pub async fn payment_outcome(cx: &Cx) -> Result<PaymentOutcome> {
    let Some(progress) = payment_in_progress(cx) else {
        return Ok(PaymentOutcome::Unknown);
    };
    let placed = order_of_cart(cx, &progress.cart_id).await?;
    let seen = cart_mark(placed.as_ref().map(|order| order.status), false, false);
    let order = placed.filter(|order| {
        order.status != OrderStatus::Authorized
            || order.supplier.is_some()
            || order.capture_failure.is_some()
    });
    if let Some(order) = order {
        remember_order(cx, &order.id)?;
        remember_purchase(cx, &order.id)?;
        forget_cart(cx);
        forget_payment(cx);
        // The address stays for the next order; the note was for this one.
        let mut draft = checkout_draft(cx);
        draft.note.clear();
        save_checkout_draft(cx, draft)?;
        return Ok(PaymentOutcome::Placed(order.id));
    }
    if let Some(returned) = payment_returned(cx, &progress.cart_id, &progress.request_id).await? {
        forget_payment(cx);
        return Ok(PaymentOutcome::GivenBack(given_back_code(&returned)));
    }
    Ok(PaymentOutcome::Awaited { seen })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_that_leaves_the_page_stale_asks_for_it_again() {
        let refused = |code, to_cart| Asked::Refused { code, to_cart };
        assert!(refused(Some("price_changed"), false).is_stale());
        assert!(refused(Some("shipping_unavailable"), false).is_stale());
        assert!(refused(Some("discount_unknown"), true).is_stale());
        assert!(refused(None, false).is_stale());
        assert!(!refused(Some("invalid_email"), false).is_stale());
        assert!(!Asked::Open("secret".to_owned()).is_stale());
    }
}
