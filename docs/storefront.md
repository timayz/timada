# The headless storefront library

`timada-storefront` is what a merchant's own [topcoat](https://crates.io/crates/topcoat)
app depends on to sell from its timada store. It connects to the dashboard's store API
with the tenant's API key, keeps a local copy of the published catalog in the app's own
database (one Turso file), and hands pages the data; the markup is the merchant's.

## Connecting

```rust
use timada_storefront::{RouterBuilderStoreExt, Store, StoreConfig, StoreDb, StoreTls};

let db = StoreDb::open("storefront.db").await?;                    // the app's database
let config = StoreConfig::new("store.example.com:4321", token)
    .tls(StoreTls::from_ca_pem(Path::new("store-ca.pem"), "store.example.com")?)
    .prefix("/store");                                              // the default
let store = Store::connect(config, db).await?;
let router = module_router!().discover().store(store.clone()).build();
topcoat::serve(listener, router).await?;
store.shutdown().await;
```

- The **token** is created once on the tenant's *API keys* page of the dashboard and
  shown once. A key reaches its tenant's store and nothing else, as far as its scopes
  allow: `store:read` (read the catalog's streams: products, categories, stock,
  reviews, pages; run subscriptions over them) is all a storefront that only shows
  the catalog needs; one that sells also needs `store:checkout`, which reads what
  selling needs on top (how the shop takes payment and ships, discounts, offers,
  review links) and opens the dashboard's `/store/carts/*` and `/store/orders/*`
  endpoints, where the one cart or order whose id the storefront holds is answered
  and what the shopper does is written. Neither scope appends anything over the
  store API, and neither reads a cart, an order or an invoice series: those streams
  are every shopper's. Nothing else in the tenant's store is readable through either;
  a read naming another stream fails. No scope writes: only the dashboard appends to a
  shop's store, and every append over the store API is refused. Should an order reach
  the shop's store by other means than the checkout all the same, it spends nothing of
  the platform's: the platform's mail server writes to a shopper about an order, and
  the forwarder buys an order on AliExpress, only once Stripe says it holds the payment
  the order names, opened for that shop's cart.
- The **address** is one node's store API, or a `host:port` in front of several (a
  load balancer, a geo-routed name). A name is looked up again on every reconnect, so
  when a node goes away the storefront follows the name to one that answers; any
  node serves any tenant. Locally, `store.timada.localhost:4320` is Traefik's balancer over
  the cluster nodes' store APIs (`.docker/traefik/dynamic.yaml`).
- **TLS** is optional in the library and in the dashboard's `[store_api]` section; without
  it the token travels in clear text, so plain TCP is for trusted networks only.
- A store API **open to the internet** needs two things in front of it: TLS, where the
  nodes do not encrypt themselves, and a cap on the connections held at once. A node
  bounds what a connection costs before it has given its key: its first message is the
  key and at most 16 KiB, and a node holds at most 1024 connections that have not been
  accepted yet (16 MiB at worst), closing any further one as it arrives. It does not
  cap the connections it has accepted, one per replica of a storefront, and a crowd of
  silent connections that fills those 1024 places keeps storefronts from connecting
  while it lasts (a place is held 10 s at most; connections already accepted go on).
  The cap in front is therefore how many storefronts can be connected, and what keeps
  one address from taking every place.
- The **dashboard address** (`StoreConfig::api_url`, shown on the API keys page) is
  where a storefront sells: its cart, the request to pay and the order it becomes are
  answered one at a time by their id under `/store/carts/*` and `/store/orders/*`,
  since the key may read neither the carts nor the orders of the shop through the
  store API. It is also where a storefront hands in what comes with files (shoppers'
  reviews and their photos) and signs its shoppers in, over HTTPS with the same key.
  Without it the store shows the catalog and sells nothing, shows reviews but takes
  none (`Store::takes_reviews`), and nobody signs in (`Store::signs_shoppers_in`).
- The **local database** is opened as the dashboard opens its own: one Turso file
  (SQLite's format in a pure-Rust, in-process engine) opened for several writers at
  once, so the catalog copy, the cursor and the snapshots are written in transactions
  that run alongside the pages' reads and are run again should two writers change the
  same rows; nothing queues behind a lock. The copy is rebuilt from the store when
  lost. A `Turso` or a `timada_core::db::Db` converts too, for a test's in-memory
  database.
- `Store::connect` applies the library's tables to the local database
  (`timada_storefront::MIGRATIONS` and `migrate` exist for hosts preparing it themselves),
  connects and follows the catalog. A store that refuses the key fails it at once; a store
  that cannot be reached does not: the shop opens on the copy it has and the store is
  reached again after a growing delay (see below).

## What lives where

Events stay on the store. The app's database file holds the subscription cursor (key
`storefront/catalog`, prefixed by the store's work group), the projection snapshots, the
`storefront_products` rows (the gallery among them), the category tree
(`storefront_categories` and `storefront_product_categories`) and the published reviews
(`storefront_reviews`). Picture files are not
copied: they are loaded from the store's own address. One file per replica of the app: replicas never fence each
other out of the subscription, nothing accumulates on the store, and a restarted replica
resumes from its own cursor. The app asks the store for what is new every second, so a
change made on the dashboard shows on the shop within about a second.

If the store is away long enough for a pass of the subscription to give up, the
subscription goes on from the local cursor by itself after a growing delay (1 s to 30 s;
it is started supervised). Pages keep serving the rows they have.

## When timada is away

The catalog is the shop's own copy, so a dashboard (or a store API) that is down must not
take the shop down with it. Browsing goes on untouched. What goes through the dashboard
cannot: the cart, the checkout, the account, a review, a message, a newsletter sign-up.
Every library call that reaches it then fails with `StoreUnavailable` instead of the
transport's own error, so the host tells an outage apart from a bug: `is_store_unavailable`
on a page's `topcoat::Error`, `is_unavailable` on a `Store` method's `anyhow::Error`. The
refusal code `STORE_UNAVAILABLE` (`store_unavailable`) names it beside the dashboard's own
codes, for a page wording it.

What counts as the dashboard being away: the HTTP connection failing, timing out or
breaking; a proxy in front of it answering 502, 503 or 504 with a page of its own (a load
balancer's "no available server"), or the dashboard answering 503 with no code for a
read its node could not confirm with the others; the store API not connected yet, or a
read on it failing. A 503 the dashboard itself wrote (`{"error":"writes_paused"}`, or
`{"error":"write_not_taken"}` for one write it did not take) is a refusal to show the
shopper, not this.

A shop started while the store API is away opens all the same: `Store::connect` logs a
warning, `GET {prefix}/status` answers 503 with `"connected": false` and
`"subscription": {"state": "connecting", ...}`, and the connection is dialled again in the
background after a growing delay; the catalog is followed from the local cursor once the
store answers. A key the store refuses still fails `connect` at once: nothing would ever
work. Refused only once the store answers (the shop had opened without it), it is no
longer tried: the status says `"state": "stopped"` with the reason.

The example shop (`storefront/`) shows the host's side: a request layer
(`app::indisponible::UnavailablePage`) rewrites a page that failed this way to
`/indisponible`, a page of the shop's own saying the feature is momentarily unavailable
(a 503, `Cache-Control: no-store`, `Retry-After`), with the catalog's menu and search
around it; the layout shows the cart drawer with a notice instead of an empty cart and
takes the account link as signed out; the account pages tell the shopper the dashboard is
away rather than sending them to sign in again.

## Reading the catalog

```rust
use timada_storefront::{ProductQuery, products, require_product, price};

let page = products(cx, &ProductQuery::default().page(2).search("mug")).await?;
for product in &page.items { /* product.name, product.slug, product.price() */ }
let product = require_product(cx, slug).await?;   // 404 when not published
```

`products` lists published products, 24 a page (`per_page`, at most 100). `search`
matches the name or the slug anywhere in a word, ignoring case and accents, through a
full-text index the subscription keeps beside the rows, so a search costs what it finds
rather than the size of the catalog. A search shorter than three characters is too short
for that index and reads the rows instead.
`product_by_slug` returns `None` for a draft, an archived product or an unknown slug;
`require_product` turns that into a 404.

A query also narrows and orders the list:

```rust
use timada_storefront::{ProductQuery, ProductSort};

ProductQuery::default()
    .in_category(category.id.clone())        // this category and everything under it
    .sort(ProductSort::PriceAsc)             // Newest (the default), PriceAsc, PriceDesc
    .exclude(product.id.clone())             // never this one
    .per_page(36)
```

`ProductSort::parse` reads the value a sort `<select>` posts (`newest`, `price_asc`,
`price_desc`), and `as_str` writes it back into a link. A product with no price sorts
last either way.

A product's and a category's page tell search engines what the merchant wrote for them
in the back office, and what the page shows a visitor where the merchant wrote nothing:

```rust
use timada_storefront::{category_seo, product_seo};

let seo = product_seo(cx, &product).await?;     // Seo { title, description }
let seo = category_seo(cx, &category).await?;
// <title>{seo.title}</title>, <meta name="description" content="{seo.description}">
```

`title` is the merchant's or the name. `description` is the merchant's, or the page's own
description on one line, cut at a word within 160 characters; it is empty when there is
neither, and the page then writes no `description` at all. Both are read apart from
`Product` and `Category`, so a listing and the menu do not carry them.

## For search engines

A sitemap and `robots.txt` name whole addresses, so the library is told where shoppers
reach the shop (`StoreConfig::public_url`, the storefront's `PUBLIC_URL`); without it
`absolute_url` returns the path alone. Which address a product or a category has is the
host's, so the library reads the slugs off the local copy and writes the files, and the
host serves them at routes of its own:

```rust
use timada_storefront::{Sitemap, SitemapIndex, absolute_url, robots_txt,
    sitemap_categories, sitemap_pages, sitemap_parts, sitemap_products};

// /sitemap.xml: an index of the files below.
let mut index = SitemapIndex::new().sitemap(&absolute_url(cx, "/sitemap-pages.xml"));
for part in 1..=sitemap_parts(cx).await? { /* index.sitemap(…?part=N) */ }
// One file of products: at most SITEMAP_PRODUCTS (10,000), oldest first.
let mut file = Sitemap::new();
let paths = paths(cx).await?;                          // see "Addresses"
for product in sitemap_products(cx, part).await? {
    // Its default address: under its main category.
    if let Some(path) = paths.filed(&product.categories, &product.slug) {
        file = file.url(&absolute_url(cx, &path), Some(product.updated_at));
    }
}
let xml = file.xml();                                  // serve as SITEMAP_CONTENT_TYPE
let txt = robots_txt(&absolute_url(cx, "/sitemap.xml"), &["/cart", "/checkout"]);
```

`sitemap_categories` gives the live categories, `sitemap_pages` the published pages of
the shop and `sitemap_articles` the blog's published articles (the 10,000 most recent),
each with its slug and when it last changed, which becomes `<lastmod>`.
Products are listed in the order of their ids, so a product stays in its file while
others are added after it. Everything is read off the local copy and answers while the
dashboard is away.

The storefront serves `/robots.txt`, `/sitemap.xml`, `/sitemap-pages.xml` (the home,
the catalogue, the support page, the categories, its own pages once published, the
blog and its articles once it has one) and
`/sitemap-products.xml?part=N`. It keeps crawlers out of what a shopper does rather than
reads (`PRIVATE_PATHS` in `storefront/src/app/sitemap.rs`: the cart, the checkout, the
account, orders, the search…), at the address of each language the shop is read in
(`Languages::in_every_language`: `/cart` and `/en/cart`), and out of filtered listings, and marks those same pages
`<meta name="robots" content="noindex">`, as it does a listing sorted another way. A
page further down a listing (`page=`) stays open: it has products of its own.

### The head of a page

What a page's `<head>` says beyond its title is the host's to write; the library gives
the content:

```rust
use timada_storefront::{ProductPageLd, SocialCard, absolute_url, breadcrumb_ld, json_ld,
    offer_terms, organization_ld, product_ld, website_ld};

let url = absolute_url(cx, &paths.product(&product).unwrap());   // the canonical address
let card = SocialCard { title: &seo.title, description: &seo.description, url: &url,
    site_name: "Acme", image: product.image().map(|i| i.url.as_str()),
    price: Some((1990, "EUR")) }.tags();                          // Open Graph and Twitter
let data = product_ld(&product,
    &ProductPageLd { url: &url, description: &seo.description, reviews: &reviews.items,
        terms: &offer_terms(cx).await? },
    |variant| format!("{url}?v={}", variant.id));
// <script type="application/ld+json">{json_ld(&data)}</script>
```

`SocialCard::tags` gives each tag with whether its key goes in `property` (Open Graph)
or `name` (Twitter); a price makes the card a product's, a picture makes it large.
`product_ld` writes a schema.org `Product` with its offer, or a `ProductGroup` with a
`Product` per variant on sale, each with its own offer at the address the closure gives
it. It carries `aggregateRating` only when the product has published reviews, and as
`review` the ones handed to it, which must be the ones the page shows.

Every offer also says what the shop says of delivery and returns (`offer_terms`, the
shop's shipping methods and return terms as the catalog subscription copies them):

- `shippingDetails`, one `OfferShippingDetails` per shipping method priced in the
  offer's currency: its price for that offer (nothing from the method's free
  threshold), a `DefinedRegion` per country it names, and the product's delivery time
  (its own, else the shop's default) as transit days, when there is one. A method that
  ships everywhere names no country and is left out;
- `hasMerchantReturnPolicy`, when the merchant stated return terms under Shipping: the
  window in days, by mail, free or at the buyer's cost, for the countries the shipping
  methods name. A shop whose methods name no country has nowhere to state it, and none
  is written.

The checkout does not read this copy: what a shopper pays for delivery stays the
dashboard's to say. `breadcrumb_ld`
takes `(name, address)` pairs from the home down, `organization_ld` and `website_ld`
name the shop on its home page (no rating there: a shop's rating of itself is ignored).
`json_ld` writes the JSON so that nothing in it can close the script.

The storefront's layout writes on every page a `<link rel="canonical">` to the page's
own address, the card, and the data the page hands it:

- a listing filtered, searched or sorted another way names the plain listing and is
  `noindex`; each page further down keeps its own address (`?page=N`) and canonical,
  reached by plain links;
- a product's page opens on one variant at `?v=<variant id>` (its price, its picture
  first, its values picked), which picking its values puts in the address bar
  (the page's script, `history.replaceState`) and the data gives as that variant's
  offer; the canonical stays the address without it;
- the data names the brand, the GTIN and the maker's part number where the merchant
  gave them (`product.brand`, `product.gtin`, `product.mpn`, and `gtin` / `mpn` on each
  `Variant`). An option the merchant said is a colour, a size, a material or a pattern
  (`ProductOption::kind`) is listed in the group's `variesBy` and written on each
  variant under that name (`"color": "Rouge"`); the other options stay free properties.
  The labels, the Google category and the audience are for a shopping feed only and do
  not reach the storefront's copy.
- a reduction: `product.compare_at_cents` (a product sold as is) and
  `variant.compare_at_cents` are the price to strike through, there only while above the
  price; `compare_at_with(&money)` writes it. The back office holds it to the lowest
  price of the thirty days before, so a storefront shows it as it is. The data gives it
  as the offer's `priceSpecification` (`StrikethroughPrice`).

### Cookie consent

Before a tag measures anything, the visitor is asked. The library holds the answer's
shape and what Google is told of it; the host keeps the cookie, as for every other:

```rust
use timada_storefront::{CONSENT_COOKIE, CONSENT_MAX_AGE_DAYS, Consent, ConsentMode,
    consent_script};

let answer: Option<Consent> = cookie(CONSENT_COOKIE).and_then(|v| Consent::parse(&v));
// first in the <head>, before any tag:
// <script>{consent_script(ConsentMode::Basic, answer)}</script>
if ConsentMode::Basic.loads(answer) { /* write the third party's script */ }
// on the banner's answer: keep Consent::ALL.cookie_value() for CONSENT_MAX_AGE_DAYS
```

A `Consent` has two purposes, `analytics` and `ads`. `consent_script` sets Consent Mode
v2's four signals to denied (for every visitor: the page does not know where its reader
is), then to the answer: `analytics_storage` follows the first purpose, `ad_storage`,
`ad_user_data` and `ad_personalization` the second. No answer is a refusal. Every tag
asks the same `Consent`: `ConsentMode::loads` before it writes a third party's script,
and the purpose it serves before it keeps anything of its own.

A shop picks one of two modes. `ConsentMode::Basic` loads nothing and sends nothing until
a purpose is allowed. `ConsentMode::Advanced` loads the tags with every signal denied:
they send pings without cookies, which Google models conversions from, and the script
adds `url_passthrough` and, while ads are refused, `ads_data_redaction`. Google asks an
advertiser for the four signals, not for a certified consent platform, so the shop's own
banner is enough.

The storefront asks at the top of every page until it is answered (`cookies.rs`):
"Tout refuser" and "Tout accepter" side by side, and "Choisir" for `/cookies`, where each
purpose has its box and which the footer links to so an answer can be changed. Each is a
plain form: no script is needed. The answer is kept six months in the `consent` cookie,
in the clear (`analytics.ads`, `analytics`, `ads` or `none`), and `CONSENT_MODE` in
`storefront/src/app/mod.rs` picks the mode.

### What brought a shopper

An order can keep where its shopper came from, for the merchant to see which campaign
sold. The library reads an arrival off a request and the host keeps it, within what the
visitor allowed:

```rust
use timada_storefront::{OrderSource, arriving_click, click_within, remember_click,
    source_within, SOURCE_MAX_AGE_DAYS};

// on each page asked for, once the visitor answered the banner:
if let Some(click) = arriving_click(cx).and_then(|click| click_within(click, consent)) {
    let source: OrderSource = remember_click(kept, click);   // keep SOURCE_MAX_AGE_DAYS
}
// at checkout:
Checkout { source: kept.and_then(|source| source_within(source, answer)), ..checkout }
```

An arrival (`Click`) is an address carrying a click id (`gclid`, `gbraid`, `wbraid`,
`fbclid`) or a campaign parameter (`utm_source`, `utm_medium`, `utm_campaign`, `utm_term`,
`utm_content`), or a page reached from another site (its address without the query, as
`referrer`); it also notes the path landed on and when. A page reached from the shop
itself, or typed in, is none. `remember_click` keeps the first arrival and moves the last.
`click_within` and `source_within` hold it to the consent: the click ids need `ads`, the
rest `analytics`, and no answer keeps nothing; an answer taken back drops what it no
longer covers.

The order keeps both arrivals (`OrderState::source`), and its page in the back office
shows them under "Where it came from", with the channel of each as `source / medium`:
the campaign's own words, else `google / cpc` for a Google Ads click, `facebook / fbclid`
for one Meta tagged, else the site it came from. The orders are counted by the last
arrival's channel (`timada_orders::orders_by_source`); an order whose storefront said
nothing counts apart.

The storefront keeps the source ninety days in a private cookie (`timada_storefront::browser`), reads
arrivals in a layer over every page but the checkout's (a bank's page sending the
shopper back is not what brought them; the page of the order they are sent on to
keeps no referrer either, `remember_arrival` dropping it on the page of an order the
browser placed: a browser keeps the bank's address across that redirect, and a
campaign on the address still counts), and has the banner's form carry the address it
sat on and the site the visitor came from: a visitor who lands from an ad and only then
accepts is still counted.

### The Google tag

The merchant sets the shop's Google tag up in the back office, under Google tag: the
Analytics measurement id (`G-…`), the Google Ads conversion id (`AW-…`), the labels of
the conversions (a sale, an item added to the cart, a checkout begun) and whether a
sale carries the buyer's details (Enhanced Conversions). The catalog subscription
copies it, and the library gives what a page writes:

```rust
use timada_storefront::{TAG_EVENTS_SCRIPT, google_tag, google_tag_head, purchase_events,
    tag_events_json};

let tag = google_tag(cx).await?;                                  // None: no tag set up
// in the <head>, after consent_script:
if let Some(head) = tag.as_ref().and_then(|tag| google_tag_head(tag, mode, answer)) {
    // <script async src={head.src}></script><script>{head.script}</script>
    let events = purchase_events(tag.as_ref().unwrap(), &order, answer);
    // <script type="application/json" data-tag-events>{tag_events_json(&events)}</script>
    // <script>{TAG_EVENTS_SCRIPT}</script>
}
```

`google_tag_head` is `None` while the visitor's answer holds the tag back in the shop's
consent mode: nothing of Google's is written then. `purchase_events`,
`add_to_cart_events` and `begin_checkout_events` give the events as the arguments of
one `gtag(…)` call each: the Analytics event (`send_to` the measurement id) when the shop
has one, and the Google Ads `conversion` (`send_to` `AW-…/label`) when it has a label
for it. A sale carries the order's total as its value, its currency, its lines, any
shipping and coupon, and the order's id as `transaction_id`, so Google drops a repeat.
With Enhanced Conversions on and advertising allowed, `user_data` goes first: the
e-mail address, the phone and the name hashed (hex SHA-256 of the normalized value),
the street, city, postal code and country as they are.

The events are written as data and sent by `TAG_EVENTS_SCRIPT`, which also leaves
`timadaTag(document)` for a script that fetched another page to show a part of it: the
cart drawer's hands it the page it fetched, so an item added without leaving the page
is counted too.

The storefront's layout writes the tag on every page (`timada_storefront::page_tags`). Three events go
through it:

- `add_to_cart`: the form's handler notes the item in a cookie, and the page the shopper
  lands on next tells it, once;
- `begin_checkout`: the checkout's page, each time it opens;
- `purchase`: the order's page on its first showing after the payment, and only then
  (the return from the payment notes the order in a cookie the page takes). A visitor
  who refused the cookies is not counted later either.

Only a fake of Google's script stands in the browser suite: whether Google Ads receives
and attributes a conversion is checked in Google's own tools (Tag Assistant, the
conversion action's diagnostics), with a real tag on a real shop.

### The Meta pixel

The merchant sets the shop's Meta pixel in the back office, under Meta pixel: the
pixel's id and, optionally, the Conversions API token of that pixel. The catalog
subscription copies the id (the token never leaves the dashboard), and the library
gives what a page writes:

```rust
use timada_storefront::{PIXEL_EVENTS_SCRIPT, meta_pixel, meta_pixel_head, page_view_event,
    pixel_event_id, pixel_purchase_event, tag_events_json};

let pixel = meta_pixel(cx).await?;                                 // None: no pixel set
if let Some(head) = pixel.as_deref().and_then(|id| meta_pixel_head(id, answer)) {
    // in the <head>: <script>{head}</script>
    let events = [page_view_event(&pixel_event_id()), pixel_purchase_event(&order)];
    // <script type="application/json" data-pixel-events>{tag_events_json(&events)}</script>
    // <script>{PIXEL_EVENTS_SCRIPT}</script>
}
```

Meta has no mode that runs without cookies, so `meta_pixel_head` is `None` until the
visitor allowed advertising, whatever the shop's consent mode: nothing of Meta's is
written for anyone else. The events are the arguments of one `fbq(…)` call each, with
the event's id last: `page_view_event`, `view_content_event` (a product's page),
`pixel_add_to_cart_event`, `initiate_checkout_event` and `pixel_purchase_event`. Their
content ids are the ones the Google tag's items carry: the variant's id, or the
product's when it is sold as is, which is the id of its item in the shop's feeds, so an
ad platform matches what a visitor saw to its catalogue. An item added to the cart is written in a script of its own,
`data-pixel-events="added"`: a script that fetched a page to show a part of it calls
`timadaPixel(page, true)`, which sends that one alone, not the page view the shopper
never had.

A sale is told twice, and counted once. The order's page sends `Purchase` with the
order's id as its event id. And when the checkout hands the order the shopper's
browser (`Checkout::browser`, from `checkout_browser(cx, answer)`: the `User-Agent`,
the pixel's `_fbp` and `_fbc` cookies and the page's address, `None` unless the shopper
allowed advertising), the dashboard sends the same sale to Meta's Conversions API under
the same id, if the shop gave a token: see `docs/architecture.md`. An order without a
browser is told to nobody from the server.

The storefront's layout writes the pixel on every page (`timada_storefront::page_tags`), and gives the
browser to the checkout only in a shop that has a pixel.

### An address that moved

A product renamed in the back office moves to the slug of its new name, and a page or
an article of the blog can be moved to another slug. The copy remembers the slugs each one left (twenty at most,
the oldest forgotten first), and an archived product's last one, so the host can answer
an old address with a permanent redirect instead of a 404:

```rust
use timada_storefront::{MovedProduct, moved_article, moved_page, moved_product,
    redirect_for};

match moved_product(cx, old_slug).await? {
    Some(MovedProduct::Product(slug)) => { /* 308 to the product's page */ }
    Some(MovedProduct::Category(slug)) => { /* archived: 308 to its category */ }
    None => { /* a 404 */ }
}
let page_slug = moved_page(cx, old_slug).await?;            // a published page's new slug
let article_slug = moved_article(cx, old_slug).await?;      // a published article's
let to = redirect_for(cx, "/products/blue-mug").await?;     // the merchant's own list
```

Ask only once the page itself found nothing: a slug something else took since belongs
to that thing. `moved_product` gives the published product that left the slug last; for
an archived one, the first live category it was filed under, and nothing when it has
none, when it is a draft or when it was deleted. `redirect_for` reads the list a
merchant keeps under **Redirects** in the back office, for the addresses of a shop moved
from another platform: an old path (no query, a trailing slash aside) and the path of
the shop it sends to. A redirect never leads to another one.

The storefront does this in one layer (the library's `MovedAddress`): a `GET` or `HEAD`
that ends in a 404 is looked up in the merchant's list, then as an article's address
(`/blog/{slug}`) or one of its own pages, then by its last part as a slug a product or a
category left, whatever is before it, and answered with a 308 to where the thing is
now, with the query it was asked with: the country an ad's link names
(`?country=GB`), the variant it shows and the click it counts arrive too. Each old address
goes to its own page, never all of them to the home, and they are kept for as long as
the product or the page is.

The same layer answers the addresses of a language the shop is no longer read in
(`Languages::left`), with a 307, as the language may be back. A country's own address
whose language stayed leads to the same page in it, still priced for the country
(`/en-gb/cats/collar` to `/en/cats/collar?country=GB`). A language that went whole
leads to the main language: to the product or the category its last part named, by the
slug its translation kept (the copy keeps a language's rows once it is taken off), else
to the same path, which the pages every language has answer (`/en/shop` to
`/boutique`). An address that names nothing there either is a 404 one step later. A
language the shop was never worded in stays a 404: the copy holds nothing in it
(`was_worded`), which is how it tells a language the shop left from one nobody chose.

## Addresses

A category's page is at the root, by its full path in the tree, and a product's under
the path of a category it is filed under, then its slug:

| | |
| --- | --- |
| a category | `/jeux-pour-chat/souris` |
| a product, under each category it is filed under | `/jeux-pour-chat/souris/souris-en-peluche` |
| a product filed nowhere | the host's (`/p/{slug}` in the storefront) |

A product filed under several categories is read under each: a listing links it under
the category whose page it is, so the address and the breadcrumb follow where the
shopper came from. Everything else (a search, the cart, the sitemap, a feed, a mail)
links its **default address**, under its main category, which its pages also name as
`canonical`. The main category is the one the merchant picked on the product's
Categories tab, else the first it was filed under (`Product::categories` lists them,
the main one first).

```rust
use timada_storefront::{Addressed, paths, resolve_path};

let paths = paths(cx).await?;              // every live category's path, in the request's language
paths.category(&category.id);              // Some("/jeux-pour-chat/souris")
paths.product(&product);                   // Some(".../souris-en-peluche"), None when filed nowhere
paths.under(&category.id, &product.slug);  // its address under that category
paths.filed(&line.categories, slug);       // the same default address, for a line of the cart

match resolve_path(cx, &paths, "/jeux-pour-chat/souris/souris-en-peluche").await? {
    Some(Addressed::Category(slug)) => { /* the category's page */ }
    Some(Addressed::Product { slug, category_id }) => { /* the product, read under that category */ }
    Some(Addressed::Moved(path)) => { /* a permanent redirect: a wrong parent, a category it is not in */ }
    Some(Addressed::Unfiled(slug)) => { /* a product with no path: the host's own route */ }
    None => { /* nothing: a 404 */ }
}
```

A slug names one thing: the catalog refuses a product's slug a category goes by and the
other way round, and a category takes none of the names the storefront keeps for its
own pages (`timada_catalog::RESERVED_SLUGS`) nor a language's code. In a request read in
another language each part of a path is the slug of that language; `paths_in(cx,
language)` gives another language's, for the `hreflang` links.

The router has no route for a path of any depth, so the storefront keeps its pages
routed at `/c/{slug}` and `/p/{slug}` and resolves a path in a layer
(the library's `Addresses`, told the two routes by `ROUTES` in `storefront/src/app/mod.rs`): a `GET` no fixed route answered is handed to the
page it names with topcoat's `rewrite`, carrying the category it was asked under. A
fixed route therefore always wins over a category of the same name. Asked for directly,
`/c/{slug}` and `/p/{slug}` of a filed product answer with a permanent redirect to the
path.

## Browsing the categories

```rust
use timada_storefront::{categories, category_hub, category_path, find_category,
    product_categories, related_products, require_category, require_category_in,
    search_categories};

let menu = categories(cx).await?;                     // live categories as trees
let node = require_category_in(&menu, slug)?;         // 404 when archived or unknown, no query
let category = require_category(cx, slug).await?;     // the same without a menu at hand
let crumbs = category_path(&menu, &category);         // its ancestors, read off the menu
let hub = category_hub(cx, &category.id).await?;      // guide, questions, products put first
let node = find_category(&menu, &category.slug);      // its node, with children and count
let hits = search_categories(&menu, "lit", 3);     // names containing it, accents aside
let also = related_products(cx, &product, 4).await?;  // same category, never itself
let near = nearest_on_sale(cx, slug, 8).await?;      // for a product off sale: what is near it
let filed_under = product_categories(cx, &product).await?;
```

`categories` returns `CategoryNode`s: the category, its children, and `product_count`,
which counts the published products of the whole subtree, so a top-level entry shows
everything below it. The count is worked out by the catalog subscription when a product
is filed, published or archived, or a category is moved, and stored on the category's
row, so building the menu on every page is one plain query. The same subscription keeps,
for each category, the products its page lists with the keys it sorts them by, so a page
of `in_category` with no search is read off an index in the order asked for, costing
its own size however large the store is, and its total is the stored count. `in_categories` is the narrower filter: products filed
directly under any of the ids, which is what related products use. An archived category
is in none of this; the products that were in it stay on sale.

`nearest_on_sale(cx, key, limit)` is for a product that is no longer on sale (a draft
again, or archived, as one its supplier stopped selling is): the published products of
the pages it was filed on, the nearest in price first, the newest first among those as
near. `key` is the slug it was asked by, or its id, which a cart line of it still
holds. `None` means the shop has no such product off sale (unknown, or on sale: its own
page shows it); an empty list, that nothing near it is on sale. The template sends a
product address that went off sale to `/p/{slug}/retire`, a page kept out of search
engines that shows them (a 404 as before when there is nothing near): the address under
its category (`/mugs/gone-mug`, the one cards, the sitemap and the feeds give) as well
as `/p/gone-mug`, since `resolve_path` names such a path `Addressed::OffSale` and
`Addresses` hands it to the product's route.

A cart line the cart cannot sell says why (`CartLineView::unsold`, an `Unsold`):
`SoldOut` (the product is on sale, none is left), `ShortOfStock` (fewer are left than
the line holds), `OffSale`, or `NotThisWay` (its option is gone, or it has no price in
the shopper's country). The template words the first two apart from « no longer on
sale », and links the nearest products only where the link leads somewhere
(`Unsold::has_nearest`): for a product off sale, by its id, and for one whose shelf is
empty, by its slug, where `/p/{slug}/retire` says it is out of stock and shows the
products filed with it that can be bought. A product that can be bought sends that
address back to its own page. Whether a product was ever on sale is not kept: the
address of a draft answers the same way, naming nothing of it.

`ProductSort::BestSelling` (`best_selling`) lists what sells best first: the dashboard
ranks each shop's hundred best sellers from the units it sold over the last thirty days
(`[best_sellers]`, every six hours), and the copy keeps each product's rank on the pages
that list it, so the order is read off an index as the others are. The products not
ranked follow, the newest first, which is the whole order of a shop that sold nothing
yet. The ranking says which products and in what order, never how many were sold. The
storefront lists a category this way unless the shopper picks another order; the whole
catalogue stays newest first.

`listing_filters` gives the options the merchant marked as filters in the back office
(under **Categories**; eight at most, in their order), or `None` while they never chose,
which leaves the choice to the host. Each is an option's name: `option_values` gives
the values a listing offers for it with their counts, and `with_option` narrows by one.
A name no option has is looked for among the facts of a product's table ("Matière"), so
a fact narrows a listing as an option does, its one value standing for the product; a
name that is an option on one product and a fact on another is one filter. Only the
facts on the list are counted, and a value longer than an option's may be (40
characters) is left out. When the list changes, the copy files its products again a few
hundred at a time: until it is through, a new filter counts the products reached so far.

The storefront offers the colour until the merchant chooses (`DEFAULT_FILTERS` in
`storefront/src/app/filters.rs`, with the library's `FilterPanel`), then theirs: a group of links an option, each under
the option's folded name in the address (`?taille=m&couleur=rose`). An option whose
name folds to a parameter the listing uses itself (`page`, `sort`, `q`…) is left out.
Every filter link is `rel="nofollow"`, a narrowed listing is `noindex` with the plain
one as its canonical address, and `robots.txt` keeps crawlers out of each option's
parameter. A filter people search for deserves a category of its own instead.

`category_hub` gives what the merchant set for the category's page beside its listing:
`guide_html`, the buying guide below the products (Markdown turned into cleaned HTML,
as a page's); `questions`, what shoppers ask and the answers, in the merchant's order;
and `pinned`, the products the page shows first. Of the products the merchant picked
(eight at most) it gives those the page lists (published, and filed under the category
or below it), in the merchant's order. The host shows them ahead of the listing and
leaves them out of it:

```rust
let mut wanted = ProductQuery::default().in_category(category.id.clone());
for product in &hub.pinned {
    wanted = wanted.exclude(product.id.clone());   // every page, so none comes twice
}
let page = products(cx, &wanted).await?;           // page.total leaves them out too
```

The storefront does so on the plain listing only: sorted another way or filtered, the
order is the shopper's. It shows the guide and the questions on a category's first
page, each question opening on its answer (`<details>`), with no `FAQPage` data:
search engines stopped showing it.

## The shop's own pages

The host decides which pages it has (legal notice, terms of sale, privacy, about us)
and where: each is a route of its own (the storefront serves `/mentions-legales`,
`/politique-de-livraison`, …) and its footer links to them. Their text is the
merchant's, written under `/t/{slug}/pages` (`timada-pages`) and read by slug: a
published page is copied into `storefront_pages`, and leaves it when unpublished or
deleted. The body is the merchant's Markdown turned into HTML on each read, raw HTML
shown as text, only the page's own pictures (from `STORE_MEDIA_URL`), and the whole
cleaned by an allow-list sanitiser.

```rust
#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    // A draft, or a slug the merchant has not written, is a 404.
    let page = timada_storefront::require_page(cx, "mentions-legales").await?;
    // page.title, page.html (cleaned), page.meta_title, page.meta_description
    …
}
let found = timada_storefront::search_pages(cx, "livrais", 3).await?; // [PageLink { slug, title }]
```

`meta_title` is the page's title unless the merchant set one for search engines, and
`meta_description` is theirs or the start of the text. `search_pages` matches a word of
the title or text that starts with the query, accents aside, titles first; the host
keeps the hits it has a route for.

## The blog

Articles are the merchant's too, written under `/t/{slug}/articles` (`timada-pages`):
informational content a shop ranks with beyond its categories, and that links into
them. A published article is copied into `storefront_articles`, and leaves it when
unpublished or deleted; the host decides where the blog is and how it looks.

```rust
use timada_storefront::{ArticleBlock, articles, has_articles, require_article};

let listed = articles(cx, page, 12).await?;   // the most recent first
// listed.articles: [ArticleCard { slug, title, summary, cover, published_at }]
// listed.page, listed.pages

let article = require_article(cx, slug).await?;   // a draft or an unknown slug is a 404
for block in &article.blocks {
    match block {
        ArticleBlock::Html(html) => { /* cleaned: write it unescaped */ }
        ArticleBlock::Product(slug) => { /* product_by_slug, then the host's own card */ }
        ArticleBlock::Category(slug) => { /* category_by_slug, a few of its products */ }
    }
}
// article.headings: [ArticleHeading { level, id, text }], for a table of contents
let linked = has_articles(cx).await?;        // whether a link to the blog leads somewhere
```

The body is the same Markdown as a page's, with two things more. Its `##` and `###`
headings carry an id each (`s-` then the heading's slug, numbered when two read the
same), listed in `headings` for a table of contents. And a line of its own reading
`[[product:blue-mug]]` or `[[category:mugs]]` names a product or a category of the shop
by its slug: the body comes cut there, so the host draws its own card in between. Only
a paragraph of the body itself counts (one quoted, listed or shown as code is text),
and a product no longer on sale is the host's to leave out.

A card's `summary` is the merchant's, or the start of the text; `cover` is one of the
article's pictures (an `Image`, as a product's), when the merchant picked one.
`published_at` is the day the article says it came out: the first time it was
published, unless the merchant gave another (an article brought from another blog
keeps its day; a day ahead is refused, and nothing is published on a schedule).
`meta_description` is the merchant's, else the summary, else the start of the text.

For search engines and shared links, `article_ld` gives the article as schema.org data
(`BlogPosting`: headline, dates, picture, the shop as author and publisher) and
`SocialCard::published_at` makes the card an article's:

```rust
use timada_storefront::{ArticleLd, article_ld};

let ld = article_ld(&ArticleLd {
    title: &article.title,
    description: &article.meta_description,
    url: &url,                          // whole addresses
    image: cover_url.as_deref(),
    published_at: article.published_at,
    updated_at: article.updated_at,
    publisher: "Ma boutique",
    publisher_url: &home,
});
```

The storefront serves the list at `/blog` (twelve a page; empty, it is `noindex`, out
of the sitemap, and the footer does not link to it) and an article at `/blog/{slug}`:
its day, summary and cover, a table of contents once it has two headings, and the
products it names as the shop's own cards (a category shows its four newest under a
link to it).

## The newsletter's pop-up

A merchant can have the storefront invite its visitors to the newsletter (under
**Newsletter pop-up** in the back office): what the pop-up offers, a sentence under it,
how many seconds a visitor is on a page before it opens, and whether it also opens as
they leave. `newsletter_popup(cx)` gives it while it is shown:

```rust
if let Some(popup) = timada_storefront::newsletter_popup(cx).await? {
    // popup.title, popup.text, popup.delay_secs, popup.on_leave
}
```

The dialog, its form and who has seen it are the host's. The storefront writes a closed
`<dialog>` into the pages a shopper reads (not the cart, the checkout or the account)
with the footer's form in it, and a script opens it after the delay, or when the pointer
leaves the page upwards. It opens once for a visitor and never for one who gave their
address: the `newsletter` cookie says `seen` once it opened and `in` once the visitor
signed up (from the pop-up, the footer, a confirmation link or their account), and a
page carries no dialog for a visitor who has it. It waits while the cookie banner still
asks its question, and never opens without JavaScript. The address is confirmed by mail
as from anywhere else; what the pop-up promises (a code, a guide) is the merchant's to
send, with an automation started by `subscriber.confirmed`.

## Languages

A merchant says which languages the storefront is read in (under **Languages** in the
back office): the main one, which the products, the categories, the pages and the
articles are written in on their own streams, and up to ten others they are translated
into. `shop_languages(cx)` gives them, `None` while the shop never set them:

```rust
if let Some(languages) = timada_storefront::shop_languages(cx).await? {
    // languages.main ("fr"), languages.others (["en", "de"]), languages.has("de")
}
```

The codes are ISO 639-1, from the one list every context shares
(`timada_core::languages::LANGUAGES`). A language taken off keeps its translations in
the store, out of use, for the day it comes back. Which address shows which language is
the host's.

What a product or a category says in another language is a stream of its own, one per
thing and language (`timada-catalog/Translation`), written from the product's
**Translations** tab and the category's **Translations** page: a name, the slug its
address goes by in that language, a description, the search engines' title and
description and, for a category, its buying guide and its questions. The catalog
subscription copies each into `storefront_translations`:

```rust
use timada_storefront::{TranslationKind, translated_slug, translation_of};

// What the product says in English, if it was worded there.
let english = translation_of(db, TranslationKind::Product, &product.id, "en").await?;
// Which product goes by `cat-tree` in English, as a translation says.
let id = translated_slug(db, TranslationKind::Product, "en", "cat-tree").await?;
```

A page and an article have theirs the same way (`timada-pages/Translation`, written from
their **Translations** pages in the back office, copied into
`storefront_text_translations`): a title, a Markdown body that may show the pictures of
the text it translates, the search engines' words and, for an article, its summary and
the slug its address goes by in that language. A page has no slug there: where a page is
remains the storefront's choice.

```rust
use timada_storefront::{TextKind, text_translation_of, translated_article_slug};

let english = text_translation_of(db, TextKind::Page, &page.id, "en").await?;
let id = translated_article_slug(db, "en", "choosing-a-size").await?;
```

A part a translation leaves empty is read in the main language, and so is a thing with
no translation, which goes by its main slug in every language. A slug is held once per
kind and language; a translation cannot take a slug that is another thing's main one.

The words the products share are worded once for the whole shop, not per product: the
name of an option (« Couleur »), a value it takes (« Rose foncé »), the label and the
value of a fact of a product's table. Each is a stream per language and word
(`timada-catalog/Word`, case aside), written from the **Options and facts** card of any
product's Translations tab that carries the word, and copied into `storefront_words`.
A request read in another language gets them where the library's readers return them:
`ProductOption::display_name` and `display_value`, a product's `attributes`, the labels
of `option_values`, a cart line's `variant_label`. A filter's name stays the main
language's, which its values are looked up by; `worded(cx, name)` gives what the visitor
reads for it. An order keeps the variant's values in the language it was placed in, as
it keeps the product's name.

Two more short texts have a wording per language. A product's translation says what each
of its pictures shows (`AltsSet`, a field per picture on the Translations tab): the
readers return `Image::alt` in the language of the request. And a shipping method is
named per language (`timada-orders/ShippingNames`, one stream per language, written from
the Shipping page and copied into `storefront_shipping_names`): `cart(cx)` names its
`shipping_options` in the language of the request, and an order keeps the name of the
language it was placed in.

The bar's messages and the newsletter pop-up are worded per language too
(`timada-pages/ShopWording`, one stream per language, written from a card per language
on the Announcements and the Newsletter pop-up pages, copied into `storefront_wordings`):
`announcements(cx)` and `newsletter_popup(cx)` answer in the language of the request,
and in the main one for what has no wording there.

### A language worded for a country

A shop may also be read in a language as one country reads it: English for the United
Kingdom (`en-gb`), German for Switzerland (`de-ch`). The merchant adds each under
**Languages**, up to twenty; `ShopLanguages::countries` lists them. One may be of the
main language (`fr-be` beside `fr`), or of a language the shop is not read in alone
(`en-gb` and `en-us` without `en`).

Each is one more set of addresses, under its code: `/en-gb/…`. It names the pages as
its language does (`/en-gb/shop`), and a product, a category or an article goes by its
language's slug there: a country has no slug of its own. The page says which country it
is for (`<html lang="en-GB">`, `hreflang="en-GB"`, `timada_storefront::hreflang(code)`),
and each has its own sitemap files (`/en-gb/sitemap-pages.xml`).

A country says only what it says differently. Its translations are the same streams as a
language's, kept under the code, and every part left empty, the name among them, is read
from the language's translation, then from the main wording. The shared words, the
shipping methods' names, the bar's messages and the pop-up follow the same rule. The
storefront's copy holds what a country reads in one row (the country's parts over the
language's, written again whenever either changes), so `translation_of(db, kind, id,
"en-gb")` and every reader of a request at `/en-gb/…` give it whole. Such a row may have
no name and no slug, for a country worded where its language is not: the readers then
keep the main ones.

The host's own sentences follow the locale, `en-GB` at `/en-gb/…`, which reads `en`'s
for every sentence it has none for: a folder `l10n/en-GB/` holds only the sentences
that differ, and none is needed.

A country's address is priced for that country ([markets](markets.md)): one address,
one price, whatever the browser kept. `Speaking::country()` gives it.

A link a merchant writes with its language in a text (`/en/shop` in an English page)
is left an address: at `/en-gb/…`, which reads the same text, it stays under the
country's (`/en-gb/shop`), and a link under another language of the shop leads where it
says. Every other path of a text is the base language's, turned as the page's own links
are.

## Announcements

The short messages at the top of the shop ("-10% maintenant avec le code BIENVENUE10")
are the merchant's too, written under `/t/{slug}/announcements`: up to ten, each shown or
hidden, within an optional window, in the order the merchant set. The shown ones are
copied into `storefront_announcements`; `announcements` keeps those whose window is open
at the time of the request, so a message starts and stops on time with no event to wait
for. A message is one line with `**bold**` and at most one `[link](/path)` to a page of
the shop or an `https://` address; its `html` is escaped, everything else is text.

```rust
let live = timada_storefront::announcements(cx).await?; // [LiveAnnouncement { id, html }]
```

The storefront shows the first without JS and the others in turn with it, holding on
hover, focus or its Pause button.

## What a product varies by

```rust
let Some(range) = product.price_range() else { return };
range.label();                      // "22.90 €", or "22.90–24.90 €"
range.varies();                     // whether a shopper's choice changes the price

for option in &product.options { /* option.name, option.values */ }
for variant in &product.variants { /* variant.price(), variant.sku, variant.image_id */ }
product.variant(&picked);           // the variant those (option id, value) pairs name
for fact in &product.attributes { /* fact.name, fact.value */ }
```

`product.price()` is `price_range().label()`: one amount when nothing varies, a range
when it does. `options` is empty for a product that does not vary, and then `variants`
is too. `Variant::value_of` and `Variant::matches` are what a page needs to light up
the right row as a shopper changes the menus.

`product.left(variant_id)` says how many are left of the product (`None`) or of one
variant, and is `None` itself when the shop does not count it. `product.in_stock` is
false once everything counted is gone, and `is_sold_out(variant_id)` marks one sold-out
row; a page disables its add button then.

`ProductSort::PriceAsc` orders by the cheapest a product can be and `PriceDesc` by the
dearest, so a sorted list reads the way a shopper expects.

## Pictures

A product carries `images`, in the order the merchant put them; `product.image()` is
the first, which is what a listing shows. The store keeps each picture in two WebP
sizes, and an `Image` knows both: the page rendition (`url`, `width`, `height`; at most
1200 px on its longest side) and the listing one (`thumb_url`, `thumb_width`,
`thumb_height`; at most 400 px), with its `alt`. A review's photos (`ReviewPhoto`) come
the same way.

Those addresses are only absolute once the host passes
`StoreConfig::media_url("<picture address>")`, taking the value from the tenant's API
keys page. Without it a picture keeps the bare paths below that address
(`400/<id>.webp`, `1200/<id>.webp`), which suits a host serving the files itself. The
context helpers fill the addresses in; a host reading rows directly with
`published_products` calls `Product::fill_urls(media_url(cx))` itself.

## The two components

```rust
price(product: &product, attrs: attributes! { class="price" })
product_image(image: &photo, attrs: attributes! { class="thumb" })
product_image(image: &photo, large: true, attrs: attributes! { class="photo" })
```

They render `<span data-price class="price">12.50 €</span>` and an `<img data-image
src alt width height loading="lazy" decoding="async">`: the listing rendition by
default, which is what a card, a menu or a cart line shows; with `large: true` the
page rendition, with a `srcset` naming both so a phone takes the small one (`sizes`
may be passed in `attrs`; it defaults to the viewport up to 1200 px). The library ships no other
markup and no CSS classes (a host's Tailwind build does not scan a dependency anyway):
everything a page shows is the merchant's own `view!` around `Product` values.

## How amounts are written

Every amount a person reads — the `price` component, a cart's totals and what a
discount takes off, a shipping option's price, an offer's price, the VAT estimate, an
order's total in a shopper's history — is written by one `MoneyFormat`. The default
is the locale-neutral `12.50 €`, and `Free` for shipping that costs nothing. A host
whose pages write prices their own way hands that way in once, and the library
follows it everywhere:

```rust
let config = StoreConfig::new(addr, token)
    .money(MoneyFormat::new(|cents, currency| my_money(cents, currency)).free("Offerte"));
```

The views carry the format (`cart.total()`, `option.price()`, `estimate.amount()`),
so a page never formats a total itself; `money(cx)` hands it to a page that formats
cents of its own, and `Product::price_with(money(cx))` writes a product's price with
it. The storefront passes its `12,50€` formatter this way.

## Cart and checkout

(Setting up payments and testing them with Stripe's test mode: `docs/payments.md`.)

With a key holding `store:checkout`, a page sells as well as shows. Carts and orders
are not copied locally: each call writes to the store and reads back from it, so a
page shows its change at once, and a cart's prices come from the products in the
store, so the total a cart page shows is what the payment charges. The local copy
only adds each line's slug and picture.

Paying goes through the dashboard, which holds the merchant's payment provider
account (Stripe): a storefront asks to pay, the dashboard opens a payment and hands
back what the provider's card form needs, the shopper's browser confirms it with the
provider, which holds the money on the card, and the provider tells the dashboard.
The order exists only then, `Authorized`; it is `Paid` once the money is taken, at
once for goods the shop holds, once the supplier has them for goods it buys after the
sale (`OrderState::supplier`). A method that cannot hold money (iDEAL, Bancontact,
TWINT…) takes it when the shopper pays: its order is `Paid` from its first write,
and what would give a hold back refunds instead (`docs/payments.md`, *Methods that
take the money at once*). A storefront never creates an order, and its key
cannot.

```rust
use timada_storefront::{add_to_cart, cart, start_payment, order_of_cart, Checkout};

// The first add makes the cart; keep its id (a cookie, typically).
let cart_id = match add_to_cart(cx, current_id.as_deref(), &product.id, variant_id, 2).await? {
    Ok(cart_id) => cart_id,
    Err(refusal) => return show(refusal.code()),   // e.g. "variant_required"
};
let view = cart(cx, &cart_id).await?;              // lines, total, unavailable lines
let method = view.shipping_options_to(&shipping.country).next();   // None: free shipping
let session = start_payment(cx, &cart_id, Checkout {
    email, shipping, note,
    shipping_method: method.map(|m| m.id.clone()),
    expected_total_cents: Some(view.total_with(method)),   // the total the shopper saw
    language: shopper_language(cx),                        // the address's, else the browser's
    ..Default::default()
}).await?;
// Ok(session): confirm with Stripe using session.client_secret; confirmPayment
// returns the browser to your page, which waits for order_of_cart(cx, &cart_id).
```

The payment form can show before any payment is open, with the cart and the
address on one page: `payment_setup(cx)` gives the provider and the merchant's
publishable key (`None` while the shop takes no payments), enough for Stripe's
Payment Element in its deferred mode (`elements({ mode: "payment", amount,
currency, excludedPaymentMethodTypes: payments_left_out().split(",") })`: the
payment asks method by method that the money be held, which the form has no
word for, so no `captureMethod` is given; the methods the dashboard leaves out
of the payment are left out of the form too). On submit, call
`elements.submit()`, then `start_payment`, then `confirmPayment` with the client
secret it returned. A page made up to v0.3.2 gives `captureMethod: "manual"`,
which no longer agrees with the payment: the template's README (*What a release
asks of your own pages*) says what to change when the shop takes a later
release. The dashboard copies the key
into the tenant's store whenever the merchant changes the Stripe settings.

- Every call returns `Result<Result<T, OrderError>>`: the outer error is the store
  failing (`?` makes it a 500), the inner one a refusal to word for the shopper;
  `OrderError::code()` gives a stable code for a URL. The same calls exist as `Store`
  methods for code outside a request.
- `add_to_cart` starts a new cart when it is given none, or one already ordered,
  dropped or unknown: the dashboard drops a cart nobody touched for a while
  (`[carts] idle_days`, 30 days by default) once nothing about it can move money
  any more. A cart starts with its first item, checked first, so a refusal leaves
  no cart behind. `set_cart_quantity` (0 removes the line) and `remove_from_cart`
  change a line.
- The dashboard lets each visitor, and each key, start only so many carts within a
  window (`[store]` `carts_per_ip`, `carts_per_key`; 30 and 5000 an hour by default,
  held across its nodes): past it, `too_many_carts`, and no cart is started. A
  start refused for its item counts too: the limit is checked before the store is
  read. A shopper keeps the cart of their first add, so this holds back visitors
  that keep no cookie. `add_to_cart(cx, …)` reports the request's client address
  (`X-Shopper-IP`), so behind a reverse proxy the host must trust it
  (`.trusted_proxies(…)` on its router), or all its shoppers share one address and
  soon start no more carts. `Store::add_to_cart` takes the address itself.
- A product that sells variants needs one (`variant_required`); one cart is one
  currency. A line whose product went off sale, or that wants more than is left
  (`out_of_stock`), shows in `CartView::unavailable`, and checkout waits until it is
  changed.
- `start_payment` waits up to fifteen seconds for the dashboard's answer. A refusal is
  `OrderError::PaymentRefused`: `price_changed` when the total moved since the page
  showed it, `product_unavailable`, or `payments_unavailable` when the merchant has set
  up no payments, the provider failed or nobody answered. `payment_session` reads an
  open payment back by its request id for the page after the redirect.
- Each `CartLineView` carries its `tax_category`. `CartView::vat_estimate(country)`
  gives the VAT the total includes when shipped there (`VatEstimate::label()` reads
  `VAT FR 20%`), or `None` where it holds none (outside the EU, a seller exempt of
  VAT). The dashboard sends the seller's VAT standing with the cart, so the estimate
  takes the rates its invoice would: the country's own for a company in the One-Stop
  Shop, the United Kingdom's for one registered there, and for one with the Import
  One-Stop Shop the buyer's country's on the goods sent from outside the EU (none
  in a parcel of them worth more than 150 €, taxed when it is imported). Goods taxed
  in two countries name both (`VAT FR + DE`). It is an estimate for display, of a
  sale under the EU distance-sales threshold whatever its currency: the invoice
  decides, from the year's sales abroad (one in another currency counted at the
  day's euro rate), the postal code and a buyer's VAT number too.
  `CartView::taxed_at_delivery(country, shipping)` says whether the shopper is asked
  for VAT and customs duty when the parcel arrives, on goods the total holds none
  for (#1094): goods sent from outside the EU worth more than 150 € from a company
  with the Import One-Stop Shop, or a parcel to Great Britain worth more than 135 £
  from a company registered there. The template's checkout says so under the total
  (`checkout_tax_at_delivery`, `[data-checkout-at-delivery]`), for the country and
  the shipping method picked, without a word of where the goods leave from; the
  order's confirmation says it again (`taxes_at_delivery`).
- The order (`order_of_cart`, `order`) arrives once the provider told the dashboard the
  shopper confirmed the payment, usually a second after the browser comes back; for
  goods the shop holds, its money is taken a moment later (`status` `Paid`). Its
  `reference` (`K7Q4-MZP2`) is what a shopper quotes.
- `cancel_order(cx, order_id)` is the shopper cancelling it, while
  `OrderState::cancellable_by_shopper()` holds: an order of goods a supplier buys once
  it is placed, and the supplier not asked yet. The hold goes back, nothing is charged,
  a discount code's use returns. An order paid with a method that cannot hold money
  (iDEAL, Bancontact) is `Paid` from the start and cancelled the same way: what was
  taken is refunded, which takes days, so word the button and what follows it by
  `OrderState::is_paid()`. Once the shop is buying the goods the dashboard refuses
  (`order_in_preparation`). Offer it only on an order the shopper holds, as for
  reviews.
- A payment confirmed after what the checkout held went to someone else makes no
  order and goes back (`payment_outcome` answers `PaymentOutcome::GivenBack` with a
  code to word). `payment_returned_*` codes say a hold went back, nothing charged;
  `payment_refunded_*` codes (`given_back_code`, from `ReturnedPayment::refunded`) say
  the money had been taken and comes back by a refund, days later: say so, and how
  long it may take. A storefront built on an earlier library reads those as
  `payment_returned_*`.
- `answer_replacement(cx, order_id, &ReplacementReply)` is the shopper answering the
  offer the shop made for goods its supplier no longer has (`OrderState::replacement_offers`,
  each with the goods it is about, up to three `choices` and `answer_before`; show them
  while `OrderState::may_replace()` holds). The reply names the goods and the choice
  taken, or no choice for the money back. A product taken replaces the goods' lines,
  as many, at its price and never more than they cost
  (`ReplacementChoice::unit_for`); the money back takes them out of the order, which
  is cancelled when they were all it held. While the money is only held, nothing was
  charged yet either way, and the payment is taken later for what the order is then
  worth. On an order already paid (`OrderState::replaces_paid()`) the total stays
  what was charged: a cheaper product refunds the difference, the money back refunds
  the goods (`OrderState::replacement_back_cents` says how much), and a dearer
  product moves no money. `OrderState::replacements` keeps what was answered.
  Refusals: `no_replacement_offered`, `replacement_expired` past `answer_before` (an
  order whose money is held is then cancelled, nothing charged; a paid one has those
  goods refunded and the rest goes on), `refund_pending` while another refund of
  the order is on its way, `not_replaceable`, and `out_of_stock` for a choice the
  shop has too few left of by the time it is taken (the offer stands: another
  choice, or the money back). The template's order page
  shows the offer and both answers; like cancelling, offer it only on an order the shopper holds.
- Shipping: when the merchant set up shipping methods (`/t/{slug}/shipping`),
  `CartView::shipping_options` lists them, priced for the cart (`amount_cents` is 0
  once the goods, less any discount, reach a method's free-above threshold), and
  `shipping_required` is true. The shopper picks one that ships to their country
  (`ShippingOption::ships_to`, `CartView::shipping_options_to`) and the checkout names
  it in `Checkout::shipping_method`; the total is `CartView::total_with(option)` and
  `vat_estimate_with(country, option)` adds shipping's VAT, at the rates of the goods.
  A missing method, one that does not ship there or one removed since is refused with
  `shipping_unavailable`. A shop without methods ships for free and takes none. The
  storefront's checkout offers the countries its methods name, whichever they are,
  by their names in the visitor's language (`checkout/countries.rs`); a method that ships everywhere,
  or a shop without methods, offers the 33 it lists first.
- A cart takes one discount code: `apply_discount(cx, &cart_id, code)` (an unknown
  code is refused at once, `discount_unknown`) and `remove_discount`. `CartView` then
  has `subtotal_cents`, `discount` (what the code takes off) and `total_cents`; a code
  that takes nothing off right now (deactivated, outside its dates, an amount in
  another currency) stays on the cart with the reason in `discount_refused`.
  `start_payment` refuses such a cart with that code instead of charging full price,
  and also refuses `discount_exhausted` (a capped code has no use left) and
  `discount_already_used` (a code good once per e-mail). The use is held while the
  shopper pays and spent by the order.
- Checkout offers: the merchant may offer one unit of a product (or of one variant) at
  a lower price while the cart meets the offer's conditions (`/t/{slug}/offers`: it
  holds another product, the rest of it is worth a minimum, between two days).
  `CartView::offers` lists the ones the shopper may add (`OfferView`: the product and
  variant, `heading()`, `price()` and `offer_price()`, the slug and picture); adding the
  item with `add_to_cart` is all it takes. The cart then prices one unit of that line at
  the offer (`CartLineView::offer`), the other units at full price, and the order holds
  that unit as a line of its own, so the invoice bills what it cost. A discount code
  comes off the total with the offer. An offer that ends, or whose conditions stop
  holding, prices nothing any more: a payment for the total shown before is refused
  with `price_changed`. The storefront shows them as "Exclusive offer" cards above the
  checkout's payment, whose Add buttons post to `/cart/add` with `back=checkout`.
- Who a shopper is, and which orders a browser may look at, is the host's call: the
  library hands out any order by id. The storefront keeps the cart id, the payment in
  progress, the browser's orders and its last address in private cookies.

### The province and the city's lists

AliExpress refuses an address not on its own lists, which ship with the dashboard, so
a form can offer them, in every shop: `timada_storefront::places(cx,
country, postal_code, province)` answers the country's `provinces`, the `province`
the postal code names, and the `cities` of the province asked for, else of that one,
each with its `towns`. Put the last place picked in the address's city, and let the
shopper type it for a province without cities or for the city `Other`. All are empty
when the form should ask for nothing: a country without a list, or a postal code
under France that means an overseas department, which `delivery_country` then names
(`MQ`). Where the postal code names the province, `postal_code_awaited` says it is still
too short: ask for it first, and for the province only if `province` stays empty. Put
the pick in `ShippingAddress::work_group`. See
[aliexpress-provinces.md](aliexpress-provinces.md).

## Reviews

A buyer reviews a product from the page of an order they placed: 1 to 5 stars, an
optional title, a text of 10 to 2000 characters and up to three photos.

```rust
use timada_storefront::{PhotoUpload, ReviewDraft, review_of, reviews_of, submit_review};

// The order page: where each product's review stands, or a form.
let mine = review_of(cx, &order_id, &line.product_id).await?;   // Option<ReviewState>
let outcome = submit_review(cx, &order_id, &product_id, ReviewDraft {
    rating: 4,
    title: Some("Lovely mug".into()),
    body: "Holds a big tea and keeps it warm.".into(),
    photos: vec![PhotoUpload { file_name, bytes }],
}).await?;                                                       // Err(refusal) to show

// The product page: published reviews, newest first, ten a page.
let reviews = reviews_of(cx, &product, page).await?;
product.rating();          // Some(4.5) once it has a published review
product.review_count;
```

- The library knows nothing of who is who: offer the form only on an order the
  shopper holds (the storefront checks its own cookie, as for the order page). The order
  must be paid (its money taken, not only held) and not cancelled and hold the product;
  one review per product and
  order. It is signed with the first name and initial the order was shipped to.
- A review goes to the dashboard (`POST /store/reviews` at the dashboard address)
  with its photos, which the dashboard checks and keeps like product pictures. A key
  needs `store:checkout`. Refusals come back as codes to word in the shop's language
  (`ReviewRefusal::code`: `review_invalid_body`, `review_invalid_photo`,
  `review_already_reviewed`, …).
- Nothing shows until the merchant publishes it in the dashboard; a rejected review
  leaves the shop for good, photos included. `review_of` reads the store, so the
  shopper sees their review waiting at once, and the reason if it was rejected.
- `recent_reviews(cx, n)` gives the shop's latest published reviews, for a checkout
  or home page.
- Every `Product` carries `review_count` and its average (`rating()`, or
  `rating_stars()` for whole stars); `ProductSort::TopRated` puts the best rated
  first and products with no review last. `stars(n)` writes `★★★★☆`.

## Shopper accounts

A shopper account belongs to the shop. There is no sign-up and no password: the
shopper asks for a code, the dashboard mails it from the shop's name, and the first
code they enter creates the account. The library hands back a token for the host to
keep in its shopper's browser; it never keeps one itself.

```rust
use timada_storefront::{
    delete_account, request_sign_in_code, save_address, shopper, shopper_orders, sign_in,
    sign_out, sign_out_everywhere_else,
};

request_sign_in_code(cx, &email).await?;           // Ok(()) or a ShopperRefusal
let signed_in = sign_in(cx, &email, &code).await?; // Ok(ShopperSignIn { token, expires_at })
// keep signed_in.token in a private cookie, then on each request:
let me = shopper(cx, &token).await?;               // Option<Shopper>: email, addresses
let orders = shopper_orders(cx, &token).await?;    // Ok(Vec<ShopperOrder>), newest first
save_address(cx, &token, &shipping).await?;        // Ok(address id)
sign_out(cx, &token).await?;
sign_out_everywhere_else(cx, &token).await?;       // every other browser; this one stays
delete_account(cx, &token).await?;                 // its key is destroyed, sessions go, orders stay
```

- The codes, the sessions and the addresses go through the dashboard
  (`/store/shoppers/*` at the dashboard address), with a key that allows
  `store:checkout`. `shopper` asks the dashboard too (`GET /store/shoppers/me`), one
  call per request: the store holds a shopper's e-mail and addresses only sealed
  under a key of theirs that the dashboard keeps, and destroys when the account is
  deleted. Without a dashboard address, nobody is signed in.
- A refusal is a `ShopperRefusal` to word for the shopper: `wrong_code`,
  `code_expired`, `too_many_attempts` (five wrong codes), `code_recently_sent` (one a
  minute), `too_many_requests` (see below), `invalid_email`, an address refusal
  (`invalid_country`, …), `too_many_addresses` (ten are kept), or `signed_out`
  (`is_signed_out()`) for a token that no longer signs anyone in: forget it.
- A shopper's orders are every order placed with their address, guest ones too, read
  from the dashboard's order list, so one paid a second ago may still be missing. A
  host may show an order to the shopper signed in with its e-mail address
  (`order.email == shopper.email`).
- The dashboard holds each API key, and each shopper's address at a shop, to a number
  of codes within a window (`[store]` in its configuration; 100 and 10 per 10 minutes
  by default, held across its nodes): past it, `too_many_requests`, and no mail goes
  out. `request_sign_in_code(cx, …)` reports the request's client address
  (`X-Shopper-IP`), so behind a reverse proxy the host must trust it
  (`.trusted_proxies(…)` on its router), or all its shoppers share one address.
  `Store::request_sign_in_code` takes the address itself.
- `request_sign_in_code(cx, …)` also reports the shopper's language
  (`language=fr`), which `shopper_language(cx)` gives, for `Checkout::language`, the
  newsletter sign-up and a message to the shop too: the language of the address in
  a shop read in several (the host carries an `AddressLanguage` in the request's
  context, beside `ReadIn`), else the primary subtag of the browser's
  `Accept-Language` (`request_language(cx)`). The dashboard keeps the language on the order and
  mails the shopper in it when the shop has that wording, else in the shop's
  default language (see [mail](mail.md)). `Store::request_sign_in_code` takes the
  language itself, as its third argument.
- A session lasts 30 days. Saving an address it already keeps moves it first.
- Deleting an account forgets its addresses and ends every session, the caller's
  too: forget the token, and anything else the browser keeps about the shopper. The
  orders placed with the address stay with the shop (and in the shopper's next
  account, if they sign in again with it).

## Contact form

A shop's contact form sends a message to the merchant's back office, where it waits
under *Messages* until answered (from the merchant's own mailbox) and marked handled.
The library hands it to the dashboard and keeps nothing.

```rust
use timada_storefront::{MessageDraft, send_message, takes_messages};

if takes_messages(cx) {                          // the host gave the dashboard's address
    let sent = send_message(cx, MessageDraft { first_name, last_name, email, body }).await?;
    // Ok(message id), or Err(MessageRefusal) with a code to word
}
```

- The message goes to the dashboard (`POST /store/contact` at the dashboard
  address) with a key that allows `store:checkout`, the visitor's address (as the
  host's trusted proxies report it) and their language (`shopper_language(cx)`), so
  the merchant answers in it.
- A refusal is a `MessageRefusal` to word for the visitor (`code()`):
  `message_invalid_name` (a first and a last name, 80 characters at most each),
  `message_invalid_email`, `message_invalid_body` (10 to 4000 characters),
  `too_many_requests` (the dashboard counts messages per visitor and per key within
  `[store]`'s window), `writes_paused` or `write_not_taken`. The limits are exported
  (`MIN_MESSAGE_LEN`, `MAX_MESSAGE_LEN`, `MAX_MESSAGE_NAME_LEN`).

## Automated mails

Every mail an automation scenario sends a customer (see `docs/automations.md`)
ends with a link to the storefront's `/emails/opt-out/{token}`. The page asks for
one click (a mail scanner opening it stops nothing), and the button, like a mail
client's one-click unsubscribe (`List-Unsubscribe-Post`, a POST to the same
address), hands the token back with `stop_automated_mails(cx, token)`
(`POST /store/automations/opt-out`, a key allowing `store:checkout`): `true` once
the address stops getting them, `false` for a link that does not check out. The
token carries no address and needs nothing stored. The storefront has
the page (`storefront/src/app/emails/opt_out/token`).

## What a released storefront reads

A shop is built on the library at a release's tag and is not rebuilt when the
dashboard is. Up to v0.3.2 its one subscription loads each stream it follows whole, with
a projection that fails on an event it does not know: one more event on such a stream
stops every shop built on those releases, for good, at that event. A later library
passes over such an event and says so in its status (`passed_over`): it reads each
stream with the write model's handlers and without its check that every event is known
(`product_reading()` beside `product_projection()`). That is a net, not a licence: what
the event says is missing from the shop until it is rebuilt, and an event that changes
what the others mean (a new way to withdraw a product) would leave the page wrong.

So a stream a storefront's key reads (`catalog_reads()` in
`dashboard/src/read_only_store.rs`) never gains an event once a release holds it. What
is new goes in a stream of its own, which an earlier shop never asks for:

| What | Its own stream | Beside |
|---|---|---|
| The delivery time to a country | `timada-catalog/CountryDelivery`, `CountryDeliveryDefaults` | `Product`, `DeliveryDefault` |
| The languages worded for a country (`en-gb`) | `timada-pages/LanguageCountries` | `Languages` |
| Whether a machine wrote a product's translation | `timada-catalog/TranslationWriting` | `timada-catalog/Translation` |
| Whether a page's translation, or the page's own text, is still a seed's placeholder | `timada-pages/TranslationPlaceholder` | `timada-pages/Translation`, `Page` |

The last two are the back office's and the feeds' business: no storefront reads them.
A storefront that must learn of the new stream follows it from the release that brings
it, and the handler of either stream writes the row from both, so the order their
events arrive in does not matter (`languages.rs`).

A subscription goes on from the cursor it holds, whatever handlers it gained. So the
release that makes the copy follow one more stream brings a migration of the local
database that forgets the cursor (`FORGET_CURSOR` in `migrations.rs`): a shop that takes
it on the copy it had starts the copy again, once, and reads what was written on that
stream before. Each row is written whole, over the copy the pages go on serving; a
large shop reads `lag_seconds` high for a while. `COPIED_FROM` names, for each stream
followed, the migration from which a copy holds it, and a test holds it to the
subscription's handlers. `storefront resync` (`copy_again`) does the same by hand, on a
shop that is stopped. The release that makes the library know one more event of a
stream it already follows needs the same migration (`START_AGAIN`, which also empties
the notes of what was passed over): the shops before it passed over those they met.

`dashboard/tests/storefront_streams.rs` holds the rule: it compares `events.lock` with
the last release tag's and fails on an event more on an aggregate of `catalog_reads()`
that the release already had. An aggregate born since the release may still grow.

## Which build a shop runs

The dashboard deploys no storefront, so the storefront says which build it is: the
library adds the header `x-storefront-build` to every call it makes to the dashboard
(`BUILD_HEADER`), and makes one of its own when it starts and every few minutes after,
`POST /store/build`, which carries nothing else. A shop that sets no dashboard address
(`api_url`) calls nothing and states nothing.

When the build changes, and the new one is still stated ten minutes later, the dashboard
reads each country's market again as a shopper there finds it, and mails the shop's
managers what does not hold (`docs/launch.md`, *When a new storefront is deployed*).

The build is read from the program that runs (`build_of_this_program()`): the
library's version, then the first twelve hexadecimal digits of the SHA-256 of the
program's file, `0.3.2+3fa9c1d2e07b`. Nothing is to be set; every replica of one image
states the same, and any rebuild states another. The file is read once, when the shop
starts.

**A debug build states nothing** (`cargo run`, `make dev`, `make storefront.prod`): it is
a shop run on somebody's machine, often with the key of the live shop, and would read as
a deployment of it. Nor is its program read, which takes half a minute for a gigabyte of
debug build.

**A shop run elsewhere is not heard**: beside the build goes the address the shop is run
at (`x-storefront-address`, `StoreConfig::public_url`, when it is set). Another host than
the one the shop gives its shoppers, `www.` aside, is an image being tried, and no
deployment.

A host that names its builds itself says so:

```rust
let config = StoreConfig::new(addr, token)
    .api_url(dashboard)
    .build(env!("GIT_COMMIT")); // or a tag, a CI run: printable, no space, 80 at most
```

A build named so is stated from a debug build too. Every replica of one deployment has to
state the same build, and a new deployment another: two replicas that differ read as a deployment each time one of them calls,
until the dashboard stops keeping them for the day (twelve builds a day).

## `GET /store/status`

```json
{ "connected": true, "subscription": { "state": "running" }, "products": 12, "last_event_at": 1760000000, "lag_seconds": 0, "passed_over": [] }
```

`connected` is a request to the store made just now (503 when it fails); `subscription`
is `running`, `held`, `restarting` with the last error, or `stopped` with the reason; `products`
counts the published rows of the local copy; `lag_seconds` is how far the copy trails the
store, as of the last time the subscription recorded its cursor (`null` until it first
ran). A new replica, or one that was away, reads high and falls as it catches up: a
balancer can keep shoppers off it until it reads low.

`held` says the copy does not go on, from the first failure, and at which event:

```json
{ "state": "held", "event": "timada-pages/Languages::LaterSaid", "id": "01K…", "stream": "…", "version": 2,
  "error": "… no handler …", "since": 1760000000, "attempts": 3 }
```

Nothing after that event is copied until it goes through: prices and stock stay as they
were at `since`. A failure that passes (the store was slow to answer) reads `held` for a
moment and `running` again. The answer stays 200: the shop still serves the copy it has,
and a balancer that took every pod of it out would do worse. A monitor watches
`subscription.state` and `since`.

`passed_over` lists the kinds of event the copy passed over: ones this library has no
handler for, which a dashboard newer than the shop wrote.

```json
"passed_over": [ { "event": "timada-pages/Languages::LaterSaid", "count": 3, "stream": "…", "version": 2,
                   "since": 1760000000, "last_at": 1760003600 } ]
```

The copy goes on: every other event, on that stream too, is copied as before. What those
events say is missing from the pages until the shop is rebuilt on a release that knows
them, whose first start reads the shop again from the beginning. Not empty means: take
a later release. The count says how much, not exactly (an event delivered twice is
counted twice), and starts again with the copy.

## Looking at the pages without a store

`Store::preview` opens a store that is nobody's: a sample shop, in memory, served as a
connected one is. No timada, no key, nothing to seed.

```rust
use timada_storefront::{Preview, RouterBuilderStoreExt, Store};

let store = Store::preview(Preview::at("http://127.0.0.1:3457")).await?;
let router = Router::builder().store(store).build();
let sample = store.sample().expect("a preview");   // slugs, ids and tokens to link with
```

`Preview::at` takes the address the host itself is reached at: what the library asks the
dashboard over HTTP (carts, orders, shopper accounts, the forms) is answered by the host,
under `/store/preview/dashboard`, and the pictures are drawn under `/store/preview/media`
(tinted shapes, tall, wide and square on purpose). `.store(store)` registers both for a
preview and neither for a real store. `.stripe_key("pk_test_…")` gives the sample shop a
way to be paid, so the checkout shows Stripe's form; `.page(slug, title, markdown)` adds
one of the shop's own pages, and `.page_in(slug, language, title, markdown)` what it says
in another language. The sample shop prices one country apart, the United Kingdom, in
pounds, with a delivery method of its own: `/en-gb/…` shows its prices, the country
chooser offers it, and a checkout that picks it is priced again.

Nothing in it is canned. The catalogue is written with the commands the back office
writes a shop with and copied by the same subscription; the carts are real carts, priced
by the same quote with the shop's offers and codes; the orders, parcels, invoices and
reviews are the events a sale leaves. So a page reads the sample through the code it
reads a merchant's shop through. What the dashboard does with the world is not done: a
payment asked for is refused, a sign-in code is any six digits, a message, a review or a
newsletter sign-up is thanked for and dropped. Everything is forgotten when the process
stops, and the ids a browser keeps are the same at the next start.

`store.sample()` names what is there by what it shows (`None` for a real store):

| | |
| --- | --- |
| `products` | one picture and reviews on two pages; options and variants (one sold out, one nearly, one reduced); reduced with two left; sold out; taken off sale; no picture; a long name, a long text and eight pictures; no review |
| `categories` | a parent with subcategories, a guide, questions and pinned products; a leaf; an empty one |
| `carts` | several lines; a promo code; a code that lapsed; a line that left the shop; a payment waited on |
| `orders` | held, being paid, paid, invoiced with a code, shipping, a billing address and a note; shipped in two parcels, without news, late; delivered and reviewed; being cancelled, cancelled, refunded; someone else's |
| `shoppers` | one with those orders and two addresses, one with nothing |
| `articles`, `in_english` | an article with and without a cover; what also reads in English |

A page that shows what the browser holds needs the cookie set first:
`browser::set_cart_id`, `browser::remember_order`, `browser::set_shopper_token`. An
order's tracking page opens with `preview::TRACKING_KEY`.

The base does all of this: `storefront preview` (`make storefront.preview` here, on port
3458) serves it, and `/preview` lists every page in each state, a link each, from
`storefront/src/app/preview/`. A test follows every one of them. The shell carries the
same list in a bar on the left of every page while a preview is served
(`preview::sidebar`), with a step to the previous and the next state.

## Seeding a catalogue

A tenant can be filled from a snapshot in `seeds/` instead of the back-office forms,
with the server stopped (two processes on one node's files would each run their own
consensus over the same journal, so the command refuses to run while the server's port
is in use). A snapshot is a directory holding `catalog.json.gz` and the pictures it
names under `pictures/`; snapshots are taken locally and not in git (`seeds/README.md`):

```sh
make snapshot.chatounette   # once: the catalogue and its pictures into seeds/chatounette
timada-dashboard --config config/dev.local.toml seed \
    --snapshot seeds/chatounette --tenant Chatounette --owner me@example.com
```

`--owner` is the e-mail of a registered user (register at `/auth/register` first); the
tenant is created under their ownership when no tenant has the slug (`--slug` to name
it). The categories and products go in through the catalog's commands, their pictures
are copied from the snapshot into the node's media directory (a picture the snapshot
lacks is fetched from the shop; `--skip-images` leaves them all out, `--limit N` loads
only the first N products), the shop gets a delivery method (France, Belgium,
Switzerland, free from 65 €) and the promo code `BIENVENUE10` (10 %), announced in the
top bar, so a storefront can sell at once, and a key holding `store:read` and `store:checkout` is minted. The command
ends with the storefront's settings on stdout:

```
STORE_TOKEN=tk_…
STORE_MEDIA_URL=https://timada.localhost/media/<tenant id>
STORE_API_URL=https://timada.localhost
STORE_TENANT_ID=<tenant id>
```

`--pages <dir>` also writes and publishes the shop's own pages, one Markdown file per
page named after its slug, opening with a header:

```
---
title: Politique de livraison
meta_description: Pays desservis, délais et frais de livraison.
---
Indiquez ici les pays que vous desservez…
```

(`meta_title` is the other optional key.) `storefront/pages` holds placeholder text for
the storefront's six pages, which `make seed` passes.

A directory in it named after a language (`storefront/pages/de/`) holds the same pages
worded in that language, under the same file names: the command writes each as the
page's translation (see "Languages"), whether or not the shop is read in that language
yet, so the texts are there the day the merchant opens it. `storefront/pages` has them
in English, German, Dutch, Italian and Spanish. A page the shop does not have, and one
already worded in the language, are left alone.

What the command writes is marked a placeholder, in the main language as in the
others, which the back office tells from the merchant's own text until the title or the
content is written over. A page or a translation an earlier run left unmarked, and that
still reads as its file does, is marked by the next run.

### Before a language is shown

Six pages are the merchant's own text, and a language shows the French one (the main
language's) wherever its translation is missing. Before opening a language, write, in
the back office under each page's "Translations", or in the seed files:

| Page | Its key | What it must hold in that language |
| --- | --- | --- |
| Legal notice | `mentions-legales` | who sells and who hosts, as that country's law asks (an *Impressum* in Germany) |
| Terms of sale | `conditions-generales-de-vente` | the contract of the sale; the consumer's rights of the country sold to |
| Privacy policy | `politique-de-confidentialite` | what is kept, why, how long, and whom to ask |
| Refund policy | `politique-de-remboursement` | the 14 days to change one's mind, how to send back, when the money returns |
| Shipping policy | `politique-de-livraison` | the countries served, the delays and the prices |
| About us | `qui-sommes-nous` | who the shop is |

The back office's Languages page (`/t/{slug}/languages`) lists, for each of the shop's
other languages, the published pages still to write in it, each with a link to its
translation: "No translation" where the main language's text is read, "Placeholder"
where a seeded text still stands. The main language comes first there while one of its
own pages is still a seed's. A language is shown as soon as it is saved, whatever
is left: saving names the languages that have pages to write. The writer drafts no
translation of a page whose main text is still a seed's, and takes a seeded translation
for nothing written: all of the page is then to translate.

The seeded texts are placeholders that say what to write, not legal texts: none names a
country's law. The shop's mails to shoppers are worded in the six languages already
(`docs/mail.md`), and so are the storefront's own sentences.

A second run skips what is already there (by slug), so a run that stopped halfway can
be started again. The command ends by bringing the back office's catalogue and pages
lists up to date, which takes a while for a large catalogue; `--no-catch-up` skips that
and leaves it to the server, which catches up when it next starts.
`make seed` wraps the command for the dev config with `--no-catch-up`, and
`LIMIT=200 make seed` loads only the first 200 products; `seeds/README.md`
says where each snapshot comes from and how to take it. `--env-file` also writes the
settings to a file: `make seed` writes them to `config/storefront.local.env`, which git
ignores and `make storefront` reads.

## The storefront

`storefront/` is a complete shop on the library, to start your own from: it has every
page a shop needs in French, English, German, Dutch, Italian and Spanish, and no brand and no colours. A top bar with the merchant's
announcements, a masthead with the search, the category bar, a home with the newest products,
the category tiles, the latest reviews and the four promises, listings with sort labels
and, on a category's first page, its longer text below the products, a product page
with its gallery, option menus, reassurance block, folding description and facts and
its reviews, the shop's own pages on routes of their own, a blog (`/blog`), a cart with its drawer, a
one-page checkout (steps, details, address and Stripe's Payment and Express Checkout
elements beside an editable cart with its VAT, reassurance and recent reviews), an
order confirmation where the shopper reviews what they bought, and shopper accounts
(sign-in from the checkout's "Déjà client ?" or the header, `/account` with a page
each for the orders, the saved addresses and the newsletter, the checkout prefilled from
the addresses).

To run it, fill a tenant (`LIMIT=200` for a quick one, see "Seeding a catalogue"), then
start it with the settings the seed wrote:

```sh
OWNER=me@example.com make seed
make storefront
open https://storefront.localhost/
```

For another tenant, set `STORE_TOKEN`, `STORE_MEDIA_URL` and `STORE_API_URL` in the
environment, which wins over the file. All three are on the tenant's API keys page; to
sell, tick `store:checkout` on the key. The local copy of the catalog belongs to one
tenant: with another tenant's key, `rm storefront.db*` first, or the shop keeps showing
the old tenant's products. `make reset` removes the copy and the settings with the store.

`make storefront.prod` runs the same shop on a tenant of the production platform
(`https://timada.co`, its store API at `timada.co:4321` over TLS), with a key of that
tenant and its picture address (`STORE_TOKEN` and `STORE_MEDIA_URL`, both on its API
keys page) in `config/storefront.prod.local.env`. It keeps its own copy of the catalogue
(`storefront.prod.db`); its carts, orders and payments are real ones.

### Making it your own

- **Who you are:** `SHOP_NAME` and `CONTACT_EMAIL` at the top of
  `storefront/src/app/mod.rs`, and `shop_tagline` in the sentences (see "What the pages
  say"). What the top bar says (a promo code, a sale) is written
  in the back office, under Announcements.
- **What your tags do before a visitor answers the cookie banner:** `CONSENT_MODE`,
  beside them (see "Cookie consent").
- **Your look:** add it to `storefront/src/app/theme.css`, which holds the layout only
  and is inlined in every page, with the sheets of the cart drawer, the menu and the
  search beside the code they style (`DRAWER_CSS`, `MENU_CSS`, `SEARCH_CSS`). The pages
  show in the browser's own colours; the layers that cover others use the system colours
  (`Canvas`), and a state never rests on a colour alone. Stripe's elements take their
  colours from `appearance` where the pages create them (`checkout/mod.rs`,
  `cart/drawer.rs`).
- **What you say:** every sentence of the pages is in `storefront/src/app/l10n`, in
  French, English, German, Dutch, Italian and Spanish (see "What the pages say"): the home's sections in `home.ftl`,
  the questions in `support.ftl`, the promises and the frame in `shell.ftl`, the
  refusals in `errors.ftl`. Your legal pages are written in the back office;
  `storefront/pages` holds placeholders to seed them with.
- **Your language:** the pages are routed at French addresses (`/boutique`,
  `/support-client`, …) and named in each other language under its prefix (`/en/shop`,
  `/de/kundenservice`); an amount is written as
  the language of the address writes it (`amounts` in `lang.rs`).

### What the pages say

No sentence a visitor reads is written in the pages' code: each is a
[Fluent](https://projectfluent.org/) message, under the same key in every language the
storefront speaks.

```
storefront/src/app/l10n/fr/cart.ftl      cart_empty = Votre panier est vide.
storefront/src/app/l10n/en/cart.ftl      cart_empty = Your cart is empty.
```

A page names the sentence and gives what it holds; it is read in the language of the
visitor's address, which `Localized` puts in the request as a `Locale`:

```rust
use crate::app::words::t;

view! {
    <h1>(t!(cart_title))</h1>
    <p>(t!(cart_lines, count: cart.item_count))</p>
    <input placeholder=(t!(shell_search.placeholder))>
}
// Outside a view: a title, a JSON answer.
let title = t!(cart_title).resolve(cx);
```

- **One file per part of the shop** (`shell`, `home`, `cart`, `checkout`, `product`,
  `listing`, `account`, `orders`, `blog`, `support`, `newsletter`, `cookies`, `errors`,
  `misc`), all loaded as one set: a key starts with the name of its part.
- **A count** chooses its words in the file, not in the page: `{ $count -> [one] … *[other] … }`.
- **A sentence a script shows** is written by the page in a `data-say-…` attribute the
  script reads; no script holds a sentence.
- **The countries' names** are apart, a file a language in `checkout/countries/`
  (`fr.ftl`, `en.ftl`, `de.ftl`, `nl.ftl`, `it.ftl`, `es.ftl`), keyed by country code and read
  with `country_name(cx, code)`.
- **The languages:** French, English, German (`de`), Dutch (`nl`), Italian (`it`) and
  Spanish (`es`). German says « Sie »; Dutch, Italian and Spanish say « je », « tu »
  and « tú », as the large shops of those countries do. Reword what does not suit you:
  the files are yours.
- **Another language:** add its directory beside the others with the same files, its
  countries file (`checkout/countries.rs` lists them), its name in `SPOKEN` and
  `native_name`, and its page names in `routes` (see "An address per language"), each
  of them a slug no category may take (`RESERVED_SLUGS` in `timada-catalog`). How it
  writes an amount is `write_money`'s to know, and the mails' wording the back
  office's (`docs/mail.md`). The tests of `lang.rs` and `countries.rs` fail for a
  language that is named but lacks its sentences, a country's name or a page's name.
- **A language the merchant chose that the storefront has no words for** has no
  address here: the shop is served in the others, and the storefront's log says so
  once.
- **`topcoat l10n check`**, run in `storefront/`, tells a key a language lacks, a
  sentence a page no longer uses and an argument a page does not give. A key with no
  sentence shows as the key itself.
- **An amount** is written as the language writes it, by the pages and by the library's
  totals alike (`timada_storefront::write_money`, which `amounts` in `lang.rs` hands
  over with the catalogue's word for free shipping), and by the shop's mails
  (`docs/mail.md`): the function is `timada-core`'s, which the library re-exports:

  | Language | Euros | Another currency | A rate |
  | --- | --- | --- | --- |
  | French | `1 234,50€` | `1 234,50 USD` | `5,5` |
  | English | `€1,234.50` | `$1,234.50`, `£1,234.50`, `CA$1,234.50`, `A$1,234.50`; `1,234.50 SEK` | `5.5` |
  | German | `1.234,50 €` | `1.234,50 USD` | `5,5` |
  | Dutch | `€ 1.234,50` | `1.234,50 USD` | `5,5` |
  | Italian, Spanish | `1234,50 €`, `12.345,50 €` | `1234,50 USD` | `5,5` |

  English sets the sign of a dollar or a pound before the amount, as a shopper there
  reads it; every other currency, and every other language, has the code after it.
  Any other language is written as English until `write_money` knows its way.

### An address per language

A shop read in more than one language (see "Languages") has each at addresses of its
own: the main one without a prefix, the others under theirs, and a language that is not
French names the pages its own way.

| French (main) | English | German |
| --- | --- | --- |
| `/` | `/en` | `/de` |
| `/boutique` | `/en/shop` | `/de/shop` |
| `/chats/arbre-a-chat` | `/en/cats/cat-tree` | `/de/katzen/kratzbaum` |
| `/mentions-legales` | `/en/legal-notice` | `/de/impressum` |

What each language calls the pages:

| French | English | German | Dutch | Italian | Spanish |
| --- | --- | --- | --- | --- | --- |
| `boutique` | `shop` | `shop` | `winkel` | `negozio` | `tienda` |
| `conditions-generales-de-vente` | `terms-of-sale` | `agb` | `algemene-voorwaarden` | `condizioni-generali-di-vendita` | `condiciones-generales-de-venta` |
| `mentions-legales` | `legal-notice` | `impressum` | `juridische-informatie` | `note-legali` | `aviso-legal` |
| `politique-de-confidentialite` | `privacy-policy` | `datenschutz` | `privacybeleid` | `informativa-sulla-privacy` | `politica-de-privacidad` |
| `politique-de-livraison` | `shipping-policy` | `versand` | `verzendbeleid` | `spedizioni` | `politica-de-envios` |
| `politique-de-remboursement` | `refund-policy` | `rueckerstattung` | `terugbetalingsbeleid` | `rimborsi` | `politica-de-reembolso` |
| `qui-sommes-nous` | `about-us` | `ueber-uns` | `over-ons` | `chi-siamo` | `quienes-somos` |
| `support-client` | `support` | `kundenservice` | `klantenservice` | `assistenza-clienti` | `atencion-al-cliente` |
| `indisponible` | `unavailable` | `nicht-verfuegbar` | `niet-beschikbaar` | `non-disponibile` | `no-disponible` |

`storefront/src/app/lang.rs` says what the storefront speaks (`SPEAKS`: its languages,
what each calls the pages, how each writes an amount), and the library does the rest
from it. The pages stay routed at their French
addresses; the library's `Localized` layer sends `/en/shop` to `/boutique` inside the router (the
visitor's address stays in `original_uri`), and turns every root-relative `href`, form
`action` and redirect of the answer back into the visitor's language, the links a
merchant wrote in a page or an announcement among them. So a page is written once, with
plain `href!`s. What is no link of a page is turned by hand, with `timada_storefront::speaking(cx)`:
an address in the data for a search engine (`speaking.absolute(cx, path)`), or in an
answer a script follows (`speaking.path(path)`).

- `SPOKEN` lists the languages the storefront has words for (see "What the pages
  say"); a language the merchant chose that is not there has no address.
- `ENGLISH_ROUTES`, `GERMAN_ROUTES` and the like name the pages in each language; add
  a table like them for another language, in `routes`. No category may go by one of
  these names (`RESERVED_SLUGS`), which a test of `lang.rs` checks.
- A page has one address a language: `/en/boutique` answers with a permanent redirect
  to `/en/shop`. What has one address for all (`/robots.txt`, the sitemaps,
  `/store/…`) keeps it.
- `document` writes `<html lang>`, the canonical address in the page's language, and a
  `<link rel="alternate" hreflang>` per language with `x-default` on the main one; the
  footer links to the same page in each. A link that carries `hreflang` is left as
  written, which is how those reach another language.
- No visitor is redirected on their browser's language: a search engine's crawler
  sends none.

### What is read in another language

On its way from `/en/…` to the page, `Localized` puts a `ReadIn("en")` in the request's
context, and the library's readers word what they return in that language wherever the
merchant translated it: `products`, `product_by_slug`, `categories` and `menu`,
`category_by_slug`, `category_hub`, `product_seo` and `category_seo`,
`product_categories`, `related_products`, `cart_recommendations`, `page`, `articles` and
`article`. A part a translation leaves empty, and a thing with no translation, are read
in the main language. The main language itself carries no `ReadIn`: its rows are read
as they are.

- **Slugs.** A product, a category and an article come back under the slug they go by in
  the language. `product_by_slug` (and the two like it) finds one by that slug, or by
  its main slug; the page compares the slug asked with the one returned and answers the
  other with a permanent redirect, so `/en/chats/arbre-a-chat` moves to
  `/en/cats/cat-tree`. In French `/chats/cat-tree` is nothing.
- **The other languages' addresses.** `product_slugs`, `category_slugs` and
  `article_slugs` give a thing's slug in every language (`Slugs::in_language`); a page
  hands `document` the paths with `speaking.elsewhere(…)`, for the `hreflang` links and
  the footer's.
- **Sitemap.** `/sitemap.xml` lists the files of each language
  (`/en/sitemap-pages.xml`, `/en/sitemap-products.xml?part=N`), each with its own
  addresses and slugs.
- **Not yet:** the search matches the main language's words, and the lines of a cart
  and an order keep the name the product had when it was added. (A translation's
  former slug is redirected, in its language: `storefront_former_slugs`.)

### Settings

`storefront --help` and `storefront serve --help` list them; each is a flag or the
environment variable named here. Without a subcommand it serves.

It listens on 3457 (`PORT`) and keeps its copy of the catalog in `storefront.db`
(`STORE_DB`; a `-wal` and a `-log` file live next to it). `STORE_ADDR`, `HOST`,
`STORE_TLS_CA` and `STORE_TLS_SERVER_NAME` (the host of `STORE_ADDR` by default) are the
other knobs, `TRUSTED_PROXIES` (comma-separated addresses or CIDR networks) names the
reverse proxies whose `X-Forwarded-For` gives the shopper's address, and
`STORE_COOKIE_KEY` (at least 32 bytes) encrypts the shopper cookies; unset, a random key
is made at startup and the cookies do not survive a restart. `PUBLIC_URL` is the address
shoppers reach the shop at (`https://shop.example`), which the sitemap and `robots.txt`
are written under; unset, it is the address listened on, over http. When it starts
with `https://`, the shop's cookies are `Secure`: a browser sends them back over HTTPS
only, so the shop must then be reached at that address and not over plain http. `RUST_LOG` sets what is
logged; by default `info`, with the search index and the store engine kept to warnings.
`storefront migrate` prepares the local database and exits, without reaching the store.
`storefront resync` makes the copy start again at the next start: for a shop that is
stopped.

Ctrl+C or `SIGTERM` stops it, even while it is still reaching the store. It stops taking
connections, gives the requests under way `SHUTDOWN_TIMEOUT` seconds (10 by default) to
finish, then gives the catalog subscription 5 seconds to stop, and exits with code 0.

The browser suite boots it with a key minted in the dashboard on a small catalogue
made there: `tests/e2e/storefront.spec.ts` walks the home, a category, a product, the
cart, the search and a shop page, answers the cookie banner, and stops the process; `storefront-shop.spec.ts` checks
the catalogue follows live, then fills a cart, checks out, pays, and uses stock, discount
codes, delivery methods and checkout offers, checks an order keeps what brought
its shopper only as far as they allowed, that the Google tag waits for consent and
counts the cart, the checkout and the sale once, and that the Meta pixel waits for
advertising to be allowed and a sale reaches a stand-in for the Conversions API under
the id the browser sent; `storefront-accounts.spec.ts` reviews what
it bought, is invoiced at the VAT of where the goods go, and signs a returning shopper in
on a second browser.

## Starting a shop outside this repository

A merchant's shop does not live in this workspace. Each release writes `storefront/` as a
crate that stands on its own to
[`timayz/timada-storefront-template`](https://github.com/timayz/timada-storefront-template),
one commit and one tag a release (the `template` job of `.github/workflows/publish.yaml`).
The repository is a GitHub template: "Use this template" gives a merchant a repository
of their own, which builds with `cargo run`.

The shop takes the library from this repository at the release's tag:

```toml
timada-storefront = { git = "https://github.com/timayz/timada", tag = "v0.1.2" }
```

cargo fetches the repository once and finds `timada-storefront` and the crates of the
workspace it depends on in it, so none of them is on crates.io: nothing there would be
of use without the others, a version sent there stays for good, and the library still
moves with every release. Taking a later release is changing the tag, once the
dashboard is on that release and never before (the README, *Upgrading*). Should the
library settle, publishing it is one line to change in the shop.

`scripts/storefront-template.sh <dir>` writes the crate: the files of `storefront/`,
those of `storefront/template/` at its root (the README a merchant reads, a Dockerfile,
a helm chart for its image, the ignore files and a workflow running the tests), a `Cargo.toml` where the path to the
library is this repository at a tag and every `name.workspace = true` is what the
workspace says for that name, the workspace's release profile, and a `Cargo.lock` cut
from the workspace's. A file that only makes sense in the template goes in
`storefront/template/`; everything else in `storefront/` is shipped as it is, so
nothing there may reach outside the directory (an `include_str!` of a file above it, a
path dependency on another crate than the library).

Outside the workspace the shop is compiled with the features it names itself and no
others, which nothing inside the workspace checks: `make storefront.template` writes
the crate to a temporary directory, builds it and runs its tests there, on this
checkout's library (`--local`). The release does the same, then writes the crate on
its own tag, builds it, and pushes. `--rev <commit>` in place of the tag tries all of
it, the Dockerfile included, on a commit that is on GitHub and not yet released.

The source of the shop stays here, with the browser suite that drives it: the template
repository is written, never edited, and a change made there is lost at the next
release.
