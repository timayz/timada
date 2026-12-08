//! `GET /store/carts/{cart_id}`: the cart priced as it stands, with the
//! shop's shipping methods (a `CartAnswer`), or 404.

pub mod checkout;
pub mod discount;
pub mod items;
pub mod live;
pub mod order;
pub mod quantity;
pub mod requests;

use topcoat::{
    Result,
    context::{Cx, context},
    router::{module_param, route},
};

use super::{Answer, deliver, gateway};
use crate::cluster::LocalReads;
use crate::db::Db;
use crate::store_carts;

module_param!(pub cart_id);

#[route(GET)]
pub async fn index(cx: &Cx) -> Result<Answer> {
    let orders = match gateway(cx).await? {
        Ok(orders) => orders,
        Err(answer) => return Ok(answer),
    };
    deliver(
        store_carts::cart(
            &orders,
            context::<LocalReads>(cx),
            context::<Db>(cx),
            cart_id(cx),
        )
        .await,
    )
}
