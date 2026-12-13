//! `/orders/{order_id}/live`: what tells the order's open page that the
//! order has moved, so its invoice shows the moment it is issued and its
//! parcels' steps as they are read. For whoever may see the order; the
//! page's script listens.

use futures_util::{Stream, StreamExt};
use timada_storefront::order_moves;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::sse::{Event, KeepAlive, Sse},
        error::not_found,
        query_params, route,
    },
};

use super::order_id;
use timada_storefront::browser::holds_order;

#[topcoat::router::query_params(error = bad_request)]
pub struct MovesQuery {
    /// The mark the page was drawn with (`timada_storefront::order_mark`).
    pub seen: Option<String>,
}

/// An event each time the order no longer stands as the page shows it. It
/// says nothing but that: the page asks for itself again.
#[route(GET)]
pub async fn live(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Event>> + Send + use<>>> {
    let order_id = order_id(cx);
    if !holds_order(cx, order_id).await? {
        return Err(not_found().into());
    }
    let query = query_params::<MovesQuery>(cx)?;
    let moves = order_moves(cx, order_id, query.seen.as_deref().unwrap_or_default())
        .await?
        .map(|()| Ok(Event::new().data("moved")));
    Ok(Sse::new(moves).keep_alive(KeepAlive::new()))
}
