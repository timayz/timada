//! What AliExpress answers, read leniently: numbers come as strings or
//! numbers, a list comes bare or wrapped in an object of one key
//! (`{"ae_item_sku_info_d_t_o": [...]}`), and a field may be missing or
//! `null`. Anything unreadable is left out rather than failing the product.

use serde_json::Value;
use timada_catalog::DeliveryDays;

/// Where and how the shop buys: the country goods ship to, the currency it
/// is charged in and the language products are worded in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Market {
    /// ISO 3166 alpha-2 (`FR`).
    pub ship_to_country: String,
    /// ISO 4217 (`EUR`).
    pub currency: String,
    /// ISO 639-1 (`fr`).
    pub language: String,
}

/// How long an access token is taken to last when AliExpress's answer
/// says neither when it lapses nor how long it has: a day. One that lasts
/// longer is renewed early at no cost; one AliExpress ends sooner is
/// renewed when it refuses it.
pub const UNKNOWN_LIFETIME_SECS: u64 = 24 * 60 * 60;

/// The tokens an account gave the app.
#[derive(Clone, PartialEq, Eq)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    /// Seconds from now; 0 when the answer does not say.
    pub expires_in: u64,
    pub refresh_expires_in: u64,
    /// When the access token lapses by AliExpress's own clock (unix
    /// seconds, from `expire_time`); 0 when the answer does not say.
    pub expire_time: u64,
    /// When the refresh token lapses by AliExpress's own clock (unix
    /// seconds, from `refresh_token_valid_time`); 0 when the answer does
    /// not say.
    pub refresh_token_valid_time: u64,
    /// The account's name, as AliExpress shows it.
    pub account: String,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("expires_in", &self.expires_in)
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl Tokens {
    pub(crate) fn from_json(body: &Value) -> Option<Self> {
        let access_token = text(body.get("access_token")?);
        if access_token.is_empty() {
            return None;
        }
        Some(Self {
            access_token,
            refresh_token: body.get("refresh_token").map(text).unwrap_or_default(),
            expires_in: body.get("expires_in").and_then(number).unwrap_or(0),
            refresh_expires_in: body.get("refresh_expires_in").and_then(number).unwrap_or(0),
            expire_time: body.get("expire_time").and_then(number).map_or(0, seconds),
            refresh_token_valid_time: body
                .get("refresh_token_valid_time")
                .and_then(number)
                .map_or(0, seconds),
            account: ["account", "user_nick", "seller_id", "user_id"]
                .iter()
                .filter_map(|key| body.get(*key).map(text))
                .find(|value| !value.is_empty())
                .unwrap_or_default(),
        })
    }
}

impl Tokens {
    /// When the access token lapses (unix seconds), for an answer read at
    /// `now`: the date AliExpress gives, when it gives one still to come,
    /// since that is the clock it refuses a token by; else `now` and how
    /// long it says the token has. An answer that says neither is never
    /// taken as a token lapsing now: it gets [`UNKNOWN_LIFETIME_SECS`].
    pub fn expires_at(&self, now: u64) -> u64 {
        if self.expire_time > now {
            self.expire_time
        } else if self.expires_in > 0 {
            now + self.expires_in
        } else {
            now + UNKNOWN_LIFETIME_SECS
        }
    }

    /// When the refresh token lapses (unix seconds), read the same way; 0
    /// when the answer does not say, which is kept as never.
    pub fn refresh_expires_at(&self, now: u64) -> u64 {
        if self.refresh_token_valid_time > now {
            self.refresh_token_valid_time
        } else if self.refresh_expires_in > 0 {
            now + self.refresh_expires_in
        } else {
            0
        }
    }
}

/// A time AliExpress gives in unix milliseconds, in seconds; one given in
/// seconds is kept.
pub(crate) fn seconds(at: u64) -> u64 {
    if at >= 100_000_000_000 { at / 1000 } else { at }
}

/// One product as AliExpress sells it to a dropshipper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AeProduct {
    pub id: String,
    pub subject: String,
    /// HTML.
    pub detail: String,
    /// The currency the seller lists it in (often CNY). Its prices are
    /// quoted in the market's currency instead: see [`AeSku::currency`].
    pub currency: String,
    /// `onSelling` while it is sold.
    pub status: String,
    pub images: Vec<String>,
    pub skus: Vec<AeSku>,
    /// Its facts, in AliExpress's order.
    pub properties: Vec<(String, String)>,
    /// How long the service an order would ship with takes to the market's
    /// country, once its delivery was added ([`AeProduct::add_delivery`]);
    /// `None` before, or when AliExpress gives no days.
    pub delivery_days: Option<DeliveryDays>,
    /// The country that service ships it from (ISO 3166 alpha-2), once its
    /// delivery was added and when AliExpress says: what decides whether
    /// the goods cross a border on their way.
    pub ships_from: Option<String>,
}

/// What delivering an item to the market's country costs and takes, as
/// asked for one of its combinations ([`AeProduct::delivery_sku`]). What a
/// routine read reuses while that combination's own cost stands (the sweep
/// then spends one call on the item, not two), kept on the node that read it
/// ([`crate::delivery_read`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    /// The combination it was asked for.
    pub sku_id: String,
    /// What that combination cost on its own when asked, in minor units.
    pub sku_cost_cents: u64,
    /// What delivery costs on top, in minor units; 0 when free.
    pub fee_cents: u64,
    /// How long it takes, when AliExpress says.
    pub days: Option<DeliveryDays>,
    /// The country it ships from (ISO 3166 alpha-2), when AliExpress says:
    /// what decides whether the goods are imports where they go.
    pub ships_from: Option<String>,
}

/// What AliExpress adds to an order for each kind of goods it ships into the
/// EU from outside, on top of their price and delivery: the flat customs
/// duty of a parcel worth 150 EUR or less, with the destination's VAT on it,
/// and the processing fee, whatever the parcel is worth (#557). Each is
/// counted once per kind of goods in a parcel: a product is priced as one
/// kind, with what bringing one of it in costs. Amounts are in the minor
/// units of the market's currency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportCharge {
    /// The duty, VAT included.
    pub duty_cents: u64,
    pub fee_cents: u64,
    /// The most a kind of goods may be worth, VAT aside, for the flat duty:
    /// beyond it, the goods pay their own duties, which no price here knows.
    pub low_value_cents: u64,
    /// The destination's VAT, in basis points, which the goods' price
    /// includes.
    pub vat_bps: u32,
}

impl ImportCharge {
    /// What bringing in one combination priced `cost_cents` costs (its own
    /// price, VAT included, delivery aside).
    pub fn on(&self, cost_cents: u64) -> u64 {
        // Worth, VAT aside, no more than the line: cost / (1 + VAT) <= line.
        let low_value = u128::from(cost_cents) * 10_000
            <= u128::from(self.low_value_cents) * (10_000 + u128::from(self.vat_bps));
        let duty = if low_value { self.duty_cents } else { 0 };
        duty.saturating_add(self.fee_cents)
    }
}

/// One combination AliExpress sells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AeSku {
    pub id: String,
    /// What it costs the shop, in minor units; `None` when unpriced.
    pub cost_cents: Option<u64>,
    /// The currency `cost_cents` is quoted in, when AliExpress names it:
    /// the market's, whatever the seller lists the product in.
    pub currency: Option<String>,
    pub available: u32,
    /// The values it takes, in AliExpress's order.
    pub properties: Vec<AeSkuProperty>,
    /// How an order names it (`14:193#Red;5:100014064`), when given.
    pub attr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AeSkuProperty {
    pub name: String,
    pub value: String,
    pub image: Option<String>,
}

impl AeProduct {
    /// Whether AliExpress still sells it.
    pub fn on_sale(&self) -> bool {
        self.status.is_empty() || self.status.eq_ignore_ascii_case("onSelling")
    }

    /// The combination with that id.
    pub fn sku(&self, sku_id: &str) -> Option<&AeSku> {
        self.skus.iter().find(|sku| sku.id == sku_id)
    }

    /// The combination whose delivery stands for every other's: the first
    /// priced in `currency` and in stock, else the first priced in it.
    pub fn delivery_sku(&self, currency: &str) -> Option<&AeSku> {
        let priced = || {
            self.skus
                .iter()
                .filter(|sku| sku.cost_cents.is_some() && sku.quoted_in(currency))
        };
        priced()
            .find(|sku| sku.available > 0)
            .or_else(|| priced().next())
    }

    /// Adds the delivery's fee to the cost of every combination priced in
    /// `currency` (what the shop pays to have one delivered), with what
    /// bringing it in costs when the goods are imports where they go
    /// (`import`, worked out from the combination's own price), and takes
    /// the days it says.
    pub fn add_delivery(
        &mut self,
        delivery: &Delivery,
        currency: &str,
        import: Option<&ImportCharge>,
    ) {
        for sku in &mut self.skus {
            if sku.quoted_in(currency)
                && let Some(cost) = &mut sku.cost_cents
            {
                let charge = import.map_or(0, |import| import.on(*cost));
                *cost = cost
                    .saturating_add(delivery.fee_cents)
                    .saturating_add(charge);
            }
        }
        self.delivery_days = delivery.days;
        self.ships_from = delivery.ships_from.clone();
    }

    pub(crate) fn from_json(product_id: &str, result: &Value) -> Option<Self> {
        let base = result.get("ae_item_base_info_dto")?;
        let images = result
            .get("ae_multimedia_info_dto")
            .and_then(|media| media.get("image_urls"))
            .map(text)
            .unwrap_or_default()
            .split(';')
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned)
            .collect();
        let skus = list(result.get("ae_item_sku_info_dtos"))
            .iter()
            .filter_map(AeSku::from_json)
            .collect();
        let properties = list(result.get("ae_item_properties"))
            .iter()
            .filter_map(|property| {
                let name = text(property.get("attr_name")?);
                let value = text(property.get("attr_value")?);
                (!name.is_empty() && !value.is_empty()).then_some((name, value))
            })
            .collect();
        Some(Self {
            id: base
                .get("product_id")
                .map(text)
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| product_id.to_owned()),
            subject: base.get("subject").map(text).unwrap_or_default(),
            detail: base
                .get("detail")
                .or_else(|| base.get("mobile_detail"))
                .map(text)
                .unwrap_or_default(),
            currency: base.get("currency_code").map(text).unwrap_or_default(),
            status: base
                .get("product_status_type")
                .map(text)
                .unwrap_or_default(),
            images,
            skus,
            properties,
            delivery_days: None,
            ships_from: None,
        })
    }
}

impl AeSku {
    /// Whether its cost is in `currency`; one AliExpress does not name the
    /// currency of is taken to be.
    fn quoted_in(&self, currency: &str) -> bool {
        self.currency
            .as_deref()
            .is_none_or(|own| own.eq_ignore_ascii_case(currency))
    }

    fn from_json(sku: &Value) -> Option<Self> {
        let id = ["sku_id", "id"]
            .iter()
            .filter_map(|key| sku.get(*key).map(text))
            .find(|id| !id.is_empty())?;
        let cost_cents = ["offer_sale_price", "sku_price"]
            .iter()
            .filter_map(|key| sku.get(*key).and_then(cents))
            .find(|cents| *cents > 0);
        let currency = sku
            .get("currency_code")
            .map(text)
            .filter(|currency| !currency.is_empty());
        let in_stock = sku
            .get("sku_stock")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let available = [
            "sku_available_stock",
            "s_k_u_available_stock",
            "ipm_sku_stock",
        ]
        .iter()
        .filter_map(|key| sku.get(*key).and_then(number))
        .next()
        .unwrap_or(0);
        let available = if in_stock {
            u32::try_from(available).unwrap_or(u32::MAX)
        } else {
            0
        };
        let wrapped = sku
            .get("ae_sku_property_dtos")
            .or_else(|| sku.get("aeop_s_k_u_propertys"));
        let properties = list(wrapped)
            .iter()
            .filter_map(|property| {
                let name = text(property.get("sku_property_name")?);
                let value = property
                    .get("property_value_definition_name")
                    .map(text)
                    .filter(|value| !value.is_empty())
                    .or_else(|| property.get("sku_property_value").map(text))?;
                let image = property
                    .get("sku_image")
                    .map(text)
                    .filter(|url| !url.is_empty());
                (!name.is_empty() && !value.is_empty()).then_some(AeSkuProperty {
                    name,
                    value,
                    image,
                })
            })
            .collect();
        let attr = sku
            .get("sku_attr")
            .map(text)
            .filter(|attr| !attr.is_empty());
        Some(Self {
            id,
            cost_cents,
            currency,
            available,
            properties,
            attr,
        })
    }
}

/// One way AliExpress delivers an item to a country.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreightOption {
    /// What an order names it by (`CAINIAO_STANDARD`).
    pub service_name: String,
    /// What delivery costs, in minor units; 0 when free.
    pub cents: u64,
    /// Whether the parcel can be followed.
    pub tracking: bool,
    /// How many days it takes at the soonest and at the latest, when
    /// AliExpress says (`min_delivery_days`, `max_delivery_days`).
    pub min_days: Option<u16>,
    pub max_days: Option<u16>,
    /// The country it ships from (`ship_from_country`, `CN`), when
    /// AliExpress says.
    pub ships_from: Option<String>,
}

impl FreightOption {
    /// The days it takes as a shop announces them; `None` when AliExpress
    /// gives none, or days a shop could not announce. One bound alone
    /// stands for both.
    pub fn delivery_days(&self) -> Option<DeliveryDays> {
        let (min, max) = match (self.min_days, self.max_days) {
            (Some(min), Some(max)) => (min, max),
            (Some(days), None) | (None, Some(days)) => (days, days),
            (None, None) => return None,
        };
        DeliveryDays::new(min, max).ok()
    }
}

impl FreightOption {
    pub(crate) fn list_from_json(result: &Value) -> Vec<Self> {
        let is_true = |option: &Value, name: &str| {
            option
                .get(name)
                .map(text)
                .is_some_and(|flag| flag.eq_ignore_ascii_case("true"))
        };
        list(result.get("delivery_options"))
            .iter()
            .filter_map(|option| {
                let service_name = option.get("code").map(text)?;
                if service_name.is_empty() {
                    return None;
                }
                // Documented as cents; an amount with a decimal point is read
                // as one, as the documentation gives no sample.
                let cents = if is_true(option, "free_shipping") {
                    0
                } else {
                    option
                        .get("shipping_fee_cent")
                        .and_then(|fee| {
                            if text(fee).contains('.') {
                                cents(fee)
                            } else {
                                number(fee)
                            }
                        })
                        .unwrap_or(0)
                };
                let tracking = is_true(option, "tracking");
                let days = |name: &str| {
                    option
                        .get(name)
                        .and_then(number)
                        .filter(|days| *days > 0)
                        .and_then(|days| u16::try_from(days).ok())
                };
                Some(Self {
                    service_name,
                    cents,
                    tracking,
                    min_days: days("min_delivery_days"),
                    max_days: days("max_delivery_days"),
                    ships_from: option
                        .get("ship_from_country")
                        .map(text)
                        .map(|country| country.trim().to_ascii_uppercase())
                        .filter(|country| !country.is_empty()),
                })
            })
            .collect()
    }
}

/// One order placed on AliExpress, as it now stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AeOrder {
    /// `PLACE_ORDER_SUCCESS` (awaiting payment), `WAIT_SELLER_SEND_GOODS`,
    /// `WAIT_BUYER_ACCEPT_GOODS`, `FINISH`…; kept as AliExpress says it.
    pub status: String,
    /// `NO_LOGISTICS`, `WAIT_SELLER_SEND_GOODS`, `SELLER_SEND_GOODS`…
    pub logistics_status: String,
    /// The parcel numbers, once shipped.
    pub tracking: Vec<String>,
    /// What AliExpress asks for it, when it says.
    pub bill: Option<AeBill>,
    /// What it holds, when AliExpress says: empty otherwise.
    pub items: Vec<AeOrderItem>,
}

/// One combination an AliExpress order holds, as
/// `aliexpress.trade.ds.order.get` lists it (`child_order_list`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AeOrderItem {
    pub ae_product_id: String,
    /// Empty when AliExpress does not say which combination.
    pub sku_id: String,
    pub quantity: u32,
}

/// What AliExpress asks the account for one order: all of it, and what of
/// that is delivery and what is tax and duty, where it says so in the
/// currency of the whole (#868).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AeBill {
    /// ISO 4217, uppercase, as AliExpress names it.
    pub currency: String,
    pub total_cents: u64,
    pub shipping_cents: Option<u64>,
    /// The tax and the duty AliExpress collects with the order.
    pub tax_cents: Option<u64>,
}

impl AeBill {
    /// The bill in an order as `aliexpress.trade.ds.order.get` answers it:
    /// the whole is `user_order_amount` (what the account pays), else
    /// `order_amount`; the parts are summed over `child_order_list`
    /// (`actual_shipping_fee`, `actual_tax_fee`). A part some line gives in
    /// another currency than the whole is left out rather than added to it.
    fn from_json(result: &Value) -> Option<Self> {
        let (total_cents, currency) = result
            .get("user_order_amount")
            .and_then(money)
            .or_else(|| result.get("order_amount").and_then(money))?;
        let lines = list(result.get("child_order_list"));
        let part = |name: &str| {
            let mut sum = None;
            for line in &lines {
                let Some(given) = line.get(name) else {
                    continue;
                };
                let (cents, of) = money(given)?;
                if of != currency {
                    return None;
                }
                sum = Some(sum.unwrap_or(0u64).saturating_add(cents));
            }
            sum
        };
        Some(Self {
            shipping_cents: part("actual_shipping_fee"),
            tax_cents: part("actual_tax_fee"),
            total_cents,
            currency,
        })
    }
}

/// An amount as AliExpress's orders give one (`{ amount, currency_code }`):
/// minor units and the currency, uppercase.
fn money(value: &Value) -> Option<(u64, String)> {
    let currency = value.get("currency_code").map(text)?.to_ascii_uppercase();
    if currency.is_empty() {
        return None;
    }
    Some((cents(value.get("amount")?)?, currency))
}

impl AeOrder {
    pub(crate) fn from_json(result: &Value) -> Self {
        let mut tracking: Vec<String> = list(result.get("logistics_info_list"))
            .iter()
            .chain(
                result
                    .get("logistics_info_list")
                    .filter(|value| value.get("logistics_no").is_some()),
            )
            .filter_map(|info| info.get("logistics_no").map(text))
            .filter(|number| !number.is_empty())
            .collect();
        let mut seen = Vec::new();
        tracking.retain(|number| {
            let first = !seen.contains(number);
            seen.push(number.clone());
            first
        });
        Self {
            status: result.get("order_status").map(text).unwrap_or_default(),
            logistics_status: result.get("logistics_status").map(text).unwrap_or_default(),
            tracking,
            bill: AeBill::from_json(result),
            items: list(result.get("child_order_list"))
                .iter()
                .filter_map(|line| {
                    let ae_product_id = line.get("product_id").map(text).unwrap_or_default();
                    (!ae_product_id.is_empty()).then(|| AeOrderItem {
                        ae_product_id,
                        sku_id: line.get("sku_id").map(text).unwrap_or_default(),
                        quantity: line
                            .get("product_count")
                            .and_then(number)
                            .map_or(1, |count| count.min(u64::from(u32::MAX)) as u32),
                    })
                })
                .collect(),
        }
    }
}

/// A field as text: a string as is, a number written out, anything else
/// empty.
pub(crate) fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

/// A whole number, given as a number or a string.
fn number(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_f64().map(|f| f.max(0.0) as u64)),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// An amount (`"12.34"`, `12.34`) in minor units.
pub(crate) fn cents(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_f64().map(|f| (f.max(0.0) * 100.0).round() as u64),
        Value::String(text) => parse_amount(text),
        _ => None,
    }
}

/// `"12.34"` → 1234; `"12"` → 1200; `"12.345"` → 1235 (rounded).
pub fn parse_amount(text: &str) -> Option<u64> {
    let text = text.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut digits: Vec<u64> = fraction.bytes().map(|b| u64::from(b - b'0')).collect();
    digits.resize(3, 0);
    let mut cents = digits[0] * 10 + digits[1];
    if digits[2] >= 5 {
        cents += 1;
    }
    whole.checked_mul(100)?.checked_add(cents)
}

/// A list, bare or wrapped in an object of one key; a list of one may come
/// as that one item, wrapped or not.
pub(crate) fn list(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Object(object)) => {
            if let Some(items) = object.values().find_map(|inner| inner.as_array()) {
                return items.clone();
            }
            match object.values().next() {
                Some(inner @ Value::Object(_)) if object.len() == 1 => vec![inner.clone()],
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tokens_expiry_is_aliexpresss_own_date_and_never_now_for_want_of_one() {
        let now = 1_795_000_000;
        let tokens = |body: serde_json::Value| Tokens::from_json(&body).unwrap();
        // As AliExpress answers: how long, and the dates in milliseconds.
        let dated = tokens(serde_json::json!({
            "access_token": "a",
            "refresh_token": "r",
            "expires_in": "86400",
            "refresh_expires_in": 172_800,
            "expire_time": 1_795_090_000_123u64,
            "refresh_token_valid_time": "1795180000456",
        }));
        assert_eq!(dated.expires_at(now), 1_795_090_000);
        assert_eq!(dated.refresh_expires_at(now), 1_795_180_000);
        // No date, or one already past: counted from now.
        let counted = tokens(serde_json::json!({
            "access_token": "a",
            "expires_in": 3_600,
            "refresh_expires_in": 7_200,
            "expire_time": 1_700_000_000_000u64,
        }));
        assert_eq!(counted.expires_at(now), now + 3_600);
        assert_eq!(counted.refresh_expires_at(now), now + 7_200);
        // Neither: a day for the access, never for the refresh token.
        let bare = tokens(serde_json::json!({ "access_token": "a" }));
        assert_eq!(bare.expires_at(now), now + UNKNOWN_LIFETIME_SECS);
        assert_eq!(bare.refresh_expires_at(now), 0);
    }

    #[test]
    fn amounts_read_as_minor_units() {
        assert_eq!(parse_amount("12.34"), Some(1234));
        assert_eq!(parse_amount("12"), Some(1200));
        assert_eq!(parse_amount("12.3"), Some(1230));
        assert_eq!(parse_amount("12.345"), Some(1235));
        assert_eq!(parse_amount("0.99"), Some(99));
        assert_eq!(parse_amount("abc"), None);
        assert_eq!(parse_amount(""), None);
    }

    fn sku(id: &str, cost_cents: Option<u64>, currency: Option<&str>, available: u32) -> AeSku {
        AeSku {
            id: id.to_owned(),
            cost_cents,
            currency: currency.map(str::to_owned),
            available,
            properties: Vec::new(),
            attr: None,
        }
    }

    fn product(skus: Vec<AeSku>) -> AeProduct {
        AeProduct {
            id: "1".to_owned(),
            subject: String::new(),
            detail: String::new(),
            currency: "CNY".to_owned(),
            status: "onSelling".to_owned(),
            images: Vec::new(),
            skus,
            properties: Vec::new(),
            delivery_days: None,
            ships_from: None,
        }
    }

    #[test]
    fn delivery_is_asked_for_a_priced_combination_in_stock() {
        let mixed = product(vec![
            sku("unpriced", None, Some("EUR"), 5),
            sku("in-usd", Some(100), Some("USD"), 5),
            sku("sold-out", Some(14), Some("EUR"), 0),
            sku("in-stock", Some(14), None, 3),
        ]);
        assert_eq!(mixed.delivery_sku("EUR").unwrap().id, "in-stock");
        let sold_out = product(vec![sku("sold-out", Some(14), Some("EUR"), 0)]);
        assert_eq!(sold_out.delivery_sku("EUR").unwrap().id, "sold-out");
        assert!(
            product(vec![sku("unpriced", None, None, 5)])
                .delivery_sku("EUR")
                .is_none()
        );
    }

    #[test]
    fn delivery_adds_to_every_cost_in_the_currency() {
        let mut product = product(vec![
            sku("a", Some(14), Some("EUR"), 3),
            sku("b", Some(20), Some("eur"), 0),
            sku("c", None, Some("EUR"), 3),
            sku("d", Some(100), Some("USD"), 3),
        ]);
        product.add_delivery(
            &Delivery {
                sku_id: "1".into(),
                sku_cost_cents: 0,
                fee_cents: 2_805,
                days: None,
                ships_from: None,
            },
            "EUR",
            None,
        );
        let costs: Vec<_> = product.skus.iter().map(|sku| sku.cost_cents).collect();
        assert_eq!(costs, [Some(2_819), Some(2_825), None, Some(100)]);
    }

    /// France: 3 EUR of duty and its 20 % VAT, 2 EUR of fee, the duty for
    /// goods worth up to 150 EUR before VAT.
    const FRANCE: ImportCharge = ImportCharge {
        duty_cents: 360,
        fee_cents: 200,
        low_value_cents: 15_000,
        vat_bps: 2_000,
    };

    #[test]
    fn the_duty_goes_up_to_the_low_value_line_and_the_fee_beyond() {
        assert_eq!(FRANCE.on(379), 560);
        // 180.00 VAT included is 150.00 before it: still low value.
        assert_eq!(FRANCE.on(18_000), 560);
        assert_eq!(FRANCE.on(18_001), 200);
        assert_eq!(ImportCharge::default().on(379), 0);
    }

    #[test]
    fn what_bringing_it_in_costs_goes_on_its_own_price_before_delivery() {
        let mut product = product(vec![
            sku("cheap", Some(379), Some("EUR"), 3),
            sku("dear", Some(20_000), Some("EUR"), 3),
            sku("in-usd", Some(379), Some("USD"), 3),
        ]);
        product.add_delivery(
            &Delivery {
                sku_id: "cheap".into(),
                sku_cost_cents: 379,
                // Delivery would take the dear one over the line, were it
                // counted: it is not.
                fee_cents: 1_097,
                days: None,
                ships_from: Some("CN".into()),
            },
            "EUR",
            Some(&FRANCE),
        );
        let costs: Vec<_> = product.skus.iter().map(|sku| sku.cost_cents).collect();
        assert_eq!(
            costs,
            [
                Some(379 + 1_097 + 560),
                Some(20_000 + 1_097 + 200),
                Some(379)
            ]
        );
    }
}
