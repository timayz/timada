//! What the dashboard answers a storefront over HTTP about one cart or one
//! order (`/store/carts/*`, `/store/orders/{order_id}`), as both ends encode
//! it. A storefront reads no cart or order stream itself: its key lets it
//! read the catalog and how the shop sells, and the dashboard answers for
//! the one cart or order whose id it names, in the key's tenant.

use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    CartState, OrderError, ParcelState, ParcelStatus, ParcelStep, PaymentAnswer, Quote,
    ShippingMethod,
};

/// `GET /store/carts/{cart_id}`: the cart, priced from the catalog as it
/// stands, and the ways the shop ships.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartAnswer {
    pub cart: CartState,
    pub quote: Quote,
    pub shipping_methods: Vec<ShippingMethod>,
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
