//! `GET /store/orders/{order_id}/live?seen=`: server-sent events, one each
//! time the order no longer stands as `seen` says (where it stands, how
//! many documents it has and how far its parcels are,
//! `timada_orders::order_mark`): at once if it already does not, then as it
//! moves. The storefront keeps it open while a shopper looks at the order's
//! page, so the invoice shows when it is issued and a parcel's step when it
//! is read. The shopper is told of this order only.

use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Json,
        query_params,
        response::{IntoResponse, Response},
        route,
    },
};

use super::super::super::live::{SeenQuery, response};
use super::order_id;
use crate::cluster::LocalReads;
use crate::live::Stands;
use crate::store_carts;

#[route(GET)]
pub async fn live(cx: &Cx) -> Result<Response> {
    let access = match super::super::super::storefront(cx).await? {
        Ok(access) => access,
        Err(code) => return (code, Json(serde_json::json!({}))).into_response(cx),
    };
    let query = query_params::<SeenQuery>(cx)?;
    let local = context::<LocalReads>(cx).clone();
    let tenant_id = access.tenant.id.clone();
    let order_id = order_id(cx).to_owned();
    let streams = store_carts::order_streams(&order_id);
    let read = move || {
        let (local, tenant_id, order_id) = (local.clone(), tenant_id.clone(), order_id.clone());
        async move {
            store_carts::order_mark(&local, &tenant_id, &order_id)
                .await
                .ok()
                .flatten()
                .map(|(mark, also)| Stands { mark, also })
        }
    };
    response(cx, &access, streams, query.seen.clone(), read).into_response(cx)
}
