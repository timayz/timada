//! `/companies/{company_id}/live`: what tells a company's open page that
//! something it shows has changed (`crate::live`), for the company's owners.

use futures_util::Stream;
use timada_tenancy::tenants_of_company;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::sse::{Event, Sse},
        query_params, route,
    },
};

use super::require_owned;
use crate::app::live::{LiveQuery, response};
use crate::db::Db;
use crate::live::Wanted;

/// Tells the page of the shops selling as the company, whether the owner
/// is a member of them or not (their invoices are the company's return),
/// and of what is the owner's own. A shop linked while the page is open is
/// not among them until the page listens again.
#[route(GET)]
pub async fn live(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Event>> + Send + use<>>> {
    let (company, user_id) = require_owned(cx).await?;
    let query = query_params::<LiveQuery>(cx)?;
    let shops = tenants_of_company(context::<Db>(cx), &company.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .into_iter()
        .map(|row| row.id)
        .collect();
    let wanted = Wanted::user(
        user_id,
        shops,
        false,
        query.topics.as_deref().unwrap_or_default(),
    );
    Ok(response(cx, wanted))
}
