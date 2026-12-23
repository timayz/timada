use serde::Deserialize;
use timada_storefront::{ReplacementPick, ReplacementReply, answer_replacement};
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, not_found, see_other},
        route,
    },
};

use super::{order_id, replaced_url};
use timada_storefront::browser::holds_order;

#[derive(Deserialize)]
pub struct ReplacementForm {
    /// The goods the supplier no longer has.
    product: String,
    #[serde(default)]
    variant: String,
    /// The product taken in their place; empty for the money back.
    #[serde(default)]
    choice_product: String,
    #[serde(default)]
    choice_variant: String,
}

/// The shopper answers the offer made for goods of their order the supplier
/// no longer has, then back to its page: what they took is in the order, or
/// the goods are out of it, or why the answer no longer counts.
#[route(POST)]
pub async fn replacement(cx: &Cx, Form(form): Form<ReplacementForm>) -> Result<SeeOther> {
    let order_id = order_id(cx).to_owned();
    if !holds_order(cx, &order_id).await? {
        return Err(not_found().into());
    }
    let named = |id: String| Some(id).filter(|id| !id.is_empty());
    let taken = !form.choice_product.is_empty();
    let reply = ReplacementReply {
        product_id: form.product,
        variant_id: named(form.variant),
        choice: taken.then(|| ReplacementPick {
            product_id: form.choice_product,
            variant_id: named(form.choice_variant),
        }),
    };
    let outcome = answer_replacement(cx, &order_id, &reply).await?;
    let error = outcome.err().map(|refusal| refusal.code());
    Ok(see_other(replaced_url(
        cx,
        &order_id,
        taken,
        error.flatten(),
    )))
}
