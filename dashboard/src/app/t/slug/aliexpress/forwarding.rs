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

use super::{Tab, aliexpress_tab_url};
use crate::app::t::slug::require_tenant;
use crate::app::tenants::{error_code, tenancy};

#[derive(Deserialize)]
pub struct ForwardingForm {
    auto_forward: Option<String>,
    try_to_pay: Option<String>,
    order_phone: Option<String>,
    /// Days a shopper has to answer an offer of replacements on a paid
    /// order; left out by a form that does not show it.
    replacement_days: Option<String>,
}

/// What happens to the shop's paid orders with AliExpress items: placed
/// there as they come or by hand, paid by AliExpress or by the merchant.
#[route(POST)]
pub async fn forwarding(cx: &Cx, Form(form): Form<ForwardingForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ALIEXPRESS_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let tenancy = tenancy(cx);
    let saved = match tenancy
        .set_aliexpress_forwarding(
            &access.user_id,
            &access.tenant.id,
            form.auto_forward.is_some(),
            form.try_to_pay.is_some(),
        )
        .await
    {
        Ok(()) => {
            tenancy
                .set_aliexpress_order_phone(
                    &access.user_id,
                    &access.tenant.id,
                    form.order_phone.as_deref(),
                )
                .await
        }
        Err(err) => Err(err),
    };
    let saved = match (saved, form.replacement_days.as_deref().map(str::trim)) {
        (Ok(()), Some(days)) if !days.is_empty() => {
            // Not a number reads as none: refused like one out of range.
            tenancy
                .set_aliexpress_replacement_days(
                    &access.user_id,
                    &access.tenant.id,
                    days.parse().unwrap_or(0),
                )
                .await
        }
        (saved, _) => saved,
    };
    match saved {
        Ok(()) => Ok(see_other(aliexpress_tab_url(
            cx,
            slug,
            Tab::Orders,
            None,
            Some("Orders settings saved."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(aliexpress_tab_url(
            cx,
            slug,
            Tab::Orders,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
