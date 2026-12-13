use timada_storefront::{CartChange, LineForm, remove_line};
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

/// Takes a line out of the cart.
#[route(POST)]
pub async fn remove(cx: &Cx, Form(form): Form<LineForm>) -> Result<SeeOther> {
    Ok(see_other(match remove_line(cx, &form).await? {
        CartChange::NoCart => cart_url(cx, None),
        CartChange::Asked(error) => back_url(cx, &form.back, &form.from, error),
    }))
}
