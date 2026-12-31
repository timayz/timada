//! What the dashboard answers a storefront over HTTP (`/store/*`: the
//! carts, the orders, the shoppers' accounts, the forms), answered by the
//! preview from its own store, so the library asks as it asks a dashboard
//! and reads the answers it reads from one.
//!
//! The carts are the real thing: a cart takes what is added, prices it from
//! the sample catalogue with the shop's offers and codes, and refuses what
//! a dashboard refuses. An order is read from its events. What a dashboard
//! does with the world is not done: a payment asked for is refused (no
//! card is charged), a sign-in code is any six digits (no mail is sent), a
//! message, a review or a newsletter sign-up is thanked for and dropped.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use evento::ProjectionAggregate as _;
use serde_json::{Value, json};
use timada_orders::aggregator as sale;
use timada_orders::wire::{
    CartAnswer, DiscountCode, ParcelAnswer, Refusal, RequestAnswer, Started, TrackingAnswer,
};
use timada_orders::{
    CancelPath, CartItem, Checkout, OrderError, OrderState, PAYMENTS_UNAVAILABLE, STOREFRONT_ACTOR,
    ShippingAddress, StoreCatalog,
};
use topcoat_router::{Method, StatusCode};

use super::sales::{EMAIL, saved_addresses};
use super::{ACTOR, TRACKING_KEY, now};
use crate::store::Store;

/// The session tokens of the sample shoppers: the regular one, and one
/// whose account holds nothing. A token made by signing in with another
/// address carries that address after [`NEW`].
pub(crate) const REGULAR: &str = "preview-regular";
pub(crate) const NEW: &str = "preview-new";

/// The token of the newsletter links the preview knows.
pub(crate) const NEWSLETTER_TOKEN: &str = "preview-newsletter";

/// The status and JSON body to answer; no body for a status that has none.
pub(crate) type Answer = (StatusCode, Option<Value>);

/// What the preview remembers beside its store: what a dashboard keeps
/// outside the tenant's streams, or knows from the clock.
pub(crate) struct Desk {
    /// How long ago each order is said to have been placed, in seconds, for
    /// the ones that are not as young as their events.
    backdated: HashMap<String, u64>,
    /// The regular shopper's orders, newest first.
    pub history: Vec<String>,
    /// The regular shopper's saved addresses, by id.
    addresses: Mutex<Vec<(String, ShippingAddress)>>,
    /// Whether the regular shopper takes the newsletter.
    newsletter: AtomicBool,
}

impl Desk {
    pub(crate) fn new(backdated: HashMap<String, u64>) -> Self {
        Self {
            backdated,
            history: Vec::new(),
            addresses: Mutex::new(
                saved_addresses()
                    .into_iter()
                    .enumerate()
                    .map(|(n, address)| (format!("preview-address-{n}"), address))
                    .collect(),
            ),
            newsletter: AtomicBool::new(true),
        }
    }

    /// Has `order_id` answered as placed `secs` ago.
    pub(crate) fn backdate(&mut self, order_id: &str, secs: u64) {
        self.backdated.insert(order_id.to_owned(), secs);
    }

    /// The order as it is told: placed when the preview says it was.
    fn placed(&self, mut order: OrderState) -> OrderState {
        if let Some(secs) = self.backdated.get(&order.id) {
            order.placed_at = order.placed_at.saturating_sub(*secs);
            for at in [
                &mut order.paid_at,
                &mut order.fulfilled_at,
                &mut order.cancelled_at,
            ] {
                // The day after it was placed, at the earliest.
                *at = at.map(|at| at.saturating_sub(secs.saturating_sub(24 * 60 * 60)));
            }
        }
        order
    }
}

/// A call as the library made it.
pub(crate) struct Call<'a> {
    pub method: &'a Method,
    /// The path below `/store/`, without a query.
    pub path: &'a str,
    pub query: &'a str,
    /// `X-Shopper-Token`, when the call carries one.
    pub shopper: Option<&'a str>,
    pub body: &'a [u8],
}

impl Call<'_> {
    fn json<T: serde::de::DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_slice(self.body).ok()
    }

    /// One field of a form body, or of the query.
    fn field(&self, name: &str) -> Option<String> {
        [self.body, self.query.as_bytes()]
            .into_iter()
            .filter_map(|source| serde_urlencoded::from_bytes::<Vec<(String, String)>>(source).ok())
            .flatten()
            .find_map(|(key, value)| (key == name).then_some(value))
    }
}

fn ok<T: serde::Serialize>(body: &T) -> anyhow::Result<Answer> {
    Ok((StatusCode::OK, Some(serde_json::to_value(body)?)))
}

fn status(status: StatusCode) -> anyhow::Result<Answer> {
    Ok((status, None))
}

fn error(status: StatusCode, code: &str) -> anyhow::Result<Answer> {
    Ok((status, Some(json!({ "error": code }))))
}

fn not_found(code: &str) -> anyhow::Result<Answer> {
    error(StatusCode::NOT_FOUND, code)
}

/// A refusal as a dashboard answers it, or the failure itself for one that
/// is not the shopper's doing.
fn refused(err: OrderError) -> anyhow::Result<Answer> {
    match err {
        OrderError::CartNotFound => not_found("cart_not_found"),
        OrderError::OrderNotFound => not_found("order_not_found"),
        err => match Refusal::of(&err) {
            Some(refusal) => Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(serde_json::to_value(refusal)?),
            )),
            None => Err(err.into()),
        },
    }
}

/// `{}` for a write that went through, or its refusal.
fn written<T>(outcome: Result<T, OrderError>) -> anyhow::Result<Answer> {
    match outcome {
        Ok(_) => ok(&json!({})),
        Err(err) => refused(err),
    }
}

impl Store {
    fn desk(&self) -> &Desk {
        self.preview_desk()
            .expect("the preview's routes are a preview's only")
    }

    /// Answers one call to `/store/{path}` as a dashboard would.
    pub(crate) async fn desk_answer(&self, call: Call<'_>) -> anyhow::Result<Answer> {
        // A cart may be asked for a country (`?country=GB`): the sample
        // shop prices one apart, and quotes it as a dashboard does.
        let path = call.path.split('?').next().unwrap_or_default();
        let segments: Vec<&str> = path.split('/').collect();
        let get = *call.method == Method::GET;
        let post = *call.method == Method::POST;
        match segments.as_slice() {
            ["carts"] if post => self.desk_start_cart(&call).await,
            ["carts", cart_id] if get => {
                let country = call
                    .path
                    .split_once('?')
                    .map_or(call.query, |(_, query)| query);
                let country = serde_urlencoded::from_str::<Vec<(String, String)>>(country)
                    .ok()
                    .into_iter()
                    .flatten()
                    .find_map(|(key, value)| (key == "country").then_some(value));
                self.desk_cart(cart_id, country.as_deref()).await
            }
            ["carts", cart_id, rest @ ..] => self.desk_cart_call(&call, cart_id, rest).await,
            ["orders", order_id, rest @ ..] => self.desk_order_call(&call, order_id, rest).await,
            ["shoppers", rest @ ..] => self.desk_shopper_call(&call, rest).await,
            ["newsletter"] if post => status(StatusCode::ACCEPTED),
            ["newsletter", "confirm"] if post => match call.field("token").as_deref() {
                Some(NEWSLETTER_TOKEN) => ok(&json!({ "status": "confirmed" })),
                _ => error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    timada_newsletter::NEWSLETTER_INVALID_LINK,
                ),
            },
            ["newsletter", "unsubscribe"] if post => match call.field("token").as_deref() {
                Some(NEWSLETTER_TOKEN) => status(StatusCode::NO_CONTENT),
                _ => error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    timada_newsletter::NEWSLETTER_INVALID_LINK,
                ),
            },
            ["contact"] if post => Ok((
                StatusCode::CREATED,
                Some(json!({ "id": "preview-message" })),
            )),
            ["reviews"] | ["reviews", "revise"] if post => {
                Ok((StatusCode::CREATED, Some(json!({ "id": "preview-review" }))))
            }
            ["automations", "opt-out"] if post => status(StatusCode::NO_CONTENT),
            // Nothing to offer: the address form takes what is typed.
            ["places"] if get => ok(&crate::Places::default()),
            _ => not_found("not_found"),
        }
    }

    fn desk_orders(&self) -> timada_orders::Command<evento::Evento> {
        timada_orders::Command::unscoped(self.local().clone())
    }

    async fn desk_start_cart(&self, call: &Call<'_>) -> anyhow::Result<Answer> {
        let Some(item) = call.json::<CartItem>() else {
            return error(StatusCode::BAD_REQUEST, "bad_request");
        };
        match self.desk_orders().start_cart(STOREFRONT_ACTOR, item).await {
            Ok(id) => Ok((
                StatusCode::CREATED,
                Some(serde_json::to_value(Started { id })?),
            )),
            Err(err) => refused(err),
        }
    }

    /// The cart priced from the catalogue as it stands, for `country` when
    /// the storefront says where the shopper is: at that country's prices
    /// and in its currency when the sample shop prices it apart, which the
    /// answer then says, as a dashboard's does.
    async fn desk_cart(&self, cart_id: &str, country: Option<&str>) -> anyhow::Result<Answer> {
        let orders = self.desk_orders();
        let Some(cart) = orders.load_cart(cart_id).await? else {
            return not_found("cart_not_found");
        };
        let markets: Vec<String> = timada_catalog::Command::unscoped(self.local().clone())
            .load_markets()
            .await?
            .into_iter()
            .map(|market| market.country)
            .collect();
        let country = country.map(str::to_ascii_uppercase).filter(|country| {
            country.len() == 2 && country.bytes().all(|byte| byte.is_ascii_uppercase())
        });
        let priced_for = country.clone().filter(|country| markets.contains(country));
        let catalog = StoreCatalog(&orders);
        let quote = match orders
            .quote_from(&cart, country.as_deref(), &catalog, &catalog)
            .await
        {
            Ok(quote) => quote,
            Err(err) => return refused(err),
        };
        let shipping_methods = orders.shipping_methods().await?;
        ok(&CartAnswer {
            cart,
            quote,
            shipping_methods,
            priced_for,
            markets,
            tax: None,
        })
    }

    async fn desk_cart_call(
        &self,
        call: &Call<'_>,
        cart_id: &str,
        rest: &[&str],
    ) -> anyhow::Result<Answer> {
        let orders = self.desk_orders();
        let post = *call.method == Method::POST;
        match rest {
            ["items"] | ["quantity"] if post => {
                let Some(item) = call.json::<CartItem>() else {
                    return error(StatusCode::BAD_REQUEST, "bad_request");
                };
                if rest == ["items"] {
                    written(orders.add_to_cart(STOREFRONT_ACTOR, cart_id, item).await)
                } else {
                    written(
                        orders
                            .set_cart_quantity(STOREFRONT_ACTOR, cart_id, item)
                            .await,
                    )
                }
            }
            ["discount"] if post => {
                let Some(code) = call.json::<DiscountCode>() else {
                    return error(StatusCode::BAD_REQUEST, "bad_request");
                };
                written(
                    orders
                        .apply_discount(STOREFRONT_ACTOR, cart_id, &code.code)
                        .await,
                )
            }
            ["discount", "remove"] if post => {
                written(orders.remove_discount(STOREFRONT_ACTOR, cart_id).await)
            }
            // Asked to pay: the request is recorded as a shop's is, and
            // refused at once, as by a shop that takes no payment. Nothing
            // is asked of a payment provider.
            ["checkout"] if post => {
                let Some(checkout) = call.json::<Checkout>() else {
                    return error(StatusCode::BAD_REQUEST, "bad_request");
                };
                let request_id = match orders
                    .request_checkout(STOREFRONT_ACTOR, cart_id, checkout)
                    .await
                {
                    Ok(id) => id,
                    Err(err) => return refused(err),
                };
                orders
                    .refuse_payment_request(ACTOR, cart_id, &request_id, PAYMENTS_UNAVAILABLE)
                    .await?;
                self.desk_request(cart_id, &request_id).await
            }
            ["requests", request_id] => self.desk_request(cart_id, request_id).await,
            ["order"] => match orders.load_order_of_cart(cart_id).await? {
                Some(order) => ok(&self.desk().placed(order)),
                None => not_found("order_not_found"),
            },
            _ => not_found("not_found"),
        }
    }

    async fn desk_request(&self, cart_id: &str, request_id: &str) -> anyhow::Result<Answer> {
        let Some(cart) = self.desk_orders().load_cart(cart_id).await? else {
            return not_found("cart_not_found");
        };
        let Some(request) = cart.request(request_id) else {
            return not_found("payment_not_found");
        };
        ok(&RequestAnswer {
            request_id: request.request_id.clone(),
            answer: request.answer.clone(),
        })
    }

    async fn desk_parcels(&self, order_id: &str) -> anyhow::Result<Vec<ParcelAnswer>> {
        Ok(self
            .desk_orders()
            .load_shipment(order_id)
            .await?
            .map(|shipment| shipment.parcels.into_iter().map(Into::into).collect())
            .unwrap_or_default())
    }

    async fn desk_order_call(
        &self,
        call: &Call<'_>,
        order_id: &str,
        rest: &[&str],
    ) -> anyhow::Result<Answer> {
        let orders = self.desk_orders();
        let Some(order) = orders.load_order(order_id).await? else {
            return not_found("order_not_found");
        };
        let post = *call.method == Method::POST;
        match rest {
            [] => ok(&self.desk().placed(order)),
            ["parcels"] => ok(&self.desk_parcels(order_id).await?),
            ["tracking"] => {
                if call.field("key").as_deref() != Some(TRACKING_KEY) {
                    return not_found("order_not_found");
                }
                let parcels = self.desk_parcels(order_id).await?;
                ok(&TrackingAnswer::of(&self.desk().placed(order), parcels))
            }
            ["documents"] => {
                let invoicing = timada_invoicing::Command::unscoped(self.local().clone());
                let mut documents = Vec::new();
                documents.extend(invoicing.load_invoice_of_order(order_id).await?);
                for refund_id in &order.refund_ids {
                    documents.extend(invoicing.load_credit_note_of_refund(refund_id).await?);
                }
                ok(&documents)
            }
            // Settled at once, where a dashboard asks the payment provider
            // first: a hold is given back, or money taken at checkout is
            // refunded, and the order is cancelled.
            ["cancel"] if post => {
                match orders.request_shopper_cancellation(order_id).await {
                    Ok(CancelPath::Release { payment_id }) => {
                        let order = orders
                            .load_order(order_id)
                            .await?
                            .ok_or(OrderError::OrderNotFound)?;
                        order
                            .write()?
                            .event(&sale::PaymentReleased {
                                payment_id,
                                released_by: ACTOR.to_owned(),
                            })
                            .event(&sale::Cancelled {
                                reason: "Demandée par le client".to_owned(),
                                cancelled_by: ACTOR.to_owned(),
                            })
                            .commit(self.local())
                            .await?;
                    }
                    Ok(CancelPath::Refund) => {
                        let order = orders
                            .load_order(order_id)
                            .await?
                            .ok_or(OrderError::OrderNotFound)?;
                        let outstanding = order.outstanding_cents();
                        if outstanding > 0 || order.pending_refund.is_some() {
                            let pending =
                                orders.request_refund(ACTOR, order_id, outstanding).await?;
                            orders
                                .record_refund(
                                    ACTOR,
                                    order_id,
                                    &format!("re_preview_{order_id}"),
                                    pending.amount_cents,
                                )
                                .await?;
                        }
                        orders.complete_cancellation(order_id).await?;
                    }
                    Ok(CancelPath::Done) => {}
                    Err(err) => return refused(err),
                }
                match orders.load_order(order_id).await? {
                    Some(order) => ok(&self.desk().placed(order)),
                    None => not_found("order_not_found"),
                }
            }
            _ => not_found("not_found"),
        }
    }

    /// The e-mail address `token` signs in, for a token the preview knows.
    fn desk_shopper(token: Option<&str>) -> Option<String> {
        match token? {
            REGULAR => Some(EMAIL.to_owned()),
            NEW => Some("nouveau.client@example.com".to_owned()),
            token => token
                .strip_prefix(NEW)
                .and_then(|rest| rest.strip_prefix(':'))
                .map(str::to_owned),
        }
    }

    async fn desk_shopper_call(&self, call: &Call<'_>, rest: &[&str]) -> anyhow::Result<Answer> {
        let get = *call.method == Method::GET;
        let post = *call.method == Method::POST;
        // The calls anyone makes: asking for a code, and trading it.
        match rest {
            ["code"] if post => return status(StatusCode::ACCEPTED),
            ["session"] if post => {
                let email = call.field("email").unwrap_or_default();
                let code = call.field("code").unwrap_or_default();
                if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
                    return error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        timada_shoppers::SHOPPER_WRONG_CODE,
                    );
                }
                let token = if email.trim().eq_ignore_ascii_case(EMAIL) {
                    REGULAR.to_owned()
                } else {
                    format!("{NEW}:{}", email.trim().to_lowercase())
                };
                return Ok((
                    StatusCode::CREATED,
                    Some(json!({ "token": token, "expires_at": now() + 30 * 24 * 60 * 60 })),
                ));
            }
            _ => {}
        }
        let Some(email) = Self::desk_shopper(call.shopper) else {
            return error(StatusCode::UNAUTHORIZED, crate::SHOPPER_SIGNED_OUT);
        };
        let regular = call.shopper == Some(REGULAR);
        let desk = self.desk();
        match rest {
            ["me"] if get => {
                let addresses: Vec<Value> = if regular {
                    let addresses = desk
                        .addresses
                        .lock()
                        .unwrap_or_else(|held| held.into_inner());
                    addresses
                        .iter()
                        .enumerate()
                        .map(|(n, (id, address))| {
                            json!({
                                "id": id,
                                "saved_at": now().saturating_sub((n as u64 + 1) * 40 * 24 * 60 * 60),
                                "address": address,
                            })
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                ok(&json!({
                    "id": if regular { "preview-shopper" } else { "preview-shopper-new" },
                    "email": email,
                    "registered_at": if regular { now().saturating_sub(400 * 24 * 60 * 60) } else { now() },
                    "addresses": addresses,
                }))
            }
            ["orders"] if get => {
                let mut orders = Vec::new();
                if regular {
                    let gateway = self.desk_orders();
                    for id in &desk.history {
                        if let Some(order) = gateway.load_order(id).await? {
                            let order = desk.placed(order);
                            orders.push(json!({
                                "id": order.id,
                                "reference": order.reference,
                                "status": order.status.as_str(),
                                "item_count": order.lines.iter().map(|line| line.quantity).sum::<u32>(),
                                "total_cents": order.total_cents,
                                "currency": order.currency,
                                "placed_at": order.placed_at,
                            }));
                        }
                    }
                }
                ok(&json!({ "orders": orders }))
            }
            ["newsletter"] if get => {
                ok(&json!({ "subscribed": regular && desk.newsletter.load(Ordering::Relaxed) }))
            }
            ["newsletter"] if post => {
                if regular {
                    let subscribed = call.field("subscribed").as_deref() == Some("true");
                    desk.newsletter.store(subscribed, Ordering::Relaxed);
                }
                status(StatusCode::NO_CONTENT)
            }
            ["addresses"] if post => Ok((
                StatusCode::CREATED,
                Some(json!({ "id": "preview-address-kept" })),
            )),
            ["addresses", "remove"] if post => {
                if let (true, Some(id)) = (regular, call.field("address_id")) {
                    desk.addresses
                        .lock()
                        .unwrap_or_else(|held| held.into_inner())
                        .retain(|(kept, _)| *kept != id);
                }
                status(StatusCode::NO_CONTENT)
            }
            ["sign-out"] | ["sign-out-everywhere"] | ["delete"] if post => {
                status(StatusCode::NO_CONTENT)
            }
            _ => not_found("not_found"),
        }
    }
}
