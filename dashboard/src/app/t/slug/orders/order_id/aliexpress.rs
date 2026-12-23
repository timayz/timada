use serde::Deserialize;
use timada_tenancy::PERMISSION_ALIEXPRESS_MANAGE;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{order_id, order_url};
use crate::app::t::slug::require_tenant;

#[derive(Deserialize)]
pub struct ForwardForm {
    /// Set once the merchant looked on AliExpress: places an order whose
    /// last attempt never said how it went.
    again: Option<String>,
    /// Set by the button that buys what the shopper took in place of goods
    /// AliExpress closed its order for, once the order itself was placed.
    replacements: Option<String>,
}

/// Places the order's AliExpress items on AliExpress; the dashboard does
/// it a moment later.
#[route(POST)]
pub async fn forward(cx: &Cx, Form(form): Form<ForwardForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ALIEXPRESS_MANAGE)
        .await?;
    let order_id = order_id(cx).to_owned();
    let slug = access.tenant.slug.clone();
    if form.replacements.is_some() {
        let store = access.executor()?;
        let order = timada_orders::Command::new(store.clone(), access.tenant_id())
            .load_order(&order_id)
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        let asked = match &order {
            Some(order) => crate::aliexpress::forward::request_replacements(
                store,
                access.tenant_id(),
                order,
                &access.user_id,
            )
            .await
            .map_err(topcoat::Error::from_anyhow)?,
            None => 0,
        };
        return Ok(see_other(order_url(
            cx,
            &slug,
            &order_id,
            None,
            Some(if asked > 0 {
                "The replacements are being placed on AliExpress."
            } else {
                "No replacement is waiting to be placed on AliExpress."
            }),
        )));
    }
    let forwards = timada_aliexpress::Command::new(access.executor()?.clone(), access.tenant_id());
    match forwards
        .request_forward(&access.user_id, &order_id, form.again.is_some())
        .await
    {
        Ok(_) => Ok(see_other(order_url(
            cx,
            &slug,
            &order_id,
            None,
            Some("The order is being placed on AliExpress."),
        ))),
        Err(err) => match err.code() {
            Some(code) => Ok(see_other(order_url(cx, &slug, &order_id, Some(code), None))),
            None => Err(topcoat::Error::from_anyhow(err.into())),
        },
    }
}
