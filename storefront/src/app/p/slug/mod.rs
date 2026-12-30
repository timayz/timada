//! A product: its pictures, its price, the options to pick, the facts about
//! it, what shoppers said, and what goes with it.

use timada_storefront::{
    ProductPageLd, ProductPlace, breadcrumb_ld, categories, gallery, menu_of, menus_asked,
    nearest_on_sale, offer_terms, picked_variant, product_by_slug, product_image, product_ld,
    product_place, product_seo, related_products, reviews_of, shown_variant, stars,
};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{not_found, redirect, redirect_permanent},
        href, module_param, page, query_params,
    },
    view::{Unescaped, View, attributes, view},
};

use crate::app::cart::add::add;
use crate::app::words::t;
use crate::app::{delivery_days, document, money, product_card, say};
use timada_storefront::OPTION_FIELD_PREFIX;
use timada_storefront::price_line;

pub mod retire;

module_param!(pub slug);

#[topcoat::router::query_params(error = bad_request)]
struct ProductPageQuery {
    /// A refusal from the cart, by code.
    error: Option<String>,
    /// The page of reviews, 1-based.
    reviews: Option<u32>,
    /// A variant's id: the page opens on it, with its price, its picture
    /// first and its values picked. The address a search engine lists that
    /// variant at.
    v: Option<String>,
}

#[derive(serde::Serialize)]
struct VariantLink<'a> {
    v: &'a str,
}

#[derive(serde::Serialize)]
struct ErrorLink<'a> {
    error: &'a str,
}

#[derive(serde::Serialize)]
struct ReviewsLink {
    reviews: u32,
}

/// How many products the "Produits similaires" row shows.
const RELATED: u32 = 4;

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let query = query_params::<ProductPageQuery>(cx)?;
    let Some(product) = product_by_slug(cx, slug(cx)).await? else {
        // No longer on sale: on to what is nearest it and still is (#973).
        // Not for good: it may be back.
        let near = nearest_on_sale(cx, slug(cx), 1).await?;
        return Err(match near {
            Some(near) if !near.is_empty() => {
                redirect(href!(retire::index, slug: slug(cx).to_owned()).resolve(cx)).into()
            }
            _ => not_found().into(),
        });
    };
    let paths = timada_storefront::shop_paths(cx).await?;
    // Its default address (`path`, the one search engines are told), and
    // the one it was asked at, under a category's path when it was.
    let (path, here, under) = match product_place(cx, &product, slug(cx)).await? {
        ProductPlace::Here { path, here, under } => (path, here, under),
        ProductPlace::Moved(to) => return Err(redirect_permanent(to).into()),
    };
    // Without JavaScript the menus are sent here to be priced: on to the
    // address of the variant they name, or back with the refusal the cart
    // would give for a combination the shop does not sell.
    let asked = menus_asked(cx);
    if !asked.is_empty() {
        let to = match product.variant(&asked) {
            Some(variant) => timada_storefront::with_query(&here, &VariantLink { v: &variant.id }),
            None => timada_storefront::with_query(
                &here,
                &ErrorLink {
                    error: "variant_not_found",
                },
            ),
        };
        return Err(redirect(to).into());
    }
    let seo = product_seo(cx, &product).await?;
    let reviews = reviews_of(cx, &product, query.reviews.unwrap_or(1)).await?;
    let reviews_link = {
        let here = here.clone();
        move |page: u32| {
            format!(
                "{}#reviews",
                timada_storefront::with_query(&here, &ReviewsLink { reviews: page })
            )
        }
    };
    let tree = categories(cx).await?;
    let nav = menu_of(&tree);
    let related = related_products(cx, &product, RELATED).await?;
    // The breadcrumb follows the address: the category it was asked
    // under, else its main one, with the categories above it.
    let crumbs = match under.as_deref().or_else(|| paths.main(&product.categories)) {
        Some(category_id) => timada_storefront::trail(&tree, category_id),
        None => Vec::new(),
    };
    let sold_out = !product.in_stock;
    let currency = product.currency.clone().unwrap_or_else(|| "EUR".to_owned());
    // The average as it is written, to one decimal.
    let average = product
        .rating()
        .and_then(|rating| format!("{rating:.1}").parse::<f64>().ok());
    // The first paragraph introduces the product beside its price; the
    // rest, when there is more, folds under "Description".
    let (intro, more): (String, String) = match product.description.split_once("\n\n") {
        Some((intro, more)) => (intro.trim().to_owned(), more.trim().to_owned()),
        None => (product.description.trim().to_owned(), String::new()),
    };
    // The variant the address names, when the product sells it, and its
    // picture leading the gallery. The view keeps what it shows, so these
    // are copies.
    let shown = shown_variant(&product, query.v.as_deref()).cloned();
    let gallery = gallery(&product, shown.as_ref());
    // The variant the page prices and its menus pick: that one, else the
    // cheapest left to sell. The page's script prices the others as the
    // menus change, from what `picks` says of each.
    let picked = picked_variant(&product, shown.as_ref()).cloned();
    let picked_sold_out = picked
        .as_ref()
        .is_some_and(|variant| product.is_sold_out(Some(&variant.id)));
    // How many are left, once few are: of the variant picked, or of a
    // product sold as is.
    let few_left = product
        .left(picked.as_ref().map(|variant| variant.id.as_str()))
        .filter(|left| (1..=5).contains(left));
    // Each variant's own address, in the variants' order. The page's
    // script writes them in the address bar: no link of a page, so turned
    // to the visitor's language here.
    let speaking = timada_storefront::speaking(cx).await;
    let variant_paths: Vec<String> = product
        .variants
        .iter()
        .map(|variant| {
            speaking.path(&timada_storefront::with_query(
                &here,
                &VariantLink { v: &variant.id },
            ))
        })
        .collect();
    // And the one search engines list it at, under the default address.
    let variant_listings: Vec<String> = product
        .variants
        .iter()
        .map(|variant| timada_storefront::with_query(&path, &VariantLink { v: &variant.id }))
        .collect();

    // For search engines: one address for the product whatever category
    // it was reached from and whatever variant or page of reviews is open,
    // and what this page shows as data.
    let there = timada_storefront::product_elsewhere(cx, &product).await?;
    let elsewhere = speaking.elsewhere(&path, |language| {
        timada_storefront::there(&there, language, &path)
    });
    let canonical = speaking.absolute(cx, &path);
    let home = speaking.absolute(cx, &href!(crate::app::index).resolve(cx));
    let trail: Vec<(String, String)> = crumbs
        .iter()
        .map(|crumb| {
            let path = timada_storefront::category_href(cx, paths, crumb);
            (crumb.name.clone(), speaking.absolute(cx, &path))
        })
        .collect();
    // What the shop says of delivery and returns, on every offer.
    let terms = offer_terms(cx).await?;
    let home_name = t!(shell_home).resolve(cx);
    let structured = [
        product_ld(
            &product,
            &ProductPageLd {
                url: &canonical,
                description: &seo.description,
                reviews: &reviews.items,
                terms: &terms,
            },
            |variant| {
                let position = product.variants.iter().position(|v| v.id == variant.id);
                speaking.absolute(cx, position.map_or(path.as_str(), |n| &variant_listings[n]))
            },
        ),
        breadcrumb_ld(
            [(home_name.as_ref(), home.as_str())]
                .into_iter()
                .chain(
                    trail
                        .iter()
                        .map(|(name, url)| (name.as_str(), url.as_str())),
                )
                .chain([(product.name.as_str(), canonical.as_str())]),
        ),
    ];
    // A shared link shows the variant opened, else the product's first
    // picture and lowest price.
    let card_image = gallery.first().map(|image| image.url.clone());
    let card_price = match &shown {
        Some(variant) => Some((variant.amount_cents, variant.currency.clone())),
        None => product
            .min_amount_cents
            .map(|cents| (cents, currency.clone())),
    };

    let events = timada_storefront::product_events(cx, &product, shown.as_ref()).await?;
    let picks = picks(cx, &product, &variant_paths);

    Ok(view! {
        document(
            title: &seo.title,
            events: Some(&events),
            description: Some(seo.description.as_str()).filter(|text| !text.is_empty()),
            canonical: Some(path.as_str()),
            elsewhere: &elsewhere,
            image: card_image.as_deref(),
            price: card_price.as_ref().map(|(cents, currency)| (*cents, currency.as_str())),
            structured: &structured,
            nav: &nav,
            <div class="wrap">
                <nav class="crumbs" aria-label=(t!(shell_crumbs)) data-crumbs="">
                    <a href=(href!(crate::app::index))>(t!(shell_home))</a>
                    for crumb in &crumbs {
                        " / "
                        <a href=(timada_storefront::category_href(cx, paths, crumb))>(&crumb.name)</a>
                    }
                    " / " (&product.name)
                </nav>
                <div class="product">
                    <div>
                        if !product.images.is_empty() {
                            // Plain HTML: one picture spans the gallery, the page
                            // rendition with the small one for phones, and the tiles
                            // under it are the labels of radio buttons, so the
                            // stylesheet alone shows the one picked. A lone picture
                            // has no tile.
                            <div class="gallery" data-gallery="">
                                for (position, image) in gallery.iter().enumerate() {
                                    if gallery.len() > 1 {
                                        <input type="radio" name="picture" id=(format!("picture-{position}")) class="unseen" checked=(position == 0) aria-label=(t!(product_picture, n: position + 1, count: gallery.len()))>
                                    }
                                    product_image(image: image, large: true, attrs: attributes! { class="photo shown" })
                                    if gallery.len() > 1 {
                                        <label for=(format!("picture-{position}")) data-picture=(&image.id)>
                                            <img src=(&image.thumb_url) width=(image.thumb_width) height=(image.thumb_height) loading="lazy" decoding="async" alt="" class="photo">
                                        </label>
                                    }
                                }
                            </div>
                        }
                    </div>
                    <div class="buy">
                        if let Some(brand) = &product.brand {
                            <span class="eyebrow" data-brand="">(brand)</span>
                        }
                        <h1 data-product=(&product.slug)>(&product.name)</h1>
                        // Said again to a screen reader when a menu changes it.
                        <p class="price" aria-live=((!product.options.is_empty()).then_some("polite"))>
                            if let Some(variant) = &picked {
                                if let Some(was) = variant.compare_at_cents {
                                    <s class="was" data-compare-at=""><span class="unseen">(t!(price_former)) " "</span>(money(was, &variant.currency))</s>
                                }
                                <span data-price="" data-shown-variant=(&variant.id)>(money(variant.amount_cents, &variant.currency))</span>
                            } else {
                                if let (Some(was), Some(currency)) = (product.compare_at_cents, product.currency.as_deref()) {
                                    <s class="was" data-compare-at=""><span class="unseen">(t!(price_former)) " "</span>(money(was, currency))</s>
                                }
                                <span data-price="">(price_line(cx, &product))</span>
                            }
                        </p>
                        if let (Some(rating), Some(average), Some(whole)) = (product.rating(), average, product.rating_stars()) {
                            <p class="rating" data-product-rating=(format!("{rating:.1}"))>
                                <a href="#reviews">
                                    <span class="stars" aria-hidden="true">(stars(whole))</span>
                                    " " (t!(product_rating, rating: average, count: product.review_count))
                                </a>
                            </p>
                        }
                        if !intro.is_empty() {
                            <p class="description" data-description="">(&intro)</p>
                        }

                        if let Some(code) = query.error.as_deref() {
                            <p class="notice" role="alert">(say(code))</p>
                        }
                        if product.is_unpriced() {
                            <p class="stock" data-stock="not-sold">(t!(product_not_sold_here))</p>
                        } else if sold_out || picked_sold_out {
                            <p class="stock" data-stock="sold-out">(t!(product_sold_out))</p>
                        } else if let Some(left) = few_left {
                            <p class="stock" data-stock=(left)>(t!(product_few_left, left))</p>
                        }
                        // Plain HTML: the menus pick the variant on the server, so a
                        // shopper with no JavaScript buys the same way, and asks
                        // for the price of what the menus say with a button of
                        // their own. With it, the script below prices the pick as
                        // the menus change.
                        <form class="picker" method="post" action=(href!(add))>
                            <input type="hidden" name="slug" value=(&product.slug)>
                            for option in &product.options {
                                <p>
                                    <label for=(format!("option-{}", option.id))>(option.display_name())</label>
                                    <select id=(format!("option-{}", option.id)) name=(format!("{OPTION_FIELD_PREFIX}{}", option.id)) data-option=(&option.name) data-option-id=(&option.id)>
                                        for value in &option.values {
                                            <option value=(value) selected=(picked.as_ref().is_some_and(|variant| variant.value_of(&option.id) == Some(value.as_str())))>(option.display_value(value))</option>
                                        }
                                    </select>
                                </p>
                            }
                            <p>
                                <label for="quantity">(t!(product_quantity))</label>
                                <input id="quantity" name="quantity" type="number" min="1" max="99" value="1" aria-label=(t!(product_quantity.label, name: &product.name))>
                            </p>
                            <button class="btn" disabled=(sold_out || product.is_unpriced()) data-add="">(t!(card_add_to_cart))</button>
                            if !product.options.is_empty() {
                                <noscript>
                                    <button class="btn" formmethod="get" formaction=(&here) data-see-price="">(t!(product_see_price))</button>
                                </noscript>
                            }
                        </form>
                        if !product.options.is_empty() {
                            <script type="application/json" data-variants="">(Unescaped::new_unchecked(picks))</script>
                            <script>(Unescaped::new_unchecked(PICKER_SCRIPT))</script>
                        }
                        <ul class="reassure-list" data-reassure="">
                            if let Some(days) = product.delivery_days {
                                <li data-delivery-days=(delivery_days(days))>(t!(product_delivery_within, days: delivery_days(days).resolve(cx)))</li>
                            } else {
                                <li>(t!(product_delivery))</li>
                            }
                            <li>(t!(product_money_back))</li>
                            <li>(t!(product_service))</li>
                        </ul>
                        if !more.is_empty() {
                            <details open="">
                                <summary>(t!(product_description))</summary>
                                <p class="description">(&more)</p>
                            </details>
                        }
                        if !product.attributes.is_empty() {
                            <details>
                                <summary>(t!(product_facts))</summary>
                                <table class="attributes" data-attributes="">
                                    <tbody>
                                        for attribute in &product.attributes {
                                            <tr data-attribute=(&attribute.name)>
                                                <th scope="row">(&attribute.name)</th>
                                                <td>(&attribute.value)</td>
                                            </tr>
                                        }
                                    </tbody>
                                </table>
                            </details>
                        }
                    </div>
                </div>
                <section class="reviews" id="reviews" data-reviews=(reviews.total)>
                    <h2>(t!(product_reviews))</h2>
                    if reviews.items.is_empty() {
                        <p>(t!(product_reviews_none))</p>
                    }
                    <ul>
                        for review in &reviews.items {
                            <li data-review=(&review.id)>
                                <p>
                                    <span class="stars" aria-label=(t!(rating_of_five, rating: review.rating))>(review.stars())</span>
                                    if let Some(title) = &review.title {
                                        " " <strong>(title)</strong>
                                    }
                                </p>
                                <p>(&review.body)</p>
                                if !review.photos.is_empty() {
                                    <p>
                                        for photo in &review.photos {
                                            <a href=(&photo.url)><img src=(&photo.thumb_url) width=(photo.thumb_width) height=(photo.thumb_height) loading="lazy" alt=(t!(product_review_photo)) data-review-photo=(&photo.id)></a>
                                        }
                                    </p>
                                }
                                <p>
                                    <small>
                                        (&review.author_name) " · " (t!(review_verified))
                                        if let Some(label) = &review.variant_label { " · " (label) }
                                    </small>
                                </p>
                                if let Some(reply) = &review.reply {
                                    <blockquote class="review-reply" data-review-reply="">
                                        <p><strong>(t!(product_review_reply))</strong></p>
                                        <p>(reply)</p>
                                    </blockquote>
                                }
                            </li>
                        }
                    </ul>
                    if reviews.pages() > 1 {
                        <nav class="pages" aria-label=(t!(product_reviews.pages))>
                            if reviews.page > 1 { <a href=(reviews_link(reviews.page - 1))>(t!(product_reviews_newer))</a> }
                            <span>(t!(product_reviews_page, page: reviews.page, pages: reviews.pages()))</span>
                            if reviews.page < reviews.pages() { <a href=(reviews_link(reviews.page + 1))>(t!(product_reviews_older))</a> }
                        </nav>
                    }
                </section>
                if !related.is_empty() {
                    <section class="related" data-section="similaires">
                        <h2>(t!(product_related))</h2>
                        <ul class="rail four">
                            for product in &related {
                                product_card(product: product)
                            }
                        </ul>
                    </section>
                }
            </div>
        )
    })
}

/// What the page's script needs to price a pick: each variant on sale with
/// the values that name it, its price as the page writes it, what is left
/// of it and its own address, and the words it may have to say. JSON, safe
/// inside a `<script>`.
fn picks(cx: &Cx, product: &timada_storefront::Product, paths: &[String]) -> String {
    let variants: Vec<serde_json::Value> = product
        .variants
        .iter()
        .zip(paths)
        .map(|(variant, path)| {
            let left = product.left(Some(&variant.id));
            let values: serde_json::Map<String, serde_json::Value> = variant
                .selections
                .iter()
                .map(|pick| (pick.option_id.clone(), pick.value.clone().into()))
                .collect();
            serde_json::json!({
                "id": variant.id,
                "values": values,
                "price": money(variant.amount_cents, &variant.currency).resolve(cx),
                "was": variant
                    .compare_at_cents
                    .map(|was| money(was, &variant.currency).resolve(cx)),
                "left": left,
                "few": left
                    .filter(|left| (1..=5).contains(left))
                    .map(|left| t!(product_few_left, left).resolve(cx)),
                "picture": variant.image_id,
                "path": path,
            })
        })
        .collect();
    timada_storefront::json_ld(&serde_json::json!({
        "former": t!(price_former).resolve(cx),
        "sold_out": t!(product_sold_out).resolve(cx),
        "not_sold": t!(error_variant_not_found).resolve(cx),
        "variants": variants,
    }))
}

/// Prices the pick as the menus change, in place: the price and the one it
/// is down from, what is left, the button, the variant's picture and the
/// address, which becomes the variant's own. Run once as the page opens
/// too, since a browser coming back to it restores the menus it left.
const PICKER_SCRIPT: &str = r##"
(() => {
const data = document.querySelector("script[data-variants]");
const form = document.querySelector("form.picker");
if (!data || !form) return;
const said = JSON.parse(data.textContent);
const menus = [...form.querySelectorAll("select[data-option-id]")];
const price = document.querySelector(".buy .price");
const amount = price.querySelector("[data-price]");
const button = form.querySelector("button[data-add]");
const nothingLeft = button.disabled;

function show(changed) {
  const variant = said.variants.find((variant) =>
    menus.every((menu) => variant.values[menu.dataset.optionId] === menu.value));
  const gone = !variant || variant.left === 0;
  const words = !variant ? said.not_sold : gone || nothingLeft ? said.sold_out : variant.few;
  let note = document.querySelector(".buy p.stock");
  if (words) {
    if (!note) {
      note = document.createElement("p");
      note.className = "stock";
      form.before(note);
    }
    note.dataset.stock = gone || nothingLeft ? "sold-out" : String(variant.left);
    note.textContent = words;
  } else {
    note?.remove();
  }
  button.disabled = nothingLeft || gone;
  if (!variant) return;
  amount.textContent = variant.price;
  amount.dataset.shownVariant = variant.id;
  let was = price.querySelector("[data-compare-at]");
  if (variant.was) {
    if (!was) {
      was = document.createElement("s");
      was.className = "was";
      was.dataset.compareAt = "";
      amount.before(was);
    }
    const former = document.createElement("span");
    former.className = "unseen";
    former.textContent = said.former + " ";
    was.replaceChildren(former, variant.was);
  } else {
    was?.remove();
  }
  if (!changed) return;
  const picture = variant.picture &&
    document.querySelector(`.gallery label[data-picture="${CSS.escape(variant.picture)}"]`);
  if (picture?.control) picture.control.checked = true;
  history.replaceState(history.state, "", variant.path);
}

for (const menu of menus) menu.addEventListener("change", () => show(true));
show(false);
window.addEventListener("pageshow", (event) => { if (event.persisted) show(false); });
})();
"##;
