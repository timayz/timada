use timada_storefront::{CartChange, DiscountForm, change_discount};
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{back_url, cart_url};

/// Puts a discount code on the cart, or takes it off.
#[route(POST)]
pub async fn discount(cx: &Cx, Form(form): Form<DiscountForm>) -> Result<SeeOther> {
    Ok(see_other(match change_discount(cx, &form).await? {
        CartChange::NoCart => cart_url(cx, None),
        CartChange::Asked(error) => back_url(cx, &form.back, &form.from, error),
    }))
}
