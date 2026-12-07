//! `/t/{slug}/live`: what tells a shop's open page that something it shows
//! has changed (`crate::live`), for the shop's members.

use futures_util::Stream;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::sse::{Event, Sse},
        query_params, route,
    },
};

use super::require_tenant;
use crate::app::live::{LiveQuery, response};
use crate::live::Wanted;

/// Tells the page of the shop's changes, and of what belongs to no shop
/// (its members, its keys). It says that something changed under a topic
/// and never what: the page reads itself again, with the member's own
/// permissions.
#[route(GET)]
pub async fn live(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Event>> + Send + use<>>> {
    let access = require_tenant(cx).await?;
    let query = query_params::<LiveQuery>(cx)?;
    let wanted = Wanted::new(
        Some(access.tenant.id.clone()),
        query.topics.as_deref().unwrap_or_default(),
        false,
    );
    Ok(response(cx, wanted))
}
