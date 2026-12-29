//! `POST /store/orders/{order_id}/cancel`: the shopper cancels their order,
//! while the shop has not bought its goods from the supplier yet. The
//! storefront vouches that the shopper holds the order, as for the order
//! itself. The hold goes back with Stripe at once, or what a method that
//! cannot hold money took at checkout is refunded (#1088); 200 with the
//! order (an `OrderState`): cancelled, nothing charged or the refund
//! recorded, or still cancelling while Stripe did not answer (the payments
//! sweep settles it); 404 for an id the tenant has no order under; 422
//! `order_in_preparation` once it is too late.

use std::sync::Arc;

use serde_json::json;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{content::Json, route},
};

use super::super::super::carts::{Answer, deliver};
use super::super::super::{store, storefront};
use super::order_id;
use crate::cluster::LocalReads;
use crate::payments::Payments;
use crate::payments::settle::settle_cancellation;
use crate::store_carts;

#[route(POST)]
pub async fn cancel(cx: &Cx) -> Result<Answer> {
    let access = match storefront(cx).await? {
        Ok(access) => access,
        Err(code) => return Ok((code, Json(json!({})))),
    };
    let store = store(cx, &access);
    let orders = store_carts::gateway(store.executor().clone(), store.tenant_id());
    let order_id = order_id(cx);
    if let Err(err) = orders.request_shopper_cancellation(order_id).await {
        return deliver(store_carts::refused(err));
    }
    let payments = context::<Arc<Payments>>(cx);
    if let Some(account) = payments
        .account_of(&access.tenant)
        .map_err(topcoat::Error::from_anyhow)?
    {
        settle_cancellation(payments, &account, &orders, order_id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
    }
    deliver(store_carts::order(&orders, context::<LocalReads>(cx), order_id).await)
}
