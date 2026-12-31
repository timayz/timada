//! `POST /store/orders/{order_id}/replacement` with a `ReplacementReply`:
//! the shopper answers the offer made for goods the supplier no longer has,
//! with one of its products or with their money back (#973). The storefront
//! vouches that the shopper holds the order, as for the order itself. 200
//! with the order (an `OrderState`) as it then stands: the goods replaced,
//! or gone from it, or the order cancelled when they were all it held (its
//! hold given back with Stripe at once, or still cancelling while Stripe did
//! not answer); 404 for an id the tenant has no order under; 422
//! `no_replacement_offered`, `replacement_expired`, `not_replaceable`, or
//! `out_of_stock` for a choice the shop has not enough left of (the offer
//! stands: another choice, or the money back).

use std::sync::Arc;

use bytes::Bytes;
use serde_json::json;
use timada_orders::wire::ReplacementReply;
use timada_orders::{Declined, STOREFRONT_ACTOR};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{content::Json, route},
};

use super::super::super::carts::{Answer, deliver, parse_body};
use super::super::super::{store, storefront};
use super::order_id;
use crate::cluster::LocalReads;
use crate::payments::Payments;
use crate::payments::settle::settle_cancellation;
use crate::store_carts;

#[route(POST)]
pub async fn replacement(cx: &Cx, bytes: Bytes) -> Result<Answer> {
    let access = match storefront(cx).await? {
        Ok(access) => access,
        Err(code) => return Ok((code, Json(json!({})))),
    };
    let reply: ReplacementReply = match parse_body(&bytes) {
        Ok(reply) => reply,
        Err(answer) => return Ok(answer),
    };
    let store = store(cx, &access);
    let orders = store_carts::gateway(store.executor().clone(), store.tenant_id());
    let order_id = order_id(cx);
    let variant_id = reply.variant_id.as_deref();
    let now = crate::auth::now();
    match &reply.choice {
        Some(choice) => {
            let taken = crate::replacements::take(
                store.executor(),
                store.tenant_id(),
                STOREFRONT_ACTOR,
                order_id,
                &reply.product_id,
                variant_id,
                &crate::replacements::Pick {
                    product_id: choice.product_id.clone(),
                    variant_id: choice.variant_id.clone(),
                },
                now,
            )
            .await;
            if let Err(err) = taken {
                return deliver(store_carts::refused(err));
            }
        }
        None => {
            let declined = match orders
                .decline_replacement(
                    STOREFRONT_ACTOR,
                    order_id,
                    &reply.product_id,
                    variant_id,
                    now,
                )
                .await
            {
                Ok(declined) => declined,
                Err(err) => return deliver(store_carts::refused(err)),
            };
            // All the order held: cancelled, its hold given back now. A
            // Stripe that does not answer leaves it to the payments sweep.
            if matches!(declined, Declined::Cancelling(_))
                && let Some(account) = context::<Arc<Payments>>(cx)
                    .account_of(&access.tenant)
                    .map_err(topcoat::Error::from_anyhow)?
            {
                settle_cancellation(context::<Arc<Payments>>(cx), &account, &orders, order_id)
                    .await
                    .map_err(topcoat::Error::from_anyhow)?;
            }
        }
    }
    deliver(store_carts::order(&orders, context::<LocalReads>(cx), order_id).await)
}
