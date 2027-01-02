//! `POST /store/build`: a storefront says which build it runs, when it
//! starts and every few minutes after. The call carries nothing but its key
//! and its build (the header [`HEADER`](crate::storefront_build::HEADER),
//! as every call of a storefront does): it is there so that a shop nobody
//! visits is heard when a new storefront is deployed, and again once its
//! deployment is over, which has its markets checked again
//! ([`crate::storefront_build`]).
//!
//! 204; 401, 403 and 503 as [`super::storefront`] says.

use topcoat::{
    Result,
    context::Cx,
    router::{StatusCode, route},
};

#[route(POST)]
pub async fn build(cx: &Cx) -> Result<StatusCode> {
    Ok(match super::storefront(cx).await? {
        Ok(_) => StatusCode::NO_CONTENT,
        Err(status) => status,
    })
}
