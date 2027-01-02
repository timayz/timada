use timada_aliexpress::ALIEXPRESS_SUPPLIER;
use timada_tenancy::PERMISSION_ALIEXPRESS_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, route},
};

use super::{BoughtByHandForm, act_with};

/// A member bought the order's goods on AliExpress themselves, on its own
/// site, and says so (#1249): the shop was not connected that day, the
/// forward was refused for a reason they worked around, or they chose to.
/// The order then waits for nothing: it is no longer told as not placed,
/// the sweep no longer cancels and refunds it once the shop's days are
/// over, and nothing places it from here, which would buy it twice. With
/// the AliExpress order number when they give it, and a note. Nothing
/// follows that order at AliExpress: the member marks the shop's order as
/// fulfilled once it left.
#[route(POST)]
pub async fn bought_by_hand(cx: &Cx, Form(form): Form<BoughtByHandForm>) -> Result<SeeOther> {
    act_with(
        cx,
        PERMISSION_ALIEXPRESS_MANAGE,
        "Noted: the goods were bought on AliExpress by hand. The order waits for nothing, and is not placed from here.",
        async |orders, actor, id| {
            orders
                .record_bought_by_hand(
                    actor,
                    id,
                    ALIEXPRESS_SUPPLIER,
                    &form.supplier_order_id,
                    &form.note,
                )
                .await
        },
    )
    .await
}
