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

/// Tells the page of the shop's changes and of no other's: its own
/// streams, and those of no shop that say they are this shop's (its
/// members, its invitations, its keys, what is read of Google for it). It
/// says that something changed under a topic and never what: the page
/// reads itself again, with the member's own permissions.
#[route(GET)]
pub async fn live(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Event>> + Send + use<>>> {
    let access = require_tenant(cx).await?;
    let query = query_params::<LiveQuery>(cx)?;
    let wanted = Wanted::shop(
        access.tenant.id.clone(),
        query.topics.as_deref().unwrap_or_default(),
    );
    Ok(response(cx, wanted))
}
