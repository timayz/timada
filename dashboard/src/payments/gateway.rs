//! What the dashboard asks of a payment provider, behind a trait so tests
//! run without one. [`StripeGateway`] speaks to Stripe through async-stripe,
//! with the tenant's own secret key on every call.
//!
//! A payment is opened to be held only, with every method that can hold
//! money (a card, PayPal, Klarna: manual capture, asked method by method):
//! the money is taken later ([`PaymentGateway::capture_payment`]) or the
//! hold given back ([`PaymentGateway::release_payment`]). A method that
//! cannot hold (iDEAL, Bancontact) takes the money when the shopper pays
//! (#971): the payment is read back taken, and what would have been a hold
//! given back is a refund. A method that says days later whether it was
//! paid (a bank debit, a voucher) is left out
//! ([`timada_core::PAYMENTS_LEFT_OUT`]). Neither taking nor giving back is
//! sent with an idempotency key: Stripe replays the first answer to a key,
//! errors included, for a day, while a payment's own state already makes
//! each of them happen once.
//!
//! Every call has a deadline ([`READ_TIMEOUT`], [`WRITE_TIMEOUT`]): the
//! sagas that answer checkouts and take payments call Stripe inside their
//! pass, which serves every tenant, and a call that hangs would hold their
//! cursor for as long as it hangs. A call that ran out of time is an error
//! like no answer at all: a checkout is refused for now, a capture is left
//! to the sweep (`PendingPayments`), which asks again.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use stripe::{ClientBuilder, IdempotencyKey, RequestStrategy, StripeError, StripeRequest};
use stripe_client_core::{RequestBuilder, StripeMethod};
use stripe_core::balance::RetrieveForMyAccountBalance;
use stripe_core::payment_intent::{
    self as intent, CancelPaymentIntent, CancelPaymentIntentCancellationReason,
    CapturePaymentIntent, CreatePaymentIntent, CreatePaymentIntentAutomaticPaymentMethods,
    CreatePaymentIntentPaymentMethodOptions, RetrievePaymentIntent,
};
use stripe_core::refund::{CreateRefund, ListRefund};
use stripe_core::{
    PaymentIntent, PaymentIntentCancellationReason, PaymentIntentExcludedPaymentMethodTypes,
    PaymentIntentStatus,
};

/// A payment to open for a cart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPayment {
    /// Minor units of `currency`.
    pub amount_cents: u64,
    /// ISO-4217, any case.
    pub currency: String,
    /// The same key opens the same payment: a request answered twice (two
    /// nodes, a retry) charges once.
    pub idempotency_key: String,
    /// Where the payment came from, read back when it succeeds.
    pub metadata: HashMap<String, String>,
    pub receipt_email: Option<String>,
    pub description: Option<String>,
}

/// A payment the provider opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPayment {
    pub payment_id: String,
    pub client_secret: String,
}

/// A refund of a payment as the provider holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundRecord {
    pub refund_id: String,
    /// Minor units of the payment's currency.
    pub amount_cents: u64,
    pub state: RefundState,
    /// The provider's word for why it failed, when it failed and gave one.
    pub failure_reason: Option<String>,
    /// Whether this dashboard asked for it, as the mark it was asked with
    /// says ([`METADATA_REFUND`]); one made in the provider's own dashboard
    /// has none.
    pub asked_here: bool,
}

/// The metadata a refund is asked with, read back from the provider: the
/// key it was asked under. What tells it from one the merchant makes in the
/// provider's own dashboard, were the answer to lose its way.
pub const METADATA_REFUND: &str = "timada_refund";

/// How the provider says a refund stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefundState {
    /// The provider holds it and has not made it yet: a method that says
    /// days later whether it went through, or one the shopper must still
    /// give their bank details for.
    Pending,
    /// Made: the money went back.
    Succeeded,
    /// Not made, and it will not be (failed, or cancelled): the money is
    /// back on the shop's balance with the provider.
    Failed,
}

impl RefundRecord {
    /// Whether the provider counts it against what is left to refund: made,
    /// or still on its way.
    pub fn stands(&self) -> bool {
        self.state != RefundState::Failed
    }

    /// How it stands, as an order records it.
    pub fn progress(&self) -> timada_orders::RefundProgress {
        match self.state {
            RefundState::Pending => timada_orders::RefundProgress::Awaited,
            RefundState::Succeeded => timada_orders::RefundProgress::Made,
            RefundState::Failed => timada_orders::RefundProgress::Failed {
                reason: self.failure_reason.clone(),
            },
        }
    }
}

/// An address the provider sends its notices to, as the merchant set it up
/// in the provider's own dashboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookEndpoint {
    pub url: String,
    /// Whether the provider sends to it (as opposed to one switched off).
    pub enabled: bool,
    /// The events it is sent, as the provider names them; `*` is all of
    /// them.
    pub events: Vec<String>,
}

/// Where a payment stands with the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentState {
    /// Waiting for the shopper: the card form, or a bank's challenge.
    Open,
    /// The shopper confirmed it and the provider is settling it (a payment
    /// method that takes days).
    Processing,
    /// The shopper confirmed it: the money is held on their card, to be
    /// taken or given back.
    Authorized,
    /// The money was taken.
    Captured,
    /// Cancelled: the hold given back, or lapsed, or the form closed.
    Cancelled,
}

/// A payment as the provider sees it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentStatus {
    pub payment_id: String,
    pub state: PaymentState,
    /// What the provider holds and may take, in minor units of `currency`.
    pub amount_capturable: u64,
    /// What was taken, in minor units of `currency`.
    pub amount_received: u64,
    /// ISO-4217, lowercase as Stripe writes it.
    pub currency: String,
    /// Unix seconds the hold lapses at, for a card.
    pub capture_before: Option<u64>,
    /// What the shopper paid with, as the provider names it (`card`,
    /// `ideal`, `paypal`), once they confirmed it.
    pub method: Option<String>,
    /// Cancelled by the provider on its own: the hold lapsed.
    pub lapsed: bool,
    pub metadata: HashMap<String, String>,
}

/// What came of asking the provider to cancel a payment the shopper has not
/// confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cancellation {
    /// The payment is cancelled (now, or it already was): the shopper's
    /// card form cannot confirm it any more, and nothing was charged.
    Cancelled,
    /// The shopper confirmed it and the provider is settling it (a payment
    /// method that takes days, a bank debit): it cannot be cancelled any
    /// more, and the webhook settles it. A card form still open, a bank's
    /// challenge included, is not this: it is cancelled.
    Confirming,
    /// The shopper confirmed it and the money is held on their card: the
    /// webhook turns it into the order, or releases it, and the sweep does
    /// when the webhook did not come.
    Authorized,
    /// The money was taken, at once by a method that cannot hold it: the
    /// webhook turns it into the order, or refunds it, and the sweep does
    /// when the webhook did not come.
    Paid,
}

/// What came of asking the provider to take the held money.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureAnswer {
    /// Taken (now, or it already was).
    Captured { amount_cents: u64 },
    /// The hold is gone, nothing taken: it lapsed (`lapsed`), or was
    /// cancelled in the provider's own dashboard.
    Cancelled { lapsed: bool },
    /// The provider would not take it; what it said.
    Refused(String),
}

/// What came of asking the provider to give a hold back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseAnswer {
    /// Given back (now, or it already was): nothing taken.
    Released,
    /// The money was taken in between (in the provider's own dashboard):
    /// it is refunded instead.
    Captured { amount_cents: u64 },
}

/// A request the provider refused (a 4xx answer other than 409 and 429):
/// asking again the same way gets the same answer. Any other error (no
/// answer, a 5xx, a 429, a [`Busy`]) is worth asking again later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// What the provider said.
    pub message: String,
    /// Its code for the refusal (`charge_disputed`), when it gave one.
    pub code: Option<String>,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

/// A request the provider could not take at that moment, another one being
/// under way on the same thing (a 409: a request with the same idempotency
/// key not answered yet, or the object locked by another): asked again in a
/// moment, it is answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy(pub String);

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Busy {}

#[async_trait::async_trait]
pub trait PaymentGateway: Send + Sync {
    /// Whether the secret key works (a cheap authenticated call).
    async fn check_key(&self, secret_key: &str) -> anyhow::Result<()>;
    async fn open_payment(
        &self,
        secret_key: &str,
        payment: NewPayment,
    ) -> anyhow::Result<OpenPayment>;
    async fn payment_status(
        &self,
        secret_key: &str,
        payment_id: &str,
    ) -> anyhow::Result<PaymentStatus>;
    /// Gives `amount_cents` of the payment back; returns the refund as the
    /// provider took it: made at once for a card, on its way for a method
    /// that takes days. The same key refunds once.
    async fn refund(
        &self,
        secret_key: &str,
        payment_id: &str,
        amount_cents: u64,
        idempotency_key: &str,
    ) -> anyhow::Result<RefundRecord>;
    /// The refunds the provider holds for the payment, the ones made by this
    /// server and the ones made in the provider's own dashboard alike, the
    /// oldest first: one made again after another failed is read after it.
    async fn refunds_of(
        &self,
        secret_key: &str,
        payment_id: &str,
    ) -> anyhow::Result<Vec<RefundRecord>>;
    /// Cancels the payment unless the shopper confirmed it: the answer says
    /// which. Asked twice, the second time answers `Cancelled` again.
    async fn cancel_payment(
        &self,
        secret_key: &str,
        payment_id: &str,
    ) -> anyhow::Result<Cancellation>;
    /// Takes `amount_cents` of the money held for the payment, and gives
    /// the rest of the hold back: all of it, unless goods of the order were
    /// replaced by cheaper ones or left it. An error is a provider that
    /// could not be reached: asked again later, it answers.
    async fn capture_payment(
        &self,
        secret_key: &str,
        payment_id: &str,
        amount_cents: u64,
    ) -> anyhow::Result<CaptureAnswer>;
    /// Gives the hold of the payment back, nothing taken. An error is a
    /// provider that could not be reached, or that refused for a reason it
    /// gave.
    async fn release_payment(
        &self,
        secret_key: &str,
        payment_id: &str,
    ) -> anyhow::Result<ReleaseAnswer>;
    /// The addresses the account sends its notices to. An error is a
    /// provider that could not be reached, or a key that may not read them
    /// (a restricted one).
    async fn webhook_endpoints(&self, secret_key: &str) -> anyhow::Result<Vec<WebhookEndpoint>>;
    /// The payment methods the account has turned on, as the provider
    /// names them (`card`, `ideal`, `klarna`): what a shopper may be
    /// offered at the checkout, before the country, the currency and the
    /// amount of a payment narrow it. An error is a provider that could
    /// not be reached, or a key that may not read them (a restricted one).
    async fn payment_methods(&self, secret_key: &str) -> anyhow::Result<Vec<String>>;
}

/// Reads [`Cancellation`] off a payment's status, for one the shopper may
/// confirm no more; `None` while it may still be cancelled. Stripe cancels
/// a payment awaiting its method, its confirmation or the bank's challenge
/// (`requires_action`), so a shopper who left the challenge open is closed
/// like one who left the form open: the challenge does not expire by
/// itself, and finishing it days later would charge for goods long gone. A
/// payment Stripe is settling (`processing`) stays, and so does one the
/// shopper confirmed (`requires_capture`): its money is held for an order.
fn settled(status: &PaymentIntentStatus) -> Option<Cancellation> {
    match status {
        PaymentIntentStatus::Canceled => Some(Cancellation::Cancelled),
        PaymentIntentStatus::Succeeded => Some(Cancellation::Paid),
        PaymentIntentStatus::Processing => Some(Cancellation::Confirming),
        PaymentIntentStatus::RequiresCapture => Some(Cancellation::Authorized),
        // Cancellable, or a status this crate does not know, tried as well:
        // Stripe refuses the cancel itself when it must.
        _ => None,
    }
}

/// Where a payment stands, read off its status.
fn state_of(status: &PaymentIntentStatus) -> PaymentState {
    match status {
        PaymentIntentStatus::RequiresCapture => PaymentState::Authorized,
        PaymentIntentStatus::Succeeded => PaymentState::Captured,
        PaymentIntentStatus::Canceled => PaymentState::Cancelled,
        PaymentIntentStatus::Processing => PaymentState::Processing,
        _ => PaymentState::Open,
    }
}

/// Manual capture for every method that knows it: the top-level setting
/// would leave the methods that cannot hold out of the form, so it is asked
/// method by method and the others take the money when the shopper pays.
/// Every online method Stripe lets hold is named, so that none of them
/// starts taking money at once.
fn held_where_it_can_be() -> CreatePaymentIntentPaymentMethodOptions {
    macro_rules! held {
        ($options:ident: $($field:ident $method:ident $capture:ident),* $(,)?) => {$(
            let mut method = intent::$method::new();
            method.capture_method = Some(intent::$capture::Manual);
            $options.$field = Some(method);
        )*};
    }
    let mut options = CreatePaymentIntentPaymentMethodOptions::new();
    held!(options:
        affirm CreatePaymentIntentPaymentMethodOptionsAffirm CreatePaymentIntentPaymentMethodOptionsAffirmCaptureMethod,
        afterpay_clearpay CreatePaymentIntentPaymentMethodOptionsAfterpayClearpay CreatePaymentIntentPaymentMethodOptionsAfterpayClearpayCaptureMethod,
        alma CreatePaymentIntentPaymentMethodOptionsAlma CreatePaymentIntentPaymentMethodOptionsAlmaCaptureMethod,
        amazon_pay CreatePaymentIntentPaymentMethodOptionsAmazonPay CreatePaymentIntentPaymentMethodOptionsAmazonPayCaptureMethod,
        billie CreatePaymentIntentPaymentMethodOptionsBillie CreatePaymentIntentPaymentMethodOptionsBillieCaptureMethod,
        card CreatePaymentIntentPaymentMethodOptionsCard CreatePaymentIntentPaymentMethodOptionsCardCaptureMethod,
        cashapp CreatePaymentIntentPaymentMethodOptionsCashapp CreatePaymentIntentPaymentMethodOptionsCashappCaptureMethod,
        kakao_pay CreatePaymentIntentPaymentMethodOptionsKakaoPay CreatePaymentIntentPaymentMethodOptionsKakaoPayCaptureMethod,
        klarna CreatePaymentIntentPaymentMethodOptionsKlarna CreatePaymentIntentPaymentMethodOptionsKlarnaCaptureMethod,
        kr_card CreatePaymentIntentPaymentMethodOptionsKrCard CreatePaymentIntentPaymentMethodOptionsKrCardCaptureMethod,
        link CreatePaymentIntentPaymentMethodOptionsLink CreatePaymentIntentPaymentMethodOptionsLinkCaptureMethod,
        mobilepay CreatePaymentIntentPaymentMethodOptionsMobilepay CreatePaymentIntentPaymentMethodOptionsMobilepayCaptureMethod,
        naver_pay CreatePaymentIntentPaymentMethodOptionsNaverPay CreatePaymentIntentPaymentMethodOptionsNaverPayCaptureMethod,
        payco CreatePaymentIntentPaymentMethodOptionsPayco CreatePaymentIntentPaymentMethodOptionsPaycoCaptureMethod,
        paypal CreatePaymentIntentPaymentMethodOptionsPaypal CreatePaymentIntentPaymentMethodOptionsPaypalCaptureMethod,
        revolut_pay CreatePaymentIntentPaymentMethodOptionsRevolutPay CreatePaymentIntentPaymentMethodOptionsRevolutPayCaptureMethod,
        samsung_pay CreatePaymentIntentPaymentMethodOptionsSamsungPay CreatePaymentIntentPaymentMethodOptionsSamsungPayCaptureMethod,
        satispay CreatePaymentIntentPaymentMethodOptionsSatispay CreatePaymentIntentPaymentMethodOptionsSatispayCaptureMethod,
        scalapay CreatePaymentIntentPaymentMethodOptionsScalapay CreatePaymentIntentPaymentMethodOptionsScalapayCaptureMethod,
        sunbit CreatePaymentIntentPaymentMethodOptionsSunbit CreatePaymentIntentPaymentMethodOptionsSunbitCaptureMethod,
    );
    options
}

/// The methods the checkout leaves out, as Stripe names them.
fn left_out() -> Vec<PaymentIntentExcludedPaymentMethodTypes> {
    timada_core::PAYMENTS_LEFT_OUT
        .iter()
        .filter_map(|method| method.parse().ok())
        .collect()
}

/// The refund as [`RefundRecord`] says it. Stripe's `pending` and
/// `requires_action` (the shopper is to give their bank details) are both a
/// refund on its way; `failed` and `canceled` both one that will not be
/// made. A status Stripe did not give is read again later, as pending.
fn refund_record(refund: stripe_core::Refund) -> RefundRecord {
    let state = match refund.status.as_deref() {
        Some("succeeded") => RefundState::Succeeded,
        Some("failed") => RefundState::Failed,
        Some("canceled") => RefundState::Failed,
        _ => RefundState::Pending,
    };
    let failure_reason = match (state, refund.status.as_deref()) {
        (RefundState::Failed, Some("canceled")) => Some(
            refund
                .failure_reason
                .unwrap_or_else(|| "canceled".to_owned()),
        ),
        (RefundState::Failed, _) => refund.failure_reason,
        _ => None,
    };
    RefundRecord {
        refund_id: refund.id.to_string(),
        amount_cents: refund.amount.max(0) as u64,
        state,
        failure_reason,
        asked_here: refund
            .metadata
            .is_some_and(|metadata| metadata.contains_key(METADATA_REFUND)),
    }
}

/// The payment as [`PaymentStatus`] says it.
fn status_of(intent: PaymentIntent) -> PaymentStatus {
    let details = intent
        .latest_charge
        .as_ref()
        .and_then(|charge| charge.as_object())
        .and_then(|charge| charge.payment_method_details.as_ref());
    let method = details
        .map(|details| details.type_.trim().to_owned())
        .filter(|method| !method.is_empty());
    let capture_before = details
        .and_then(|details| details.card.as_ref())
        .and_then(|card| card.capture_before)
        .map(|at| at.max(0) as u64);
    PaymentStatus {
        payment_id: intent.id.to_string(),
        state: state_of(&intent.status),
        amount_capturable: intent.amount_capturable.max(0) as u64,
        amount_received: intent.amount_received.max(0) as u64,
        currency: intent.currency.to_string(),
        capture_before,
        method,
        lapsed: matches!(
            intent.cancellation_reason,
            Some(
                PaymentIntentCancellationReason::Automatic
                    | PaymentIntentCancellationReason::Expired
            )
        ),
        metadata: intent.metadata,
    }
}

/// Whether an error is a refusal the provider gave (as opposed to no
/// answer).
fn refusal(err: &anyhow::Error) -> Option<&Refused> {
    err.downcast_ref::<Refused>()
}

/// How long a call that only reads (a payment's status, the refunds, the
/// balance) may take before it counts as no answer.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a call that changes something (opens, captures, cancels or
/// refunds a payment) may take: Stripe takes longer to answer these, and an
/// answer cut short leaves the payment to be read back.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

/// Stripe, through async-stripe. One client per secret key, kept.
pub struct StripeGateway {
    api_url: Option<String>,
    read_timeout: Duration,
    write_timeout: Duration,
    clients: Mutex<HashMap<String, stripe::Client>>,
}

impl StripeGateway {
    /// `api_url`: Stripe's own address when `None`.
    pub fn new(api_url: Option<String>) -> Self {
        // Two TLS backends are compiled in (the store API's and the HTTP
        // clients'), so rustls cannot pick one by itself: name it, as the
        // store API does. A provider installed already stays.
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        Self {
            api_url,
            read_timeout: READ_TIMEOUT,
            write_timeout: WRITE_TIMEOUT,
            clients: Mutex::default(),
        }
    }

    /// The same gateway with other deadlines (the tests' short ones).
    #[cfg(test)]
    fn with_timeouts(mut self, read: Duration, write: Duration) -> Self {
        self.read_timeout = read;
        self.write_timeout = write;
        self
    }

    fn client(&self, secret_key: &str) -> anyhow::Result<stripe::Client> {
        let mut clients = self
            .clients
            .lock()
            .map_err(|_| anyhow::anyhow!("the Stripe clients lock is poisoned"))?;
        if let Some(client) = clients.get(secret_key) {
            return Ok(client.clone());
        }
        let mut builder = ClientBuilder::new(secret_key).timeout(self.write_timeout);
        if let Some(url) = &self.api_url {
            builder = builder.url(url.clone());
        }
        let client = builder.build()?;
        clients.insert(secret_key.to_owned(), client.clone());
        Ok(client)
    }

    /// Sends a request that only reads, under [`READ_TIMEOUT`].
    fn read<'a, R>(
        &self,
        request: &R,
        client: &'a stripe::Client,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<R::Output>> + Send + 'a>>
    where
        R: StripeRequest,
        R::Output: miniserde::Deserialize + 'static,
    {
        send(request, None, Some(self.read_timeout), client)
    }
}

/// Stripe's list of an account's webhook endpoints. async-stripe has the
/// call in a crate of its own; the three fields read here do not need it.
struct ListWebhookEndpoints;

#[derive(miniserde::Deserialize)]
struct EndpointList {
    data: Vec<EndpointData>,
}

#[derive(miniserde::Deserialize)]
struct EndpointData {
    url: String,
    /// `enabled` or `disabled`.
    status: String,
    enabled_events: Vec<String>,
}

impl StripeRequest for ListWebhookEndpoints {
    type Output = EndpointList;

    fn build(&self) -> RequestBuilder {
        // An account has sixteen at most.
        RequestBuilder::new(StripeMethod::Get, "/webhook_endpoints").query(&[("limit", 100)])
    }
}

/// Stripe's list of an account's payment method configurations. Each
/// holds one entry a payment method, under the method's own name, so the
/// list is read as plain JSON: a method Stripe adds tomorrow is one more
/// name, not a field this code lacks.
struct ListPaymentMethodConfigurations;

impl StripeRequest for ListPaymentMethodConfigurations {
    type Output = miniserde::json::Value;

    fn build(&self) -> RequestBuilder {
        RequestBuilder::new(StripeMethod::Get, "/payment_method_configurations")
            .query(&[("limit", 100)])
    }
}

/// The methods turned on in the configuration a payment of the account
/// goes by, read off Stripe's list of them: the account's default one
/// (`is_default`), the one its dashboard edits under Settings › Payment
/// methods and a payment that names no configuration takes. A method is
/// on when Stripe says it is `available`: turned on, and its capability
/// active in the key's mode. `None` when the list holds no default
/// configuration to read.
fn methods_on(list: &miniserde::json::Value) -> Option<Vec<String>> {
    use miniserde::json::Value;

    let Value::Object(list) = list else {
        return None;
    };
    let Some(Value::Array(configurations)) = list.get("data") else {
        return None;
    };
    let is = |configuration: &miniserde::json::Object, flag: &str| {
        matches!(configuration.get(flag), Some(Value::Bool(true)))
    };
    let default = configurations
        .iter()
        .find_map(|configuration| match configuration {
            Value::Object(configuration) if is(configuration, "is_default") => Some(configuration),
            _ => None,
        })?;
    let mut methods: Vec<String> = default
        .iter()
        .filter_map(|(name, entry)| match entry {
            Value::Object(entry) if is(entry, "available") => Some(name.clone()),
            _ => None,
        })
        .collect();
    methods.sort();
    Some(methods)
}

fn idempotent(key: &str) -> anyhow::Result<RequestStrategy> {
    Ok(RequestStrategy::Idempotent(
        IdempotencyKey::new(key).map_err(|err| anyhow::anyhow!("{err:?}"))?,
    ))
}

/// Sends a request, its future boxed and its error already anyhow's.
///
/// Awaiting async-stripe's `send` straight from the `async_trait` methods
/// below cost about forty seconds of type checking and as much borrow
/// checking per method, two thirds of the crate's compile time. Proving the
/// future `Send` proves the response type `Send`, and a Stripe response type
/// reaches the whole Stripe object graph; rustc redoes that proof in every
/// function that needs it. So the request is sent for a JSON value, a type
/// the proof settles at once, and the response is read from the value only
/// after the await, where its type no longer matters to the future. The
/// value round-trips through text because miniserde reads a type from text
/// alone, a few kilobytes per call.
///
/// `timeout` overrides the client's deadline ([`WRITE_TIMEOUT`], set on the
/// client) for the one request.
fn send<'a, R>(
    request: &R,
    strategy: Option<RequestStrategy>,
    timeout: Option<Duration>,
    client: &'a stripe::Client,
) -> Pin<Box<dyn Future<Output = anyhow::Result<R::Output>> + Send + 'a>>
where
    R: StripeRequest,
    R::Output: miniserde::Deserialize + 'static,
{
    let mut request = request.build().customize::<miniserde::json::Value>();
    if let Some(strategy) = strategy {
        request = request.request_strategy(strategy);
    }
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    Box::pin(async move {
        let value = request.send(client).await.map_err(|err| match err {
            StripeError::Stripe(errors, 409) => anyhow::Error::new(Busy(
                errors
                    .message
                    .unwrap_or_else(|| "Stripe is busy with another request (409)".to_owned()),
            )),
            StripeError::Stripe(errors, status)
                if (400..500).contains(&status) && status != 429 =>
            {
                let errors = *errors;
                anyhow::Error::new(Refused {
                    message: errors
                        .message
                        .unwrap_or_else(|| format!("Stripe refused the request ({status})")),
                    code: errors.code.map(|code| code.as_str().to_owned()),
                })
            }
            err => anyhow::anyhow!("{err}"),
        })?;
        miniserde::json::from_str(&miniserde::json::to_string(&value))
            .map_err(|err| anyhow::anyhow!("Stripe answered with an unexpected body: {err}"))
    })
}

#[async_trait::async_trait]
impl PaymentGateway for StripeGateway {
    async fn check_key(&self, secret_key: &str) -> anyhow::Result<()> {
        let client = self.client(secret_key)?;
        self.read(&RetrieveForMyAccountBalance::new(), &client)
            .await?;
        Ok(())
    }

    async fn open_payment(
        &self,
        secret_key: &str,
        payment: NewPayment,
    ) -> anyhow::Result<OpenPayment> {
        let currency: stripe_types::Currency =
            payment.currency.to_ascii_lowercase().parse().map_err(|_| {
                anyhow::anyhow!("Stripe does not know the currency {}", payment.currency)
            })?;
        // Held only with every method that can hold: taken once the order
        // may be filled, or given back. The others take it at once.
        let mut request = CreatePaymentIntent::new(payment.amount_cents as i64, currency)
            .automatic_payment_methods(CreatePaymentIntentAutomaticPaymentMethods::new(true))
            .payment_method_options(held_where_it_can_be())
            .excluded_payment_method_types(left_out())
            .metadata(payment.metadata);
        if let Some(email) = payment.receipt_email {
            request = request.receipt_email(email);
        }
        if let Some(description) = payment.description {
            request = request.description(description);
        }
        let client = self.client(secret_key)?;
        let strategy = idempotent(&payment.idempotency_key)?;
        let intent = send(&request, Some(strategy), None, &client).await?;
        Ok(OpenPayment {
            payment_id: intent.id.to_string(),
            client_secret: intent.client_secret.ok_or_else(|| {
                anyhow::anyhow!("Stripe opened a payment without a client secret")
            })?,
        })
    }

    async fn payment_status(
        &self,
        secret_key: &str,
        payment_id: &str,
    ) -> anyhow::Result<PaymentStatus> {
        let client = self.client(secret_key)?;
        // The charge says until when the card holds the money.
        let request =
            RetrievePaymentIntent::new(payment_id).expand(vec!["latest_charge".to_owned()]);
        let intent = self.read(&request, &client).await?;
        Ok(status_of(intent))
    }

    async fn refund(
        &self,
        secret_key: &str,
        payment_id: &str,
        amount_cents: u64,
        idempotency_key: &str,
    ) -> anyhow::Result<RefundRecord> {
        let client = self.client(secret_key)?;
        let request = CreateRefund::new()
            .payment_intent(payment_id)
            .amount(amount_cents as i64)
            .metadata(HashMap::from([(
                METADATA_REFUND.to_owned(),
                idempotency_key.to_owned(),
            )]));
        let refund = send(&request, Some(idempotent(idempotency_key)?), None, &client).await?;
        Ok(refund_record(refund))
    }

    async fn refunds_of(
        &self,
        secret_key: &str,
        payment_id: &str,
    ) -> anyhow::Result<Vec<RefundRecord>> {
        let client = self.client(secret_key)?;
        let request = ListRefund::new().payment_intent(payment_id).limit(100);
        let refunds = self.read(&request, &client).await?;
        // Stripe lists the most recent one first.
        Ok(refunds.data.into_iter().rev().map(refund_record).collect())
    }

    /// Stripe cancels a payment only while nobody confirmed it, so its
    /// status is read first; a confirmation that lands between the two
    /// calls fails the cancel, and the status is read again to say so.
    async fn cancel_payment(
        &self,
        secret_key: &str,
        payment_id: &str,
    ) -> anyhow::Result<Cancellation> {
        let client = self.client(secret_key)?;
        let intent = self
            .read(&RetrievePaymentIntent::new(payment_id), &client)
            .await?;
        if let Some(settled) = settled(&intent.status) {
            return Ok(settled);
        }
        let cancel = CancelPaymentIntent::new(payment_id)
            .cancellation_reason(CancelPaymentIntentCancellationReason::Abandoned);
        let refused = match send(&cancel, None, None, &client).await {
            Ok(_) => return Ok(Cancellation::Cancelled),
            Err(err) => err,
        };
        let intent = self
            .read(&RetrievePaymentIntent::new(payment_id), &client)
            .await?;
        settled(&intent.status).ok_or(refused)
    }

    /// A refusal is read against the payment as it then stands: taken
    /// already (another node, the merchant in Stripe's dashboard) is taken,
    /// a hold that lapsed is gone; anything else is the provider's reason.
    async fn capture_payment(
        &self,
        secret_key: &str,
        payment_id: &str,
        amount_cents: u64,
    ) -> anyhow::Result<CaptureAnswer> {
        let client = self.client(secret_key)?;
        // Stripe takes that much and drops the rest of the hold.
        let capture = CapturePaymentIntent::new(payment_id)
            .amount_to_capture(i64::try_from(amount_cents).unwrap_or(i64::MAX));
        let refused = match send(&capture, None, None, &client).await {
            Ok(intent) => {
                return Ok(CaptureAnswer::Captured {
                    amount_cents: intent.amount_received.max(0) as u64,
                });
            }
            Err(err) => match refusal(&err) {
                Some(refused) => refused.clone(),
                None => return Err(err),
            },
        };
        let status = self.payment_status(secret_key, payment_id).await?;
        Ok(match status.state {
            PaymentState::Captured => CaptureAnswer::Captured {
                amount_cents: status.amount_received,
            },
            PaymentState::Cancelled => CaptureAnswer::Cancelled {
                lapsed: status.lapsed,
            },
            _ => CaptureAnswer::Refused(refused.message),
        })
    }

    /// Read first, then cancelled: a hold cancelled already is given back,
    /// money taken already is told.
    async fn release_payment(
        &self,
        secret_key: &str,
        payment_id: &str,
    ) -> anyhow::Result<ReleaseAnswer> {
        let client = self.client(secret_key)?;
        let answer = |status: PaymentStatus| match status.state {
            PaymentState::Cancelled => Some(ReleaseAnswer::Released),
            PaymentState::Captured => Some(ReleaseAnswer::Captured {
                amount_cents: status.amount_received,
            }),
            _ => None,
        };
        if let Some(settled) = answer(self.payment_status(secret_key, payment_id).await?) {
            return Ok(settled);
        }
        let cancel = CancelPaymentIntent::new(payment_id)
            .cancellation_reason(CancelPaymentIntentCancellationReason::RequestedByCustomer);
        let refused = match send(&cancel, None, None, &client).await {
            Ok(_) => return Ok(ReleaseAnswer::Released),
            Err(err) => err,
        };
        answer(self.payment_status(secret_key, payment_id).await?).ok_or(refused)
    }

    async fn webhook_endpoints(&self, secret_key: &str) -> anyhow::Result<Vec<WebhookEndpoint>> {
        let client = self.client(secret_key)?;
        let list = self.read(&ListWebhookEndpoints, &client).await?;
        Ok(list
            .data
            .into_iter()
            .map(|endpoint| WebhookEndpoint {
                url: endpoint.url,
                enabled: endpoint.status != "disabled",
                events: endpoint.enabled_events,
            })
            .collect())
    }
    async fn payment_methods(&self, secret_key: &str) -> anyhow::Result<Vec<String>> {
        let client = self.client(secret_key)?;
        let list = self.read(&ListPaymentMethodConfigurations, &client).await?;
        methods_on(&list)
            .ok_or_else(|| anyhow::anyhow!("Stripe listed no default payment method configuration"))
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// Stripe answering every request with `status` and the error `body`;
    /// its address.
    async fn stand_in(status: &'static str, body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                read_request(&mut socket).await;
                let answer = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        url
    }

    /// Reads a request through to the end of its body; what was read.
    async fn read_request(socket: &mut tokio::net::TcpStream) -> Vec<u8> {
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    return request;
                }
            }
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => return request,
                Ok(read) => request.extend_from_slice(&chunk[..read]),
            }
        }
    }

    fn payment() -> NewPayment {
        NewPayment {
            amount_cents: 2500,
            currency: "EUR".into(),
            idempotency_key: "timada-request".into(),
            metadata: HashMap::new(),
            receipt_email: None,
            description: None,
        }
    }

    /// Stripe's list of endpoints, as its API documents it.
    #[tokio::test]
    async fn the_endpoints_of_an_account_are_read_from_stripe() {
        let stripe = StripeGateway::new(Some(
            stand_in(
                "200 OK",
                r#"{"object":"list","url":"/v1/webhook_endpoints","has_more":false,"data":[
                    {"id":"we_1","object":"webhook_endpoint","api_version":null,"application":null,"created":1700000000,"description":null,"enabled_events":["payment_intent.canceled","charge.refunded"],"livemode":false,"metadata":{},"status":"enabled","url":"https://timada.example/stripe/webhooks/t1"},
                    {"id":"we_2","object":"webhook_endpoint","created":1700000000,"enabled_events":["*"],"livemode":false,"metadata":{},"status":"disabled","url":"https://example.com/hooks"}
                ]}"#,
            )
            .await,
        ));
        assert_eq!(
            stripe.webhook_endpoints("sk_test_123").await.unwrap(),
            vec![
                WebhookEndpoint {
                    url: "https://timada.example/stripe/webhooks/t1".into(),
                    enabled: true,
                    events: vec!["payment_intent.canceled".into(), "charge.refunded".into()],
                },
                WebhookEndpoint {
                    url: "https://example.com/hooks".into(),
                    enabled: false,
                    events: vec!["*".into()],
                },
            ]
        );

        // A restricted key that may not read them is Stripe's refusal.
        let refused = StripeGateway::new(Some(
            stand_in(
                "403 Forbidden",
                r#"{"error":{"type":"invalid_request_error","message":"The provided key does not have the required permissions for this endpoint."}}"#,
            )
            .await,
        ));
        let err = refused.webhook_endpoints("rk_test_123").await.unwrap_err();
        assert!(refusal(&err).is_some(), "{err:#}");
    }

    /// Stripe's list of payment method configurations, as its API
    /// documents it: the methods available in the account's default one
    /// are the ones turned on, whatever another configuration says.
    #[tokio::test]
    async fn the_methods_turned_on_are_read_from_the_default_configuration() {
        let stripe = StripeGateway::new(Some(
            stand_in(
                "200 OK",
                r#"{"object":"list","url":"/v1/payment_method_configurations","has_more":false,"data":[
                    {"id":"pmc_2","object":"payment_method_configuration","active":true,"application":null,"is_default":false,"livemode":false,"name":"Subscriptions","parent":null,
                     "card":{"available":true,"display_preference":{"overridable":null,"preference":"on","value":"on"}},
                     "twint":{"available":true,"display_preference":{"overridable":null,"preference":"on","value":"on"}}},
                    {"id":"pmc_1","object":"payment_method_configuration","active":true,"application":null,"is_default":true,"livemode":false,"name":"Default","parent":null,
                     "card":{"available":true,"display_preference":{"overridable":null,"preference":"none","value":"on"}},
                     "ideal":{"available":true,"display_preference":{"overridable":null,"preference":"on","value":"on"}},
                     "bancontact":{"available":false,"display_preference":{"overridable":null,"preference":"off","value":"off"}},
                     "klarna":{"available":false,"display_preference":{"overridable":null,"preference":"on","value":"on"}},
                     "apple_pay":{"available":true,"display_preference":{"overridable":null,"preference":"none","value":"on"}}}
                ]}"#,
            )
            .await,
        ));
        // Klarna is turned on and its capability is not active: not
        // offered. The other configuration's TWINT is not this one's.
        assert_eq!(
            stripe.payment_methods("sk_test_123").await.unwrap(),
            ["apple_pay", "card", "ideal"]
        );

        // No default configuration in the list: nothing to go by.
        let none = StripeGateway::new(Some(
            stand_in(
                "200 OK",
                r#"{"object":"list","url":"/v1/payment_method_configurations","has_more":false,"data":[]}"#,
            )
            .await,
        ));
        assert!(none.payment_methods("sk_test_123").await.is_err());

        // A restricted key that may not read them is Stripe's refusal.
        let refused = StripeGateway::new(Some(
            stand_in(
                "403 Forbidden",
                r#"{"error":{"type":"invalid_request_error","message":"The provided key does not have the required permissions for this endpoint."}}"#,
            )
            .await,
        ));
        let err = refused.payment_methods("rk_test_123").await.unwrap_err();
        assert!(refusal(&err).is_some(), "{err:#}");
    }

    /// Stripe lists a payment's refunds with the most recent first; they
    /// are read from the oldest on.
    #[tokio::test]
    async fn the_refunds_of_a_payment_are_read_from_the_oldest_on() {
        let stripe = StripeGateway::new(Some(
            stand_in(
                "200 OK",
                r#"{"object":"list","url":"/v1/refunds","has_more":false,"data":[
                    {"id":"re_2","object":"refund","amount":1000,"balance_transaction":null,"charge":"ch_1","created":1700000600,"currency":"eur","metadata":{},"payment_intent":"pi_1","reason":null,"receipt_number":null,"source_transfer_reversal":null,"status":"succeeded","transfer_reversal":null},
                    {"id":"re_1","object":"refund","amount":1000,"balance_transaction":null,"charge":"ch_1","created":1700000000,"currency":"eur","failure_reason":"insufficient_funds","metadata":{"timada_refund":"timada-refund-1"},"payment_intent":"pi_1","reason":null,"receipt_number":null,"source_transfer_reversal":null,"status":"failed","transfer_reversal":null}
                ]}"#,
            )
            .await,
        ));
        let refunds = stripe.refunds_of("sk_test_123", "pi_1").await.unwrap();
        let read: Vec<(&str, RefundState, bool)> = refunds
            .iter()
            .map(|refund| (refund.refund_id.as_str(), refund.state, refund.asked_here))
            .collect();
        // The second has no mark of timada's: the merchant made it.
        assert_eq!(
            read,
            [
                ("re_1", RefundState::Failed, true),
                ("re_2", RefundState::Succeeded, false)
            ]
        );
    }

    #[tokio::test]
    async fn stripe_busy_with_the_same_key_is_asked_again_not_refused() {
        let busy = StripeGateway::new(Some(
            stand_in(
                "409 Conflict",
                r#"{"error":{"type":"idempotency_error","code":"idempotency_key_in_use","message":"There is currently another in-progress request using this Stripe-Idempotency-Key"}}"#,
            )
            .await,
        ));
        let err = busy
            .open_payment("sk_test_123", payment())
            .await
            .unwrap_err();
        assert!(err.downcast_ref::<Busy>().is_some(), "{err:#}");
        assert!(refusal(&err).is_none(), "{err:#}");

        // Any other 4xx is still Stripe's refusal.
        let declined = StripeGateway::new(Some(
            stand_in(
                "402 Payment Required",
                r#"{"error":{"type":"card_error","code":"card_declined","message":"Your card was declined."}}"#,
            )
            .await,
        ));
        let err = declined
            .open_payment("sk_test_123", payment())
            .await
            .unwrap_err();
        assert_eq!(
            refusal(&err),
            Some(&Refused {
                message: "Your card was declined.".into(),
                code: Some("card_declined".into()),
            })
        );

        // Too many requests: worth asking again later, but not busy.
        let limited = StripeGateway::new(Some(
            stand_in(
                "429 Too Many Requests",
                r#"{"error":{"type":"invalid_request_error","message":"Too many requests."}}"#,
            )
            .await,
        ));
        let err = limited
            .open_payment("sk_test_123", payment())
            .await
            .unwrap_err();
        assert!(refusal(&err).is_none(), "{err:#}");
        assert!(err.downcast_ref::<Busy>().is_none(), "{err:#}");
    }

    /// A payment is held with every method that can hold, and with those
    /// only: the methods that cannot are offered and take the money at once
    /// (#971), which a payment held as a whole would leave out of the form.
    /// The methods that say days later whether they were paid are left out.
    #[tokio::test]
    async fn a_payment_is_held_method_by_method() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sent, received) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            let body = r#"{"error":{"type":"invalid_request_error","message":"Kept."}}"#;
            let answer = format!(
                "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = sent.send(String::from_utf8_lossy(&request).into_owned());
        });
        StripeGateway::new(Some(url))
            .open_payment("sk_test_123", payment())
            .await
            .unwrap_err();
        let request = received.await.unwrap();
        let body = request.split("\r\n\r\n").nth(1).unwrap();
        let form: Vec<(String, String)> = body
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(name, value)| {
                (
                    name.replace("%5B", "[").replace("%5D", "]"),
                    value.to_owned(),
                )
            })
            .collect();
        let value = |name: &str| {
            form.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(value("automatic_payment_methods[enabled]"), Some("true"));
        // Not held as a whole.
        assert_eq!(value("capture_method"), None, "{body}");
        for method in ["card", "link", "klarna", "paypal", "scalapay", "mobilepay"] {
            assert_eq!(
                value(&format!("payment_method_options[{method}][capture_method]")),
                Some("manual"),
                "{method}: {body}"
            );
        }
        // Nothing is said of the methods that cannot hold.
        for method in ["ideal", "bancontact", "twint", "swish"] {
            assert!(
                !form
                    .iter()
                    .any(|(name, _)| name.starts_with(&format!("payment_method_options[{method}]"))),
                "{method}: {body}"
            );
        }
        let excluded: Vec<&str> = form
            .iter()
            .filter(|(name, _)| name.starts_with("excluded_payment_method_types["))
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(excluded, timada_core::PAYMENTS_LEFT_OUT, "{body}");
    }

    /// Stripe taking the connection and never answering; its address.
    async fn silent_stand_in() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        url
    }

    /// A call that gets no answer in time is an error like no answer at all,
    /// a read sooner than a write, so a saga's pass never waits on Stripe
    /// for longer than that.
    #[tokio::test]
    async fn a_call_stripe_does_not_answer_in_time_fails() {
        let silent = StripeGateway::new(Some(silent_stand_in().await))
            .with_timeouts(Duration::from_millis(200), Duration::from_millis(600));
        let started = std::time::Instant::now();
        let err = silent
            .payment_status("sk_test_123", "pi_1")
            .await
            .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "a read's deadline"
        );
        assert!(err.to_string().to_lowercase().contains("time"), "{err:#}");
        assert!(refusal(&err).is_none() && err.downcast_ref::<Busy>().is_none());
        let started = std::time::Instant::now();
        let err = silent
            .open_payment("sk_test_123", payment())
            .await
            .unwrap_err();
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(500) && waited < Duration::from_millis(1500),
            "a write's deadline: {waited:?}"
        );
        assert!(refusal(&err).is_none(), "{err:#}");
    }

    #[test]
    fn a_payment_is_cancelled_unless_confirmed() {
        for cancellable in [
            PaymentIntentStatus::RequiresPaymentMethod,
            PaymentIntentStatus::RequiresConfirmation,
            PaymentIntentStatus::RequiresAction,
        ] {
            assert_eq!(settled(&cancellable), None, "{cancellable:?}");
        }
        assert_eq!(
            settled(&PaymentIntentStatus::RequiresCapture),
            Some(Cancellation::Authorized),
            "its money is held for an order"
        );
        assert_eq!(
            settled(&PaymentIntentStatus::Processing),
            Some(Cancellation::Confirming)
        );
        assert_eq!(
            settled(&PaymentIntentStatus::Succeeded),
            Some(Cancellation::Paid)
        );
        assert_eq!(
            settled(&PaymentIntentStatus::Canceled),
            Some(Cancellation::Cancelled)
        );
    }
}
