use timada_tenancy::PERMISSION_PRODUCTS_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{Consequences, MarketForm, OpenOn, Reach, error_code, markets_url, open_on_url};
use crate::app::t::slug::products::catalog;
use crate::app::t::slug::require_tenant;
use crate::sales_report::countries::country_name;

/// Prices a country apart, or changes how, and lands back on the list.
///
/// A country the shop prices apart already is only changed from a form
/// that showed its rule: any other is sent to that form, so a field left
/// alone never resets what was not typed again. A change that would stop
/// the country's sales, or forget the prices typed there, is said first
/// and asked ([`Consequences`], #1103).
#[route(POST)]
pub async fn open(cx: &Cx, Form(form): Form<MarketForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let refused = |err: &timada_catalog::CatalogError| {
        see_other(markets_url(cx, slug, Some(error_code(err)), None))
    };
    let market = match form.market() {
        Ok(market) => market,
        Err(err) if err.is_user_facing() => return Ok(refused(&err)),
        Err(err) => return Err(topcoat::Error::from_anyhow(err.into())),
    };
    let catalog = catalog(&access)?;
    let markets = catalog
        .load_markets()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let known = markets.iter().find(|known| known.country == market.country);
    let name = country_name(&market.country);
    if known.is_some_and(|known| *known != market) && !form.was_opened_on(&market.country) {
        let message = format!(
            "{name} is priced apart already: this is its rule. Change what you need, then save."
        );
        return Ok(see_other(open_on_url(
            cx,
            slug,
            OpenOn {
                country: &market.country,
                message: Some(&message),
                ..Default::default()
            },
        )));
    }
    let methods = timada_orders::Command::new(access.executor()?.clone(), access.tenant_id())
        .shipping_methods()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    if form.confirmed != "yes" && Consequences::of(known, &market, &methods).asks() {
        return Ok(see_other(open_on_url(
            cx,
            slug,
            OpenOn {
                country: &market.country,
                currency: Some(&market.currency),
                multiplier: Some(form.multiplier.trim()),
                ending: Some(market.ending.as_str()),
                ask: Some("1"),
                message: None,
            },
        )));
    }
    let reach = Reach::of(&methods, &market.country, &market.currency);
    let message = format!(
        "Country priced apart. Its prices are being worked out. {}",
        reach.says(name, &market.currency)
    );
    match catalog.open_market(&access.user_id, market).await {
        Ok(()) => Ok(see_other(markets_url(cx, slug, None, Some(&message)))),
        Err(err) if err.is_user_facing() => Ok(refused(&err)),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}
