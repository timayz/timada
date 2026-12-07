//! `/live`: what tells an open page, of no shop, that something it shows
//! has changed (`crate::live`). A shop's pages listen on `/t/{slug}/live`.

use futures_util::{Stream, StreamExt};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::sse::{Event, KeepAlive, Sse},
        query_params, route,
    },
};

use crate::auth::require_user;
use crate::live::{Hub, Wanted};

#[topcoat::router::query_params(error = bad_request)]
pub struct LiveQuery {
    /// The topics the page shows, separated by commas.
    pub topics: Option<String>,
}

/// The changes `wanted` keeps, as a response that stays open: a comment
/// every 15 seconds keeps a proxy from closing it while nothing changes.
pub fn response(cx: &Cx, wanted: Wanted) -> Sse<impl Stream<Item = Result<Event>> + Send + use<>> {
    let changes = context::<Hub>(cx)
        .changes(wanted)
        .map(|topic| Ok(Event::new().data(topic)));
    Sse::new(changes).keep_alive(KeepAlive::new())
}

/// Tells the page of what belongs to no shop, for anyone signed in. It says
/// that something changed under a topic and never what: the page reads
/// itself again, as the user it is signed in as.
#[route(GET)]
pub async fn live(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Event>> + Send + use<>>> {
    let user = require_user(cx).await?;
    let query = query_params::<LiveQuery>(cx)?;
    let wanted = Wanted::new(
        None,
        query.topics.as_deref().unwrap_or_default(),
        user.is_admin,
    );
    Ok(response(cx, wanted))
}
