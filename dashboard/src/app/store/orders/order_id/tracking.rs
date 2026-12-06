//! `GET /store/orders/{order_id}/tracking?key=`: what the page a mailed
//! link opens shows of the order (a `TrackingAnswer`): where its parcels are
//! and when they were promised, nothing of who ordered or what. `key` is
//! what the link carries ([`ParcelLinks`]); without the order's own, 404
//! `{"error": "order_not_found"}`, as for an order the tenant has not.

use topcoat::{
    Result,
    context::{Cx, context},
    router::{query_params, route},
};

use super::super::super::carts::{Answer, deliver, gateway};
use super::order_id;
use crate::cluster::LocalReads;
use crate::seal::ParcelLinks;
use crate::store_carts;

#[topcoat::router::query_params(error = bad_request)]
struct TrackingQuery {
    key: Option<String>,
}

#[route(GET)]
pub async fn tracking(cx: &Cx) -> Result<Answer> {
    let orders = match gateway(cx).await? {
        Ok(orders) => orders,
        Err(answer) => return Ok(answer),
    };
    let query = query_params::<TrackingQuery>(cx)?;
    let order_id = order_id(cx);
    let opens = query
        .key
        .as_deref()
        .is_some_and(|key| context::<ParcelLinks>(cx).opens(orders.tenant(), order_id, key));
    deliver(store_carts::tracking(&orders, context::<LocalReads>(cx), order_id, opens).await)
}
