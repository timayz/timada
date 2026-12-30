//! `/p/{slug}/retire`: where a product that is no longer on sale sends its
//! shoppers (#973). Its own page is gone (a draft, or archived); this one
//! says so and shows the nearest products still on sale, from the pages it
//! was filed on, nearest in price first. A cart line of it links here by
//! the product's id, as it no longer has a slug to go by. A cart line of a
//! product whose shelf is empty links here too, by its slug (#1134): the
//! page then says it is out of stock, and shows the products filed with it
//! that can be bought. Kept out of search engines. A product that can be
//! bought (again) sends back to its own page, and one the shop never had
//! is a 404.

use timada_storefront::{menu, nearest_on_sale, product_by_slug, related_products, shop_paths};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{not_found, redirect},
        href, page,
    },
    view::{View, view},
};

use super::slug;
use crate::app::words::t;
use crate::app::{document, product_card};

/// How many products the page shows.
pub const NEAREST: u32 = 8;

/// The page's address for the product `key` names: its slug, or its id.
pub fn retire_href(cx: &Cx, key: &str) -> String {
    href!(index, slug: key.to_owned()).resolve(cx)
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let key = slug(cx);
    let (near, sold_out) = match product_by_slug(cx, key).await? {
        // To buy (again): its own page shows it.
        Some(product) if product.in_stock => {
            let paths = shop_paths(cx).await?;
            let own = timada_storefront::filed_href(cx, paths, &product.categories, &product.slug);
            return Err(redirect(own).into());
        }
        // On sale with nothing left: the ones filed with it that have.
        Some(product) => {
            let mut near = related_products(cx, &product, NEAREST * 2).await?;
            near.retain(|product| product.in_stock);
            near.truncate(NEAREST as usize);
            (near, true)
        }
        None => match nearest_on_sale(cx, key, NEAREST).await? {
            Some(near) => (near, false),
            None => return Err(not_found().into()),
        },
    };
    let nav = menu(cx).await?;
    let (heading, text, none) = if sold_out {
        (t!(sold_out_title), t!(sold_out_text), t!(sold_out_none))
    } else {
        (t!(off_sale_title), t!(off_sale_text), t!(off_sale_none))
    };
    let title = heading.clone().resolve(cx);

    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            noindex: true,
            <div class="wrap" data-off-sale=(if sold_out { "sold_out" } else { "off_sale" })>
                <h1>(heading)</h1>
                if near.is_empty() {
                    <p data-off-sale-none="">(none)</p>
                } else {
                    <p>(text)</p>
                    <ul class="rail four" data-off-sale-nearest="">
                        for product in &near {
                            product_card(product: product)
                        }
                    </ul>
                }
                <p><a href=(href!(crate::app::boutique::index))>(t!(off_sale_all))</a></p>
            </div>
        )
    })
}
