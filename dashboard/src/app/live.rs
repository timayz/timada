//! `/live`: what tells an open page, of no shop, that something it shows
//! has changed (`crate::live`). A shop's pages listen on `/t/{slug}/live`.

use futures_util::{Stream, StreamExt};
use timada_tenancy::tenants_of_user;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        Body, Layer, LayerFuture, Method, Next, Path,
        content::sse::{Event, KeepAlive, Sse},
        query_params,
        request::{headers, method},
        route,
    },
};

use crate::auth::require_user;
use crate::db::Db;
use crate::live::{Hub, Wanted};

/// The header in which a page asking for itself again says up to which
/// event it was told of (`live.js`).
pub const TOLD_AFTER: &str = "timada-told-after";

/// Before a page that was told of a change is rendered again, waits until
/// this node shows as much as the node that told it
/// ([`Hub::shown_after`]): with several nodes they are not the same, and
/// this one may be a moment behind.
pub struct ShownFirst;

impl Layer for ShownFirst {
    fn path(&self) -> Option<&Path> {
        Some(Path::new("/"))
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            let told = headers(cx)
                .get(TOLD_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok());
            if let Some(micros) = told
                && *method(cx) == Method::GET
            {
                context::<Hub>(cx).shown_after(micros).await;
            }
            next.run(cx, body).await
        })
    }
}

#[topcoat::router::query_params(error = bad_request)]
pub struct LiveQuery {
    /// The topics the page shows, separated by commas.
    pub topics: Option<String>,
}

/// The changes `wanted` keeps, as a response that stays open: a comment
/// every 15 seconds keeps a proxy from closing it while nothing changes.
pub fn response(cx: &Cx, wanted: Wanted) -> Sse<impl Stream<Item = Result<Event>> + Send + use<>> {
    // The event's id is what the page hands back when it asks for itself
    // again ([`ShownFirst`]).
    let changes = context::<Hub>(cx)
        .changes(wanted)
        .map(|told| Ok(Event::new().id(told.after.to_string()).data(told.topic)));
    Sse::new(changes).keep_alive(KeepAlive::new())
}

/// Tells a page of no shop what is the user's own (their studies, their
/// keys, the tenants they made) and what is of their shops; an
/// administrator, whose pages show every tenant, user and study, of
/// everything. It says that something changed under a topic and never
/// what: the page reads itself again, as the user it is signed in as.
#[route(GET)]
pub async fn live(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Event>> + Send + use<>>> {
    let user = require_user(cx).await?;
    let query = query_params::<LiveQuery>(cx)?;
    let shops = tenants_of_user(context::<Db>(cx), &user.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .into_iter()
        .map(|row| row.tenant_id)
        .collect();
    let wanted = Wanted::user(
        user.id.clone(),
        shops,
        user.is_admin,
        query.topics.as_deref().unwrap_or_default(),
    );
    Ok(response(cx, wanted))
}
