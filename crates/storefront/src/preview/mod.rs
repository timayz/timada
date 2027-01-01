//! A shop to look at, with nothing behind it: [`Store::preview`] opens a
//! store that is nobody's, in memory, and fills it with a sample shop made
//! to show every page in most of the states it can be in. A host serves it
//! as it serves a real store, so a merchant sees what they made of the
//! pages without a timada to connect to, an API key or a product of their
//! own.
//!
//! Nothing here is canned markup or canned rows. The sample shop is written
//! with the commands a back office writes a real one with ([`shop`]), the
//! catalog subscription copies it into the local tables as it copies a real
//! store's, and its carts, orders and parcels are the events a real sale
//! leaves ([`sales`]). So a page reads the sample through the code it reads
//! a merchant's shop through, and what changes there changes here.
//!
//! What a storefront asks the dashboard over HTTP (the carts, the orders,
//! the shoppers' accounts: see [`crate::cart`]) is answered by the host
//! itself, under `{prefix}/preview/dashboard` ([`desk`]), from the same
//! store: a cart takes what is added to it and prices it as the dashboard
//! would. The pictures are drawn on the spot under `{prefix}/preview/media`
//! ([`picture`]). [`RouterBuilderStoreExt::store`](crate::RouterBuilderStoreExt::store)
//! registers both for a store that is a preview, and neither otherwise.
//!
//! Nobody is charged, mailed or remembered: a payment asked for is refused,
//! a code "mailed" is any six digits, and everything is forgotten when the
//! process stops. The ids a browser keeps (a cart's, an order's, a
//! shopper's session) are the same at every start, so the cookies of a
//! browser still name something after a restart.

mod desk;
mod picture;
mod route;
mod sales;
mod shop;

use std::time::Duration;

use anyhow::Context as _;
use evento::Evento;
use timada_core::db::{Db, Turso};

use crate::config::StoreConfig;
use crate::db::StoreDb;
use crate::read_model::catalog_subscription;
use crate::store::Store;
use crate::{ConsentMode, MoneyFormat};

pub(crate) use desk::Desk;
pub(crate) use route::PreviewRoute;

/// Who writes the sample shop, as its events name them.
pub(crate) const ACTOR: &str = "preview";

/// The currency the sample shop sells in.
pub(crate) const CURRENCY: &str = "EUR";

/// The country the sample shop prices apart, and what it pays in.
pub(crate) const MARKET_COUNTRY: &str = "GB";
pub(crate) const MARKET_CURRENCY: &str = "GBP";

/// The key that opens every sample order's tracking page
/// (`…/tracking?key=`), as a mailed link would carry it.
pub const TRACKING_KEY: &str = "preview";

/// What a preview is told: where the host serves it, and what the sample
/// shop takes from the host.
#[derive(Debug, Clone)]
pub struct Preview {
    url: String,
    public_url: Option<String>,
    consent_mode: ConsentMode,
    money: MoneyFormat,
    stripe_key: Option<String>,
    pages: Vec<SamplePage>,
}

/// One of the shop's own pages, as the host words it.
#[derive(Debug, Clone)]
struct SamplePage {
    slug: String,
    title: String,
    body: String,
    /// What it says in another language: the language, a title, a body.
    worded: Vec<(String, String, String)>,
}

impl Preview {
    /// A preview the host serves at `url` (`http://127.0.0.1:3457`), as the
    /// host itself reaches it: what it asks the dashboard, it asks there.
    pub fn at(url: impl Into<String>) -> Self {
        Self {
            url: url.into().trim_end_matches('/').to_owned(),
            public_url: None,
            consent_mode: ConsentMode::default(),
            money: MoneyFormat::default(),
            stripe_key: None,
            pages: Vec::new(),
        }
    }

    /// The address visitors reach the shop at; see
    /// [`StoreConfig::public_url`].
    pub fn public_url(mut self, url: impl Into<String>) -> Self {
        self.public_url = Some(url.into());
        self
    }

    /// See [`StoreConfig::consent_mode`].
    pub fn consent_mode(mut self, mode: ConsentMode) -> Self {
        self.consent_mode = mode;
        self
    }

    /// See [`StoreConfig::money`].
    pub fn money(mut self, money: MoneyFormat) -> Self {
        self.money = money;
        self
    }

    /// A Stripe publishable key (`pk_test_…`) for the checkout to show
    /// Stripe's own form with. Without one the sample shop takes no card,
    /// and the checkout says so. Paying is refused either way.
    pub fn stripe_key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.stripe_key = (!key.trim().is_empty()).then(|| key.trim().to_owned());
        self
    }

    /// One of the shop's own pages (its legal notice, its terms), under the
    /// slug the host's page reads it by: `body` is Markdown.
    pub fn page(
        mut self,
        slug: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        self.pages.push(SamplePage {
            slug: slug.into(),
            title: title.into(),
            body: body.into(),
            worded: Vec::new(),
        });
        self
    }

    /// What the page given under `slug` ([`Self::page`]) says in
    /// `language`, one of the sample shop's other languages (`en`, `de`,
    /// `nl`, `it`, `es`): read there in place of the main language's
    /// text. A slug no page was given under is left alone.
    pub fn page_in(
        mut self,
        slug: &str,
        language: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        if let Some(page) = self.pages.iter_mut().find(|page| page.slug == slug) {
            page.worded
                .push((language.into(), title.into(), body.into()));
        }
        self
    }
}

/// The sample shop, by what each thing is there to show: the slugs, ids and
/// tokens a host links its pages with.
#[derive(Debug, Clone)]
pub struct Sample {
    pub products: SampleProducts,
    pub categories: SampleCategories,
    pub articles: SampleArticles,
    /// What reads in English too, by its slug there: the rest of the shop
    /// reads in French in both languages.
    pub in_english: SampleInEnglish,
    pub carts: SampleCarts,
    pub orders: SampleOrders,
    pub shoppers: SampleShoppers,
    /// A promo code that takes 10 % off.
    pub discount_code: &'static str,
    /// What a search finds several products by, and what it finds none by.
    pub search: &'static str,
    pub search_none: &'static str,
    /// What the link of a review request mails carries: one that opens an
    /// order, one that has lapsed.
    pub review_link: String,
    pub review_link_expired: &'static str,
    /// What a newsletter's links carry: one that confirms, one that the
    /// shop does not know.
    pub newsletter_token: &'static str,
    pub newsletter_token_unknown: &'static str,
}

/// The sample products, by slug.
#[derive(Debug, Clone)]
pub struct SampleProducts {
    /// One picture, one price, reviews on two pages with photos and a reply.
    pub simple: String,
    /// Two options, a price and a picture per variant, one variant sold
    /// out and one nearly, a reduced price, facts, a delivery time.
    pub with_options: String,
    /// A reduced price and two left on the shelf.
    pub few_left: String,
    pub sold_out: String,
    /// Taken off sale since a cart took it: its address leads to the
    /// nearest products still on sale.
    pub retired: String,
    pub without_picture: String,
    /// A name on three lines, a long description, eight pictures of every
    /// shape, many facts.
    pub long: String,
    /// No review yet.
    pub unreviewed: String,
}

/// The sample categories, by slug.
#[derive(Debug, Clone)]
pub struct SampleCategories {
    /// Subcategories, a guide, questions and pinned products.
    pub parent: String,
    /// Products on one page, and filters that narrow them.
    pub leaf: String,
    pub empty: String,
}

/// The sample articles, by slug.
#[derive(Debug, Clone)]
pub struct SampleArticles {
    pub with_cover: String,
    pub without_cover: String,
}

/// The slugs English reads a product, a category and an article by.
#[derive(Debug, Clone)]
pub struct SampleInEnglish {
    pub product: String,
    /// Another product worded in English, which no country words its
    /// own way.
    pub other_product: String,
    pub category: String,
    pub article: String,
}

/// The sample carts, by id.
#[derive(Debug, Clone)]
pub struct SampleCarts {
    /// Several lines, one of them a variant.
    pub full: String,
    /// One line and a promo code.
    pub discounted: String,
    /// A line whose product left the shop since.
    pub off_sale: String,
    /// A promo code that no longer takes anything off.
    pub code_refused: String,
    /// A payment asked for and not answered yet, and the request's id:
    /// what the page that waits for a payment shows.
    pub paying: String,
    pub paying_request: String,
}

/// The sample orders, by id.
#[derive(Debug, Clone)]
pub struct SampleOrders {
    /// Recorded, the money held until the shop's supplier has the goods:
    /// the shopper can still cancel it.
    pub held: String,
    /// Recorded, the money being taken.
    pub authorized: String,
    /// Paid a moment ago: no invoice yet, nothing to review yet.
    pub paid: String,
    /// Paid, with its invoice, a promo code, shipping charged, another
    /// billing address and a note.
    pub invoiced: String,
    /// Shipped: two parcels, one on its way and one out for delivery.
    pub shipped: String,
    /// Shipped with a parcel number and nothing known of it yet.
    pub shipped_no_news: String,
    /// Shipped long ago, a parcel in trouble: late.
    pub late: String,
    /// Delivered, its products reviewed: one review waiting, one
    /// published with the shop's reply, one not published, one to write.
    pub delivered: String,
    /// The shopper asked to cancel and the shop has not settled it yet.
    pub cancelling: String,
    /// Cancelled before anything was taken.
    pub cancelled: String,
    /// Cancelled after it was paid, and refunded: an invoice and a credit
    /// note.
    pub refunded: String,
    /// Placed by another shopper, in a browser nobody previews from: what
    /// an order's page answers whoever may not read it.
    pub someone_elses: String,
}

/// The sample shoppers, by the session token a browser holds.
#[derive(Debug, Clone)]
pub struct SampleShoppers {
    /// Orders in every state and two saved addresses.
    pub regular: &'static str,
    /// An account opened a moment ago: no order, no address.
    pub new: &'static str,
}

impl Store {
    /// Opens a sample shop in memory and serves it as a store: no timada,
    /// no key. `preview` says where the host listens, as what the shop asks
    /// the dashboard is answered by the host itself (see the
    /// [module](crate::preview)).
    ///
    /// [`Store::sample`] names what is in it; the cookies of
    /// [`browser`](crate::browser) put a browser in front of a cart, an
    /// order or an account of it.
    pub async fn preview(preview: Preview) -> anyhow::Result<Store> {
        let turso = Turso::in_memory_concurrent()
            .await
            .context("cannot open the preview's store")?;
        let db = StoreDb::from(Db::from(turso.clone()));
        crate::migrate(db.db()).await?;
        let executor = Evento::new(turso);

        let shop = shop::write(&executor, &preview)
            .await
            .context("cannot write the sample shop")?;
        // The carts and the orders read the catalog's streams, not its
        // copy: nothing to wait for.
        let (sample, desk) = sales::write(&executor, &shop)
            .await
            .context("cannot write the sample orders")?;
        // Once through everything written so far, so the first page finds
        // the shop whole; then following, for what a cart or a look at a
        // page changes.
        catalog_subscription(db.db().clone())
            .run_once(&executor)
            .await
            .context("cannot copy the sample shop")?;
        let subscription = catalog_subscription(db.db().clone())
            .supervised()
            .start(&executor)
            .await
            .context("cannot start following the sample shop")?;

        let prefix = crate::DEFAULT_PREFIX;
        let mut config = StoreConfig::new("127.0.0.1:0", "preview")
            .api_url(format!("{}{prefix}/preview/dashboard", preview.url))
            .media_url(format!("{prefix}/preview/media"))
            .money(preview.money)
            .consent_mode(preview.consent_mode);
        if let Some(public_url) = preview.public_url {
            config = config.public_url(public_url);
        }
        let api = crate::reviews::Api::new(
            config.api_url.as_deref().unwrap_or_default(),
            &config.token,
            Duration::from_secs(10),
            // A sample shop is nobody's: it states no build.
            None,
        )?;
        tracing::info!(
            products = shop.published,
            "sample shop ready: nothing here is sold, charged or kept"
        );
        Ok(Store::of_sample(
            config,
            db,
            executor,
            api,
            subscription,
            sample,
            desk,
        ))
    }
}

/// Unix seconds now.
pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use timada_orders::OrderStatus;
    use topcoat_router::{Method, StatusCode};

    use super::desk::Call;
    use super::*;
    use crate::query::{
        ProductQuery, published_categories, published_product_by_slug, published_products,
    };

    async fn get(store: &Store, path: &str) -> (StatusCode, serde_json::Value) {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let (status, body) = store
            .desk_answer(Call {
                method: &Method::GET,
                path,
                query,
                shopper: Some(desk::REGULAR),
                body: &[],
            })
            .await
            .unwrap();
        (status, body.unwrap_or_default())
    }

    #[tokio::test]
    async fn the_sample_shop_is_whole_when_the_preview_opens() {
        let store = Store::preview(Preview::at("http://127.0.0.1:9"))
            .await
            .unwrap();
        let sample = store.sample().unwrap().clone();
        let db = store.db();

        let listed = published_products(db, &ProductQuery::default().per_page(100))
            .await
            .unwrap();
        // The product a cart still holds left the shop.
        assert_eq!(listed.total, 41);
        for slug in [
            &sample.products.simple,
            &sample.products.with_options,
            &sample.products.few_left,
            &sample.products.sold_out,
            &sample.products.without_picture,
            &sample.products.long,
            &sample.products.unreviewed,
        ] {
            assert!(
                published_product_by_slug(db, slug).await.unwrap().is_some(),
                "{slug}"
            );
        }
        let simple = published_product_by_slug(db, &sample.products.simple)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(simple.review_count, 14);
        let lamp = published_product_by_slug(db, &sample.products.with_options)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lamp.variants.len(), 6);
        assert_eq!(lamp.images.len(), 4);
        let sold_out = published_product_by_slug(db, &sample.products.sold_out)
            .await
            .unwrap()
            .unwrap();
        assert!(!sold_out.in_stock);
        let menu = published_categories(db).await.unwrap();
        assert!(menu.iter().any(|node| !node.children.is_empty()));

        store.shutdown().await;
    }

    #[tokio::test]
    async fn the_preview_answers_for_its_carts_and_orders() {
        let store = Store::preview(Preview::at("http://127.0.0.1:9"))
            .await
            .unwrap();
        let sample = store.sample().unwrap().clone();

        let (status, cart) = get(&store, &format!("carts/{}", sample.carts.full)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cart["quote"]["lines"].as_array().unwrap().len(), 3);
        // The mug in the cart brings the pencils' offer.
        assert_eq!(cart["quote"]["offers"].as_array().unwrap().len(), 1);
        // The shop's two, and the United Kingdom's own.
        assert_eq!(cart["shipping_methods"].as_array().unwrap().len(), 3);
        assert_eq!(cart["priced_for"], serde_json::Value::Null);
        assert_eq!(cart["markets"], serde_json::json!(["GB"]));
        let euros = cart["quote"]["total_cents"].as_u64().unwrap();

        // Asked for the country the sample shop prices apart, the same cart
        // is quoted at that country's prices, in pounds; for any other, at
        // the shop's own.
        let (status, british) =
            get(&store, &format!("carts/{}?country=gb", sample.carts.full)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(british["priced_for"], "GB");
        assert_eq!(british["quote"]["currency"], "GBP");
        let pounds = british["quote"]["total_cents"].as_u64().unwrap();
        assert!(pounds > 0 && pounds < euros, "{pounds} £ for {euros} €");
        let (_, german) = get(&store, &format!("carts/{}?country=DE", sample.carts.full)).await;
        assert_eq!(german["priced_for"], serde_json::Value::Null);
        assert_eq!(german["quote"]["currency"], "EUR");

        let (_, cart) = get(&store, &format!("carts/{}", sample.carts.discounted)).await;
        assert_eq!(cart["quote"]["discount"]["amount_cents"], 1290);
        let (_, cart) = get(&store, &format!("carts/{}", sample.carts.off_sale)).await;
        assert_eq!(cart["quote"]["unavailable"].as_array().unwrap().len(), 1);
        let (_, cart) = get(&store, &format!("carts/{}", sample.carts.code_refused)).await;
        assert!(cart["quote"]["discount"].is_null());
        assert!(cart["quote"]["discount_refused"].is_string(), "{cart}");
        let (status, request) = get(
            &store,
            &format!(
                "carts/{}/requests/{}",
                sample.carts.paying, sample.carts.paying_request
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(request["answer"].is_null());

        for (order, status) in [
            (&sample.orders.held, OrderStatus::Authorized),
            (&sample.orders.authorized, OrderStatus::Authorized),
            (&sample.orders.paid, OrderStatus::Paid),
            (&sample.orders.invoiced, OrderStatus::Paid),
            (&sample.orders.shipped, OrderStatus::Fulfilled),
            (&sample.orders.shipped_no_news, OrderStatus::Fulfilled),
            (&sample.orders.late, OrderStatus::Fulfilled),
            (&sample.orders.delivered, OrderStatus::Fulfilled),
            (&sample.orders.cancelling, OrderStatus::Authorized),
            (&sample.orders.cancelled, OrderStatus::Cancelled),
            (&sample.orders.refunded, OrderStatus::Cancelled),
        ] {
            let (code, answer) = get(&store, &format!("orders/{order}")).await;
            assert_eq!(code, StatusCode::OK);
            let answer: timada_orders::OrderState = serde_json::from_value(answer).unwrap();
            assert_eq!(answer.status, status, "{}", answer.reference);
        }
        let (_, parcels) = get(&store, &format!("orders/{}/parcels", sample.orders.shipped)).await;
        assert_eq!(parcels.as_array().unwrap().len(), 2);
        assert_eq!(parcels[1]["status"], "out_for_delivery");
        let (_, documents) = get(
            &store,
            &format!("orders/{}/documents", sample.orders.refunded),
        )
        .await;
        assert_eq!(documents.as_array().unwrap().len(), 2);

        // The mailed link opens the tracking, and only with its key.
        let tracking = format!("orders/{}/tracking", sample.orders.late);
        assert_eq!(get(&store, &tracking).await.0, StatusCode::NOT_FOUND);
        let (status, answer) = get(&store, &format!("{tracking}?key={TRACKING_KEY}")).await;
        assert_eq!(status, StatusCode::OK);
        let answer: timada_orders::wire::TrackingAnswer = serde_json::from_value(answer).unwrap();
        assert!(answer.is_late(now()));

        let (_, history) = get(&store, "shoppers/orders").await;
        assert_eq!(history["orders"].as_array().unwrap().len(), 11);
        let (_, me) = get(&store, "shoppers/me").await;
        assert_eq!(me["addresses"].as_array().unwrap().len(), 2);

        // Read through the store, as the library reads them.
        assert!(store.payment_setup().await.unwrap().is_none());
        assert!(store.accepts_business_buyers().await.unwrap());
        assert_eq!(
            store.review_link(&sample.review_link).await.unwrap(),
            Some(sample.orders.delivered.clone())
        );

        store.shutdown().await;
    }
}
