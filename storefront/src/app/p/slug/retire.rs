//! `/p/{slug}/retire`: where a product that is no longer on sale sends its
//! shoppers (#973). Its own page is gone (a draft, or archived); this one
//! says so and shows the nearest products still on sale, from the pages it
//! was filed on, nearest in price first. A cart line of it links here by
//! the product's id, as it no longer has a slug to go by. Kept out of
//! search engines. A product on sale again sends back to its own page, and
//! one the shop never had is a 404.

use timada_storefront::{menu, nearest_on_sale, product_by_slug, shop_paths};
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
    // On sale (again): its own page shows it.
    if let Some(product) = product_by_slug(cx, key).await? {
        let paths = shop_paths(cx).await?;
        let own = timada_storefront::filed_href(cx, paths, &product.categories, &product.slug);
        return Err(redirect(own).into());
    }
    let Some(near) = nearest_on_sale(cx, key, NEAREST).await? else {
        return Err(not_found().into());
    };
    let nav = menu(cx).await?;
    let title = t!(off_sale_title).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            noindex: true,
            <div class="wrap" data-off-sale="">
                <h1>(t!(off_sale_title))</h1>
                if near.is_empty() {
                    <p data-off-sale-none="">(t!(off_sale_none))</p>
                } else {
                    <p>(t!(off_sale_text))</p>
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
