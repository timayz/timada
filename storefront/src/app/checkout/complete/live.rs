//! `/checkout/complete/live`: what tells the page a shopper waits on,
//! back from paying, that the payment has moved: the order is placed, its
//! money is taken or could not be, or the payment was given back.

use futures_util::{Stream, StreamExt};
use timada_storefront::payment_moves;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::sse::{Event, KeepAlive, Sse},
        error::not_found,
        query_params, route,
    },
};

use crate::app::orders::order_id::live::MovesQuery;
use timada_storefront::browser::payment_in_progress;

/// An event each time the shopper's own payment no longer stands as the
/// page was drawn. The cart and the request are the browser's own, from
/// its cookie: nobody listens to another's.
#[route(GET)]
pub async fn live(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Event>> + Send + use<>>> {
    let Some(progress) = payment_in_progress(cx) else {
        return Err(not_found().into());
    };
    let query = query_params::<MovesQuery>(cx)?;
    let moves = payment_moves(
        cx,
        &progress.cart_id,
        &progress.request_id,
        query.seen.as_deref().unwrap_or_default(),
    )
    .await?
    .map(|()| Ok(Event::new().data("moved")));
    Ok(Sse::new(moves).keep_alive(KeepAlive::new()))
}
