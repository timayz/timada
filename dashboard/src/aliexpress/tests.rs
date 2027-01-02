//! Reads of linked items against a stand-in for AliExpress, on a store of
//! their own: what a read writes, which node reads, what the sweep asks for.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use evento::Evento;
use timada_aliexpress::aggregator::SkuLink;
use timada_aliexpress::{AeProduct, map_product, track_imported};
use timada_catalog_import::{ImportOptions, NoImages, import_one};
use timada_core::Share;
use timada_orders::{PROVIDER_STRIPE, Payment};
use timada_tenancy::{
    AuthorizeAliexpress, ConfigureAliexpress, ConfigurePayments, CreateTenant, LegalIdentity,
    Pricing, PricingRule, Rounding, TenantState,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

use super::payment_reads::AliexpressGoods;
use super::subscription::reads_subscription;
use super::sync::AliexpressSync;
use super::{ALIEXPRESS_ACTOR, Aliexpress, SyncMode, SyncResult};
use crate::cluster::Among;
use crate::config::AliexpressConfig;
use crate::db::Db;
use crate::payments::fake::FakeGateway;
use crate::payments::{Payments, SuppliedGoods};
use crate::seal::Sealer;

mod found;
mod kept;
mod proposed;

const AE_PRODUCT: &str = "1005006123456789";
const ALICE: &str = "alice";
/// How often the sweep's timer runs, and how soon an order with every parcel
/// known is read again.
const SWEEP_EVERY: Duration = Duration::from_secs(3600);

/// Where a sweep keeps the pictures of an import it tries again.
fn media() -> Arc<crate::media::Media> {
    Arc::new(crate::media::Media::in_memory("http://media.test"))
}

/// AliExpress, as far as reading one product goes: two combinations, of which
/// a test changes the first.
struct StandIn {
    /// What the first combination costs, as AliExpress writes it.
    cost: Mutex<String>,
    /// The currency every combination is quoted in.
    quotes_in: Mutex<String>,
    stock: AtomicU32,
    offline: AtomicBool,
    /// Answers 503 to everything.
    down: AtomicBool,
    /// Delivers nowhere: a delivery asked about has no service.
    nowhere: AtomicBool,
    /// Keeps every caller waiting.
    hung: AtomicBool,
    /// Holds each answer until told to go.
    held: AtomicBool,
    /// Told when an answer is being held.
    holding: Notify,
    /// Lets a held answer go.
    answer: Notify,
    reads: AtomicUsize,
    /// How many times delivery was asked about (`aliexpress.ds.freight.query`).
    freights: AtomicUsize,
    /// How many searches were asked for (`aliexpress.ds.text.search`).
    searches: AtomicUsize,
    /// What delivering one costs, in cents; free by default.
    delivery_cents: AtomicU64,
    /// The orders placed, each as [`PLACED_AE_ORDER`].
    placed: AtomicUsize,
    /// How the next orders placed are answered, in turn; taken once none is
    /// left.
    place_answers: Mutex<std::collections::VecDeque<PlaceAnswer>>,
    /// Where delivery ships from, when the stand-in says.
    ships_from: Mutex<Option<String>>,
    /// The country each item was read for, in turn.
    read_for: Mutex<Vec<String>>,
    /// How long the access a renewal gives lasts, in seconds.
    token_lifetime: AtomicU64,
    /// The refresh token each renewal was asked with, in turn.
    renewals: Mutex<Vec<String>>,
    /// When the access a renewal gives lapses by AliExpress's own clock
    /// (`expire_time`, unix milliseconds); 0 to say only how long it lasts.
    expire_time: AtomicU64,
    /// The access tokens AliExpress takes no more: a call made with one is
    /// answered `IllegalAccessToken`.
    dead_tokens: Mutex<Vec<String>>,
    /// How many calls were refused for their token.
    refused: AtomicUsize,
    /// Refuses every renewal.
    renewals_refused: AtomicBool,
    /// The access token every renewal gives, instead of one named after its
    /// turn.
    renews_as: Mutex<Option<String>>,
}

/// How the stand-in answers an order placed.
#[derive(Debug, Clone, Copy)]
enum PlaceAnswer {
    /// Taken, as [`PLACED_AE_ORDER`].
    Taken,
    /// Taken, the answer saying no number: AliExpress may have it.
    Lost,
    /// Surely refused.
    Refused,
}

/// The number AliExpress gives every order placed with the stand-in.
const PLACED_AE_ORDER: &str = "8100000000000007";

impl StandIn {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cost: Mutex::new("4.31".to_owned()),
            quotes_in: Mutex::new("EUR".to_owned()),
            stock: AtomicU32::new(120),
            offline: AtomicBool::new(false),
            down: AtomicBool::new(false),
            nowhere: AtomicBool::new(false),
            hung: AtomicBool::new(false),
            held: AtomicBool::new(false),
            holding: Notify::new(),
            answer: Notify::new(),
            reads: AtomicUsize::new(0),
            freights: AtomicUsize::new(0),
            searches: AtomicUsize::new(0),
            delivery_cents: AtomicU64::new(0),
            placed: AtomicUsize::new(0),
            place_answers: Mutex::default(),
            ships_from: Mutex::default(),
            read_for: Mutex::new(Vec::new()),
            token_lifetime: AtomicU64::new(30 * 86_400),
            renewals: Mutex::default(),
            expire_time: AtomicU64::new(0),
            dead_tokens: Mutex::default(),
            refused: AtomicUsize::new(0),
            renewals_refused: AtomicBool::new(false),
            renews_as: Mutex::default(),
        })
    }

    /// The refresh token each renewal was asked with, in turn.
    fn renewals(&self) -> Vec<String> {
        self.renewals.lock().unwrap().clone()
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// AliExpress takes `token` no more, as it says of one past its time or
    /// ended early.
    fn end_token(&self, token: &str) {
        self.dead_tokens.lock().unwrap().push(token.to_owned());
    }

    /// How many calls were refused for their token.
    fn refused(&self) -> usize {
        self.refused.load(Ordering::SeqCst)
    }

    /// Listens on a port of its own; its address.
    async fn start(self: Arc<Self>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let stand_in = self.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0; 4096];
                    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(read) => request.extend_from_slice(&chunk[..read]),
                        }
                    }
                    // A delivery lookup goes with each read: answered at
                    // once, it is not one.
                    let line = request
                        .split(|byte| *byte == b'\n')
                        .next()
                        .unwrap_or_default();
                    // Nor is a renewal of the account's access: tokens named
                    // after their turn, lasting what the test says.
                    if String::from_utf8_lossy(line).contains("/rest/auth/token/refresh") {
                        let turn = {
                            let mut renewals = stand_in.renewals.lock().unwrap();
                            renewals.push(query_value(line, "refresh_token"));
                            renewals.len()
                        };
                        let access_token = stand_in
                            .renews_as
                            .lock()
                            .unwrap()
                            .clone()
                            .unwrap_or_else(|| format!("access-{turn}"));
                        let mut body = serde_json::json!({
                            "code": "0",
                            "access_token": access_token,
                            "refresh_token": format!("refresh-{turn}"),
                            "expires_in": stand_in.token_lifetime.load(Ordering::SeqCst),
                            "refresh_expires_in": 0,
                            "account": "shop@example.org",
                        });
                        let expire_time = stand_in.expire_time.load(Ordering::SeqCst);
                        if expire_time != 0 {
                            body["expire_time"] = serde_json::Value::from(expire_time);
                        }
                        if stand_in.renewals_refused.load(Ordering::SeqCst) {
                            body = serde_json::json!({
                                "code": "IllegalRefreshToken",
                                "message": "The specified refresh token is invalid or expired",
                            });
                        }
                        let body = body.to_string();
                        let answer = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        socket.write_all(answer.as_bytes()).await.unwrap();
                        return;
                    }
                    // Whatever is asked with a token AliExpress takes no more
                    // is refused, as the gateway does before looking at it.
                    let session = query_value(line, "session");
                    if stand_in.dead_tokens.lock().unwrap().contains(&session) {
                        stand_in.refused.fetch_add(1, Ordering::SeqCst);
                        let body = serde_json::json!({ "error_response": {
                            "type": "ISV",
                            "code": "IllegalAccessToken",
                            "msg": "The specified access token is invalid or expired",
                            "request_id": "213ba8d017955902042707278",
                        } })
                        .to_string();
                        let answer = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        socket.write_all(answer.as_bytes()).await.unwrap();
                        return;
                    }
                    if String::from_utf8_lossy(line).contains("method=aliexpress.ds.freight.query")
                    {
                        stand_in.freights.fetch_add(1, Ordering::SeqCst);
                        let body = stand_in.freight().to_string();
                        let answer = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        socket.write_all(answer.as_bytes()).await.unwrap();
                        return;
                    }
                    // Nor is a member's search.
                    if String::from_utf8_lossy(line).contains("method=aliexpress.ds.text.search") {
                        stand_in.searches.fetch_add(1, Ordering::SeqCst);
                        let body = StandIn::found(&query_value(line, "pageIndex")).to_string();
                        let answer = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        socket.write_all(answer.as_bytes()).await.unwrap();
                        return;
                    }
                    // Placing an order is no read either.
                    if String::from_utf8_lossy(line).contains("method=aliexpress.ds.order.create") {
                        stand_in.placed.fetch_add(1, Ordering::SeqCst);
                        let answer = stand_in
                            .place_answers
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or(PlaceAnswer::Taken);
                        let result = match answer {
                            PlaceAnswer::Taken => serde_json::json!({
                                "is_success": true, "order_list": { "number": [PLACED_AE_ORDER] },
                            }),
                            PlaceAnswer::Lost => {
                                serde_json::json!({ "is_success": true, "order_list": [] })
                            }
                            PlaceAnswer::Refused => serde_json::json!({
                                "is_success": false,
                                "error_code": "B_DROPSHIPPER_DELIVERY_ADDRESS_VALIDATE_FAIL",
                                "error_msg": "address",
                            }),
                        };
                        let body = serde_json::json!({
                            "aliexpress_ds_order_create_response": { "result": result },
                        })
                        .to_string();
                        let answer = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        socket.write_all(answer.as_bytes()).await.unwrap();
                        return;
                    }
                    stand_in.reads.fetch_add(1, Ordering::SeqCst);
                    stand_in
                        .read_for
                        .lock()
                        .unwrap()
                        .push(query_value(line, "ship_to_country"));
                    if stand_in.hung.load(Ordering::SeqCst) {
                        return std::future::pending::<()>().await;
                    }
                    if stand_in.held.load(Ordering::SeqCst) {
                        stand_in.holding.notify_one();
                        stand_in.answer.notified().await;
                    }
                    let answer = if stand_in.down.load(Ordering::SeqCst) {
                        "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned()
                    } else {
                        let body = stand_in.product().to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    };
                    socket.write_all(answer.as_bytes()).await.unwrap();
                });
            }
        });
        url
    }

    /// The answer to `aliexpress.ds.text.search`: on the first page the
    /// shop's item and two it does not sell, one of them with no combination
    /// in its address; nothing past it.
    fn found(page: &str) -> serde_json::Value {
        let item = |id: &str, title: &str, price: &str, score: &str, sku: &str| {
            serde_json::json!({
                "itemId": id,
                "title": title,
                "itemMainPic": format!("https://ae-pic.example/{id}.jpg"),
                "itemUrl": format!("//www.aliexpress.com/item/{id}.html{sku}"),
                "targetSalePrice": price,
                "targetOriginalPriceCurrency": "EUR",
                "orders": "1,000+",
                "score": score,
                "evaluateRate": if score.is_empty() { "" } else { "96.0" },
                "cateId": "15,200003696",
            })
        };
        let products = if page == "1" {
            vec![
                item(
                    AE_PRODUCT,
                    "Cat Tunnel",
                    "4.31",
                    "4.8",
                    "?skuId=12000037001",
                ),
                item(
                    "1005009000000002",
                    "Cat Tunnel Mini",
                    "2.10",
                    "",
                    "?skuId=12000039001",
                ),
                item("1005009000000003", "Cat Tunnel XL", "19.90", "4.2", ""),
            ]
        } else {
            Vec::new()
        };
        serde_json::json!({ "aliexpress_ds_text_search_response": {
            "code": "00",
            "data": {
                "totalCount": if page == "1" { 3 } else { 0 },
                "products": { "selection_search_product": products },
            },
        } })
    }

    /// The answer to `aliexpress.ds.freight.query`: AliExpress ships it.
    fn freight(&self) -> serde_json::Value {
        let cents = self.delivery_cents.load(Ordering::SeqCst);
        let mut option = serde_json::json!({
            "code": "CAINIAO_STANDARD",
            "free_shipping": cents == 0,
            "shipping_fee_cent": cents.to_string(),
            "shipping_fee_currency": "EUR",
            "tracking": true,
            "min_delivery_days": 7,
            "max_delivery_days": 12,
        });
        if let Some(country) = self.ships_from.lock().unwrap().clone() {
            option["ship_from_country"] = serde_json::Value::from(country);
        }
        let options = match self.nowhere.load(Ordering::SeqCst) {
            true => vec![],
            false => vec![option],
        };
        serde_json::json!({ "aliexpress_ds_freight_query_response": { "result": {
            "success": true,
            "delivery_options": { "delivery_option_d_t_o": options },
        } } })
    }

    /// The answer to `aliexpress.ds.product.get`.
    fn product(&self) -> serde_json::Value {
        let status = if self.offline.load(Ordering::SeqCst) {
            "offline"
        } else {
            "onSelling"
        };
        let quotes_in = self.quotes_in.lock().unwrap().clone();
        let sku = |id: &str, colour: &str, cost: &str, stock: u32| {
            serde_json::json!({
                "sku_id": id,
                "sku_attr": format!("14:1#{colour}"),
                "offer_sale_price": cost,
                "currency_code": quotes_in,
                "sku_available_stock": stock,
                "sku_stock": stock > 0,
                "ae_sku_property_dtos": { "ae_sku_property_d_t_o": [
                    { "sku_property_name": "Colour", "sku_property_value": colour },
                ] },
            })
        };
        serde_json::json!({ "aliexpress_ds_product_get_response": {
            "rsp_code": "200",
            "result": {
                "ae_item_base_info_dto": {
                    "product_id": AE_PRODUCT.parse::<u64>().unwrap(),
                    "subject": "Cat Tunnel",
                    "detail": "<p>Crinkly.</p>",
                    "currency_code": "CNY",
                    "product_status_type": status,
                },
                "ae_item_sku_info_dtos": { "ae_item_sku_info_d_t_o": [
                    sku("12000037001", "Rose", &self.cost.lock().unwrap(), self.stock.load(Ordering::SeqCst)),
                    sku("12000037002", "Blue", "5.50", 9),
                ] },
            },
        } })
    }
}

/// The value of `name` in the query of a request's first line, as sent.
fn query_value(line: &[u8], name: &str) -> String {
    let line = String::from_utf8_lossy(line);
    let prefix = format!("{name}=");
    line.split_whitespace()
        .nth(1)
        .and_then(|target| target.split_once('?'))
        .and_then(|(_, query)| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix(prefix.as_str()))
        })
        .unwrap_or_default()
        .to_owned()
}

/// A shop selling as a company whose account is connected, one item imported.
struct Shop {
    /// The store's file, for what is built on it apart (a mailroom).
    turso: evento::Turso,
    store: Evento,
    db: Db,
    aliexpress: Arc<Aliexpress>,
    stand_in: Arc<StandIn>,
    /// The payment provider, holding the payments of the orders to place.
    provider: Arc<FakeGateway>,
    payments: Arc<Payments>,
    /// Which of the nodes up this one is: what the sweeps go by.
    share: Arc<Mutex<Share>>,
    /// Which of the nodes up that see an event's work group this one is: what
    /// the sagas go by.
    work_group_share: Arc<Mutex<Share>>,
    tenant: TenantState,
    link_id: String,
    product_id: String,
}

impl Shop {
    /// The shop, buying for FR in EUR, its imports priced without the EU's
    /// charges on imports.
    async fn new() -> Self {
        Self::charging(0, 0).await
    }

    /// The shop, its imports charged `duty_cents` and `fee_cents` (euro
    /// cents) when they ship into the EU from outside; the euro buys 4.25
    /// zlotys today.
    async fn charging(duty_cents: u64, fee_cents: u64) -> Self {
        Self::with(duty_cents, fee_cents, 0, 86_400_000).await
    }

    /// The shop, its company's account placing `orders_per_hour` orders an
    /// hour at most.
    async fn pacing(orders_per_hour: u32) -> Self {
        Self::with(0, 0, orders_per_hour, 86_400_000).await
    }

    /// The shop, on a platform whose app makes `calls_per_day` calls a day.
    async fn spending(calls_per_day: u64) -> Self {
        Self::with(0, 0, 0, calls_per_day).await
    }

    async fn with(
        duty_cents: u64,
        fee_cents: u64,
        orders_per_hour: u32,
        calls_per_day: u64,
    ) -> Self {
        let turso = evento::Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&turso).await.unwrap();
        let db = Db::from(turso.clone());
        let store = Evento::new(turso.clone());
        let stand_in = StandIn::new();
        let share = Arc::new(Mutex::new(Share::ALONE));
        let work_group_share = Arc::new(Mutex::new(Share::ALONE));
        let (all, work_group) = (share.clone(), work_group_share.clone());
        let quota = Arc::new(crate::media::Quota::new(db.clone(), None));
        let aliexpress = Aliexpress::new(
            Some(Sealer::new("aliexpress-test", "secret")),
            &AliexpressConfig {
                app_key: Some("key".to_owned()),
                app_secret: Some("secret".to_owned()),
                api_url: Some(stand_in.clone().start().await),
                authorize_url: None,
                sync_check_secs: 3600,
                sync_every_secs: 3600,
                order_read_every_secs: 86_400,
                parcel_read_every_secs: 1,
                calls_per_day,
                read_fresh_secs: 60,
                import_duty_cents: duty_cents,
                import_fee_cents: fee_cents,
                orders_per_hour,
            },
            false,
            quota,
            Arc::new(move |among| match among {
                Among::All => *all.lock().unwrap(),
                Among::WorkGroup(_) => *work_group.lock().unwrap(),
            }),
            Arc::new({
                let mut rates = timada_invoicing::rates::RateTable::default();
                rates.insert(
                    &timada_core::civil::format_date(crate::auth::now()),
                    "PLN",
                    "4.2500",
                );
                rates
            }),
        )
        .unwrap();

        let tenancy = timada_tenancy::Command(store.clone());
        let tenant = tenancy
            .create_tenant(CreateTenant {
                name: "Acme".into(),
                owner_user_id: ALICE.into(),
            })
            .await
            .unwrap();
        let company = tenancy
            .create_company(
                ALICE,
                LegalIdentity {
                    legal_name: "Acme SAS".into(),
                    legal_form: "SAS".into(),
                    siret: "12002701600092".into(),
                    line1: "1 rue de la Paix".into(),
                    postal_code: "75002".into(),
                    city: "Paris".into(),
                    country: "FR".into(),
                    contact_email: "shop@example.org".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        tenancy
            .link_tenant(ALICE, &company.id, &tenant.id, None)
            .await
            .unwrap();
        let provider = FakeGateway::new();
        let payments = Arc::new(Payments::new(
            Some(Sealer::new("payments", "secret")),
            provider.clone(),
        ));
        tenancy
            .configure_payments(
                ALICE,
                &tenant.id,
                ConfigurePayments {
                    provider: PROVIDER_STRIPE.into(),
                    publishable_key: "pk_test_123".into(),
                    secret_key_sealed: payments.seal(&tenant.id, "sk_test_good").unwrap(),
                    webhook_secret_sealed: payments.seal(&tenant.id, "whsec_test").unwrap(),
                },
            )
            .await
            .unwrap();
        tenancy
            .authorize_aliexpress(
                ALICE,
                &company.id,
                AuthorizeAliexpress {
                    access_token_sealed: aliexpress.seal(&company.id, "token").unwrap(),
                    refresh_token_sealed: aliexpress.seal(&company.id, "refresh").unwrap(),
                    expires_at: crate::auth::now() + 30 * 86_400,
                    refresh_expires_at: 0,
                    account: "shop@example.org".into(),
                },
            )
            .await
            .unwrap();
        let pricing = Pricing::flat(PricingRule {
            multiplier_bps: 20_000,
            plus_cents: 0,
            rounding: Rounding::Cent,
        });
        tenancy
            .configure_aliexpress(
                ALICE,
                &tenant.id,
                ConfigureAliexpress {
                    ship_to_country: "FR".into(),
                    currency: "EUR".into(),
                    language: "fr".into(),
                    pricing: Some(pricing.clone()),
                    price_tolerance_bps: 0,
                    duty_paid: false,
                },
            )
            .await
            .unwrap();
        let tenant = tenancy.load_tenant(&tenant.id).await.unwrap().unwrap();

        // The import, as the subscription makes it.
        let catalog = timada_catalog::Command::new(store.clone(), &tenant.id);
        let links = timada_aliexpress::Command::new(store.clone(), &tenant.id);
        let link_id = links.request_import(ALICE, AE_PRODUCT).await.unwrap();
        let product = AeProduct::from_response(AE_PRODUCT, &stand_in.product()).unwrap();
        let mapped = map_product(&product, "EUR", Some(&pricing)).unwrap();
        let imported = import_one(
            &catalog,
            ALICE,
            &mapped.seed,
            Path::new(""),
            Arc::new(NoImages),
            &ImportOptions {
                publish: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let skus = track_imported(
            &catalog,
            ALICE,
            &imported.product_id,
            &imported.variant_ids,
            &mapped.skus,
        )
        .await
        .unwrap();
        links
            .record_import(ALICE, &link_id, &imported.product_id, skus)
            .await
            .unwrap();

        let shop = Self {
            turso,
            store,
            db,
            aliexpress,
            stand_in,
            provider,
            payments,
            share,
            work_group_share,
            tenant,
            link_id,
            product_id: imported.product_id,
        };
        shop.follow_read_models().await;
        shop
    }

    fn links(&self) -> timada_aliexpress::Command<Evento> {
        timada_aliexpress::Command::new(self.store.clone(), &self.tenant.id)
    }

    /// How many events the link's stream holds.
    async fn version(&self) -> u16 {
        self.links()
            .load_link_versioned(&self.link_id)
            .await
            .unwrap()
            .unwrap()
            .1
    }

    /// Reads the item now.
    async fn sync(&self, mode: SyncMode<'_>) -> SyncResult {
        let company = self
            .aliexpress
            .company_of(&self.store, &self.tenant)
            .await
            .unwrap()
            .unwrap();
        self.aliexpress
            .sync_link(
                &self.db,
                &self.store,
                &self.tenant,
                &company,
                &self.link_id,
                mode,
            )
            .await
            .unwrap()
    }

    /// The price and stock of the first combination, in the catalog.
    async fn rose(&self) -> (u64, u32) {
        let catalog = timada_catalog::Command::new(self.store.clone(), &self.tenant.id);
        let product = catalog
            .load_product(&self.product_id)
            .await
            .unwrap()
            .unwrap();
        let rose = &product.variants[0];
        let stock = catalog
            .load_stock(&self.product_id, Some(&rose.id))
            .await
            .unwrap()
            .unwrap();
        (rose.price.amount_cents, stock.on_hand)
    }

    /// The row of the item in the read model.
    async fn row(&self) -> timada_aliexpress::LinkRow {
        self.follow_read_models().await;
        timada_aliexpress::link_of_product(&self.db, &self.tenant.id, &self.product_id)
            .await
            .unwrap()
            .unwrap()
    }

    async fn follow_read_models(&self) {
        timada_aliexpress::read_model_subscription::<Evento>(self.db.clone())
            .run_once(&self.store)
            .await
            .unwrap();
    }

    /// The node's subscription catches up with the carts.
    async fn follow_carts(&self) {
        reads_subscription::<Evento>(self.aliexpress.clone(), self.db.clone(), self.store.clone())
            .run_once(&self.store)
            .await
            .unwrap();
    }

    /// What a payment asks for its cart holding the item.
    fn goods(&self) -> AliexpressGoods {
        AliexpressGoods::new(self.aliexpress.clone(), self.db.clone(), self.store.clone())
    }

    /// Sets when the item was last read, as this node knows it: the read
    /// its stream recorded (the import) and the node's own record of it.
    async fn read_at(&self, at: u64) {
        self.db
            .execute(
                "UPDATE aliexpress_products SET last_synced_at = ?1",
                (at as i64,),
            )
            .await
            .unwrap();
        self.db
            .execute(
                "INSERT INTO aliexpress_read_times (tenant_id, id, tried_at, synced_at)
                 VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT (tenant_id, id) DO UPDATE SET
                    tried_at = excluded.tried_at, synced_at = excluded.synced_at",
                (self.tenant.id.as_str(), self.link_id.as_str(), at as i64),
            )
            .await
            .unwrap();
    }

    /// A shopper puts the first combination in a cart. The item is on sale.
    async fn add_to_cart(&self) {
        let catalog = timada_catalog::Command::new(self.store.clone(), &self.tenant.id);
        let product = catalog
            .load_product(&self.product_id)
            .await
            .unwrap()
            .unwrap();
        if !product.is_published() {
            catalog
                .publish_product(ALICE, &self.product_id)
                .await
                .unwrap();
        }
        let orders = timada_orders::Command::new(self.store.clone(), &self.tenant.id);
        orders
            .start_cart(
                timada_orders::STOREFRONT_ACTOR,
                timada_orders::CartItem {
                    product_id: self.product_id.clone(),
                    variant_id: Some(product.variants[0].id.clone()),
                    quantity: 1,
                },
            )
            .await
            .unwrap();
    }

    /// A node of two that does not hold the item.
    fn elsewhere(&self) -> Share {
        share_without(&self.link_id)
    }
}

/// A node of two that does not hold the item or order `id`.
fn share_without(id: &str) -> Share {
    let holder = (0..2)
        .find(|&index| Share { index, of: 2 }.owns(id))
        .unwrap();
    Share {
        index: 1 - holder,
        of: 2,
    }
}

#[tokio::test]
async fn a_read_that_finds_nothing_new_writes_nothing_and_notes_when_it_was() {
    let shop = Shop::new().await;
    let version = shop.version().await;
    shop.read_at(100).await;
    let before = crate::auth::now() as i64;

    let result = shop.sync(SyncMode::Routine).await;

    assert_eq!(
        result,
        SyncResult::Synced {
            offline: false,
            repriced: 0
        }
    );
    assert_eq!(shop.stand_in.reads(), 1);
    assert_eq!(shop.version().await, version, "no event on the link");
    let row = shop.row().await;
    assert!(
        row.last_synced_at >= Some(before),
        "{:?}",
        row.last_synced_at
    );
    assert!(row.last_tried_at >= Some(before), "{:?}", row.last_tried_at);
}

#[tokio::test]
async fn a_read_that_only_finds_the_stock_moved_counts_it_in_the_catalog_alone() {
    let shop = Shop::new().await;
    let version = shop.version().await;
    assert_eq!(shop.rose().await, (862, 20), "120 is plenty, counted as 20");

    shop.stand_in.stock.store(7, Ordering::SeqCst);
    shop.sync(SyncMode::Routine).await;

    assert_eq!(shop.rose().await, (862, 7));
    assert_eq!(shop.version().await, version, "no event on the link");
}

/// A well-stocked item's count moving with AliExpress's own sales writes no
/// stock at all: past plenty, the shop counts it as plenty (#472).
#[tokio::test]
async fn a_well_stocked_items_count_moving_writes_nothing() {
    use evento::ProjectionAggregate;

    let shop = Shop::new().await;
    let catalog = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id);
    let rose = catalog
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap()
        .variants[0]
        .id
        .clone();
    let stock_version = async || {
        catalog
            .load_stock(&shop.product_id, Some(&rose))
            .await
            .unwrap()
            .unwrap()
            .aggregate_version()
            .unwrap()
    };
    let before = stock_version().await;

    for left in [118, 64, 20] {
        shop.stand_in.stock.store(left, Ordering::SeqCst);
        shop.sync(SyncMode::Routine).await;
        assert_eq!(shop.rose().await, (862, 20), "{left} left");
    }
    assert_eq!(stock_version().await, before);

    // Few, each one counts.
    shop.stand_in.stock.store(19, Ordering::SeqCst);
    shop.sync(SyncMode::Routine).await;
    assert_eq!(shop.rose().await, (862, 19));
    assert_eq!(stock_version().await, before + 1);
}

#[tokio::test]
async fn a_read_that_finds_a_new_cost_records_it_and_follows_the_rule() {
    let shop = Shop::new().await;
    let version = shop.version().await;

    *shop.stand_in.cost.lock().unwrap() = "5.00".to_owned();
    let result = shop.sync(SyncMode::Routine).await;

    assert_eq!(
        result,
        SyncResult::Synced {
            offline: false,
            repriced: 1
        }
    );
    assert_eq!(shop.rose().await.0, 1000);
    assert_eq!(shop.version().await, version + 1);
    let link = shop
        .links()
        .load_link_by_id(&shop.link_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.skus[0].cost_cents, 500);
}

#[tokio::test]
async fn a_read_prices_the_delivery_aliexpress_charges_in() {
    let shop = Shop::new().await;

    shop.stand_in.delivery_cents.store(500, Ordering::SeqCst);
    let result = shop.sync(SyncMode::Asked { by: ALICE }).await;

    assert!(matches!(result, SyncResult::Synced { .. }), "{result:?}");
    assert_eq!(shop.rose().await.0, 1862, "(4.31 + 5.00) × 2");
    let link = shop
        .links()
        .load_link_by_id(&shop.link_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.skus[0].cost_cents, 931);
    assert_eq!(shop.stand_in.reads(), 1, "the delivery lookup is no read");
}

/// Goods AliExpress ships into the EU from outside cost the EU's charges on
/// imports on top (#557): the duty with France's 20 % VAT, and the fee.
/// Goods shipped from inside the EU cost none.
#[tokio::test]
async fn a_read_prices_what_bringing_goods_into_the_eu_costs() {
    let shop = Shop::charging(300, 200).await;
    shop.stand_in.delivery_cents.store(500, Ordering::SeqCst);

    *shop.stand_in.ships_from.lock().unwrap() = Some("CN".to_owned());
    let result = shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert!(matches!(result, SyncResult::Synced { .. }), "{result:?}");
    assert_eq!(
        shop.rose().await.0,
        2_982,
        "(4.31 + 5.00 + 3.00 + 0.60 + 2.00) × 2"
    );
    let link = shop
        .links()
        .load_link_by_id(&shop.link_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.skus[0].cost_cents, 1_491);

    *shop.stand_in.ships_from.lock().unwrap() = Some("FR".to_owned());
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.rose().await.0, 1_862, "(4.31 + 5.00) × 2");
}

/// What the EU's charges on imports come to, by where the goods go and where
/// they ship from: in the market's currency, at the day's euro rate.
#[tokio::test]
async fn the_charges_on_imports_follow_the_market_and_where_goods_ship_from() {
    let shop = Shop::charging(300, 200).await;
    let now = crate::auth::now();
    let market = |country: &str, currency: &str| timada_aliexpress::Market {
        ship_to_country: country.to_owned(),
        currency: currency.to_owned(),
        language: "fr".to_owned(),
    };
    let charge = |market: timada_aliexpress::Market, ships_from: Option<&'static str>| {
        let aliexpress = shop.aliexpress.clone();
        async move { aliexpress.import_charge(&market, ships_from, now).await }
    };
    let france = timada_aliexpress::ImportCharge {
        duty_cents: 360,
        fee_cents: 200,
        low_value_cents: 15_000,
        vat_bps: 2_000,
    };
    assert_eq!(charge(market("FR", "EUR"), Some("CN")).await, Some(france));
    // Most of what AliExpress sells ships from China: no word is China's.
    assert_eq!(charge(market("FR", "EUR"), None).await, Some(france));
    // Italy's VAT on the duty is 22 %.
    assert_eq!(
        charge(market("IT", "EUR"), Some("CN"))
            .await
            .map(|charge| charge.duty_cents),
        Some(366)
    );
    // From a warehouse inside the EU, or to a market outside it: nothing.
    assert_eq!(charge(market("FR", "EUR"), Some("ES")).await, None);
    assert_eq!(charge(market("US", "USD"), Some("CN")).await, None);
    // Another currency, at the day's rate: 3.69 € of duty (Poland's VAT is
    // 23 %) at 4.25 is 15.68 zł.
    assert_eq!(
        charge(market("PL", "PLN"), Some("CN")).await,
        Some(timada_aliexpress::ImportCharge {
            duty_cents: 1_568,
            fee_cents: 850,
            low_value_cents: 63_750,
            vat_bps: 2_300,
        })
    );
    // No euro rate for the currency: priced without, said in the log.
    assert_eq!(charge(market("SE", "SEK"), Some("CN")).await, None);
    // The operator charges nothing.
    let free = Shop::new().await;
    assert_eq!(
        free.aliexpress
            .import_charge(&market("FR", "EUR"), Some("CN"), now)
            .await,
        None
    );
}

/// What the border is to goods, by where they go and where they ship from:
/// into the EU what AliExpress adds is in the cost, anywhere else the shop's
/// own figures count, unless the goods are in the country already or the
/// shop said its orders come duty paid (#868).
#[test]
fn the_border_follows_the_market_and_where_goods_ship_from() {
    use super::Met;
    // Into the EU: in the cost from outside, nothing from inside, whatever
    // the shop says of duty.
    assert_eq!(Met::of("FR", false, Some("CN")), Met::InCost);
    assert_eq!(Met::of("FR", false, None), Met::InCost);
    assert_eq!(Met::of("FR", true, Some("CN")), Met::InCost);
    assert_eq!(Met::of("FR", false, Some("es")), Met::Free);
    // Outside it: the shop's costs say, for goods from abroad or from
    // where AliExpress does not say.
    assert_eq!(Met::of("US", false, Some("CN")), Met::Charged);
    assert_eq!(Met::of("US", false, None), Met::Charged);
    assert_eq!(Met::of("US", true, Some("CN")), Met::Free);
    // From inside the country no border, but the supplier's tax (#887),
    // duty paid or not.
    assert_eq!(Met::of("US", false, Some("us")), Met::Inside);
    assert_eq!(Met::of("US", true, Some("US")), Met::Inside);
    // The EU is one territory, two other countries are not.
    assert_eq!(Met::of("US", false, Some("CA")), Met::Charged);
}

/// A shop that buys for the United States says what the border takes there
/// on its Costs page: its rule prices from the cost with it, the cost itself
/// stays what AliExpress asks, and goods shipped from a warehouse in the
/// country, or orders charged duty paid, count nothing (#868).
#[tokio::test]
async fn outside_the_eu_the_rule_prices_from_what_the_shop_says_the_border_takes() {
    let shop = Shop::new().await;
    let tenancy = timada_tenancy::Command(shop.store.clone());
    let tenant_id = shop.tenant.id.clone();
    let pricing = shop.tenant.aliexpress_pricing.clone();
    let buying_for_the_us = async |shop: Shop, duty_paid: bool| {
        tenancy
            .configure_aliexpress(
                ALICE,
                &tenant_id,
                ConfigureAliexpress {
                    ship_to_country: "US".into(),
                    currency: "EUR".into(),
                    language: "en".into(),
                    pricing: pricing.clone(),
                    price_tolerance_bps: 0,
                    duty_paid,
                },
            )
            .await
            .unwrap();
        Shop {
            tenant: tenancy.load_tenant(&tenant_id).await.unwrap().unwrap(),
            ..shop
        }
    };
    let shop = buying_for_the_us(shop, false).await;
    let catalog = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id);
    let costs = async || catalog.load_product_costs(&shop.product_id).await.unwrap();

    // The shop said nothing of the border yet: the cost alone.
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.rose().await.0, 862);

    catalog
        .set_sale_costs(
            ALICE,
            timada_catalog::ShopCosts {
                currency: "EUR".into(),
                import_bps: 2_500,
                import_cents: 277,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // 4.31 + 25 % (1.08) + 2.77 is 8.16, doubled.
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.rose().await.0, 1_632);
    let known = costs().await;
    assert!(!known.border_free);
    assert_eq!(
        known.variants.values().min(),
        Some(&431),
        "the border is not in the cost: the margin has its own line for it"
    );

    // From a warehouse in the country: no border, and the catalog knows.
    // The shop said nothing of its supplier's tax yet.
    *shop.stand_in.ships_from.lock().unwrap() = Some("US".to_owned());
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.rose().await.0, 862);
    let known = costs().await;
    assert!(known.shipped_inside && !known.border_free);
    // Once it says 8 %, as AliExpress adds on such an order (#887):
    // 4.31 + 0.34 is 4.65, doubled, and nothing of the border.
    catalog
        .set_sale_costs(
            ALICE,
            timada_catalog::ShopCosts {
                currency: "EUR".into(),
                import_bps: 2_500,
                import_cents: 277,
                supplier_tax_bps: 800,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.rose().await.0, 930);

    // From China again, and the shop says its orders come duty paid.
    *shop.stand_in.ships_from.lock().unwrap() = Some("CN".to_owned());
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.rose().await.0, 1_632);
    let known = costs().await;
    assert!(!known.border_free && !known.shipped_inside);
    let shop = buying_for_the_us(shop, true).await;
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.rose().await.0, 862);
    let catalog = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id);
    assert!(
        catalog
            .load_product_costs(&shop.product_id)
            .await
            .unwrap()
            .border_free
    );
}

#[tokio::test]
async fn a_read_brings_in_the_days_the_delivery_takes() {
    let shop = Shop::new().await;

    let result = shop.sync(SyncMode::Asked { by: ALICE }).await;

    assert!(matches!(result, SyncResult::Synced { .. }), "{result:?}");
    let product = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id)
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        product.delivery_days,
        Some(timada_catalog::DeliveryDays::new(7, 12).unwrap())
    );
}

#[tokio::test]
async fn a_read_a_member_waits_for_records_its_outcome_even_when_nothing_changed() {
    let shop = Shop::new().await;
    let version = shop.version().await;

    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.version().await, version + 1);

    // The dashboard's own, finding nothing new, writes nothing.
    shop.sync(SyncMode::Routine).await;
    assert_eq!(shop.version().await, version + 1);
}

#[tokio::test]
async fn a_change_the_read_does_not_hold_leaves_the_read_its_record() {
    let shop = Arc::new(Shop::new().await);
    *shop.stand_in.cost.lock().unwrap() = "5.00".to_owned();
    shop.stand_in.held.store(true, Ordering::SeqCst);
    let read = tokio::spawn({
        let shop = shop.clone();
        async move { shop.sync(SyncMode::Asked { by: ALICE }).await }
    });
    shop.stand_in.holding.notified().await;

    // The merchant gives the product its own rule while the read is out: it
    // changes nothing the read knew of, and the next read prices by it.
    shop.links()
        .set_pricing(
            ALICE,
            &shop.link_id,
            Some(Pricing::flat(PricingRule {
                multiplier_bps: 30_000,
                plus_cents: 0,
                rounding: Rounding::Cent,
            })),
        )
        .await
        .unwrap();
    let version = shop.version().await;
    shop.stand_in.answer.notify_one();

    assert_eq!(
        read.await.unwrap(),
        SyncResult::Synced {
            offline: false,
            repriced: 1
        }
    );
    assert_eq!(
        shop.version().await,
        version + 1,
        "the member has their answer"
    );
    let link = shop
        .links()
        .load_link_by_id(&shop.link_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.skus[0].cost_cents, 500);
}

#[tokio::test]
async fn a_combination_added_during_a_read_wins_over_the_reads_record() {
    let shop = Arc::new(Shop::new().await);
    *shop.stand_in.cost.lock().unwrap() = "5.00".to_owned();
    shop.stand_in.held.store(true, Ordering::SeqCst);
    let read = tokio::spawn({
        let shop = shop.clone();
        async move { shop.sync(SyncMode::Routine).await }
    });
    shop.stand_in.holding.notified().await;

    // The read does not know this one: recorded, it would forget it.
    let version = shop.version().await;
    let added = SkuLink {
        sku_id: "12000037009".to_owned(),
        variant_id: Some("green".to_owned()),
        cost_cents: 300,
    };
    shop.links()
        .record_combinations_added(ALICE, &shop.link_id, version, vec![added.clone()])
        .await
        .unwrap();
    shop.stand_in.answer.notify_one();

    assert_eq!(read.await.unwrap(), SyncResult::Skipped);
    let link = shop
        .links()
        .load_link_by_id(&shop.link_id)
        .await
        .unwrap()
        .unwrap();
    assert!(link.skus.contains(&added));
    assert_eq!(
        shop.rose().await.0,
        1000,
        "the catalog is in step all the same"
    );
}

#[tokio::test]
async fn the_same_failure_is_recorded_once_and_the_next_read_clears_it() {
    let shop = Shop::new().await;
    let version = shop.version().await;
    shop.stand_in.down.store(true, Ordering::SeqCst);

    assert!(matches!(
        shop.sync(SyncMode::Routine).await,
        SyncResult::Failed(_)
    ));
    assert_eq!(shop.version().await, version + 1);
    assert!(matches!(
        shop.sync(SyncMode::Routine).await,
        SyncResult::Failed(_)
    ));
    assert_eq!(shop.version().await, version + 1, "the same reason again");
    let row = shop.row().await;
    assert!(row.last_error.is_some());

    // A member asked: they read what became of their read.
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.version().await, version + 2);

    // Back: nothing changed, but the problem is no more.
    shop.stand_in.down.store(false, Ordering::SeqCst);
    shop.sync(SyncMode::Routine).await;
    assert_eq!(shop.version().await, version + 3);
    assert_eq!(shop.row().await.last_error, None);
}

/// The sweep reads what is due itself: no request goes on the item's stream,
/// and a read that finds nothing new writes nothing there (#472).
#[tokio::test]
async fn the_sweep_reads_once_a_period_what_is_due() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let now = crate::auth::now();

    assert_eq!(sweep.read_due(now).await.unwrap(), 0, "just imported");

    let later = now + shop.aliexpress.sync_every_secs() + 1;
    let version = shop.version().await;
    assert_eq!(sweep.read_due(later).await.unwrap(), 1);
    assert_eq!(shop.stand_in.reads(), 1);
    assert_eq!(shop.version().await, version, "nothing new to record");
    assert_eq!(sweep.read_due(later).await.unwrap(), 0, "read already");
    assert_eq!(shop.stand_in.reads(), 1);

    // A node holding another share leaves it alone.
    *shop.share.lock().unwrap() = shop.elsewhere();
    let after = later + shop.aliexpress.sync_every_secs() + 1;
    assert_eq!(sweep.read_due(after).await.unwrap(), 0);
    assert_eq!(shop.stand_in.reads(), 1);
}

#[tokio::test]
async fn a_shop_that_cannot_read_is_passed_over_without_a_read() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let tenancy = timada_tenancy::Command(shop.store.clone());
    tenancy
        .remove_aliexpress(ALICE, &shop.tenant.id)
        .await
        .unwrap();
    let later = crate::auth::now() + shop.aliexpress.sync_every_secs() + 1;
    let version = shop.version().await;

    assert_eq!(sweep.read_due(later).await.unwrap(), 1);

    assert_eq!(shop.version().await, version);
    assert_eq!(shop.row().await.last_tried_at, Some(later as i64));
    assert_eq!(shop.stand_in.reads(), 0);
    assert_eq!(sweep.read_due(later).await.unwrap(), 0, "passed over");
}

#[tokio::test]
async fn the_read_model_hears_what_makes_a_product_matter() {
    let shop = Shop::new().await;
    let matters = async || -> (bool, Option<i64>) {
        shop.follow_read_models().await;
        shop.db
            .fetch_one("SELECT published, wanted_at FROM aliexpress_products", ())
            .await
            .unwrap()
    };
    assert_eq!(matters().await, (false, None), "a draft nobody wants");

    // On sale, and in a cart.
    shop.add_to_cart().await;
    let (published, wanted_at) = matters().await;
    assert!(published);
    let in_cart = wanted_at.unwrap();

    // Bought: an order names its lines.
    evento::append("an-order")
        .tenant(&shop.tenant.id)
        .original_version(0)
        .event(&timada_orders::aggregator::Placed {
            reference: "K7Q4-MZP2".to_owned(),
            cart_id: "a-cart".to_owned(),
            email: "ada@example.com".to_owned(),
            shipping: Default::default(),
            note: None,
            lines: vec![timada_orders::OrderLine {
                product_id: shop.product_id.clone(),
                quantity: 1,
                ..Default::default()
            }],
            currency: "EUR".to_owned(),
            total_cents: 862,
            payment: Default::default(),
            supplier: Some(timada_aliexpress::ALIEXPRESS_SUPPLIER.to_owned()),
            placed_by: "storefront".to_owned(),
        })
        .commit(&shop.store)
        .await
        .unwrap();
    assert!(matters().await.1.unwrap() >= in_cart);
    shop.db
        .execute("UPDATE aliexpress_products SET wanted_at = 100", ())
        .await
        .unwrap();
    timada_aliexpress::note_wanted(&shop.db, &shop.tenant.id, &shop.product_id, 50)
        .await
        .unwrap();
    assert_eq!(matters().await.1, Some(100), "it only moves forward");

    // Off sale.
    timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id)
        .unpublish_product(ALICE, &shop.product_id)
        .await
        .unwrap();
    assert!(!matters().await.0);
}

#[tokio::test]
async fn the_sweep_spends_the_day_on_what_shoppers_want_first() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    // Another shop's product on sale, tried long before this one.
    let on_sale = timada_aliexpress::LinkState {
        id: "other-item".to_owned(),
        product_id: Some("other-product".to_owned()),
        status: timada_aliexpress::LinkStatus::Linked,
        last_synced_at: Some(100),
        ..Default::default()
    };
    timada_aliexpress::upsert_link(&shop.db, "other-shop", &on_sale)
        .await
        .unwrap();
    timada_aliexpress::note_published(&shop.db, "other-shop", "other-product", true)
        .await
        .unwrap();
    shop.add_to_cart().await;
    shop.follow_read_models().await;

    let now = crate::auth::now();
    let later = now + shop.aliexpress.sync_every_secs() + 1;
    let due =
        timada_aliexpress::links_due(&shop.db, later as i64, now as i64 - 60, Share::ALONE, 10)
            .await
            .unwrap();
    let ids: Vec<&str> = due.iter().map(|link| link.id.as_str()).collect();
    assert_eq!(ids, [shop.link_id.as_str(), "other-item"]);

    // The other shop is not connected, so only this one's is read.
    assert_eq!(sweep.read_due(later).await.unwrap(), 2);
    assert_eq!(shop.stand_in.reads(), 1);
}

impl Shop {
    /// A paid order placed on AliExpress: its forward, in the read model.
    async fn placed_on_aliexpress(&self) -> String {
        evento::append("an-order")
            .tenant(&self.tenant.id)
            .original_version(0)
            .event(&timada_orders::aggregator::Placed {
                reference: "K7Q4-MZP2".to_owned(),
                cart_id: "a-cart".to_owned(),
                email: "ada@example.com".to_owned(),
                shipping: Default::default(),
                note: None,
                lines: Vec::new(),
                currency: "EUR".to_owned(),
                total_cents: 862,
                payment: Default::default(),
                supplier: Some(timada_aliexpress::ALIEXPRESS_SUPPLIER.to_owned()),
                placed_by: "storefront".to_owned(),
            })
            .event(&timada_orders::aggregator::Paid {
                payment_id: String::new(),
                amount_cents: 862,
                paid_by: "timada-dashboard".to_owned(),
            })
            .commit(&self.store)
            .await
            .unwrap();
        let forwards = timada_aliexpress::Command::new(self.store.clone(), &self.tenant.id);
        let forward_id = forwards
            .request_forward(ALIEXPRESS_ACTOR, "an-order", false)
            .await
            .unwrap();
        assert!(
            forwards
                .start_forward(ALIEXPRESS_ACTOR, &forward_id)
                .await
                .unwrap()
        );
        forwards
            .record_placed(
                ALIEXPRESS_ACTOR,
                &forward_id,
                timada_aliexpress::Placement {
                    ae_order_ids: vec!["8100000000000001".to_owned()],
                    items: Vec::new(),
                    pay_requested: true,
                    complete: true,
                },
            )
            .await
            .unwrap();
        self.follow_read_models().await;
        forward_id
    }

    /// The sweep's next pass over the open orders, a period after `at`.
    fn period_after(&self, at: u64) -> u64 {
        at + self.aliexpress.order_read_every_secs() + 1
    }
}

#[tokio::test]
async fn an_open_order_is_read_by_the_node_it_belongs_to() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.placed_on_aliexpress().await;
    let later = shop.period_after(crate::auth::now());

    // Not this node's: left to the other.
    *shop.share.lock().unwrap() = share_without(&forward_id);
    sweep.check_forwards(later).await.unwrap();
    assert_eq!(shop.stand_in.reads(), 0);

    // This node's: read, once.
    *shop.share.lock().unwrap() = Share::ALONE;
    sweep.check_forwards(later).await.unwrap();
    assert_eq!(shop.stand_in.reads(), 1);
}

#[tokio::test]
async fn an_open_order_is_read_once_a_period_when_no_push_comes() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    shop.placed_on_aliexpress().await;
    let now = crate::auth::now();

    // Just placed: however often the sweep passes, nothing to ask.
    sweep.check_forwards(now).await.unwrap();
    sweep.check_forwards(now + 3_600).await.unwrap();
    assert_eq!(shop.stand_in.reads(), 0);

    let later = shop.period_after(now);
    sweep.check_forwards(later).await.unwrap();
    assert_eq!(shop.stand_in.reads(), 1);
    sweep.check_forwards(later + 3_600).await.unwrap();
    assert_eq!(shop.stand_in.reads(), 1, "read: a period to go");

    sweep
        .check_forwards(shop.period_after(later))
        .await
        .unwrap();
    assert_eq!(shop.stand_in.reads(), 2);
}

#[tokio::test]
async fn a_push_saves_the_sweep_its_read() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.placed_on_aliexpress().await;
    let now = crate::auth::now();
    let pushed_at = shop.period_after(now) - 10;

    super::webhook::check(
        shop.aliexpress.clone(),
        &shop.db,
        shop.store.clone(),
        &shop.tenant.id,
        &forward_id,
        super::webhook::Said::Nothing,
        pushed_at,
    )
    .await
    .unwrap();
    assert_eq!(shop.stand_in.reads(), 1, "read at once");

    // The period it would have been read at comes and goes.
    sweep.check_forwards(shop.period_after(now)).await.unwrap();
    assert_eq!(shop.stand_in.reads(), 1);

    // A period after the push, it is read in case another one was lost.
    sweep
        .check_forwards(shop.period_after(pushed_at))
        .await
        .unwrap();
    assert_eq!(shop.stand_in.reads(), 2);
}

#[tokio::test]
async fn a_node_that_stopped_with_the_parcels_known_leaves_the_order_to_the_next_sweep() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.placed_on_aliexpress().await;
    let forwards = timada_aliexpress::Command::new(shop.store.clone(), &shop.tenant.id);

    // A read recorded the parcel, then its node stopped before fulfilling.
    let (_, version) = forwards
        .load_forward_versioned(&forward_id)
        .await
        .unwrap()
        .unwrap();
    forwards
        .record_checked(
            &forward_id,
            version,
            vec![timada_aliexpress::aggregator::forward::Checked {
                ae_order_id: "8100000000000001".to_owned(),
                status: "WAIT_BUYER_ACCEPT_GOODS".to_owned(),
                logistics_status: "SELLER_SEND_GOODS".to_owned(),
                tracking: vec!["LP00123456FR".to_owned()],
                closed: false,
            }],
            None,
        )
        .await
        .unwrap();
    shop.follow_read_models().await;

    // A sweep later, not a day: the shopper is not left waiting.
    let went_through = sweep
        .check_forwards(crate::auth::now() + SWEEP_EVERY.as_secs() + 1)
        .await
        .unwrap();

    assert_eq!(went_through, 1);
    let forward = forwards
        .load_forward_versioned(&forward_id)
        .await
        .unwrap()
        .unwrap()
        .0;
    assert_eq!(forward.status, timada_aliexpress::ForwardStatus::Done);
    let order = timada_orders::Command::new(shop.store.clone(), &shop.tenant.id)
        .load_order("an-order")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.tracking.as_deref(), Some("LP00123456FR"));
}

#[tokio::test]
async fn a_shop_that_cannot_read_takes_no_turn_with_its_open_orders() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.placed_on_aliexpress().await;
    let later = shop.period_after(crate::auth::now());
    timada_tenancy::Command(shop.store.clone())
        .remove_aliexpress(ALICE, &shop.tenant.id)
        .await
        .unwrap();

    sweep.check_forwards(later).await.unwrap();

    assert_eq!(shop.stand_in.reads(), 0);
    let before = later as i64 - 1;
    let due = timada_aliexpress::forwards_due(&shop.db, before, before, Share::ALONE, 10)
        .await
        .unwrap();
    assert!(
        due.iter().all(|forward| forward.id != forward_id),
        "passed over until the next period"
    );
}

/// A forward closed with its parcels, as the read model has it: what the
/// parcels sweep goes through.
fn shipped_forward(id: &str, closed_at: u64) -> timada_aliexpress::ForwardState {
    timada_aliexpress::ForwardState {
        id: id.to_owned(),
        order_id: format!("order-{id}"),
        status: timada_aliexpress::ForwardStatus::Done,
        ae_orders: vec![timada_aliexpress::AeOrderState {
            id: format!("81{id}"),
            tracking: vec![format!("LP{id}")],
            ..Default::default()
        }],
        complete: true,
        fulfilled_tracking: Some(format!("LP{id}")),
        updated_at: closed_at,
        ..Default::default()
    }
}

#[tokio::test]
async fn the_parcels_of_every_shop_take_turns_and_a_still_one_waits_longer() {
    let shop = Shop::new().await;
    let now = crate::auth::now();
    for (tenant, id) in [
        ("a-shop", "a1"),
        ("a-shop", "a2"),
        ("a-shop", "a3"),
        ("b-shop", "b1"),
    ] {
        timada_aliexpress::upsert_forward(&shop.db, tenant, &shipped_forward(id, now - 10))
            .await
            .unwrap();
    }
    // Asked about every hour while they move, every eight at most.
    let due = async |at: u64, limit: i64| -> Vec<String> {
        timada_aliexpress::parcels_due(
            &shop.db,
            at as i64,
            3_600,
            8 * 3_600,
            (at - timada_aliexpress::FORWARD_WATCH_SECS) as i64,
            Share::ALONE,
            limit,
        )
        .await
        .unwrap()
        .iter()
        .map(|forward| forward.id.clone())
        .collect()
    };

    // Never asked about: due, the shops taking turns.
    assert_eq!(due(now, 2).await, ["a1", "b1"]);
    assert_eq!(due(now, 10).await, ["a1", "a2", "a3", "b1"]);

    // A parcel that moved is asked about again a period later.
    timada_aliexpress::note_parcels_followed(&shop.db, "a-shop", "a1", now, true)
        .await
        .unwrap();
    assert!(!due(now + 3_599, 10).await.contains(&"a1".to_owned()));
    assert!(due(now + 3_600, 10).await.contains(&"a1".to_owned()));

    // One that stays still waits as long as it has been still: twice as
    // long each time.
    timada_aliexpress::note_parcels_followed(&shop.db, "a-shop", "a1", now + 3_600, false)
        .await
        .unwrap();
    assert!(!due(now + 7_199, 10).await.contains(&"a1".to_owned()));
    assert!(due(now + 7_200, 10).await.contains(&"a1".to_owned()));
    timada_aliexpress::note_parcels_followed(&shop.db, "a-shop", "a1", now + 7_200, false)
        .await
        .unwrap();
    assert!(!due(now + 14_399, 10).await.contains(&"a1".to_owned()));
    assert!(due(now + 14_400, 10).await.contains(&"a1".to_owned()));
    // Up to eight periods.
    timada_aliexpress::note_parcels_followed(&shop.db, "a-shop", "a1", now + 86_400, false)
        .await
        .unwrap();
    assert!(
        !due(now + 86_400 + 8 * 3_600 - 1, 10)
            .await
            .contains(&"a1".to_owned())
    );
    assert!(
        due(now + 86_400 + 8 * 3_600, 10)
            .await
            .contains(&"a1".to_owned())
    );

    // At the door: no more.
    timada_aliexpress::note_parcels_delivered(&shop.db, "a-shop", "a1", now + 100_000)
        .await
        .unwrap();
    assert!(!due(now + 10 * 86_400, 10).await.contains(&"a1".to_owned()));
    assert!(due(now + 10 * 86_400, 10).await.contains(&"a2".to_owned()));
}

#[tokio::test]
async fn a_confirmed_push_ends_the_following_of_the_parcels() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.placed_on_aliexpress().await;
    let forwards = timada_aliexpress::Command::new(shop.store.clone(), &shop.tenant.id);
    // The parcel is known, and the order fulfilled with it by the sweep.
    let (_, version) = forwards
        .load_forward_versioned(&forward_id)
        .await
        .unwrap()
        .unwrap();
    forwards
        .record_checked(
            &forward_id,
            version,
            vec![timada_aliexpress::aggregator::forward::Checked {
                ae_order_id: "8100000000000001".to_owned(),
                status: "WAIT_BUYER_ACCEPT_GOODS".to_owned(),
                logistics_status: "SELLER_SEND_GOODS".to_owned(),
                tracking: vec!["LP00123456FR".to_owned()],
                closed: false,
            }],
            None,
        )
        .await
        .unwrap();
    shop.follow_read_models().await;
    let fulfilled_at = crate::auth::now() + SWEEP_EVERY.as_secs() + 1;
    assert_eq!(sweep.check_forwards(fulfilled_at).await.unwrap(), 1);
    shop.follow_read_models().await;
    let reads = shop.stand_in.reads();

    // The sweep asks where the parcel is a period after the fulfilment did.
    assert_eq!(sweep.follow_parcels(fulfilled_at).await.unwrap(), 0);
    let later = fulfilled_at + shop.aliexpress.parcel_read_every_secs() + 1;
    assert_eq!(sweep.follow_parcels(later).await.unwrap(), 1);
    assert_eq!(shop.stand_in.reads(), reads + 1);

    // AliExpress says the buyer has the goods: asked about once more, for the
    // last steps, then no more.
    super::webhook::check(
        shop.aliexpress.clone(),
        &shop.db,
        shop.store.clone(),
        &shop.tenant.id,
        &forward_id,
        super::webhook::Said::Confirmed,
        later + 1,
    )
    .await
    .unwrap();
    assert_eq!(shop.stand_in.reads(), reads + 2);
    assert_eq!(
        sweep.follow_parcels(later + 10 * 86_400).await.unwrap(),
        0,
        "followed to the door"
    );
}

#[tokio::test]
async fn a_routine_read_asks_for_the_delivery_only_when_the_cost_moved() {
    let shop = Shop::new().await;
    let freights = || shop.stand_in.freights.load(Ordering::SeqCst);

    // The import did not go through this node's reads: the first read asks.
    shop.sync(SyncMode::Routine).await;
    assert_eq!(freights(), 1);
    // The same cost: what was read stands.
    shop.sync(SyncMode::Routine).await;
    assert_eq!(freights(), 1);

    // A sale asks every time, and so does a member.
    shop.sync(SyncMode::Sale).await;
    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(freights(), 3);

    // The cost moved: asked again, and the fee read goes into the price.
    *shop.stand_in.cost.lock().unwrap() = "5.00".to_owned();
    shop.stand_in.delivery_cents.store(100, Ordering::SeqCst);
    shop.sync(SyncMode::Routine).await;
    assert_eq!(freights(), 4);
    assert_eq!(shop.rose().await.0, 1_200, "(5.00 + 1.00) × 2");
    shop.sync(SyncMode::Routine).await;
    assert_eq!(freights(), 4);
    assert_eq!(shop.rose().await.0, 1_200);
}

#[tokio::test]
async fn a_payment_reads_the_items_of_its_cart_and_the_price_follows() {
    let shop = Shop::new().await;
    shop.read_at(100).await;
    *shop.stand_in.cost.lock().unwrap() = "5.00".to_owned();

    // Twice the same product (two of its variants), and one not imported.
    shop.goods()
        .read_again(
            &shop.tenant.id,
            &[
                shop.product_id.clone(),
                "not-imported".to_owned(),
                shop.product_id.clone(),
            ],
        )
        .await;

    assert_eq!(shop.stand_in.reads(), 1);
    assert_eq!(shop.rose().await.0, 1000);
}

#[tokio::test]
async fn a_payment_does_not_read_an_item_read_a_moment_ago() {
    let shop = Shop::new().await;
    let now = crate::auth::now();
    shop.read_at(now - 30).await;

    shop.goods()
        .read_again(&shop.tenant.id, std::slice::from_ref(&shop.product_id))
        .await;
    assert_eq!(shop.stand_in.reads(), 0);

    // A read that changed nothing leaves its time, so the next one holds off.
    shop.read_at(now - 61).await;
    let goods = shop.goods();
    goods
        .read_again(&shop.tenant.id, std::slice::from_ref(&shop.product_id))
        .await;
    assert_eq!(shop.stand_in.reads(), 1);
    goods
        .read_again(&shop.tenant.id, std::slice::from_ref(&shop.product_id))
        .await;
    assert_eq!(shop.stand_in.reads(), 1);
}

#[tokio::test]
async fn a_payment_goes_by_the_last_read_when_aliexpress_refuses() {
    let shop = Shop::new().await;
    shop.read_at(100).await;
    shop.stand_in.down.store(true, Ordering::SeqCst);

    shop.goods()
        .read_again(&shop.tenant.id, std::slice::from_ref(&shop.product_id))
        .await;

    assert_eq!(shop.stand_in.reads(), 1);
    assert_eq!(shop.rose().await.0, 862, "the price stays");
    let row = timada_aliexpress::link_of_product(&shop.db, &shop.tenant.id, &shop.product_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.last_synced_at,
        Some(100),
        "a read that failed is no read"
    );
    assert!(row.last_tried_at > Some(100), "it was tried, though");
    assert!(
        shop.row().await.last_error.is_some(),
        "the merchant can read why"
    );
}

#[tokio::test]
async fn a_payment_waits_a_moment_for_aliexpress_and_the_next_ones_do_not_wait_at_all() {
    let shop = Shop::new().await;
    shop.read_at(100).await;
    shop.stand_in.hung.store(true, Ordering::SeqCst);
    let goods = shop.goods().waiting(std::time::Duration::from_millis(100));

    let started = std::time::Instant::now();
    goods
        .read_again(&shop.tenant.id, std::slice::from_ref(&shop.product_id))
        .await;
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(shop.stand_in.reads(), 1, "it asked, and got no answer");

    // AliExpress does not answer: the next payments go by the last read.
    goods
        .read_again(&shop.tenant.id, std::slice::from_ref(&shop.product_id))
        .await;
    assert_eq!(shop.stand_in.reads(), 1, "they do not even ask");
}

#[tokio::test]
async fn a_shop_without_its_account_goes_by_the_last_read() {
    let shop = Shop::new().await;
    shop.read_at(100).await;
    timada_tenancy::Command(shop.store.clone())
        .remove_aliexpress(ALICE, &shop.tenant.id)
        .await
        .unwrap();

    shop.goods()
        .read_again(&shop.tenant.id, std::slice::from_ref(&shop.product_id))
        .await;

    assert_eq!(shop.stand_in.reads(), 0);
}

#[tokio::test]
async fn a_cart_add_reads_an_item_not_tried_lately_once() {
    let shop = Shop::new().await;
    shop.follow_carts().await;
    shop.read_at(100).await;
    let version = shop.version().await;

    // Not this node's: left to the other.
    *shop.work_group_share.lock().unwrap() = shop.elsewhere();
    shop.add_to_cart().await;
    shop.follow_carts().await;
    assert_eq!(shop.version().await, version);
    assert_eq!(shop.stand_in.reads(), 0);

    // This node's: read, and nothing on the item's stream but what the read
    // found (nothing new).
    *shop.work_group_share.lock().unwrap() = Share::ALONE;
    shop.add_to_cart().await;
    shop.follow_carts().await;
    assert_eq!(shop.stand_in.reads(), 1);
    assert_eq!(shop.version().await, version);

    // Tried a moment ago: the next carts read nothing.
    shop.add_to_cart().await;
    shop.follow_carts().await;
    assert_eq!(shop.stand_in.reads(), 1);
}

#[tokio::test]
async fn a_cart_add_of_a_product_not_imported_asks_for_nothing() {
    let shop = Shop::new().await;
    shop.follow_carts().await;
    let catalog = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id);
    let mug = catalog
        .create_product(
            ALICE,
            timada_catalog::CreateProduct {
                name: "Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product(ALICE, &mug.id, 1250, "EUR")
        .await
        .unwrap();
    catalog.publish_product(ALICE, &mug.id).await.unwrap();
    let orders = timada_orders::Command::new(shop.store.clone(), &shop.tenant.id);
    orders
        .start_cart(
            timada_orders::STOREFRONT_ACTOR,
            timada_orders::CartItem {
                product_id: mug.id.clone(),
                variant_id: None,
                quantity: 1,
            },
        )
        .await
        .unwrap();
    let version = shop.version().await;

    shop.follow_carts().await;

    assert_eq!(shop.version().await, version);
    assert_eq!(shop.stand_in.reads(), 0);
}

#[tokio::test]
async fn a_price_stays_within_the_tolerance_unless_a_member_asks() {
    let shop = Shop::new().await;
    let tenancy = timada_tenancy::Command(shop.store.clone());
    tenancy
        .configure_aliexpress(
            ALICE,
            &shop.tenant.id,
            ConfigureAliexpress {
                ship_to_country: "FR".into(),
                currency: "EUR".into(),
                language: "fr".into(),
                pricing: shop.tenant.aliexpress_pricing.clone(),
                price_tolerance_bps: 500,
                duty_paid: false,
            },
        )
        .await
        .unwrap();
    let shop = Shop {
        tenant: tenancy.load_tenant(&shop.tenant.id).await.unwrap().unwrap(),
        ..shop
    };
    // 4.40 gives 8.80, about 2 % above 8.62.
    *shop.stand_in.cost.lock().unwrap() = "4.40".to_owned();

    shop.sync(SyncMode::Routine).await;
    assert_eq!(shop.rose().await.0, 862);

    shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert_eq!(shop.rose().await.0, 880);
}

/// A node renewed the company's access and recorded AliExpress's tokens on
/// its claim, then stopped before the company heard of them: the next sweep
/// applies them, without asking AliExpress again (the stand-in answers no
/// renewal, so asking would have failed).
#[tokio::test]
async fn recorded_tokens_reach_the_company_without_asking_again() {
    let shop = Shop::new().await;
    let now = crate::auth::now();
    let company_id = shop.tenant.company.as_ref().unwrap().company_id.clone();
    let tenancy = timada_tenancy::Command(shop.store.clone());
    // An access lapsing the second it was given: no lifetime to take a
    // quarter of, so due within the day.
    let due = now;
    tenancy
        .authorize_aliexpress(
            ALICE,
            &company_id,
            AuthorizeAliexpress {
                access_token_sealed: shop.aliexpress.seal(&company_id, "token").unwrap(),
                refresh_token_sealed: shop.aliexpress.seal(&company_id, "refresh").unwrap(),
                expires_at: due,
                refresh_expires_at: 0,
                account: "shop@example.org".into(),
            },
        )
        .await
        .unwrap();
    let renewed = timada_aliexpress::RenewedTokens {
        access_token_sealed: shop.aliexpress.seal(&company_id, "renewed").unwrap(),
        refresh_token_sealed: shop
            .aliexpress
            .seal(&company_id, "renewed-refresh")
            .unwrap(),
        expires_at: now + 30 * 86_400,
        refresh_expires_at: 0,
        account: "shop@example.org".into(),
    };
    assert_eq!(
        timada_aliexpress::claim_token_refresh(&shop.store, "node-gone", &company_id, due, now)
            .await
            .unwrap(),
        timada_aliexpress::TokenRenewal::Claimed { standing: None }
    );
    timada_aliexpress::record_token_renewal(&shop.store, "node-gone", &company_id, due, &renewed)
        .await
        .unwrap();

    let company = tenancy.load_company(&company_id).await.unwrap().unwrap();
    let company = shop
        .aliexpress
        .refresh_if_due(&shop.store, company, now)
        .await
        .unwrap();
    let authorization = company.aliexpress.unwrap();
    assert_eq!(authorization.expires_at, renewed.expires_at);
    assert_eq!(
        authorization.access_token_sealed,
        renewed.access_token_sealed
    );
    // Told again, the access is no longer due: nothing changes.
    let again = tenancy.load_company(&company_id).await.unwrap().unwrap();
    let again = shop
        .aliexpress
        .refresh_if_due(&shop.store, again, now)
        .await
        .unwrap();
    assert_eq!(again.aliexpress.unwrap().expires_at, renewed.expires_at);
}

/// AliExpress answers a renewal with an access lapsing when the one renewed
/// did (#560): the company gets those tokens once, and no look after that
/// writes them again, calls them a renewal or asks AliExpress, until the
/// claim goes stale. AliExpress is then asked again, with the refresh token
/// it gave last.
#[tokio::test]
async fn a_renewal_that_moves_no_expiry_is_written_once_and_asked_again_later() {
    use evento::ProjectionAggregate;

    let shop = Shop::new().await;
    let now = crate::auth::now();
    let company_id = shop.tenant.company.as_ref().unwrap().company_id.clone();
    let tenancy = timada_tenancy::Command(shop.store.clone());
    // An access given 400 seconds: due for its last hundred, and so is one
    // renewed to lapse then too.
    let due = now + 400;
    let look = now + 300;
    tenancy
        .authorize_aliexpress(
            ALICE,
            &company_id,
            AuthorizeAliexpress {
                access_token_sealed: shop.aliexpress.seal(&company_id, "token").unwrap(),
                refresh_token_sealed: shop.aliexpress.seal(&company_id, "refresh").unwrap(),
                expires_at: due,
                refresh_expires_at: 0,
                account: "shop@example.org".into(),
            },
        )
        .await
        .unwrap();
    // The answer lapses when the access it renews does, to the second, by
    // AliExpress's own date.
    shop.stand_in
        .expire_time
        .store(due * 1000, Ordering::SeqCst);

    let company = tenancy.load_company(&company_id).await.unwrap().unwrap();
    let company = shop
        .aliexpress
        .refresh_if_due(&shop.store, company, look)
        .await
        .unwrap();
    assert_eq!(shop.stand_in.renewals(), ["refresh"]);
    let applied = company.aliexpress.clone().unwrap();
    assert_eq!(applied.expires_at, due);
    assert_eq!(
        shop.aliexpress
            .sealer()
            .unwrap()
            .open_for(&company_id, &applied.access_token_sealed)
            .unwrap(),
        "access-1"
    );
    let version = company.aggregate_version().unwrap();

    // Every look now, the sweep's or a read's through a shop, on any node:
    // nothing asked, nothing written.
    for at in [look, look + 1, look + 60] {
        let again = tenancy.load_company(&company_id).await.unwrap().unwrap();
        let again = shop
            .aliexpress
            .refresh_if_due(&shop.store, again, at)
            .await
            .unwrap();
        assert_eq!(again.aliexpress.as_ref(), Some(&applied));
        assert_eq!(again.aggregate_version().unwrap(), version);
    }
    assert_eq!(shop.stand_in.renewals().len(), 1);
    let claim = timada_aliexpress::load_token_refresh(&shop.store, &company_id, due)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.aggregate_version().unwrap(), 2);

    // Stale, the claim is taken over and AliExpress asked again, with the
    // refresh token it gave; this time the access is renewed. The claim
    // dates from its event: its time is read off the stream.
    shop.stand_in.expire_time.store(0, Ordering::SeqCst);
    let later = claim.claimed_at + timada_aliexpress::TOKEN_CLAIM_STALE_SECS;
    let company = tenancy.load_company(&company_id).await.unwrap().unwrap();
    let company = shop
        .aliexpress
        .refresh_if_due(&shop.store, company, later)
        .await
        .unwrap();
    assert_eq!(shop.stand_in.renewals(), ["refresh", "refresh-1"]);
    assert_eq!(company.aliexpress.unwrap().expires_at, later + 30 * 86_400);
}

/// A token living eight hours is renewed when two are left, a quarter of its
/// life, not at every look as a day's margin would (#472).
#[tokio::test]
async fn a_short_lived_token_is_renewed_a_quarter_of_its_life_early() {
    let shop = Shop::new().await;
    let company_id = shop.tenant.company.as_ref().unwrap().company_id.clone();
    let tenancy = timada_tenancy::Command(shop.store.clone());
    let now = crate::auth::now();
    tenancy
        .authorize_aliexpress(
            ALICE,
            &company_id,
            AuthorizeAliexpress {
                access_token_sealed: shop.aliexpress.seal(&company_id, "token").unwrap(),
                refresh_token_sealed: shop.aliexpress.seal(&company_id, "refresh").unwrap(),
                expires_at: now + 8 * 3_600,
                refresh_expires_at: 0,
                account: "shop@example.org".into(),
            },
        )
        .await
        .unwrap();
    let company = tenancy.load_company(&company_id).await.unwrap().unwrap();
    // The lifetime counts from the authorization's own time.
    let authorization = company.aliexpress.clone().unwrap();
    let due_from =
        authorization.expires_at - (authorization.expires_at - authorization.authorized_at) / 4;

    shop.aliexpress
        .refresh_if_due(&shop.store, company.clone(), due_from - 1)
        .await
        .unwrap();
    assert!(
        shop.stand_in.renewals().is_empty(),
        "six hours left is not due"
    );

    let renewed = shop
        .aliexpress
        .refresh_if_due(&shop.store, company, due_from)
        .await
        .unwrap();
    assert_eq!(shop.stand_in.renewals(), ["refresh"]);
    assert!(renewed.aliexpress.unwrap().expires_at > authorization.expires_at);
}

impl Shop {
    /// The company's access token as the store holds it, opened.
    async fn access_token(&self) -> String {
        let company = self
            .aliexpress
            .company_of(&self.store, &self.tenant)
            .await
            .unwrap()
            .unwrap();
        self.aliexpress
            .sealer()
            .unwrap()
            .open_for(
                &company.id,
                &company.aliexpress.unwrap().access_token_sealed,
            )
            .unwrap()
    }
}

/// AliExpress refuses a token the company's expiry gave a month more
/// (#789): it is renewed at once, on the one claim, and the call that was
/// refused is made again with the new one. A call still going by the old
/// company finds the new token without a second renewal.
#[tokio::test]
async fn a_token_aliexpress_refuses_is_renewed_at_once_and_the_call_made_again() {
    let shop = Shop::new().await;
    let stale = shop
        .aliexpress
        .company_of(&shop.store, &shop.tenant)
        .await
        .unwrap()
        .unwrap();
    let before = stale.aliexpress.clone().unwrap();
    shop.stand_in.end_token("token");

    let read = shop.sync(SyncMode::Asked { by: ALICE }).await;

    assert!(matches!(read, SyncResult::Synced { .. }), "{read:?}");
    assert_eq!(shop.stand_in.refused(), 1);
    assert_eq!(shop.stand_in.renewals(), ["refresh"]);
    assert_eq!(shop.stand_in.reads(), 1, "made again once");
    assert_eq!(shop.access_token().await, "access-1");
    let company = shop
        .aliexpress
        .company_of(&shop.store, &shop.tenant)
        .await
        .unwrap()
        .unwrap();
    let after = company.aliexpress.unwrap();
    assert!(after.is_live());
    assert!(after.expires_at >= before.expires_at);
    assert_ne!(after.access_token_sealed, before.access_token_sealed);

    // A sweep's batch still holding the company as it was: its call is
    // refused, takes the token the company now has, and goes through.
    let read = shop
        .aliexpress
        .sync_link(
            &shop.db,
            &shop.store,
            &shop.tenant,
            &stale,
            &shop.link_id,
            SyncMode::Asked { by: ALICE },
        )
        .await
        .unwrap();
    assert!(matches!(read, SyncResult::Synced { .. }), "{read:?}");
    assert_eq!(shop.stand_in.refused(), 2);
    assert_eq!(shop.stand_in.renewals().len(), 1, "renewed once");
    assert_eq!(shop.stand_in.reads(), 2);

    // The renewed token refused in turn, moments after it was given:
    // something ends them as they come (the account connected to another
    // deployment), so it is not renewed again before a while.
    shop.stand_in.end_token("access-1");
    let read = shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert!(matches!(read, SyncResult::Failed(_)), "{read:?}");
    assert_eq!(shop.stand_in.renewals().len(), 1);
    let later = crate::auth::now() + super::REFUSED_RENEWAL_FLOOR_SECS + 1;
    assert_eq!(
        shop.aliexpress
            .renew_refused(&shop.store, &company.id, "access-1", later)
            .await
            .unwrap()
            .as_deref(),
        Some("access-2")
    );
    assert_eq!(shop.stand_in.renewals(), ["refresh", "refresh-1"]);
}

/// AliExpress refuses the token and then its renewal (#789): the company's
/// access is recorded as lapsed, nothing more is asked with the dead token,
/// no renewal is tried again, and the owners' notice is owed. Connecting
/// again starts anew.
#[tokio::test]
async fn a_token_refused_whose_renewal_is_refused_too_lapses_the_account() {
    let shop = Shop::new().await;
    let company_id = shop.tenant.company.as_ref().unwrap().company_id.clone();
    let tenancy = timada_tenancy::Command(shop.store.clone());
    let now = crate::auth::now();
    shop.stand_in.end_token("token");
    shop.stand_in.renewals_refused.store(true, Ordering::SeqCst);

    let read = shop.sync(SyncMode::Asked { by: ALICE }).await;

    assert!(matches!(read, SyncResult::Failed(_)), "{read:?}");
    assert_eq!(shop.stand_in.refused(), 1);
    assert_eq!(shop.stand_in.renewals(), ["refresh"]);
    let company = tenancy.load_company(&company_id).await.unwrap().unwrap();
    let lapsed_at = company.aliexpress.as_ref().unwrap().lapsed_at;
    assert!(lapsed_at.is_some(), "marked");
    assert!(company.aliexpress_access().is_none());

    // Nothing is spent on the dead token, by a read or by the sweeps.
    assert_eq!(
        shop.sync(SyncMode::Asked { by: ALICE }).await,
        SyncResult::NotLinked
    );
    assert!(
        shop.aliexpress
            .connected_shop(&shop.store, &shop.tenant.id, now)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !shop
            .aliexpress
            .connected(&shop.store, &shop.tenant)
            .await
            .unwrap()
    );
    let again = shop
        .aliexpress
        .refresh_if_due(&shop.store, company, now + 365 * 86_400)
        .await
        .unwrap();
    assert_eq!(again.aliexpress.unwrap().lapsed_at, lapsed_at);
    assert_eq!(shop.stand_in.refused(), 1);
    assert_eq!(shop.stand_in.renewals().len(), 1);
    assert_eq!(shop.stand_in.reads(), 0);

    // The owners' notice is owed, once.
    let room =
        crate::mailroom::tests::room(&shop.turso, topcoat::mail::MemoryTransport::new(), "node-a");
    for _ in 0..2 {
        super::notices::subscription::<evento::Turso>(room.clone())
            .ephemeral()
            .no_retry()
            .run_once(&shop.turso)
            .await
            .unwrap();
    }
    let owed = crate::mailroom::tests::rows(&shop.turso).await;
    let owed: Vec<_> = owed
        .iter()
        .map(|row| (row.kind.as_str(), row.stream_id.as_str()))
        .collect();
    let key = format!("{company_id}/{}", lapsed_at.unwrap());
    assert_eq!(owed, [("aliexpress_lapse", key.as_str())]);

    // An owner connects again: the account reads as before.
    shop.stand_in
        .renewals_refused
        .store(false, Ordering::SeqCst);
    tenancy
        .authorize_aliexpress(
            ALICE,
            &company_id,
            AuthorizeAliexpress {
                access_token_sealed: shop.aliexpress.seal(&company_id, "token-2").unwrap(),
                refresh_token_sealed: shop.aliexpress.seal(&company_id, "refresh-2").unwrap(),
                expires_at: now + 30 * 86_400,
                refresh_expires_at: 0,
                account: "shop@example.org".into(),
            },
        )
        .await
        .unwrap();
    let read = shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert!(matches!(read, SyncResult::Synced { .. }), "{read:?}");
}

/// A renewal that answers the very token AliExpress refuses renews nothing
/// that can be used: the account is lapsed all the same. One AliExpress
/// could not answer for (it is down) leaves the account as it is, for the
/// next call to try.
#[tokio::test]
async fn a_renewal_that_gives_the_refused_token_lapses_and_one_unanswered_does_not() {
    let shop = Shop::new().await;
    let company_id = shop.tenant.company.as_ref().unwrap().company_id.clone();
    let tenancy = timada_tenancy::Command(shop.store.clone());
    let company = tenancy.load_company(&company_id).await.unwrap().unwrap();
    let now = crate::auth::now();

    // No answer to the renewal: nothing is concluded.
    let unanswered = Aliexpress::new(
        Some(Sealer::new("aliexpress-test", "secret")),
        &AliexpressConfig {
            app_key: Some("key".to_owned()),
            app_secret: Some("secret".to_owned()),
            api_url: Some("http://127.0.0.1:9".to_owned()),
            authorize_url: None,
            sync_check_secs: 3600,
            sync_every_secs: 3600,
            order_read_every_secs: 86_400,
            parcel_read_every_secs: 1,
            calls_per_day: 86_400_000,
            read_fresh_secs: 60,
            import_duty_cents: 0,
            import_fee_cents: 0,
            orders_per_hour: 0,
        },
        false,
        Arc::new(crate::media::Quota::new(shop.db.clone(), None)),
        Arc::new(|_| Share::ALONE),
        Arc::new(timada_invoicing::rates::RateTable::default()),
    )
    .unwrap();
    assert_eq!(
        unanswered
            .renew_refused(&shop.store, &company_id, "token", now)
            .await
            .unwrap(),
        None
    );
    let unchanged = tenancy.load_company(&company_id).await.unwrap().unwrap();
    assert_eq!(unchanged.aliexpress, company.aliexpress);

    // The claim that renewal took holds for a while: asked right after, no
    // node asks AliExpress again.
    assert_eq!(
        shop.aliexpress
            .renew_refused(&shop.store, &company_id, "token", now)
            .await
            .unwrap(),
        None
    );
    assert!(shop.stand_in.renewals().is_empty());

    // Stale, it is taken over; AliExpress answers the token it refuses.
    *shop.stand_in.renews_as.lock().unwrap() = Some("token".to_owned());
    let claim = timada_aliexpress::load_token_refresh(
        &shop.store,
        &company_id,
        company.aliexpress.as_ref().unwrap().expires_at,
    )
    .await
    .unwrap()
    .unwrap();
    let later = claim.claimed_at + timada_aliexpress::TOKEN_CLAIM_STALE_SECS;
    assert_eq!(
        shop.aliexpress
            .renew_refused(&shop.store, &company_id, "token", later)
            .await
            .unwrap(),
        None
    );
    assert_eq!(shop.stand_in.renewals(), ["refresh"]);
    let lapsed = tenancy.load_company(&company_id).await.unwrap().unwrap();
    assert!(lapsed.aliexpress.unwrap().lapsed_at.is_some());
}

/// The store of a node whose next `fails` writes of the event `name` of the
/// aggregate `aggregate_type` are refused, as while writes are paused;
/// everything else goes through.
#[derive(Clone)]
struct RefusesWrites {
    store: Evento,
    aggregate_type: &'static str,
    name: &'static str,
    fails: Arc<AtomicUsize>,
}

impl RefusesWrites {
    /// Refuses the next `fails` records of what AliExpress took.
    fn placed(store: &Evento, fails: usize) -> Self {
        Self::new(store, "timada-aliexpress/Forward", "Placed", fails)
    }

    fn new(store: &Evento, aggregate_type: &'static str, name: &'static str, fails: usize) -> Self {
        Self {
            store: store.clone(),
            aggregate_type,
            name,
            fails: Arc::new(AtomicUsize::new(fails)),
        }
    }
}

#[async_trait::async_trait]
impl evento::Executor for RefusesWrites {
    async fn write(&self, events: Vec<evento::Event>) -> Result<(), evento::WriteError> {
        let matched = events
            .iter()
            .any(|event| event.aggregate_type == self.aggregate_type && event.name == self.name);
        let refused = matched
            && self
                .fails
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
        if refused {
            return Err(evento::WriteError::Unavailable(anyhow::anyhow!(
                "writes paused"
            )));
        }
        self.store.write(events).await
    }

    async fn read(
        &self,
        aggregators: Option<Arc<[evento::EventFilter]>>,
        routing_key: Option<evento::RoutingKey>,
        tenant: evento::TenantFilter,
        args: evento::cursor::Args,
        to_micros: Option<u64>,
    ) -> anyhow::Result<evento::cursor::ReadResult<evento::Event>> {
        self.store
            .read(aggregators, routing_key, tenant, args, to_micros)
            .await
    }

    async fn latest_timestamp(
        &self,
        aggregators: Option<Arc<[evento::EventFilter]>>,
        routing_key: Option<evento::RoutingKey>,
        tenant: evento::TenantFilter,
    ) -> anyhow::Result<u64> {
        self.store
            .latest_timestamp(aggregators, routing_key, tenant)
            .await
    }

    async fn stream_routing_key(
        &self,
        tenant: String,
        aggregate_type: String,
        aggregate_id: String,
    ) -> anyhow::Result<Option<Option<String>>> {
        self.store
            .stream_routing_key(tenant, aggregate_type, aggregate_id)
            .await
    }

    async fn get_subscriber_cursor(
        &self,
        key: String,
    ) -> anyhow::Result<Option<evento::cursor::Value>> {
        self.store.get_subscriber_cursor(key).await
    }

    async fn is_subscriber_running(
        &self,
        key: String,
        worker_id: ulid::Ulid,
    ) -> anyhow::Result<bool> {
        self.store.is_subscriber_running(key, worker_id).await
    }

    async fn upsert_subscriber(&self, key: String, worker_id: ulid::Ulid) -> anyhow::Result<()> {
        self.store.upsert_subscriber(key, worker_id).await
    }

    async fn acknowledge(
        &self,
        key: String,
        worker_id: ulid::Ulid,
        cursor: evento::cursor::Value,
        lag: u64,
    ) -> anyhow::Result<bool> {
        self.store.acknowledge(key, worker_id, cursor, lag).await
    }

    async fn get_snapshot(
        &self,
        tenant: String,
        aggregate_type: String,
        projection: String,
        aggregate_revision: String,
        id: String,
    ) -> anyhow::Result<Option<(Vec<u8>, evento::cursor::Value)>> {
        self.store
            .get_snapshot(tenant, aggregate_type, projection, aggregate_revision, id)
            .await
    }

    async fn save_snapshot(
        &self,
        tenant: String,
        aggregate_type: String,
        projection: String,
        aggregate_revision: String,
        id: String,
        data: Vec<u8>,
        cursor: evento::cursor::Value,
    ) -> anyhow::Result<()> {
        self.store
            .save_snapshot(
                tenant,
                aggregate_type,
                projection,
                aggregate_revision,
                id,
                data,
                cursor,
            )
            .await
    }

    async fn delete_snapshot(
        &self,
        tenant: String,
        aggregate_type: String,
        projection: String,
        id: String,
    ) -> anyhow::Result<()> {
        self.store
            .delete_snapshot(tenant, aggregate_type, projection, id)
            .await
    }
}

impl Shop {
    /// A paid order of the item's first combination, shipped where AliExpress
    /// delivers to a phone it can call, and its placing asked for: the
    /// forward.
    async fn order_to_place(&self) -> String {
        self.order_to_place_with(true).await
    }

    /// The same, its money taken (`paid`) or only held.
    async fn order_to_place_with(&self, paid: bool) -> String {
        self.order_to_place_as("an-order", paid).await
    }

    /// The same, as the order `order_id`.
    async fn order_to_place_as(&self, order_id: &str, paid: bool) -> String {
        let cart_id = format!("{order_id}-cart");
        let product = timada_catalog::Command::new(self.store.clone(), &self.tenant.id)
            .load_product(&self.product_id)
            .await
            .unwrap()
            .unwrap();
        let mut write = evento::append(order_id);
        write.tenant(&self.tenant.id).original_version(0).event(
            &timada_orders::aggregator::Placed {
                reference: "K7Q4-MZP2".to_owned(),
                cart_id: cart_id.clone(),
                email: "ada@example.com".to_owned(),
                shipping: timada_orders::ShippingAddress {
                    name: "Ada Lovelace".into(),
                    line1: "1 rue de la Paix".into(),
                    postal_code: "75002".into(),
                    city: "Paris".into(),
                    country: "FR".into(),
                    phone: Some("06 12 34 56 78".into()),
                    ..Default::default()
                },
                note: None,
                lines: vec![timada_orders::OrderLine {
                    product_id: self.product_id.clone(),
                    variant_id: Some(product.variants[0].id.clone()),
                    name: product.name.clone(),
                    unit_amount_cents: 862,
                    quantity: 1,
                    ..Default::default()
                }],
                currency: "EUR".to_owned(),
                total_cents: 862,
                payment: self.held_payment(&cart_id, 862),
                supplier: Some(timada_aliexpress::ALIEXPRESS_SUPPLIER.to_owned()),
                placed_by: "storefront".to_owned(),
            },
        );
        if paid {
            write.event(&timada_orders::aggregator::Paid {
                payment_id: String::new(),
                amount_cents: 862,
                paid_by: "timada-dashboard".to_owned(),
            });
        }
        write.commit(&self.store).await.unwrap();
        self.links()
            .request_forward(ALIEXPRESS_ACTOR, order_id, false)
            .await
            .unwrap()
    }

    /// A payment the checkout opened for `cart_id` and the shopper
    /// confirmed, as the provider holds it and as the order names it.
    fn held_payment(&self, cart_id: &str, amount_cents: u64) -> Payment {
        let payment_id = format!("pi_{cart_id}");
        self.provider
            .hold(&payment_id, &self.tenant.id, cart_id, amount_cents);
        Payment {
            provider: PROVIDER_STRIPE.to_owned(),
            payment_id,
            amount_cents,
            currency: "EUR".to_owned(),
            capture_before: None,
        }
    }

    fn orders(&self) -> timada_orders::Command<Evento> {
        timada_orders::Command::new(self.store.clone(), &self.tenant.id)
    }

    async fn order(&self) -> timada_orders::OrderState {
        self.orders().load_order("an-order").await.unwrap().unwrap()
    }

    /// Places the forward, by a node writing to `store`.
    async fn forward_on<E: evento::Executor + Clone>(
        &self,
        store: &E,
        forward_id: &str,
    ) -> super::forward::ForwardResult {
        self.aliexpress
            .forward_order(store, &self.db, &self.payments, &self.tenant.id, forward_id)
            .await
            .unwrap()
    }

    async fn forward(&self, forward_id: &str) -> timada_aliexpress::ForwardState {
        self.links()
            .load_forward_by_id(forward_id)
            .await
            .unwrap()
            .unwrap()
    }

    fn placed(&self) -> usize {
        self.stand_in.placed.load(Ordering::SeqCst)
    }

    /// A push from AliExpress of `status` for `ae_order_id`, signed with the
    /// app's key and secret, to the platform.
    async fn push(&self, ae_order_id: &str, status: &str) -> super::webhook::Outcome {
        let body = serde_json::json!({
            "data": { "buyerId": 1861703697, "orderId": ae_order_id, "orderStatus": status },
            "message_type": 53,
            "seller_id": "1234",
            "site": "ae_global",
            "timestamp": 1719389200,
        })
        .to_string();
        let signature = timada_aliexpress::push_signature("key", "secret", body.as_bytes());
        super::webhook::receive(
            &self.aliexpress,
            &self.store,
            body.as_bytes(),
            Some(&signature),
        )
        .await
        .unwrap()
    }

    /// The node's subscription catches up with the pushes, and the reads it
    /// started end.
    async fn follow_pushes(&self) {
        super::webhook::pushes_subscription::<Evento>(
            self.aliexpress.clone(),
            self.db.clone(),
            self.store.clone(),
        )
        .run_once(&self.store)
        .await
        .unwrap();
        self.aliexpress.pushes_read().await;
    }

    fn forward_ref(&self, forward_id: &str) -> timada_aliexpress::ForwardRef {
        timada_aliexpress::ForwardRef {
            tenant_id: self.tenant.id.clone(),
            forward_id: forward_id.to_owned(),
        }
    }
}

/// AliExpress did not answer before it was asked to place the order: nothing
/// can have been bought, so the sweep asks for it again once its wait is
/// over, and it is placed then (#470).
#[tokio::test]
async fn an_order_aliexpress_did_not_answer_for_is_placed_again_on_its_own() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.order_to_place().await;
    shop.stand_in.down.store(true, Ordering::SeqCst);
    assert!(matches!(
        shop.forward_on(&shop.store, &forward_id).await,
        super::forward::ForwardResult::Failed(_)
    ));
    let failed = shop.forward(&forward_id).await;
    assert!(failed.retry, "{:?}", failed.last_error);
    let retry_at = failed.retry_at().unwrap();
    assert_eq!(
        retry_at,
        failed.failed_at.unwrap() + timada_aliexpress::FORWARD_RETRY_DELAYS_SECS[0]
    );
    shop.follow_read_models().await;

    assert_eq!(
        sweep.retry_failed(retry_at - 1).await.unwrap(),
        0,
        "not yet"
    );
    assert_eq!(sweep.retry_failed(retry_at).await.unwrap(), 1);
    let asked = shop.forward(&forward_id).await;
    assert_eq!(asked.status, timada_aliexpress::ForwardStatus::Requested);
    assert_eq!(asked.failures, 1, "the dashboard's own request counts on");

    // AliExpress is back: the forward subscription places it.
    shop.stand_in.down.store(false, Ordering::SeqCst);
    assert!(matches!(
        shop.forward_on(&shop.store, &forward_id).await,
        super::forward::ForwardResult::Placed(_)
    ));
    assert_eq!(shop.placed(), 1);
}

/// A refusal for the merchant to settle (AliExpress no longer sells the
/// item) is never placed again on its own.
#[tokio::test]
async fn an_order_refused_for_good_waits_for_the_merchant() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.order_to_place().await;
    shop.stand_in.offline.store(true, Ordering::SeqCst);
    assert!(matches!(
        shop.forward_on(&shop.store, &forward_id).await,
        super::forward::ForwardResult::Failed(_)
    ));
    let refused = shop.forward(&forward_id).await;
    assert!(!refused.retry);
    assert_eq!(refused.retry_at(), None);
    shop.follow_read_models().await;
    let later = crate::auth::now() + 2 * 86_400;
    assert_eq!(sweep.retry_failed(later).await.unwrap(), 0);
    assert_eq!(shop.placed(), 0);
}

/// AliExpress ran out of what a held order needs: the order is told which
/// of its goods are missing, the shopper is offered another product once it
/// is checked where it is sold and where it is bought, nothing is placed
/// while they choose, and what they take is bought in its place (#973).
#[tokio::test]
async fn goods_aliexpress_ran_out_of_are_replaced_and_bought() {
    use crate::replacements::{Pick, Refused, offer};

    let shop = Shop::new().await;
    let catalog = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id);
    let product = catalog
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap();
    let (rose, blue) = (
        product.variants[0].id.clone(),
        product.variants[1].id.clone(),
    );
    let now = crate::auth::now();

    // An order whose money was taken already (by hand, before it was
    // placed) is told what is missing too: its goods are replaced as a paid
    // order's are, what the shopper is owed back refunded (#993).
    shop.stand_in.stock.store(0, Ordering::SeqCst);
    let paid = shop.order_to_place_as("paid-order", true).await;
    assert!(matches!(
        shop.forward_on(&shop.store, &paid).await,
        super::forward::ForwardResult::Failed(_)
    ));
    let order = shop
        .orders()
        .load_order("paid-order")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.unfilled.len(), 1);
    assert!(order.replaces_paid() && order.may_replace());

    let forward_id = shop.order_to_place_with(false).await;
    let failed = shop.forward_on(&shop.store, &forward_id).await;
    let super::forward::ForwardResult::Failed(reason) = failed else {
        panic!("{failed:?}");
    };
    let order = shop.order().await;
    let [missing] = order.unfilled.as_slice() else {
        panic!("{:?}", order.unfilled);
    };
    assert_eq!(missing.product_id, shop.product_id);
    assert_eq!(missing.variant_id.as_deref(), Some(rose.as_str()));
    assert_eq!(missing.reason, reason);
    assert!(reason.contains("the order needs 1"), "{reason}");

    let offering = async |variant: &str| {
        offer(
            &shop.aliexpress,
            &shop.store,
            &shop.tenant.id,
            ALICE,
            "an-order",
            &shop.product_id,
            Some(&rose),
            &[Pick {
                product_id: shop.product_id.clone(),
                variant_id: Some(variant.to_owned()),
            }],
            now,
        )
        .await
        .unwrap()
    };
    // The import left the product a draft: not on sale, not offered.
    let draft = offering(&blue).await;
    assert!(matches!(draft, Err(Refused::NotSold(1))), "{draft:?}");
    catalog
        .publish_product(ALICE, &shop.product_id)
        .await
        .unwrap();
    // AliExpress delivers the other colour nowhere near: not offered.
    shop.stand_in.nowhere.store(true, Ordering::SeqCst);
    let undeliverable = offering(&blue).await;
    assert!(
        matches!(undeliverable, Err(Refused::Supplier(1))),
        "{undeliverable:?}"
    );
    shop.stand_in.nowhere.store(false, Ordering::SeqCst);
    // Nor the goods that went themselves, which AliExpress still lacks.
    let itself = offering(&rose).await;
    assert!(matches!(itself, Err(Refused::Supplier(1))), "{itself:?}");
    offering(&blue).await.unwrap();

    // While the shopper chooses, nothing is placed.
    let again = shop
        .links()
        .request_forward(ALIEXPRESS_ACTOR, "an-order", false)
        .await
        .unwrap();
    let waiting = shop.forward_on(&shop.store, &again).await;
    let super::forward::ForwardResult::Failed(reason) = waiting else {
        panic!("{waiting:?}");
    };
    assert!(reason.contains("choosing a replacement"), "{reason}");
    assert_eq!(shop.placed(), 0);

    shop.orders()
        .accept_replacement(
            timada_orders::STOREFRONT_ACTOR,
            "an-order",
            &shop.product_id,
            Some(&rose),
            &shop.product_id,
            Some(&blue),
            now,
        )
        .await
        .unwrap();
    let order = shop.order().await;
    assert!(order.unfilled.is_empty());
    assert_eq!(order.lines[0].variant_id.as_deref(), Some(blue.as_str()));
    // Dearer in the shop: sent at the price paid.
    assert_eq!(order.lines[0].unit_amount_cents, 862);
    assert_eq!(order.total_cents, 862);

    // What they took is what is bought.
    let again = shop
        .links()
        .request_forward(ALIEXPRESS_ACTOR, "an-order", false)
        .await
        .unwrap();
    assert!(matches!(
        shop.forward_on(&shop.store, &again).await,
        super::forward::ForwardResult::Placed(_)
    ));
    assert_eq!(shop.placed(), 1);
    let placed = shop.forward(&again).await;
    assert_eq!(placed.items[0].sku_id, "12000037002");
}

/// The shopper of `order_id` takes the item's other combination in place
/// of the one AliExpress lacks: the combination taken.
async fn takes_the_other(shop: &Shop, order_id: &str) -> String {
    let product = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id)
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap();
    let (rose, blue) = (
        product.variants[0].id.clone(),
        product.variants[1].id.clone(),
    );
    let now = crate::auth::now();
    shop.orders()
        .offer_replacement(
            ALICE,
            order_id,
            &shop.product_id,
            Some(&rose),
            vec![timada_orders::ReplacementChoice {
                product_id: shop.product_id.clone(),
                variant_id: Some(blue.clone()),
                name: product.name.clone(),
                unit_amount_cents: 862,
                ..Default::default()
            }],
            now,
            7 * 86_400,
        )
        .await
        .unwrap();
    shop.orders()
        .accept_replacement(
            timada_orders::STOREFRONT_ACTOR,
            order_id,
            &shop.product_id,
            Some(&rose),
            &shop.product_id,
            Some(&blue),
            now,
        )
        .await
        .unwrap();
    blue
}

/// An order paid before AliExpress has it (iDEAL, or taken by hand), whose
/// goods ran out: what the shopper took is bought by the order's own
/// forward, with the rest, and never asked for again, whoever asks (the
/// button, a later answer, another node handling the same one). Its money
/// being taken when they answered says nothing of what buys it (#1123).
#[tokio::test]
async fn a_replacement_taken_before_a_paid_order_is_placed_is_bought_once() {
    let shop = Shop::new().await;
    shop.stand_in.stock.store(0, Ordering::SeqCst);
    let own = shop.order_to_place_as("paid-order", true).await;
    assert!(matches!(
        shop.forward_on(&shop.store, &own).await,
        super::forward::ForwardResult::Failed(_)
    ));
    let paid_order = async || {
        shop.orders()
            .load_order("paid-order")
            .await
            .unwrap()
            .unwrap()
    };
    takes_the_other(&shop, "paid-order").await;
    let order = paid_order().await;
    let [answer] = order.replacements.as_slice() else {
        panic!("{:?}", order.replacements);
    };
    assert!(answer.paid);
    assert!(!order.answered_since_ordered(answer));
    // Nothing is asked for while the order itself is not placed.
    let asked = super::forward::request_replacements(&shop.store, &shop.tenant.id, &order, ALICE)
        .await
        .unwrap();
    assert_eq!(asked, 0);

    // The order is placed, as it now stands: the replacement is bought.
    let own = shop
        .links()
        .request_forward(ALIEXPRESS_ACTOR, "paid-order", false)
        .await
        .unwrap();
    let placed = shop.forward_on(&shop.store, &own).await;
    assert!(
        matches!(placed, super::forward::ForwardResult::Placed(_)),
        "{placed:?}"
    );
    assert_eq!(shop.forward(&own).await.items[0].sku_id, "12000037002");
    assert_eq!(shop.placed(), 1);

    let order = paid_order().await;
    assert!(!order.answered_since_ordered(&order.replacements[0]));
    let asked = super::forward::request_replacements(&shop.store, &shop.tenant.id, &order, ALICE)
        .await
        .unwrap();
    assert_eq!(asked, 0, "the replacement is asked for a second time");
    // A forward asked for before, by a node that read the order earlier,
    // buys nothing either.
    let more = shop
        .links()
        .request_replacement_forward(ALICE, "paid-order", order.replacements[0].version, false)
        .await
        .unwrap();
    let again = shop.forward_on(&shop.store, &more).await;
    assert!(
        matches!(again, super::forward::ForwardResult::Failed(_)),
        "{again:?}"
    );
    assert_eq!(shop.placed(), 1, "the replacement was bought twice");
}

/// Goods AliExpress lacked when a paid order was first tried, and had when
/// it was tried again: bought, they are no longer missing, and nothing is
/// offered in their place (#1123).
#[tokio::test]
async fn goods_a_later_try_bought_for_a_paid_order_are_no_longer_missing() {
    let shop = Shop::new().await;
    shop.stand_in.stock.store(0, Ordering::SeqCst);
    let own = shop.order_to_place_as("paid-order", true).await;
    assert!(matches!(
        shop.forward_on(&shop.store, &own).await,
        super::forward::ForwardResult::Failed(_)
    ));
    let paid_order = async || {
        shop.orders()
            .load_order("paid-order")
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(paid_order().await.unfilled.len(), 1);
    assert_eq!(paid_order().await.replacements_wanted(), 1);

    shop.stand_in.stock.store(5, Ordering::SeqCst);
    let own = shop
        .links()
        .request_forward(ALIEXPRESS_ACTOR, "paid-order", false)
        .await
        .unwrap();
    let placed = shop.forward_on(&shop.store, &own).await;
    assert!(
        matches!(placed, super::forward::ForwardResult::Placed(_)),
        "{placed:?}"
    );
    let order = paid_order().await;
    assert!(order.unfilled.is_empty(), "{:?}", order.unfilled);
    assert_eq!(order.replacements_wanted(), 0);
}

/// A card order whose goods ran out while its money was held: the shopper
/// took another product, the order was placed and its money taken, then
/// AliExpress closes it. What its own forward bought, the replacement with
/// the rest, is told missing like any other goods, so its page proposes
/// replacements or the money back (#1123).
#[tokio::test]
async fn a_replacement_the_orders_own_forward_bought_is_told_missing_when_closed() {
    let shop = Shop::new().await;
    shop.stand_in.stock.store(0, Ordering::SeqCst);
    let own = shop.order_to_place_with(false).await;
    assert!(matches!(
        shop.forward_on(&shop.store, &own).await,
        super::forward::ForwardResult::Failed(_)
    ));
    let blue = takes_the_other(&shop, "an-order").await;
    let own = shop
        .links()
        .request_forward(ALIEXPRESS_ACTOR, "an-order", false)
        .await
        .unwrap();
    assert!(matches!(
        shop.forward_on(&shop.store, &own).await,
        super::forward::ForwardResult::Placed(_)
    ));
    // The money is taken once AliExpress has the order.
    shop.orders()
        .request_capture("timada-dashboard", "an-order")
        .await
        .unwrap();
    let order = shop.order().await;
    shop.orders()
        .record_payment(
            "timada-dashboard",
            "an-order",
            &order.payment.payment_id,
            order.payment.amount_cents,
        )
        .await
        .unwrap();
    // The seller closes it.
    shop.push(PLACED_AE_ORDER, timada_aliexpress::ORDER_CLOSED)
        .await;
    shop.follow_pushes().await;
    assert!(shop.forward(&own).await.all_closed());
    let order = shop.order().await;
    let [missing] = order.unfilled.as_slice() else {
        panic!("nothing ships, the money is kept and nobody is told: {order:?}");
    };
    assert_eq!(missing.variant_id.as_deref(), Some(blue.as_str()));
    assert_eq!(missing.reason, super::forward::CLOSED_AFTER_TAKING);
    assert_eq!(order.replacements_wanted(), 1);
    // Replaced as a paid order's goods are, not cancelled.
    assert!(order.pending_cancellation.is_none());
    assert_eq!(order.status, timada_orders::OrderStatus::Paid);

    // What they take now is bought apart, the order being placed.
    shop.stand_in.stock.store(5, Ordering::SeqCst);
    let product = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id)
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap();
    let rose = product.variants[0].id.clone();
    let now = crate::auth::now();
    shop.orders()
        .offer_replacement(
            ALICE,
            "an-order",
            &shop.product_id,
            Some(&blue),
            vec![timada_orders::ReplacementChoice {
                product_id: shop.product_id.clone(),
                variant_id: Some(rose.clone()),
                name: product.name.clone(),
                unit_amount_cents: 862,
                ..Default::default()
            }],
            now,
            7 * 86_400,
        )
        .await
        .unwrap();
    shop.orders()
        .accept_replacement(
            timada_orders::STOREFRONT_ACTOR,
            "an-order",
            &shop.product_id,
            Some(&blue),
            &shop.product_id,
            Some(&rose),
            now,
        )
        .await
        .unwrap();
    let order = shop.order().await;
    assert!(!order.answered_since_ordered(&order.replacements[0]));
    assert!(order.answered_since_ordered(&order.replacements[1]));
    let asked = super::forward::request_replacements(&shop.store, &shop.tenant.id, &order, ALICE)
        .await
        .unwrap();
    assert_eq!(asked, 1);
}

/// A paid order AliExpress took, then closed, whose shopper took the item's
/// other combination: the forward that buys it, asked for and not taken on.
async fn replacement_to_place(shop: &Shop) -> String {
    let own = shop.order_to_place().await;
    assert!(matches!(
        shop.forward_on(&shop.store, &own).await,
        super::forward::ForwardResult::Placed(_)
    ));
    shop.push(PLACED_AE_ORDER, timada_aliexpress::ORDER_CLOSED)
        .await;
    shop.follow_pushes().await;
    takes_the_other(shop, "an-order").await;
    let order = shop.order().await;
    assert_eq!(
        super::forward::request_replacements(&shop.store, &shop.tenant.id, &order, ALICE)
            .await
            .unwrap(),
        1
    );
    timada_aliexpress::replacement_forward_id("an-order", order.replacements[0].version)
}

/// AliExpress does not answer while a replacement is being placed: the
/// sweep asks for that forward again once its wait is over, as it does for
/// an order's own, and it is bought then (#1124).
#[tokio::test]
async fn a_replacement_aliexpress_did_not_answer_for_is_placed_again_on_its_own() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let more = replacement_to_place(&shop).await;
    let placed_before = shop.placed();
    shop.stand_in.down.store(true, Ordering::SeqCst);
    assert!(matches!(
        shop.forward_on(&shop.store, &more).await,
        super::forward::ForwardResult::Failed(_)
    ));
    let failed = shop.forward(&more).await;
    assert!(failed.retry, "{:?}", failed.last_error);
    let retry_at = failed.retry_at().expect("tried again on its own");
    shop.follow_read_models().await;

    // The next answer on the order leaves it to the sweep, in its time.
    let order = shop.order().await;
    assert_eq!(
        super::forward::request_replacements(
            &shop.store,
            &shop.tenant.id,
            &order,
            ALIEXPRESS_ACTOR
        )
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        sweep.retry_failed(retry_at - 1).await.unwrap(),
        0,
        "not yet"
    );
    assert_eq!(sweep.retry_failed(retry_at).await.unwrap(), 1);
    let asked = shop.forward(&more).await;
    assert_eq!(asked.status, timada_aliexpress::ForwardStatus::Requested);
    assert_eq!(asked.failures, 1, "the dashboard's own request counts on");

    // AliExpress is back: the forward subscription buys the replacement.
    shop.stand_in.down.store(false, Ordering::SeqCst);
    let placed = shop.forward_on(&shop.store, &more).await;
    assert!(
        matches!(placed, super::forward::ForwardResult::Placed(_)),
        "{placed:?}"
    );
    assert_eq!(shop.placed(), placed_before + 1);
}

/// A replacement AliExpress may have taken (the attempt never said how it
/// went) is the merchant's to place again, once they looked there: neither
/// the sweep nor the next answer on the order asks for it (#1124).
#[tokio::test]
async fn a_replacement_aliexpress_may_have_taken_waits_for_the_merchant() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let more = replacement_to_place(&shop).await;
    shop.links()
        .record_forward_failure(
            ALIEXPRESS_ACTOR,
            &more,
            super::forward::MAY_HAVE_PLACED,
            false,
        )
        .await
        .unwrap();
    shop.follow_read_models().await;
    let order = shop.order().await;
    assert_eq!(
        super::forward::request_replacements(
            &shop.store,
            &shop.tenant.id,
            &order,
            ALIEXPRESS_ACTOR
        )
        .await
        .unwrap(),
        0,
        "bought a second time, perhaps"
    );
    let later = crate::auth::now() + 2 * 86_400;
    assert_eq!(sweep.retry_failed(later).await.unwrap(), 0);
    assert_eq!(
        shop.forward(&more).await.status,
        timada_aliexpress::ForwardStatus::Failed
    );

    // The merchant looked, and asks.
    assert_eq!(
        super::forward::request_replacements(&shop.store, &shop.tenant.id, &order, ALICE)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        shop.forward(&more).await.status,
        timada_aliexpress::ForwardStatus::Requested
    );
}

/// An order paid in a country the shop prices apart is offered what that
/// country buys: at the country's price, in its currency, what has no
/// price there left out, and the cost kept is turned into the currency the
/// order was paid in (#973).
#[tokio::test]
async fn a_replacement_is_offered_as_the_orders_country_buys() {
    use crate::replacements::{Pick, Refused, offer};

    let shop = Shop::new().await;
    let catalog = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id);
    catalog
        .publish_product(ALICE, &shop.product_id)
        .await
        .unwrap();
    let product = catalog
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap();
    let (rose, blue) = (
        product.variants[0].id.clone(),
        product.variants[1].id.clone(),
    );
    let now = crate::auth::now();
    catalog
        .open_market(
            ALICE,
            timada_catalog::Market {
                country: "PL".into(),
                currency: "PLN".into(),
                multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                ending: timada_catalog::PriceEnding::Cent,
            },
        )
        .await
        .unwrap();

    // An order to Poland, paid in zlotys, whose goods went.
    let payment_id = "pi_a-polish-cart".to_owned();
    shop.provider
        .hold(&payment_id, &shop.tenant.id, "a-polish-cart", 4000);
    evento::append("a-polish-order")
        .tenant(&shop.tenant.id)
        .original_version(0)
        .event(&timada_orders::aggregator::Placed {
            reference: "P7Q4-MZP2".to_owned(),
            cart_id: "a-polish-cart".to_owned(),
            email: "ada@example.com".to_owned(),
            shipping: timada_orders::ShippingAddress {
                name: "Ada Lovelace".into(),
                line1: "ul. Nowy Swiat 1".into(),
                postal_code: "00-001".into(),
                city: "Warszawa".into(),
                country: "PL".into(),
                phone: Some("600 100 200".into()),
                ..Default::default()
            },
            note: None,
            lines: vec![timada_orders::OrderLine {
                product_id: shop.product_id.clone(),
                variant_id: Some(rose.clone()),
                name: product.name.clone(),
                unit_amount_cents: 4000,
                quantity: 1,
                ..Default::default()
            }],
            currency: "PLN".to_owned(),
            total_cents: 4000,
            payment: Payment {
                provider: PROVIDER_STRIPE.to_owned(),
                payment_id,
                amount_cents: 4000,
                currency: "PLN".to_owned(),
                capture_before: None,
            },
            supplier: Some(timada_aliexpress::ALIEXPRESS_SUPPLIER.to_owned()),
            placed_by: "storefront".to_owned(),
        })
        .commit(&shop.store)
        .await
        .unwrap();
    shop.orders()
        .record_unfilled_line(
            ALICE,
            "a-polish-order",
            &shop.product_id,
            Some(&rose),
            "",
            "",
        )
        .await
        .unwrap();

    let offering = async || {
        offer(
            &shop.aliexpress,
            &shop.store,
            &shop.tenant.id,
            ALICE,
            "a-polish-order",
            &shop.product_id,
            Some(&rose),
            &[Pick {
                product_id: shop.product_id.clone(),
                variant_id: Some(blue.clone()),
            }],
            now,
        )
        .await
        .unwrap()
    };
    // No price in Poland yet: not on sale there, not offered.
    let unpriced = offering().await;
    assert!(matches!(unpriced, Err(Refused::NotSold(1))), "{unpriced:?}");

    catalog
        .set_country_prices(
            ALICE,
            &shop.product_id,
            "PL",
            &[timada_catalog::HandPrice {
                variant_id: Some(blue.clone()),
                amount_cents: Some(3000),
                compare_at_cents: None,
            }],
        )
        .await
        .unwrap();
    offering().await.unwrap();

    let order = shop
        .orders()
        .load_order("a-polish-order")
        .await
        .unwrap()
        .unwrap();
    let offered = order
        .replacement_offer(&shop.product_id, Some(&rose))
        .unwrap();
    let [choice] = offered.choices.as_slice() else {
        panic!("{:?}", offered.choices);
    };
    // What Poland pays for it, not the shop's own price in euros.
    assert_eq!(choice.unit_amount_cents, 3000);
    // What the shop pays, in euros, told in zlotys at the day's rate
    // (4.25 to the euro).
    let cost = catalog
        .load_product_costs_in(&shop.product_id, "PL")
        .await
        .unwrap()
        .unit_costs(Some(&blue))
        .cost_cents
        .expect("the import said what the product costs");
    assert_eq!(choice.unit_cost_cents, Some((cost * 425 + 50) / 100));
}

/// An order asked for and taken on by no node is placed by the sweep once it
/// waited a minute (#470).
#[tokio::test]
async fn an_order_no_node_took_on_is_placed_by_the_sweep() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.order_to_place().await;
    shop.follow_read_models().await;
    let now = crate::auth::now();

    assert_eq!(sweep.place_waiting(now).await.unwrap(), 0, "a moment ago");
    assert_eq!(
        sweep
            .place_waiting(now + super::sync::WAITING_SECS + 1)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        shop.forward(&forward_id).await.status,
        timada_aliexpress::ForwardStatus::Placed
    );
}

/// With a pace of one order an hour, the account's second order waits its
/// turn, untouched: the sweep leaves it waiting, and its turn comes an hour
/// after the first was asked for (#470).
#[tokio::test]
async fn an_account_places_no_more_orders_than_its_pace() {
    let shop = Shop::pacing(1).await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let first = shop.order_to_place().await;
    assert!(matches!(
        shop.forward_on(&shop.store, &first).await,
        super::forward::ForwardResult::Placed(_)
    ));
    shop.follow_read_models().await;
    let asked_at = shop.forward(&first).await.asked_at.unwrap();

    let second = shop.order_to_place_as("another-order", true).await;
    let version = shop.forward(&second).await;
    assert_eq!(
        shop.forward_on(&shop.store, &second).await,
        super::forward::ForwardResult::Paced(asked_at + 3_600)
    );
    assert_eq!(shop.forward(&second).await, version, "untouched");
    assert_eq!(shop.placed(), 1);

    shop.follow_read_models().await;
    let now = crate::auth::now();
    assert_eq!(
        sweep
            .place_waiting(now + super::sync::WAITING_SECS + 1)
            .await
            .unwrap(),
        0
    );
    assert_eq!(shop.placed(), 1);
    let company_id = &shop.tenant.company.as_ref().unwrap().company_id;
    assert_eq!(
        shop.aliexpress
            .paced_until(&shop.db, company_id, asked_at + 3_599)
            .await
            .unwrap(),
        Some(asked_at + 3_600)
    );
    assert_eq!(
        shop.aliexpress
            .paced_until(&shop.db, company_id, asked_at + 3_600)
            .await
            .unwrap(),
        None
    );
}

/// AliExpress took the order while the store refused the record for a
/// moment: it is recorded once writes come back, by the same run, and its
/// AliExpress order then names the forward for the pushes.
#[tokio::test]
async fn an_order_aliexpress_took_is_recorded_once_the_store_takes_writes_again() {
    let shop = Shop::new().await;
    let forward_id = shop.order_to_place().await;
    let paused = RefusesWrites::placed(&shop.store, 2);

    let placed = shop.forward_on(&paused, &forward_id).await;

    assert_eq!(
        placed,
        super::forward::ForwardResult::Placed(vec![PLACED_AE_ORDER.to_owned()])
    );
    assert_eq!(shop.placed(), 1, "placed once");
    let forward = shop.forward(&forward_id).await;
    assert_eq!(forward.status, timada_aliexpress::ForwardStatus::Placed);
    assert_eq!(forward.ae_orders[0].id, PLACED_AE_ORDER);
    let ae_order = timada_aliexpress::load_ae_order(&shop.store, PLACED_AE_ORDER)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ae_order.forward, Some(shop.forward_ref(&forward_id)));
}

/// AliExpress took the order and the store refused its record for longer
/// than placing waits (a node rejoining, say): what AliExpress took is kept
/// on this node, and the sweep records it once the store takes writes again,
/// however long that is, even after the forward was given up as stalled.
/// Nothing places it twice meanwhile.
#[tokio::test]
async fn an_order_aliexpress_took_is_recorded_by_the_sweep_when_the_store_refused_it() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.order_to_place().await;
    let paused = RefusesWrites::placed(&shop.store, usize::MAX);

    assert_eq!(
        shop.forward_on(&paused, &forward_id).await,
        super::forward::ForwardResult::Unrecorded(vec![PLACED_AE_ORDER.to_owned()])
    );
    assert_eq!(shop.placed(), 1);
    let forward = shop.forward(&forward_id).await;
    assert_eq!(forward.status, timada_aliexpress::ForwardStatus::Started);
    let kept = timada_aliexpress::unrecorded(&shop.db, 10).await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].forward_id, forward_id);
    assert_eq!(
        kept[0].placement().unwrap().ae_order_ids,
        [PLACED_AE_ORDER.to_owned()]
    );
    // Asked again, it is not placed twice.
    assert_eq!(
        shop.forward_on(&shop.store, &forward_id).await,
        super::forward::ForwardResult::Skipped
    );
    assert_eq!(shop.placed(), 1);

    // Given up as stalled by the node it belongs to while the store still
    // refused the record here.
    shop.follow_read_models().await;
    let stalled = forward.updated_at + timada_aliexpress::FORWARD_STALL_SECS + 1;
    assert_eq!(sweep.settle_stalled(stalled).await.unwrap(), 1);
    assert_eq!(
        shop.forward(&forward_id).await.last_error.as_deref(),
        Some(super::forward::MAY_HAVE_PLACED)
    );

    // The store takes writes: placed after all, its capture to follow.
    assert_eq!(sweep.record_unrecorded().await.unwrap(), 1);
    let forward = shop.forward(&forward_id).await;
    assert_eq!(forward.status, timada_aliexpress::ForwardStatus::Placed);
    assert_eq!(forward.ae_orders[0].id, PLACED_AE_ORDER);
    assert!(
        timada_aliexpress::unrecorded(&shop.db, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(sweep.record_unrecorded().await.unwrap(), 0);
    assert_eq!(shop.placed(), 1);
}

/// An attempt that never said how it went may be on AliExpress: placed
/// again and surely refused, the order keeps its fence, so the shopper still
/// cannot cancel it and a dropped hold leaves it open. Once the merchant
/// says it is not there, the fence goes.
#[tokio::test]
async fn a_refusal_after_an_attempt_that_may_have_placed_keeps_the_fence() {
    let shop = Shop::new().await;
    let forward_id = shop.order_to_place_with(false).await;
    assert!(shop.order().await.cancellable_by_shopper());

    shop.stand_in
        .place_answers
        .lock()
        .unwrap()
        .extend([PlaceAnswer::Lost, PlaceAnswer::Refused]);
    assert_eq!(
        shop.forward_on(&shop.store, &forward_id).await,
        super::forward::ForwardResult::Failed(super::forward::MAY_HAVE_PLACED.to_owned())
    );
    let order = shop.order().await;
    assert!(order.supplier_uncertain);
    assert!(!order.cancellable_by_shopper());

    // Placed again: surely refused, the first may be there all the same.
    shop.links()
        .request_forward(ALICE, "an-order", false)
        .await
        .unwrap();
    let refused = shop.forward_on(&shop.store, &forward_id).await;
    assert!(
        matches!(&refused, super::forward::ForwardResult::Failed(reason) if reason.starts_with("AliExpress refused the order")),
        "{refused:?}"
    );
    assert_eq!(shop.placed(), 2);
    let order = shop.order().await;
    assert_eq!(order.supplier_order, timada_orders::SupplierOrder::Started);
    assert!(!order.cancellable_by_shopper());

    // The merchant looked: it is not there. The shopper may cancel again.
    shop.orders()
        .rule_out_supplier_order(ALICE, "an-order", timada_aliexpress::ALIEXPRESS_SUPPLIER)
        .await
        .unwrap();
    assert!(shop.order().await.cancellable_by_shopper());
}

/// A node that stopped while placing leaves the forward taken on: once it
/// stalled, the sweep tells the order its supplier may have it before saying
/// so on the forward, so a later attempt AliExpress refuses keeps the fence.
#[tokio::test]
async fn a_stalled_attempt_keeps_the_fence_against_a_later_refusal() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.order_to_place_with(false).await;
    // What a node writes before asking AliExpress, then it stopped.
    let forwards = shop.links();
    assert!(
        forwards
            .start_forward(ALIEXPRESS_ACTOR, &forward_id)
            .await
            .unwrap()
    );
    let (_, version) = forwards
        .load_forward_versioned(&forward_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        forwards
            .begin_asking(ALIEXPRESS_ACTOR, &forward_id, version, "company-1")
            .await
            .unwrap()
    );
    shop.orders()
        .begin_supplier_order(
            ALIEXPRESS_ACTOR,
            "an-order",
            timada_aliexpress::ALIEXPRESS_SUPPLIER,
            crate::auth::now(),
        )
        .await
        .unwrap();
    shop.follow_read_models().await;

    let stalled =
        shop.forward(&forward_id).await.updated_at + timada_aliexpress::FORWARD_STALL_SECS + 1;
    assert_eq!(sweep.settle_stalled(stalled).await.unwrap(), 1);
    assert!(shop.order().await.supplier_uncertain);

    shop.stand_in
        .place_answers
        .lock()
        .unwrap()
        .push_back(PlaceAnswer::Refused);
    shop.links()
        .request_forward(ALICE, "an-order", false)
        .await
        .unwrap();
    shop.forward_on(&shop.store, &forward_id).await;
    assert_eq!(
        shop.placed(),
        1,
        "only the second attempt reached AliExpress here"
    );
    let order = shop.order().await;
    assert_eq!(order.supplier_order, timada_orders::SupplierOrder::Started);
    assert!(!order.cancellable_by_shopper());
}

/// The merchant places a stuck order again before the sweep came round: the
/// attempt before never said how it went, so the order counts it uncertain
/// as the new one begins, and the new one's sure refusal keeps the fence.
#[tokio::test]
async fn an_order_placed_again_before_the_sweep_keeps_the_fence() {
    let shop = Shop::new().await;
    let forward_id = shop.order_to_place_with(false).await;
    // What a node writes before asking AliExpress, then it stopped.
    let forwards = shop.links();
    assert!(
        forwards
            .start_forward(ALIEXPRESS_ACTOR, &forward_id)
            .await
            .unwrap()
    );
    let (_, version) = forwards
        .load_forward_versioned(&forward_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        forwards
            .begin_asking(ALIEXPRESS_ACTOR, &forward_id, version, "company-1")
            .await
            .unwrap()
    );
    shop.orders()
        .begin_supplier_order(
            ALIEXPRESS_ACTOR,
            "an-order",
            timada_aliexpress::ALIEXPRESS_SUPPLIER,
            crate::auth::now(),
        )
        .await
        .unwrap();

    shop.links()
        .request_forward(ALICE, "an-order", true)
        .await
        .unwrap();
    shop.stand_in
        .place_answers
        .lock()
        .unwrap()
        .push_back(PlaceAnswer::Refused);
    let refused = shop.forward_on(&shop.store, &forward_id).await;
    assert!(
        matches!(&refused, super::forward::ForwardResult::Failed(reason) if reason.starts_with("AliExpress refused the order")),
        "{refused:?}"
    );
    let order = shop.order().await;
    assert!(order.supplier_uncertain);
    assert_eq!(order.supplier_order, timada_orders::SupplierOrder::Started);
    assert!(!order.cancellable_by_shopper());
}

/// AliExpress refused the order and the store would not tell the order so:
/// tried again, then left taken on, so the stall sweep tells the order its
/// supplier may have it, rather than an attempt staying open on a failed
/// forward for good.
#[tokio::test]
async fn a_refusal_the_order_never_hears_of_is_left_to_the_stall_sweep() {
    let shop = Shop::new().await;
    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    let forward_id = shop.order_to_place_with(false).await;
    shop.stand_in
        .place_answers
        .lock()
        .unwrap()
        .push_back(PlaceAnswer::Refused);
    let paused = RefusesWrites::new(
        &shop.store,
        "timada-orders/Order",
        "SupplierOrderRefused",
        usize::MAX,
    );

    let placed = shop
        .aliexpress
        .forward_order(
            &paused,
            &shop.db,
            &shop.payments,
            &shop.tenant.id,
            &forward_id,
        )
        .await;
    assert!(placed.is_err(), "{placed:?}");
    let forward = shop.forward(&forward_id).await;
    assert_eq!(forward.status, timada_aliexpress::ForwardStatus::Started);
    assert!(shop.order().await.supplier_attempt_open);

    shop.follow_read_models().await;
    let stalled = forward.updated_at + timada_aliexpress::FORWARD_STALL_SECS + 1;
    assert_eq!(sweep.settle_stalled(stalled).await.unwrap(), 1);
    let order = shop.order().await;
    assert!(order.supplier_uncertain);
    assert!(!order.supplier_attempt_open);
    assert_eq!(
        shop.forward(&forward_id).await.last_error.as_deref(),
        Some(super::forward::MAY_HAVE_PLACED)
    );
}

/// An attempt overtaken while it read what it needs (the merchant asked
/// again, or the sweep gave it up) asks AliExpress nothing: the forward's
/// fence, written at the version it took the forward on at, refuses it.
#[tokio::test]
async fn an_attempt_overtaken_before_asking_places_nothing() {
    let shop = Arc::new(Shop::new().await);
    let forward_id = shop.order_to_place().await;
    shop.stand_in.held.store(true, Ordering::SeqCst);
    let placing = tokio::spawn({
        let shop = shop.clone();
        let forward_id = forward_id.clone();
        async move { shop.forward_on(&shop.store, &forward_id).await }
    });
    shop.stand_in.holding.notified().await;

    // The merchant asks again while the first attempt reads the product.
    shop.links()
        .request_forward(ALICE, "an-order", true)
        .await
        .unwrap();
    shop.stand_in.held.store(false, Ordering::SeqCst);
    shop.stand_in.answer.notify_one();

    assert_eq!(
        placing.await.unwrap(),
        super::forward::ForwardResult::Skipped
    );
    assert_eq!(shop.placed(), 0);
    let order = shop.order().await;
    assert_eq!(
        order.supplier_order,
        timada_orders::SupplierOrder::None,
        "the order was not fenced for nothing"
    );
    assert_eq!(
        shop.forward(&forward_id).await.status,
        timada_aliexpress::ForwardStatus::Requested
    );
}

/// A push the store does not record is not answered as taken: AliExpress
/// sends it again.
#[tokio::test]
async fn a_push_the_store_does_not_record_is_an_error() {
    let shop = Shop::new().await;
    let paused = RefusesWrites::new(&shop.store, "timada-aliexpress/AeOrder", "Pushed", 1);
    let body = br#"{"message_type":53,"data":{"orderId":"8100000000000001","orderStatus":"OrderShipped"}}"#;
    let signature = timada_aliexpress::push_signature("key", "secret", body);

    let refused = super::webhook::receive(&shop.aliexpress, &paused, body, Some(&signature)).await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(
        timada_aliexpress::load_ae_order(&shop.store, "8100000000000001")
            .await
            .unwrap()
            .is_none()
    );

    // Sent again, recorded.
    assert_eq!(
        super::webhook::receive(&shop.aliexpress, &paused, body, Some(&signature))
            .await
            .unwrap(),
        super::webhook::Outcome::Accepted { forward: None }
    );
}

/// A push is recorded before it is answered, nothing read in the request;
/// the subscription reads the order, once, and a push that does not check
/// out records nothing.
#[tokio::test]
async fn a_push_is_recorded_then_read_by_the_subscription() {
    let shop = Shop::new().await;
    let forward_id = shop.placed_on_aliexpress().await;

    assert_eq!(
        shop.push("8100000000000001", "OrderShipped").await,
        super::webhook::Outcome::Accepted {
            forward: Some(shop.forward_ref(&forward_id))
        }
    );
    assert_eq!(shop.stand_in.reads(), 0, "answered before any read");
    shop.follow_pushes().await;
    assert_eq!(shop.stand_in.reads(), 1);
    shop.follow_pushes().await;
    assert_eq!(shop.stand_in.reads(), 1, "read once");

    let body = br#"{"message_type":53,"data":{"orderId":"8100000000000001","orderStatus":"OrderShipped"}}"#;
    let forged = super::webhook::receive(&shop.aliexpress, &shop.store, body, Some("00"))
        .await
        .unwrap();
    assert_eq!(forged, super::webhook::Outcome::Rejected);
    let other = br#"{"message_type":1,"data":{"trade_order_id":"3016"}}"#;
    let signature = timada_aliexpress::push_signature("key", "secret", other);
    assert_eq!(
        super::webhook::receive(&shop.aliexpress, &shop.store, other, Some(&signature))
            .await
            .unwrap(),
        super::webhook::Outcome::Ignored
    );
    let order = timada_aliexpress::load_ae_order(&shop.store, "8100000000000001")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.waiting, 0);
    shop.follow_pushes().await;
    assert_eq!(shop.stand_in.reads(), 1);
}

/// A push that comes before the forward recorded its order (AliExpress
/// pushing as it answers) waits in the order's stream: the forward's record
/// reads the order then, and a push after it is read at once.
#[tokio::test]
async fn a_push_before_the_order_is_recorded_is_read_once_it_is() {
    let shop = Shop::new().await;
    let forward_id = shop.order_to_place().await;

    assert_eq!(
        shop.push(PLACED_AE_ORDER, "OrderCreated").await,
        super::webhook::Outcome::Accepted { forward: None }
    );
    shop.follow_pushes().await;
    assert_eq!(shop.stand_in.reads(), 0, "no forward to read yet");

    shop.aliexpress
        .forward_order(
            &shop.store,
            &shop.db,
            &shop.payments,
            &shop.tenant.id,
            &forward_id,
        )
        .await
        .unwrap();
    let reads = shop.stand_in.reads();
    shop.follow_read_models().await;
    shop.follow_pushes().await;
    assert_eq!(
        shop.stand_in.reads(),
        reads + 1,
        "read for the push that waited"
    );

    assert_eq!(
        shop.push(PLACED_AE_ORDER, "OrderShipped").await,
        super::webhook::Outcome::Accepted {
            forward: Some(shop.forward_ref(&forward_id))
        }
    );
    shop.follow_pushes().await;
    assert_eq!(shop.stand_in.reads(), reads + 2);
}

/// The node an order belongs to reads it after a push; the others leave it.
#[tokio::test]
async fn a_push_is_read_by_the_node_its_order_belongs_to() {
    let shop = Shop::new().await;
    let forward_id = shop.placed_on_aliexpress().await;

    *shop.work_group_share.lock().unwrap() = share_without(&forward_id);
    shop.push("8100000000000001", "OrderShipped").await;
    shop.follow_pushes().await;
    assert_eq!(shop.stand_in.reads(), 0);

    *shop.work_group_share.lock().unwrap() = Share::ALONE;
    shop.push("8100000000000001", "OrderConfirmed").await;
    shop.follow_pushes().await;
    assert_eq!(shop.stand_in.reads(), 1);
}

/// A push saying AliExpress closed the order stands while the order cannot
/// be read: the forward closes, and the shop's order is to be cancelled.
#[tokio::test]
async fn a_closing_push_closes_the_order_through_the_subscription() {
    let shop = Shop::new().await;
    let forward_id = shop.placed_on_aliexpress().await;
    shop.stand_in.down.store(true, Ordering::SeqCst);

    shop.push("8100000000000001", timada_aliexpress::ORDER_CLOSED)
        .await;
    shop.follow_pushes().await;

    assert!(shop.forward(&forward_id).await.all_closed());
    let order = timada_orders::Command::new(shop.store.clone(), &shop.tenant.id)
        .load_order("an-order")
        .await
        .unwrap()
        .unwrap();
    let asked = order
        .pending_cancellation
        .expect("its cancellation is asked");
    assert_eq!(asked.reason, super::forward::CLOSED_BY_ALIEXPRESS);
}

/// AliExpress closes an order it had taken, the shop's money taken: the
/// order is not cancelled, its goods are told missing, and what the shopper
/// takes in their place is bought by a forward of its own, alone (#993).
#[tokio::test]
async fn goods_aliexpress_closed_after_taking_the_order_are_replaced() {
    let shop = Shop::new().await;
    let forward_id = shop.order_to_place().await;
    assert!(matches!(
        shop.forward_on(&shop.store, &forward_id).await,
        super::forward::ForwardResult::Placed(_)
    ));
    let bought = shop.forward(&forward_id).await.items;
    assert_eq!(bought.len(), 1);

    shop.stand_in.down.store(true, Ordering::SeqCst);
    shop.push(PLACED_AE_ORDER, timada_aliexpress::ORDER_CLOSED)
        .await;
    shop.follow_pushes().await;
    shop.stand_in.down.store(false, Ordering::SeqCst);

    // Its only order closed: what it bought is lost, and the order knows
    // which of its goods that is instead of being cancelled.
    let own = shop.forward(&forward_id).await;
    assert!(own.all_closed());
    assert_eq!(own.ae_orders[0].lost, Some(bought.clone()));
    assert!(own.coming().is_empty());
    let order = shop.order().await;
    assert!(order.pending_cancellation.is_none());
    let [missing] = order.unfilled.as_slice() else {
        panic!("{:?}", order.unfilled);
    };
    assert_eq!(missing.product_id, shop.product_id);
    assert_eq!(missing.reason, super::forward::CLOSED_AFTER_TAKING);
    let line = order.lines[0].clone();
    // Nothing to buy while nothing is answered.
    assert_eq!(
        super::forward::request_replacements(&shop.store, &shop.tenant.id, &order, ALICE)
            .await
            .unwrap(),
        0
    );

    // The shopper takes the product's other combination.
    let product = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id)
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap();
    let other = product.variants[1].id.clone();
    assert_ne!(Some(&other), line.variant_id.as_ref());
    let now = crate::auth::now();
    shop.orders()
        .offer_replacement(
            ALICE,
            "an-order",
            &line.product_id,
            line.variant_id.as_deref(),
            vec![timada_orders::ReplacementChoice {
                product_id: shop.product_id.clone(),
                variant_id: Some(other.clone()),
                name: product.name.clone(),
                unit_amount_cents: 862,
                ..Default::default()
            }],
            now,
            7 * 86_400,
        )
        .await
        .unwrap();
    shop.orders()
        .accept_replacement(
            ALICE,
            "an-order",
            &line.product_id,
            line.variant_id.as_deref(),
            &shop.product_id,
            Some(&other),
            now,
        )
        .await
        .unwrap();
    let order = shop.order().await;
    assert!(order.unfilled.is_empty());
    assert_eq!(order.total_cents, 862);
    let answer = order.replacements[0].clone();
    assert!(answer.paid);

    // Read again, the closed order's goods are no longer the order's: it
    // is neither told missing again nor cancelled.
    shop.push(PLACED_AE_ORDER, timada_aliexpress::ORDER_CLOSED)
        .await;
    shop.follow_pushes().await;
    let order = shop.order().await;
    assert!(order.unfilled.is_empty());
    assert!(order.pending_cancellation.is_none());

    // The replacement, and it alone, is asked of AliExpress.
    let placed = shop.placed();
    assert_eq!(
        super::forward::request_replacements(&shop.store, &shop.tenant.id, &order, ALICE)
            .await
            .unwrap(),
        1
    );
    let more = timada_aliexpress::replacement_forward_id("an-order", answer.version);
    assert!(matches!(
        shop.forward_on(&shop.store, &more).await,
        super::forward::ForwardResult::Placed(_)
    ));
    assert_eq!(shop.placed(), placed + 1);
    let replacement = shop.forward(&more).await;
    assert_eq!(replacement.status, timada_aliexpress::ForwardStatus::Placed);
    assert_eq!(replacement.items.len(), 1);
    assert_eq!(replacement.items[0].quantity, 1);
    assert_ne!(replacement.items[0].sku_id, bought[0].sku_id);
    // Nothing was written on the order for it, and the order's own
    // forward is as it was.
    let after = shop.order().await;
    assert!(!after.supplier_uncertain);
    assert_eq!(shop.forward(&forward_id).await, own);
    // Asked once.
    assert_eq!(
        super::forward::request_replacements(&shop.store, &shop.tenant.id, &after, ALICE)
            .await
            .unwrap(),
        0
    );
}

/// An order whose goods a member bought on AliExpress by hand is not
/// placed from here too, which would buy them twice (#1249): a forward
/// asked for before they said so fails with the reason and is not tried
/// again, AliExpress is asked nothing, and what the member said stands.
/// Taken back, it is placed.
#[tokio::test]
async fn an_order_bought_by_hand_is_not_placed_from_here() {
    let shop = Shop::new().await;
    let forward_id = shop.order_to_place().await;
    shop.orders()
        .record_bought_by_hand(ALICE, "an-order", "aliexpress", "8201234567890123", "")
        .await
        .unwrap();
    let failed = shop.forward_on(&shop.store, &forward_id).await;
    let super::forward::ForwardResult::Failed(reason) = failed else {
        panic!("{failed:?}");
    };
    assert!(reason.contains("bought on AliExpress by hand"), "{reason}");
    assert_eq!(shop.placed(), 0);
    assert_eq!(shop.forward(&forward_id).await.retry_at(), None);
    let order = shop.order().await;
    assert!(order.bought_by_hand.is_some());
    assert_eq!(order.unsent(), None);

    shop.orders()
        .take_back_bought_by_hand(ALICE, "an-order", "aliexpress")
        .await
        .unwrap();
    let again = shop
        .links()
        .request_forward(ALICE, "an-order", false)
        .await
        .unwrap();
    let placed = shop.forward_on(&shop.store, &again).await;
    assert!(
        matches!(placed, super::forward::ForwardResult::Placed(_)),
        "{placed:?}"
    );
    assert_eq!(shop.placed(), 1);
}

/// An order forged in the shop's store names no payment
/// the provider knows as the shop's: nothing is bought for it on the
/// company's account (timada #431). The provider not answering refuses the
/// forward too, to try again.
#[tokio::test]
async fn an_order_the_checkout_did_not_place_is_not_placed_on_aliexpress() {
    let shop = Shop::new().await;
    let product = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id)
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap();
    let forged = async |order_id: &str, payment: Payment| {
        evento::append(order_id)
            .tenant(&shop.tenant.id)
            .original_version(0)
            .event(&timada_orders::aggregator::Placed {
                reference: "K7Q4-MZP2".to_owned(),
                cart_id: "a-cart".to_owned(),
                email: "anyone@example.com".to_owned(),
                shipping: timada_orders::ShippingAddress {
                    name: "Ada Lovelace".into(),
                    line1: "1 rue de la Paix".into(),
                    postal_code: "75002".into(),
                    city: "Paris".into(),
                    country: "FR".into(),
                    ..Default::default()
                },
                note: None,
                lines: vec![timada_orders::OrderLine {
                    product_id: shop.product_id.clone(),
                    variant_id: Some(product.variants[0].id.clone()),
                    quantity: 1,
                    ..Default::default()
                }],
                currency: "EUR".to_owned(),
                total_cents: 862,
                payment,
                supplier: Some(timada_aliexpress::ALIEXPRESS_SUPPLIER.to_owned()),
                placed_by: "storefront".to_owned(),
            })
            .commit(&shop.store)
            .await
            .unwrap();
        shop.links()
            .request_forward(ALIEXPRESS_ACTOR, order_id, false)
            .await
            .unwrap()
    };

    // A payment the provider never opened.
    let forward_id = forged(
        "forged-order",
        Payment {
            provider: PROVIDER_STRIPE.to_owned(),
            payment_id: "pi_forged".to_owned(),
            amount_cents: 862,
            currency: "EUR".to_owned(),
            capture_before: None,
        },
    )
    .await;
    let placed = shop.forward_on(&shop.store, &forward_id).await;
    let super::forward::ForwardResult::Failed(reason) = placed else {
        panic!("{placed:?}");
    };
    assert!(
        reason.contains("not placed through the shop's checkout"),
        "{reason}"
    );
    assert_eq!(shop.placed(), 0);
    let forward = shop.forward(&forward_id).await;
    assert_eq!(forward.status, timada_aliexpress::ForwardStatus::Failed);
    assert_eq!(forward.last_error.as_deref(), Some(reason.as_str()));

    // One the provider opened for another cart of the shop.
    let other = shop.held_payment("another-cart", 862);
    let forward_id = forged("borrowed-order", other).await;
    let placed = shop.forward_on(&shop.store, &forward_id).await;
    let super::forward::ForwardResult::Failed(reason) = placed else {
        panic!("{placed:?}");
    };
    assert!(
        reason.contains("not placed through the shop's checkout"),
        "{reason}"
    );
    assert_eq!(shop.placed(), 0);

    // The provider down: not refused for good.
    let forward_id = shop.order_to_place().await;
    shop.provider.set_down(Some("connection reset"));
    let placed = shop.forward_on(&shop.store, &forward_id).await;
    let super::forward::ForwardResult::Failed(reason) = placed else {
        panic!("{placed:?}");
    };
    assert!(reason.contains("did not answer"), "{reason}");
    assert_eq!(shop.placed(), 0);

    // Up again, the merchant asks again: placed.
    shop.provider.set_down(None);
    let forward_id = shop
        .links()
        .request_forward(ALICE, "an-order", true)
        .await
        .unwrap();
    assert!(matches!(
        shop.forward_on(&shop.store, &forward_id).await,
        super::forward::ForwardResult::Placed(_)
    ));
    assert_eq!(shop.placed(), 1);
}

/// A market that starts from the supplier's cost (#967): the item is read
/// as delivered to that country, and the shop's rule prices from what it
/// costs there. Switzerland pays in euros here, so no rate is read; goods
/// shipped there meet none of the EU's charges the shop's own price holds.
#[tokio::test]
async fn a_market_priced_from_the_suppliers_cost_reads_the_item_for_that_country() {
    let shop = Shop::charging(300, 200).await;
    let synced = shop.sync(SyncMode::Asked { by: ALICE }).await;
    assert!(matches!(synced, SyncResult::Synced { .. }), "{synced:?}");
    let catalog = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id);
    catalog
        .open_market(
            ALICE,
            timada_catalog::Market {
                country: "CH".into(),
                currency: "EUR".into(),
                multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                ending: timada_catalog::PriceEnding::Cent,
            },
        )
        .await
        .unwrap();
    let company = shop
        .aliexpress
        .company_of(&shop.store, &shop.tenant)
        .await
        .unwrap()
        .unwrap();
    let price_countries = async || {
        shop.aliexpress
            .read_countries(&shop.store, &shop.tenant, &company, &shop.link_id, false)
            .await
            .unwrap()
            .priced
    };

    // A country the shop prices apart is read whatever its prices start
    // from: what the supplier asks delivered there is kept as the
    // product's costs in that country (#970), its prices left alone.
    let reads = shop.stand_in.reads();
    assert_eq!(price_countries().await, 0);
    assert_eq!(shop.stand_in.reads(), reads + 1);
    let there = catalog
        .load_supplier_costs(&shop.product_id, "CH")
        .await
        .unwrap()
        .expect("what the supplier asks delivered to Switzerland");
    assert_eq!(there.currency, "EUR");
    // Each combination as the supplier quotes it there: 4.31 for the
    // first, with none of the EU's charges the shop's own cost holds.
    assert_eq!(there.costs.len(), 2);
    assert_eq!(there.costs[0].cost_cents, 431);
    let own = catalog.load_product_costs(&shop.product_id).await.unwrap();
    let swiss = catalog
        .load_product_costs_in(&shop.product_id, "ch")
        .await
        .unwrap();
    let thing = there.costs[0].variant_id.as_deref();
    assert_eq!(swiss.cost_of(thing), Some(431));
    assert!(own.cost_of(thing).unwrap() > 431);
    // A country nothing was read for costs what the product does.
    assert_eq!(
        catalog
            .load_product_costs_in(&shop.product_id, "US")
            .await
            .unwrap(),
        own
    );

    catalog
        .set_market_cost_basis(ALICE, "CH", true)
        .await
        .unwrap();
    assert_eq!(price_countries().await, 1);
    assert_eq!(shop.stand_in.reads(), reads + 2);
    assert_eq!(
        shop.stand_in
            .read_for
            .lock()
            .unwrap()
            .last()
            .map(String::as_str),
        Some("CH")
    );
    let link = shop
        .links()
        .load_link_by_id(&shop.link_id)
        .await
        .unwrap()
        .unwrap();
    let variant = link.skus[0].variant_id.as_deref();
    let held = catalog
        .load_country_price(&shop.product_id, "CH")
        .await
        .unwrap()
        .unwrap();
    assert!(held.from_cost);
    // 4.31 with no charge on the way, doubled; the shop's own price holds
    // the EU's duty, its VAT and the fee on top.
    assert_eq!(held.amount_of(variant).unwrap().amount_cents, 862);
    assert!(shop.rose().await.0 > 862);

    // The same cost again writes nothing; a new one moves the price there.
    assert_eq!(price_countries().await, 0);
    *shop.stand_in.cost.lock().unwrap() = "5.00".to_owned();
    assert_eq!(price_countries().await, 1);
    let held = catalog
        .load_country_price(&shop.product_id, "CH")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.amount_of(variant).unwrap().amount_cents, 1000);
    assert_eq!(
        catalog
            .load_product_costs_in(&shop.product_id, "CH")
            .await
            .unwrap()
            .cost_of(variant),
        Some(500)
    );

    // The country the shop buys for keeps the shop's own price: no read.
    catalog
        .open_market(
            ALICE,
            timada_catalog::Market {
                country: "FR".into(),
                currency: "EUR".into(),
                multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                ending: timada_catalog::PriceEnding::Cent,
            },
        )
        .await
        .unwrap();
    catalog
        .set_market_cost_basis(ALICE, "FR", true)
        .await
        .unwrap();
    let reads = shop.stand_in.reads();
    assert_eq!(price_countries().await, 0);
    // Switzerland's read alone, which finds the same cost.
    assert_eq!(shop.stand_in.reads(), reads + 1);
}
