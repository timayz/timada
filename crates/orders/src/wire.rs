//! What the dashboard answers a storefront over HTTP about one cart or one
//! order (`/store/carts/*`, `/store/orders/{order_id}`), as both ends encode
//! it. A storefront reads no cart or order stream itself: its key lets it
//! read the catalog and how the shop sells, and the dashboard answers for
//! the one cart or order whose id it names, in the key's tenant.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use timada_catalog::DeliveryDays;

use crate::{
    CartState, OrderError, OrderState, OrderStatus, ParcelState, ParcelStatus, ParcelStep,
    PaymentAnswer, Quote, ShippingMethod,
};

/// `GET /store/carts/{cart_id}`: the cart, priced from the catalog as it
/// stands, and the ways the shop ships.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartAnswer {
    pub cart: CartState,
    pub quote: Quote,
    pub shipping_methods: Vec<ShippingMethod>,
    /// The country the quote is priced for, when the shop prices it apart:
    /// the one the storefront asked for. `None` is the shop's own prices.
    #[serde(default)]
    pub priced_for: Option<String>,
    /// The countries the shop prices apart: a cart priced for one is
    /// delivered there, and one at the shop's prices anywhere else.
    #[serde(default)]
    pub markets: Vec<String>,
    /// How the company the shop sells as stands with VAT, and which of the
    /// cart's goods leave from outside the EU: what the VAT a checkout
    /// says the total includes is estimated with. `None` while the shop
    /// sells as no company (and from a dashboard older than the field): a
    /// storefront then takes the seller to charge VAT at home.
    #[serde(default)]
    pub tax: Option<CartTax>,
}

/// What an estimate of the VAT in a cart's total needs beyond its lines
/// ([`CartAnswer::tax`]): the seller's standing, as its invoices will read
/// it, and where the goods leave from. For the storefront's own sums:
/// nothing here is for a shopper to read, least of all where goods come
/// from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartTax {
    /// Has a VAT number; without one, the exemption for small businesses.
    pub vat_registered: bool,
    /// Registered for the EU One-Stop Shop.
    pub oss_registered: bool,
    /// Registered for the United Kingdom's VAT.
    pub uk_vat_registered: bool,
    /// Registered with the EU's Import One-Stop Shop: the goods below are
    /// taxed apart from the rest of a sale.
    pub ioss_registered: bool,
    /// The products of the cart whose goods reach a buyer in the EU from
    /// outside it, by id. Only told of a seller registered with the Import
    /// One-Stop Shop, for whom it changes the VAT.
    #[serde(default)]
    pub outside: Vec<String>,
    /// The same list for each country (two capital letters) a supplier's
    /// read says otherwise of: a product shipped from inside the EU to one
    /// country and from outside it to another. A country not named goes by
    /// `outside`.
    #[serde(default)]
    pub outside_in: BTreeMap<String, Vec<String>>,
}

impl CartTax {
    /// Whether the goods of `product_id` reach a buyer in `country` (two
    /// capital letters) from outside the EU.
    pub fn sent_from_outside(&self, product_id: &str, country: &str) -> bool {
        self.outside_in
            .get(country)
            .unwrap_or(&self.outside)
            .iter()
            .any(|id| id == product_id)
    }
}

/// One parcel of `GET /store/orders/{order_id}/parcels`, as a shopper may
/// read it: how far it is and its steps, without who carries it, as a
/// carrier's name can tell where the goods come from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParcelAnswer {
    pub number: String,
    pub status: ParcelStatus,
    /// When it should arrive, in unix seconds, when the carrier said.
    pub expected_at: Option<u64>,
    /// The language (`fr`) of the steps' `local_wording`; empty when they
    /// have none.
    pub language: String,
    /// In the order they happened, oldest first.
    pub steps: Vec<StepAnswer>,
    /// Unix seconds of the last read that found something new.
    pub updated_at: u64,
}

/// One step of a parcel's journey.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepAnswer {
    /// When, in unix seconds; `0` when the carrier gave no time.
    pub at: u64,
    /// What the step says of how far the parcel is.
    pub status: ParcelStatus,
    /// What happened, in the carrier's English.
    pub wording: String,
    /// The same in the parcel's `language`, or empty.
    pub local_wording: String,
}

impl ParcelAnswer {
    /// What `step` says to someone reading `language` (`fr`), in the
    /// carrier's words: `None` when it has none in that language, and the
    /// step's status is all there is to tell.
    pub fn wording_in<'a>(&self, step: &'a StepAnswer, language: &str) -> Option<&'a str> {
        let wording = if language == self.language && !step.local_wording.is_empty() {
            &step.local_wording
        } else if language == "en" {
            &step.wording
        } else {
            return None;
        };
        (!wording.is_empty()).then_some(wording.as_str())
    }

    /// How far along its journey the parcel got, of
    /// [`ParcelStatus::STAGES`]: the furthest any of its steps says, so one
    /// in trouble still shows where it had come to.
    pub fn stage(&self) -> u8 {
        self.steps
            .iter()
            .map(|step| step.status.stage())
            .chain([self.status.stage()])
            .max()
            .unwrap_or_default()
    }
}

/// `GET /store/orders/{order_id}/tracking`: what the page a mailed link
/// opens shows of an order, to whoever holds the link: where its parcels
/// are and when they were promised, and nothing of who ordered or what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackingAnswer {
    pub reference: String,
    pub status: OrderStatus,
    /// Unix seconds the order was placed at: what `delivery` counts from.
    pub placed_at: u64,
    /// The days the shop said the delivery takes, when it said.
    pub delivery: Option<DeliveryDays>,
    /// The parcel number(s) and the carrier's page the merchant gave.
    pub tracking: Option<String>,
    pub tracking_url: Option<String>,
    /// Empty until the first news of one.
    pub parcels: Vec<ParcelAnswer>,
}

const DAY_SECS: u64 = 24 * 60 * 60;

impl TrackingAnswer {
    pub fn of(order: &OrderState, parcels: Vec<ParcelAnswer>) -> Self {
        Self {
            reference: order.reference.clone(),
            status: order.status,
            placed_at: order.placed_at,
            delivery: order.delivery_window(),
            tracking: order.tracking.clone(),
            tracking_url: order.tracking_url.clone(),
            parcels,
        }
    }

    /// The first and the last day (unix seconds within each) the shop
    /// promised the order for, when it said how long delivery takes.
    pub fn expected_between(&self) -> Option<(u64, u64)> {
        let days = self.delivery?;
        Some((
            self.placed_at + u64::from(days.min) * DAY_SECS,
            self.placed_at + u64::from(days.max) * DAY_SECS,
        ))
    }

    /// Whether the last promised day is over at `now` (UTC days) with a
    /// parcel still not delivered. An order nothing is known of the parcels
    /// of is never late: nothing would ever say it arrived.
    pub fn is_late(&self, now: u64) -> bool {
        let Some((_, last)) = self.expected_between() else {
            return false;
        };
        self.status == OrderStatus::Fulfilled
            && now / DAY_SECS > last / DAY_SECS
            && self
                .parcels
                .iter()
                .any(|parcel| parcel.status != ParcelStatus::Delivered)
    }
}

/// What happened, rather than the kind of news it is, when the carrier
/// gave both.
fn wording<'a>(name: &'a str, description: &'a str) -> &'a str {
    if description.is_empty() {
        name
    } else {
        description
    }
}

impl From<&ParcelStep> for StepAnswer {
    fn from(step: &ParcelStep) -> Self {
        Self {
            at: step.at,
            status: ParcelStatus::of_step(step),
            wording: wording(&step.name, &step.description).to_owned(),
            local_wording: wording(&step.local_name, &step.local_description).to_owned(),
        }
    }
}

impl From<ParcelState> for ParcelAnswer {
    fn from(parcel: ParcelState) -> Self {
        Self {
            status: parcel.status(),
            steps: parcel.steps.iter().map(Into::into).collect(),
            number: parcel.number,
            expected_at: parcel.expected_at,
            language: parcel.language,
            updated_at: parcel.updated_at,
        }
    }
}

/// `POST /store/carts`: the cart just started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub id: String,
}

/// `POST /store/carts/{cart_id}/discount`: the code to put on the cart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscountCode {
    pub code: String,
}

/// A request to pay and its answer (`POST /store/carts/{cart_id}/checkout`,
/// `GET /store/carts/{cart_id}/requests/{request_id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestAnswer {
    pub request_id: String,
    /// `None` while the dashboard has not answered it.
    pub answer: Option<PaymentAnswer>,
}

/// A shopper's answer to an offer of replacements, as it travels
/// (`POST /store/orders/{order_id}/replacement`): the goods the supplier no
/// longer has, and the product taken in their place, or none for the money
/// back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacementReply {
    pub product_id: String,
    #[serde(default)]
    pub variant_id: Option<String>,
    /// The choice taken, one of the offer's: `None` for the money back.
    #[serde(default)]
    pub choice: Option<ReplacementPick>,
}

/// One of an offer's choices, named.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacementPick {
    pub product_id: String,
    #[serde(default)]
    pub variant_id: Option<String>,
}

/// A refusal to show the shopper, as it travels: the code of
/// [`OrderError::code`] and what some refusals carry beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cents: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
}

impl Refusal {
    /// The refusal as it travels; `None` for an infrastructure failure,
    /// which is not told to the shopper.
    pub fn of(err: &OrderError) -> Option<Self> {
        let code = err.code().filter(|_| err.is_user_facing())?;
        let mut refusal = Refusal {
            error: code.to_owned(),
            ..Refusal::default()
        };
        match err {
            OrderError::Unavailable { product_id } => {
                refusal.product_id = Some(product_id.clone());
            }
            OrderError::OutOfStock {
                product_id,
                available,
            } => {
                refusal.product_id = Some(product_id.clone());
                refusal.available = Some(*available);
            }
            OrderError::PriceChanged { total_cents } => {
                refusal.total_cents = Some(*total_cents);
            }
            OrderError::DuplicatePayment { order_id } => {
                refusal.order_id = Some(order_id.clone());
            }
            _ => {}
        }
        Some(refusal)
    }

    /// The refusal back as the error a page words. A code this crate does
    /// not know is an [`OrderError::Other`], which a page treats as a
    /// failure rather than wording it.
    pub fn into_error(self) -> OrderError {
        let Refusal {
            error,
            product_id,
            available,
            total_cents,
            order_id,
        } = self;
        if let Some(code) = shopper_code_of(&error) {
            return OrderError::DiscountRefused { code };
        }
        match error.as_str() {
            "cart_not_found" => OrderError::CartNotFound,
            "cart_checked_out" => OrderError::CheckedOut,
            crate::TOO_MANY_CARTS => OrderError::TooManyCarts,
            "invalid_quantity" => OrderError::InvalidQuantity,
            "too_many_lines" => OrderError::TooManyLines,
            "product_unavailable" => OrderError::Unavailable {
                product_id: product_id.unwrap_or_default(),
            },
            "out_of_stock" => OrderError::OutOfStock {
                product_id: product_id.unwrap_or_default(),
                available: available.unwrap_or_default(),
            },
            "variant_required" => OrderError::VariantRequired,
            "variant_not_found" => OrderError::VariantNotFound,
            "mixed_currencies" => OrderError::MixedCurrencies,
            "empty_cart" => OrderError::EmptyCart,
            "price_changed" => OrderError::PriceChanged {
                total_cents: total_cents.unwrap_or_default(),
            },
            "payment_not_found" => OrderError::PaymentNotFound,
            "amount_mismatch" => OrderError::AmountMismatch,
            "duplicate_payment" => OrderError::DuplicatePayment {
                order_id: order_id.unwrap_or_default(),
            },
            "invalid_email" => OrderError::InvalidEmail,
            "invalid_vat_number" => OrderError::InvalidVatNumber,
            "business_buyers_refused" => OrderError::BusinessBuyersRefused,
            "invalid_ship_name" => OrderError::InvalidName,
            "invalid_address" => OrderError::InvalidAddress,
            "invalid_country" => OrderError::InvalidCountry,
            "invalid_phone" => OrderError::InvalidPhone,
            "missing_phone" => OrderError::MissingPhone,
            "invalid_note" => OrderError::InvalidNote,
            "order_not_found" => OrderError::OrderNotFound,
            "order_cancelled" => OrderError::OrderCancelled,
            "not_cancellable" => OrderError::NotCancellable,
            "order_in_preparation" => OrderError::OrderInPreparation,
            "not_replaceable" => OrderError::NotReplaceable,
            "line_not_found" => OrderError::LineNotFound,
            "invalid_replacement" => OrderError::InvalidReplacement,
            "no_replacement_offered" => OrderError::NoReplacementOffered,
            "replacement_expired" => OrderError::ReplacementExpired,
            "replacement_pending" => OrderError::ReplacementPending,
            "goods_missing" => OrderError::GoodsMissing,
            "cancellation_pending" => OrderError::CancellationPending,
            "shipping_method_not_found" => OrderError::ShippingMethodNotFound,
            "shipping_unavailable" => OrderError::ShippingUnavailable,
            crate::PAYMENTS_UNAVAILABLE
            | crate::INVOICING_NOT_CONFIGURED
            | crate::OSS_REQUIRED_FOR_CURRENCY => OrderError::PaymentRefused { code: error },
            code => match timada_core::refused_write(code) {
                Some(err) => OrderError::Write(err),
                None => OrderError::Other(anyhow::anyhow!("the dashboard refused: {error}")),
            },
        }
    }
}

/// The `&'static str` of a discount refusal code a shopper reads, or `None`
/// for a code that is not one.
fn shopper_code_of(code: &str) -> Option<&'static str> {
    timada_discounts::SHOPPER_CODES
        .iter()
        .copied()
        .find(|known| *known == code)
}

/// A discount refusal code a shopper reads, one of
/// [`timada_discounts::SHOPPER_CODES`]. Spelt through this alias in
/// [`Quote::discount_refused`] so serde's derive does not take the `&str`
/// for borrowed input (it reads the type's spelling, not what
/// [`shopper_code`] does).
pub type ShopperCode = &'static str;

/// Deserializes [`Quote::discount_refused`]: a shopper code back to the
/// crate's own `&'static str`, anything else refused.
pub fn shopper_code<'de, D>(deserializer: D) -> Result<Option<&'static str>, D::Error>
where
    D: Deserializer<'de>,
{
    let code: Option<String> = Option::deserialize(deserializer)?;
    match code {
        None => Ok(None),
        Some(code) => shopper_code_of(&code).map(Some).ok_or_else(|| {
            serde::de::Error::custom(format!("{code} is not a discount refusal a shopper reads"))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_travels_with_what_it_carries() {
        let err = OrderError::OutOfStock {
            product_id: "mug".into(),
            available: 2,
        };
        let refusal = Refusal::of(&err).unwrap();
        let json = serde_json::to_string(&refusal).unwrap();
        assert_eq!(
            json,
            r#"{"error":"out_of_stock","product_id":"mug","available":2}"#
        );
        let back: Refusal = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back.into_error(),
            OrderError::OutOfStock { product_id, available: 2 } if product_id == "mug"
        ));
        assert!(Refusal::of(&OrderError::Other(anyhow::anyhow!("boom"))).is_none());
    }

    #[test]
    fn every_code_a_shopper_reads_comes_back_as_itself() {
        let errors = [
            OrderError::CartNotFound,
            OrderError::CheckedOut,
            OrderError::TooManyCarts,
            OrderError::InvalidQuantity,
            OrderError::EmptyCart,
            OrderError::PriceChanged { total_cents: 1250 },
            OrderError::ShippingUnavailable,
            OrderError::DiscountRefused {
                code: timada_discounts::DISCOUNT_EXHAUSTED,
            },
            OrderError::PaymentRefused {
                code: crate::PAYMENTS_UNAVAILABLE.into(),
            },
        ];
        for err in errors {
            let code = err.code();
            let back = Refusal::of(&err).unwrap().into_error();
            assert_eq!(back.code(), code, "{err}");
            assert!(back.is_user_facing(), "{err}");
        }
        let unknown = Refusal {
            error: "something_new".into(),
            ..Refusal::default()
        }
        .into_error();
        assert!(!unknown.is_user_facing());
    }

    /// A step reads in the carrier's words when it has them in the
    /// reader's language, and as its status otherwise; a status a newer
    /// dashboard names reads as on its way.
    #[test]
    fn a_step_is_worded_in_the_readers_language_when_the_carrier_has_it() {
        let step = |description: &str, local: &str| ParcelStep {
            name: "Delivery update".into(),
            description: description.into(),
            local_description: local.into(),
            ..ParcelStep::default()
        };
        let parcel = ParcelAnswer::from(ParcelState {
            number: "LP1".into(),
            carrier: "YunExpress".into(),
            language: "fr".into(),
            steps: vec![
                step("Out for delivery", "En cours de livraison"),
                step("", ""),
            ],
            ..ParcelState::default()
        });
        assert_eq!(parcel.status, ParcelStatus::InTransit);
        assert_eq!(parcel.steps[0].status, ParcelStatus::OutForDelivery);
        let said = |at: usize, language: &str| parcel.wording_in(&parcel.steps[at], language);
        assert_eq!(said(0, "fr"), Some("En cours de livraison"));
        assert_eq!(said(0, "en"), Some("Out for delivery"));
        assert_eq!(said(0, "de"), None);
        // Without a description, the kind of news; without a French one,
        // nothing in French.
        assert_eq!(said(1, "en"), Some("Delivery update"));
        assert_eq!(said(1, "fr"), None);
        // Who carries it stays with the dashboard.
        let sent = serde_json::to_string(&parcel).unwrap();
        assert!(!sent.contains("YunExpress"), "{sent}");
        let newer = sent.replace("out_for_delivery", "held_by_a_dragon");
        let read: ParcelAnswer = serde_json::from_str(&newer).unwrap();
        assert_eq!(read.steps[0].status, ParcelStatus::InTransit);
    }

    /// A parcel is as far as its furthest step, trouble or not; an order is
    /// late once its last promised day is over with a parcel not delivered.
    #[test]
    fn a_parcel_is_as_far_as_it_got_and_an_order_late_after_its_last_day() {
        let step = |status| StepAnswer {
            status,
            ..StepAnswer::default()
        };
        let parcel = |statuses: &[ParcelStatus]| ParcelAnswer {
            status: statuses
                .last()
                .copied()
                .unwrap_or(ParcelStatus::InfoReceived),
            steps: statuses.iter().copied().map(step).collect(),
            ..ParcelAnswer::default()
        };
        use ParcelStatus::*;
        assert_eq!(parcel(&[]).stage(), 1);
        assert_eq!(parcel(&[InfoReceived, InTransit]).stage(), 2);
        assert_eq!(
            parcel(&[InTransit, OutForDelivery, FailedAttempt]).stage(),
            3
        );
        assert_eq!(parcel(&[InTransit, Exception]).stage(), 2);
        assert_eq!(parcel(&[InTransit, ToCollect, Delivered]).stage(), 4);

        let day = DAY_SECS;
        let mut order = TrackingAnswer {
            reference: "R-1".into(),
            status: OrderStatus::Fulfilled,
            placed_at: 10 * day + 5,
            delivery: Some(DeliveryDays { min: 8, max: 15 }),
            tracking: None,
            tracking_url: None,
            parcels: vec![parcel(&[InTransit])],
        };
        assert_eq!(order.expected_between(), Some((18 * day + 5, 25 * day + 5)));
        // The last promised day is still on time, whatever its hour.
        assert!(!order.is_late(26 * day - 1));
        assert!(order.is_late(26 * day));
        order.parcels = vec![parcel(&[InTransit, Delivered])];
        assert!(!order.is_late(40 * day));
        // Two parcels, one of them still on its way.
        order.parcels.push(parcel(&[InTransit]));
        assert!(order.is_late(40 * day));
        // No news of any parcel, or no promise: never late.
        order.parcels.clear();
        assert!(!order.is_late(40 * day));
        order.parcels = vec![parcel(&[InTransit])];
        order.delivery = None;
        assert!(!order.is_late(40 * day));
    }

    /// Where a product's goods leave from goes by the country a read said
    /// otherwise of, by the shop's list everywhere else; a dashboard that
    /// says nothing of tax (an older one) is read all the same.
    #[test]
    fn a_cart_s_goods_leave_from_where_the_country_s_read_says() {
        let tax = CartTax {
            ioss_registered: true,
            outside: vec!["tree".into(), "sofa".into()],
            outside_in: BTreeMap::from([("DE".to_owned(), vec!["sofa".to_owned()])]),
            ..CartTax::default()
        };
        assert!(tax.sent_from_outside("tree", "FR"));
        assert!(!tax.sent_from_outside("tree", "DE"));
        assert!(tax.sent_from_outside("sofa", "DE"));
        assert!(!tax.sent_from_outside("mug", "FR"));
        let said: CartTax = serde_json::from_str(
            r#"{"vat_registered":true,"oss_registered":false,"uk_vat_registered":false,"ioss_registered":false}"#,
        )
        .unwrap();
        assert!(said.vat_registered && said.outside.is_empty() && said.outside_in.is_empty());
        let older: CartAnswer = serde_json::from_value(serde_json::json!({
            "cart": CartState::default(),
            "quote": Quote::default(),
            "shipping_methods": [],
        }))
        .unwrap();
        assert_eq!(older.tax, None);
    }

    /// A write the store refused travels as its code, and comes back as a
    /// write error with that code: a paused store and a write too few nodes
    /// held in time stay apart.
    #[test]
    fn a_refused_write_comes_back_with_its_own_code() {
        for code in [timada_core::WRITES_PAUSED, timada_core::WRITE_NOT_TAKEN] {
            let back = Refusal {
                error: code.into(),
                ..Refusal::default()
            }
            .into_error();
            assert!(matches!(back, OrderError::Write(_)), "{code}: {back}");
            assert_eq!(back.code(), Some(code));
            assert!(back.is_user_facing(), "{code}");
            assert!(back.is_store_fault(), "{code}");
            assert_eq!(Refusal::of(&back).unwrap().error, code);
        }
    }
}
