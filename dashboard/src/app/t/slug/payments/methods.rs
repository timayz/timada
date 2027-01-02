use std::sync::Arc;

use timada_tenancy::PERMISSION_PAYMENTS_MANAGE;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        error::{SeeOther, see_other},
        route,
    },
};

use super::payments_url;
use crate::app::t::slug::require_tenant;
use crate::payments::Payments;

/// Reads from Stripe which payment methods the shop's account has turned
/// on, and keeps what it found (#1113): the page then says, country by
/// country, which method shoppers there expect is missing, and the path
/// for opening a country reads the same. Stripe not answering, or a
/// restricted key that may not read the payment method configurations,
/// leaves what was read before as it is and says so.
#[route(POST)]
pub async fn methods(cx: &Cx) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PAYMENTS_MANAGE)
        .await?;
    let slug = access.tenant.slug.as_str();
    let read = context::<Arc<Payments>>(cx)
        .read_offer(
            access.executor()?,
            &access.tenant,
            &access.user_id,
            crate::auth::now(),
        )
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    Ok(see_other(match read {
        Some(_) => payments_url(
            cx,
            slug,
            None,
            Some("Read from Stripe: the payment methods the account has turned on."),
        ),
        None => payments_url(cx, slug, Some("stripe_methods_unread"), None),
    }))
}
