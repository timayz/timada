//! The calls to AliExpress's open platform, signed the way it wants them:
//! every parameter, sorted by name and run together as `name` + `value`
//! (after the API path, for the calls addressed by path), HMAC-SHA256 under
//! the app's secret, in upper-case hex. Dotted methods
//! (`aliexpress.ds.product.get`) go to `<api>/sync` and name themselves in
//! `method`; path methods (`/auth/token/create`) go to `<api>/rest<path>`.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;
use timada_orders::{ParcelNews, ParcelStep};

use crate::address::AddressTree;
use crate::forwarding::{choose_service, describe_options};
use crate::model::{AeOrder, AeProduct, Delivery, FreightOption, Market, Tokens};
use crate::search::{SearchPage, SearchQuery};

/// AliExpress's own gateway.
pub const DEFAULT_API_URL: &str = "https://api-sg.aliexpress.com";
/// Where an AliExpress account says yes to an app.
pub const DEFAULT_AUTHORIZE_URL: &str = "https://api-sg.aliexpress.com/oauth/authorize";

/// AliExpress's code for an access token it no longer takes: one past its
/// time, or ended early (the account said yes again elsewhere, or took its
/// yes back).
pub const ILLEGAL_ACCESS_TOKEN: &str = "IllegalAccessToken";

/// The code of an answer that says AliExpress delivers an item to a country
/// by no service an order could ship with ([`Client::delivery`]): none at
/// all, or none that can be followed. AliExpress answered; the answer is no.
pub const NOT_DELIVERED: &str = "not_delivered";

/// Why a call came back without what it asked for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("AliExpress refused ({code}): {message}")]
pub struct AeError {
    /// AliExpress's own code, or `http_<status>` / `network` / `response`.
    pub code: String,
    pub message: String,
    /// Worth trying again later (the network, a limit, AliExpress itself).
    pub retryable: bool,
    /// The item is no longer sold (removed, or never was).
    pub gone: bool,
}

impl AeError {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        let code = code.into();
        let message = message.into();
        let lowered = format!("{code} {message}").to_ascii_lowercase();
        let retryable = lowered.contains("limit")
            || lowered.contains("frequency")
            || lowered.contains("timeout")
            || lowered.contains("isp.")
            || lowered.contains("system error");
        let gone = lowered.contains("not exist")
            || lowered.contains("not found")
            || lowered.contains("offline")
            || lowered.contains("off shelf")
            || lowered.contains("off-shelf");
        Self {
            code,
            message,
            retryable,
            gone,
        }
    }

    /// Whether placing an order again could buy the goods twice: anything
    /// but a plain refusal leaves that open.
    pub fn may_have_placed(&self) -> bool {
        self.retryable || self.code == "response"
    }

    /// Whether AliExpress refused the access token the call was made with
    /// ([`ILLEGAL_ACCESS_TOKEN`]): nothing the call asked for is at fault,
    /// and the same call goes through with a token it takes.
    pub fn access_refused(&self) -> bool {
        self.code.eq_ignore_ascii_case(ILLEGAL_ACCESS_TOKEN)
    }

    /// Whether AliExpress answered that it delivers the item to the
    /// country by nothing an order could ship with ([`NOT_DELIVERED`]): an
    /// answer about that country, not a call that failed.
    pub fn no_delivery(&self) -> bool {
        self.code == NOT_DELIVERED
    }

    /// Whether AliExpress itself said no, with a code of its own: not the
    /// network, a limit, a status of the gateway's or an answer that could
    /// not be read, any of which may go differently next time.
    pub fn said_no(&self) -> bool {
        !self.retryable && !self.code.starts_with("http_") && self.code != "response"
    }

    fn transient(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: true,
            gone: false,
        }
    }
}

/// Asked for another access token once AliExpress refused the one given
/// ([`AeError::access_refused`]): the token the account's calls go on
/// with, or `None` when there is none to be had now.
pub type Renew =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

/// An app's client: its key and secret, and the token of the account it
/// acts for once one said yes.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    api_url: String,
    app_key: String,
    app_secret: String,
    /// The account's access token, which a renewal replaces for every call
    /// this client and its clones make after it.
    session: Option<Arc<Mutex<String>>>,
    /// Where another token comes from when AliExpress refuses this one.
    renew: Option<Renew>,
    /// Counts every call made, when the host keeps count.
    calls: Option<Arc<AtomicU64>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("api_url", &self.api_url)
            .field("app_key", &self.app_key)
            .finish_non_exhaustive()
    }
}

/// The signature of a call: `path` for the calls addressed by path,
/// `params` every parameter but `sign`.
pub fn sign(app_secret: &str, path: Option<&str>, params: &BTreeMap<String, String>) -> String {
    let mut base = String::from(path.unwrap_or_default());
    for (name, value) in params {
        base.push_str(name);
        base.push_str(value);
    }
    let mut mac =
        Hmac::<Sha256>::new_from_slice(app_secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(base.as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect()
}

/// Where to send the merchant so their AliExpress account says yes to the
/// app; AliExpress sends them back to `redirect_uri` with `code` and
/// `state`.
pub fn authorize_url(base: &str, app_key: &str, redirect_uri: &str, state: &str) -> String {
    let mut url = reqwest::Url::parse(base).unwrap_or_else(|_| {
        reqwest::Url::parse(DEFAULT_AUTHORIZE_URL).expect("the default address parses")
    });
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("force_auth", "true")
        .append_pair("client_id", app_key)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("state", state);
    url.to_string()
}

impl AeProduct {
    /// The product in the answer to `aliexpress.ds.product.get`, or why
    /// there is none.
    pub fn from_response(product_id: &str, body: &Value) -> Result<Self, AeError> {
        let response = body
            .get("aliexpress_ds_product_get_response")
            .unwrap_or(body);
        let code = response
            .get("rsp_code")
            .map(crate::model::text)
            .unwrap_or_default();
        if !code.is_empty() && code != "200" {
            let message = response
                .get("rsp_msg")
                .map(crate::model::text)
                .unwrap_or_default();
            return Err(AeError::new(code, message));
        }
        let result = response
            .get("result")
            .ok_or_else(|| AeError::new("response", "no product in the answer"))?;
        AeProduct::from_json(product_id, result)
            .ok_or_else(|| AeError::new("response", "the product could not be read"))
    }
}

/// Where an order goes, as AliExpress names its parts.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct LogisticsAddress {
    pub full_name: String,
    pub contact_person: String,
    pub address: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address2: String,
    pub city: String,
    /// The region, as AliExpress lists it; it refuses an order without one.
    pub province: String,
    pub zip: String,
    /// ISO 3166 alpha-2.
    pub country: String,
    /// `+33`; empty when the shopper gave no phone.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub phone_country: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mobile_no: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub locale: String,
}

/// One combination an order buys.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PlaceItem {
    pub product_id: String,
    pub sku_attr: String,
    pub product_count: u32,
    pub logistics_service_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub order_memo: String,
}

/// An order to place on AliExpress for the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceOrder {
    pub address: LogisticsAddress,
    pub items: Vec<PlaceItem>,
    /// Ask AliExpress to charge the account's saved payment method.
    pub try_to_pay: bool,
    /// ISO 4217; the account pays in it.
    pub pay_currency: String,
}

impl PlaceOrder {
    /// The two parameters `aliexpress.ds.order.create` takes, each a JSON
    /// text.
    pub fn params(&self) -> (String, String) {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|item| {
                let mut value = serde_json::to_value(item).unwrap_or_default();
                // AliExpress wants the product number as a number.
                if let (Some(object), Ok(id)) =
                    (value.as_object_mut(), item.product_id.parse::<u64>())
                {
                    object.insert("product_id".into(), Value::from(id));
                }
                value
            })
            .collect();
        let order = serde_json::json!({
            "logistics_address": self.address,
            "product_items": items,
        });
        let extend = serde_json::json!({
            "payment": {
                "pay_currency": self.pay_currency,
                "try_to_pay": if self.try_to_pay { "true" } else { "false" },
            },
            "trade_extra_param": { "business_model": "retail" },
        });
        (order.to_string(), extend.to_string())
    }
}

/// The AliExpress order numbers in the answer to `aliexpress.ds.order.create`
/// (one per seller), or why there are none.
pub fn placed_orders_from_response(body: &Value) -> Result<Vec<String>, AeError> {
    let response = body
        .get("aliexpress_trade_buy_placeorder_response")
        .or_else(|| body.get("aliexpress_ds_order_create_response"))
        .unwrap_or(body);
    let result = response
        .get("result")
        .ok_or_else(|| AeError::new("response", "no result in the answer"))?;
    let success = result
        .get("is_success")
        .map(crate::model::text)
        .is_some_and(|flag| flag.eq_ignore_ascii_case("true"));
    if !success {
        let code = result
            .get("error_code")
            .map(crate::model::text)
            .filter(|code| !code.is_empty())
            .unwrap_or_else(|| "refused".to_owned());
        let message = result
            .get("error_msg")
            .map(crate::model::text)
            .unwrap_or_default();
        let mut err = AeError::new(code, message);
        // A refusal placed nothing; asking again is the merchant's call.
        err.retryable = false;
        err.gone = false;
        return Err(err);
    }
    let orders: Vec<String> = crate::model::list(result.get("order_list"))
        .iter()
        .map(crate::model::text)
        .filter(|id| !id.is_empty())
        .collect();
    if orders.is_empty() {
        return Err(AeError::new("response", "no order number in the answer"));
    }
    Ok(orders)
}

/// How long a country's places may take: France's weigh over 2 MB, and the
/// client's usual 20 seconds count the whole answer.
const ADDRESS_TREE_TIMEOUT: Duration = Duration::from_secs(90);

/// An error and what caused it: reqwest's own says only "error decoding
/// response body", whether the body was cut off, timed out or malformed.
fn with_causes(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut cause = err.source();
    while let Some(err) = cause {
        text.push_str(": ");
        text.push_str(&err.to_string());
        cause = err.source();
    }
    text
}

/// AliExpress's way of saying the delivery lookup does not know a province.
const INVALID_PROVINCE: &str = "INVALID_PROVINCE_NAME";

/// AliExpress's way of saying it delivers nowhere near the address, which is
/// an answer rather than a failure.
const NO_DELIVERY: &str = "DELIVERY_NOT_AVAILABLE_TO_YOUR_ADDRESS";

/// The ways AliExpress delivers in the answer to
/// `aliexpress.ds.freight.query`, or why there are none.
pub fn freight_from_response(body: &Value) -> Result<Vec<FreightOption>, AeError> {
    let response = body
        .get("aliexpress_ds_freight_query_response")
        .unwrap_or(body);
    let result = response.get("result").unwrap_or(response);
    let success = result
        .get("success")
        .map(crate::model::text)
        .is_none_or(|flag| flag.eq_ignore_ascii_case("true"));
    if !success {
        let read = |name| result.get(name).map(crate::model::text).unwrap_or_default();
        let (code, message) = (read("code"), read("msg"));
        if code.contains(NO_DELIVERY) || message.contains(NO_DELIVERY) {
            return Ok(Vec::new());
        }
        return Err(AeError::new("freight", message));
    }
    Ok(FreightOption::list_from_json(result))
}

/// The language `aliexpress.ds.order.tracking.get` is asked in for the
/// wording a parcel's status is read from
/// ([`ParcelStatus`](timada_orders::ParcelStatus)).
pub const TRACKING_ENGLISH: &str = "en_US";

/// How `aliexpress.ds.order.tracking.get` names a shopper's language (`fr`,
/// a primary subtag): the locale of AliExpress's own site in it. `None` for
/// English, which every journey is read in anyway, and for a language
/// AliExpress has no site in. Which of these the call takes awaits the
/// real-app test (#253); one it refuses leaves the steps in English.
pub fn tracking_language(language: &str) -> Option<&'static str> {
    Some(match language.trim().to_ascii_lowercase().as_str() {
        "fr" => "fr_FR",
        "es" => "es_ES",
        "de" => "de_DE",
        "it" => "it_IT",
        "pt" => "pt_BR",
        "nl" => "nl_NL",
        "pl" => "pl_PL",
        "ru" => "ru_RU",
        "tr" => "tr_TR",
        "ko" => "ko_KR",
        "ja" => "ja_JP",
        "ar" => "ar_MA",
        "he" => "iw_IL",
        "th" => "th_TH",
        "vi" => "vi_VN",
        "id" => "in_ID",
        _ => return None,
    })
}

/// Whether AliExpress refused to tell of an order's parcels only because it
/// has heard nothing of them yet (`TRACKING DATA NOT FOUND`): the usual
/// answer for a parcel just handed over.
pub fn nothing_told_yet(err: &AeError) -> bool {
    format!("{} {}", err.code, err.message)
        .to_ascii_lowercase()
        .contains("tracking data not found")
}

/// A time AliExpress gives in unix milliseconds, in seconds; one given in
/// seconds is kept.
fn seconds(value: Option<&Value>) -> u64 {
    let at = value
        .map(crate::model::text)
        .and_then(|at| at.parse::<u64>().ok())
        .unwrap_or_default();
    crate::model::seconds(at)
}

/// The parcels of one AliExpress order in the answer to
/// `aliexpress.ds.order.tracking.get`
/// (`result.data.tracking_detail_line_list[]`, each a `mail_no`, a
/// `cp_name`, an `eta_time_stamps` and its steps in `detail_node_list[]`: a
/// `time_stamp`, a `tracking_name` and a `tracking_detail_desc`), or why
/// there are none. A parcel's steps come out oldest first, whichever way
/// AliExpress lists them. The shapes follow its reference, read leniently
/// until the real-app test (#253); a step with neither a name nor a
/// description is dropped, and so is a parcel with no number.
pub fn parcels_from_response(body: &Value) -> Result<Vec<ParcelNews>, AeError> {
    let response = body
        .get("aliexpress_ds_order_tracking_get_response")
        .unwrap_or(body);
    let result = response.get("result").unwrap_or(response);
    let refused = result
        .get("ret")
        .map(crate::model::text)
        .is_some_and(|ret| ret.eq_ignore_ascii_case("false"));
    if refused {
        let code = result
            .get("code")
            .map(crate::model::text)
            .filter(|code| !code.is_empty())
            .unwrap_or_else(|| "tracking".to_owned());
        let message = result
            .get("msg")
            .map(crate::model::text)
            .unwrap_or_default();
        return Err(AeError::new(code, message));
    }
    let lines = result
        .get("data")
        .and_then(|data| data.get("tracking_detail_line_list"));
    let parcels = crate::model::list(lines)
        .iter()
        .filter_map(|line| {
            let field = |name: &str| line.get(name).map(crate::model::text).unwrap_or_default();
            let number = field("mail_no");
            if number.is_empty() {
                return None;
            }
            let mut steps: Vec<ParcelStep> = crate::model::list(line.get("detail_node_list"))
                .iter()
                .filter_map(|node| {
                    let field =
                        |name: &str| node.get(name).map(crate::model::text).unwrap_or_default();
                    let step = ParcelStep {
                        at: seconds(node.get("time_stamp")),
                        name: field("tracking_name"),
                        description: field("tracking_detail_desc"),
                        ..ParcelStep::default()
                    };
                    (!step.name.is_empty() || !step.description.is_empty()).then_some(step)
                })
                .collect();
            // AliExpress tells the latest first: turned over, steps of the
            // same second keep the order they happened in.
            if steps.first().map(|step| step.at) > steps.last().map(|step| step.at) {
                steps.reverse();
            }
            steps.sort_by_key(|step| step.at);
            Some(ParcelNews {
                number,
                carrier: field("cp_name"),
                expected_at: seconds(line.get("eta_time_stamps")),
                language: String::new(),
                steps,
            })
        })
        .collect();
    Ok(parcels)
}

impl AeOrder {
    /// The order in the answer to `aliexpress.trade.ds.order.get`, or why
    /// there is none.
    pub fn from_response(body: &Value) -> Result<Self, AeError> {
        let response = body
            .get("aliexpress_trade_ds_order_get_response")
            .or_else(|| body.get("aliexpress_ds_trade_order_get_response"))
            .unwrap_or(body);
        let code = response
            .get("rsp_code")
            .map(crate::model::text)
            .unwrap_or_default();
        if !code.is_empty() && code != "200" {
            let message = response
                .get("rsp_msg")
                .map(crate::model::text)
                .unwrap_or_default();
            return Err(AeError::new(code, message));
        }
        let result = response
            .get("result")
            .ok_or_else(|| AeError::new("response", "no order in the answer"))?;
        Ok(AeOrder::from_json(result))
    }
}

impl Client {
    pub fn new(
        http: reqwest::Client,
        api_url: &str,
        app_key: impl Into<String>,
        app_secret: impl Into<String>,
    ) -> Self {
        Self {
            http,
            api_url: api_url.trim_end_matches('/').to_owned(),
            app_key: app_key.into(),
            app_secret: app_secret.into(),
            session: None,
            renew: None,
            calls: None,
        }
    }

    /// The same client counting each call it makes on `calls`: AliExpress
    /// counts them against the app, whichever account they act for.
    pub fn counting(mut self, calls: Arc<AtomicU64>) -> Self {
        self.calls = Some(calls);
        self
    }

    /// The same client acting for the account `access_token` stands for.
    pub fn with_session(mut self, access_token: impl Into<String>) -> Self {
        self.session = Some(Arc::new(Mutex::new(access_token.into())));
        self
    }

    /// The same client asking `renew` for another token when AliExpress
    /// refuses the account's ([`ILLEGAL_ACCESS_TOKEN`]), and making the
    /// refused call again, once, with the one it gets.
    pub fn renewing_with(mut self, renew: Renew) -> Self {
        self.renew = Some(renew);
        self
    }

    pub fn app_key(&self) -> &str {
        &self.app_key
    }

    /// Exchanges the code AliExpress sent the merchant back with for the
    /// account's tokens.
    pub async fn create_token(&self, code: &str) -> Result<Tokens, AeError> {
        let body = self
            .call("/auth/token/create", vec![("code", code.to_owned())])
            .await?;
        Tokens::from_json(&body).ok_or_else(|| AeError::new("response", "no token in the answer"))
    }

    /// New tokens for the account, before the access token lapses.
    pub async fn refresh_token(&self, refresh_token: &str) -> Result<Tokens, AeError> {
        let body = self
            .call(
                "/auth/token/refresh",
                vec![("refresh_token", refresh_token.to_owned())],
            )
            .await?;
        Tokens::from_json(&body).ok_or_else(|| AeError::new("response", "no token in the answer"))
    }

    /// One product as a dropshipper buys it: shipped to the market's
    /// country, priced in its currency and worded in its language.
    pub async fn product(&self, product_id: &str, market: &Market) -> Result<AeProduct, AeError> {
        let body = self
            .call(
                "aliexpress.ds.product.get",
                vec![
                    ("product_id", product_id.to_owned()),
                    ("ship_to_country", market.ship_to_country.clone()),
                    ("target_currency", market.currency.clone()),
                    ("target_language", market.language.to_ascii_uppercase()),
                ],
            )
            .await?;
        AeProduct::from_response(product_id, &body)
    }

    /// A page of what AliExpress finds for a keyword, as the market's
    /// country buys it: twenty items at most. One call.
    pub async fn search(
        &self,
        query: &SearchQuery,
        market: &Market,
    ) -> Result<SearchPage, AeError> {
        let body = self
            .call("aliexpress.ds.text.search", query.params(market))
            .await?;
        SearchPage::from_response(&body)
    }

    /// What delivering `product` to the market's country costs and takes,
    /// and where from, asked for one combination
    /// ([`AeProduct::delivery_sku`]) with the service an order would ship
    /// with ([`choose_service`]); `None` for an item no longer sold, or with
    /// no combination to ask about. One call. Some sellers list an item at a
    /// few cents and charge its price as delivery: a cost without delivery
    /// would sell such an item at a loss ([`AeProduct::add_delivery`]).
    pub async fn delivery(
        &self,
        product: &AeProduct,
        market: &Market,
    ) -> Result<Option<Delivery>, AeError> {
        if !product.on_sale() {
            return Ok(None);
        }
        let Some(sku) = product.delivery_sku(&market.currency) else {
            return Ok(None);
        };
        let country = &market.ship_to_country;
        let options = self
            .freight(&product.id, &sku.id, 1, country, None, market)
            .await?;
        let Some(service) = choose_service(&options) else {
            let message = if options.is_empty() {
                format!("it delivers this item nowhere in {country}")
            } else {
                format!(
                    "no delivery to {country} can be followed: {}",
                    describe_options(&options, &market.currency)
                )
            };
            return Err(AeError::new(NOT_DELIVERED, message));
        };
        Ok(Some(Delivery {
            sku_id: sku.id.clone(),
            sku_cost_cents: sku.cost_cents.unwrap_or_default(),
            fee_cents: service.cents,
            days: service.delivery_days(),
            ships_from: service.ships_from.clone(),
        }))
    }

    /// AliExpress's places in `country`, `None` for a country without a list.
    pub async fn address_tree(&self, country: &str) -> Result<Option<AddressTree>, AeError> {
        let body = self
            .call_within(
                "aliexpress.ds.address.get",
                vec![("countryCode", country.to_owned())],
                Some(ADDRESS_TREE_TIMEOUT),
            )
            .await?;
        AddressTree::from_response(&body)
    }

    /// How AliExpress can deliver `quantity` of one combination to
    /// `country`. An item from a warehouse in that country needs `province`,
    /// but this call does not know every name the address form lists (`Gard`,
    /// in France), so one it refuses is left out.
    pub async fn freight(
        &self,
        product_id: &str,
        sku_id: &str,
        quantity: u32,
        country: &str,
        province: Option<&str>,
        market: &Market,
    ) -> Result<Vec<FreightOption>, AeError> {
        let answer = self
            .freight_to(product_id, sku_id, quantity, country, province, market)
            .await;
        match answer {
            Err(err) if province.is_some() && err.code.contains(INVALID_PROVINCE) => {
                tracing::info!(
                    country,
                    ?province,
                    "delivery asked again without the province"
                );
                self.freight_to(product_id, sku_id, quantity, country, None, market)
                    .await
            }
            answer => answer,
        }
    }

    async fn freight_to(
        &self,
        product_id: &str,
        sku_id: &str,
        quantity: u32,
        country: &str,
        province: Option<&str>,
        market: &Market,
    ) -> Result<Vec<FreightOption>, AeError> {
        let mut query = serde_json::json!({
            "productId": product_id,
            "selectedSkuId": sku_id,
            "quantity": quantity,
            "shipToCountry": country,
            "currency": market.currency,
            "language": market.language,
            "locale": format!("{}_{country}", market.language),
        });
        if let Some(province) = province {
            query["province"] = Value::from(province);
        }
        let answer = self
            .call(
                "aliexpress.ds.freight.query",
                vec![("queryDeliveryReq", query.to_string())],
            )
            .await;
        // "No way to deliver" reads the same whether AliExpress said so or its
        // answer could not be read, so the answer itself goes in the log.
        match answer {
            Ok(body) => {
                let options = freight_from_response(&body)?;
                if options.is_empty() {
                    tracing::warn!(product_id, sku_id, country, answer = %body, "no delivery offered");
                }
                Ok(options)
            }
            Err(err) if err.code.contains(NO_DELIVERY) || err.message.contains(NO_DELIVERY) => {
                tracing::warn!(product_id, sku_id, country, %err, "no delivery offered");
                Ok(Vec::new())
            }
            Err(err) => Err(err),
        }
    }

    /// Places an order for the account: the AliExpress order numbers, one
    /// per seller.
    pub async fn place_order(&self, order: &PlaceOrder) -> Result<Vec<String>, AeError> {
        let (request, extend) = order.params();
        let body = self
            .call(
                "aliexpress.ds.order.create",
                vec![
                    ("param_place_order_request4_open_api_d_t_o", request),
                    ("ds_extend_request", extend),
                ],
            )
            .await?;
        placed_orders_from_response(&body)
    }

    /// One order the account placed, as it now stands.
    pub async fn order(&self, ae_order_id: &str) -> Result<AeOrder, AeError> {
        let body = self
            .call(
                "aliexpress.trade.ds.order.get",
                vec![
                    ("order_id", ae_order_id.to_owned()),
                    (
                        "single_order_query",
                        serde_json::json!({ "order_id": ae_order_id }).to_string(),
                    ),
                ],
            )
            .await?;
        AeOrder::from_response(&body)
    }

    /// Where the parcels of an order the account placed are, step by step,
    /// worded in `language` ([`TRACKING_ENGLISH`], [`tracking_language`]).
    pub async fn order_parcels(
        &self,
        ae_order_id: &str,
        language: &str,
    ) -> Result<Vec<ParcelNews>, AeError> {
        let body = self.order_parcels_answer(ae_order_id, language).await?;
        parcels_from_response(&body)
    }

    /// What AliExpress answers [`Self::order_parcels`]' question with, as it
    /// gave it and not yet read ([`parcels_from_response`]): for the page
    /// that shows a merchant what it really says of an order's parcels.
    pub async fn order_parcels_answer(
        &self,
        ae_order_id: &str,
        language: &str,
    ) -> Result<Value, AeError> {
        self.call(
            "aliexpress.ds.order.tracking.get",
            vec![
                ("ae_order_id", ae_order_id.to_owned()),
                ("language", language.to_owned()),
            ],
        )
        .await
    }

    /// Signs and sends one call; the answer's body, or why there is none.
    async fn call(&self, method: &str, params: Vec<(&str, String)>) -> Result<Value, AeError> {
        self.call_within(method, params, None).await
    }

    /// [`Self::call`], with longer than the client's usual time to answer.
    /// A call AliExpress refuses for its access token alone
    /// ([`AeError::access_refused`]) is made again, once, with the token a
    /// renewal gives, when the client has where to ask for one
    /// ([`Self::renewing_with`]); the refusal stands when it has not, or
    /// when no other token is to be had.
    async fn call_within(
        &self,
        method: &str,
        params: Vec<(&str, String)>,
        timeout: Option<Duration>,
    ) -> Result<Value, AeError> {
        let session = self
            .session
            .as_ref()
            .map(|held| held.lock().unwrap_or_else(PoisonError::into_inner).clone());
        let refused = match self
            .send(method, &params, timeout, session.as_deref())
            .await
        {
            Err(err) if err.access_refused() => err,
            answer => return answer,
        };
        let (Some(renew), Some(held), Some(used)) = (&self.renew, &self.session, session) else {
            return Err(refused);
        };
        let Some(token) = renew(used.clone()).await.filter(|token| *token != used) else {
            return Err(refused);
        };
        *held.lock().unwrap_or_else(PoisonError::into_inner) = token.clone();
        self.send(method, &params, timeout, Some(&token)).await
    }

    /// Signs and sends one call acting for `session`'s account; the
    /// answer's body, or why there is none.
    async fn send(
        &self,
        method: &str,
        params: &[(&str, String)],
        timeout: Option<Duration>,
        session: Option<&str>,
    ) -> Result<Value, AeError> {
        if let Some(calls) = &self.calls {
            calls.fetch_add(1, Ordering::Relaxed);
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or_default();
        let mut all: BTreeMap<String, String> = params
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect();
        all.insert("app_key".into(), self.app_key.clone());
        all.insert("sign_method".into(), "sha256".into());
        all.insert("timestamp".into(), timestamp.to_string());
        all.insert("simplify".into(), "true".into());
        if let Some(session) = session {
            all.insert("session".into(), session.to_owned());
        }
        let (url, path) = if method.starts_with('/') {
            (format!("{}/rest{method}", self.api_url), Some(method))
        } else {
            all.insert("method".into(), method.to_owned());
            (format!("{}/sync", self.api_url), None)
        };
        let signature = sign(&self.app_secret, path, &all);
        all.insert("sign".into(), signature);
        let mut request = self.http.post(&url).query(&all);
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        let response = request
            .send()
            .await
            .map_err(|err| AeError::transient("network", with_causes(&err)))?;
        let status = response.status();
        if status.is_server_error() || status.as_u16() == 429 {
            return Err(AeError::transient(
                format!("http_{}", status.as_u16()),
                status.to_string(),
            ));
        }
        if !status.is_success() {
            return Err(AeError::new(
                format!("http_{}", status.as_u16()),
                status.to_string(),
            ));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|err| AeError::transient("response", with_causes(&err)))?;
        if let Some(error) = body.get("error_response") {
            let code = error
                .get("code")
                .map(crate::model::text)
                .unwrap_or_default();
            let sub = error
                .get("sub_code")
                .map(crate::model::text)
                .unwrap_or_default();
            let message = error
                .get("msg")
                .or_else(|| error.get("sub_msg"))
                .map(crate::model::text)
                .unwrap_or_default();
            // The token's refusal is the gateway's own word, whatever
            // detail comes with it.
            let code = if sub.is_empty() || code.eq_ignore_ascii_case(ILLEGAL_ACCESS_TOKEN) {
                code
            } else {
                sub
            };
            return Err(AeError::new(code, message));
        }
        // The calls addressed by path answer with a `code` of their own.
        if path.is_some()
            && let Some(code) = body.get("code").map(crate::model::text)
            && code != "0"
            && !code.is_empty()
        {
            let message = body
                .get("message")
                .or_else(|| body.get("msg"))
                .map(crate::model::text)
                .unwrap_or_default();
            return Err(AeError::new(code, message));
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parcels_of_an_order_are_read_leniently_and_a_refusal_is_an_error() {
        let node = |at: u64, name: &str, desc: &str| serde_json::json!({ "time_stamp": at.to_string(), "tracking_name": name, "tracking_detail_desc": desc });
        // As the reference shows it: the latest step first, times in
        // milliseconds, numbers as text.
        let body = serde_json::json!({
            "aliexpress_ds_order_tracking_get_response": { "result": {
                "ret": "true",
                "data": { "tracking_detail_line_list": [
                    {
                        "mail_no": "LP1",
                        "cp_name": "YunExpress",
                        "carrier_name": "AliExpress Selection Standard",
                        "eta_time_stamps": "1720514236934",
                        "detail_node_list": [
                            node(1_720_181_940_000, "Delivery update", "Package delivered"),
                            node(1_720_095_540_000, "", ""),
                            node(1_720_095_540_000, "Out for delivery", ""),
                            node(1_720_095_540_000, "Arrived", "Arrived at the delivery depot"),
                        ],
                    },
                    { "mail_no": "", "detail_node_list": [node(1_720_181_940_000, "Lost", "")] },
                    { "mail_no": "LP2" },
                ] },
            } },
        });
        let parcels = parcels_from_response(&body).unwrap();
        let step = |at: u64, name: &str, description: &str| ParcelStep {
            at,
            name: name.into(),
            description: description.into(),
            ..ParcelStep::default()
        };
        assert_eq!(
            parcels,
            vec![
                ParcelNews {
                    number: "LP1".into(),
                    carrier: "YunExpress".into(),
                    expected_at: 1_720_514_236,
                    language: String::new(),
                    steps: vec![
                        step(1_720_095_540, "Arrived", "Arrived at the delivery depot"),
                        step(1_720_095_540, "Out for delivery", ""),
                        step(1_720_181_940, "Delivery update", "Package delivered"),
                    ],
                },
                ParcelNews {
                    number: "LP2".into(),
                    ..ParcelNews::default()
                },
            ]
        );
        // Oldest first already, bare of its wrapper, times in seconds.
        let plain = serde_json::json!({ "result": { "ret": true, "data": {
            "tracking_detail_line_list": { "tracking_detail_line": [{
                "mail_no": "LP1",
                "detail_node_list": { "detail_node": [
                    { "time_stamp": 1_720_095_540, "tracking_name": "Arrived" },
                    { "time_stamp": 1_720_181_940, "tracking_name": "Delivered" },
                ] },
            }] },
        } } });
        let names: Vec<String> = parcels_from_response(&plain).unwrap()[0]
            .steps
            .iter()
            .map(|step| step.name.clone())
            .collect();
        assert_eq!(names, ["Arrived", "Delivered"]);
        // Nothing yet is no parcel, not an error.
        let empty = serde_json::json!({ "result": { "ret": "true" } });
        assert_eq!(parcels_from_response(&empty).unwrap(), Vec::new());
        let refused = serde_json::json!({
            "result": { "ret": "false", "code": "TRACKING DATA NOT FOUND", "msg": "TRACKING DATA NOT FOUND" },
        });
        let err = parcels_from_response(&refused).unwrap_err();
        assert_eq!(err.code, "TRACKING DATA NOT FOUND");
        assert!(nothing_told_yet(&err));
        assert!(!nothing_told_yet(&AeError::new(
            "UnsupportedParamMapping",
            ""
        )));
    }

    #[test]
    fn a_refused_token_is_told_from_any_other_refusal() {
        let refused = AeError::new(
            "IllegalAccessToken",
            "The specified access token is invalid or expired",
        );
        assert!(refused.access_refused());
        assert!(refused.said_no());
        assert!(!refused.may_have_placed());
        let other = AeError::new("IllegalRefreshToken", "refresh token invalid");
        assert!(!other.access_refused());
        assert!(other.said_no());
        // What may go differently next time is no word of AliExpress's.
        assert!(!AeError::transient("network", "connection refused").said_no());
        assert!(!AeError::new("ApiCallLimit", "frequency").said_no());
        assert!(!AeError::new("http_403", "403 Forbidden").said_no());
        assert!(!AeError::new("response", "no token in the answer").said_no());
    }

    #[test]
    fn a_language_is_asked_for_as_the_locale_of_its_site() {
        assert_eq!(tracking_language("fr"), Some("fr_FR"));
        assert_eq!(tracking_language(" DE "), Some("de_DE"));
        // English is what every journey is read in; Latin has no site.
        assert_eq!(tracking_language("en"), None);
        assert_eq!(tracking_language("la"), None);
    }
}
