use timada_storefront::{CartChange, LineForm, set_line_quantity};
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

/// Sets a line's quantity; zero takes it out.
#[route(POST)]
pub async fn quantity(cx: &Cx, Form(form): Form<LineForm>) -> Result<SeeOther> {
    Ok(see_other(match set_line_quantity(cx, &form).await? {
        CartChange::NoCart => cart_url(cx, None),
        CartChange::Asked(error) => back_url(cx, &form.back, &form.from, error),
    }))
}
