use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, route},
};

use super::{PaidBackForm, act};

/// The merchant sent the money of a refund that failed at Stripe to the
/// shopper another way, a bank transfer say, and says how (#1162): the
/// order's page stops asking for it. No money moves through Stripe and no
/// document is issued: the refund the order recorded and its credit note
/// stand. A refund that did not fail is refused (`refund_not_failed`), a
/// word of how is asked for (`paid_back_note_missing`).
#[route(POST)]
pub async fn paid_back(cx: &Cx, Form(form): Form<PaidBackForm>) -> Result<SeeOther> {
    act(
        cx,
        "Noted: the refund was paid back another way.",
        async |orders, actor, id| {
            orders
                .mark_refund_paid_back(actor, id, &form.refund_id, &form.note)
                .await
        },
    )
    .await
}
