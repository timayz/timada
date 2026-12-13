//! `/checkout/complete`: where Stripe sends the browser back. The order
//! exists once Stripe told the dashboard the shopper confirmed the payment,
//! its money held, which may take a moment longer than the browser's way
//! back: until then the page says so and looks again. Goods the shop holds
//! are paid for at once, so the page waits for that too and the order shows
//! paid; goods a supplier buys first wait for it, and the order shows
//! saved. A payment that came too late for what the checkout held is given
//! back, and the page says so instead of waiting.

pub mod live;

use timada_storefront::{
    OrderStatus, cart_mark, menu, order_of_cart, payment_returned, returned_code,
};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{RouterErrorExt, redirect},
        href, page, query_params,
    },
    view::{Unescaped, View, view},
};

use crate::app::checkout::checkout_url;
use crate::app::document;
use crate::app::words::t;
use timada_storefront::browser::{
    checkout_draft, forget_cart, forget_payment, payment_in_progress, remember_order,
    remember_purchase, save_checkout_draft,
};

/// Looks again when the payment has moved (`live`), not every two seconds.
/// A dashboard that does not say (an older one, or it is away for a
/// moment) is asked as before, and the page looks once more after a while
/// whatever was said.
const WAIT_SCRIPT: &str = r#"
(() => {
  const again = () => location.reload();
  const source = new EventSource(document.currentScript.dataset.at);
  source.addEventListener("message", again);
  source.addEventListener("error", () => {
    if (source.readyState === EventSource.CLOSED) setTimeout(again, 2000);
  });
  setTimeout(again, 30000);
})();
"#;

#[topcoat::router::query_params(error = bad_request)]
struct CompleteQuery {
    /// What Stripe says about the confirmation: `succeeded`, `processing`
    /// or `failed`.
    redirect_status: Option<String>,
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let query = query_params::<CompleteQuery>(cx)?;
    let progress =
        payment_in_progress(cx).ok_or_redirect(checkout_url(cx, Some("payment_expired")))?;
    if query.redirect_status.as_deref() == Some("failed") {
        return Err(redirect(checkout_url(cx, Some("payment_failed"))).into());
    }
    // An order the shop holds every good of is paid for in a moment: shown
    // once it is (or the provider refused), not while it is being taken.
    let placed = order_of_cart(cx, &progress.cart_id).await?;
    // What the page is drawn with, for the dashboard to say when it moved.
    let seen = cart_mark(placed.as_ref().map(|order| order.status), false, false);
    let order = placed.filter(|order| {
        order.status != OrderStatus::Authorized
            || order.supplier.is_some()
            || order.capture_failure.is_some()
    });
    if let Some(order) = order {
        remember_order(cx, &order.id)?;
        // Its page counts the sale for the shop's tag, this once.
        remember_purchase(cx, &order.id)?;
        forget_cart(cx);
        forget_payment(cx);
        // The address stays for the next order; the note was for this one.
        let mut draft = checkout_draft(cx);
        draft.note.clear();
        save_checkout_draft(cx, draft)?;
        let to = href!(
            crate::app::orders::order_id::index,
            crate::app::orders::order_id::order_id: order.id
        )
        .resolve(cx);
        return Err(redirect(to).into());
    }
    if let Some(returned) = payment_returned(cx, &progress.cart_id, &progress.request_id).await? {
        forget_payment(cx);
        return Err(redirect(checkout_url(cx, Some(&returned_code(&returned.code)))).into());
    }
    let nav = menu(cx).await?;
    let title = t!(checkout_confirming_title).resolve(cx);
    #[derive(serde::Serialize)]
    struct Seen<'a> {
        seen: &'a str,
    }
    let moves = href!(live::live).query(Seen { seen: &seen }).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            <div class="wrap">
                <h1>(t!(checkout_confirming_heading))</h1>
                <p data-payment-confirming="">(t!(checkout_confirming_text))</p>
                <p><a href=(href!(index))>(t!(checkout_confirming_again))</a></p>
                <script data-at=(&moves)>(Unescaped::new_unchecked(WAIT_SCRIPT))</script>
            </div>
        )
    })
}
