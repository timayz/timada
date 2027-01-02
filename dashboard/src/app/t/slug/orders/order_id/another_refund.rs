use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, route},
};

use super::{AnotherRefundForm, act};

/// A refund made in Stripe's own dashboard was taken for a failed one made
/// good because of its amount, and the merchant says it was for something
/// else (#1162): it counts as a refund of its own from then on, with its
/// credit note, and the one that failed is owed to the shopper again. No
/// money moves. One the order has not as much left to give back as can only
/// be the failed one's (`refund_not_apart`).
#[route(POST)]
pub async fn another_refund(cx: &Cx, Form(form): Form<AnotherRefundForm>) -> Result<SeeOther> {
    act(
        cx,
        "Noted: it is a refund of its own, and the one that failed is owed to the shopper again.",
        async |orders, actor, id| orders.tell_refund_apart(actor, id, &form.refund_id).await,
    )
    .await
}
