//! `/checkout/complete`: where Stripe sends the browser back. The order
//! exists once Stripe told the dashboard the shopper confirmed the payment,
//! its money held, which may take a moment longer than the browser's way
//! back: until then the page says so and looks again. Goods the shop holds
//! are paid for at once, so the page waits for that too and the order shows
//! paid; goods a supplier buys first wait for it, and the order shows
//! saved. A payment that came too late for what the checkout held is given
//! back, and the page says so instead of waiting.

pub mod live;

use timada_storefront::{PaymentOutcome, menu, payment_outcome};
use topcoat::{
    Result,
    context::Cx,
    router::{error::redirect, href, page, query_params},
    view::{Unescaped, View, view},
};

use crate::app::checkout::checkout_url;
use crate::app::document;
use crate::app::words::t;
use timada_storefront::browser::payment_in_progress;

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
    // Before anything is settled: a refused confirmation opened no order.
    if payment_in_progress(cx).is_some() && query.redirect_status.as_deref() == Some("failed") {
        return Err(redirect(checkout_url(cx, Some("payment_failed"))).into());
    }
    let seen = match payment_outcome(cx).await? {
        PaymentOutcome::Unknown => {
            return Err(redirect(checkout_url(cx, Some("payment_expired"))).into());
        }
        PaymentOutcome::Placed(order_id) => {
            let to = href!(
                crate::app::orders::order_id::index,
                crate::app::orders::order_id::order_id: order_id
            )
            .resolve(cx);
            return Err(redirect(to).into());
        }
        PaymentOutcome::GivenBack(code) => {
            return Err(redirect(checkout_url(cx, Some(&code))).into());
        }
        PaymentOutcome::Awaited { seen } => seen,
    };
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
