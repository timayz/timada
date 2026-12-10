//! What tells a storefront's shopper that the order, or the payment, they
//! are looking at has moved (`crate::live::marks`): the two
//! `/store/.../live` routes answer with this.

use evento::EventFilter;
use futures_util::{Stream, StreamExt};
use timada_tenancy::ApiKeyAccess;
use topcoat::{
    Result,
    context::{Cx, context},
    router::content::sse::{Event, KeepAlive, Sse},
};

use crate::cluster::LocalReads;
use crate::live::{Hub, Stands, marks};

/// What a shopper's page was drawn with, as the storefront says it.
#[topcoat::router::query_params(error = bad_request)]
pub struct SeenQuery {
    /// The mark of what the page shows (`timada_orders::order_mark`,
    /// `cart_mark`); none tells how it stands at once.
    pub seen: Option<String>,
    /// The request to pay the shopper waits on, for a cart.
    pub request: Option<String>,
}

/// The marks of one thing of the key's shop, as a response that stays
/// open: each event is the new mark. Woken when one of `streams`, the
/// streams of the shop the mark is read from, is written to in this node's
/// file, and by nothing else; what it reads is the one order or cart.
pub fn response<F, Fut>(
    cx: &Cx,
    access: &ApiKeyAccess,
    streams: Vec<EventFilter>,
    seen: Option<String>,
    read: F,
) -> Sse<impl Stream<Item = Result<Event>> + Send + use<F, Fut>>
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = Option<Stands>> + Send,
{
    let marks = marks(
        context::<Hub>(cx),
        context::<LocalReads>(cx).0.clone(),
        access.tenant.id.clone(),
        streams,
        seen.unwrap_or_default(),
        read,
    )
    .map(|mark| Ok(Event::new().data(mark)));
    Sse::new(marks).keep_alive(KeepAlive::new())
}
