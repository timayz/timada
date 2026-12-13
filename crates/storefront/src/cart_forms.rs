//! The cart's forms, apart from their pages: what a form names, what it
//! does to the browser's cart, and where the drawer opens again.

use std::collections::HashMap;

use topcoat_core::{context::Cx, error::Result};

use crate::browser::{cart_id, set_cart_id};
use crate::{
    CartView, add_to_cart, apply_discount, cart, note_added, remove_discount, remove_from_cart,
    require_product, set_cart_quantity,
};

/// The form field of an option's menu: `option:<option id>`.
pub const OPTION_FIELD_PREFIX: &str = "option:";

/// What the checkout says when an offer added at its card no longer prices
/// the item: it ended, or the cart stopped meeting it, meanwhile.
pub const OFFER_ENDED: &str = "offer_ended";

/// `from` when it is a path on this site, without its fragment; the home
/// page for anything else (`//host`, `/\\host`, a full URL), so a form cannot
/// send anyone elsewhere.
pub fn site_path(from: &str) -> &str {
    let from = from.split('#').next().unwrap_or_default();
    if from.starts_with('/') && !from.starts_with("//") && !from.starts_with("/\\") {
        from
    } else {
        "/"
    }
}

/// `from` with the drawer open: `#cart`, and the refusal to show in it as
/// `cart_error`. Anything but a path on this site (`//host`, `/\host`, a
/// full URL) is the home page; refusals it already carried are dropped.
pub fn drawer_url(from: &str, error: Option<&str>) -> String {
    let from = site_path(from);
    let (path, query) = from.split_once('?').unwrap_or((from, ""));
    let mut pairs: Vec<String> = query
        .split('&')
        .filter(|pair| {
            !pair.is_empty() && !pair.starts_with("cart_error=") && !pair.starts_with("error=")
        })
        .map(str::to_owned)
        .collect();
    if let Some(code) = error {
        // A code is snake_case: nothing to escape.
        pairs.push(format!("cart_error={code}"));
    }
    if pairs.is_empty() {
        format!("{path}#cart")
    } else {
        format!("{path}?{}#cart", pairs.join("&"))
    }
}

/// This browser's cart, unless it has none or it became an order.
pub async fn current_cart(cx: &Cx) -> Result<Option<CartView>> {
    let Some(id) = cart_id(cx) else {
        return Ok(None);
    };
    Ok(cart(cx, &id).await?.filter(|cart| cart.order_id.is_none()))
}

/// How adding to the cart ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CartAddition {
    /// In the cart. `offer_ended`: the form named an offer that does not
    /// price the item (it ended, or the cart stopped meeting it); the page
    /// the form came from says so ([`OFFER_ENDED`]).
    Added { offer_ended: bool },
    /// Refused, with the reason's code.
    Refused(Option<&'static str>),
}

/// Adds what a form names to the browser's cart: `slug`, `quantity`, and
/// one `option:<id>` per menu, which pick the variant (or `variant_id`,
/// from a form that knows it already). A form sent from elsewhere than the
/// product's page says so in `back`; with `offer` as well, an offer that no
/// longer prices the item is told. The page the shopper lands on tells the
/// shop's tag. A slug that names no product is a 404.
pub async fn add_from_form(cx: &Cx, form: &HashMap<String, String>) -> Result<CartAddition> {
    let field = |name: &str| form.get(name).map(String::as_str).unwrap_or_default();
    let product = require_product(cx, field("slug")).await?;
    let quantity = field("quantity").trim().parse::<u32>().unwrap_or(0);
    let picked: Vec<(String, String)> = form
        .iter()
        .filter_map(|(field, value)| {
            field
                .strip_prefix(OPTION_FIELD_PREFIX)
                .map(|option| (option.to_owned(), value.clone()))
        })
        .collect();
    // A product that does not vary sells itself; otherwise the menus name
    // one variant, or none the shop sells (refused by the store). With every
    // option hidden there are no menus, and they name the one on sale.
    let variant_id = if product.options.is_empty() && product.variants.is_empty() {
        None
    } else if !field("variant_id").is_empty() {
        Some(field("variant_id").to_owned())
    } else {
        Some(
            product
                .variant(&picked)
                .map(|variant| variant.id.clone())
                .unwrap_or_default(),
        )
    };
    let current = cart_id(cx);
    let outcome = add_to_cart(
        cx,
        current.as_deref(),
        &product.id,
        variant_id.as_deref(),
        quantity,
    )
    .await?;
    let cart_id = match outcome {
        Ok(cart_id) => cart_id,
        Err(err) => return Ok(CartAddition::Refused(err.code())),
    };
    if current.as_deref() != Some(cart_id.as_str()) {
        set_cart_id(cx, &cart_id)?;
    }
    let added = variant_id
        .as_deref()
        .and_then(|id| product.variants.iter().find(|variant| variant.id == id));
    note_added(cx, &product, added, quantity).await?;
    let offer = field("offer");
    let offer_ended = !field("back").is_empty()
        && !offer.is_empty()
        && !cart(cx, &cart_id).await?.is_some_and(|cart| {
            cart.lines.iter().any(|line| {
                line.offer
                    .as_ref()
                    .is_some_and(|applied| applied.offer_id == offer)
            })
        });
    Ok(CartAddition::Added { offer_ended })
}

/// A line named by a form: the product, and the variant when it has one
/// (an empty field means none).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct LineForm {
    pub product_id: String,
    #[serde(default)]
    pub variant_id: String,
    #[serde(default)]
    pub quantity: Option<u32>,
    /// `checkout` when sent from the checkout's summary, `drawer` from the
    /// cart drawer.
    #[serde(default)]
    pub back: String,
    /// The page the drawer sat on.
    #[serde(default)]
    pub from: String,
}

impl LineForm {
    pub fn variant_id(&self) -> Option<&str> {
        Some(self.variant_id.as_str()).filter(|id| !id.is_empty())
    }
}

/// A discount code put on the cart, or taken off.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct DiscountForm {
    #[serde(default)]
    pub code: String,
    /// Set by the button that takes the code off.
    #[serde(default)]
    pub remove: Option<String>,
    /// `checkout` when sent from the checkout's summary, `drawer` from the
    /// cart drawer.
    #[serde(default)]
    pub back: String,
    /// The page the drawer sat on.
    #[serde(default)]
    pub from: String,
}

/// How a change to the browser's cart ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CartChange {
    /// The browser holds no cart.
    NoCart,
    /// Done, or refused with the reason's code.
    Asked(Option<&'static str>),
}

/// Sets a line's quantity; zero takes it out.
pub async fn set_line_quantity(cx: &Cx, form: &LineForm) -> Result<CartChange> {
    let Some(cart_id) = cart_id(cx) else {
        return Ok(CartChange::NoCart);
    };
    let quantity = form.quantity.unwrap_or(0);
    let outcome =
        set_cart_quantity(cx, &cart_id, &form.product_id, form.variant_id(), quantity).await?;
    Ok(CartChange::Asked(outcome.err().and_then(|err| err.code())))
}

/// Takes a line out of the cart.
pub async fn remove_line(cx: &Cx, form: &LineForm) -> Result<CartChange> {
    let Some(cart_id) = cart_id(cx) else {
        return Ok(CartChange::NoCart);
    };
    let outcome = remove_from_cart(cx, &cart_id, &form.product_id, form.variant_id()).await?;
    Ok(CartChange::Asked(outcome.err().and_then(|err| err.code())))
}

/// Puts the form's discount code on the cart, or takes it off.
pub async fn change_discount(cx: &Cx, form: &DiscountForm) -> Result<CartChange> {
    let Some(cart_id) = cart_id(cx) else {
        return Ok(CartChange::NoCart);
    };
    let outcome = match form.remove {
        Some(_) => remove_discount(cx, &cart_id).await?,
        None => apply_discount(cx, &cart_id, &form.code).await?,
    };
    Ok(CartChange::Asked(outcome.err().and_then(|err| err.code())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_sends_nobody_off_the_site() {
        assert_eq!(site_path("/boutique?page=2#top"), "/boutique?page=2");
        assert_eq!(site_path("//elsewhere.example"), "/");
        assert_eq!(site_path("/\\elsewhere.example"), "/");
        assert_eq!(site_path("https://elsewhere.example/x"), "/");
        assert_eq!(site_path(""), "/");
    }

    #[test]
    fn the_drawer_opens_on_the_page_it_sat_on() {
        assert_eq!(drawer_url("/boutique", None), "/boutique#cart");
        assert_eq!(
            drawer_url(
                "/boutique?page=2&cart_error=old&error=older",
                Some("out_of_stock")
            ),
            "/boutique?page=2&cart_error=out_of_stock#cart"
        );
        assert_eq!(drawer_url("//elsewhere.example", None), "/#cart");
    }
}
