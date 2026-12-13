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
