//! Where the shop's categories and products are read: a category at the
//! root, by its path in the tree (`/jeux-pour-chat/souris`), a product
//! under the path of a category it is filed under
//! (`/jeux-pour-chat/souris/souris-en-peluche`).
//!
//! The router knows neither: a path of any depth has no route. The host
//! keeps a route for a category and one for a product by slug, says where
//! they are ([`ShopRoutes`], in the router's context), and [`Addresses`]
//! hands them a path no fixed route answered, once [`resolve_path`] says
//! what it names. Asked for directly, the two routes move to the path, for
//! good; a product filed under no category has none and keeps its route.
//! A product no longer on sale is handed to the product's route all the
//! same, which sends to the nearest ones that still are.
//!
//! A listing links a product under the category whose page it is
//! ([`product_href_under`]); everything else links it under its main one
//! ([`product_href`]), which is also the address search engines are told.
//!
//! Two more layers answer an address nothing else does: [`MovedAddress`],
//! for one that moved, and [`UnavailablePage`], for a page that failed
//! because the dashboard is away.

use topcoat_core::{
    context::{Cx, context, try_context},
    error::Result,
};
use topcoat_core_macro::memoize;
use topcoat_router::{
    Body, HeaderValue, Layer, LayerFuture, Method, Next, Path, StatusCode,
    error::{NotFoundError, redirect, redirect_permanent, rewrite},
    header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, RETRY_AFTER},
    request::{headers, method, original_uri, uri},
};

use crate::{
    Addressed, Category, CategoryNode, MovedProduct, Paths, Product, is_store_unavailable,
    languages, moved_article, moved_category, moved_page, moved_product, paths_in, product_by_slug,
    product_slugs, redirect_for, resolve_path, speaking,
};

/// Where the host routes the pages the library sends a visitor to. The
/// host puts it in the router's context (`.with(routes)`).
#[derive(Clone, Copy)]
pub struct ShopRoutes {
    /// A category's page, by its slug.
    pub category: fn(&Cx, &str) -> String,
    /// A product's page, by its slug.
    pub product: fn(&Cx, &str) -> String,
    /// An article of the blog, by its slug.
    pub article: fn(&Cx, &str) -> String,
    /// One of the shop's own pages, by the slug of its text: nothing for a
    /// page the host does not serve.
    pub page: fn(&Cx, &str) -> Option<String>,
    /// The page that says the dashboard is away, which
    /// [`UnavailablePage`] answers with.
    pub unavailable: &'static str,
}

fn routes(cx: &Cx) -> &ShopRoutes {
    context::<ShopRoutes>(cx)
}

/// The paths of the shop's categories, in the language of the request,
/// read once per request.
#[memoize(as_ref)]
pub async fn shop_paths(cx: &Cx) -> Result<Paths> {
    crate::paths(cx).await
}

/// Where a category's page is: its path, or its own route for one the
/// tree does not hold.
pub fn category_href(cx: &Cx, paths: &Paths, category: &Category) -> String {
    match paths.category(&category.id) {
        Some(path) => path.to_owned(),
        None => (routes(cx).category)(cx, &category.slug),
    }
}

/// A product's default address: under its main category, or at its own
/// route when it is filed under none.
pub fn product_href(cx: &Cx, paths: &Paths, product: &Product) -> String {
    filed_href(cx, paths, &product.categories, &product.slug)
}

/// [`product_href`] for what only knows the product's slug and the
/// categories it is filed under: a line of the cart.
pub fn filed_href(cx: &Cx, paths: &Paths, categories: &[String], slug: &str) -> String {
    match paths.filed(categories, slug) {
        Some(path) => path,
        None => (routes(cx).product)(cx, slug),
    }
}

/// A product's address under the category `category_id`, whose page lists
/// it: its own when the product is filed under it, the default one when it
/// is only filed under a category below.
pub fn product_href_under(cx: &Cx, paths: &Paths, category_id: &str, product: &Product) -> String {
    if product.categories.iter().any(|id| id == category_id)
        && let Some(path) = paths.under(category_id, &product.slug)
    {
        return path;
    }
    product_href(cx, paths, product)
}

/// `path` with `query` written after it; nothing more when the query says
/// nothing.
pub fn with_query(path: &str, query: &impl serde::Serialize) -> String {
    match serde_urlencoded::to_string(query) {
        Ok(query) if !query.is_empty() => format!("{path}?{query}"),
        _ => path.to_owned(),
    }
}

/// The category `category_id` and the ones above it, top-level first: the
/// breadcrumb of what is read under it.
pub fn trail(tree: &[CategoryNode], category_id: &str) -> Vec<Category> {
    fn walk(nodes: &[CategoryNode], id: &str, above: &mut Vec<Category>) -> bool {
        for node in nodes {
            above.push(node.category.clone());
            if node.category.id == id || walk(&node.children, id, above) {
                return true;
            }
            above.pop();
        }
        false
    }
    let mut above = Vec::new();
    walk(tree, category_id, &mut above);
    above
}

/// What [`Addresses`] hands a page it reached by a path: the category the
/// product is read under. A request without one asked for the page's own
/// route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Via {
    /// The category of the path a product was asked under; `None` for a
    /// category's page.
    pub category_id: Option<String>,
}

/// The path the page of this request was reached by, if it was.
pub fn via(cx: &Cx) -> Option<&Via> {
    try_context::<Via>(cx)
}

/// The request's query string, with its `?`, or nothing.
pub fn query_of(cx: &Cx) -> String {
    uri(cx)
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default()
}

/// Wraps every request; register it on the router with no path, inside
/// the layer that answers a moved address.
pub struct Addresses;

impl Layer for Addresses {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            let result = next.run(cx, body).await;
            let missing = matches!(&result, Err(err) if err.is::<NotFoundError>());
            // Only an address nothing answered, and once: a page reached
            // by its path that then finds nothing is a 404.
            if !missing || via(cx).is_some() || !matches!(*method(cx), Method::GET | Method::HEAD) {
                return result;
            }
            let named = async {
                let paths = shop_paths(cx).await?;
                resolve_path(cx, paths, uri(cx).path()).await
            };
            let query = query_of(cx);
            match named.await {
                Ok(Some(Addressed::Category(slug))) => {
                    let page = (routes(cx).category)(cx, &slug);
                    Err(rewrite(format!("{page}{query}"), Body::empty())
                        .with(Via { category_id: None })
                        .into())
                }
                Ok(Some(Addressed::Product { slug, category_id })) => {
                    let page = (routes(cx).product)(cx, &slug);
                    Err(rewrite(format!("{page}{query}"), Body::empty())
                        .with(Via {
                            category_id: Some(category_id),
                        })
                        .into())
                }
                Ok(Some(Addressed::Moved(path))) => {
                    Err(redirect_permanent(format!("{path}{query}")).into())
                }
                Ok(Some(Addressed::Unfiled(slug))) => {
                    let page = (routes(cx).product)(cx, &slug);
                    Err(redirect_permanent(format!("{page}{query}")).into())
                }
                // The product's page answers for it, as it does at its own
                // route: on to the nearest products still on sale, and not
                // for good, as it may be back.
                Ok(Some(Addressed::OffSale(slug))) => {
                    let page = (routes(cx).product)(cx, &slug);
                    Err(rewrite(format!("{page}{query}"), Body::empty())
                        .with(Via { category_id: None })
                        .into())
                }
                Ok(None) => result,
                Err(err) => {
                    // The 404 stands: a lookup that failed is no reason to
                    // turn it into a 500.
                    tracing::warn!(error = %err, "cannot look up what a path names");
                    result
                }
            }
        })
    }
}

/// Where each language of the shop reads a product's default address:
/// under its main category, by the slug it goes by in each language.
/// Nothing for a shop read in one language.
pub async fn product_elsewhere(cx: &Cx, product: &Product) -> Result<Vec<(&'static str, String)>> {
    let languages = languages(cx).await;
    let mut there = Vec::new();
    if languages.others.is_empty() {
        return Ok(there);
    }
    let slugs = product_slugs(cx, &product.id).await?;
    for language in languages.all() {
        let paths = paths_in(cx, (language != languages.main).then_some(language)).await?;
        let slug = slugs.in_language(language);
        there.push((language, filed_href(cx, &paths, &product.categories, slug)));
    }
    Ok(there)
}

/// An address that moved answers with a permanent redirect instead of a
/// 404, so the links to it and what search engines know of it follow: a
/// path on the merchant's list of redirects, a product's, a page's or an
/// article's former slug, the one a translation left in its language, and
/// an archived product, sent to its category. Only an address nothing
/// answers is looked up: a slug something else took since shows that
/// thing. The query of the address goes along. An address under a
/// language the shop is no longer read in answers with a redirect too,
/// not for good ([`left_to`]).
///
/// Wraps every request; register it on the router with no path.
pub struct MovedAddress;

impl Layer for MovedAddress {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            let result = next.run(cx, body).await;
            let missing = matches!(&result, Err(err) if err.is::<NotFoundError>());
            if !missing || !matches!(*method(cx), Method::GET | Method::HEAD) {
                return result;
            }
            // The query goes along: the country an ad's link names, the
            // variant it shows and the click it counts are in it (#1120).
            let found = async {
                if let Some(to) = moved_to(cx).await? {
                    return Ok(Some(redirect_permanent(carrying_query(cx, to))));
                }
                // Not for good: the language may be back.
                Ok(left_to(cx)
                    .await?
                    .map(|to| redirect(carrying_query(cx, to))))
            };
            let found: Result<_> = found.await;
            match found {
                Ok(Some(to)) => Err(to.into()),
                Ok(None) => result,
                Err(err) => {
                    // The 404 stands: a lookup that failed is no reason to
                    // turn it into a 500.
                    tracing::warn!(error = %err, "cannot look up where an address moved");
                    result
                }
            }
        })
    }
}

/// `to` with the query of the request after its own, ahead of its
/// fragment: what a redirect answers with for the visitor to arrive as
/// they were sent.
fn carrying_query(cx: &Cx, to: String) -> String {
    match uri(cx).query() {
        Some(query) => with_more_query(&to, query),
        None => to,
    }
}

/// `to` with `query` (no `?`) after its own query, ahead of its fragment.
fn with_more_query(to: &str, query: &str) -> String {
    if query.is_empty() {
        return to.to_owned();
    }
    let (address, fragment) = match to.find('#') {
        Some(at) => to.split_at(at),
        None => (to, ""),
    };
    let joint = if address.contains('?') { '&' } else { '?' };
    format!("{address}{joint}{query}{fragment}")
}

/// Where an address under a language the shop is no longer read in leads
/// (#1120): what search engines indexed and what running ads link does not
/// die the day a merchant takes a language, or a country's wording of one,
/// off the list.
///
/// A country's address whose language stayed leads to the same page there,
/// still priced for the country (`/en-gb/cats/collar` to
/// `/en/cats/collar?country=GB`). A language that went whole leads to the
/// main language: the product or the category its last part named there,
/// by the slug its translation kept, else the same path, which the pages
/// every language shares answer (`/en/shop` to `/boutique`). What names
/// nothing there either is a 404 one step later, as it was.
///
/// A language the shop was never worded in has no address to lead from:
/// its paths stay a 404. The copy keeps no list of the languages a shop
/// left; it keeps their translations, which is what tells one from a
/// language nobody chose.
async fn left_to(cx: &Cx) -> Result<Option<String>> {
    let languages = languages(cx).await;
    let Some(left) = languages.left(original_uri(cx).path()) else {
        return Ok(None);
    };
    let to = match &left.same_page {
        Some(same) => same.clone(),
        None => {
            let worded = crate::translations::was_worded(crate::store(cx).db(), &left.code)
                .await
                .map_err(topcoat_core::error::Error::from_anyhow)?;
            if !worded {
                return Ok(None);
            }
            in_main_language(cx, &left).await?
        }
    };
    // A country's address was priced for it: so is where it leads, unless
    // the address asks for another.
    let asks = uri(cx).query().is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair.split('=').next() == Some(crate::browser::COUNTRY_PARAM))
    });
    Ok(Some(match &left.country {
        Some(country) if !asks => {
            with_more_query(&to, &format!("{}={country}", crate::browser::COUNTRY_PARAM))
        }
        _ => to,
    }))
}

/// The main language's address of what `left` named.
async fn in_main_language(cx: &Cx, left: &crate::LeftAddress) -> Result<String> {
    let Some(last) = left.internal.trim_matches('/').rsplit('/').next() else {
        return Ok(left.internal.clone());
    };
    if last.is_empty() {
        return Ok(left.internal.clone());
    }
    let db = crate::store(cx).db();
    let paths = shop_paths(cx).await?;
    // A country's wording goes by its language's slugs, kept under both.
    let mut codes = vec![left.code.as_str()];
    if crate::language_of(&left.code) != left.code {
        codes.push(crate::language_of(&left.code));
    }
    for code in codes {
        let product = crate::translated_slug(db, crate::TranslationKind::Product, code, last)
            .await
            .map_err(topcoat_core::error::Error::from_anyhow)?;
        if let Some(id) = product
            && let Some(product) = crate::query::published_products_by_ids(db, &[id.as_str()])
                .await
                .map_err(topcoat_core::error::Error::from_anyhow)?
                .pop()
        {
            return Ok(product_href(cx, paths, &product));
        }
        let category = crate::translated_slug(db, crate::TranslationKind::Category, code, last)
            .await
            .map_err(topcoat_core::error::Error::from_anyhow)?;
        if let Some(own) = category.as_deref().and_then(|id| paths.category(id)) {
            return Ok(own.to_owned());
        }
    }
    Ok(left.internal.clone())
}

/// The fields of the request's query but `name`, decoded: what a form that
/// sends `name` to the page it is on carries along in hidden fields, so the
/// rest of the address (a search, a filter, a page, a variant) stays.
pub fn query_but(cx: &Cx, name: &str) -> Vec<(String, String)> {
    original_uri(cx)
        .query()
        .and_then(|query| serde_urlencoded::from_str::<Vec<(String, String)>>(query).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|(field, _)| field != name)
        .collect()
}

/// Where the address of the request went, if anywhere.
async fn moved_to(cx: &Cx) -> Result<Option<String>> {
    // The path in the host's base language: a redirect, a former slug and a
    // page's own address are kept in it, and the answer is turned to the
    // visitor's language on its way out.
    let path = speaking(cx).await.internal;
    let path = path.as_str();
    if let Some(to) = redirect_for(cx, path).await? {
        return Ok(Some(to));
    }
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    match segments.as_slice() {
        ["blog", slug] => {
            return Ok(moved_article(cx, slug)
                .await?
                .map(|now| (routes(cx).article)(cx, &now)));
        }
        // The shop's own pages are served at their slug.
        [slug] if !slug.is_empty() => {
            if let Some(now) = moved_page(cx, slug).await? {
                return Ok((routes(cx).page)(cx, &now));
            }
        }
        _ => {}
    }
    // A product's address ends with its slug, a category's with its own,
    // wherever in the tree and at the routes they had before: the last
    // part is looked up among the slugs they left, and the answer is
    // where the thing is now.
    let Some(last) = segments.last().filter(|last| !last.is_empty()) else {
        return Ok(None);
    };
    let paths = shop_paths(cx).await?;
    let category_at = |slug: &str| {
        paths
            .by_slug(slug)
            .and_then(|id| paths.category(id))
            .map(str::to_owned)
    };
    Ok(match moved_product(cx, last).await? {
        Some(MovedProduct::Product(now)) => product_by_slug(cx, &now)
            .await?
            .map(|product| product_href(cx, paths, &product)),
        Some(MovedProduct::Category(category)) => category_at(&category),
        // A category keeps its slug for life in the main language; its
        // translation's may move.
        None => match moved_category(cx, last).await? {
            Some(now) => category_at(&now),
            None => None,
        },
    })
}

/// How long a browser or a proxy is told to wait before asking again.
const RETRY_AFTER_SECS: &str = "60";

/// Carried into the rewritten request: the page is answering an outage,
/// and the shell must not ask the dashboard again for the cart or the
/// shopper. `retry` is the page the shopper was reading, when coming back
/// to it is a plain `GET`.
pub struct StoreAway {
    pub retry: Option<String>,
}

/// Wraps every request; register it on the router with no path. A page that
/// failed because the dashboard is away
/// ([`StoreUnavailable`](crate::StoreUnavailable)) is answered with the
/// host's page for it ([`ShopRoutes::unavailable`]) and a 503, not to be
/// cached or indexed, instead of the router's bare 500.
pub struct UnavailablePage;

impl Layer for UnavailablePage {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            let result = next.run(cx, body).await;
            if try_context::<StoreAway>(cx).is_some() {
                // The rewritten dispatch: an answer about an outage, which
                // nothing should keep or index.
                let mut response = result?;
                *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
                let headers = response.headers_mut();
                headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                headers.insert(RETRY_AFTER, HeaderValue::from_static(RETRY_AFTER_SECS));
                return Ok(response);
            }
            match result {
                Err(err) if is_store_unavailable(&err) => {
                    let method = method(cx);
                    tracing::warn!(
                        method = %method,
                        path = uri(cx).path(),
                        error = %err,
                        "the dashboard is away: answering with the unavailable page"
                    );
                    let retry = (*method == Method::GET).then(|| {
                        original_uri(cx)
                            .path_and_query()
                            .map_or_else(|| "/".to_owned(), |path| path.as_str().to_owned())
                    });
                    // The handler consumed the body; the page reads none.
                    let mut without_body = headers(cx).clone();
                    without_body.remove(CONTENT_TYPE);
                    without_body.remove(CONTENT_LENGTH);
                    Err(rewrite(routes(cx).unavailable, Body::empty())
                        .method(Method::GET)
                        .headers(without_body)
                        .with(StoreAway { retry })
                        .into())
                }
                other => other,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::with_more_query;

    #[test]
    fn a_redirect_carries_the_query_it_was_asked_with() {
        assert_eq!(
            with_more_query("/mugs/tea-cup", "country=GB&v=1&gclid=abc"),
            "/mugs/tea-cup?country=GB&v=1&gclid=abc"
        );
        // After the query the target has, ahead of its fragment.
        assert_eq!(
            with_more_query("/boutique?sort=new#top", "gclid=abc"),
            "/boutique?sort=new&gclid=abc#top"
        );
        assert_eq!(with_more_query("/mugs#top", "v=1"), "/mugs?v=1#top");
        assert_eq!(with_more_query("/mugs", ""), "/mugs");
    }
}
