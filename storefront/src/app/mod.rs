//! The pages: the home at `/`, the whole catalogue at `/boutique`, a category
//! at `/c/{slug}`, a product at `/p/{slug}`, the cart at `/cart`, the checkout
//! at `/checkout`, a placed order at `/orders/{order_id}`, the shopper's
//! account at `/account`, the support page at `/support-client`, the shop's
//! own pages at their own addresses (`/mentions-legales`, …), its blog at
//! `/blog` and `/blog/{slug}`, the cookie
//! banner's choices at `/cookies`, `/robots.txt` and `/sitemap.xml` for search
//! engines, and the library's `/store/status`. One stylesheet (`theme.css`)
//! inlined in every page, layout only, and no asset bundle.

pub mod account;
pub mod blog;
pub mod boutique;
pub mod c;
pub mod cart;
pub mod checkout;
pub mod conditions_generales_de_vente;
pub mod cookies;
pub mod emails;
pub mod filters;
pub mod indisponible;
pub mod lang;
pub mod mentions_legales;
pub mod menu;
pub mod newsletter;
pub mod orders;
pub mod own_page;
pub mod p;
pub mod politique_de_confidentialite;
pub mod politique_de_livraison;
pub mod politique_de_remboursement;
pub mod popup;
pub mod preview;
pub mod qui_sommes_nous;
pub mod reviews;
pub mod search;
pub mod sitemap;
pub mod support_client;
pub mod topbar;
pub mod words;

use timada_storefront::{
    CategoryNode, ConsentMode, PIXEL_EVENTS_SCRIPT, Product, ProductQuery, ProductSort,
    RouterBuilderStoreExt, ShopRoutes, SocialCard, Store, TAG_EVENTS_SCRIPT, TIME_ZONE_SCRIPT,
    is_store_unavailable, json_ld, menu, organization_ld, page_tags, price_line, product_image,
    products, recent_reviews, website_ld,
};
use topcoat::{
    Result,
    context::{Cx, try_context},
    cookie::{CookieLayer, Key},
    router::{
        Body, BodyLimit, IpNet, LayerFn, LayerFuture, Method, Next, Router,
        RouterBuilderDiscoverExt, TrustedProxies, href, module_router, page,
        request::{method, original_uri},
    },
    view::{Child, NodeViewParts, PartsWriter, Unescaped, View, attributes, view},
};

use cart::drawer::{CART_SCRIPT, DRAWER_CSS, cart_drawer};
use cookies::consent_banner;
use menu::{MENU_CSS, MENU_SCRIPT, site_menu};
use search::{SEARCH_CSS, SEARCH_SCRIPT};
use timada_storefront::browser::accounts_enabled;
use topbar::announcement_bar;
use words::{Worded, t};

/// A review carries up to three photos of up to 8 MiB each.
const REVIEW_LIMIT: usize = 26 * 1024 * 1024;

/// The shop's name, as the pages say it.
pub const SHOP_NAME: &str = "Ma boutique";
/// The address the support page and the footer name.
pub const CONTACT_EMAIL: &str = "contact@example.com";

/// What the shop's tags do before a visitor answers the cookie banner:
/// nothing at all ([`ConsentMode::Basic`]), or load with consent denied and
/// send Google pings without cookies, which it models conversions from
/// ([`ConsentMode::Advanced`]).
pub const CONSENT_MODE: ConsentMode = ConsentMode::Basic;

/// The layout, inlined in every page. Add your look to this sheet.
const THEME_CSS: &str = include_str!("theme.css");

/// `trusted_proxies`: the proxies in front of the app, whose
/// `X-Forwarded-For` names the shopper; the dashboard limits the sign-in
/// codes each shopper's address may ask for.
pub fn router(store: Store, cookie_key: Key, trusted_proxies: Vec<IpNet>) -> Router {
    module_router!()
        .discover()
        .layer(timada_storefront::UnavailablePage)
        .layer(timada_storefront::Addresses)
        .layer(timada_storefront::MovedAddress)
        .layer(LayerFn::new(Some("/orders"), pass).with(BodyLimit::max(REVIEW_LIMIT)))
        // At `/` and before the cookie layer, which then runs outside it.
        .layer(LayerFn::new(Some("/"), remember_source))
        // Outside the layers above: they and the pages see the French
        // address, and what they answer is turned back on its way out.
        .layer(timada_storefront::Localized)
        .trusted_proxies(TrustedProxies::new().networks(trusted_proxies))
        .layer(CookieLayer::new())
        .with(cookie_key)
        .with(lang::SPEAKS)
        .with(ROUTES)
        .store(store)
        .build()
}

/// Where this storefront routes the pages the library sends a visitor to.
const ROUTES: ShopRoutes = ShopRoutes {
    category: |cx, slug| href!(c::slug::index, c::slug::slug: slug.to_owned()).resolve(cx),
    product: |cx, slug| href!(p::slug::index, p::slug::slug: slug.to_owned()).resolve(cx),
    article: |cx, slug| href!(blog::slug::index, blog::slug::slug: slug.to_owned()).resolve(cx),
    page: own_page::url,
    unavailable: indisponible::PATH,
};

/// Lets a request through, for a layer that only carries route context.
fn pass<'a>(cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
    next.run(cx, body)
}

/// Keeps what brought the visitor (a click id, a campaign, another site),
/// when the address of a page says so and they allowed it. The checkout's
/// pages are left out: a bank's or Stripe's page sending the shopper back is
/// not what brought them. The page of the order they are then sent on to is
/// the library's to tell: it keeps no referrer for an order of the browser's
/// own.
fn remember_source<'a>(cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
    Box::pin(async move {
        let path = timada_storefront::speaking(cx).await.internal;
        // The country an address chooses (`?country=GB`, from the chooser
        // or a country's feed) is the visitor's from then on.
        if *method(cx) == Method::GET {
            timada_storefront::browser::remember_country(cx);
        }
        if *method(cx) == Method::GET
            && !path.starts_with("/checkout")
            && let Err(err) = timada_storefront::browser::remember_request(cx)
        {
            // A sale is never lost to what measures it.
            tracing::warn!(error = %err, "cannot keep what brought the visitor");
        }
        next.run(cx, body).await
    })
}

/// `19,90€` or `€19.90`: an amount as the shop writes its prices in the
/// language of the request, which [`Localized`](timada_storefront::Localized) carries
/// as the library's `MoneyFormat`, so a page's own prices and the
/// library's totals read alike. A view shows it as is; anywhere else,
/// [`Money::resolve`] reads it.
pub fn money(cents: i64, currency: &str) -> Money<'_> {
    Money {
        cents: cents.max(0) as u64,
        currency,
    }
}

/// An amount, written in the visitor's language when it is shown.
#[derive(Clone, Copy)]
pub struct Money<'a> {
    cents: u64,
    currency: &'a str,
}

impl Money<'_> {
    pub fn resolve(&self, cx: &Cx) -> String {
        timada_storefront::money(cx).format(self.cents, self.currency)
    }
}

impl NodeViewParts for Money<'_> {
    fn into_view_parts(self, cx: &Cx, parts: &mut PartsWriter<'_>) {
        parts.push_string(self.resolve(cx));
    }
}

/// How long delivery takes, as a shopper reads it: `8 à 15 jours`, `3 jours`.
pub fn delivery_days(days: timada_storefront::DeliveryDays) -> Worded<'static> {
    if days.min == days.max {
        t!(delivery_days, days: days.max)
    } else {
        t!(delivery_days_range, min: days.min, max: days.max)
    }
}

/// The HTML shell every page shares: the announcements bar, the masthead, the
/// category bar, the page, the footer, and (unless `no_drawer`, for the
/// cart and the checkout, which show the cart already) the cart drawer.
#[topcoat::view::component]
pub async fn document(
    cx: &Cx,
    title: &str,
    #[default] nav: &[CategoryNode],
    #[default] no_drawer: bool,
    /// What search engines show under the title.
    #[default]
    description: Option<&str>,
    /// Keeps the page out of search engines: a listing narrowed or sorted,
    /// which shows the products of its plain address again. The pages under
    /// [`PRIVATE_PATHS`](sitemap::PRIVATE_PATHS) are kept out whatever this
    /// says.
    #[default]
    noindex: bool,
    /// The address search engines keep for the page, as a path: its own
    /// unless said otherwise (a filtered listing names the plain one, a
    /// variant's address the product's).
    #[default]
    canonical: Option<&str>,
    /// The path of the page in the languages that read it at another one
    /// than `canonical`'s: a product, a category and an article go by a
    /// slug of their own in each (see [`timada_storefront::Speaking::elsewhere`]).
    #[default]
    elsewhere: &[(&'static str, String)],
    /// A picture a shared link shows, as a whole address.
    #[default]
    image: Option<&str>,
    /// What the page sells, in minor units of a currency, for a shared
    /// link.
    #[default]
    price: Option<(i64, &str)>,
    /// When the page's article came out (Unix seconds), for a shared link.
    #[default]
    published: Option<i64>,
    /// What the page shows, as schema.org data.
    #[default]
    structured: &[serde_json::Value],
    /// Leaves the cookie banner out: the page that asks the same question
    /// at length.
    #[default]
    no_banner: bool,
    /// What the page tells the shop's Google tag and Meta pixel (the
    /// product shown, the checkout opened, a sale), as the library builds it;
    /// an item just added to the cart is told by every page.
    #[default]
    events: Option<&timada_storefront::Told>,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    // The page answering an outage asks the dashboard nothing more; any
    // other page shows its cart, or says the cart is away when the
    // dashboard is, and goes on: the catalogue is the shop's own copy.
    let away = try_context::<timada_storefront::StoreAway>(cx).is_some();
    let (cart, cart_unavailable) = if away {
        (None, true)
    } else {
        match timada_storefront::current_cart(cx).await {
            Ok(cart) => (cart, false),
            Err(err) if is_store_unavailable(&err) => {
                tracing::warn!(error = %err, "the cart cannot be read: the dashboard is away");
                (None, true)
            }
            Err(err) => return Err(err),
        }
    };
    let count = cart
        .as_ref()
        .map(|cart| cart.item_count)
        .unwrap_or_default();
    // An empty cart counts nothing, in the currency the page's prices are
    // in: the visitor's country's, or the shop's own, which need not be
    // the euro.
    let total = match cart.as_ref().and_then(|cart| {
        let currency = cart.currency.as_deref()?;
        Some(money(cart.subtotal_cents as i64, currency).resolve(cx))
    }) {
        Some(total) => total,
        None => {
            let currency = timada_storefront::listing_currency(cx).await?;
            money(0, currency.as_deref().unwrap_or("EUR")).resolve(cx)
        }
    };
    let accounts = accounts_enabled(cx);
    let signed_in = accounts && !away && timada_storefront::browser::signed_in(cx).await.is_some();
    let announcements = timada_storefront::announcements(cx).await?;
    // The newsletter's pop-up, for a visitor it was never put to.
    let invitation = if away {
        None
    } else {
        popup::popup_for(cx).await?
    };
    let consent = timada_storefront::browser::consent(cx);
    // The shop's tag and pixel, as far as the visitor's answer lets them
    // load, and what this page tells them.
    let tags = page_tags(cx, events).await?;
    let speaking = timada_storefront::speaking(cx).await;
    let language = speaking.language;
    let noindex = noindex || sitemap::is_private(&speaking.internal);
    let canonical_path = canonical.unwrap_or(&speaking.internal);
    let canonical = speaking.absolute(cx, canonical_path);
    // The same page in the shop's other languages, for search engines and
    // for the footer's links; a page kept out of them names none.
    let alternates = speaking.alternates(cx, canonical_path, elsewhere);
    let main_address = alternates.first().map(|(_, address)| address.clone());
    let card = SocialCard {
        title,
        description: description.unwrap_or_default(),
        url: &canonical,
        site_name: SHOP_NAME,
        image,
        price,
        published_at: published,
    }
    .tags();
    let page_title = if title == SHOP_NAME {
        t!(shell_home_title, shop: SHOP_NAME, tagline: t!(shop_tagline).resolve(cx))
            .resolve(cx)
            .into_owned()
    } else {
        format!("{title} – {SHOP_NAME}")
    };
    Ok(view! {
        <!DOCTYPE html>
        <html lang=(timada_storefront::hreflang(language))>
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>(page_title)</title>
                if let Some(description) = description {
                    <meta name="description" content=(description)>
                }
                if noindex {
                    <meta name="robots" content="noindex">
                }
                // Before any tag: Google's start from what the visitor allowed.
                <script>(Unescaped::new_unchecked(tags.consent_script.clone()))</script>
                if let Some(head) = &tags.tag_head {
                    <script async="" src=(&head.src) data-google-tag=""></script>
                    <script>(Unescaped::new_unchecked(head.script.clone()))</script>
                }
                if let Some(head) = &tags.pixel_head {
                    <script>(Unescaped::new_unchecked(head.clone()))</script>
                }
                <link rel="canonical" href=(&canonical)>
                if !noindex {
                    // A language worded for a country says which: `en-GB`.
                    for (code, address) in &alternates {
                        <link rel="alternate" hreflang=(timada_storefront::hreflang(code)) href=(address)>
                    }
                    if let Some(address) = &main_address {
                        <link rel="alternate" hreflang="x-default" href=(address)>
                    }
                }
                for tag in &card {
                    if tag.property {
                        <meta property=(tag.key) content=(&tag.content)>
                    } else {
                        <meta name=(tag.key) content=(&tag.content)>
                    }
                }
                for data in structured {
                    <script type="application/ld+json">(Unescaped::new_unchecked(json_ld(data)))</script>
                }
                <style>(Unescaped::new_unchecked(THEME_CSS))</style>
                <style>(Unescaped::new_unchecked(DRAWER_CSS))</style>
                <style>(Unescaped::new_unchecked(MENU_CSS))</style>
                <style>(Unescaped::new_unchecked(SEARCH_CSS))</style>
                if invitation.is_some() {
                    <style>(Unescaped::new_unchecked(popup::POPUP_CSS))</style>
                }
            </head>
            <body>
                // The list of every page and state, while a preview is served.
                preview::sidebar()
                if consent.is_none() && !no_banner {
                    consent_banner()
                }
                announcement_bar(announcements: &announcements)
                <header class="masthead">
                    <div class="wrap">
                        if !nav.is_empty() {
                            <a class="menu-toggle" href="#menu" aria-controls="menu">(t!(shell_menu))</a>
                        }
                        <a class="brand" href=(href!(index))>(SHOP_NAME)</a>
                        <form class="search" method="get" action=(href!(boutique::index)) role="search"
                            data-search=(href!(search::index)) data-search-min=(search::MIN_CHARS)>
                            <input name="q" type="search" placeholder=(t!(shell_search.placeholder)) aria-label=(t!(shell_search.label))
                                autocomplete="off" aria-autocomplete="list" aria-controls="search-drop" aria-expanded="false">
                            <button>(t!(shell_search))</button>
                            <div id="search-drop" class="search-drop" data-search-drop="" hidden=""></div>
                        </form>
                        <nav class="quick" aria-label=(t!(shell_quick_label))>
                            <a class="quick-support" href=(href!(support_client::index))>(t!(shell_support))</a>
                            if signed_in {
                                // Signed out, "Sign in" leads there.
                                <a class="quick-orders" href=(href!(account::orders::index)) data-orders-link="">(t!(shell_orders))</a>
                            }
                            if accounts {
                                <a class="account-link" href=(href!(account::index)) data-account-link="">
                                    if signed_in { (t!(shell_account)) } else { (t!(shell_sign_in)) }
                                </a>
                            }
                            <a class="cart-link" href=(href!(cart::index)) data-cart-link="" aria-controls="cart">
                                <span class="quick-label">(t!(shell_cart))</span>
                                <span class="count" data-cart-count="" hidden=(count == 0)>(count)</span>
                                <span class="cart-total" data-cart-total="" hidden=(cart_unavailable)>(total)</span>
                            </a>
                        </nav>
                    </div>
                </header>
                if !nav.is_empty() {
                    site_menu(nav: nav)
                    <script>(Unescaped::new_unchecked(MENU_SCRIPT))</script>
                }
                <script>(Unescaped::new_unchecked(SEARCH_SCRIPT))</script>
                <script>(Unescaped::new_unchecked(TIME_ZONE_SCRIPT))</script>
                if tags.tag_head.is_some() {
                    // Before the cart's script, which hands it the pages it fetches.
                    <script type="application/json" data-tag-events="">(Unescaped::new_unchecked(tags.tag_events.clone()))</script>
                    <script>(Unescaped::new_unchecked(TAG_EVENTS_SCRIPT))</script>
                }
                if tags.pixel_head.is_some() {
                    <script type="application/json" data-pixel-events="">(Unescaped::new_unchecked(tags.pixel_events.clone()))</script>
                    <script type="application/json" data-pixel-events="added">(Unescaped::new_unchecked(tags.pixel_added.clone()))</script>
                    <script>(Unescaped::new_unchecked(PIXEL_EVENTS_SCRIPT))</script>
                }
                <main>(child)</main>
                site_footer(language: language, alternates: &alternates)
                if let Some(invitation) = &invitation {
                    popup::newsletter_dialog(popup: invitation)
                }
                if !no_drawer {
                    cart_drawer(cart: cart.as_ref(), unavailable: cart_unavailable)
                    <script>(Unescaped::new_unchecked(CART_SCRIPT))</script>
                }
            </body>
        </html>
    })
}

/// The footer: the shop, its legal pages, the useful links and how to
/// reach it. The pages are the shop's own routes; their text comes from the
/// back office.
#[topcoat::view::component]
pub async fn site_footer(
    cx: &Cx,
    /// The language the page is read in.
    language: &str,
    /// The page in each language of the shop, as whole addresses: none for
    /// a shop read in one.
    alternates: &[(&'static str, String)],
) -> Result<impl View> {
    // The blog is linked once it has something to read.
    let blog = timada_storefront::has_articles(cx).await?;
    // The countries a visitor may choose to be priced for, in a shop that
    // prices some apart: the usual ones and its markets, by name.
    let markets = timada_storefront::shop_markets(cx).await?;
    let chosen_country = timada_storefront::browser::shopper_country(cx);
    // At an address that is for one country, only the countries that have
    // somewhere to go: their own address, or this language's.
    let speaking = timada_storefront::speaking(cx).await;
    let mut chooser: Vec<(&'static str, String)> = if markets.is_empty() {
        Vec::new()
    } else {
        timada_storefront::COUNTRIES
            .iter()
            .copied()
            .chain(
                markets
                    .iter()
                    .filter_map(|market| timada_storefront::known_country(&market.country))
                    .filter(|code| !timada_storefront::COUNTRIES.contains(code)),
            )
            .filter(|code| speaking.leads_to(code))
            .map(|code| {
                let name = checkout::countries::country_name(cx, code);
                let label = match markets.iter().find(|market| market.country == code) {
                    Some(market) => format!("{name} ({})", market.currency),
                    None => name.into_owned(),
                };
                (code, label)
            })
            .collect()
    };
    chooser.sort_by(|a, b| a.1.cmp(&b.1));
    let kept_query = timada_storefront::query_but(cx, timada_storefront::browser::COUNTRY_PARAM);
    Ok(view! {
        <footer class="sitefooter">
            <div class="wrap">
                <div>
                    <a class="brand" href=(href!(index))>(SHOP_NAME)</a>
                    <p>(t!(shop_tagline))</p>
                </div>
                <div>
                    <h2>(t!(footer_about))</h2>
                    <ul>
                        <li><a href=(href!(mentions_legales::index))>(t!(footer_legal_notice))</a></li>
                        <li><a href=(href!(conditions_generales_de_vente::index))>(t!(footer_terms_of_sale))</a></li>
                        <li><a href=(href!(politique_de_confidentialite::index))>(t!(footer_privacy_policy))</a></li>
                        <li><a href=(href!(politique_de_remboursement::index))>(t!(footer_refund_policy))</a></li>
                        <li><a href=(href!(politique_de_livraison::index))>(t!(footer_shipping_policy))</a></li>
                        <li><a href=(href!(cookies::index))>(t!(footer_cookies))</a></li>
                    </ul>
                </div>
                <div>
                    <h2>(t!(footer_useful_links))</h2>
                    <ul>
                        <li><a href=(href!(account::orders::index))>(t!(footer_track_order))</a></li>
                        <li><a href=(href!(boutique::index))>(t!(footer_products))</a></li>
                        <li><a href=(href!(support_client::index))>(t!(shell_support))</a></li>
                        <li><a href=(href!(qui_sommes_nous::index))>(t!(footer_about_us))</a></li>
                        if blog {
                            <li><a href=(href!(blog::index)) data-blog-link="">(t!(footer_blog))</a></li>
                        }
                    </ul>
                </div>
                <div>
                    <h2>(t!(footer_contact))</h2>
                    <p><a href=(format!("mailto:{CONTACT_EMAIL}"))>(CONTACT_EMAIL)</a></p>
                </div>
                <div>
                    <h2>(t!(footer_newsletter))</h2>
                    <p>(t!(footer_newsletter_pitch))</p>
                    newsletter::newsletter_form()
                </div>
            </div>
            if !alternates.is_empty() {
                // `hreflang` first: it tells [`timada_storefront::Localized`] the link
                // goes to another language's address on purpose.
                <nav class="languages" aria-label=(t!(footer_languages)) data-languages="">
                    <ul>
                        for (code, address) in alternates {
                            <li>
                                <a hreflang=(timada_storefront::hreflang(code)) href=(address) lang=(timada_storefront::hreflang(code)) aria-current=((*code == language).then_some("true"))>
                                    (lang::named(cx, code))
                                </a>
                            </li>
                        }
                    </ul>
                </nav>
            }
            if !chooser.is_empty() {
                // To the page itself: the address names the country once,
                // and the browser keeps it; a country that has an address
                // of its own is answered from there.
                <form class="country-chooser" id="country-chooser" method="get" data-country-chooser=(chosen_country.as_deref().unwrap_or_default())>
                    // The rest of the address stays: a search, a filter, a
                    // page, a variant.
                    for (name, value) in &kept_query {
                        <input type="hidden" name=(name) value=(value)>
                    }
                    <label for="chosen-country">(t!(footer_country))</label>
                    <select id="chosen-country" name="country" autocomplete="country">
                        if chosen_country.is_none() {
                            <option value="" selected=(true)>(t!(footer_country_none))</option>
                        }
                        for (code, label) in &chooser {
                            <option value=(*code) selected=(chosen_country.as_deref() == Some(*code))>(label)</option>
                        }
                    </select>
                    <button type="submit">(t!(footer_country_choose))</button>
                </form>
            }
            <p class="legal">"© " (SHOP_NAME)</p>
        </footer>
    })
}

/// A product's card, as the listings show it: the picture, the name, the
/// price (a range across the variants) and the button: a product sold as
/// is goes straight into the cart, one with options sends to its page.
///
/// On a category's page (`under`, its id) the card links the product
/// under that category; anywhere else, under its main one.
#[topcoat::view::component]
pub async fn product_card(
    cx: &Cx,
    product: &Product,
    #[default] under: Option<&str>,
) -> Result<impl View> {
    let paths = timada_storefront::shop_paths(cx).await?;
    let link = match under {
        Some(category_id) => timada_storefront::product_href_under(cx, paths, category_id, product),
        None => timada_storefront::product_href(cx, paths, product),
    };
    let varies = product.price_range().is_some_and(|range| range.varies());
    let simple = product.options.is_empty();
    // Where the cart drawer opens after the add: this very page.
    let here = original_uri(cx)
        .path_and_query()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_else(|| "/".to_owned());
    Ok(view! {
        <li class="card" data-product=(&product.slug)>
            <a class="card-pic" href=(&link)>
                if let Some(image) = product.image() {
                    product_image(image: image, attrs: attributes! { class="thumb" })
                }
            </a>
            <div class="card-body">
                <h3 class="card-title"><a href=(&link)>(&product.name)</a></h3>
                <p class="card-price">
                    if varies { <small>(t!(card_price_range))</small> }
                    if let (Some(was), Some(currency)) = (product.compare_at_cents, product.currency.as_deref()) {
                        if product.variants.is_empty() {
                            <s class="was" data-compare-at=""><span class="unseen">(t!(price_former)) " "</span>(money(was, currency))</s>
                        }
                    }
                    <span data-price="">(price_line(cx, product))</span>
                </p>
                if let (Some(rating), Some(whole)) = (product.rating(), product.rating_stars()) {
                    <p class="card-rating" data-rating=(format!("{rating:.1}"))>
                        <span class="stars" aria-hidden="true">(timada_storefront::stars(whole))</span>
                        " " (t!(card_review_count, count: product.review_count))
                    </p>
                }
                <div class="card-act">
                    if product.is_unpriced() {
                        // Not sold in the visitor's country: nothing to add.
                        <button class="btn" disabled="" data-not-sold="">(t!(product_not_sold_here))</button>
                    } else if simple {
                        <form method="post" action=(href!(cart::add::add))>
                            <input type="hidden" name="slug" value=(&product.slug)>
                            <input type="hidden" name="quantity" value="1">
                            <input type="hidden" name="from" value=(here)>
                            <button class="btn">(t!(card_add_to_cart))</button>
                        </form>
                    } else {
                        <a class="btn" href=(&link)>(t!(card_choose_options))</a>
                    }
                </div>
            </div>
        </li>
    })
}

/// A grid of product cards: the catalogue, a category and a search share it.
/// A category's page names itself (`under`), for the cards to link under it.
#[topcoat::view::component]
pub async fn catalog_grid(
    cx: &Cx,
    products: &[Product],
    #[default] under: Option<&str>,
) -> Result<impl View> {
    Ok(view! {
        <ul class="catalog">
            for product in products {
                product_card(product: product, under: under)
            }
        </ul>
    })
}

/// How many products the home's rails show.
const NEW_ARRIVALS: u32 = 8;
const PICKS: u32 = 6;
const TILES: usize = 8;
/// How many of a category's newest products are looked at for its tile.
const TILE_CANDIDATES: u32 = 8;
const QUOTES: u32 = 3;

/// A category's tile: its name, its count, and the picture of a product in it.
struct Tile {
    node: CategoryNode,
    image: Option<timada_storefront::Image>,
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let nav = menu(cx).await?;
    let paths = timada_storefront::shop_paths(cx).await?;
    let newest = products(
        cx,
        &ProductQuery::default()
            .sort(ProductSort::Newest)
            .per_page(NEW_ARRIVALS),
    )
    .await?;
    let picks = products(
        cx,
        &ProductQuery::default()
            .sort(ProductSort::TopRated)
            .exclude_all(newest.items.iter().map(|p| p.id.clone()))
            .per_page(PICKS),
    )
    .await?;
    let mut tiles = Vec::with_capacity(TILES);
    for node in nav.iter().take(TILES) {
        // The newest product in it that has a picture lends it.
        let recent = products(
            cx,
            &ProductQuery::default()
                .in_category(node.category.id.clone())
                .sort(ProductSort::Newest)
                .per_page(TILE_CANDIDATES),
        )
        .await?;
        tiles.push(Tile {
            node: node.clone(),
            image: recent
                .items
                .into_iter()
                .find_map(|p| p.images.into_iter().next()),
        });
    }
    let quotes = recent_reviews(cx, QUOTES).await?;
    let discover = nav
        .first()
        .map(|node| timada_storefront::category_href(cx, paths, &node.category))
        .unwrap_or_else(|| href!(boutique::index).resolve(cx));

    // Who the shop is, for the name a search result shows.
    let home = timada_storefront::speaking(cx)
        .await
        .absolute(cx, &href!(index).resolve(cx));
    let structured = [
        organization_ld(SHOP_NAME, &home, Some(CONTACT_EMAIL)),
        website_ld(SHOP_NAME, &home),
    ];

    Ok(view! {
        document(
            title: SHOP_NAME,
            structured: &structured,
            nav: &nav,
            <section class="hero">
                <div class="wrap">
                    <span class="eyebrow">(t!(shop_tagline))</span>
                    <h1>(t!(home_hero_title))</h1>
                    <p>(t!(home_hero_text))</p>
                    <a class="btn" href=(discover) data-discover="">(t!(home_discover))</a>
                </div>
            </section>
            if !newest.items.is_empty() {
                <section class="block" data-section="nouveautes">
                    <div class="wrap">
                        <h2>(t!(home_new_arrivals))</h2>
                        <ul class="rail">
                            for product in &newest.items {
                                product_card(product: product)
                            }
                        </ul>
                    </div>
                </section>
            }
            <section class="block band">
                <div class="wrap prose">
                    <h2>(t!(home_selection_title))</h2>
                    <p>(t!(home_selection_text))</p>
                    <a class="btn" href=(href!(boutique::index))>(t!(home_selection_link))</a>
                </div>
            </section>
            if !tiles.is_empty() {
                <section class="block" data-section="categories">
                    <div class="wrap">
                        <h2>(t!(home_categories))</h2>
                        <ul class="tiles">
                            for tile in &tiles {
                                <li>
                                    <a class="tile" data-tile=(&tile.node.category.slug)
                                        href=(timada_storefront::category_href(cx, paths, &tile.node.category))>
                                        if let Some(image) = &tile.image {
                                            product_image(image: image, attrs: attributes! {})
                                        }
                                        <span>(&tile.node.category.name) <small>(t!(home_tile_count, count: tile.node.product_count))</small></span>
                                    </a>
                                </li>
                            }
                        </ul>
                    </div>
                </section>
            }
            <section class="block band">
                <div class="wrap prose">
                    <h2>(t!(home_about_title))</h2>
                    <p>(t!(home_about_text))</p>
                    <a class="btn" href=(href!(qui_sommes_nous::index))>(t!(home_about_link))</a>
                </div>
            </section>
            if !quotes.is_empty() {
                <section class="block" data-section="avis">
                    <div class="wrap">
                        <h2>(t!(home_reviews_title))</h2>
                        <ul class="quotes">
                            for review in &quotes {
                                <li data-review=(&review.id)>
                                    <span class="stars" aria-label=(t!(rating_of_five, rating: review.rating))>(review.stars())</span>
                                    if let Some(title) = &review.title { <strong>" " (title)</strong> }
                                    <blockquote>(&review.body)</blockquote>
                                    <cite>(&review.author_name) " · " (t!(review_verified))</cite>
                                </li>
                            }
                        </ul>
                    </div>
                </section>
            }
            if !picks.items.is_empty() {
                <section class="block" data-section="selection">
                    <div class="wrap">
                        <h2>(t!(home_picks_title))</h2>
                        <ul class="rail">
                            for product in &picks.items {
                                product_card(product: product)
                            }
                        </ul>
                    </div>
                </section>
            }
            <section class="block">
                <div class="wrap">
                    reassurance()
                </div>
            </section>
        )
    })
}

/// The four promises every shop page repeats.
#[topcoat::view::component]
pub async fn reassurance(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <ul class="reassure" data-reassure="">
            <li>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M3 7h11v9H3zM14 10h4l3 3v3h-7z"/><circle cx="7" cy="18" r="1.6"/><circle cx="17" cy="18" r="1.6"/></svg>
                <strong>(t!(reassure_shipping_title))</strong>
                <p>(t!(reassure_shipping_text))</p>
            </li>
            <li>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><rect x="4" y="10" width="16" height="10" rx="2"/><path d="M8 10V7a4 4 0 0 1 8 0v3"/></svg>
                <strong>(t!(reassure_payment_title))</strong>
                <p>(t!(reassure_payment_text))</p>
            </li>
            <li>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M4 12a8 8 0 0 1 16 0v5a2 2 0 0 1-2 2h-2v-6h4M4 12v5a2 2 0 0 0 2 2h2v-6H4"/></svg>
                <strong>(t!(reassure_service_title))</strong>
                <p>(t!(reassure_service_text))</p>
            </li>
            <li>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M4 12a8 8 0 1 0 3-6.2"/><path d="M4 4v5h5"/></svg>
                <strong>(t!(reassure_returns_title))</strong>
                <p>(t!(reassure_returns_text))</p>
            </li>
        </ul>
    })
}

/// How a refusal (an [`OrderError`](timada_storefront::OrderError) code
/// carried in the URL) reads to a shopper.
pub fn say(code: &str) -> Worded<'static> {
    match code {
        "invalid_quantity" => t!(error_invalid_quantity),
        "too_many_lines" => t!(error_too_many_lines),
        "product_unavailable" => t!(error_product_unavailable),
        "out_of_stock" => t!(error_out_of_stock),
        "variant_required" => t!(error_variant_required),
        "variant_not_found" => t!(error_variant_not_found),
        "mixed_currencies" => t!(error_mixed_currencies),
        "empty_cart" => t!(error_empty_cart),
        "price_changed" => t!(error_price_changed),
        "payments_unavailable" => t!(error_payments_unavailable),
        "invoicing_not_configured" => t!(error_invoicing_not_configured),
        "oss_required_for_currency" => t!(error_oss_required_for_currency),
        "payment_failed" => t!(error_payment_failed),
        "payment_expired" => t!(error_payment_expired),
        "payment_returned_out_of_stock" => t!(error_payment_returned_out_of_stock),
        "payment_returned_discount_exhausted" => t!(error_payment_returned_discount_exhausted),
        "payment_returned_discount_already_used" => {
            t!(error_payment_returned_discount_already_used)
        }
        // Its money had been taken: it comes back by a refund, in days.
        "payment_refunded_out_of_stock" => t!(error_payment_refunded_out_of_stock),
        "payment_refunded_discount_exhausted" => t!(error_payment_refunded_discount_exhausted),
        "payment_refunded_discount_already_used" => {
            t!(error_payment_refunded_discount_already_used)
        }
        code if code.starts_with("payment_refunded_") => t!(error_payment_refunded),
        "invalid_email" => t!(error_invalid_email),
        "invalid_vat_number" => t!(error_invalid_vat_number),
        "shipping_unavailable" => t!(error_shipping_unavailable),
        "business_buyers_refused" => t!(error_business_buyers_refused),
        "invalid_ship_name" => t!(error_invalid_ship_name),
        "invalid_address" => t!(error_invalid_address),
        "invalid_country" => t!(error_invalid_country),
        "invalid_phone" => t!(error_invalid_phone),
        "missing_phone" => t!(error_missing_phone),
        "invalid_note" => t!(error_invalid_note),
        "cart_checked_out" => t!(error_cart_checked_out),
        "cart_not_found" => t!(error_cart_not_found),
        "too_many_carts" => t!(error_too_many_carts),
        "discount_unknown" => t!(error_discount_unknown),
        "discount_inactive" => t!(error_discount_inactive),
        "discount_currency" => t!(error_discount_currency),
        "discount_exhausted" => t!(error_discount_exhausted),
        "discount_already_used" => t!(error_discount_already_used),
        "offer_ended" => t!(error_offer_ended),
        "review_invalid_rating" => t!(error_review_invalid_rating),
        "review_invalid_title" => t!(error_review_invalid_title),
        "review_invalid_body" => t!(error_review_invalid_body),
        "review_too_many_photos" => t!(error_review_too_many_photos),
        "review_invalid_photo" => t!(error_review_invalid_photo),
        "review_storage_full" => t!(error_review_storage_full),
        "review_order_not_found" => t!(error_review_order_not_found),
        "review_not_purchased" => t!(error_review_not_purchased),
        "review_order_cancelled" => t!(error_review_order_cancelled),
        "review_order_not_paid" => t!(error_review_order_not_paid),
        "order_in_preparation" => t!(error_order_in_preparation),
        "no_replacement_offered" => t!(error_no_replacement_offered),
        "replacement_expired" => t!(error_replacement_expired),
        "not_replaceable" => t!(error_not_replaceable),
        "not_cancellable" => t!(error_not_cancellable),
        "order_cancelled" => t!(error_order_cancelled),
        "cancellation_pending" => t!(error_cancellation_pending),
        "review_already_reviewed" => t!(error_review_already_reviewed),
        "review_not_pending" => t!(error_review_not_pending),
        "review_not_found" => t!(error_review_not_found),
        "review_photo_not_found" => t!(error_review_photo_not_found),
        "wrong_code" => t!(error_wrong_code),
        "code_expired" => t!(error_code_expired),
        "too_many_attempts" => t!(error_too_many_attempts),
        "code_recently_sent" => t!(error_code_recently_sent),
        "too_many_requests" => t!(error_too_many_requests),
        "too_many_addresses" => t!(error_too_many_addresses),
        "signed_out" => t!(error_signed_out),
        "store_unavailable" => t!(error_store_unavailable),
        "writes_paused" => t!(error_writes_paused),
        "write_not_taken" => t!(error_write_not_taken),
        _ => t!(error_unknown),
    }
}
