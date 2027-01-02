use timada_aliexpress::ALIEXPRESS_SUPPLIER;
use timada_tenancy::PERMISSION_ALIEXPRESS_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{error::SeeOther, route},
};

use super::act_with;

/// The member who said the order's goods were bought on AliExpress by hand
/// was mistaken (#1249): AliExpress has no order for it after all. The
/// order stands as it did before, its time to be placed counted again from
/// now, and it may be placed from here.
#[route(POST)]
pub async fn not_bought_by_hand(cx: &Cx) -> Result<SeeOther> {
    act_with(
        cx,
        PERMISSION_ALIEXPRESS_MANAGE,
        "Noted: the goods were not bought by hand. The order waits to be placed.",
        async |orders, actor, id| {
            orders
                .take_back_bought_by_hand(actor, id, ALIEXPRESS_SUPPLIER)
                .await
        },
    )
    .await
}
