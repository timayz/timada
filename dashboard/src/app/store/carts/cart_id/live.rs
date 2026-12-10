//! `GET /store/carts/{cart_id}/live?request=&seen=`: server-sent events,
//! one each time the cart's payment no longer stands as `seen` says (the
//! order it became, whether its money could not be taken, whether the
//! payment `request` was given back: `timada_orders::cart_mark`), at once
//! if it already does not. The storefront keeps it open while a shopper
//! waits on the page Stripe sent them back to, instead of asking again
//! every two seconds.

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
use super::cart_id;
use crate::cluster::LocalReads;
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
    let cart_id = cart_id(cx).to_owned();
    let streams = store_carts::cart_streams(&cart_id);
    let request_id = query.request.clone().unwrap_or_default();
    let read = move || {
        let (local, tenant_id) = (local.clone(), tenant_id.clone());
        let (cart_id, request_id) = (cart_id.clone(), request_id.clone());
        async move {
            store_carts::cart_mark(&local, &tenant_id, &cart_id, &request_id)
                .await
                .ok()
                .flatten()
                .map(Into::into)
        }
    };
    response(cx, &access, streams, query.seen.clone(), read).into_response(cx)
}
