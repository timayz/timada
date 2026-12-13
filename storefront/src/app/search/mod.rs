//! The live search at `/search?q=`: not a page but the dropdown the masthead
//! shows as the shopper types. The products that
//! match (as `/boutique` finds them), the categories whose name matches, the
//! link to all the results, then the shop's own pages under "Autres
//! résultats". The masthead's script fetches it and drops it under the box;
//! without the script the form still sends to `/boutique`.

use timada_storefront::{
    Category, PageLink, ProductQuery, ProductSort, categories, product_image, products,
    search_categories, search_key, search_pages,
};
use topcoat::{
    Result,
    context::Cx,
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use crate::app::words::t;
use crate::app::{boutique, own_page, support_client};
use timada_storefront::price_line;

/// How many of each the dropdown shows.
const PRODUCTS: u32 = 4;
const CATEGORIES: usize = 3;
const PAGES_SHOWN: usize = 3;
/// Under this many characters the dropdown stays empty: the full-text
/// index is cut in runs of three, and a shorter query would be a pass over
/// every product at each keystroke.
pub const MIN_CHARS: usize = 3;

#[topcoat::router::query_params(error = bad_request)]
struct SearchQuery {
    q: Option<String>,
}

#[derive(serde::Serialize)]
struct AllResults<'a> {
    q: &'a str,
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let query = query_params::<SearchQuery>(cx)?;
    let q = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| q.chars().count() >= MIN_CHARS)
        .unwrap_or_default()
        .to_owned();
    // Too short a query: an empty dropdown, which the script keeps hidden.
    let found = if q.is_empty() {
        None
    } else {
        Some(
            products(
                cx,
                &ProductQuery::default()
                    .search(&q)
                    .per_page(PRODUCTS)
                    .sort(ProductSort::Newest),
            )
            .await?,
        )
    };
    let paths = timada_storefront::shop_paths(cx).await?;
    let tree = categories(cx).await?;
    // The view takes its data along, so the hits are copied out of the tree.
    let hits: Vec<Category> = search_categories(&tree, &q, CATEGORIES)
        .into_iter()
        .map(|node| node.category.clone())
        .collect();
    // A page matches on a word that starts with the query ("livrais" finds
    // "livraison"), not on any substring: "lit" would find every "politique".
    let key = search_key(&q);
    let starts_a_word = |text: &str| {
        !key.is_empty()
            && search_key(text).split(' ').any(|word| {
                word.trim_matches(|c: char| !c.is_alphanumeric())
                    .starts_with(&key)
            })
    };
    // The support page first when it matches, then the merchant's pages.
    let support = support_client::search_entry(cx);
    let mut own_pages: Vec<PageLink> = Vec::new();
    if starts_a_word(&support.title) || support.paragraphs.iter().any(|p| starts_a_word(p)) {
        own_pages.push(PageLink {
            slug: support.slug.to_owned(),
            title: support.title.into_owned(),
        });
    }
    // Only the pages the shop has an address for.
    own_pages.extend(
        search_pages(cx, &q, PAGES_SHOWN)
            .await?
            .into_iter()
            .filter(|page| own_page::url(cx, &page.slug).is_some()),
    );
    own_pages.truncate(PAGES_SHOWN);
    let nothing = found.as_ref().is_some_and(|found| found.items.is_empty())
        && hits.is_empty()
        && own_pages.is_empty();
    let all = href!(boutique::index)
        .query(AllResults { q: &q })
        .resolve(cx);
    // The support page is the shop's own; the others carry the merchant's text.
    let page_link = |slug: &str| {
        if slug == support_client::SLUG {
            href!(support_client::index).resolve(cx)
        } else {
            own_page::url(cx, slug).unwrap_or_default()
        }
    };

    Ok(view! {
        <div class="search-panel" data-search-results="" data-query=(&q)>
            if nothing {
                <p class="search-empty" data-search-empty="">(t!(listing_search_none, q: &q))</p>
            } else {
                if let Some(found) = &found && !found.items.is_empty() {
                    <ul class="search-list search-products">
                        for product in &found.items {
                            <li>
                                <a class="search-row search-product" href=(timada_storefront::product_href(cx, paths, product)) data-search-product=(&product.slug)>
                                    if let Some(image) = product.image() {
                                        product_image(image: image, attrs: attributes! { class="search-pic" })
                                    } else {
                                        <span class="search-pic search-pic-none" aria-hidden="true"></span>
                                    }
                                    <span class="search-text">
                                        <span class="search-name">(&product.name)</span>
                                        <span class="search-price" data-price="">(price_line(cx, product))</span>
                                    </span>
                                </a>
                            </li>
                        }
                    </ul>
                }
                if !hits.is_empty() {
                    <ul class="search-list search-categories">
                        for category in &hits {
                            <li>
                                <a class="search-row" href=(timada_storefront::category_href(cx, paths, category)) data-search-category=(&category.slug)>
                                    <span class="search-name">(&category.name)</span>
                                    <small class="search-kind">(t!(listing_search_category))</small>
                                </a>
                            </li>
                        }
                    </ul>
                }
                if let Some(found) = &found && !found.items.is_empty() {
                    <a class="search-all" href=(&all) data-search-all="">(t!(listing_search_all, count: found.total))</a>
                }
                if !own_pages.is_empty() {
                    <p class="search-heading">(t!(listing_search_others))</p>
                    <ul class="search-list search-pages">
                        for page in &own_pages {
                            <li>
                                <a class="search-row" href=(page_link(&page.slug)) data-search-page=(&page.slug)>
                                    <span class="search-name">(&page.title)</span>
                                    <small class="search-kind">(t!(listing_search_page))</small>
                                </a>
                            </li>
                        }
                    </ul>
                }
            }
        </div>
    })
}

/// The dropdown under the masthead's search box.
pub const SEARCH_CSS: &str = r#"
form.search { position: relative; }
.search-drop { position: absolute; left: 0; right: 0; top: 100%; z-index: 35; margin-top: .35rem; max-height: 70vh; overflow-y: auto; background: Canvas; color: CanvasText; border: 1px solid; text-align: left; }
.search-list { list-style: none; margin: 0; padding: 0; }
.search-row { display: flex; align-items: center; gap: .75rem; padding: .6rem .85rem; border-bottom: 1px solid; text-decoration: none; font-size: .9rem; }
.search-row:hover .search-name { text-decoration: underline; }
.search-pic { flex: none; width: 3.5rem; height: 3.5rem; object-fit: cover; }
.search-text { display: flex; flex-direction: column; gap: .15rem; min-width: 0; }
.search-name { font-weight: 700; }
.search-kind { margin-left: auto; flex: none; font-size: .7rem; }
.search-all { display: block; padding: .7rem; text-align: center; text-decoration: none; font-size: .8rem; font-weight: 700; }
.search-all:hover { text-decoration: underline; }
.search-heading { margin: 0; padding: .6rem .85rem .3rem; font-size: 1rem; font-weight: 700; }
.search-empty { margin: 0; padding: .8rem .85rem; }
"#;

/// Fetches `/search?q=` as the shopper types and drops it under the box:
/// debounced, the previous request abandoned, the arrows walk the results,
/// Escape and a click elsewhere close it. Static and trusted.
pub const SEARCH_SCRIPT: &str = r##"
(() => {
const form = document.querySelector("form[data-search]");
if (!form) return;
const input = form.querySelector("input[name=q]");
const drop = form.querySelector("[data-search-drop]");
if (!input || !drop) return;
const minChars = Number(form.dataset.searchMin || 3);
let timer = null;
let controller = null;
let shown = "";

const hide = () => {
  drop.hidden = true;
  input.setAttribute("aria-expanded", "false");
};
const show = () => {
  if (!drop.firstElementChild) return;
  drop.hidden = false;
  input.setAttribute("aria-expanded", "true");
};
const links = () => [...drop.querySelectorAll("a")];

const load = async (q) => {
  controller?.abort();
  controller = new AbortController();
  try {
    const response = await fetch(`${form.dataset.search}?q=${encodeURIComponent(q)}`, {
      headers: { accept: "text/html" },
      signal: controller.signal,
    });
    if (!response.ok) throw new Error(response.statusText);
    const html = await response.text();
    if (input.value.trim() !== q) return;
    drop.innerHTML = html;
    shown = q;
    show();
  } catch (error) {
    if (error.name !== "AbortError") hide();
  }
};

input.addEventListener("input", () => {
  clearTimeout(timer);
  const q = input.value.trim();
  if (q.length < minChars) {
    controller?.abort();
    drop.innerHTML = "";
    shown = "";
    hide();
    return;
  }
  timer = setTimeout(() => load(q), 150);
});
input.addEventListener("focus", () => { if (shown && shown === input.value.trim()) show(); });
input.addEventListener("search", () => { if (!input.value) { drop.innerHTML = ""; shown = ""; hide(); } });

form.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    if (drop.hidden) return;
    event.preventDefault();
    // Focus first: focusing the box shows what it has for its value.
    input.focus();
    hide();
    return;
  }
  if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
  if (drop.hidden) return;
  const items = links();
  if (!items.length) return;
  const at = items.indexOf(document.activeElement);
  event.preventDefault();
  if (event.key === "ArrowDown") {
    (at < 0 ? items[0] : items[at + 1] ?? input).focus();
  } else {
    (at < 0 ? items[items.length - 1] : items[at - 1] ?? input).focus();
  }
});
form.addEventListener("focusout", (event) => {
  if (event.relatedTarget && form.contains(event.relatedTarget)) return;
  hide();
});
document.addEventListener("click", (event) => {
  if (!form.contains(event.target)) hide();
});
})();
"##;
