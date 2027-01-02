use std::collections::HashMap;

use topcoat::{
    Result,
    context::{Cx, context},
    router::{content::Form, error::SeeOther, route},
};

use super::{Tab, act};
use crate::app::t::slug::require_tenant;

/// What the form names a country's tick box by: `out_in_DE`.
const OUT_IN: &str = "out_in_";

/// Keeps the product out of ads, or lets campaigns advertise it again:
/// in every country (`out_of_ads`), and in each country one at a time
/// (`out_in_DE`). An unticked box is not sent at all, so a country is let
/// back in when the shop sells there, or held the product out, and its
/// box did not come.
///
/// A country with no feed of its own has no box: a tick for one, which
/// the page does not offer, is left aside, as no feed would carry its
/// mark (#1235).
#[route(POST)]
pub async fn ads(cx: &Cx, Form(form): Form<HashMap<String, String>>) -> Result<SeeOther> {
    let in_ads = !form.contains_key("out_of_ads");
    let executor = context::<crate::cluster::Executor>(cx).clone();
    let access = require_tenant(cx).await?;
    let marked = crate::feed::countries_with_feeds(&executor, &access.tenant)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let ticked: Vec<String> = form
        .keys()
        .filter_map(|name| name.strip_prefix(OUT_IN))
        .map(|country| country.trim().to_ascii_uppercase())
        .filter(|country| marked.contains(country))
        .collect();
    let message = match (in_ads, ticked.is_empty()) {
        (false, _) => "Kept out of ads.",
        (true, true) => "It may be advertised.",
        (true, false) => "Kept out of the ads of the countries ticked.",
    };
    act(cx, Tab::Shopping, message, async |catalog, actor, id| {
        catalog.set_product_in_ads(actor, id, in_ads).await?;
        let held = catalog.load_ads_countries(id).await?;
        // The countries the form showed a box for: the ones with feeds of
        // their own, and the ones the product was kept out of before.
        let mut shown = crate::campaigns::countries_of(&executor, catalog.tenant()).await?;
        shown.retain(|country| marked.contains(country));
        shown.extend(held);
        shown.sort();
        shown.dedup();
        for country in shown {
            catalog
                .set_product_in_ads_in(actor, id, &country, !ticked.contains(&country))
                .await?;
        }
        Ok(())
    })
    .await
}
