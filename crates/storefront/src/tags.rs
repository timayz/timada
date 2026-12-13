//! The shop's Google tag and Meta pixel on the pages: whether this visitor
//! gets them, and the events the pages send through them.
//!
//! Both are the merchant's, set up in the back office; a page writes the
//! tag in its `<head>` unless the visitor's answer to the cookie banner
//! holds it back in the shop's consent mode
//! ([`StoreConfig::consent_mode`](crate::StoreConfig::consent_mode)), and
//! the pixel for a visitor who allowed advertising. Three events go through
//! both: an item added to the cart (noted by the form's handler in a
//! cookie, sent by the next page), the checkout opened, and a sale, once
//! per order, from the order's page right after the payment. The pixel
//! also hears of every page, and of the product a page shows.
//!
//! [`page_tags`] gives a page all of it, ready to write.

use serde_json::Value;
use topcoat_core::{context::Cx, error::Result};

use crate::browser::{consent, remember_added, take_added, take_purchase};
use crate::{
    Added, CartView, GoogleTagSettings, OrderState, Product, TagHead, TagItem, Variant,
    add_to_cart_events, begin_checkout_events, consent_script, google_tag, google_tag_head,
    initiate_checkout_event, meta_pixel, meta_pixel_head, meta_profit_as_value, page_view_event,
    pixel_add_to_cart_event, pixel_event_id, pixel_in_use, pixel_purchase_event, purchase_events,
    store, tag_events_json, view_content_event,
};

/// The shop's tag when this visitor's pages carry it: the shop set one up
/// and the answer to the cookie banner lets it load.
pub async fn tag_in_use(cx: &Cx) -> Result<Option<GoogleTagSettings>> {
    if !store(cx).consent_mode().loads(consent(cx)) {
        return Ok(None);
    }
    google_tag(cx).await
}

/// What a page tells of itself: the Google tag's events, and the pixel's.
#[derive(Debug, Clone, Default)]
pub struct Told {
    pub tag: Vec<Value>,
    pub pixel: Vec<Value>,
}

/// A product (one `variant` of it) as an event lists it, with the
/// currency of its price.
fn item_of(product: &Product, variant: Option<&Variant>, quantity: u32) -> (TagItem, String) {
    let (cents, currency) = match variant {
        Some(variant) => (variant.amount_cents, variant.currency.clone()),
        None => (
            product
                .amount_cents
                .or(product.min_amount_cents)
                .unwrap_or_default(),
            product.currency.clone().unwrap_or_default(),
        ),
    };
    let item = TagItem {
        id: variant.map_or_else(|| product.id.clone(), |variant| variant.id.clone()),
        name: product.name.clone(),
        variant: variant.map(|variant| {
            variant
                .selections
                .iter()
                .map(|selection| selection.value.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        }),
        unit_cents: cents.max(0) as u64,
        quantity,
    };
    (item, currency)
}

/// Notes that `quantity` of a product (one `variant` of it) went into the
/// cart, on a page that carries the tag or the pixel: the page the shopper
/// lands on next sends it.
pub async fn note_added(
    cx: &Cx,
    product: &Product,
    variant: Option<&Variant>,
    quantity: u32,
) -> Result<()> {
    if tag_in_use(cx).await?.is_none() && pixel_in_use(cx).await?.is_none() {
        return Ok(());
    }
    let (item, currency) = item_of(product, variant, quantity);
    remember_added(
        cx,
        Added {
            currency,
            items: vec![item],
        },
    )
}

/// What a product's page tells the pixel: the product shown, or the
/// variant the page opened on. Nothing on a page without the pixel.
pub async fn product_events(cx: &Cx, product: &Product, shown: Option<&Variant>) -> Result<Told> {
    let mut told = Told::default();
    if pixel_in_use(cx).await?.is_some() {
        let (item, currency) = item_of(product, shown, 1);
        told.pixel
            .push(view_content_event(&currency, &item, &pixel_event_id()));
    }
    Ok(told)
}

/// The events of the checkout opening on this cart; nothing on a page
/// without the tag or the pixel.
pub async fn checkout_events(cx: &Cx, cart: &CartView) -> Result<Told> {
    let tag = tag_in_use(cx).await?;
    let pixel = pixel_in_use(cx).await?;
    let mut told = Told::default();
    if tag.is_none() && pixel.is_none() {
        return Ok(told);
    }
    let items: Vec<TagItem> = cart
        .lines
        .iter()
        .map(|line| TagItem {
            id: line
                .variant_id
                .clone()
                .unwrap_or_else(|| line.product_id.clone()),
            name: line.name.clone(),
            variant: line.variant_label.clone(),
            unit_cents: line.unit_amount_cents.unwrap_or_default(),
            quantity: line.quantity,
        })
        .collect();
    let currency = cart.currency.as_deref().unwrap_or_default();
    if let Some(tag) = &tag {
        told.tag = begin_checkout_events(tag, currency, cart.total_cents, &items);
    }
    if pixel.is_some() {
        told.pixel.push(initiate_checkout_event(
            currency,
            cart.total_cents,
            &items,
            &pixel_event_id(),
        ));
    }
    Ok(told)
}

/// The sale, when this is the first look at the order's page since its
/// payment: once per order, whether or not the page carries the tag or the
/// pixel (a visitor who refused is not counted later either).
pub async fn sale_events(cx: &Cx, order: &OrderState) -> Result<Told> {
    let mut told = Told::default();
    if !take_purchase(cx, &order.id) {
        return Ok(told);
    }
    if let Some(tag) = tag_in_use(cx).await? {
        told.tag = purchase_events(&tag, order, consent(cx));
    }
    if pixel_in_use(cx).await?.is_some() {
        told.pixel
            .push(pixel_purchase_event(order, meta_profit_as_value(cx).await?));
    }
    Ok(told)
}

/// What a page writes for the shop's tags, each ready to go in a `<script>`
/// as it is.
#[derive(Debug, Clone, Default)]
pub struct PageTags {
    /// Before any tag in the `<head>`: Google's start from what the
    /// visitor allowed.
    pub consent_script: String,
    /// The Google tag, when this visitor's pages carry it.
    pub tag_head: Option<TagHead>,
    /// The Meta pixel's script, for a visitor who allowed advertising.
    pub pixel_head: Option<String>,
    /// What the page tells the tag, as JSON; written only with
    /// [`tag_head`](Self::tag_head).
    pub tag_events: String,
    /// What the page tells the pixel, as JSON, and the item just added to
    /// the cart apart, for a script to send it alone from a page it
    /// fetched; written only with [`pixel_head`](Self::pixel_head).
    pub pixel_events: String,
    pub pixel_added: String,
}

/// The shop's tags for this page and what it tells them: `events` is what
/// the page shows (a product, the checkout opened, a sale). The note of an
/// item added to the cart is taken either way: a page without the tag
/// tells nobody, now or later.
pub async fn page_tags(cx: &Cx, events: Option<&Told>) -> Result<PageTags> {
    let mode = store(cx).consent_mode();
    let consent = consent(cx);
    let tag = google_tag(cx).await?;
    let tag_head = tag
        .as_ref()
        .and_then(|tag| google_tag_head(tag, mode, consent));
    let added = take_added(cx);
    let mut told = Vec::new();
    if let (Some(tag), Some(_)) = (&tag, &tag_head) {
        if let Some(added) = &added {
            told.extend(add_to_cart_events(tag, &added.currency, &added.items));
        }
        if let Some(events) = events {
            told.extend_from_slice(&events.tag);
        }
    }
    // Every page tells the pixel it was seen, then what it shows.
    let pixel = meta_pixel(cx).await?;
    let pixel_head = pixel
        .as_deref()
        .and_then(|pixel_id| meta_pixel_head(pixel_id, consent));
    let mut pixel_told = Vec::new();
    let mut pixel_added = Vec::new();
    if pixel_head.is_some() {
        pixel_told.push(page_view_event(&pixel_event_id()));
        if let Some(events) = events {
            pixel_told.extend_from_slice(&events.pixel);
        }
        if let Some(added) = &added {
            pixel_added.push(pixel_add_to_cart_event(
                &added.currency,
                &added.items,
                &pixel_event_id(),
            ));
        }
    }
    Ok(PageTags {
        consent_script: consent_script(mode, consent),
        tag_head,
        pixel_head,
        tag_events: tag_events_json(&told),
        pixel_events: tag_events_json(&pixel_told),
        pixel_added: tag_events_json(&pixel_added),
    })
}
