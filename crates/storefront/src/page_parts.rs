//! What a product's page and an order's page work out before they draw:
//! where the product is read, the variant its address opens on, what of an
//! order can be reviewed and tracked.

use topcoat_core::{context::Cx, error::Result};

use crate::{
    Image, OrderState, OrderStatus, ParcelAnswer, Product, Rendition, ReviewState, Variant,
    parcels, picture_url, product_href, product_href_under, query_of, review_of, shop_paths, store,
    via,
};

/// Where a product asked for is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProductPlace {
    /// Here. `path` is its default address, under its main category (the
    /// host's product route for one filed nowhere): the one search engines
    /// are told. `here` is the address it was asked at: under the category
    /// `under` of the path, when it was asked under one, else `path`.
    Here {
        path: String,
        here: String,
        under: Option<String>,
    },
    /// At another address, for good, the query string kept: one address a
    /// language, and one place for a product. It was asked at the host's
    /// route though it is filed somewhere, or by another slug of its own
    /// (the main one, where it is translated).
    Moved(String),
}

/// Where `product`, asked for by `asked_slug`, is read.
pub async fn product_place(cx: &Cx, product: &Product, asked_slug: &str) -> Result<ProductPlace> {
    let paths = shop_paths(cx).await?;
    let path = product_href(cx, paths, product);
    let under = via(cx).and_then(|via| via.category_id.clone());
    let here = match &under {
        Some(category_id) => product_href_under(cx, paths, category_id, product),
        None if product.slug != asked_slug || paths.product(product).is_some() => {
            return Ok(ProductPlace::Moved(format!("{path}{}", query_of(cx))));
        }
        None => path.clone(),
    };
    Ok(ProductPlace::Here { path, here, under })
}

/// The variant an address names (`?v=`), when the product sells it.
pub fn shown_variant<'a>(product: &'a Product, id: Option<&str>) -> Option<&'a Variant> {
    let id = id?;
    product.variants.iter().find(|variant| variant.id == id)
}

/// The variant a product's page prices and picks in its menus: the one its
/// address names, else the cheapest left to sell (the first of them, in
/// the merchant's order), so the page opens on the price its card
/// announced; the cheapest of all once nothing is left. `None` for a
/// product sold as is.
pub fn picked_variant<'a>(product: &'a Product, shown: Option<&'a Variant>) -> Option<&'a Variant> {
    let cheapest = |left_only: bool| {
        product
            .variants
            .iter()
            .filter(|variant| !left_only || !product.is_sold_out(Some(&variant.id)))
            // `min_by_key` keeps the first of equals.
            .min_by_key(|variant| variant.amount_cents)
    };
    shown.or_else(|| cheapest(true)).or_else(|| cheapest(false))
}

/// The values a product's menus were sent with in the address
/// (`option:<option id>=<value>`): what a browser without JavaScript asks
/// the page to price. Empty when the address names none.
pub fn menus_asked(cx: &Cx) -> Vec<(String, String)> {
    let query = topcoat_router::request::uri(cx).query().unwrap_or_default();
    serde_urlencoded::from_str::<Vec<(String, String)>>(query)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(field, value)| {
            field
                .strip_prefix(crate::OPTION_FIELD_PREFIX)
                .map(|option| (option.to_owned(), value))
        })
        .collect()
}

/// The product's pictures as its page shows them: the variant's own
/// first, when the page opens on one that has a picture.
pub fn gallery(product: &Product, shown: Option<&Variant>) -> Vec<Image> {
    let shown_image = shown
        .and_then(|variant| variant.image_id.as_deref())
        .and_then(|id| product.images.iter().find(|image| image.id == id));
    shown_image
        .into_iter()
        .chain(
            product
                .images
                .iter()
                .filter(|image| shown_image.is_none_or(|shown| shown.id != image.id)),
        )
        .cloned()
        .collect()
}

/// What an order's page shows under one of its products: the shopper's
/// review as it stands, or room to write one.
#[derive(Debug, Clone)]
pub struct OrderLineReview {
    pub product_id: String,
    pub name: String,
    /// The review as it stands, once written.
    pub review: Option<ReviewState>,
    /// The id and address of each of its photos, for its author to keep or
    /// drop while it waits.
    pub photos: Vec<(String, String)>,
}

/// One review per product of the order, whatever variants of it it holds;
/// none before it is paid, for a cancelled order or a shop that takes no
/// reviews.
pub async fn order_reviews(cx: &Cx, order: &OrderState) -> Result<Vec<OrderLineReview>> {
    let mut reviews: Vec<OrderLineReview> = Vec::new();
    let reviewable = matches!(order.status, OrderStatus::Paid | OrderStatus::Fulfilled);
    if !reviewable || !store(cx).takes_reviews() {
        return Ok(reviews);
    }
    for line in &order.lines {
        if reviews
            .iter()
            .any(|seen| seen.product_id == line.product_id)
        {
            continue;
        }
        let review = review_of(cx, &order.id, &line.product_id).await?;
        let photos = review
            .iter()
            .flat_map(|review| &review.photos)
            .map(|photo| {
                (
                    photo.id.clone(),
                    picture_url(cx, &photo.id, Rendition::Listing),
                )
            })
            .collect();
        reviews.push(OrderLineReview {
            product_id: line.product_id.clone(),
            name: line.name.clone(),
            review,
            photos,
        });
    }
    Ok(reviews)
}

/// Where the order's parcels are, once the shop's supplier has told:
/// nothing before the order ships.
pub async fn order_parcels(cx: &Cx, order: &OrderState) -> Result<Vec<ParcelAnswer>> {
    if order.status == OrderStatus::Fulfilled {
        parcels(cx, &order.id).await
    } else {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn variant(id: &str, amount_cents: i64) -> Variant {
        Variant {
            id: id.into(),
            selections: Vec::new(),
            sku: None,
            amount_cents,
            currency: "EUR".into(),
            image_id: None,
            gtin: None,
            mpn: None,
            compare_at_cents: None,
        }
    }

    fn product(variants: Vec<Variant>, stock: &[(&str, u32)]) -> Product {
        Product {
            id: "01COLLAR".into(),
            slug: "collar".into(),
            name: "Collar".into(),
            description: String::new(),
            amount_cents: None,
            currency: Some("EUR".into()),
            updated_at: 1,
            images: Vec::new(),
            options: Vec::new(),
            variants,
            attributes: Vec::new(),
            min_amount_cents: None,
            max_amount_cents: None,
            review_count: 0,
            rating_x100: 0,
            stock: stock
                .iter()
                .map(|(id, left)| ((*id).to_owned(), *left))
                .collect::<BTreeMap<_, _>>(),
            in_stock: true,
            delivery_days: None,
            brand: None,
            gtin: None,
            mpn: None,
            compare_at_cents: None,
            categories: Vec::new(),
        }
    }

    fn picked(product: &Product, shown: Option<&str>) -> Option<String> {
        let shown = shown_variant(product, shown);
        picked_variant(product, shown).map(|variant| variant.id.clone())
    }

    #[test]
    fn a_page_opens_on_the_cheapest_variant_left_to_sell() {
        let collar = product(
            vec![variant("A", 1500), variant("B", 990), variant("C", 990)],
            &[],
        );
        // The first of the cheapest, in the merchant's order.
        assert_eq!(picked(&collar, None).as_deref(), Some("B"));
        // The one the address names wins, dearer or not.
        assert_eq!(picked(&collar, Some("A")).as_deref(), Some("A"));
        // An id the product does not sell names nothing.
        assert_eq!(picked(&collar, Some("Z")).as_deref(), Some("B"));
    }

    #[test]
    fn a_sold_out_variant_is_passed_over_while_another_is_left() {
        let variants = vec![variant("A", 1500), variant("B", 990)];
        let collar = product(variants.clone(), &[("B", 0)]);
        assert_eq!(picked(&collar, None).as_deref(), Some("A"));
        // Named by the address, it is shown all the same.
        assert_eq!(picked(&collar, Some("B")).as_deref(), Some("B"));
        // Nothing left at all: the cheapest, to show what it cost.
        let gone = product(variants, &[("A", 0), ("B", 0)]);
        assert_eq!(picked(&gone, None).as_deref(), Some("B"));
        // Sold as is, there is nothing to pick.
        assert_eq!(picked(&product(Vec::new(), &[]), None), None);
    }
}
