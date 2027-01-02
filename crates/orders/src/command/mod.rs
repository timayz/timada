//! Write side: the command gateway and the strict write models it loads.
//!
//! Every write model folds *all* events of its aggregate (`strict()`), so the
//! version it observes, and `write()` sends as `original_version`, never goes
//! stale. None of them is snapshotted: a cart or an order is a handful of
//! events.

mod business_buyers;
mod cart;
mod checkout;
mod export_schedule;
mod lifecycle;
mod order_mail;
mod payment_method;
mod replacement;
mod return_policy;
mod shipment;
mod shipping;
mod shipping_names;
mod storefront;

use std::fmt;
use std::ops::Deref;

pub use cart::*;
pub use checkout::*;
pub use export_schedule::*;
pub use lifecycle::*;
pub use payment_method::*;
pub use replacement::*;
pub use return_policy::*;
pub use shipment::*;
pub use shipping_names::*;

use evento::{Executor, Projection, metadata::Event};
use timada_core::Sending;

use crate::aggregator::{
    BillingAddressGiven, BillingAddressSet, BrowserGiven, BrowserSet, BusinessBuyersAccepted,
    BusinessBuyersRefused, BuyerIdentified, CancellationRequested, Cancelled, CaptureFailed,
    CaptureRequested, CheckedOut, CheckoutClaimed, CheckoutRequested, Claimed, CostsKept,
    CostsReckoned, Created, DiscountApplied, DiscountGranted, DiscountRemoved, Discounted, Expired,
    Fulfilled, HoldLapseReminded, InvoicingFailed, InvoicingRequested, ItemAdded, ItemRemoved,
    LanguageGiven, LanguageSet, LineUnfilled, MailClaimed, MailDeferred, MailFailed, MailSent,
    MailUndeliverable, MethodAdded, MethodChanged, MethodRemoved, NewsletterOptInSet,
    NewsletterOptedIn, OffersGranted, OffersTaken, Owed as MailOwed, Paid, PaidWith,
    PaymentCancelled, PaymentRefused, PaymentReleased, PaymentRequested, PaymentReturnAwaited,
    PaymentReturnConfirmed, PaymentReturnFailed, PaymentReturnFailureTold, PaymentReturnRefused,
    PaymentReturnRequested, PaymentReturned, PaymentsDisabled, PaymentsEnabled, Placed,
    QuantitySet, RefundAwaited, RefundConfirmed, RefundFailed, RefundFailureTold, RefundMadeGood,
    RefundPaidBack, RefundRequested, RefundToldApart, Refunded, Released as ReferenceReleased,
    ReplacementAccepted, ReplacementDeclined, ReplacementOffered, ReplacementWithdrawn,
    SettledOutside, ShippingCharged, ShippingGranted, ShippingMethodChosen, SourceGiven, SourceSet,
    StorefrontAddressCleared, StorefrontAddressSet, SupplierOrderBoughtByHand,
    SupplierOrderByHandTakenBack, SupplierOrderRefused, SupplierOrderRuledOut,
    SupplierOrderStarted, SupplierOrderUncertain, TimeZoneGiven, TimeZoneSet, UnsentGoodsTold,
};
use crate::value_object::{
    Browser, OrderCosts, OrderLine, OrderSource, Payment, ReplacementChoice, ShippingAddress,
    order_id,
};

/// The command gateway. Cheap to clone when `E` is.
pub struct Command<E: Executor> {
    executor: E,
    tenant: String,
}

impl<E: Executor> Command<E> {
    /// The gateway of one tenant: every stream it writes, loads or reads is
    /// that tenant's. `tenant` must not be empty (the default tenant holds
    /// the platform's own streams).
    pub fn new(executor: E, tenant: impl Into<String>) -> Self {
        let tenant = tenant.into();
        debug_assert!(!tenant.is_empty(), "a tenant gateway needs a tenant");
        Self { executor, tenant }
    }

    /// A gateway naming no tenant: for a store that is one tenant's already
    /// (a storefront's connection, which the store API serves in its key's
    /// tenant whatever its requests name). Every call then acts in the
    /// default tenant, which that store maps to its own.
    pub fn unscoped(executor: E) -> Self {
        Self {
            executor,
            tenant: String::new(),
        }
    }

    /// The tenant every call acts in.
    pub fn tenant(&self) -> &str {
        &self.tenant
    }

    /// The store the tenant's streams live in.
    pub fn executor(&self) -> &E {
        &self.executor
    }
}

impl<E: Executor> Deref for Command<E> {
    type Target = E;

    fn deref(&self) -> &Self::Target {
        &self.executor
    }
}

// =============================================================================
// Cart
// =============================================================================

/// One line of a cart: a product, or one variant of it, and how many.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CartLine {
    pub product_id: String,
    pub variant_id: Option<String>,
    pub quantity: u32,
}

impl CartLine {
    /// Whether this line is the one of that product and variant.
    pub fn is(&self, product_id: &str, variant_id: Option<&str>) -> bool {
        self.product_id == product_id && self.variant_id.as_deref() == variant_id
    }
}

/// A discount code taken off a cart's or an order's items.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OrderDiscount {
    pub discount_id: String,
    pub code: String,
    /// What the lines add up to before it.
    pub subtotal_cents: u64,
    /// What it takes off them.
    pub amount_cents: u64,
}

/// The shipping a payment or an order is charged: the method as it was
/// then, and its price for those goods (0 once they reach its threshold).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OrderShipping {
    pub method_id: String,
    pub name: String,
    pub amount_cents: u64,
}

/// A payment opened with the provider for a cart: what the order will hold.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PaymentSnapshot {
    pub provider: String,
    pub payment_id: String,
    pub client_secret: String,
    pub publishable_key: String,
    pub lines: Vec<OrderLine>,
    pub currency: String,
    /// What is charged: the lines, less the discount, plus shipping.
    pub total_cents: u64,
    pub discount: Option<OrderDiscount>,
    pub shipping: Option<OrderShipping>,
    /// Who supplies some of the goods once the order is placed
    /// (`aliexpress`): the money is taken once they are bought from it.
    pub supplier: Option<String>,
    /// What the sale costs the shop, when it said what some of the goods
    /// cost it. Not a storefront's business.
    #[serde(skip)]
    pub costs: Option<OrderCosts>,
    /// The checkout offer each of `lines` is priced by, in their order;
    /// empty when none is. The shop's business, not a storefront's.
    #[serde(skip)]
    pub line_offers: Vec<Option<String>>,
    /// Unix seconds the payment was opened at: what the checkout holds (the
    /// goods, the discount's use) was taken just before, so it has lapsed
    /// once the reservation's length has passed since.
    pub opened_at: u64,
}

/// A payment that made no order and went back to the shopper: authorized
/// too late, what the checkout held having lapsed and gone to someone else,
/// or a second payment of the cart.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReturnedPayment {
    pub payment_id: String,
    /// Why: what was gone (`out_of_stock`, `discount_exhausted`,
    /// `discount_already_used`), or `duplicate_payment`, `amount_mismatch`.
    pub code: String,
    /// The money had been taken (a method that cannot hold it, #971): it
    /// goes back by a refund, which the shopper sees as a debit, then a
    /// credit days later. `false` when a hold was given back, nothing
    /// charged.
    #[serde(default)]
    pub refunded: bool,
}

/// The refund a payment of a cart went back by, the money having been
/// taken, and where it stands with the provider since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReturnRefund {
    pub payment_id: String,
    /// The provider's id of the refund.
    pub refund_id: String,
    /// Whether the money went back, is on its way, or never arrived.
    pub standing: RefundStanding,
    /// Unix seconds since which the provider holds it without having made
    /// it, while it does.
    pub awaited_since: Option<u64>,
    /// What never arrived, once it failed: minor units of `currency`.
    pub amount_cents: u64,
    pub currency: String,
    /// The provider's word for why it failed, when it failed and gave one.
    pub failure: Option<String>,
    /// Unix seconds it was recorded failed.
    pub failed_at: Option<u64>,
    /// Unix seconds the shop's merchants were mailed that it failed.
    pub failure_told_at: Option<u64>,
}

/// A payment given back whose refund failed, with who is owed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedReturn<'a> {
    /// The address the shopper asked to pay with.
    pub email: &'a str,
    pub refund: &'a ReturnRefund,
}

/// A payment asked to go back to the shopper and not given back yet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingReturn {
    pub payment_id: String,
    /// Why, as [`ReturnedPayment::code`] will say it.
    pub code: String,
    /// Unix seconds.
    pub requested_at: u64,
}

/// How a request to pay was answered.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PaymentAnswer {
    /// A payment is open: the shopper's browser confirms it.
    Requested(Box<PaymentSnapshot>),
    /// It cannot go ahead; the code says why.
    Refused(String),
    /// Its payment went back, no order placed with it: authorized too late
    /// for what the checkout held, or a second payment of the cart.
    Returned(Box<ReturnedPayment>),
    /// It was cancelled with the provider before the shopper confirmed it,
    /// what the checkout held having lapsed: nothing to confirm any more,
    /// the shopper asks again. Carries the provider's id of the payment.
    Cancelled(String),
}

/// A shopper's request to pay for the cart, and its answer once there is one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CheckoutRequest {
    pub request_id: String,
    /// Unix seconds the shopper asked at.
    pub requested_at: u64,
    pub email: String,
    pub shipping: ShippingAddress,
    pub note: Option<String>,
    pub expected_total_cents: Option<u64>,
    /// A business buyer's EU VAT number, as typed (normalized).
    pub vat_number: Option<String>,
    /// Where to bill, when not at `shipping`.
    pub billing: Option<ShippingAddress>,
    /// The shipping method picked, in a shop that has some.
    pub shipping_method: Option<String>,
    /// The shopper's language, a primary subtag (`fr`), when the browser
    /// said one.
    pub language: Option<String>,
    /// The shopper asked for the shop's news.
    pub newsletter: bool,
    /// The shopper's IANA time zone, when the browser said one.
    pub time_zone: Option<String>,
    /// What brought the shopper, when the storefront kept it.
    #[serde(default)]
    pub source: Option<OrderSource>,
    /// The shopper's browser, when the storefront gave it. Not a
    /// storefront's business once given.
    #[serde(skip)]
    pub browser: Option<Browser>,
    /// The node answering it, once one took it on. Not a storefront's
    /// business, so left out of what the dashboard answers it.
    #[serde(skip)]
    pub claim: Option<RequestClaim>,
    pub answer: Option<PaymentAnswer>,
    /// Its payment is on its way back to the shopper: it makes no order.
    pub returning: Option<PendingReturn>,
    /// The provider would not give its payment back, for good: what it
    /// said. The merchant settles it in the provider's own dashboard.
    pub return_refused: Option<String>,
    /// The refund its payment went back by, when the money had been taken,
    /// and where it stands. The shop's business, not a storefront's.
    #[serde(skip)]
    pub refund: Option<ReturnRefund>,
}

/// A node that took a request to pay on.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RequestClaim {
    pub claimant: String,
    /// Unix seconds.
    pub claimed_at: u64,
}

impl RequestClaim {
    /// Whether it still keeps other nodes off the request at `now`.
    pub fn holds_at(&self, now: u64) -> bool {
        now < self.claimed_at.saturating_add(crate::CHECKOUT_CLAIM_SECS)
    }
}

impl CheckoutRequest {
    /// The open payment, when the request got one.
    pub fn payment(&self) -> Option<&PaymentSnapshot> {
        match &self.answer {
            Some(PaymentAnswer::Requested(payment)) => Some(payment.as_ref()),
            _ => None,
        }
    }

    /// Whether its payment buys nothing: on its way back, or one the
    /// provider would not give back. It makes no order either way.
    pub fn gives_back(&self) -> bool {
        self.returning.is_some() || self.return_refused.is_some()
    }
}

#[evento::projection(id = id, name = "timada-orders/CartState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CartState {
    pub id: String,
    /// In the order they were first added.
    pub lines: Vec<CartLine>,
    /// Every request to pay, oldest first.
    pub requests: Vec<CheckoutRequest>,
    /// The order it became, once checked out.
    pub order_id: Option<String>,
    /// The discount code the shopper entered (normalized), if any.
    pub discount_code: Option<String>,
    /// Unix seconds of `Created`.
    pub created_at: u64,
    /// Unix seconds of the last event.
    pub updated_at: u64,
    /// Unix seconds of `Expired`, once the cart was dropped. A storefront is
    /// never answered about such a cart, so this does not travel.
    #[serde(skip)]
    pub expired_at: Option<u64>,
}

impl CartState {
    pub fn is_checked_out(&self) -> bool {
        self.order_id.is_some()
    }

    /// Whether the cart was dropped, nobody having touched it for long:
    /// [`Command::load_cart`] no longer finds it.
    pub fn is_expired(&self) -> bool {
        self.expired_at.is_some()
    }

    /// Whether the cart may be dropped at `now` (unix seconds): not an
    /// order, not dropped already, no event for `idle_secs`, and nothing
    /// about it that could still move money: no payment open, none on its
    /// way back, no refund of one the provider still holds, no request to
    /// pay waiting for its answer.
    pub fn is_idle(&self, now: u64, idle_secs: u64) -> bool {
        !self.is_checked_out()
            && !self.is_expired()
            && !self.is_paying()
            && self.return_requested_at().is_none()
            && self.refund_awaited_since().is_none()
            && self.unanswered_since().is_none()
            && now.saturating_sub(self.updated_at) >= idle_secs
    }

    /// How many items, all lines together.
    pub fn item_count(&self) -> u32 {
        self.lines.iter().map(|line| line.quantity).sum()
    }

    pub fn line(&self, product_id: &str, variant_id: Option<&str>) -> Option<&CartLine> {
        self.lines
            .iter()
            .find(|line| line.is(product_id, variant_id))
    }

    pub fn request(&self, request_id: &str) -> Option<&CheckoutRequest> {
        self.requests.iter().find(|r| r.request_id == request_id)
    }

    /// Whether `request_id` is the shopper's last request to pay: a later
    /// one holds the cart's goods and code for itself.
    pub fn is_latest_request(&self, request_id: &str) -> bool {
        self.requests
            .last()
            .is_some_and(|request| request.request_id == request_id)
    }

    /// Unix seconds the oldest request nobody answered yet was asked at, on
    /// a cart that is no order yet.
    pub fn unanswered_since(&self) -> Option<u64> {
        if self.is_checked_out() {
            return None;
        }
        self.requests
            .iter()
            .filter(|request| request.answer.is_none())
            .map(|request| request.requested_at)
            .min()
    }

    /// The request whose open payment has that provider id.
    pub fn request_paid_by(&self, payment_id: &str) -> Option<&CheckoutRequest> {
        self.requests
            .iter()
            .find(|r| r.payment().is_some_and(|p| p.payment_id == payment_id))
    }

    /// The payment with that provider id, when it was given back.
    pub fn returned_payment(&self, payment_id: &str) -> Option<&ReturnedPayment> {
        self.requests.iter().find_map(|r| match &r.answer {
            Some(PaymentAnswer::Returned(returned)) if returned.payment_id == payment_id => {
                Some(returned.as_ref())
            }
            _ => None,
        })
    }

    /// Whether the payment with that provider id was cancelled.
    pub fn is_payment_cancelled(&self, payment_id: &str) -> bool {
        self.requests.iter().any(|r| {
            matches!(&r.answer, Some(PaymentAnswer::Cancelled(cancelled)) if cancelled == payment_id)
        })
    }

    /// The return asked for the payment with that provider id, while it is
    /// on its way back.
    pub fn pending_return(&self, payment_id: &str) -> Option<&PendingReturn> {
        self.requests
            .iter()
            .filter_map(|r| r.returning.as_ref())
            .find(|pending| pending.payment_id == payment_id)
    }

    /// Unix seconds the oldest payment still on its way back was asked to
    /// go back at.
    pub fn return_requested_at(&self) -> Option<u64> {
        self.requests
            .iter()
            .filter_map(|r| r.returning.as_ref())
            .map(|pending| pending.requested_at)
            .min()
    }

    /// What the provider said when it would not give back the payment with
    /// that provider id, for good.
    pub fn return_refusal(&self, payment_id: &str) -> Option<&str> {
        self.request_paid_by(payment_id)
            .and_then(|request| request.return_refused.as_deref())
    }

    /// The payments the provider would not give back, for good, and what it
    /// said: the merchant settles them in its own dashboard.
    pub fn refused_returns(&self) -> Vec<(&str, &str)> {
        self.requests
            .iter()
            .filter_map(|r| {
                Some((
                    r.payment()?.payment_id.as_str(),
                    r.return_refused.as_deref()?,
                ))
            })
            .collect()
    }

    /// The refund the payment with that provider id went back by, when the
    /// money had been taken.
    pub fn return_refund(&self, payment_id: &str) -> Option<&ReturnRefund> {
        self.requests
            .iter()
            .filter_map(|r| r.refund.as_ref())
            .find(|refund| refund.payment_id == payment_id)
    }

    /// Unix seconds since which the cart waits for the provider to make a
    /// refund it gave a payment back by: the longest waiting.
    pub fn refund_awaited_since(&self) -> Option<u64> {
        self.requests
            .iter()
            .filter_map(|r| r.refund.as_ref()?.awaited_since)
            .min()
    }

    /// The payments given back whose refund failed: the shopper paid, has
    /// no order for it and no money, and the shop owes it another way.
    pub fn failed_returns(&self) -> Vec<FailedReturn<'_>> {
        self.requests
            .iter()
            .filter_map(|r| {
                let refund = r.refund.as_ref()?;
                (refund.standing == RefundStanding::Failed).then_some(FailedReturn {
                    email: &r.email,
                    refund,
                })
            })
            .collect()
    }

    /// The payments still open whose checkout holds have lapsed at `now`:
    /// opened `held_secs` or more ago, on a cart that is no order yet, and
    /// not being given back. What the dashboard cancels with the provider.
    pub fn lapsed_payments(&self, now: u64, held_secs: u64) -> Vec<&PaymentSnapshot> {
        if self.is_checked_out() {
            return Vec::new();
        }
        self.requests
            .iter()
            .filter(|r| !r.gives_back())
            .filter_map(CheckoutRequest::payment)
            .filter(|payment| now.saturating_sub(payment.opened_at) >= held_secs)
            .collect()
    }

    /// Whether a payment is open for it (the shopper may be paying), one
    /// being given back aside.
    pub fn is_paying(&self) -> bool {
        !self.is_checked_out()
            && self
                .requests
                .iter()
                .any(|r| r.payment().is_some() && !r.gives_back())
    }

    /// `open`, `paying` or `ordered`: what the read model stores.
    pub fn status(&self) -> &'static str {
        if self.is_checked_out() {
            "ordered"
        } else if self.is_paying() {
            "paying"
        } else {
            "open"
        }
    }
}

pub fn cart_projection<E: Executor>() -> Projection<E, CartState> {
    Projection::new::<crate::aggregator::Cart>()
        .handler(on_cart_created())
        .handler(on_item_added())
        .handler(on_quantity_set())
        .handler(on_item_removed())
        .handler(on_checked_out())
        .handler(on_checkout_requested())
        .handler(on_buyer_identified())
        .handler(on_billing_address_given())
        .handler(on_payment_requested())
        .handler(on_payment_refused())
        .handler(on_payment_returned())
        .handler(on_payment_return_requested())
        .handler(on_payment_return_refused())
        .handler(on_payment_return_awaited())
        .handler(on_payment_return_confirmed())
        .handler(on_payment_return_failed())
        .handler(on_payment_return_failure_told())
        .handler(on_payment_cancelled())
        .handler(on_checkout_claimed())
        .handler(on_discount_applied())
        .handler(on_discount_removed())
        .handler(on_discount_granted())
        .handler(on_shipping_method_chosen())
        .handler(on_shipping_granted())
        .handler(on_costs_reckoned())
        .handler(on_offers_granted())
        .handler(on_language_given())
        .handler(on_time_zone_given())
        .handler(on_source_given())
        .handler(on_browser_given())
        .handler(on_newsletter_opted_in())
        .handler(on_expired())
        .strict()
}

#[evento::handler]
async fn on_cart_created(event: Event<Created>, cart: &mut CartState) -> anyhow::Result<()> {
    cart.id = event.aggregate_id.to_owned();
    cart.created_at = event.timestamp;
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_item_added(event: Event<ItemAdded>, cart: &mut CartState) -> anyhow::Result<()> {
    let variant_id = event.data.variant_id.as_deref();
    match cart
        .lines
        .iter_mut()
        .find(|line| line.is(&event.data.product_id, variant_id))
    {
        Some(line) => line.quantity += event.data.quantity,
        None => cart.lines.push(CartLine {
            product_id: event.data.product_id.to_owned(),
            variant_id: event.data.variant_id.to_owned(),
            quantity: event.data.quantity,
        }),
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_quantity_set(event: Event<QuantitySet>, cart: &mut CartState) -> anyhow::Result<()> {
    let variant_id = event.data.variant_id.as_deref();
    if let Some(line) = cart
        .lines
        .iter_mut()
        .find(|line| line.is(&event.data.product_id, variant_id))
    {
        line.quantity = event.data.quantity;
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_item_removed(event: Event<ItemRemoved>, cart: &mut CartState) -> anyhow::Result<()> {
    let variant_id = event.data.variant_id.as_deref();
    cart.lines
        .retain(|line| !line.is(&event.data.product_id, variant_id));
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_checked_out(event: Event<CheckedOut>, cart: &mut CartState) -> anyhow::Result<()> {
    cart.order_id = Some(event.data.order_id.to_owned());
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_expired(event: Event<Expired>, cart: &mut CartState) -> anyhow::Result<()> {
    cart.expired_at = Some(event.timestamp);
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_checkout_requested(
    event: Event<CheckoutRequested>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    cart.requests.push(CheckoutRequest {
        request_id: event.data.request_id.to_owned(),
        requested_at: event.timestamp,
        email: event.data.email.to_owned(),
        shipping: event.data.shipping.to_owned(),
        note: event.data.note.to_owned(),
        expected_total_cents: event.data.expected_total_cents,
        vat_number: None,
        billing: None,
        shipping_method: None,
        language: None,
        newsletter: false,
        time_zone: None,
        source: None,
        browser: None,
        claim: None,
        answer: None,
        returning: None,
        return_refused: None,
        refund: None,
    });
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_buyer_identified(
    event: Event<BuyerIdentified>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|request| request.request_id == event.data.request_id)
    {
        request.vat_number = Some(event.data.vat_number.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_billing_address_given(
    event: Event<BillingAddressGiven>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|request| request.request_id == event.data.request_id)
    {
        request.billing = Some(event.data.billing.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_payment_requested(
    event: Event<PaymentRequested>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
    {
        request.answer = Some(PaymentAnswer::Requested(Box::new(PaymentSnapshot {
            provider: event.data.provider.to_owned(),
            payment_id: event.data.payment_id.to_owned(),
            client_secret: event.data.client_secret.to_owned(),
            publishable_key: event.data.publishable_key.to_owned(),
            lines: event.data.lines.to_owned(),
            currency: event.data.currency.to_owned(),
            total_cents: event.data.total_cents,
            discount: None,
            shipping: None,
            supplier: event.data.supplier.to_owned(),
            costs: None,
            line_offers: Vec::new(),
            opened_at: event.timestamp,
        })));
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_refused(
    event: Event<PaymentRefused>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
    {
        request.answer = Some(PaymentAnswer::Refused(event.data.code.to_owned()));
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_returned(
    event: Event<PaymentReturned>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
    {
        request.answer = Some(PaymentAnswer::Returned(Box::new(ReturnedPayment {
            payment_id: event.data.payment_id.to_owned(),
            code: event.data.code.to_owned(),
            refunded: event.data.refund_id.is_some(),
        })));
        request.returning = None;
        // Made, until the provider is known to hold it or to have failed.
        request.refund = event.data.refund_id.as_ref().map(|refund_id| ReturnRefund {
            payment_id: event.data.payment_id.to_owned(),
            refund_id: refund_id.to_owned(),
            standing: RefundStanding::Made,
            awaited_since: None,
            amount_cents: 0,
            currency: String::new(),
            failure: None,
            failed_at: None,
            failure_told_at: None,
        });
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

/// The refund of the request `request_id`, when it is the one named.
fn refund_named<'a>(
    cart: &'a mut CartState,
    request_id: &str,
    refund_id: &str,
) -> Option<&'a mut ReturnRefund> {
    cart.requests
        .iter_mut()
        .find(|r| r.request_id == request_id)?
        .refund
        .as_mut()
        .filter(|refund| refund.refund_id == refund_id)
}

#[evento::handler]
async fn on_payment_return_awaited(
    event: Event<PaymentReturnAwaited>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_named(cart, &event.data.request_id, &event.data.refund_id) {
        refund.standing = RefundStanding::Awaited;
        refund.awaited_since = Some(event.timestamp);
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_return_confirmed(
    event: Event<PaymentReturnConfirmed>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_named(cart, &event.data.request_id, &event.data.refund_id) {
        refund.standing = RefundStanding::Made;
        refund.awaited_since = None;
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_return_failed(
    event: Event<PaymentReturnFailed>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_named(cart, &event.data.request_id, &event.data.refund_id) {
        refund.standing = RefundStanding::Failed;
        refund.awaited_since = None;
        refund.amount_cents = event.data.amount_cents;
        refund.currency = event.data.currency.to_owned();
        refund.failure = event.data.reason.to_owned();
        refund.failed_at = Some(event.timestamp);
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_return_failure_told(
    event: Event<PaymentReturnFailureTold>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(refund) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
        .and_then(|r| r.refund.as_mut())
        .filter(|refund| refund.payment_id == event.data.payment_id)
    {
        refund.failure_told_at = Some(event.timestamp);
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_return_requested(
    event: Event<PaymentReturnRequested>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
    {
        request.returning = Some(PendingReturn {
            payment_id: event.data.payment_id.to_owned(),
            code: event.data.code.to_owned(),
            requested_at: event.timestamp,
        });
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_return_refused(
    event: Event<PaymentReturnRefused>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
    {
        request.returning = None;
        request.return_refused = Some(event.data.reason.to_owned());
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_cancelled(
    event: Event<PaymentCancelled>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
    {
        request.answer = Some(PaymentAnswer::Cancelled(event.data.payment_id.to_owned()));
    }
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_checkout_claimed(
    event: Event<CheckoutClaimed>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
    {
        request.claim = Some(RequestClaim {
            claimant: event.data.claimant.to_owned(),
            claimed_at: event.timestamp,
        });
    }
    Ok(())
}

#[evento::handler]
async fn on_discount_applied(
    event: Event<DiscountApplied>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    cart.discount_code = Some(event.data.code.to_owned());
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_discount_removed(
    event: Event<DiscountRemoved>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    cart.discount_code = None;
    cart.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_discount_granted(
    event: Event<DiscountGranted>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    // Written right after the `PaymentRequested` it prices.
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
        && let Some(PaymentAnswer::Requested(payment)) = &mut request.answer
    {
        payment.discount = Some(OrderDiscount {
            discount_id: event.data.discount_id.to_owned(),
            code: event.data.code.to_owned(),
            subtotal_cents: event.data.subtotal_cents,
            amount_cents: event.data.amount_cents,
        });
    }
    Ok(())
}

#[evento::handler]
async fn on_shipping_method_chosen(
    event: Event<ShippingMethodChosen>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|request| request.request_id == event.data.request_id)
    {
        request.shipping_method = Some(event.data.method_id.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_browser_given(event: Event<BrowserGiven>, cart: &mut CartState) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|request| request.request_id == event.data.request_id)
    {
        request.browser = Some(event.data.browser.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_source_given(event: Event<SourceGiven>, cart: &mut CartState) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|request| request.request_id == event.data.request_id)
    {
        request.source = Some(event.data.source.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_time_zone_given(
    event: Event<TimeZoneGiven>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|request| request.request_id == event.data.request_id)
    {
        request.time_zone = Some(event.data.time_zone.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_language_given(
    event: Event<LanguageGiven>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|request| request.request_id == event.data.request_id)
    {
        request.language = Some(event.data.language.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_newsletter_opted_in(
    event: Event<NewsletterOptedIn>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|request| request.request_id == event.data.request_id)
    {
        request.newsletter = true;
    }
    Ok(())
}

#[evento::handler]
async fn on_shipping_granted(
    event: Event<ShippingGranted>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    // Written right after the `PaymentRequested` it prices.
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
        && let Some(PaymentAnswer::Requested(payment)) = &mut request.answer
    {
        payment.shipping = Some(OrderShipping {
            method_id: event.data.method_id.to_owned(),
            name: event.data.name.to_owned(),
            amount_cents: event.data.amount_cents,
        });
    }
    Ok(())
}

#[evento::handler]
async fn on_costs_reckoned(
    event: Event<CostsReckoned>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    // Written right after the `PaymentRequested` it is reckoned for.
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
        && let Some(PaymentAnswer::Requested(payment)) = &mut request.answer
    {
        payment.costs = Some(event.data.costs.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_offers_granted(
    event: Event<OffersGranted>,
    cart: &mut CartState,
) -> anyhow::Result<()> {
    // Written right after the `PaymentRequested` it prices.
    if let Some(request) = cart
        .requests
        .iter_mut()
        .find(|r| r.request_id == event.data.request_id)
        && let Some(PaymentAnswer::Requested(payment)) = &mut request.answer
    {
        payment.line_offers = event.data.offers.to_owned();
    }
    Ok(())
}

// =============================================================================
// Order
// =============================================================================

/// Where an order stands. An order exists once its payment is held on the
/// shopper's card (`Authorized`); it is `Paid` once the money is taken, and
/// the merchant fulfils it, or cancels it before it leaves (and the hold, or
/// the money, goes back).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OrderStatus {
    #[default]
    Authorized,
    Paid,
    Fulfilled,
    Cancelled,
}

impl OrderStatus {
    pub const ALL: [Self; 4] = [
        Self::Authorized,
        Self::Paid,
        Self::Fulfilled,
        Self::Cancelled,
    ];

    /// The value stored in the read models.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authorized => "authorized",
            Self::Paid => "paid",
            Self::Fulfilled => "fulfilled",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
    }

    /// How a page words it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Authorized => "Authorized",
            Self::Paid => "Paid",
            Self::Fulfilled => "Fulfilled",
            Self::Cancelled => "Cancelled",
        }
    }
}

/// What a shopper's page of an order shows that changes while they look at
/// it, as one word: where the order stands, how many documents it has (its
/// invoice, then a credit note per refund) and how far its `parcels` are
/// (for each, in the order they were first heard of, how many steps it has
/// and when its last news came: [`ParcelState::updated_at`]). The
/// storefront says which its page was drawn with, and the dashboard tells
/// it once the order's is another (`GET /store/orders/{order_id}/live`).
pub fn order_mark(
    status: OrderStatus,
    documents: usize,
    parcels: impl IntoIterator<Item = (usize, u64)>,
) -> String {
    let parcels: Vec<String> = parcels
        .into_iter()
        .map(|(steps, updated_at)| format!("{steps}.{updated_at}"))
        .collect();
    format!("{}/{documents}/{}", status.as_str(), parcels.join(","))
}

/// The same for a cart whose payment the shopper waits on: the order it
/// became (`None` while it is none), whether its money could not be taken,
/// and whether the payment was given back
/// (`GET /store/carts/{cart_id}/live`).
pub fn cart_mark(order: Option<OrderStatus>, failed: bool, returned: bool) -> String {
    format!(
        "{}/{}/{}",
        order.map_or("none", OrderStatus::as_str),
        u8::from(failed),
        u8::from(returned)
    )
}

impl fmt::Display for OrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[evento::projection(id = id, name = "timada-orders/OrderState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OrderState {
    pub id: String,
    pub reference: String,
    pub cart_id: String,
    pub email: String,
    pub shipping: ShippingAddress,
    /// Where it is billed, when not at `shipping`.
    pub billing: Option<ShippingAddress>,
    pub note: Option<String>,
    pub lines: Vec<OrderLine>,
    pub currency: String,
    /// What the shopper owes: the lines, less the discount, plus shipping.
    pub total_cents: u64,
    /// The payment held on the shopper's card, then taken.
    pub payment: Payment,
    /// Who supplies some of the goods once the order is placed
    /// (`aliexpress`): the money is taken once they are bought from it.
    /// `None`: taken at once.
    pub supplier: Option<String>,
    /// What was taken from the shopper's card, in minor units: 0 while the
    /// payment is only held.
    pub paid_cents: u64,
    /// Unix seconds the money was taken at, or settled outside timada.
    pub paid_at: Option<u64>,
    /// The merchant collected the money outside timada, once the hold had
    /// lapsed while the supplier may have the order: paid, nothing taken
    /// through the provider. The shop's business, not a storefront's.
    #[serde(skip)]
    pub settled_outside: Option<OutsideSettlement>,
    /// The provider was asked to take the money and has not answered yet.
    pub pending_capture: Option<PendingCapture>,
    /// Why the provider would not take the money, the last time it was
    /// asked; cleared by the next request.
    pub capture_failure: Option<String>,
    /// Why the order's invoice, or a credit note of one of its refunds,
    /// could not be issued the last time it was tried; cleared by the next
    /// request (`InvoicingRequested`). The shop's business, not a
    /// storefront's.
    #[serde(skip)]
    pub invoicing_failure: Option<String>,
    /// A cancellation asked for and not settled yet: the hold is being
    /// released, or what was taken refunded.
    pub pending_cancellation: Option<PendingCancellation>,
    /// Unix seconds the hold went back to the shopper, nothing taken.
    pub released_at: Option<u64>,
    /// Unix seconds the merchant was reminded that the hold lapses soon
    /// while the supplier may have the order. The shop's business, not a
    /// storefront's.
    #[serde(skip)]
    pub hold_reminded_at: Option<u64>,
    /// Whether the goods were ordered from the supplier.
    pub supplier_order: SupplierOrder,
    /// An order to the supplier never said how it went, and the merchant
    /// has not ruled it out: the supplier may have the goods, whatever a
    /// later order to it is told. The shop's business, not a storefront's.
    #[serde(skip)]
    pub supplier_uncertain: bool,
    /// Unix seconds that became so: the supplier's own list may take a while
    /// to show an order it took.
    #[serde(skip)]
    pub supplier_uncertain_at: Option<u64>,
    /// The order to the supplier begun last has said nothing since: it may
    /// be asking now, or the supplier took it.
    #[serde(skip)]
    pub supplier_attempt_open: bool,
    /// The order's version when the order to the supplier begun last was
    /// begun: it asked for the order as it then stood. `None` when the
    /// supplier was never asked. The shop's business, not a storefront's.
    #[serde(skip)]
    pub supplier_order_version: Option<u16>,
    /// Unix seconds the supplier was last known to hold no order for it: it
    /// surely refused the one it was asked for, the merchant ruled out one
    /// that never said how it went, or took back that the goods were
    /// bought by hand. `None` when none of these happened. The shop's
    /// business, not a storefront's.
    #[serde(skip)]
    pub supplier_none_at: Option<u64>,
    /// A member bought the goods from the supplier themselves and said so
    /// (#1249): the supplier has the order, which nothing here placed.
    /// `None` once taken back, or once the supplier is asked from here.
    /// The shop's business, not a storefront's.
    #[serde(skip)]
    pub bought_by_hand: Option<BoughtByHand>,
    /// Unix seconds the supplier surely refused the order begun last;
    /// `None` once it is asked again. The shop's business.
    #[serde(skip)]
    pub supplier_refused_at: Option<u64>,
    /// Unix seconds the merchants were last told that the order waits with
    /// goods nobody will send ([`unsent`](Self::unsent)). The shop's
    /// business, not a storefront's.
    #[serde(skip)]
    pub unsent_told_at: Option<u64>,
    /// The discount code it was paid with, if any.
    pub discount: Option<OrderDiscount>,
    /// The shipping it was paid with; `None` when shipping was included.
    pub shipping_charge: Option<OrderShipping>,
    /// The language the shopper checked out in, a primary subtag (`fr`);
    /// `None` when the browser did not say. The shop's mails about the
    /// order go out in it.
    pub language: Option<String>,
    /// What the shopper paid with, as the provider names it (`card`,
    /// `ideal`); `None` when the provider did not say.
    pub paid_with: Option<String>,
    /// The shopper asked for the shop's news at checkout.
    pub newsletter: bool,
    /// The shopper's IANA time zone, when their browser gave it.
    pub time_zone: Option<String>,
    /// What brought the shopper to the shop, when their checkout said it.
    #[serde(default)]
    pub source: Option<OrderSource>,
    /// The shopper's browser, when their checkout gave it (they allowed
    /// advertising). The host's business, told to no storefront.
    #[serde(skip)]
    pub browser: Option<Browser>,
    /// What the sale cost the shop, when it had said what some of the
    /// goods cost it. The shop's business, told to no storefront.
    #[serde(skip)]
    pub costs: Option<OrderCosts>,
    /// The version of the order those costs were last kept at: an answer
    /// about goods the supplier no longer had that came after it has not
    /// had the costs said again yet. Written by no event of its own.
    #[serde(skip)]
    pub costs_version: Option<u16>,
    /// The checkout offer each of `lines` was priced by, in their order;
    /// empty when none was. The shop's business, told to no storefront.
    #[serde(skip)]
    pub line_offers: Vec<Option<String>>,
    /// What the sale left the shop ([`profit_cents`](Self::profit_cents)),
    /// as the store API tells it to the storefront of a shop that sends an
    /// ad platform its profit as the value of a sale: the one fact of the
    /// costs that travels, and to no other shop's storefront. Written by
    /// no event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion_profit_cents: Option<i64>,
    /// What went back to the shopper, in minor units, all refunds together.
    pub refunded_cents: u64,
    /// The provider's ids of those refunds.
    pub refund_ids: Vec<String>,
    /// Each of those refunds with its amount, in the order they were made:
    /// what a credit note issued later says. The shop's business, not a
    /// storefront's.
    #[serde(skip)]
    pub refunds: Vec<OrderRefund>,
    /// A refund asked for and not recorded yet: the provider may hold it
    /// already. Nothing else happens to the order until it is settled.
    pub pending_refund: Option<PendingRefund>,
    /// The goods its supplier cannot fill, nothing settled about them yet.
    /// The shop's business, not a storefront's: why names the supplier.
    #[serde(skip)]
    pub unfilled: Vec<UnfilledLine>,
    /// The replacements the shopper is offered for goods the supplier no
    /// longer has, and has not answered yet.
    #[serde(default)]
    pub replacement_offers: Vec<ReplacementOffer>,
    /// What was answered to such offers, in the order it was: the product
    /// taken in place, or the money back.
    #[serde(default)]
    pub replacements: Vec<ReplacementAnswer>,
    /// Every one of its goods the supplier was ever found unable to fill,
    /// once each, settled since or not: what a sales report counts. The
    /// shop's business, not a storefront's.
    #[serde(skip)]
    pub missed: Vec<GoodsKey>,
    /// Those of them replacements were ever offered for, once each.
    #[serde(skip)]
    pub offered: Vec<GoodsKey>,
    pub status: OrderStatus,
    /// The parcel number(s), as `Fulfilled` gave them.
    pub tracking: Option<String>,
    /// The carrier's page for the parcel, when the merchant gave one. The
    /// shop shows no other: a parcel's own steps are the order's
    /// (`Shipment`), and a carrier's page would tell where the goods come
    /// from.
    pub tracking_url: Option<String>,
    pub cancel_reason: Option<String>,
    /// Unix seconds of `Placed`.
    pub placed_at: u64,
    pub fulfilled_at: Option<u64>,
    /// Who fulfilled it: a member, or what did it on its own. Not a
    /// storefront's business, so left out of what the store API answers.
    #[serde(skip)]
    pub fulfilled_by: Option<String>,
    pub cancelled_at: Option<u64>,
    /// Unix seconds of the last event.
    pub updated_at: u64,
}

/// Money the merchant collected outside timada.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OutsideSettlement {
    /// What the merchant wrote of how, if anything.
    pub note: Option<String>,
    pub settled_by: String,
    /// Unix seconds.
    pub settled_at: u64,
}

/// The goods of an order that are of one product and variant, named.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GoodsKey {
    pub product_id: String,
    pub variant_id: Option<String>,
}

impl GoodsKey {
    /// Adds the goods of that product and variant to `kept`, once.
    fn keep(kept: &mut Vec<Self>, product_id: &str, variant_id: Option<&str>) {
        let known = kept
            .iter()
            .any(|key| key.product_id == product_id && key.variant_id.as_deref() == variant_id);
        if !known {
            kept.push(Self {
                product_id: product_id.to_owned(),
                variant_id: variant_id.map(str::to_owned),
            });
        }
    }
}

/// What an order counts for in a sales report of what its supplier could
/// not fill ([`OrderState::replacement_tally`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplacementTally {
    /// The goods (a product and variant, however many lines and units) the
    /// supplier could not fill.
    pub unfilled: u32,
    /// Those of them replacements were offered for.
    pub offered: u32,
    /// Those the shopper took another product for.
    pub accepted: u32,
    /// Those the shopper took their money back for.
    pub refunded: u32,
}

/// Goods of an order its supplier cannot fill: every line of that product
/// and variant.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UnfilledLine {
    pub product_id: String,
    pub variant_id: Option<String>,
    /// Why, as the supplier's side told it; empty when a member said so.
    pub reason: String,
    /// Unix seconds they were first told missing.
    pub found_at: u64,
    /// Unix seconds since which nothing is offered for them: when they were
    /// found, or when the offer made for them was taken back. What the time
    /// the shop has to offer something is counted from.
    #[serde(default)]
    pub waiting_since: u64,
}

/// What a paid order waits for with nothing on its way
/// ([`OrderState::unsent`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsent {
    /// Goods its supplier cannot fill, with nothing offered in their place.
    Goods,
    /// The order itself: its supplier was never given it, or refused it.
    Order,
}

impl Unsent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Goods => "goods",
            Self::Order => "order",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "goods" => Some(Self::Goods),
            "order" => Some(Self::Order),
            _ => None,
        }
    }
}

/// What a shopper is offered in place of goods the supplier no longer has.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReplacementOffer {
    /// The lines it is about: those of this product and variant.
    pub product_id: String,
    pub variant_id: Option<String>,
    pub choices: Vec<ReplacementChoice>,
    /// Unix seconds the answer is due before: past it, the order is
    /// cancelled and the hold given back.
    pub answer_before: u64,
    /// Unix seconds.
    pub offered_at: u64,
}

/// How an offer of replacements was answered.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReplacementAnswer {
    /// What the supplier no longer had, as it was sold.
    pub product_id: String,
    pub variant_id: Option<String>,
    pub name: String,
    pub variant_label: Option<String>,
    /// How many of it, all its lines together.
    pub quantity: u32,
    /// What is sent in its place; `None` when the shopper chose their money
    /// back.
    pub accepted: Option<ReplacementChoice>,
    /// What the order is worth less for it, in minor units: never taken from
    /// the card, or, for an answer given once the money was taken (`paid`),
    /// given back to the shopper as a refund.
    pub back_cents: u64,
    /// The answer was given once the order's money was taken: the order's
    /// total stays what was charged, and its invoice what it was.
    #[serde(default)]
    pub paid: bool,
    /// For such an answer, the lines as they were sold and invoiced: what
    /// the documents issued for the exchange take back. The shop's
    /// business, not a storefront's.
    #[serde(skip)]
    pub replaced: Vec<OrderLine>,
    /// For such an answer, what the order's discount code had taken off
    /// those lines, in minor units.
    #[serde(skip)]
    pub replaced_discount_cents: u64,
    /// The shopper answered, from the shop; a member did otherwise.
    pub by_shopper: bool,
    /// Who recorded the answer: the shopper's side, a member, or what
    /// settled an offer nobody answered in time. The shop's business.
    #[serde(skip)]
    pub answered_by: String,
    /// Unix seconds.
    pub answered_at: u64,
    /// The version of the order's stream the answer was written at: what
    /// names the stock the product taken in place took off the shelf
    /// ([`replacement_take_id`](crate::replacement_take_id)).
    #[serde(default)]
    pub version: u16,
}

/// A refund the provider took, as `Refunded` recorded it, and where it
/// stands since.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OrderRefund {
    pub refund_id: String,
    pub amount_cents: u64,
    /// Whether the money went back, is on its way, or never arrived.
    #[serde(default)]
    pub standing: RefundStanding,
    /// Unix seconds it was recorded.
    #[serde(default)]
    pub recorded_at: u64,
    /// The provider's word for why it failed, when it failed and gave one.
    #[serde(default)]
    pub failure: Option<String>,
    /// Unix seconds it was recorded failed.
    #[serde(default)]
    pub failed_at: Option<u64>,
    /// Unix seconds the shop's merchants were mailed that it failed.
    #[serde(default)]
    pub failure_told_at: Option<u64>,
    /// The answer that asked for it, by the version it was written at
    /// ([`ReplacementAnswer::version`]), when one did: the refund is then
    /// for that answer's goods, and its credit note takes back their VAT
    /// rather than a share of every rate's (#1092). `None` for a refund
    /// given as an amount.
    #[serde(default)]
    pub answer: Option<u16>,
    /// How its money reached the shopper after it failed, once it did
    /// ([`RefundStanding::PaidBack`]).
    #[serde(default)]
    pub paid_back: Option<PaidBack>,
    /// The provider's ids of every second refund ever taken as this one
    /// made good, the one that stands (`paid_back`) and any that failed in
    /// turn: refunds the order knows without counting them.
    #[serde(default)]
    pub second_refunds: Vec<String>,
}

/// How the money of a refund that failed reached the shopper after all.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PaidBack {
    /// Unix seconds it was recorded.
    pub at: u64,
    /// Who recorded it: the member who said so, or the dashboard for a
    /// second refund found at the provider.
    pub by: String,
    /// What the member wrote of how the money was sent, when a member
    /// said it was sent another way.
    #[serde(default)]
    pub note: Option<String>,
    /// The provider's id of the second refund that made it good, when one
    /// did.
    #[serde(default)]
    pub refund_id: Option<String>,
    /// That second refund is on its way: the provider holds it and has not
    /// made it yet.
    #[serde(default)]
    pub awaited: bool,
}

/// What a refund found at the provider, which the order does not know,
/// comes to ([`OrderState::read_refund`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefundRead {
    /// The failed refunds it makes good, by id.
    pub makes_good: Vec<String>,
    /// What it gives back beside them: a refund of its own. Nothing for one
    /// that only makes others good.
    pub own_cents: u64,
}

/// Where a refund the provider took stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundStanding {
    /// The provider made it: the money went back.
    #[default]
    Made,
    /// The provider holds it and has not made it yet.
    Awaited,
    /// The provider could not make it: the shopper has nothing of it.
    Failed,
    /// The provider could not make it, and the money reached the shopper
    /// since: sent another way, or by a second refund at the provider
    /// ([`OrderRefund::paid_back`]).
    PaidBack,
}

/// How the provider says a refund stands, as the dashboard reads it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefundProgress {
    /// Made: the money went back.
    Made,
    /// Held by the provider, not made yet.
    Awaited,
    /// Not made, and it will not be: `reason` is the provider's word for
    /// why, when it gave one.
    Failed { reason: Option<String> },
}

/// A refund asked for, under the key the provider is asked with.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingRefund {
    pub payment_id: String,
    pub amount_cents: u64,
    pub idempotency_key: String,
    /// Unix seconds.
    pub requested_at: u64,
    /// The answer that asked for it in its own write, by the version it
    /// was written at; `None` when nothing of the kind did.
    #[serde(default)]
    pub answer: Option<u16>,
}

/// Goods a member bought from the supplier themselves, as they said it
/// ([`OrderState::bought_by_hand`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoughtByHand {
    /// Who said so, and when (unix seconds).
    pub by: String,
    pub at: u64,
    /// The supplier's number for the order, when the member gave one.
    pub supplier_order_id: Option<String>,
    pub note: String,
    /// Where the order to the supplier stood before: what taking it back
    /// returns to.
    pub before: (SupplierOrder, Option<u16>),
}

/// Where ordering an order's goods from its supplier stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SupplierOrder {
    /// Nothing was asked of the supplier.
    #[default]
    None,
    /// The supplier was asked, or is being asked: it may have the order.
    Started,
    /// The supplier surely refused the last order, and no earlier one may
    /// have gone through.
    Refused,
}

/// The money asked of the provider and not answered yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingCapture {
    pub payment_id: String,
    pub amount_cents: u64,
    /// Who asked: a member, the dashboard, or what bought the goods.
    pub requested_by: String,
    /// Unix seconds.
    pub requested_at: u64,
}

/// A cancellation asked for: what `Cancelled` will say once the money is
/// settled.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingCancellation {
    pub reason: String,
    pub requested_by: String,
    /// Unix seconds.
    pub requested_at: u64,
}

impl OrderState {
    /// When the goods arrive, counted from the order, as the shop said when
    /// they were sold.
    pub fn delivery_window(&self) -> Option<timada_catalog::DeliveryDays> {
        timada_catalog::DeliveryDays::window(self.lines.iter().map(|line| line.delivery_days))
    }

    /// What the sale left the shop; negative when it lost money, `None`
    /// when the shop had not said what every line cost it. A refund is not
    /// taken off: it is the order as it was sold.
    pub fn profit_cents(&self) -> Option<i64> {
        self.costs
            .as_ref()?
            .profit_cents(&self.lines, self.total_cents)
    }

    /// What the goods that left the order once its money was taken were
    /// charged, in minor units, their share of the discount taken off:
    /// what the total still holds of them. The total of a paid order stays
    /// what was charged, as its invoice says, and what the shopper took
    /// back for goods that left is a refund; the lines that left are no
    /// longer among its lines.
    pub fn charged_for_goods_gone(&self) -> u64 {
        self.replacements
            .iter()
            .filter(|answer| answer.paid && answer.accepted.is_none())
            .map(|answer| {
                let gross: u64 = answer.replaced.iter().map(OrderLine::amount_cents).sum();
                gross.saturating_sub(answer.replaced_discount_cents)
            })
            .sum()
    }

    /// What each line the order holds left, in their order
    /// ([`OrderCosts::line_profits`]): its share of what the lines it
    /// holds were charged, less what the sale cost. What was charged for
    /// goods that left since ([`charged_for_goods_gone`](Self::charged_for_goods_gone))
    /// is shared between none of them: a line that stays did not earn the
    /// money that went back for another (#1082). `None` when the cost of
    /// one of the lines is not known.
    pub fn line_profits(&self) -> Option<Vec<i64>> {
        self.costs.as_ref()?.line_profits(
            &self.lines,
            self.total_cents
                .saturating_sub(self.charged_for_goods_gone()),
        )
    }

    /// What the sale is worth to an ad platform, in minor units: its
    /// profit for a shop that bids on profit (`profit`), its total
    /// otherwise, and for a sale whose profit is not known (a line with no
    /// cost), so that no sale goes uncounted. A sale that lost money is
    /// worth nothing: the platforms take no negative value.
    pub fn conversion_value_cents(&self, profit: bool) -> u64 {
        let left = self.conversion_profit_cents.or_else(|| self.profit_cents());
        match left {
            Some(left) if profit => left.max(0) as u64,
            _ => self.total_cents,
        }
    }

    /// What was taken and not given back yet: nothing while the payment is
    /// only held. A refund the provider took counts as given back, awaited
    /// or failed alike: a failed one is owed to the shopper another way,
    /// not through the provider again.
    pub fn outstanding_cents(&self) -> u64 {
        self.paid_cents.saturating_sub(self.refunded_cents)
    }

    /// The refund of that id, if the order recorded it.
    pub fn refund(&self, refund_id: &str) -> Option<&OrderRefund> {
        self.refunds
            .iter()
            .find(|refund| refund.refund_id == refund_id)
    }

    /// What a refund of `amount_cents` the order does not know, found at the
    /// provider, gives back. The merchant may have refunded there what a
    /// refund that failed still owes the shopper: of the amount of one of
    /// them, the oldest, or of all of them together, it makes them good and
    /// is no refund of its own.
    ///
    /// The provider gives back no more than was paid. So one of more than
    /// the order has left to give back ([`outstanding_cents`](Self::outstanding_cents))
    /// is of the money of refunds that failed too, whatever its amount (the
    /// whole payment, refunded there once a part failed): it makes good the
    /// ones that account for what is past that, and the rest of it is a
    /// refund of its own.
    ///
    /// Neither while a refund of that amount is asked for through timada:
    /// the one the provider then holds is the one asked for.
    pub fn read_refund(&self, amount_cents: u64) -> RefundRead {
        let own = RefundRead {
            makes_good: Vec::new(),
            own_cents: amount_cents,
        };
        let asked = self
            .pending_refund
            .as_ref()
            .is_some_and(|asked| asked.amount_cents == amount_cents);
        let owed: Vec<(&str, u64)> = self
            .refunds
            .iter()
            .filter(|refund| refund.standing == RefundStanding::Failed)
            .map(|refund| (refund.refund_id.as_str(), refund.amount_cents))
            .collect();
        if asked || owed.is_empty() {
            return own;
        }
        // Each alone, the oldest first, then all of them.
        let candidates = || {
            owed.iter()
                .map(std::slice::from_ref)
                .chain([owed.as_slice()])
        };
        let sum = |refunds: &[(&str, u64)]| refunds.iter().map(|(_, cents)| cents).sum::<u64>();
        let left = self.outstanding_cents();
        candidates()
            .find(|refunds| sum(refunds) == amount_cents)
            .or_else(|| {
                let past = amount_cents.checked_sub(left).filter(|past| *past > 0)?;
                candidates().find(|refunds| (past..amount_cents).contains(&sum(refunds)))
            })
            .map_or(own, |refunds| RefundRead {
                makes_good: refunds.iter().map(|(id, _)| (*id).to_owned()).collect(),
                own_cents: amount_cents - sum(refunds),
            })
    }

    /// Whether the order knows the provider's refund of that id: one it
    /// recorded, or a second refund taken as a failed one made good.
    pub fn knows_refund(&self, refund_id: &str) -> bool {
        self.refund_ids.iter().any(|known| known == refund_id)
            || self.refunds.iter().any(|refund| {
                refund
                    .second_refunds
                    .iter()
                    .any(|second| second == refund_id)
            })
    }

    /// The failed refunds the provider's refund `by_refund_id` made good,
    /// while they stand so.
    pub fn refunds_made_good_by(&self, by_refund_id: &str) -> impl Iterator<Item = &OrderRefund> {
        self.refunds.iter().filter(move |refund| {
            refund
                .paid_back
                .as_ref()
                .is_some_and(|paid| paid.refund_id.as_deref() == Some(by_refund_id))
        })
    }

    /// Whether the provider's refund `by_refund_id`, taken for failed ones
    /// made good, may be told apart as a refund of its own: it is none yet,
    /// and the order has as much left to give back. One of more than that
    /// can only be of the money of refunds that failed.
    pub fn may_tell_apart(&self, by_refund_id: &str) -> bool {
        let made_good: u64 = self
            .refunds_made_good_by(by_refund_id)
            .map(|refund| refund.amount_cents)
            .sum();
        made_good > 0
            && self.refund(by_refund_id).is_none()
            && made_good <= self.outstanding_cents()
    }

    /// Unix seconds since when the order waits for the provider to make a
    /// refund it holds, a second one that makes a failed one good included:
    /// the oldest of those, none when no refund is awaited.
    pub fn refund_awaited_since(&self) -> Option<u64> {
        self.refunds
            .iter()
            .filter_map(|refund| match (&refund.paid_back, refund.standing) {
                (_, RefundStanding::Awaited) => Some(refund.recorded_at),
                (Some(paid), RefundStanding::PaidBack) if paid.awaited => Some(paid.at),
                _ => None,
            })
            .min()
    }

    /// Whether the money was taken, or settled outside timada.
    pub fn is_paid(&self) -> bool {
        self.paid_at.is_some()
    }

    /// Whether the order is kept open: its hold lapsed, nothing taken, while
    /// the supplier may have it, so nobody cancelled it. The merchant settles
    /// it: cancels it, or says the money came in outside timada.
    pub fn is_kept_open(&self) -> bool {
        self.status == OrderStatus::Authorized && self.released_at.is_some() && !self.is_paid()
    }

    /// Whether it went as far as it goes: fulfilled or cancelled.
    pub fn is_settled(&self) -> bool {
        matches!(self.status, OrderStatus::Fulfilled | OrderStatus::Cancelled)
    }

    /// Whether the held money may be asked for now: the payment is held,
    /// nobody asked yet and no cancellation stands.
    pub fn may_capture(&self) -> bool {
        self.status == OrderStatus::Authorized
            && self.pending_capture.is_none()
            && self.pending_cancellation.is_none()
            && self.released_at.is_none()
    }

    /// Whether the money waits for the supplier to have the goods: it is
    /// still held, and a supplier buys some of them.
    pub fn awaits_supplier(&self) -> bool {
        self.status == OrderStatus::Authorized
            && self.supplier.is_some()
            && self.released_at.is_none()
    }

    /// Whether the money is still only held while the supplier may have the
    /// order: were the hold to lapse unnoticed, the shop would have paid
    /// the supplier and the shopper never been charged.
    pub fn hold_at_risk(&self) -> bool {
        self.status == OrderStatus::Authorized
            && !self.is_paid()
            && self.released_at.is_none()
            && self.pending_cancellation.is_none()
            && self.supplier_order == SupplierOrder::Started
    }

    /// Unix seconds the hold on the shopper's card lapses at: what the
    /// provider said, or a card's usual week
    /// ([`HOLD_USUAL_SECS`](crate::HOLD_USUAL_SECS)) after the order.
    pub fn hold_lapses_at(&self) -> u64 {
        self.payment
            .capture_before
            .unwrap_or(self.placed_at.saturating_add(crate::HOLD_USUAL_SECS))
    }

    /// Unix seconds the merchant is to be reminded at that the hold lapses
    /// soon ([`HOLD_REMINDER_BEFORE_SECS`](crate::HOLD_REMINDER_BEFORE_SECS)
    /// before it does), while [`hold_at_risk`](Self::hold_at_risk) and not
    /// reminded yet; `None` otherwise.
    pub fn hold_reminder_due_at(&self) -> Option<u64> {
        (self.hold_at_risk() && self.hold_reminded_at.is_none()).then(|| {
            self.hold_lapses_at()
                .saturating_sub(crate::HOLD_REMINDER_BEFORE_SECS)
        })
    }

    /// Whether the shopper may still cancel it: an order of goods a supplier
    /// buys once it is placed, nothing asked of the supplier (or it surely
    /// refused), and nothing asked of the provider. Its money is only held,
    /// and the hold goes back; or it was taken already through the provider
    /// (a method that cannot hold money takes it when the shopper pays,
    /// #971), and it is refunded. One whose hold went back, settled outside
    /// timada or not, has nothing to give back through the provider.
    pub fn cancellable_by_shopper(&self) -> bool {
        matches!(self.status, OrderStatus::Authorized | OrderStatus::Paid)
            && self.supplier.is_some()
            && self.supplier_order != SupplierOrder::Started
            && self.pending_capture.is_none()
            && self.pending_cancellation.is_none()
            && self.released_at.is_none()
    }

    /// Whether goods of it may still be replaced by others. Either its
    /// money is only held, nothing was asked of the provider, and the
    /// supplier surely has no order for it: nothing was bought, nothing
    /// taken and no invoice issued, and what is sent instead is then all
    /// the order ever says. Or its money was taken through the provider
    /// for goods a supplier sends, and it neither left nor is being
    /// cancelled ([`replaces_paid`](Self::replaces_paid)): what the
    /// supplier closed its order for is replaced, the difference refunded.
    pub fn may_replace(&self) -> bool {
        let held = self.status == OrderStatus::Authorized
            && !self.is_paid()
            && self.supplier_order != SupplierOrder::Started
            && self.pending_capture.is_none()
            && self.released_at.is_none();
        (held || self.replaces_paid()) && self.pending_cancellation.is_none()
    }

    /// Whether goods of it are replaced as those of a paid order are: its
    /// money was taken through the provider (one settled outside timada has
    /// nothing to refund through it), a supplier sends some of its goods,
    /// and it has not left. The order then stays worth what was charged:
    /// a replacement is sent at the price paid, and what the shopper is
    /// owed back goes as a refund.
    pub fn replaces_paid(&self) -> bool {
        self.status == OrderStatus::Paid
            && self.supplier.is_some()
            && self.settled_outside.is_none()
    }

    /// The exchanges of goods it went through once its money was taken, in
    /// the order they were made: each answer that took a product in place
    /// of goods already invoiced, with the product taken. The version an
    /// answer was written at names its two documents (a credit note for
    /// what did not go, an invoice for what was sent).
    pub fn exchanges(&self) -> impl Iterator<Item = (&ReplacementAnswer, &ReplacementChoice)> {
        self.replacements
            .iter()
            .filter(|answer| answer.paid && !answer.replaced.is_empty())
            .filter_map(|answer| Some((answer, answer.accepted.as_ref()?)))
    }

    /// Whether `answer` was given after the order to the supplier begun
    /// last: that order asked for the goods as they stood before it, so
    /// what the shopper took is bought apart, by a purchase of its own. An
    /// answer given before is part of what the supplier is asked for next,
    /// and bought with the rest of the order, once. Whether the money was
    /// taken says nothing of it: an order may be paid before the supplier
    /// has it. Whether that last order went through is for the supplier's
    /// side to say.
    pub fn answered_since_ordered(&self, answer: &ReplacementAnswer) -> bool {
        self.supplier_order_version
            .is_some_and(|begun| begun < answer.version)
    }

    /// Unix seconds the shopper's answer to an offer of replacements made
    /// at `now` is due before. While the money is only held:
    /// [`REPLACEMENT_ANSWER_MARGIN_SECS`](crate::REPLACEMENT_ANSWER_MARGIN_SECS)
    /// ahead of the hold lapsing, so that what they choose can still be
    /// bought and the money taken. Once it is taken: `answer_secs` from
    /// now, the time the shop gives.
    pub fn replacement_answer_before(&self, now: u64, answer_secs: u64) -> u64 {
        if self.replaces_paid() {
            now.saturating_add(answer_secs)
        } else {
            self.hold_lapses_at()
                .saturating_sub(crate::REPLACEMENT_ANSWER_MARGIN_SECS)
        }
    }

    /// What goods worth `gross_cents` at full price were charged, of a paid
    /// order: their share of the order's total less its shipping.
    fn back_of_goods(&self, gross_cents: u64) -> u64 {
        let shipping = self
            .shipping_charge
            .as_ref()
            .map_or(0, |shipping| shipping.amount_cents);
        let charged = self.total_cents.saturating_sub(shipping);
        let full = charged
            + self
                .discount
                .as_ref()
                .map_or(0, |discount| discount.amount_cents);
        share_of(gross_cents, charged, full).min(gross_cents)
    }

    /// What already went back to the shopper for the goods of that product
    /// and variant the order holds, in the answers they went through once
    /// its money was taken: the difference refunded when they were taken
    /// in place of dearer ones, and what went back for those before them.
    /// Read from the answers, newest first: goods answered for are no
    /// longer held, so what an earlier answer gave back for goods of the
    /// same name is not counted against those held now.
    fn given_back_for(&self, product_id: &str, variant_id: Option<&str>) -> u64 {
        let mut held = vec![(product_id, variant_id)];
        let mut back = 0;
        for answer in self.replacements.iter().rev() {
            let answered = (answer.product_id.as_str(), answer.variant_id.as_deref());
            held.retain(|goods| *goods != answered);
            let taken = answer.accepted.as_ref().is_some_and(|taken| {
                held.iter()
                    .any(|(product_id, variant_id)| taken.is(product_id, *variant_id))
            });
            if answer.paid && taken {
                back += answer.back_cents;
                held.push(answered);
            }
        }
        back
    }

    /// What the shopper of a paid order is owed back when the goods of that
    /// product and variant are settled with `choice` sent in their place
    /// (the difference, for a cheaper one) or with none (what they were
    /// charged for them): what the answer refunds. What already went back
    /// for those goods, when they were themselves taken in place of
    /// others, is not given back again: all their answers together never
    /// refund more than the goods were charged. Nothing for an order
    /// whose money is only held, and for goods that are all it holds, which
    /// a cancellation gives back whole.
    pub fn replacement_back_cents(
        &self,
        product_id: &str,
        variant_id: Option<&str>,
        choice: Option<&ReplacementChoice>,
    ) -> u64 {
        if !self.is_paid() || (choice.is_none() && self.is_only(product_id, variant_id)) {
            return 0;
        }
        let lines = || {
            self.lines.iter().filter(|line| {
                line.product_id == product_id && line.variant_id.as_deref() == variant_id
            })
        };
        // At full price: what the goods were sold for, and what is sent in
        // their place is worth of it.
        let gross: u64 = lines().map(OrderLine::amount_cents).sum();
        let kept: u64 = choice.map_or(0, |choice| {
            lines()
                .map(|line| choice.unit_for(line.unit_amount_cents) * u64::from(line.quantity))
                .sum()
        });
        self.back_of_goods(gross)
            .saturating_sub(self.back_of_goods(kept))
            .saturating_sub(self.given_back_for(product_id, variant_id))
            .min(self.outstanding_cents())
    }

    /// What the order is worth, its money only held, once the goods of that
    /// product and variant are settled with `choice` sent in their place or
    /// with none: its discount, then its total. The discount keeps its
    /// share of the goods left, the shipping stays what it was, and the
    /// order is never worth more than it is: nothing more is held on the
    /// card.
    fn held_worth_with(
        &self,
        product_id: &str,
        variant_id: Option<&str>,
        choice: Option<&ReplacementChoice>,
    ) -> (u64, u64) {
        let before = self.subtotal_cents();
        let after: u64 = self
            .lines
            .iter()
            .filter_map(|line| {
                if line.product_id != product_id || line.variant_id.as_deref() != variant_id {
                    return Some(line.amount_cents());
                }
                choice.map(|choice| {
                    choice.unit_for(line.unit_amount_cents) * u64::from(line.quantity)
                })
            })
            .sum();
        let discount = self.discount.as_ref().map_or(0, |discount| {
            share_of(discount.amount_cents, after, before).min(after)
        });
        let shipping = self
            .shipping_charge
            .as_ref()
            .map_or(0, |shipping| shipping.amount_cents);
        (
            discount,
            (after - discount + shipping).min(self.total_cents),
        )
    }

    /// What settling the goods of that product and variant with `choice`
    /// sent in their place, or with none, takes off what the shopper pays:
    /// what an offer tells them, in its mail and on their order's page, and
    /// what the answer then does. While the money is only held, what the
    /// order is worth less, its discount code keeping its share of the
    /// goods left; once it is taken, what is refunded
    /// ([`replacement_back_cents`](Self::replacement_back_cents)). Nothing
    /// for goods that are all the order holds and leave it: the order is
    /// cancelled whole.
    pub fn replacement_less_cents(
        &self,
        product_id: &str,
        variant_id: Option<&str>,
        choice: Option<&ReplacementChoice>,
    ) -> u64 {
        if self.is_paid() {
            return self.replacement_back_cents(product_id, variant_id, choice);
        }
        if choice.is_none() && self.is_only(product_id, variant_id) {
            return 0;
        }
        self.total_cents - self.held_worth_with(product_id, variant_id, choice).1
    }

    /// The offer standing for the lines of that product and variant.
    pub fn replacement_offer(
        &self,
        product_id: &str,
        variant_id: Option<&str>,
    ) -> Option<&ReplacementOffer> {
        self.replacement_offers.iter().find(|offer| {
            offer.product_id == product_id && offer.variant_id.as_deref() == variant_id
        })
    }

    /// What the order counts for in a sales report of what its supplier
    /// could not fill.
    pub fn replacement_tally(&self) -> ReplacementTally {
        let answered = |accepted: bool| {
            self.replacements
                .iter()
                .filter(|answer| answer.accepted.is_some() == accepted)
                .count() as u32
        };
        ReplacementTally {
            unfilled: self.missed.len() as u32,
            offered: self.offered.len() as u32,
            accepted: answered(true),
            refunded: answered(false),
        }
    }

    /// How many of its goods the supplier cannot fill while nothing is
    /// offered for them: what still wants replacements proposed. `0` once
    /// goods may no longer be replaced.
    pub fn replacements_wanted(&self) -> u32 {
        if !self.may_replace() {
            return 0;
        }
        self.unfilled
            .iter()
            .filter(|line| {
                self.replacement_offer(&line.product_id, line.variant_id.as_deref())
                    .is_none()
            })
            .count() as u32
    }

    /// Unix seconds the first answer still awaited is due before; `None`
    /// when no offer waits, or the order is no longer one to answer for.
    pub fn replacement_due_at(&self) -> Option<u64> {
        if !self.may_replace() {
            return None;
        }
        self.replacement_offers
            .iter()
            .map(|offer| offer.answer_before)
            .min()
    }

    /// Since when (unix seconds) the paid order waits for the shop to offer
    /// something in place of `line`: since the goods were found missing, or
    /// their offer taken back, and not before the money was taken. Goods of
    /// an order whose money was only held could wait for days, and the shop
    /// has its own once the shopper paid.
    pub fn missing_since(&self, line: &UnfilledLine) -> u64 {
        line.waiting_since.max(self.paid_at.unwrap_or(0))
    }

    /// What the order waits for with nothing on its way, its money taken,
    /// and since when (unix seconds): `None` for any other order. The
    /// shopper paid and nobody is sending them anything, so it does not
    /// stay so for ever: past the time the shop gives, counted from then,
    /// the money goes back ([`unsent_due_at`](Self::unsent_due_at)).
    ///
    /// Either goods its supplier cannot fill have nothing offered in their
    /// place ([`Unsent::Goods`]), since the first of them was found, or its
    /// offer taken back ([`missing_since`](Self::missing_since)). Or, nothing of it being missing or offered, its
    /// supplier holds no order for it ([`Unsent::Order`]: never asked, or
    /// it refused), since the money was taken, the supplier last said no,
    /// or the shopper last answered an offer, whichever came last. An order
    /// whose shopper is choosing waits on their answer instead
    /// ([`replacement_due_at`](Self::replacement_due_at)), and one the
    /// supplier may have is the supplier's to send.
    ///
    /// Only an order whose goods are replaced as a paid order's are
    /// ([`replaces_paid`](Self::replaces_paid)): one whose money is only
    /// held ends with its hold, and one settled outside timada has nothing
    /// to give back through the provider.
    pub fn unsent(&self) -> Option<(Unsent, u64)> {
        if !self.replaces_paid() || !self.may_replace() {
            return None;
        }
        let goods = self
            .unfilled
            .iter()
            .filter(|line| {
                self.replacement_offer(&line.product_id, line.variant_id.as_deref())
                    .is_none()
            })
            .map(|line| self.missing_since(line))
            .min();
        if let Some(since) = goods {
            return Some((Unsent::Goods, since));
        }
        if !self.unfilled.is_empty()
            || !self.replacement_offers.is_empty()
            || self.supplier_order == SupplierOrder::Started
        {
            return None;
        }
        let since = self
            .paid_at?
            .max(self.supplier_none_at.unwrap_or(0))
            .max(self.replacements.last().map_or(0, |last| last.answered_at));
        Some((Unsent::Order, since))
    }

    /// Unix seconds an order that waits with nothing on its way
    /// ([`unsent`](Self::unsent)) is settled at on its own, the shop giving
    /// `wait_secs` to do something about it: the goods nobody sends are
    /// refunded, or the order cancelled and refunded when nothing of it was
    /// ordered. `None` for an order that does not wait so.
    pub fn unsent_due_at(&self, wait_secs: u64) -> Option<u64> {
        self.unsent()
            .map(|(_, since)| since.saturating_add(wait_secs))
    }

    /// Unix seconds the merchants are to be told at that the order waits
    /// with nothing on its way, while it does and they were not told of it
    /// yet; `None` otherwise. Goods found missing and an order the supplier
    /// refused are told at once, and again when more goods are found
    /// missing; an order nobody gave the supplier is told once it waited
    /// [`UNSENT_NOTICE_AFTER_SECS`](crate::UNSENT_NOTICE_AFTER_SECS), the
    /// time a shop that places its orders itself is left to do it.
    pub fn unsent_notice_due_at(&self) -> Option<u64> {
        let at = match self.unsent()? {
            (Unsent::Goods, _) => self
                .unfilled
                .iter()
                .filter(|line| {
                    self.replacement_offer(&line.product_id, line.variant_id.as_deref())
                        .is_none()
                })
                .map(|line| line.found_at)
                .max()?,
            (Unsent::Order, since) if self.supplier_refused_at.is_some() => since,
            (Unsent::Order, since) => since.saturating_add(crate::UNSENT_NOTICE_AFTER_SECS),
        };
        self.unsent_told_at
            .is_none_or(|told| told < at)
            .then_some(at)
    }

    /// Whether it may be marked as left, for what its supplier will not
    /// send: not while the shopper is choosing a replacement
    /// (`ReplacementPending`), nor while goods are told missing with nothing
    /// settled for them (`GoodsMissing`). An order that left is one whose
    /// goods are no longer replaced: the answer would be refused, and the
    /// refund promised past the time to answer never made. An order whose
    /// goods are not replaced anyway (settled outside timada) leaves as
    /// before.
    pub fn may_leave(&self) -> Result<(), crate::OrderError> {
        if !self.may_replace() {
            return Ok(());
        }
        if !self.replacement_offers.is_empty() {
            return Err(crate::OrderError::ReplacementPending);
        }
        if !self.unfilled.is_empty() {
            return Err(crate::OrderError::GoodsMissing);
        }
        Ok(())
    }

    /// Whether its goods may be ordered from the supplier at `now` (unix
    /// seconds): the order neither left, nor is cancelled or being so, no
    /// offer of replacements waits for the shopper, no member said they
    /// bought the goods by hand (placed from here too, they are bought
    /// twice), and a payment only held still holds for long enough
    /// ([`HOLD_MARGIN_SECS`](crate::HOLD_MARGIN_SECS)) to be taken after.
    pub fn may_order_from_supplier(&self, now: u64) -> Result<(), crate::OrderError> {
        use crate::OrderError;
        match self.status {
            OrderStatus::Cancelled => return Err(OrderError::OrderCancelled),
            OrderStatus::Fulfilled => return Err(OrderError::OrderFulfilled),
            OrderStatus::Authorized | OrderStatus::Paid => {}
        }
        if self.released_at.is_some() {
            return Err(OrderError::OrderCancelled);
        }
        if self.pending_cancellation.is_some() {
            return Err(OrderError::CancellationPending);
        }
        if !self.replacement_offers.is_empty() {
            return Err(OrderError::ReplacementPending);
        }
        if self.bought_by_hand.is_some() {
            return Err(OrderError::BoughtByHand);
        }
        let lapsing = self
            .payment
            .capture_before
            .is_some_and(|before| now.saturating_add(crate::HOLD_MARGIN_SECS) >= before);
        if !self.is_paid() && lapsing {
            return Err(OrderError::HoldExpiring);
        }
        Ok(())
    }

    /// Whether a member may say its goods were bought from the supplier by
    /// hand: the order neither left, nor is cancelled or being so, no offer
    /// of replacements waits for the shopper (what they take is not what
    /// was bought), and nothing here placed it or is placing it: an order
    /// the supplier was asked for from here is the supplier's to tell.
    /// Said again over the same purchase, to correct its number or its
    /// note, is allowed. A hold about to lapse refuses nothing: the goods
    /// are bought already.
    pub fn may_say_bought_by_hand(&self) -> Result<(), crate::OrderError> {
        use crate::OrderError;
        match self.status {
            OrderStatus::Cancelled => return Err(OrderError::OrderCancelled),
            OrderStatus::Fulfilled => return Err(OrderError::OrderFulfilled),
            OrderStatus::Authorized | OrderStatus::Paid => {}
        }
        if self.released_at.is_some() {
            return Err(OrderError::OrderCancelled);
        }
        if self.pending_cancellation.is_some() {
            return Err(OrderError::CancellationPending);
        }
        if !self.replacement_offers.is_empty() {
            return Err(OrderError::ReplacementPending);
        }
        if self.supplier_attempt_open
            || (self.supplier_order == SupplierOrder::Started && self.bought_by_hand.is_none())
        {
            return Err(OrderError::PlacedFromHere);
        }
        Ok(())
    }

    /// Where the money stands, as the read model stores it: `held`,
    /// `capturing` (asked of the provider), `capture_failed`, `paid`,
    /// `settled_outside` (paid, nothing through the provider) or `released`.
    pub fn payment_state(&self) -> &'static str {
        if self.settled_outside.is_some() {
            "settled_outside"
        } else if self.is_paid() {
            "paid"
        } else if self.released_at.is_some() {
            "released"
        } else if self.pending_capture.is_some() {
            "capturing"
        } else if self.capture_failure.is_some() {
            "capture_failed"
        } else {
            "held"
        }
    }

    /// How many items, all lines together.
    pub fn item_count(&self) -> u32 {
        self.lines.iter().map(|line| line.quantity).sum()
    }

    /// What the lines add up to, before any discount.
    pub fn subtotal_cents(&self) -> u64 {
        self.lines.iter().map(OrderLine::amount_cents).sum()
    }

    /// Where the order is billed: its billing address, or else where it goes.
    pub fn billing_address(&self) -> &ShippingAddress {
        self.billing.as_ref().unwrap_or(&self.shipping)
    }
}

pub fn order_projection<E: Executor>() -> Projection<E, OrderState> {
    Projection::new::<crate::aggregator::Order>()
        .handler(on_placed())
        .handler(on_capture_requested())
        .handler(on_paid())
        .handler(on_capture_failed())
        .handler(on_cancellation_requested())
        .handler(on_payment_released())
        .handler(on_supplier_order_started())
        .handler(on_supplier_order_refused())
        .handler(on_supplier_order_uncertain())
        .handler(on_supplier_order_ruled_out())
        .handler(on_supplier_order_bought_by_hand())
        .handler(on_supplier_order_by_hand_taken_back())
        .handler(on_fulfilled())
        .handler(on_cancelled())
        .handler(on_refund_requested())
        .handler(on_refunded())
        .handler(on_refund_awaited())
        .handler(on_refund_confirmed())
        .handler(on_refund_failed())
        .handler(on_refund_failure_told())
        .handler(on_refund_paid_back())
        .handler(on_refund_told_apart())
        .handler(on_refund_made_good())
        .handler(on_discounted())
        .handler(on_billing_address_set())
        .handler(on_shipping_charged())
        .handler(on_language_set())
        .handler(on_paid_with())
        .handler(on_newsletter_opt_in_set())
        .handler(on_time_zone_set())
        .handler(on_source_set())
        .handler(on_costs_kept())
        .handler(on_offers_taken())
        .handler(on_browser_set())
        .handler(on_hold_lapse_reminded())
        .handler(on_settled_outside())
        .handler(on_invoicing_failed())
        .handler(on_invoicing_requested())
        .handler(on_line_unfilled())
        .handler(on_replacement_offered())
        .handler(on_replacement_withdrawn())
        .handler(on_replacement_accepted())
        .handler(on_replacement_declined())
        .handler(on_unsent_goods_told())
        .strict()
}

#[evento::handler]
async fn on_placed(event: Event<Placed>, order: &mut OrderState) -> anyhow::Result<()> {
    order.id = event.aggregate_id.to_owned();
    order.reference = event.data.reference.to_owned();
    order.cart_id = event.data.cart_id.to_owned();
    order.email = event.data.email.to_owned();
    order.shipping = event.data.shipping.to_owned();
    order.note = event.data.note.to_owned();
    order.lines = event.data.lines.to_owned();
    order.currency = event.data.currency.to_owned();
    order.total_cents = event.data.total_cents;
    order.payment = event.data.payment.to_owned();
    order.supplier = event.data.supplier.to_owned();
    order.status = OrderStatus::Authorized;
    order.placed_at = event.timestamp;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_capture_requested(
    event: Event<CaptureRequested>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.pending_capture = Some(PendingCapture {
        payment_id: event.data.payment_id.to_owned(),
        amount_cents: event.data.amount_cents,
        requested_by: event.data.requested_by.to_owned(),
        requested_at: event.timestamp,
    });
    order.capture_failure = None;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_paid(event: Event<Paid>, order: &mut OrderState) -> anyhow::Result<()> {
    if order.status == OrderStatus::Authorized {
        order.status = OrderStatus::Paid;
    }
    order.paid_cents = event.data.amount_cents;
    order.paid_at = Some(event.timestamp);
    // Taken (through the provider's own pages, an offer standing): what is
    // sent is what was paid for, and nothing is left to choose.
    order.replacement_offers.clear();
    order.pending_capture = None;
    order.capture_failure = None;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_capture_failed(
    event: Event<CaptureFailed>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.pending_capture = None;
    order.capture_failure = Some(event.data.reason.to_owned());
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_cancellation_requested(
    event: Event<CancellationRequested>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.pending_cancellation = Some(PendingCancellation {
        reason: event.data.reason.to_owned(),
        requested_by: event.data.requested_by.to_owned(),
        requested_at: event.timestamp,
    });
    // Nothing is left to choose in an order being cancelled.
    order.replacement_offers.clear();
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_supplier_order_started(
    event: Event<SupplierOrderStarted>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    // The one begun before never said how it went: it may be there.
    if order.supplier_attempt_open {
        order.supplier_uncertain = true;
        order.supplier_uncertain_at = Some(event.timestamp);
    } else {
        // Asked again: what it could not fill before is for it to say
        // again, whether the money was taken or not (an order may be paid
        // before the supplier has it). Not so after an order it may have
        // taken: what was told missing since is what it closed that order
        // for, and stays missing until settled.
        order.unfilled.clear();
    }
    order.supplier_order = SupplierOrder::Started;
    order.supplier_attempt_open = true;
    order.supplier_order_version = Some(event.version);
    order.supplier_refused_at = None;
    // Asked from here all the same (the command refuses it): what a
    // member bought by hand is no longer all the supplier holds for it.
    order.bought_by_hand = None;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_supplier_order_refused(
    event: Event<SupplierOrderRefused>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    // An earlier order that may have gone through keeps the fence.
    if !order.supplier_uncertain {
        order.supplier_order = SupplierOrder::Refused;
        order.supplier_none_at = Some(event.timestamp);
        order.supplier_refused_at = Some(event.timestamp);
    }
    order.supplier_attempt_open = false;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_supplier_order_uncertain(
    event: Event<SupplierOrderUncertain>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.supplier_order = SupplierOrder::Started;
    order.supplier_uncertain = true;
    order.supplier_uncertain_at = Some(event.timestamp);
    order.supplier_attempt_open = false;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_supplier_order_ruled_out(
    event: Event<SupplierOrderRuledOut>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.supplier_order = SupplierOrder::Refused;
    order.supplier_none_at = Some(event.timestamp);
    order.supplier_uncertain = false;
    order.supplier_uncertain_at = None;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_supplier_order_bought_by_hand(
    event: Event<SupplierOrderBoughtByHand>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    // Said again over the same purchase: where it stood before stays.
    let before = match order.bought_by_hand.take() {
        Some(said) => said.before,
        None => (order.supplier_order, order.supplier_order_version),
    };
    // As an order begun from here: what the supplier could not fill before
    // is for the member to say again, who bought the order as it stands.
    order.unfilled.clear();
    order.supplier_order = SupplierOrder::Started;
    order.supplier_attempt_open = false;
    order.supplier_order_version = Some(event.version);
    order.supplier_refused_at = None;
    order.bought_by_hand = Some(BoughtByHand {
        by: event.data.said_by.clone(),
        at: event.timestamp,
        supplier_order_id: event.data.supplier_order_id.clone(),
        note: event.data.note.clone(),
        before,
    });
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_supplier_order_by_hand_taken_back(
    event: Event<SupplierOrderByHandTakenBack>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    if let Some(said) = order.bought_by_hand.take() {
        (order.supplier_order, order.supplier_order_version) = said.before;
        // The shop's time to place it counts again from now.
        order.supplier_none_at = Some(event.timestamp);
    }
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_payment_released(
    event: Event<PaymentReleased>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.released_at = Some(event.timestamp);
    order.pending_capture = None;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_hold_lapse_reminded(
    event: Event<HoldLapseReminded>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.hold_reminded_at = Some(event.timestamp);
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_settled_outside(
    event: Event<SettledOutside>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    if order.status == OrderStatus::Authorized {
        order.status = OrderStatus::Paid;
    }
    // Nothing went through the provider: `paid_cents` stays what it took.
    order.paid_at = Some(event.timestamp);
    order.pending_capture = None;
    order.capture_failure = None;
    order.settled_outside = Some(OutsideSettlement {
        note: event.data.note.to_owned(),
        settled_by: event.data.settled_by.to_owned(),
        settled_at: event.timestamp,
    });
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_invoicing_failed(
    event: Event<InvoicingFailed>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.invoicing_failure = Some(event.data.reason.to_owned());
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_invoicing_requested(
    event: Event<InvoicingRequested>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.invoicing_failure = None;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_discounted(event: Event<Discounted>, order: &mut OrderState) -> anyhow::Result<()> {
    order.discount = Some(OrderDiscount {
        discount_id: event.data.discount_id.to_owned(),
        code: event.data.code.to_owned(),
        subtotal_cents: event.data.subtotal_cents,
        amount_cents: event.data.amount_cents,
    });
    Ok(())
}

#[evento::handler]
async fn on_billing_address_set(
    event: Event<BillingAddressSet>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.billing = Some(event.data.billing.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_shipping_charged(
    event: Event<ShippingCharged>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.shipping_charge = Some(OrderShipping {
        method_id: event.data.method_id.to_owned(),
        name: event.data.name.to_owned(),
        amount_cents: event.data.amount_cents,
    });
    Ok(())
}

#[evento::handler]
async fn on_browser_set(event: Event<BrowserSet>, order: &mut OrderState) -> anyhow::Result<()> {
    order.browser = Some(event.data.browser.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_costs_kept(event: Event<CostsKept>, order: &mut OrderState) -> anyhow::Result<()> {
    order.costs = Some(event.data.costs.to_owned());
    order.costs_version = Some(event.version);
    Ok(())
}

#[evento::handler]
async fn on_offers_taken(event: Event<OffersTaken>, order: &mut OrderState) -> anyhow::Result<()> {
    order.line_offers = event.data.offers.to_owned();
    Ok(())
}

#[evento::handler]
async fn on_source_set(event: Event<SourceSet>, order: &mut OrderState) -> anyhow::Result<()> {
    order.source = Some(event.data.source.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_time_zone_set(event: Event<TimeZoneSet>, order: &mut OrderState) -> anyhow::Result<()> {
    order.time_zone = Some(event.data.time_zone.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_paid_with(event: Event<PaidWith>, order: &mut OrderState) -> anyhow::Result<()> {
    order.paid_with = Some(event.data.method.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_language_set(event: Event<LanguageSet>, order: &mut OrderState) -> anyhow::Result<()> {
    order.language = Some(event.data.language.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_newsletter_opt_in_set(
    _event: Event<NewsletterOptInSet>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.newsletter = true;
    Ok(())
}

#[evento::handler]
async fn on_refunded(event: Event<Refunded>, order: &mut OrderState) -> anyhow::Result<()> {
    order.refunded_cents += event.data.amount_cents;
    order.refund_ids.push(event.data.refund_id.to_owned());
    // The refund an answer asked for, given back as asked: it is for that
    // answer's goods. Any other (another amount, made at the provider) is
    // a refund of the order.
    let answer = order
        .pending_refund
        .as_ref()
        .filter(|asked| asked.amount_cents == event.data.amount_cents)
        .and_then(|asked| asked.answer);
    order.refunds.push(OrderRefund {
        refund_id: event.data.refund_id.to_owned(),
        amount_cents: event.data.amount_cents,
        recorded_at: event.timestamp,
        answer,
        ..OrderRefund::default()
    });
    // Whatever was asked for is settled by what the provider gave back.
    order.pending_refund = None;
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_refund_awaited(
    event: Event<RefundAwaited>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_mut(order, &event.data.refund_id)
        && refund.standing == RefundStanding::Made
    {
        refund.standing = RefundStanding::Awaited;
    }
    for paid in paid_back_by(order, &event.data.refund_id) {
        paid.awaited = true;
    }
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_refund_confirmed(
    event: Event<RefundConfirmed>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_mut(order, &event.data.refund_id)
        && refund.standing == RefundStanding::Awaited
    {
        refund.standing = RefundStanding::Made;
    }
    for paid in paid_back_by(order, &event.data.refund_id) {
        paid.awaited = false;
    }
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_refund_failed(
    event: Event<RefundFailed>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_mut(order, &event.data.refund_id) {
        // The second refund that made it good failed in turn: the shopper
        // is owed it again, and the merchants are told again.
        if refund.standing == RefundStanding::PaidBack {
            refund.paid_back = None;
            refund.failure_told_at = None;
        }
        refund.standing = RefundStanding::Failed;
        refund.failure = event.data.reason.to_owned();
        refund.failed_at = Some(event.timestamp);
    }
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_refund_failure_told(
    event: Event<RefundFailureTold>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_mut(order, &event.data.refund_id) {
        refund.failure_told_at = Some(event.timestamp);
    }
    Ok(())
}

#[evento::handler]
async fn on_refund_paid_back(
    event: Event<RefundPaidBack>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_mut(order, &event.data.refund_id)
        && refund.standing == RefundStanding::Failed
    {
        refund.standing = RefundStanding::PaidBack;
        refund.paid_back = Some(PaidBack {
            at: event.timestamp,
            by: event.data.paid_back_by.to_owned(),
            note: Some(event.data.note.to_owned()),
            refund_id: None,
            awaited: false,
        });
    }
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_refund_made_good(
    event: Event<RefundMadeGood>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    if let Some(refund) = refund_mut(order, &event.data.refund_id) {
        // Known from now on, so it is never taken for a refund of its own;
        // it adds nothing to what the order counts as given back.
        refund
            .second_refunds
            .push(event.data.by_refund_id.to_owned());
        if refund.standing != RefundStanding::Failed {
            return Ok(());
        }
        refund.standing = RefundStanding::PaidBack;
        refund.paid_back = Some(PaidBack {
            at: event.timestamp,
            by: event.data.made_good_by.to_owned(),
            note: None,
            refund_id: Some(event.data.by_refund_id.to_owned()),
            awaited: false,
        });
    }
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_refund_told_apart(
    event: Event<RefundToldApart>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    let by = &event.data.by_refund_id;
    for refund in &mut order.refunds {
        let made_good = refund
            .paid_back
            .as_ref()
            .is_some_and(|paid| paid.refund_id.as_ref() == Some(by));
        if made_good {
            // Owed again. The merchants were told when it failed, and the
            // member who says so knows.
            refund.paid_back = None;
            refund.standing = RefundStanding::Failed;
            refund.second_refunds.retain(|second| second != by);
        }
    }
    order.updated_at = event.timestamp;
    Ok(())
}

/// How the failed refunds the provider's refund `by_refund_id` made good
/// were paid back.
fn paid_back_by<'a>(
    order: &'a mut OrderState,
    by_refund_id: &'a str,
) -> impl Iterator<Item = &'a mut PaidBack> {
    order
        .refunds
        .iter_mut()
        .filter_map(|refund| refund.paid_back.as_mut())
        .filter(move |paid| paid.refund_id.as_deref() == Some(by_refund_id))
}

/// The refund of that id as the order recorded it.
fn refund_mut<'a>(order: &'a mut OrderState, refund_id: &str) -> Option<&'a mut OrderRefund> {
    order
        .refunds
        .iter_mut()
        .find(|refund| refund.refund_id == refund_id)
}

#[evento::handler]
async fn on_refund_requested(
    event: Event<RefundRequested>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    // An answer to an offer of replacements writes the refund it asks for
    // right after itself, in the same write, for what it says goes back.
    // A refund a member asks for next, after an answer that asked for
    // none, is not that answer's.
    let answer = order
        .replacements
        .last()
        .filter(|answer| {
            answer.paid
                && answer.back_cents == event.data.amount_cents
                && answer.version.checked_add(1) == Some(event.version)
        })
        .map(|answer| answer.version);
    order.pending_refund = Some(PendingRefund {
        payment_id: event.data.payment_id.to_owned(),
        amount_cents: event.data.amount_cents,
        idempotency_key: event.data.idempotency_key.to_owned(),
        requested_at: event.timestamp,
        answer,
    });
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_fulfilled(event: Event<Fulfilled>, order: &mut OrderState) -> anyhow::Result<()> {
    order.status = OrderStatus::Fulfilled;
    order.tracking = event.data.tracking.to_owned();
    order.tracking_url = event.data.tracking_url.to_owned();
    order.fulfilled_at = Some(event.timestamp);
    order.fulfilled_by = Some(event.data.fulfilled_by.to_owned());
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_cancelled(event: Event<Cancelled>, order: &mut OrderState) -> anyhow::Result<()> {
    order.status = OrderStatus::Cancelled;
    order.pending_cancellation = None;
    order.replacement_offers.clear();
    order.cancel_reason = Some(event.data.reason.to_owned());
    order.cancelled_at = Some(event.timestamp);
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_line_unfilled(
    event: Event<LineUnfilled>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    let variant_id = event.data.variant_id.as_deref();
    // Told again, for another reason: missing since it was first told.
    let since = order
        .unfilled
        .iter()
        .find(|line| {
            line.product_id == event.data.product_id && line.variant_id.as_deref() == variant_id
        })
        .map(|line| (line.found_at, line.waiting_since));
    let (found_at, waiting_since) = since.unwrap_or((event.timestamp, event.timestamp));
    order.unfilled.retain(|line| {
        !(line.product_id == event.data.product_id && line.variant_id.as_deref() == variant_id)
    });
    order.unfilled.push(UnfilledLine {
        product_id: event.data.product_id.to_owned(),
        variant_id: event.data.variant_id.to_owned(),
        reason: event.data.reason.to_owned(),
        found_at,
        waiting_since,
    });
    GoodsKey::keep(&mut order.missed, &event.data.product_id, variant_id);
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_replacement_offered(
    event: Event<ReplacementOffered>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    let variant_id = event.data.variant_id.as_deref();
    order.replacement_offers.retain(|offer| {
        !(offer.product_id == event.data.product_id && offer.variant_id.as_deref() == variant_id)
    });
    order.replacement_offers.push(ReplacementOffer {
        product_id: event.data.product_id.to_owned(),
        variant_id: event.data.variant_id.to_owned(),
        choices: event.data.choices.to_owned(),
        answer_before: event.data.answer_before,
        offered_at: event.timestamp,
    });
    GoodsKey::keep(&mut order.missed, &event.data.product_id, variant_id);
    GoodsKey::keep(&mut order.offered, &event.data.product_id, variant_id);
    // Offered by a member for goods nobody had said were missing: they are.
    if !order.unfilled.iter().any(|line| {
        line.product_id == event.data.product_id && line.variant_id.as_deref() == variant_id
    }) {
        order.unfilled.push(UnfilledLine {
            product_id: event.data.product_id.to_owned(),
            variant_id: event.data.variant_id.to_owned(),
            reason: String::new(),
            found_at: event.timestamp,
            waiting_since: event.timestamp,
        });
    }
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_replacement_withdrawn(
    event: Event<ReplacementWithdrawn>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    let variant_id = event.data.variant_id.as_deref();
    order.replacement_offers.retain(|offer| {
        !(offer.product_id == event.data.product_id && offer.variant_id.as_deref() == variant_id)
    });
    // Nothing is offered for them again: the shop's time to offer
    // something starts over.
    for line in order.unfilled.iter_mut().filter(|line| {
        line.product_id == event.data.product_id && line.variant_id.as_deref() == variant_id
    }) {
        line.waiting_since = event.timestamp;
    }
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_unsent_goods_told(
    event: Event<UnsentGoodsTold>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.unsent_told_at = Some(event.timestamp);
    order.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_replacement_accepted(
    event: Event<ReplacementAccepted>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.answer_replacement(
        &event.data.product_id,
        event.data.variant_id.as_deref(),
        Some(&event.data.choice),
        &event.data.accepted_by,
        event.timestamp,
        event.version,
    );
    Ok(())
}

#[evento::handler]
async fn on_replacement_declined(
    event: Event<ReplacementDeclined>,
    order: &mut OrderState,
) -> anyhow::Result<()> {
    order.answer_replacement(
        &event.data.product_id,
        event.data.variant_id.as_deref(),
        None,
        &event.data.declined_by,
        event.timestamp,
        event.version,
    );
    Ok(())
}

impl OrderState {
    /// Whether every line of the order is of that product and variant: the
    /// shopper who takes their money back for them leaves nothing in it.
    pub fn is_only(&self, product_id: &str, variant_id: Option<&str>) -> bool {
        self.lines
            .iter()
            .all(|line| line.product_id == product_id && line.variant_id.as_deref() == variant_id)
    }

    /// Settles the goods of that product and variant the supplier no longer
    /// has, at `at`: `choice` is sent in their place, line for line, or
    /// they leave the order (`None`), unless they are all of it, which is
    /// then cancelled whole and keeps its lines. The discount keeps its
    /// share of the goods, and the order, and its payment while it is only
    /// held, are worth what is left.
    ///
    /// Once the money is taken the order stays worth what was charged, as
    /// its invoice says: `choice` is sent at the price paid for what it
    /// replaces, and what the shopper is owed back (the difference for a
    /// cheaper one, what the goods were charged when they leave) is the
    /// answer's `back_cents`, refunded like any refund.
    fn answer_replacement(
        &mut self,
        product_id: &str,
        variant_id: Option<&str>,
        choice: Option<&ReplacementChoice>,
        answered_by: &str,
        at: u64,
        version: u16,
    ) {
        let by_shopper = answered_by == crate::STOREFRONT_ACTOR;
        let is = |line: &OrderLine| {
            line.product_id == product_id && line.variant_id.as_deref() == variant_id
        };
        self.replacement_offers.retain(|offer| {
            !(offer.product_id == product_id && offer.variant_id.as_deref() == variant_id)
        });
        self.unfilled.retain(|line| {
            !(line.product_id == product_id && line.variant_id.as_deref() == variant_id)
        });
        self.updated_at = at;
        let Some(first) = self.lines.iter().find(|line| is(line)).cloned() else {
            return;
        };
        let quantity = self
            .lines
            .iter()
            .filter(|line| is(line))
            .map(|line| line.quantity)
            .sum();
        let mut answer = ReplacementAnswer {
            product_id: first.product_id,
            variant_id: first.variant_id,
            name: first.name,
            variant_label: first.variant_label,
            quantity,
            accepted: choice.cloned(),
            back_cents: 0,
            by_shopper,
            answered_by: answered_by.to_owned(),
            paid: false,
            replaced: Vec::new(),
            replaced_discount_cents: 0,
            answered_at: at,
            version,
        };
        let whole = choice.is_none() && self.is_only(product_id, variant_id);
        answer.paid = self.is_paid();
        if whole {
            // Cancelled whole: what goes back is the cancellation's to say.
            self.replacements.push(answer);
            return;
        }
        let paid = answer.paid;
        if paid {
            // Worked out on the order as it stands, before its lines move.
            answer.back_cents = self.replacement_back_cents(product_id, variant_id, choice);
            answer.replaced = self.lines.iter().filter(|line| is(line)).cloned().collect();
            let gross: u64 = answer.replaced.iter().map(OrderLine::amount_cents).sum();
            answer.replaced_discount_cents = gross - self.back_of_goods(gross);
        }
        // Worked out on the order as it stands too: what the offer told.
        let (discount_cents, total) = self.held_worth_with(product_id, variant_id, choice);
        let costed = self
            .costs
            .as_ref()
            .is_some_and(|costs| costs.unit_costs.len() == self.lines.len());
        let offered = self.line_offers.len() == self.lines.len();
        let mut n = 0;
        while n < self.lines.len() {
            if !is(&self.lines[n]) {
                n += 1;
                continue;
            }
            match choice {
                Some(choice) => {
                    let paid_cents = self.lines[n].unit_amount_cents;
                    self.lines[n] = choice.in_place_of(&self.lines[n]);
                    if paid {
                        // Sent at the price paid: the difference is refunded.
                        self.lines[n].unit_amount_cents = paid_cents;
                    }
                    if costed && let Some(costs) = self.costs.as_mut() {
                        costs.unit_costs[n] = choice.unit_cost_cents;
                    }
                    // Priced as the choice is, by no checkout offer.
                    if offered {
                        self.line_offers[n] = None;
                    }
                    n += 1;
                }
                None => {
                    self.lines.remove(n);
                    if costed && let Some(costs) = self.costs.as_mut() {
                        costs.unit_costs.remove(n);
                    }
                    if offered {
                        self.line_offers.remove(n);
                    }
                }
            }
        }
        if paid {
            // Worth what was charged, discount and all: only the goods moved.
            self.replacements.push(answer);
            return;
        }
        let after = self.subtotal_cents();
        if let Some(discount) = self.discount.as_mut() {
            discount.amount_cents = discount_cents;
            discount.subtotal_cents = after;
        }
        answer.back_cents = self.total_cents - total;
        self.total_cents = total;
        if !self.is_paid() {
            self.payment.amount_cents = total;
        }
        self.replacements.push(answer);
    }
}

/// `amount × part / whole`, to the nearest unit; `amount` when `whole` is
/// nothing.
fn share_of(amount: u64, part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return amount;
    }
    let share = (u128::from(amount) * u128::from(part) + u128::from(whole) / 2) / u128::from(whole);
    share as u64
}

// =============================================================================
// OrderReference (index)
// =============================================================================

#[evento::projection(id = id, name = "timada-orders/OrderReferenceState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct OrderReferenceState {
    pub id: String,
    pub order_id: String,
    /// Given back: it names no order.
    pub released: bool,
}

pub fn order_reference_projection<E: Executor>() -> Projection<E, OrderReferenceState> {
    Projection::new::<crate::aggregator::OrderReference>()
        .handler(on_reference_claimed())
        .handler(on_reference_released())
        .strict()
}

#[evento::handler]
async fn on_reference_claimed(
    event: Event<Claimed>,
    index: &mut OrderReferenceState,
) -> anyhow::Result<()> {
    index.id = event.aggregate_id.to_owned();
    index.order_id = event.data.order_id.to_owned();
    Ok(())
}

#[evento::handler]
async fn on_reference_released(
    _event: Event<ReferenceReleased>,
    index: &mut OrderReferenceState,
) -> anyhow::Result<()> {
    index.released = true;
    Ok(())
}

// =============================================================================
// PaymentMethod
// =============================================================================

#[evento::projection(id = id, name = "timada-orders/PaymentMethodState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct PaymentMethodState {
    pub id: String,
    /// `None` while the tenant takes no payments.
    pub setup: Option<PaymentSetup>,
}

pub fn payment_method_projection<E: Executor>() -> Projection<E, PaymentMethodState> {
    Projection::new::<crate::aggregator::PaymentMethod>()
        .handler(on_payments_enabled())
        .handler(on_payments_disabled())
        .strict()
}

#[evento::handler]
async fn on_payments_enabled(
    event: Event<PaymentsEnabled>,
    state: &mut PaymentMethodState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.setup = Some(PaymentSetup {
        provider: event.data.provider.to_owned(),
        publishable_key: event.data.publishable_key.to_owned(),
    });
    Ok(())
}

#[evento::handler]
async fn on_payments_disabled(
    event: Event<PaymentsDisabled>,
    state: &mut PaymentMethodState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.setup = None;
    Ok(())
}

// =============================================================================
// PaymentOffer
// =============================================================================

/// What the merchant's account at the provider offers, as last read.
#[evento::projection(id = id, name = "timada-orders/PaymentOfferState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct PaymentOfferState {
    pub id: String,
    /// The methods turned on, as the provider names them, sorted.
    pub methods: Vec<String>,
    /// Unix seconds they were read at.
    pub read_at: u64,
}

impl PaymentOfferState {
    /// Whether the account had `method` turned on when it was read.
    pub fn offers(&self, method: &str) -> bool {
        self.methods.iter().any(|offered| offered == method)
    }
}

pub fn payment_offer_projection<E: Executor>() -> Projection<E, PaymentOfferState> {
    Projection::new::<crate::aggregator::PaymentOffer>().handler(on_methods_read())
}

#[evento::handler]
async fn on_methods_read(
    event: Event<crate::aggregator::MethodsRead>,
    state: &mut PaymentOfferState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.methods = event.data.methods.clone();
    state.read_at = event.timestamp;
    Ok(())
}

// =============================================================================
// BusinessBuyers
// =============================================================================

#[evento::projection(id = id, name = "timada-orders/BusinessBuyersState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct BusinessBuyersState {
    pub id: String,
    pub accepted: bool,
}

pub fn business_buyers_projection<E: Executor>() -> Projection<E, BusinessBuyersState> {
    Projection::new::<crate::aggregator::BusinessBuyers>()
        .handler(on_business_buyers_accepted())
        .handler(on_business_buyers_refused())
        .strict()
}

#[evento::handler]
async fn on_business_buyers_accepted(
    event: Event<BusinessBuyersAccepted>,
    state: &mut BusinessBuyersState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.accepted = true;
    Ok(())
}

#[evento::handler]
async fn on_business_buyers_refused(
    event: Event<BusinessBuyersRefused>,
    state: &mut BusinessBuyersState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.accepted = false;
    Ok(())
}

// =============================================================================
// ShippingMethods
// =============================================================================

/// One way the shop ships, as the merchant last described it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShippingMethod {
    pub id: String,
    pub name: String,
    pub price_cents: u64,
    pub currency: String,
    /// Two-letter codes; empty means every country.
    pub countries: Vec<String>,
    /// Free once the goods, less any discount, reach this amount.
    pub free_above_cents: Option<u64>,
}

impl ShippingMethod {
    /// Whether the method ships to that country.
    pub fn covers(&self, country: &str) -> bool {
        self.countries.is_empty() || self.countries.iter().any(|c| c == country)
    }

    /// What shipping goods worth `goods_cents` (less any discount) costs.
    pub fn price_for(&self, goods_cents: u64) -> u64 {
        match self.free_above_cents {
            Some(threshold) if goods_cents >= threshold => 0,
            _ => self.price_cents,
        }
    }
}

#[evento::projection(id = id, name = "timada-orders/ShippingMethodsState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ShippingMethodsState {
    pub id: String,
    /// In the order they were added.
    pub methods: Vec<ShippingMethod>,
}

impl ShippingMethodsState {
    pub fn method(&self, method_id: &str) -> Option<&ShippingMethod> {
        self.methods.iter().find(|method| method.id == method_id)
    }
}

pub fn shipping_methods_projection<E: Executor>() -> Projection<E, ShippingMethodsState> {
    shipping_methods_reading().strict()
}

/// [`shipping_methods_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn shipping_methods_reading<E: Executor>() -> Projection<E, ShippingMethodsState> {
    Projection::new::<crate::aggregator::ShippingMethods>()
        .handler(on_method_added())
        .handler(on_method_changed())
        .handler(on_method_removed())
}

#[evento::handler]
async fn on_method_added(
    event: Event<MethodAdded>,
    state: &mut ShippingMethodsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.methods.push(ShippingMethod {
        id: event.data.method_id.clone(),
        name: event.data.name.clone(),
        price_cents: event.data.price_cents,
        currency: event.data.currency.clone(),
        countries: event.data.countries.clone(),
        free_above_cents: event.data.free_above_cents,
    });
    Ok(())
}

#[evento::handler]
async fn on_method_changed(
    event: Event<MethodChanged>,
    state: &mut ShippingMethodsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    if let Some(method) = state
        .methods
        .iter_mut()
        .find(|method| method.id == event.data.method_id)
    {
        method.name = event.data.name.clone();
        method.price_cents = event.data.price_cents;
        method.currency = event.data.currency.clone();
        method.countries = event.data.countries.clone();
        method.free_above_cents = event.data.free_above_cents;
    }
    Ok(())
}

#[evento::handler]
async fn on_method_removed(
    event: Event<MethodRemoved>,
    state: &mut ShippingMethodsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state
        .methods
        .retain(|method| method.id != event.data.method_id);
    Ok(())
}

// =============================================================================
// Storefront
// =============================================================================

#[evento::projection(id = id, name = "timada-orders/StorefrontState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct StorefrontState {
    pub id: String,
    /// Absolute, without a trailing `/`.
    pub url: Option<String>,
}

pub fn storefront_projection<E: Executor>() -> Projection<E, StorefrontState> {
    Projection::new::<crate::aggregator::Storefront>()
        .handler(on_storefront_address_set())
        .handler(on_storefront_address_cleared())
        .strict()
}

#[evento::handler]
async fn on_storefront_address_set(
    event: Event<StorefrontAddressSet>,
    state: &mut StorefrontState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.url = Some(event.data.url.clone());
    Ok(())
}

#[evento::handler]
async fn on_storefront_address_cleared(
    event: Event<StorefrontAddressCleared>,
    state: &mut StorefrontState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.url = None;
    Ok(())
}

// =============================================================================
// OrderMail
// =============================================================================

/// Where the mail `mail` about an order stands. No stream is no claim yet:
/// the mail is owed by the order's own event, and pending.
#[evento::projection(id = id, name = "timada-orders/OrderMailState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct OrderMailState {
    pub id: String,
    pub order_id: String,
    /// The mail's kind key (`order_confirmation`).
    pub mail: String,
    /// Unix seconds: no retry is made past it.
    pub expires_at: u64,
    pub sending: Sending,
    /// Unix seconds: when the mail was handed to the server.
    pub sent_at: Option<u64>,
    /// Unix seconds of the last event.
    pub updated_at: u64,
}

pub fn order_mail_projection<E: Executor>() -> Projection<E, OrderMailState> {
    Projection::new::<crate::aggregator::OrderMail>()
        .handler(on_order_mail_owed())
        .handler(on_order_mail_claimed())
        .handler(on_order_mail_sent())
        .handler(on_order_mail_undeliverable())
        .handler(on_order_mail_deferred())
        .handler(on_order_mail_failed())
        .strict()
}

#[evento::handler]
async fn on_order_mail_owed(
    event: Event<MailOwed>,
    state: &mut OrderMailState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.order_id = event.data.order_id.clone();
    state.mail = event.data.mail.clone();
    state.expires_at = event.data.expires_at;
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_order_mail_claimed(
    event: Event<MailClaimed>,
    state: &mut OrderMailState,
) -> anyhow::Result<()> {
    state.sending = state.sending.claimed(&event.data.by, event.data.until);
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_order_mail_sent(
    event: Event<MailSent>,
    state: &mut OrderMailState,
) -> anyhow::Result<()> {
    state.sending = Sending::Sent;
    state.sent_at = Some(event.timestamp);
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_order_mail_undeliverable(
    event: Event<MailUndeliverable>,
    state: &mut OrderMailState,
) -> anyhow::Result<()> {
    state.sending = Sending::Undeliverable {
        reason: event.data.reason.clone(),
    };
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_order_mail_deferred(
    event: Event<MailDeferred>,
    state: &mut OrderMailState,
) -> anyhow::Result<()> {
    state.sending = Sending::Deferred {
        retry_at: event.data.retry_at,
        attempts: event.data.attempts,
        reason: event.data.reason.clone(),
    };
    state.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_order_mail_failed(
    event: Event<MailFailed>,
    state: &mut OrderMailState,
) -> anyhow::Result<()> {
    state.sending = Sending::Failed {
        reason: event.data.reason.clone(),
        attempts: event.data.attempts,
    };
    state.updated_at = event.timestamp;
    Ok(())
}

// =============================================================================
// Loads
// =============================================================================

impl<E: Executor> Command<E> {
    /// The cart, or `None` for one the tenant has not, or no longer has: a
    /// cart dropped for idleness ([`CartState::is_expired`]) is gone for
    /// every command and every reader but the read model.
    pub async fn load_cart(&self, cart_id: &str) -> anyhow::Result<Option<CartState>> {
        Ok(cart_projection()
            .load(cart_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?
            .filter(|cart| !cart.is_expired()))
    }

    pub async fn load_order(&self, order_id: &str) -> anyhow::Result<Option<OrderState>> {
        order_projection()
            .load(order_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    pub async fn load_payment_method(&self) -> anyhow::Result<Option<PaymentMethodState>> {
        payment_method_projection()
            .load(crate::value_object::payment_method_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// What the merchant's account at the provider offered when it was
    /// last read; `None` when it never was.
    pub async fn load_payment_offer(&self) -> anyhow::Result<Option<PaymentOfferState>> {
        payment_offer_projection()
            .load(crate::value_object::payment_offer_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    pub async fn load_storefront(&self) -> anyhow::Result<Option<StorefrontState>> {
        storefront_projection()
            .load(crate::value_object::storefront_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// Where the mail `mail` about an order stands, once a node claimed it.
    pub async fn load_order_mail(
        &self,
        order_id: &str,
        mail: &str,
    ) -> anyhow::Result<Option<OrderMailState>> {
        order_mail_projection()
            .load(crate::value_object::order_mail_id(order_id, mail))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    pub async fn load_business_buyers(&self) -> anyhow::Result<Option<BusinessBuyersState>> {
        business_buyers_projection()
            .load(crate::value_object::business_buyers_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    pub async fn load_shipping_methods(&self) -> anyhow::Result<Option<ShippingMethodsState>> {
        shipping_methods_projection()
            .load(crate::value_object::shipping_methods_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The cart as its stream has it, one dropped for idleness
    /// ([`CartState::is_expired`]) too: what becomes of a refund it gave a
    /// payment back by is still its own to record.
    pub async fn load_cart_even_dropped(&self, cart_id: &str) -> anyhow::Result<Option<CartState>> {
        cart_projection()
            .load(cart_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The order a cart was placed as, if it was.
    pub async fn load_order_of_cart(&self, cart_id: &str) -> anyhow::Result<Option<OrderState>> {
        self.load_order(&order_id(cart_id)).await
    }

    /// The cart, or `CartNotFound`.
    pub(crate) async fn require_cart(&self, cart_id: &str) -> Result<CartState, crate::OrderError> {
        self.load_cart(cart_id)
            .await?
            .ok_or(crate::OrderError::CartNotFound)
    }

    /// The order, or `OrderNotFound`.
    pub(crate) async fn require_order(
        &self,
        order_id: &str,
    ) -> Result<OrderState, crate::OrderError> {
        self.load_order(order_id)
            .await?
            .ok_or(crate::OrderError::OrderNotFound)
    }
}
