//! Places a shop's paid orders on AliExpress with the company's account: every
//! item of the order imported from AliExpress is bought there, shipped
//! straight to the shopper by AliExpress's own delivery. The
//! subscription below places the orders the shop wants placed as they come
//! (`auto_forward`) and the ones the merchant asked for. Each push from
//! AliExpress ([`super::webhook`]) reads them again, the sweep ([`super::sync`])
//! when no push came for a while, until AliExpress gives their parcel numbers,
//! and the shop's order is fulfilled with them.
//!
//! An order is placed on AliExpress, on the company's account, for a
//! payment the provider holds: one written into the shop's store by other
//! means than the checkout names no payment the provider knows as the shop's, and is refused
//! (timada #431).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::db::Db;
use evento::{
    Evento, Executor,
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_aliexpress::aggregator::forward::{
    Billed, Checked, Done, Dropped, ForwardItem, Requested,
};
use timada_aliexpress::{
    ALIEXPRESS_SUPPLIER, AeError, AliexpressError, Client, ForwardState, ForwardStatus, PlaceItem,
    PlaceOrder, PlacedRecord, Placement, TRACKING_ENGLISH, choose_service, delivery_country,
    describe_options, forward_id, forward_items, logistics_address, nothing_told_yet,
    replacement_forward_id, tracking_language,
};
use timada_orders::{OrderError, OrderLine, OrderState, OrderStatus, ParcelNews, ParcelStatus};
use timada_tenancy::{CompanyState, TenantState};

use super::{ALIEXPRESS_ACTOR, Aliexpress};
use crate::payments::{OrderPayment, Payments};

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/aliexpress-forward";

/// An order placed longer ago than this is history being replayed: not
/// placed on AliExpress now (the merchant may still ask).
const ORDER_WINDOW_SECS: u64 = 60 * 60;

/// A request older than this is history being replayed.
const REQUEST_WINDOW_SECS: u64 = 10 * 60;

/// How many times what AliExpress took is written before it is only logged,
/// and the pause before the second try, doubled each time after: writes
/// paused for a moment, a node rejoining, another write at the same moment.
const RECORD_ATTEMPTS: u32 = 5;
#[cfg(not(test))]
const RECORD_RETRY_PAUSE: Duration = Duration::from_millis(500);
#[cfg(test)]
const RECORD_RETRY_PAUSE: Duration = Duration::from_millis(5);

/// Why a forward failed when AliExpress may have the order all the same: it
/// did not answer the order, or the node placing it stopped, or could not
/// record the answer. Never placed again on its own.
pub const MAY_HAVE_PLACED: &str = "AliExpress did not answer: look at the account's orders on AliExpress before placing this one again.";

/// How placing one order went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardResult {
    /// AliExpress took it, as these orders.
    Placed(Vec<String>),
    /// AliExpress took it a second time, as these orders, for a forward an
    /// overlapping attempt placed: recorded beside them, to cancel there.
    AlsoPlaced(Vec<String>),
    /// AliExpress took it, as these orders, and the store would not record
    /// them: kept on this node (and in the log) until the sweep records them.
    Unrecorded(Vec<String>),
    /// Another node took it on, or it is no longer to place.
    Skipped,
    /// Its company's account placed as many orders as it may for now
    /// ([`AliexpressConfig::orders_per_hour`](crate::config::AliexpressConfig::orders_per_hour)):
    /// it stays asked for, and the sweep places it from then on (unix
    /// seconds).
    Paced(u64),
    /// Nothing was placed; recorded on the forward.
    Failed(String),
}

/// How reading one placed order again went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResult {
    /// Read; `fulfilled` once the shop's order was fulfilled from it.
    Checked { fulfilled: bool },
    /// No longer read again.
    Done,
    /// Another node read it in between, or it is not placed.
    Skipped,
}

/// How following a closed forward's parcels went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Followed {
    /// How many parcels had news.
    pub changed: usize,
    /// Nothing is left to follow: every parcel is at the door
    /// ([`ParcelStatus::Delivered`]), or the shop's order is not one whose parcels
    /// are followed (fulfilled by hand, cancelled). Never for a forward
    /// still open.
    pub over: bool,
}

/// What AliExpress said when asked now where an order's parcels are
/// ([`Aliexpress::ask_parcels`]).
#[derive(Debug, Default)]
pub struct ParcelsAsked {
    /// Whether the shop's company has an access AliExpress still takes:
    /// nothing was asked without one.
    pub connected: bool,
    /// The language the shopper reads the order's page in (`fr`), which the
    /// second question is asked in when AliExpress has a site in it.
    pub language: Option<String>,
    /// One per AliExpress order with a parcel and per language asked in.
    pub answers: Vec<ParcelsAnswer>,
}

/// One answer to one question.
#[derive(Debug)]
pub struct ParcelsAnswer {
    pub ae_order_id: String,
    /// The language asked in, as AliExpress names it (`en_US`, `fr_FR`).
    pub asked_in: String,
    /// What AliExpress answered, as it gave it (JSON); `None` when it
    /// refused the call or did not answer.
    pub said: Option<String>,
    /// The parcels read from it, or the code and the message of its
    /// refusal.
    pub read: Result<Vec<timada_orders::ParcelNews>, (String, String)>,
}

/// The language a shopper reads their order's page in: the one they ordered
/// in (`ordered`, their browser's in a shop read in one language) when the
/// shop is read in it, else the shop's main one. A shop that never said what
/// it is read in is read in its storefront's own language, which only the
/// storefront knows: the shopper's own is the best guess.
fn read_in(ordered: Option<&str>, shop: Option<&timada_pages::ShopLanguages>) -> Option<String> {
    let ordered = ordered
        .map(|language| language.trim().to_ascii_lowercase())
        .filter(|language| !language.is_empty());
    match (shop, ordered) {
        (Some(shop), Some(ordered)) if shop.has(&ordered) => Some(ordered),
        (Some(shop), _) => Some(shop.main.clone()),
        (None, ordered) => ordered,
    }
}

/// Why placing an order failed, for the merchant, and whether it is placed
/// again on its own: only a failure before AliExpress was asked to place it
/// (AliExpress or the payment provider not answering, the store failing),
/// when nothing can have been bought (#470).
struct Refusal {
    reason: String,
    retry: bool,
    /// The shop's product and variant AliExpress cannot fill, when that is
    /// why: the order is told, so its page proposes replacements (#973).
    unfilled: Option<(String, Option<String>)>,
}

impl Refusal {
    /// For the merchant to decide.
    fn refused(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            retry: false,
            unfilled: None,
        }
    }

    /// Nothing was bought, and trying again later may well work.
    fn for_now(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            retry: true,
            unfilled: None,
        }
    }

    /// AliExpress cannot fill `item` (it stopped selling it, ran out, or
    /// does not deliver it there): for the merchant to decide, with the
    /// order knowing which of its goods are missing.
    fn unfilled(item: &timada_aliexpress::PlannedItem, reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            retry: false,
            unfilled: Some((item.product_id.clone(), item.variant_id.clone())),
        }
    }
}

impl From<AeError> for Refusal {
    fn from(err: AeError) -> Self {
        if err.retryable {
            tracing::warn!(reason = %describe(&err), "AliExpress call to retry");
            Refusal::for_now("AliExpress did not answer; it is placed again in a while.")
        } else {
            Refusal::refused(format!("AliExpress refused: {}", describe(&err)))
        }
    }
}

fn describe(err: &AeError) -> String {
    if err.message.is_empty() {
        err.code.clone()
    } else {
        format!("{} ({})", err.message, err.code)
    }
}

impl Aliexpress {
    /// Places the order a forward asks for, on the node that takes it on:
    /// `store` is the store, `db` this node's own record of what AliExpress
    /// took and the store would not take yet, `payments` says whether the
    /// provider holds the order's money.
    pub async fn forward_order<E: evento::Executor + Clone>(
        &self,
        store: &E,
        db: &Db,
        payments: &Payments,
        tenant_id: &str,
        forward_id: &str,
    ) -> anyhow::Result<ForwardResult> {
        let forwards = timada_aliexpress::Command::new(store.clone(), tenant_id);
        // Its account's pace first: an order it may not place yet stays asked
        // for, untouched, and the sweep tries it again (#470).
        if self.orders_per_hour > 0
            && let Some(company_id) = self
                .active_tenant(store, tenant_id)
                .await?
                .and_then(|tenant| tenant.company)
                .map(|link| link.company_id)
            && let Some(until) = self
                .paced_until(db, &company_id, crate::auth::now())
                .await?
        {
            tracing::info!(tenant = %tenant_id, forward = %forward_id, company = %company_id, until, "order waits for its AliExpress account's pace");
            return Ok(ForwardResult::Paced(until));
        }
        if !forwards.start_forward(ALIEXPRESS_ACTOR, forward_id).await? {
            return Ok(ForwardResult::Skipped);
        }
        let Some((forward, version)) = forwards.load_forward_versioned(forward_id).await? else {
            return Ok(ForwardResult::Skipped);
        };
        // The order's own forward buys all it holds from AliExpress; one
        // for a replacement taken once the order was placed buys that alone.
        let whole = forward.id == timada_aliexpress::forward_id(&forward.order_id);
        let placed = match self.prepare(store, payments, tenant_id, &forward).await {
            Ok(prepared) => {
                // The forward's fence, at the version this attempt took it
                // on at: one overtaken meanwhile (asked for again, given up
                // as stalled) asks AliExpress nothing.
                if !forwards
                    .begin_asking(ALIEXPRESS_ACTOR, forward_id, version, &prepared.company_id)
                    .await?
                {
                    tracing::warn!(tenant = %tenant_id, order = %forward.order_id, forward = %forward_id, "placing an order on AliExpress was overtaken: this attempt asks nothing");
                    return Ok(ForwardResult::Skipped);
                }
                self.ask(store, tenant_id, &forward.order_id, prepared, whole)
                    .await?
            }
            Err(refusal) => Err(refusal),
        };
        match placed {
            Ok(placement) => {
                let ae_order_ids = placement.ae_order_ids.clone();
                match record_placement(&forwards, forward_id, placement.clone()).await {
                    Ok(PlacedRecord::Placed) => {
                        tracing::info!(tenant = %tenant_id, order = %forward.order_id, ae_orders = ?ae_order_ids, "order placed on AliExpress");
                        Ok(ForwardResult::Placed(ae_order_ids))
                    }
                    Ok(PlacedRecord::AlsoPlaced) => {
                        tracing::error!(tenant = %tenant_id, order = %forward.order_id, forward = %forward_id, ae_orders = ?ae_order_ids, "AliExpress took an order already placed there a second time: recorded on the forward, to cancel there");
                        Ok(ForwardResult::AlsoPlaced(ae_order_ids))
                    }
                    Err(err) if forward_holds(&forwards, forward_id, &ae_order_ids).await => {
                        // On the forward: only the platform's record of the
                        // numbers failed, which pushes find it by. The sweep
                        // reads the order meanwhile.
                        if matches!(err, AliexpressError::ClaimedElsewhere { .. }) {
                            tracing::error!(tenant = %tenant_id, order = %forward.order_id, forward = %forward_id, ae_orders = ?ae_order_ids, error = %err, "an AliExpress order of this forward is recorded for another one");
                        } else {
                            tracing::warn!(tenant = %tenant_id, order = %forward.order_id, forward = %forward_id, ae_orders = ?ae_order_ids, error = %err, "AliExpress orders recorded on the forward but not for its pushes: read by the sweep");
                        }
                        Ok(ForwardResult::Placed(ae_order_ids))
                    }
                    Err(err) => {
                        // AliExpress has the order and the store would not
                        // take its record: kept on this node until the sweep
                        // records it, and in the log.
                        tracing::error!(tenant = %tenant_id, order = %forward.order_id, forward = %forward_id, ae_orders = ?ae_order_ids, error = %err, "order placed on AliExpress but not recorded yet: kept on this node for the sweep");
                        if let Err(kept) = timada_aliexpress::keep_unrecorded(
                            db,
                            tenant_id,
                            forward_id,
                            &forward.order_id,
                            &placement,
                            crate::auth::now(),
                            &err.to_string(),
                        )
                        .await
                        {
                            tracing::error!(tenant = %tenant_id, order = %forward.order_id, forward = %forward_id, ae_orders = ?ae_order_ids, error = %kept, "nor kept on this node: look for these AliExpress orders before placing it again");
                        }
                        Ok(ForwardResult::Unrecorded(ae_order_ids))
                    }
                }
            }
            Err(Refusal {
                reason,
                retry,
                unfilled,
            }) => {
                tracing::warn!(tenant = %tenant_id, order = %forward.order_id, %reason, retry, "order not placed on AliExpress");
                // The order is told which of its goods are missing before
                // the forward fails, so the card that shows the failure
                // already proposes replacements. An order that takes none
                // (cancelled meanwhile) is left as it is.
                if let Some((product_id, variant_id)) = unfilled {
                    let orders = timada_orders::Command::new(store.clone(), tenant_id);
                    order_write(&forward.order_id, || {
                        orders.record_unfilled_line(
                            ALIEXPRESS_ACTOR,
                            &forward.order_id,
                            &product_id,
                            variant_id.as_deref(),
                            ALIEXPRESS_SUPPLIER,
                            &reason,
                        )
                    })
                    .await?;
                }
                forwards
                    .record_forward_failure(ALIEXPRESS_ACTOR, forward_id, &reason, retry)
                    .await?;
                Ok(ForwardResult::Failed(reason))
            }
        }
    }

    /// Reads all that buying for the shopper what `forward` is for needs
    /// (the order's AliExpress items, or those of one replacement), and
    /// what to ask AliExpress for; or why it cannot be bought.
    async fn prepare<E: evento::Executor + Clone>(
        &self,
        store: &E,
        payments: &Payments,
        tenant_id: &str,
        forward: &ForwardState,
    ) -> Result<Prepared, Refusal> {
        let order_id = forward.order_id.as_str();
        let failed = |err: anyhow::Error| {
            tracing::error!(%tenant_id, %order_id, error = %err, "AliExpress forward failed");
            Refusal::for_now("Placing the order failed on our side; it is placed again in a while.")
        };
        let Some(tenant) = self.active_tenant(store, tenant_id).await.map_err(failed)? else {
            return Err(Refusal::refused("The shop is suspended."));
        };
        let Some(settings) = tenant.aliexpress.as_ref() else {
            return Err(Refusal::refused(
                "Set what the shop buys on AliExpress first.",
            ));
        };
        let Some(company) = self.company_of(store, &tenant).await.map_err(failed)? else {
            return Err(Refusal::refused("Link the shop to its company first."));
        };
        let Some(client) = self.client_of(store, &company).map_err(failed)? else {
            return Err(Refusal::refused(
                "Connect the company's AliExpress account first.",
            ));
        };
        let orders = timada_orders::Command::new(store.clone(), tenant_id);
        let Some(order) = orders.load_order(order_id).await.map_err(failed)? else {
            return Err(Refusal::refused("The order does not exist."));
        };
        // Checked here to say why early; the order's fence checks again, at
        // the very moment AliExpress is asked.
        order
            .may_order_from_supplier(crate::auth::now())
            .map_err(|err| not_placeable(err).unwrap_or_else(|err| failed(err.into())))?;
        // The provider's word, not the order's: the money is held for what
        // the company is about to buy.
        let held = payments.order_payment(&tenant, &order).await.map_err(|err| {
            tracing::warn!(%tenant_id, %order_id, error = %err, "the payment provider did not answer about an order to place on AliExpress");
            Refusal::for_now(
                "The payment provider did not answer; it is placed again in a while.",
            )
        })?;
        match held {
            OrderPayment::Held => {}
            OrderPayment::Gone => {
                return Err(Refusal::refused(
                    "The provider no longer holds the order's payment.",
                ));
            }
            OrderPayment::Unknown => {
                tracing::warn!(%tenant_id, %order_id, payment = %order.payment.payment_id, "an order to place on AliExpress names a payment the provider does not know as this shop's");
                return Err(Refusal::refused(
                    "The provider holds no payment for this order: it was not placed through the shop's checkout.",
                ));
            }
        }
        let lines = if forward.id == forward_id(order_id) {
            order.lines.clone()
        } else {
            let Some(lines) = replacement_lines(&order, &forward.id) else {
                return Err(Refusal::refused(
                    "The order no longer holds the replacement this was to buy.",
                ));
            };
            lines
        };
        let links = order_links(store, tenant_id, &lines)
            .await
            .map_err(failed)?;
        let plan = forward_items(&lines, &links);
        if plan.items.is_empty() {
            return Err(Refusal::refused(
                "No item of this order comes from AliExpress.",
            ));
        }
        let country = delivery_country(&order.shipping.country, &order.shipping.postal_code);
        let mut market = Aliexpress::market_of(settings);
        market.ship_to_country = country.clone();
        let mut address = logistics_address(
            &order.shipping,
            order.language.as_deref(),
            settings.order_phone.as_deref(),
        );
        let places = timada_aliexpress::places_of(&country);
        if let Some(places) = places {
            places.apply(&mut address);
        }
        let province = places
            .filter(|places| places.names_province(&address.province))
            .map(|_| address.province.clone());
        let (items, bought) = fill(
            &client,
            &market,
            &country,
            province.as_deref(),
            &plan.items,
            &order.reference,
        )
        .await?;
        if address.mobile_no.is_empty() {
            return Err(Refusal::refused(
                "AliExpress needs a phone number: the shopper gave none and the shop has none set for its orders on the AliExpress page."
                    .to_owned(),
            ));
        }
        Ok(Prepared {
            client,
            company_id: company.id.clone(),
            request: PlaceOrder {
                address,
                items,
                try_to_pay: settings.try_to_pay,
                pay_currency: settings.currency.clone(),
            },
            bought,
            complete: plan.complete,
        })
    }

    /// The euro's reference rates, for what is told in the currency an
    /// order was paid in.
    pub(crate) fn euro_rates(&self) -> &dyn crate::ecb::EuroRates {
        self.euro_rates.as_ref()
    }

    /// Why `lines` could not be bought on AliExpress for `order` now, if
    /// anything: what a shopper is about to be offered in place of goods
    /// AliExpress no longer has is checked as an order is before it is
    /// placed (still sold, enough of it, a delivery to the order's country
    /// that can be followed), so nothing is offered that could not be
    /// sent. Lines the shop does not buy there, or a shop not connected to
    /// it, have nothing to check.
    pub async fn replacement_refusal<E: evento::Executor + Clone>(
        &self,
        store: &E,
        tenant_id: &str,
        order: &timada_orders::OrderState,
        lines: &[OrderLine],
    ) -> anyhow::Result<Option<String>> {
        let Some(tenant) = self.active_tenant(store, tenant_id).await? else {
            return Ok(None);
        };
        let Some(settings) = tenant.aliexpress.as_ref() else {
            return Ok(None);
        };
        let Some(company) = self.company_of(store, &tenant).await? else {
            return Ok(None);
        };
        let Some(client) = self.client_of(store, &company)? else {
            return Ok(None);
        };
        let links = order_links(store, tenant_id, lines).await?;
        let plan = forward_items(lines, &links);
        if plan.items.is_empty() {
            return Ok(None);
        }
        let country = delivery_country(&order.shipping.country, &order.shipping.postal_code);
        let mut market = Aliexpress::market_of(settings);
        market.ship_to_country = country.clone();
        let mut address = logistics_address(
            &order.shipping,
            order.language.as_deref(),
            settings.order_phone.as_deref(),
        );
        let places = timada_aliexpress::places_of(&country);
        if let Some(places) = places {
            places.apply(&mut address);
        }
        let province = places
            .filter(|places| places.names_province(&address.province))
            .map(|_| address.province.clone());
        let filled = fill(
            &client,
            &market,
            &country,
            province.as_deref(),
            &plan.items,
            &order.reference,
        )
        .await;
        Ok(filled.err().map(|refusal| refusal.reason))
    }

    /// Asks AliExpress for a prepared order: what it took, or why nothing
    /// was placed. An error is a store that would not record that AliExpress
    /// may have the order: the forward is left taken on, for the sweep.
    ///
    /// `whole`: it is the order itself that is placed, fenced on the order
    /// (below). A replacement bought once the order was placed is not: the
    /// order already knows AliExpress may hold goods of it, which is all the
    /// fence tells a cancellation, and how this purchase goes says nothing
    /// of the order's own. It is only checked to be one to buy for still.
    async fn ask<E: evento::Executor + Clone>(
        &self,
        store: &E,
        tenant_id: &str,
        order_id: &str,
        prepared: Prepared,
        whole: bool,
    ) -> anyhow::Result<Result<Placement, Refusal>> {
        let orders = timada_orders::Command::new(store.clone(), tenant_id);
        if !whole {
            return self.ask_more(&orders, tenant_id, order_id, prepared).await;
        }
        // The fence: written on the order at the version read, right before
        // AliExpress is asked, so a shopper or merchant cancelling at the same
        // moment either stops it here or finds it written.
        if let Err(err) = orders
            .begin_supplier_order(
                ALIEXPRESS_ACTOR,
                order_id,
                ALIEXPRESS_SUPPLIER,
                crate::auth::now(),
            )
            .await
        {
            return Ok(Err(not_placeable(err).unwrap_or_else(|err| {
                tracing::error!(%tenant_id, %order_id, error = %err, "AliExpress forward failed");
                Refusal::for_now(
                    "Placing the order failed on our side; it is placed again in a while.",
                )
            })));
        }
        let ae_order_ids = match prepared.client.place_order(&prepared.request).await {
            Ok(ids) => ids,
            // Either way the order is told before the forward is, tried like
            // a placement's record: an attempt left open on a failed forward
            // would keep the fence for good. One the store never takes leaves
            // the forward taken on, for the stall sweep, which tells the order
            // AliExpress may have it.
            Err(err) if err.may_have_placed() => {
                // A later attempt that AliExpress refuses must not take the
                // fence down while this one may be there.
                order_write(order_id, || {
                    orders.record_supplier_uncertainty(
                        ALIEXPRESS_ACTOR,
                        order_id,
                        ALIEXPRESS_SUPPLIER,
                        MAY_HAVE_PLACED,
                    )
                })
                .await?;
                return Ok(Err(Refusal::refused(MAY_HAVE_PLACED)));
            }
            Err(err) => {
                let reason = format!("AliExpress refused the order: {}", describe(&err));
                // It surely took nothing: the shopper may cancel again, unless
                // an earlier attempt may be there.
                order_write(order_id, || {
                    orders.record_supplier_refusal(
                        ALIEXPRESS_ACTOR,
                        order_id,
                        ALIEXPRESS_SUPPLIER,
                        &reason,
                    )
                })
                .await?;
                return Ok(Err(Refusal::refused(reason)));
            }
        };
        Ok(Ok(Placement {
            ae_order_ids,
            items: prepared.bought,
            pay_requested: prepared.request.try_to_pay,
            complete: prepared.complete,
        }))
    }

    /// [`Self::ask`] for a replacement bought once the order was placed:
    /// nothing is written on the order, which is read once more right
    /// before AliExpress is asked.
    async fn ask_more<E: evento::Executor + Clone>(
        &self,
        orders: &timada_orders::Command<E>,
        tenant_id: &str,
        order_id: &str,
        prepared: Prepared,
    ) -> anyhow::Result<Result<Placement, Refusal>> {
        let placeable = match orders.load_order(order_id).await? {
            Some(order) => order.may_order_from_supplier(crate::auth::now()),
            None => Err(OrderError::OrderNotFound),
        };
        if let Err(err) = placeable {
            return Ok(Err(not_placeable(err).unwrap_or_else(|err| {
                tracing::error!(%tenant_id, %order_id, error = %err, "AliExpress forward failed");
                Refusal::for_now(
                    "Placing the order failed on our side; it is placed again in a while.",
                )
            })));
        }
        match prepared.client.place_order(&prepared.request).await {
            Ok(ae_order_ids) => Ok(Ok(Placement {
                ae_order_ids,
                items: prepared.bought,
                pay_requested: prepared.request.try_to_pay,
                complete: prepared.complete,
            })),
            Err(err) if err.may_have_placed() => Ok(Err(Refusal::refused(MAY_HAVE_PLACED))),
            Err(err) => Ok(Err(Refusal::refused(format!(
                "AliExpress refused the order: {}",
                describe(&err)
            )))),
        }
    }

    /// Fulfils a paid order from the parcels its forward already knows,
    /// when every line was bought on AliExpress and every one shipped:
    /// whether it did. For an order kept open without its hold, whose
    /// forward may have closed with every parcel known and nothing to
    /// fulfil, once the merchant says the money came in outside timada.
    /// An order not paid, left, or cancelled, or a forward with parcels
    /// still to come (the next read fulfils it), changes nothing.
    pub async fn fulfil_settled_order<E: evento::Executor + Clone>(
        &self,
        store: &E,
        tenant_id: &str,
        order_id: &str,
    ) -> anyhow::Result<bool> {
        let orders = timada_orders::Command::new(store.clone(), tenant_id);
        // Paid and not left: anything else has nothing to fulfil here.
        let Some(order) = orders
            .load_order(order_id)
            .await?
            .filter(|order| order.status == OrderStatus::Paid)
        else {
            return Ok(false);
        };
        let Some(numbers) = shipped_whole(store, tenant_id, &order, None).await? else {
            return Ok(false);
        };
        let tracking = fit_tracking(&numbers);
        // No carrier page: Cainiao's would tell the shopper where the goods
        // come from. The order's own shipment shows the parcel's steps.
        match orders
            .fulfil_order(ALIEXPRESS_ACTOR, order_id, Some(tracking), None)
            .await
        {
            Ok(()) => {
                tracing::info!(tenant = %tenant_id, order = %order_id, "order settled outside timada fulfilled from AliExpress");
                Ok(true)
            }
            Err(
                OrderError::OrderCancelled
                | OrderError::OrderNotFound
                | OrderError::PaymentNotCaptured
                | OrderError::CancellationPending
                // Goods told missing a moment ago: the merchant's to settle.
                | OrderError::ReplacementPending
                | OrderError::GoodsMissing,
            ) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Reads a placed order's AliExpress orders again; once each has a
    /// parcel number and every line of the shop's order was bought there,
    /// fulfils the shop's order with them. Once AliExpress closed every one
    /// of them shipping nothing (`closed` names the one its push said it
    /// closed), the shop's order is to be cancelled: the payments sweep
    /// gives the hold back, or the money. An order settled otherwise
    /// (fulfilled by hand, cancelled), watched long enough, or kept open
    /// without its hold once every parcel is known is no longer read; the
    /// merchant saying the money came in outside timada fulfils that last
    /// one from the parcels known ([`fulfil_settled_order`](Self::fulfil_settled_order)).
    ///
    /// Written in three steps, as the shop's order is another stream: what
    /// was read, the shop's order, then `Done`. A node stopping in between
    /// leaves the next read what it needs, whether AliExpress answers or
    /// not: the reads to fulfil from, or an order fulfilled from here whose
    /// forward only has to be closed.
    /// Asks AliExpress where the parcels of a closed forward are and records
    /// what changed on the shop's order ([`timada_orders::aggregator::Shipment`]);
    /// how many parcels had news, and whether there is anything left to
    /// follow. Once as the order is fulfilled ([`Self::check_forward`]), then
    /// from the sweep, less and less often while the parcels stay still,
    /// until every one is at the door. Nothing to follow for a forward
    /// closed without fulfilling the order, or an order no longer fulfilled.
    ///
    /// Each AliExpress order is asked about in English, which a parcel's
    /// status is read from; one with news is asked about again in the
    /// language the shopper ordered in, when AliExpress speaks it, for the
    /// wording they read. An order AliExpress will not tell of is logged and
    /// passed over: the others are still followed, and so is it next time.
    pub async fn follow_parcels<E: evento::Executor + Clone>(
        &self,
        store: &E,
        tenant: &TenantState,
        company: &CompanyState,
        forward_id: &str,
    ) -> anyhow::Result<Followed> {
        let nothing = Followed {
            changed: 0,
            over: true,
        };
        let forwards = timada_aliexpress::Command::new(store.clone(), &tenant.id);
        let Some(forward) = forwards.load_forward_by_id(forward_id).await? else {
            return Ok(nothing);
        };
        if forward.status != ForwardStatus::Done {
            return Ok(Followed::default());
        }
        if forward.fulfilled_tracking.is_none() {
            return Ok(nothing);
        }
        let Some(client) = self.client_of(store, company)? else {
            return Ok(Followed::default());
        };
        let orders = timada_orders::Command::new(store.clone(), &tenant.id);
        let Some(order) = orders.load_order(&forward.order_id).await? else {
            return Ok(nothing);
        };
        if order.status != OrderStatus::Fulfilled {
            return Ok(nothing);
        }
        let known = orders
            .load_shipment(&order.id)
            .await?
            .map(|shipment| shipment.parcels)
            .unwrap_or_default();
        let told_already = |parcel: &ParcelNews| {
            known
                .iter()
                .any(|held| held.number == parcel.number && parcel.tells_the_same(held))
        };
        // The language the shopper reads the order's page in (`fr`) and how
        // AliExpress names it.
        let shop = timada_pages::Command::new(store.clone(), &tenant.id)
            .languages()
            .await?;
        let language = read_in(order.language.as_deref(), shop.as_ref())
            .and_then(|language| Some((tracking_language(&language)?, language)));
        let mut followed = Followed {
            changed: 0,
            over: true,
        };
        for ae_order in &forward.ae_orders {
            if ae_order.tracking.is_empty() {
                continue;
            }
            let mut parcels = match client.order_parcels(&ae_order.id, TRACKING_ENGLISH).await {
                Ok(parcels) => parcels,
                Err(err) => {
                    if nothing_told_yet(&err) {
                        tracing::debug!(tenant = %tenant.id, order = %order.id, ae_order = %ae_order.id, "AliExpress has no news of the parcels yet");
                    } else {
                        tracing::warn!(tenant = %tenant.id, order = %order.id, ae_order = %ae_order.id, error = %err, "AliExpress did not tell where the parcels are");
                    }
                    followed.over = false;
                    continue;
                }
            };
            // A parcel it shipped and says nothing of is still on its way.
            followed.over &= parcels.len() >= ae_order.tracking.len();
            if let Some((asked, language)) = &language
                && parcels.iter().any(|parcel| !told_already(parcel))
            {
                match client.order_parcels(&ae_order.id, asked).await {
                    Ok(local) => {
                        for parcel in &mut parcels {
                            if let Some(local) =
                                local.iter().find(|local| local.number == parcel.number)
                            {
                                parcel.worded(language, local);
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(tenant = %tenant.id, order = %order.id, ae_order = %ae_order.id, language = %asked, error = %err, "AliExpress did not tell of the parcels in the shopper's language");
                    }
                }
            }
            for parcel in parcels {
                followed.over &= ParcelStatus::of(&parcel.steps) == ParcelStatus::Delivered;
                // Nothing new, and no wording to add to what is held: what
                // is held may be worded in the shopper's language.
                if parcel.language.is_empty() && told_already(&parcel) {
                    continue;
                }
                if orders
                    .record_parcel_tracking(ALIEXPRESS_ACTOR, &order.id, parcel)
                    .await?
                {
                    followed.changed += 1;
                }
            }
        }
        Ok(followed)
    }

    /// Asks AliExpress now where the parcels of the forward's orders are,
    /// as [`Self::follow_parcels`] asks (in English, then in the language
    /// the shopper reads the order's page in), and records nothing: what it
    /// answered, as it gave it and as it is read here, for the page a
    /// merchant checks the following of a real order on. An AliExpress
    /// order with no parcel yet is not asked about.
    pub async fn ask_parcels<E: evento::Executor + Clone>(
        &self,
        store: &E,
        tenant: &TenantState,
        company: &CompanyState,
        forward_id: &str,
    ) -> anyhow::Result<ParcelsAsked> {
        let mut asked = ParcelsAsked::default();
        let forwards = timada_aliexpress::Command::new(store.clone(), &tenant.id);
        let Some(forward) = forwards.load_forward_by_id(forward_id).await? else {
            return Ok(asked);
        };
        let Some(client) = self.client_of(store, company)? else {
            return Ok(asked);
        };
        asked.connected = true;
        let orders = timada_orders::Command::new(store.clone(), &tenant.id);
        let order = orders.load_order(&forward.order_id).await?;
        let shop = timada_pages::Command::new(store.clone(), &tenant.id)
            .languages()
            .await?;
        asked.language = read_in(
            order.as_ref().and_then(|order| order.language.as_deref()),
            shop.as_ref(),
        );
        let local = asked
            .language
            .as_deref()
            .and_then(tracking_language)
            .filter(|language| *language != TRACKING_ENGLISH);
        for ae_order in &forward.ae_orders {
            if ae_order.tracking.is_empty() {
                continue;
            }
            for language in [Some(TRACKING_ENGLISH), local].into_iter().flatten() {
                let answer = client.order_parcels_answer(&ae_order.id, language).await;
                let (said, read) = match answer {
                    Ok(body) => (
                        Some(serde_json::to_string_pretty(&body).unwrap_or_default()),
                        timada_aliexpress::parcels_from_response(&body),
                    ),
                    Err(err) => (None, Err(err)),
                };
                asked.answers.push(ParcelsAnswer {
                    ae_order_id: ae_order.id.clone(),
                    asked_in: language.to_owned(),
                    said,
                    read: read.map_err(|err| (err.code, err.message)),
                });
            }
        }
        Ok(asked)
    }

    pub async fn check_forward<E: evento::Executor + Clone>(
        &self,
        store: &E,
        tenant: &TenantState,
        company: &CompanyState,
        forward_id: &str,
        closed: Option<&str>,
        now: u64,
    ) -> anyhow::Result<CheckResult> {
        let forwards = timada_aliexpress::Command::new(store.clone(), &tenant.id);
        let Some((forward, version)) = forwards.load_forward_versioned(forward_id).await? else {
            return Ok(CheckResult::Skipped);
        };
        if forward.status != ForwardStatus::Placed {
            return Ok(CheckResult::Skipped);
        }
        let Some(client) = self.client_of(store, company)? else {
            return Ok(CheckResult::Skipped);
        };
        let orders = timada_orders::Command::new(store.clone(), &tenant.id);
        let order = orders.load_order(&forward.order_id).await?;
        let settled = order.as_ref().is_none_or(|order| order.is_settled());
        // An order whose money is not taken yet is not fulfilled from here:
        // its parcels wait in the reads until it is.
        let paid = order
            .as_ref()
            .is_some_and(|order| order.status == OrderStatus::Paid);
        let stale = forward
            .placed_at
            .is_some_and(|at| now.saturating_sub(at) > timada_aliexpress::FORWARD_WATCH_SECS);
        // Every parcel known of an order whose hold went back with nothing
        // taken (kept open for the merchant): it can neither be fulfilled
        // from here nor closed by AliExpress any more, so nothing a read
        // finds changes anything.
        let unpayable = order
            .as_ref()
            .is_some_and(|order| order.released_at.is_some() && !order.is_paid());
        let shipped_unpayable = forward.complete && forward.all_shipped() && unpayable;
        let done = |fulfilled: bool, tracking: Option<String>| Done {
            tracking,
            fulfilled,
        };
        let finish = |done: Done| async {
            match forwards
                .record_checked(forward_id, version, Vec::new(), Some(done))
                .await
            {
                Ok(_) => Ok(CheckResult::Done),
                Err(AliexpressError::Write(evento::WriteError::InvalidOriginalVersion)) => {
                    Ok(CheckResult::Skipped)
                }
                Err(err) => Err(anyhow::Error::from(err)),
            }
        };
        // Fulfilled by a read that stopped before closing the forward, or by
        // another node's that is about to, or from another forward of the
        // order: closed as that read would have.
        if let Some(order) = order
            .as_ref()
            .filter(|order| order.fulfilled_by.as_deref() == Some(ALIEXPRESS_ACTOR))
        {
            tracing::info!(tenant = %tenant.id, order = %forward.order_id, "order already fulfilled from AliExpress, closing its forward");
            return finish(done(true, order.tracking.clone())).await;
        }
        if settled || stale || shipped_unpayable {
            return finish(done(false, None)).await;
        }
        let mut checked = Vec::new();
        let mut dropped = Vec::new();
        let mut billed = Vec::new();
        let mut after = forward.clone();
        for ae_order in &forward.ae_orders {
            let pushed_closed = closed == Some(ae_order.id.as_str());
            let read = match client.order(&ae_order.id).await {
                Ok(read) => read,
                // The push is signed: what it says stands while the order
                // cannot be read.
                Err(err) if pushed_closed && !ae_order.closed => {
                    tracing::warn!(tenant = %tenant.id, ae_order = %ae_order.id, %err, "AliExpress order not read: closed as its push says");
                    timada_aliexpress::AeOrder {
                        status: ae_order.status.clone(),
                        logistics_status: ae_order.logistics_status.clone(),
                        tracking: ae_order.tracking.clone(),
                        bill: None,
                        items: Vec::new(),
                    }
                }
                Err(err) => {
                    tracing::warn!(tenant = %tenant.id, ae_order = %ae_order.id, %err, "AliExpress order not read");
                    continue;
                }
            };
            // Closed shipping nothing: its push said so, or it finished
            // with no parcel ever known.
            let closed = ae_order.closed
                || pushed_closed
                || (read.status == AE_FINISHED
                    && read.tracking.is_empty()
                    && ae_order.tracking.is_empty());
            // What AliExpress asks for it, when it says and that changed:
            // kept beside what the shop counted the goods to cost.
            if let Some(bill) = read.bill.as_ref().filter(|_| read.bill != ae_order.bill) {
                billed.push(Billed {
                    ae_order_id: ae_order.id.clone(),
                    currency: bill.currency.clone(),
                    total_cents: bill.total_cents,
                    shipping_cents: bill.shipping_cents,
                    tax_cents: bill.tax_cents,
                });
            }
            // What a closed order held is no longer to come: said once it
            // can be told, which may be a later read than the one that found
            // it closed.
            let lost = (closed && ae_order.lost.is_none())
                .then(|| {
                    if let Some(state) = after.ae_orders.iter_mut().find(|o| o.id == ae_order.id) {
                        state.closed = true;
                    }
                    after.held_by(&ae_order.id, &read.items)
                })
                .flatten();
            if let Some(items) = lost {
                if let Some(state) = after.ae_orders.iter_mut().find(|o| o.id == ae_order.id) {
                    state.lost = Some(items.clone());
                }
                dropped.push(Dropped {
                    ae_order_id: ae_order.id.clone(),
                    items,
                });
            }
            if read.status == ae_order.status
                && read.logistics_status == ae_order.logistics_status
                && read.tracking == ae_order.tracking
                && closed == ae_order.closed
            {
                continue;
            }
            if let Some(state) = after.ae_orders.iter_mut().find(|o| o.id == ae_order.id) {
                state.status = read.status.clone();
                state.logistics_status = read.logistics_status.clone();
                state.tracking = read.tracking.clone();
                state.closed = closed;
            }
            checked.push(Checked {
                ae_order_id: ae_order.id.clone(),
                status: read.status,
                logistics_status: read.logistics_status,
                tracking: read.tracking,
                closed,
            });
        }
        // Every order closed: whatever was still to come is lost with
        // them, whichever held it.
        if after.all_closed() {
            for n in 0..after.ae_orders.len() {
                if after.ae_orders[n].lost.is_some() {
                    continue;
                }
                let items = after.coming();
                after.ae_orders[n].lost = Some(items.clone());
                dropped.push(Dropped {
                    ae_order_id: after.ae_orders[n].id.clone(),
                    items,
                });
            }
        }
        let version = match forwards
            .record_read(forward_id, version, checked, dropped, billed, None)
            .await
        {
            Ok(version) => version,
            Err(AliexpressError::Write(evento::WriteError::InvalidOriginalVersion)) => {
                return Ok(CheckResult::Skipped);
            }
            Err(err) => return Err(err.into()),
        };
        // Nothing will ship of an order AliExpress alone was to fill: it is
        // cancelled, its money given back by the payments sweep. A mixed
        // order, or one only partly closed, is the merchant's to settle.
        // An order whose money was taken is not cancelled for what
        // AliExpress closed: the goods it will not send are told to the
        // order, whose page proposes replacements for them (#993). Told at
        // every read, so a node that stopped after recording the closure
        // loses nothing; goods already settled are no longer the order's.
        let replaced = match order.as_ref() {
            Some(order) if order.replaces_paid() && order.may_replace() => {
                tell_lost(store, &tenant.id, order, &after).await?
            }
            _ => false,
        };
        // A forward that bought a replacement alone says nothing of the
        // rest of the order.
        let whole = forward.id == timada_aliexpress::forward_id(&forward.order_id);
        if !replaced && whole && after.complete && after.all_closed() {
            match orders
                .request_cancellation(
                    ALIEXPRESS_ACTOR,
                    &forward.order_id,
                    CLOSED_BY_ALIEXPRESS.to_owned(),
                    true,
                )
                .await
            {
                Ok(_) => {
                    tracing::info!(tenant = %tenant.id, order = %forward.order_id, "AliExpress closed the order: the shop's order is cancelled");
                }
                // Its money is being taken, or it left: read again later.
                Err(OrderError::CapturePending | OrderError::NotCancellable) => {}
                Err(err) => return Err(err.into()),
            }
            return Ok(CheckResult::Checked { fulfilled: false });
        }
        let numbers = match order.as_ref().filter(|_| paid) {
            Some(order) => shipped_whole(store, &tenant.id, order, Some(&after)).await?,
            None => None,
        };
        let Some(numbers) = numbers else {
            return Ok(CheckResult::Checked { fulfilled: false });
        };
        let tracking = fit_tracking(&numbers);
        // No carrier page, as above.
        let finished = match orders
            .fulfil_order(
                ALIEXPRESS_ACTOR,
                &forward.order_id,
                Some(tracking.clone()),
                None,
            )
            .await
        {
            Ok(()) => done(true, Some(tracking)),
            Err(OrderError::OrderCancelled | OrderError::OrderNotFound) => done(false, None),
            // Not taken, being cancelled, or goods told missing a moment
            // ago, after all: read again later.
            Err(
                OrderError::PaymentNotCaptured
                | OrderError::CancellationPending
                | OrderError::ReplacementPending
                | OrderError::GoodsMissing,
            ) => {
                return Ok(CheckResult::Checked { fulfilled: false });
            }
            Err(err) => return Err(err.into()),
        };
        let fulfilled = finished.fulfilled;
        match forwards
            .record_checked(forward_id, version, Vec::new(), Some(finished))
            .await
        {
            Ok(_) => {
                if fulfilled {
                    tracing::info!(tenant = %tenant.id, order = %forward.order_id, "order fulfilled from AliExpress");
                    // The parcels' first steps, so the order's page has them
                    // when the shipping mail lands; the sweep follows on. Not
                    // getting them now is no failure of the fulfilment.
                    if let Err(err) = self
                        .follow_parcels(store, tenant, company, forward_id)
                        .await
                    {
                        tracing::warn!(tenant = %tenant.id, order = %forward.order_id, error = %err, "AliExpress parcels not followed at fulfilment");
                    }
                }
                Ok(CheckResult::Checked { fulfilled })
            }
            Err(AliexpressError::Write(evento::WriteError::InvalidOriginalVersion)) => {
                Ok(CheckResult::Skipped)
            }
            Err(err) => Err(err.into()),
        }
    }
}

/// Why goods are missing from an order AliExpress closed after taking it.
pub const CLOSED_AFTER_TAKING: &str =
    "AliExpress closed its order for these goods without shipping them.";

/// Tells the paid order `order` which of its goods the orders AliExpress
/// closed in `forward` held (`Order::LineUnfilled`), so its page proposes
/// replacements. Whether closures are the order's replacements' business
/// rather than a cancellation's: goods were told missing now or before, or
/// the shopper answered for some since the order was placed. `false` when nothing closed, or
/// when none of what closed can be told from the order's lines (cancelled
/// whole as before, when all of it closed).
async fn tell_lost<E: evento::Executor + Clone>(
    store: &E,
    tenant_id: &str,
    order: &OrderState,
    forward: &ForwardState,
) -> anyhow::Result<bool> {
    let lost: Vec<&ForwardItem> = forward
        .ae_orders
        .iter()
        .filter_map(|ae_order| ae_order.lost.as_ref())
        .flatten()
        .collect();
    if lost.is_empty() {
        return Ok(false);
    }
    let links = order_links(store, tenant_id, &order.lines).await?;
    let plan = forward_items(&order.lines, &links);
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    // An answer given before the order was placed settled goods AliExpress
    // never had an order for: it says nothing of what was closed since.
    let mut told = !order.unfilled.is_empty()
        || order
            .replacements
            .iter()
            .any(|answer| order.answered_since_ordered(answer));
    for item in plan.items.iter().filter(|item| {
        lost.iter()
            .any(|gone| gone.ae_product_id == item.ae_product_id && gone.sku_id == item.sku_id)
    }) {
        // What the shopper took in place of goods once the order was
        // placed is being bought by a forward of its own: not this one's
        // to call missing. What they took before, the order's own forward
        // bought with the rest, and lost like the rest.
        let taken = order.replacements.iter().any(|answer| {
            order.answered_since_ordered(answer)
                && answer
                    .accepted
                    .as_ref()
                    .is_some_and(|choice| choice.is(&item.product_id, item.variant_id.as_deref()))
        });
        if taken && forward.id == timada_aliexpress::forward_id(&order.id) {
            continue;
        }
        order_write(&order.id, || {
            orders.record_unfilled_line(
                ALIEXPRESS_ACTOR,
                &order.id,
                &item.product_id,
                item.variant_id.as_deref(),
                ALIEXPRESS_SUPPLIER,
                CLOSED_AFTER_TAKING,
            )
        })
        .await?;
        told = true;
    }
    Ok(told)
}

/// Asks for what the shopper of the paid order `order` took in place of
/// goods AliExpress closed its order for to be bought there, each by a
/// forward of its own, once the order itself was placed: how many were
/// asked for. One already asked for, placed or being placed is left as it
/// is. One that failed is asked for again when a member asks (`actor`),
/// who looked at why; never on the dashboard's own account
/// ([`ALIEXPRESS_ACTOR`], the next answer on the order): an attempt that
/// bought nothing is the sweep's to place again in its time, and one
/// AliExpress may have taken, or refused, is the merchant's to decide
/// (#1124). A replacement the shop does not buy on AliExpress has nothing
/// to place.
///
/// Only what was taken after the order was placed
/// ([`answered_since_ordered`](OrderState::answered_since_ordered)): a
/// replacement taken before, whether the money was taken by then or not,
/// was bought by the order's own forward with the rest, and is never asked
/// for again.
pub async fn request_replacements<E: evento::Executor + Clone>(
    store: &E,
    tenant_id: &str,
    order: &OrderState,
    actor: &str,
) -> anyhow::Result<usize> {
    let forwards = timada_aliexpress::Command::new(store.clone(), tenant_id);
    let placed = forwards
        .load_forward(&order.id)
        .await?
        .is_some_and(|own| matches!(own.status, ForwardStatus::Placed | ForwardStatus::Done));
    // While the shopper still chooses for other goods, nothing is placed
    // (`may_order_from_supplier`): asked for once they answered.
    if !placed || order.status != OrderStatus::Paid || !order.replacement_offers.is_empty() {
        return Ok(0);
    }
    let mut asked = 0;
    for answer in order
        .replacements
        .iter()
        .filter(|answer| order.answered_since_ordered(answer))
    {
        let id = replacement_forward_id(&order.id, answer.version);
        let Some(lines) = replacement_lines(order, &id) else {
            continue;
        };
        let links = order_links(store, tenant_id, &lines).await?;
        if forward_items(&lines, &links).items.is_empty() {
            continue;
        }
        let again = match forwards.load_forward_by_id(&id).await? {
            None => true,
            Some(forward) => forward.status == ForwardStatus::Failed && actor != ALIEXPRESS_ACTOR,
        };
        if !again {
            continue;
        }
        match forwards
            .request_replacement_forward(actor, &order.id, answer.version, false)
            .await
        {
            Ok(_) => asked += 1,
            Err(AliexpressError::AlreadyForwarded | AliexpressError::Forwarding) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(asked)
}

/// The lines the forward `forward_id` of `order` buys, when it is one for a
/// replacement the shopper took once the order was placed: as many of what
/// they took as it replaces, while the order still holds it.
fn replacement_lines(order: &OrderState, forward_id: &str) -> Option<Vec<OrderLine>> {
    let answer = order
        .replacements
        .iter()
        .find(|answer| replacement_forward_id(&order.id, answer.version) == forward_id)?;
    // Taken before the order was placed: the order's own forward buys it.
    if !order.answered_since_ordered(answer) {
        return None;
    }
    let choice = answer.accepted.as_ref()?;
    let held = order
        .lines
        .iter()
        .any(|line| choice.is(&line.product_id, line.variant_id.as_deref()));
    held.then(|| {
        vec![OrderLine {
            product_id: choice.product_id.clone(),
            variant_id: choice.variant_id.clone(),
            name: choice.name.clone(),
            variant_label: choice.variant_label.clone(),
            sku: choice.sku.clone(),
            unit_amount_cents: choice.unit_amount_cents,
            quantity: answer.quantity,
            ..Default::default()
        }]
    })
}

/// The parcel numbers a paid order is fulfilled with, once AliExpress
/// shipped all of it: every forward of the order (its own, and one per
/// replacement taken once it was placed) is placed, each of its orders has
/// a parcel number or was closed, and what is still to come of them covers
/// every line of the order. `None` while anything is awaited, and for an
/// order AliExpress does not send whole (a line of the shop's own, goods
/// still missing or waiting for the shopper's answer, a closed order nobody
/// could tell the goods of): the merchant fulfils that one. `read` is a
/// forward of the order just read, newer than its stream may say.
async fn shipped_whole<E: evento::Executor + Clone>(
    store: &E,
    tenant_id: &str,
    order: &OrderState,
    read: Option<&ForwardState>,
) -> anyhow::Result<Option<Vec<String>>> {
    let forwards = timada_aliexpress::Command::new(store.clone(), tenant_id);
    let mut ids = vec![forward_id(&order.id)];
    ids.extend(
        order
            .replacements
            .iter()
            .filter(|answer| answer.accepted.is_some())
            .map(|answer| replacement_forward_id(&order.id, answer.version)),
    );
    let mut all = Vec::new();
    for (n, id) in ids.iter().enumerate() {
        let forward = match read.filter(|read| &read.id == id) {
            Some(read) => Some(read.clone()),
            None => forwards.load_forward_by_id(id).await?,
        };
        match forward {
            Some(forward) => all.push(forward),
            // The order's own forward is the one that must be there; a
            // replacement taken before the order was placed has none.
            None if n == 0 => return Ok(None),
            None => {}
        }
    }
    let shipped = all.iter().all(|forward| {
        matches!(forward.status, ForwardStatus::Placed | ForwardStatus::Done)
            && forward.open_orders_shipped()
    });
    if !shipped || !order.unfilled.is_empty() || !order.replacement_offers.is_empty() {
        return Ok(None);
    }
    let untouched = all.len() == 1 && all[0].ae_orders.iter().all(|ae_order| !ae_order.closed);
    if untouched {
        // Nothing closed, nothing replaced: as it was placed.
        if !all[0].complete || !all[0].all_shipped() {
            return Ok(None);
        }
    } else {
        // Orders were closed, or goods replaced: what is still to come,
        // over every forward, must be every line of the order as it now
        // stands.
        if !all.iter().all(ForwardState::closures_known) {
            return Ok(None);
        }
        let links = order_links(store, tenant_id, &order.lines).await?;
        let plan = forward_items(&order.lines, &links);
        let coming: Vec<ForwardItem> = all.iter().flat_map(ForwardState::coming).collect();
        let covered = plan.items.iter().all(|wanted| {
            let sent: u32 = coming
                .iter()
                .filter(|item| {
                    item.ae_product_id == wanted.ae_product_id && item.sku_id == wanted.sku_id
                })
                .map(|item| item.quantity)
                .sum();
            sent >= wanted.quantity
        });
        if !plan.complete || !covered {
            return Ok(None);
        }
    }
    let mut numbers: Vec<String> = Vec::new();
    for number in all.iter().flat_map(ForwardState::tracking) {
        if !numbers.contains(&number) {
            numbers.push(number);
        }
    }
    Ok((!numbers.is_empty()).then_some(numbers))
}

/// Checks that AliExpress can fill each of `items` for a delivery to
/// `country` now (still sold, that combination too, enough of it left, a
/// delivery that can be followed), and reads what ordering them takes: what
/// to ask for, and what is bought. The refusal names the shop's product
/// AliExpress cannot fill, when that is why.
async fn fill(
    client: &timada_aliexpress::Client,
    market: &timada_aliexpress::Market,
    country: &str,
    province: Option<&str>,
    plan: &[timada_aliexpress::PlannedItem],
    reference: &str,
) -> Result<(Vec<PlaceItem>, Vec<ForwardItem>), Refusal> {
    let mut products = BTreeMap::new();
    let mut items = Vec::new();
    let mut bought = Vec::new();
    for item in plan {
        if !products.contains_key(&item.ae_product_id) {
            let product = client
                .product(&item.ae_product_id, market)
                .await
                .map_err(|err| {
                    if err.gone {
                        Refusal::unfilled(
                            item,
                            format!("AliExpress no longer sells product {}.", item.ae_product_id),
                        )
                    } else {
                        err.into()
                    }
                })?;
            products.insert(item.ae_product_id.clone(), product);
        }
        let product = &products[&item.ae_product_id];
        if !product.on_sale() {
            return Err(Refusal::unfilled(
                item,
                format!("AliExpress no longer sells “{}”.", product.subject),
            ));
        }
        let Some(sku) = product.sku(&item.sku_id) else {
            return Err(Refusal::unfilled(
                item,
                format!(
                    "AliExpress no longer sells this combination of “{}”.",
                    product.subject
                ),
            ));
        };
        let attr = match &sku.attr {
            Some(attr) => attr.clone(),
            None if product.skus.len() == 1 => String::new(),
            None => {
                return Err(Refusal::refused(format!(
                    "AliExpress did not say how to order this combination of “{}”.",
                    product.subject
                )));
            }
        };
        if sku.available < item.quantity {
            return Err(Refusal::unfilled(
                item,
                format!(
                    "AliExpress has {} of this combination of “{}” left, the order needs {}.",
                    sku.available, product.subject, item.quantity
                ),
            ));
        }
        let options = client
            .freight(
                &item.ae_product_id,
                &item.sku_id,
                item.quantity,
                country,
                province,
                market,
            )
            .await?;
        let Some(service) = choose_service(&options) else {
            return Err(Refusal::unfilled(
                item,
                if options.is_empty() {
                    format!(
                        "AliExpress offers no delivery to {country} for “{}”.",
                        product.subject
                    )
                } else {
                    format!(
                        "No delivery of “{}” to {country} on AliExpress can be followed; offered: {}.",
                        product.subject,
                        describe_options(&options, &market.currency)
                    )
                },
            ));
        };
        tracing::info!(
            order = %reference,
            ae_product_id = %item.ae_product_id,
            service = %service.service_name,
            fee_cents = service.cents,
            "AliExpress delivery chosen"
        );
        items.push(PlaceItem {
            product_id: item.ae_product_id.clone(),
            sku_attr: attr,
            product_count: item.quantity,
            logistics_service_name: service.service_name.clone(),
            order_memo: reference.to_owned(),
        });
        bought.push(ForwardItem {
            ae_product_id: item.ae_product_id.clone(),
            sku_id: item.sku_id.clone(),
            quantity: item.quantity,
            service_name: service.service_name.clone(),
        });
    }
    Ok((items, bought))
}

/// The status AliExpress gives an order it is done with: delivered, or
/// closed.
const AE_FINISHED: &str = "FINISH";

/// Why a shop's order is cancelled when AliExpress closed every order of it.
pub const CLOSED_BY_ALIEXPRESS: &str = "AliExpress closed the order without shipping it.";

/// Why an order is not placed on AliExpress, for the merchant; the error
/// back when it is no refusal of the order (the store failing).
fn not_placeable(err: OrderError) -> Result<Refusal, OrderError> {
    Ok(Refusal::refused(
        match err {
            OrderError::OrderCancelled => "The order is cancelled.",
            OrderError::OrderFulfilled => "The order is already fulfilled.",
            OrderError::CancellationPending => "The order is being cancelled.",
            OrderError::HoldExpiring => {
                "The hold on the shopper's payment ends too soon to buy the goods: take the payment first, then place it again."
            }
            OrderError::OrderNotFound => "The order does not exist.",
            OrderError::BoughtByHand => {
                "A member said the goods were bought on AliExpress by hand: placed from here too, they would be bought twice. Take that back on the order's page to place it from here."
            }
            OrderError::ReplacementPending => {
                "The shopper is choosing a replacement for goods AliExpress no longer has: it is placed once they answered, or once the offer is taken back."
            }
            err => return Err(err),
        }
        .to_owned(),
    ))
}

/// Writes to the shop's order with `write`, trying again while the store
/// does not take it, as a placement's record is; the last error once every
/// try failed. A refusal of the order itself is not tried again.
async fn order_write<F, Fut>(order_id: &str, mut write: F) -> Result<(), OrderError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), OrderError>>,
{
    let mut pause = RECORD_RETRY_PAUSE;
    let mut attempt = 1;
    loop {
        match write().await {
            Ok(()) => return Ok(()),
            Err(err @ (OrderError::Write(_) | OrderError::Other(_)))
                if attempt < RECORD_ATTEMPTS =>
            {
                tracing::warn!(order = %order_id, attempt, error = %err, "the order is not told how placing it went yet: trying again");
                tokio::time::sleep(pause).await;
                pause *= 2;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// What placing asks AliExpress for, once all it needs was read.
struct Prepared {
    client: Client,
    /// The company whose account places it.
    company_id: String,
    request: PlaceOrder,
    bought: Vec<ForwardItem>,
    /// Every line of the shop's order is bought there.
    complete: bool,
}

/// Whether the forward holds every one of `ae_order_ids`, placed or beside
/// what was; `false` when it cannot be read.
async fn forward_holds<E: evento::Executor>(
    forwards: &timada_aliexpress::Command<E>,
    forward_id: &str,
    ae_order_ids: &[String],
) -> bool {
    let Ok(Some(forward)) = forwards.load_forward_by_id(forward_id).await else {
        return false;
    };
    ae_order_ids.iter().all(|id| {
        forward.ae_orders.iter().any(|order| &order.id == id) || forward.also_placed.contains(id)
    })
}

/// Records the orders AliExpress took, trying again while the store does not
/// take the write (each try reads the forward again); the last error once
/// every try failed. A refusal of the forward itself is not tried again.
async fn record_placement<E: evento::Executor>(
    forwards: &timada_aliexpress::Command<E>,
    forward_id: &str,
    placement: Placement,
) -> Result<PlacedRecord, AliexpressError> {
    let mut pause = RECORD_RETRY_PAUSE;
    let mut attempt = 1;
    loop {
        match forwards
            .record_placed(ALIEXPRESS_ACTOR, forward_id, placement.clone())
            .await
        {
            Ok(record) => return Ok(record),
            Err(err @ (AliexpressError::Write(_) | AliexpressError::Other(_)))
                if attempt < RECORD_ATTEMPTS =>
            {
                tracing::warn!(forward = %forward_id, attempt, error = %err, "orders AliExpress took not recorded yet: trying again");
                tokio::time::sleep(pause).await;
                pause *= 2;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// The parcel numbers, joined, as many as an order's tracking holds.
fn fit_tracking(numbers: &[String]) -> String {
    let mut tracking = String::new();
    for number in numbers {
        let next = if tracking.is_empty() {
            number.clone()
        } else {
            format!("{tracking}, {number}")
        };
        if next.chars().count() > timada_orders::MAX_TRACKING_LEN {
            break;
        }
        tracking = next;
    }
    tracking
}

pub use timada_aliexpress::order_links;

/// The store, to write with.
#[derive(Clone)]
struct Store(Evento);

pub fn subscription<E: Executor>(
    aliexpress: Arc<Aliexpress>,
    db: Db,
    payments: Arc<Payments>,
    store: Evento,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(aliexpress)
        .data(db)
        .data(payments)
        .data(Store(store))
        .handler(on_order_placed())
        .handler(on_forward_requested())
        .handler(on_settled_outside())
        .handler(on_replacement_accepted())
        .handler(on_replacement_declined())
        // A saga: it follows the node's own work group (the executor's default
        // routing key), so a work group's nodes do its work and the other
        // work groups' nodes leave it to them.
        .retry(5)
}

/// A paid order of a shop that places its orders on AliExpress as they
/// come: asked for, when it has an item from there.
#[evento::subscription]
async fn on_order_placed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<timada_orders::aggregator::Placed>,
) -> anyhow::Result<()> {
    if crate::auth::now().saturating_sub(event.timestamp) > ORDER_WINDOW_SECS {
        return Ok(());
    }
    let aliexpress: Arc<Aliexpress> = context.extract();
    let store: Store = context.extract();
    request_if_wanted(&aliexpress, &store.0, &event.tenant, &event.aggregate_id).await
}

/// Asks for the order to be placed on AliExpress when its shop places its
/// orders as they come and it has an item from there. One whose shopper is
/// still choosing a replacement waits for their answer.
async fn request_if_wanted(
    aliexpress: &Aliexpress,
    store: &Evento,
    tenant_id: &str,
    order_id: &str,
) -> anyhow::Result<()> {
    let Some(merchant) = aliexpress.active_tenant(store, tenant_id).await? else {
        return Ok(());
    };
    let wanted = merchant
        .aliexpress
        .as_ref()
        .is_some_and(|settings| settings.auto_forward)
        && aliexpress.connected(store, &merchant).await?;
    if !wanted {
        return Ok(());
    }
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let Some(order) = orders.load_order(order_id).await? else {
        return Ok(());
    };
    if !order.replacement_offers.is_empty() {
        return Ok(());
    }
    // A member bought its goods on AliExpress by hand: asked for from
    // here too, they would be bought twice (#1249).
    if order.bought_by_hand.is_some() {
        return Ok(());
    }
    // Placed already, its money taken: only what the shopper took in
    // place of goods AliExpress closed its order for is bought, each by a
    // forward of its own, once nothing else of it is missing.
    if order.replaces_paid()
        && request_replacements(store, tenant_id, &order, ALIEXPRESS_ACTOR).await? > 0
    {
        return Ok(());
    }
    let links = order_links(store, tenant_id, &order.lines).await?;
    if forward_items(&order.lines, &links).items.is_empty() {
        return Ok(());
    }
    match timada_aliexpress::Command::new(store.clone(), tenant_id)
        .request_forward(ALIEXPRESS_ACTOR, &order.id, false)
        .await
    {
        Ok(_) | Err(AliexpressError::AlreadyForwarded | AliexpressError::Forwarding) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// The shopper took another product in place of goods AliExpress no longer
/// has: the order is placed there again, as it now stands, when the shop
/// places its orders as they come. Otherwise the merchant places it.
#[evento::subscription]
async fn on_replacement_accepted<E: Executor>(
    context: &Context<'_, E>,
    event: Event<timada_orders::aggregator::ReplacementAccepted>,
) -> anyhow::Result<()> {
    if crate::auth::now().saturating_sub(event.timestamp) > ORDER_WINDOW_SECS {
        return Ok(());
    }
    let aliexpress: Arc<Aliexpress> = context.extract();
    let store: Store = context.extract();
    request_if_wanted(&aliexpress, &store.0, &event.tenant, &event.aggregate_id).await
}

/// The shopper took their money back for goods AliExpress no longer has:
/// what the order still holds from there is placed, as above. An order
/// being cancelled whole refuses it, and nothing is bought.
#[evento::subscription]
async fn on_replacement_declined<E: Executor>(
    context: &Context<'_, E>,
    event: Event<timada_orders::aggregator::ReplacementDeclined>,
) -> anyhow::Result<()> {
    if crate::auth::now().saturating_sub(event.timestamp) > ORDER_WINDOW_SECS {
        return Ok(());
    }
    let aliexpress: Arc<Aliexpress> = context.extract();
    let store: Store = context.extract();
    let orders = timada_orders::Command::new(store.0.clone(), &event.tenant);
    let cancelling = orders
        .load_order(&event.aggregate_id)
        .await?
        .is_none_or(|order| {
            order.pending_cancellation.is_some() || order.status == OrderStatus::Cancelled
        });
    if cancelling {
        return Ok(());
    }
    request_if_wanted(&aliexpress, &store.0, &event.tenant, &event.aggregate_id).await
}

/// An order kept open whose money the merchant collected outside timada is
/// paid: fulfilled from the parcels AliExpress already shipped, when every
/// one is known. Otherwise the next read fulfils it, as any paid order.
#[evento::subscription]
async fn on_settled_outside<E: Executor>(
    context: &Context<'_, E>,
    event: Event<timada_orders::aggregator::SettledOutside>,
) -> anyhow::Result<()> {
    let aliexpress: Arc<Aliexpress> = context.extract();
    let store: Store = context.extract();
    aliexpress
        .fulfil_settled_order(&store.0, &event.tenant, &event.aggregate_id)
        .await?;
    Ok(())
}

#[evento::subscription]
async fn on_forward_requested<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Requested>,
) -> anyhow::Result<()> {
    if crate::auth::now().saturating_sub(event.timestamp) > REQUEST_WINDOW_SECS {
        return Ok(());
    }
    let aliexpress: Arc<Aliexpress> = context.extract();
    let db: Db = context.extract();
    let payments: Arc<Payments> = context.extract();
    let store: Store = context.extract();
    aliexpress
        .forward_order(&store.0, &db, &payments, &event.tenant, &event.aggregate_id)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use evento::cursor::{Args, ReadResult, Value};
    use evento::{EventFilter, RoutingKey, SubscriberStatus, TenantFilter, WriteError};
    use timada_aliexpress::{ALIEXPRESS_SUPPLIER, ForwardState, Placement};
    use timada_orders::{OrderState, Payment, ShippingAddress};
    use timada_tenancy::AliexpressAuthorization;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use ulid::Ulid;

    use super::*;
    use crate::config::AliexpressConfig;
    use crate::seal::Sealer;

    const TENANT: &str = "tenant-1";
    const ORDER: &str = "order-1";

    #[test]
    fn a_parcel_is_worded_in_the_language_the_order_page_is_read_in() {
        let shop = timada_pages::ShopLanguages {
            main: "fr".to_owned(),
            others: vec!["de".to_owned()],
            countries: vec!["nl-be".to_owned()],
        };
        assert_eq!(read_in(Some(" DE "), Some(&shop)).as_deref(), Some("de"));
        // A language the shop words for a country only is read all the same.
        assert_eq!(read_in(Some("nl"), Some(&shop)).as_deref(), Some("nl"));
        // A browser in a language the shop is not read in, or in none.
        assert_eq!(read_in(Some("en"), Some(&shop)).as_deref(), Some("fr"));
        assert_eq!(read_in(None, Some(&shop)).as_deref(), Some("fr"));
        // A shop that never said: the shopper's own, when known.
        assert_eq!(read_in(Some("it"), None).as_deref(), Some("it"));
        assert_eq!(read_in(None, None), None);
    }

    #[test]
    fn tracking_keeps_what_fits() {
        assert_eq!(fit_tracking(&["A1".into(), "B2".into()]), "A1, B2");
        let long = "X".repeat(150);
        assert_eq!(fit_tracking(&[long.clone(), long.clone()]), long);
    }

    /// The store of a node that stops the moment it would write `event`: what
    /// it wrote before is there, that write and anything after it is not.
    #[derive(Clone)]
    struct StopsAt {
        store: evento::Turso,
        event: &'static str,
    }

    #[async_trait::async_trait]
    impl Executor for StopsAt {
        async fn write(&self, events: Vec<evento::Event>) -> Result<(), WriteError> {
            if events.iter().any(|event| event.name == self.event) {
                return Err(WriteError::Unknown(anyhow::anyhow!(
                    "stopped at {}",
                    self.event
                )));
            }
            self.store.write(events).await
        }

        async fn read(
            &self,
            aggregators: Option<Arc<[EventFilter]>>,
            routing_key: Option<RoutingKey>,
            tenant: TenantFilter,
            args: Args,
            to_micros: Option<u64>,
        ) -> anyhow::Result<ReadResult<evento::Event>> {
            self.store
                .read(aggregators, routing_key, tenant, args, to_micros)
                .await
        }

        async fn latest_timestamp(
            &self,
            aggregators: Option<Arc<[EventFilter]>>,
            routing_key: Option<RoutingKey>,
            tenant: TenantFilter,
        ) -> anyhow::Result<u64> {
            self.store
                .latest_timestamp(aggregators, routing_key, tenant)
                .await
        }

        async fn get_subscriber_cursor(&self, key: String) -> anyhow::Result<Option<Value>> {
            self.store.get_subscriber_cursor(key).await
        }

        async fn is_subscriber_running(
            &self,
            key: String,
            worker_id: Ulid,
        ) -> anyhow::Result<bool> {
            self.store.is_subscriber_running(key, worker_id).await
        }

        async fn subscriber_status(
            &self,
            key: String,
            worker_id: Ulid,
        ) -> anyhow::Result<SubscriberStatus> {
            self.store.subscriber_status(key, worker_id).await
        }

        async fn latest_version(
            &self,
            tenant: String,
            aggregate_type: String,
            aggregate_id: String,
        ) -> anyhow::Result<u16> {
            self.store
                .latest_version(tenant, aggregate_type, aggregate_id)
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

        async fn upsert_subscriber(&self, key: String, worker_id: Ulid) -> anyhow::Result<()> {
            self.store.upsert_subscriber(key, worker_id).await
        }

        async fn acknowledge(
            &self,
            key: String,
            worker_id: Ulid,
            cursor: Value,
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
        ) -> anyhow::Result<Option<(Vec<u8>, Value)>> {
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
            cursor: Value,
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

    /// A stand-in for AliExpress: answers `aliexpress.trade.ds.order.get`.
    #[derive(Default)]
    struct StandIn {
        /// The parcel number of each order that shipped.
        shipped: Mutex<HashMap<String, String>>,
        /// The orders AliExpress closed without shipping them.
        closed: Mutex<Vec<String>>,
        /// What AliExpress lists in an order: the item and its combination.
        held: Mutex<HashMap<String, Vec<(&'static str, &'static str)>>>,
        /// What AliExpress asks for an order, in US dollars: all of it, and
        /// the tax in it.
        billed: Mutex<HashMap<String, (&'static str, &'static str)>>,
        /// Every parcel shipped is at the door.
        delivered: AtomicBool,
        /// Answers 503 when asked where the parcels are in French.
        english_only: AtomicBool,
        /// Answers 503 to everything.
        down: AtomicBool,
        reads: AtomicUsize,
    }

    impl StandIn {
        /// Listens on a port of its own; its address.
        async fn start(self: Arc<Self>) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let answer = self.answer(&request_of(&mut socket).await);
                    socket.write_all(answer.as_bytes()).await.unwrap();
                }
            });
            url
        }

        fn answer(&self, request: &str) -> String {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.down.load(Ordering::SeqCst) {
                return "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned();
            }
            let path = request.split(' ').nth(1).unwrap_or_default();
            let url = reqwest::Url::parse(&format!("http://stand-in{path}")).unwrap();
            let param = |name: &str| {
                url.query_pairs()
                    .find(|(given, _)| given == name)
                    .map(|(_, value)| value.into_owned())
                    .unwrap_or_default()
            };
            if param("method") == "aliexpress.ds.order.tracking.get" {
                let french = param("language") == "fr_FR";
                if french && self.english_only.load(Ordering::SeqCst) {
                    return "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned();
                }
                let parcel = self
                    .shipped
                    .lock()
                    .unwrap()
                    .get(&param("ae_order_id"))
                    .cloned();
                let result = match parcel {
                    Some(parcel) => {
                        let node = |at: u64, english: &str, local: &str| {
                            serde_json::json!({
                                "time_stamp": (at * 1000).to_string(),
                                "tracking_name": "",
                                "tracking_detail_desc": if french { local } else { english },
                            })
                        };
                        // The latest first, as AliExpress tells them.
                        let mut steps = vec![
                            node(
                                1_794_211_200,
                                "Departed from origin country",
                                "Départ du pays d'origine",
                            ),
                            node(
                                1_794_132_720,
                                "Shipment accepted by carrier",
                                "Colis pris en charge",
                            ),
                        ];
                        if self.delivered.load(Ordering::SeqCst) {
                            steps
                                .insert(0, node(1_794_648_600, "Package delivered", "Colis livré"));
                        }
                        serde_json::json!({
                            "ret": "true",
                            "data": { "tracking_detail_line_list": [{
                                "mail_no": parcel,
                                "cp_name": "YunExpress",
                                "eta_time_stamps": "1794736000000",
                                "detail_node_list": steps,
                            }] },
                        })
                    }
                    None => serde_json::json!({
                        "ret": "false",
                        "code": "TRACKING DATA NOT FOUND",
                        "msg": "TRACKING DATA NOT FOUND",
                    }),
                };
                let body = serde_json::json!({
                    "aliexpress_ds_order_tracking_get_response": { "result": result },
                })
                .to_string();
                return format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
            let id = url
                .query_pairs()
                .find(|(name, _)| name == "order_id")
                .map(|(_, id)| id.into_owned())
                .unwrap_or_default();
            let closed = self.closed.lock().unwrap().contains(&id);
            let result = match self.shipped.lock().unwrap().get(&id) {
                None if closed => serde_json::json!({
                    "order_status": "FINISH",
                    "logistics_status": "NO_LOGISTICS",
                }),
                Some(parcel) => serde_json::json!({
                    "order_status": "WAIT_BUYER_ACCEPT_GOODS",
                    "logistics_status": "SELLER_SEND_GOODS",
                    "logistics_info_list": {
                        "ae_order_logistics_info": [{
                            "logistics_no": parcel,
                            "logistics_service": "CAINIAO_STANDARD",
                        }],
                    },
                }),
                None => serde_json::json!({
                    "order_status": "WAIT_SELLER_SEND_GOODS",
                    "logistics_status": "NO_LOGISTICS",
                }),
            };
            let mut result = result;
            if let Some(held) = self.held.lock().unwrap().get(&id) {
                let lines: Vec<serde_json::Value> = held
                    .iter()
                    .map(|(product_id, sku_id)| {
                        serde_json::json!({
                            "product_id": product_id,
                            "sku_id": sku_id,
                            "product_count": 1,
                        })
                    })
                    .collect();
                result["child_order_list"] = serde_json::json!({ "aeop_child_order_info": lines });
            }
            if let Some((total, tax)) = self.billed.lock().unwrap().get(&id) {
                result["order_amount"] =
                    serde_json::json!({ "amount": total, "currency_code": "USD" });
                result["child_order_list"] = serde_json::json!({ "aeop_child_order_info": [{
                    "product_count": 1,
                    "actual_shipping_fee": { "amount": "1.99", "currency_code": "USD" },
                    "actual_tax_fee": { "amount": tax, "currency_code": "USD" },
                }] });
            }
            let body = serde_json::json!({
                "aliexpress_trade_ds_order_get_response": { "rsp_code": "200", "result": result },
            })
            .to_string();
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
        }
    }

    async fn request_of(socket: &mut tokio::net::TcpStream) -> String {
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => request.extend_from_slice(&chunk[..read]),
            }
        }
        String::from_utf8_lossy(&request).into_owned()
    }

    /// A shop connected to AliExpress, on a store of its own.
    struct Shop {
        store: evento::Turso,
        aliexpress: Arc<Aliexpress>,
        stand_in: Arc<StandIn>,
        tenant: TenantState,
        company: CompanyState,
    }

    impl Shop {
        async fn new() -> Self {
            let store = evento::Turso::in_memory_concurrent().await.unwrap();
            let stand_in = Arc::new(StandIn::default());
            let config = AliexpressConfig {
                app_key: Some("key".to_owned()),
                app_secret: Some("secret".to_owned()),
                api_url: Some(stand_in.clone().start().await),
                authorize_url: None,
                sync_check_secs: 1,
                sync_every_secs: 1,
                order_read_every_secs: 86_400,
                parcel_read_every_secs: 1,
                calls_per_day: 86_400,
                read_fresh_secs: 60,
                import_duty_cents: 0,
                import_fee_cents: 0,
                orders_per_hour: 0,
            };
            let aliexpress = Aliexpress::new(
                Some(Sealer::new("aliexpress-test", "secret")),
                &config,
                false,
                Arc::new(crate::media::Quota::new(
                    crate::db::Db::from(store.clone()),
                    None,
                )),
                Arc::new(|_| timada_core::Share::ALONE),
                Arc::new(timada_invoicing::rates::RateTable::default()),
            )
            .unwrap();
            let company = CompanyState {
                id: "company-1".to_owned(),
                aliexpress: Some(AliexpressAuthorization {
                    access_token_sealed: aliexpress.seal("company-1", "token").unwrap(),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let tenant = TenantState {
                id: TENANT.to_owned(),
                ..Default::default()
            };
            Self {
                store,
                aliexpress,
                stand_in,
                tenant,
                company,
            }
        }

        /// A paid order placed on AliExpress as `ae_order_ids`; its forward.
        async fn placed(&self, ae_order_ids: &[&str]) -> String {
            self.placed_with(ae_order_ids, true).await
        }

        /// An order placed on AliExpress as `ae_order_ids`, its money taken
        /// (`paid`) or still held; its forward.
        async fn placed_with(&self, ae_order_ids: &[&str], paid: bool) -> String {
            self.placed_in(ae_order_ids, paid, None).await
        }

        /// [`Self::placed_with`], by a shopper who checked out in `language`.
        async fn placed_in(
            &self,
            ae_order_ids: &[&str],
            paid: bool,
            language: Option<&str>,
        ) -> String {
            self.placed_buying(ae_order_ids, paid, language, Vec::new())
                .await
        }

        /// [`Self::placed_in`], the forward having bought `items`.
        async fn placed_buying(
            &self,
            ae_order_ids: &[&str],
            paid: bool,
            language: Option<&str>,
            items: Vec<ForwardItem>,
        ) -> String {
            let mut write = evento::append(ORDER);
            write
                .tenant(TENANT)
                .original_version(0)
                .event(&timada_orders::aggregator::Placed {
                    reference: "K7Q4-MZP2".to_owned(),
                    cart_id: "cart-1".to_owned(),
                    email: "ada@example.com".to_owned(),
                    shipping: ShippingAddress::default(),
                    note: None,
                    lines: Vec::new(),
                    currency: "EUR".to_owned(),
                    total_cents: 1000,
                    payment: Payment::default(),
                    supplier: Some(ALIEXPRESS_SUPPLIER.to_owned()),
                    placed_by: "storefront".to_owned(),
                });
            if let Some(language) = language {
                write.event(&timada_orders::aggregator::LanguageSet {
                    language: language.to_owned(),
                    set_by: "storefront".to_owned(),
                });
            }
            if paid {
                write.event(&timada_orders::aggregator::Paid {
                    payment_id: String::new(),
                    amount_cents: 1000,
                    paid_by: "timada-dashboard".to_owned(),
                });
            }
            // What the forwarder writes before it asks AliExpress.
            write.event(&timada_orders::aggregator::SupplierOrderStarted {
                supplier: ALIEXPRESS_SUPPLIER.to_owned(),
                started_by: ALIEXPRESS_ACTOR.to_owned(),
            });
            write.commit(&self.store).await.unwrap();
            let forwards = timada_aliexpress::Command::new(self.store.clone(), TENANT);
            let id = forwards
                .request_forward(ALIEXPRESS_ACTOR, ORDER, false)
                .await
                .unwrap();
            assert!(forwards.start_forward(ALIEXPRESS_ACTOR, &id).await.unwrap());
            forwards
                .record_placed(
                    ALIEXPRESS_ACTOR,
                    &id,
                    Placement {
                        ae_order_ids: ae_order_ids.iter().map(|id| (*id).to_owned()).collect(),
                        items,
                        pay_requested: true,
                        complete: true,
                    },
                )
                .await
                .unwrap();
            id
        }

        /// AliExpress lists `items` (an item and its combination each) in
        /// the order.
        fn holds(&self, ae_order_id: &str, items: &[(&'static str, &'static str)]) {
            self.stand_in
                .held
                .lock()
                .unwrap()
                .insert(ae_order_id.to_owned(), items.to_vec());
        }

        fn ships(&self, ae_order_id: &str, parcel: &str) {
            self.stand_in
                .shipped
                .lock()
                .unwrap()
                .insert(ae_order_id.to_owned(), parcel.to_owned());
        }

        fn goes_down(&self) {
            self.stand_in.down.store(true, Ordering::SeqCst);
        }

        fn closes(&self, ae_order_id: &str) {
            self.stand_in
                .closed
                .lock()
                .unwrap()
                .push(ae_order_id.to_owned());
        }

        fn reads(&self) -> usize {
            self.stand_in.reads.load(Ordering::SeqCst)
        }

        /// One read on a node whose store is `store`.
        async fn check_on<E: Executor + Clone>(
            &self,
            store: &E,
            forward_id: &str,
            now: u64,
        ) -> anyhow::Result<CheckResult> {
            self.aliexpress
                .check_forward(store, &self.tenant, &self.company, forward_id, None, now)
                .await
        }

        /// One read by a node that does not stop.
        async fn check(&self, forward_id: &str) -> CheckResult {
            self.check_on(&self.store, forward_id, crate::auth::now())
                .await
                .unwrap()
        }

        fn stopping_at(&self, event: &'static str) -> StopsAt {
            StopsAt {
                store: self.store.clone(),
                event,
            }
        }

        fn orders(&self) -> timada_orders::Command<evento::Turso> {
            timada_orders::Command::new(self.store.clone(), TENANT)
        }

        async fn order(&self) -> OrderState {
            self.orders().load_order(ORDER).await.unwrap().unwrap()
        }

        async fn forward(&self, forward_id: &str) -> ForwardState {
            timada_aliexpress::Command::new(self.store.clone(), TENANT)
                .load_forward_by_id(forward_id)
                .await
                .unwrap()
                .unwrap()
        }
    }

    /// Once the order is fulfilled, AliExpress is asked where its parcels
    /// are, and the steps land on the order's shipment, once per change.
    #[tokio::test]
    async fn the_parcels_of_a_fulfilled_order_are_followed() {
        let shop = Shop::new().await;
        let id = shop.placed(&["81"]).await;
        let follow = || async {
            shop.aliexpress
                .follow_parcels(&shop.store, &shop.tenant, &shop.company, &id)
                .await
                .unwrap()
        };
        // Not closed yet: nothing to follow, nor over.
        assert_eq!(follow().await, Followed::default());
        assert_eq!(shop.orders().load_shipment(ORDER).await.unwrap(), None);

        shop.ships("81", "LP1");
        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: true }
        );
        // Fulfilled: the first steps were asked for at once.
        let shipment = shop.orders().load_shipment(ORDER).await.unwrap().unwrap();
        assert_eq!(shipment.parcels.len(), 1);
        assert_eq!(shipment.parcels[0].number, "LP1");
        let steps: Vec<(u64, &str)> = shipment.parcels[0]
            .steps
            .iter()
            .map(|step| (step.at, step.description.as_str()))
            .collect();
        // Oldest first, each at its time.
        assert_eq!(
            steps,
            [
                (1_794_132_720, "Shipment accepted by carrier"),
                (1_794_211_200, "Departed from origin country")
            ]
        );
        assert_eq!(shipment.parcels[0].carrier, "YunExpress");
        assert_eq!(shipment.parcels[0].expected_at, Some(1_794_736_000));
        assert_eq!(shipment.parcels[0].status(), ParcelStatus::InTransit);
        // A shopper whose language is not known reads English: asked once.
        assert_eq!(shipment.parcels[0].language, "");
        // The sweep's follow finds the same journey: nothing recorded, and
        // the parcel still on its way.
        assert_eq!(
            follow().await,
            Followed {
                changed: 0,
                over: false
            }
        );
        assert_eq!(
            shop.orders().load_shipment(ORDER).await.unwrap().unwrap(),
            shipment
        );

        // At the door: the last step recorded, and nothing left to follow.
        shop.stand_in.delivered.store(true, Ordering::SeqCst);
        assert_eq!(
            follow().await,
            Followed {
                changed: 1,
                over: true
            }
        );
        let shipment = shop.orders().load_shipment(ORDER).await.unwrap().unwrap();
        assert_eq!(shipment.parcels[0].status(), ParcelStatus::Delivered);
    }

    /// A shopper who ordered in French reads the steps in French: an order
    /// with news is asked about a second time, in their language, and one
    /// with none is asked about once.
    #[tokio::test]
    async fn the_steps_are_worded_in_the_language_the_shopper_ordered_in() {
        let shop = Shop::new().await;
        let id = shop.placed_in(&["81"], true, Some("fr")).await;
        shop.ships("81", "LP1");
        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: true }
        );
        let worded = |shipment: &timada_orders::ShipmentState| -> Vec<(String, String)> {
            shipment.parcels[0]
                .steps
                .iter()
                .map(|step| (step.description.clone(), step.local_description.clone()))
                .collect()
        };
        let shipment = shop.orders().load_shipment(ORDER).await.unwrap().unwrap();
        assert_eq!(shipment.parcels[0].language, "fr");
        assert_eq!(
            worded(&shipment),
            [
                (
                    "Shipment accepted by carrier".to_owned(),
                    "Colis pris en charge".to_owned()
                ),
                (
                    "Departed from origin country".to_owned(),
                    "Départ du pays d'origine".to_owned()
                ),
            ]
        );

        let follow = || async {
            shop.aliexpress
                .follow_parcels(&shop.store, &shop.tenant, &shop.company, &id)
                .await
                .unwrap()
        };
        // Nothing new: asked in English alone, and the French stays.
        let before = shop.reads();
        assert_eq!(
            follow().await,
            Followed {
                changed: 0,
                over: false
            }
        );
        assert_eq!(shop.reads(), before + 1);
        assert_eq!(
            shop.orders().load_shipment(ORDER).await.unwrap().unwrap(),
            shipment
        );

        // News while AliExpress will not say it in French: recorded in
        // English, the status read all the same.
        shop.stand_in.english_only.store(true, Ordering::SeqCst);
        shop.stand_in.delivered.store(true, Ordering::SeqCst);
        assert_eq!(
            follow().await,
            Followed {
                changed: 1,
                over: true
            }
        );
        let shipment = shop.orders().load_shipment(ORDER).await.unwrap().unwrap();
        assert_eq!(shipment.parcels[0].status(), ParcelStatus::Delivered);
        assert_eq!(shipment.parcels[0].language, "");
        assert_eq!(shipment.parcels[0].steps[2].local_description, "");
    }

    #[tokio::test]
    async fn an_order_is_fulfilled_once_every_parcel_is_known() {
        let shop = Shop::new().await;
        let id = shop.placed(&["81", "82"]).await;

        shop.ships("81", "LP1");
        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: false }
        );
        assert_eq!(shop.order().await.status, OrderStatus::Paid);
        let forward = shop.forward(&id).await;
        assert_eq!(forward.status, ForwardStatus::Placed);
        assert_eq!(forward.tracking(), vec!["LP1"]);

        shop.ships("82", "LP2");
        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: true }
        );
        let order = shop.order().await;
        assert_eq!(order.status, OrderStatus::Fulfilled);
        assert_eq!(order.tracking.as_deref(), Some("LP1, LP2"));
        // Cainiao's page would name the supplier: none is given.
        assert_eq!(order.tracking_url, None);
        let forward = shop.forward(&id).await;
        assert_eq!(forward.status, ForwardStatus::Done);
        assert_eq!(forward.tracking(), vec!["LP1", "LP2"]);
        assert_eq!(forward.fulfilled_tracking.as_deref(), Some("LP1, LP2"));

        assert_eq!(shop.check(&id).await, CheckResult::Skipped);
    }

    /// What AliExpress asks for an order is kept with it from the read that
    /// finds it, and written again only when it changes (#868).
    #[tokio::test]
    async fn what_aliexpress_asks_for_an_order_is_kept_with_it() {
        let shop = Shop::new().await;
        let id = shop.placed(&["81", "82"]).await;
        let bills = |forward: &ForwardState| -> Vec<Option<timada_aliexpress::AeBill>> {
            forward
                .ae_orders
                .iter()
                .map(|order| order.bill.clone())
                .collect()
        };
        let bill = |total_cents: u64, tax_cents: u64| {
            Some(timada_aliexpress::AeBill {
                currency: "USD".into(),
                total_cents,
                shipping_cents: Some(199),
                tax_cents: Some(tax_cents),
            })
        };
        let forwards = timada_aliexpress::Command::new(shop.store.clone(), TENANT);
        let version = async || {
            forwards
                .load_forward_versioned(&id)
                .await
                .unwrap()
                .unwrap()
                .1
        };

        // AliExpress says nothing of it yet.
        shop.check(&id).await;
        assert_eq!(bills(&shop.forward(&id).await), vec![None, None]);

        shop.stand_in
            .billed
            .lock()
            .unwrap()
            .insert("81".to_owned(), ("13.01", "5.66"));
        shop.check(&id).await;
        assert_eq!(
            bills(&shop.forward(&id).await),
            vec![bill(1_301, 566), None]
        );
        // The same read again writes nothing.
        let before = version().await;
        shop.check(&id).await;
        assert_eq!(version().await, before);

        // And one that finds another amount says so.
        shop.stand_in
            .billed
            .lock()
            .unwrap()
            .insert("81".to_owned(), ("13.50", "6.15"));
        shop.check(&id).await;
        assert_eq!(
            bills(&shop.forward(&id).await),
            vec![bill(1_350, 615), None]
        );
    }

    /// Issue #375: stopped between the order's `Fulfilled` and the forward's
    /// `Done`. The forward is closed as the lost run would have closed it,
    /// without AliExpress and however much later.
    #[tokio::test]
    async fn a_node_stopping_after_fulfilling_leaves_the_forward_to_be_closed() {
        let shop = Shop::new().await;
        let id = shop.placed(&["81", "82"]).await;
        shop.ships("81", "LP1");
        shop.ships("82", "LP2");
        let now = crate::auth::now();

        let stopping = shop.stopping_at("Done");
        assert!(shop.check_on(&stopping, &id, now).await.is_err());
        let order = shop.order().await;
        assert_eq!(order.status, OrderStatus::Fulfilled);
        assert_eq!(order.tracking.as_deref(), Some("LP1, LP2"));
        assert_eq!(shop.forward(&id).await.status, ForwardStatus::Placed);

        shop.goes_down();
        let reads = shop.reads();
        let later = now + timada_aliexpress::FORWARD_WATCH_SECS + 1;
        assert_eq!(
            shop.check_on(&shop.store, &id, later).await.unwrap(),
            CheckResult::Done
        );
        assert_eq!(shop.reads(), reads, "nothing left to ask AliExpress");
        let forward = shop.forward(&id).await;
        assert_eq!(forward.status, ForwardStatus::Done);
        assert_eq!(forward.fulfilled_tracking.as_deref(), Some("LP1, LP2"));
        assert_eq!(forward.tracking(), vec!["LP1", "LP2"]);
        for order in &forward.ae_orders {
            assert_eq!(order.status, "WAIT_BUYER_ACCEPT_GOODS");
            assert_eq!(order.logistics_status, "SELLER_SEND_GOODS");
        }
    }

    /// Stopped between the reads and the order's `Fulfilled`: the next read
    /// fulfils it from the reads recorded, whether AliExpress answers or not.
    #[tokio::test]
    async fn a_node_stopping_before_fulfilling_leaves_the_order_to_be_fulfilled() {
        let shop = Shop::new().await;
        let id = shop.placed(&["81"]).await;
        shop.ships("81", "LP1");

        let stopping = shop.stopping_at("Fulfilled");
        assert!(
            shop.check_on(&stopping, &id, crate::auth::now())
                .await
                .is_err()
        );
        assert_eq!(shop.order().await.status, OrderStatus::Paid);
        assert_eq!(shop.forward(&id).await.tracking(), vec!["LP1"]);

        shop.goes_down();
        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: true }
        );
        assert_eq!(shop.order().await.tracking.as_deref(), Some("LP1"));
        let forward = shop.forward(&id).await;
        assert_eq!(forward.status, ForwardStatus::Done);
        assert_eq!(forward.fulfilled_tracking.as_deref(), Some("LP1"));
    }

    /// The merchant fulfilled it with their own parcel: nothing says it came
    /// from AliExpress.
    #[tokio::test]
    async fn an_order_fulfilled_by_hand_closes_the_forward_without_a_tracking() {
        let shop = Shop::new().await;
        let id = shop.placed(&["81"]).await;
        shop.ships("81", "LP1");
        shop.orders()
            .fulfil_order("user-alice", ORDER, Some("HAND1".to_owned()), None)
            .await
            .unwrap();

        let reads = shop.reads();
        assert_eq!(shop.check(&id).await, CheckResult::Done);
        assert_eq!(shop.reads(), reads);
        let forward = shop.forward(&id).await;
        assert_eq!(forward.status, ForwardStatus::Done);
        assert_eq!(forward.fulfilled_tracking, None);
        assert_eq!(shop.order().await.tracking.as_deref(), Some("HAND1"));
    }

    /// The parcels are known before the money is taken (the capture
    /// failed, say): the order waits for it, then is fulfilled.
    #[tokio::test]
    async fn a_held_order_is_fulfilled_once_its_money_is_taken() {
        let shop = Shop::new().await;
        let id = shop.placed_with(&["81"], false).await;
        shop.ships("81", "LP1");

        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: false }
        );
        assert_eq!(shop.order().await.status, OrderStatus::Authorized);
        assert_eq!(shop.forward(&id).await.status, ForwardStatus::Placed);

        shop.orders()
            .request_capture("timada-dashboard", ORDER)
            .await
            .unwrap();
        shop.orders()
            .record_payment("timada-dashboard", ORDER, "", 1000)
            .await
            .unwrap();
        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: true }
        );
        assert_eq!(shop.order().await.status, OrderStatus::Fulfilled);
    }

    /// AliExpress closed every order of it, shipping nothing: the shop's
    /// order is to be cancelled (the payments sweep gives its money back),
    /// then the forward closes like any cancelled order's.
    #[tokio::test]
    async fn an_order_aliexpress_closed_is_cancelled() {
        let shop = Shop::new().await;
        let id = shop.placed_with(&["81", "82"], false).await;
        shop.closes("81");

        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: false }
        );
        let order = shop.order().await;
        assert!(order.pending_cancellation.is_none(), "one of two closed");
        assert!(shop.forward(&id).await.ae_orders[0].closed);

        shop.closes("82");
        shop.check(&id).await;
        let order = shop.order().await;
        let asked = order
            .pending_cancellation
            .expect("its cancellation is asked");
        assert_eq!(asked.reason, CLOSED_BY_ALIEXPRESS);
        assert_eq!(asked.requested_by, ALIEXPRESS_ACTOR);
        assert!(shop.forward(&id).await.all_closed());

        // The payments sweep gave the hold back: the forward closes.
        shop.orders()
            .record_release("timada-dashboard", ORDER, "", "")
            .await
            .unwrap();
        assert_eq!(shop.check(&id).await, CheckResult::Done);
    }

    /// What a closed order held is no longer to come, and the forward says
    /// so: told from what AliExpress lists in it, and, once every order is
    /// closed, from what was left.
    #[tokio::test]
    async fn what_a_closed_order_held_is_recorded_as_lost() {
        let shop = Shop::new().await;
        let item = |ae_product_id: &str, sku_id: &str| ForwardItem {
            ae_product_id: ae_product_id.to_owned(),
            sku_id: sku_id.to_owned(),
            quantity: 1,
            service_name: "CAINIAO_STANDARD".to_owned(),
        };
        let (mug, lamp) = (item("11", "A"), item("22", "C"));
        let id = shop
            .placed_buying(&["81", "82"], true, None, vec![mug.clone(), lamp.clone()])
            .await;
        shop.holds("81", &[("11", "A")]);
        shop.closes("81");
        shop.ships("82", "LP82");

        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: false }
        );
        let forward = shop.forward(&id).await;
        assert_eq!(forward.ae_orders[0].lost, Some(vec![mug.clone()]));
        assert_eq!(forward.coming(), vec![lamp.clone()]);
        assert!(forward.closures_known());
        assert!(forward.open_orders_shipped());
        // The mug's line is nobody's to send yet: the order is neither
        // cancelled nor fulfilled without it.
        let order = shop.order().await;
        assert!(order.pending_cancellation.is_none());
        assert_eq!(order.status, OrderStatus::Paid);
        // Read again, nothing more is written.
        let (_, version) = timada_aliexpress::Command::new(shop.store.clone(), TENANT)
            .load_forward_versioned(&id)
            .await
            .unwrap()
            .unwrap();
        shop.check(&id).await;
        let (_, after) = timada_aliexpress::Command::new(shop.store.clone(), TENANT)
            .load_forward_versioned(&id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after, version);
    }

    /// Orders that close listing nothing: once every one is closed, all
    /// that was bought is lost, whichever held it.
    #[tokio::test]
    async fn every_order_closed_loses_all_that_was_bought() {
        let shop = Shop::new().await;
        let item = |ae_product_id: &str| ForwardItem {
            ae_product_id: ae_product_id.to_owned(),
            sku_id: "A".to_owned(),
            quantity: 1,
            service_name: "CAINIAO_STANDARD".to_owned(),
        };
        let id = shop
            .placed_buying(&["81", "82"], false, None, vec![item("11"), item("22")])
            .await;
        shop.closes("81");
        shop.check(&id).await;
        let forward = shop.forward(&id).await;
        assert!(!forward.closures_known(), "nobody can tell what it held");
        assert_eq!(forward.coming().len(), 2);

        shop.closes("82");
        shop.check(&id).await;
        let forward = shop.forward(&id).await;
        assert!(forward.all_closed());
        assert!(forward.closures_known());
        assert!(forward.coming().is_empty());
        assert!(shop.order().await.pending_cancellation.is_some());
    }

    /// The push is signed: an order it says AliExpress closed is closed even
    /// while AliExpress cannot be read.
    #[tokio::test]
    async fn a_closing_push_stands_while_aliexpress_is_unreachable() {
        let shop = Shop::new().await;
        let id = shop.placed_with(&["81"], false).await;
        shop.goes_down();

        shop.aliexpress
            .check_forward(
                &shop.store,
                &shop.tenant,
                &shop.company,
                &id,
                Some("81"),
                crate::auth::now(),
            )
            .await
            .unwrap();
        assert!(shop.forward(&id).await.all_closed());
        assert!(shop.order().await.pending_cancellation.is_some());
    }

    /// The hold went back while AliExpress had the order: kept open for the
    /// merchant. Once every parcel is known nothing a read finds changes
    /// anything, so the forward closes and AliExpress is asked no more.
    #[tokio::test]
    async fn an_order_kept_open_without_its_hold_is_not_read_once_every_parcel_is_known() {
        let shop = Shop::new().await;
        let id = shop.placed_with(&["81"], false).await;
        let released = shop
            .orders()
            .record_release("timada-dashboard", ORDER, "", "The hold lapsed.")
            .await
            .unwrap();
        assert_eq!(released, timada_orders::Released::KeptOpen);
        shop.ships("81", "LP1");

        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: false }
        );
        let reads = shop.reads();
        assert_eq!(shop.check(&id).await, CheckResult::Done);
        assert_eq!(shop.reads(), reads, "nothing left to ask AliExpress");
        let order = shop.order().await;
        assert_eq!(
            order.status,
            OrderStatus::Authorized,
            "the merchant settles it"
        );
        assert_eq!(shop.forward(&id).await.fulfilled_tracking, None);
    }

    /// The money of an order kept open came in outside timada: paid, it is
    /// fulfilled from AliExpress's parcels, whether they arrive after (the
    /// next read) or arrived before and closed the forward (the saga).
    #[tokio::test]
    async fn an_order_settled_outside_timada_is_fulfilled_from_its_parcels() {
        let shop = Shop::new().await;
        let id = shop.placed_with(&["81"], false).await;
        shop.orders()
            .record_release("timada-dashboard", ORDER, "", "The hold lapsed.")
            .await
            .unwrap();
        // Nothing shipped yet: nothing to fulfil from.
        shop.orders()
            .settle_outside("user-alice", ORDER, None)
            .await
            .unwrap();
        assert!(
            !shop
                .aliexpress
                .fulfil_settled_order(&shop.store, TENANT, ORDER)
                .await
                .unwrap()
        );
        assert_eq!(shop.order().await.status, OrderStatus::Paid);
        // The parcel arrives: the read fulfils it, as any paid order.
        shop.ships("81", "LP1");
        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: true }
        );
        let order = shop.order().await;
        assert_eq!(order.status, OrderStatus::Fulfilled);
        assert_eq!(order.tracking.as_deref(), Some("LP1"));
        assert_eq!(shop.forward(&id).await.status, ForwardStatus::Done);

        // Every parcel known before the merchant spoke: the forward closed
        // with nothing to fulfil, so the settlement fulfils from it.
        let shop = Shop::new().await;
        let id = shop.placed_with(&["82"], false).await;
        shop.orders()
            .record_release("timada-dashboard", ORDER, "", "The hold lapsed.")
            .await
            .unwrap();
        shop.ships("82", "LP2");
        assert_eq!(
            shop.check(&id).await,
            CheckResult::Checked { fulfilled: false }
        );
        assert_eq!(shop.check(&id).await, CheckResult::Done);
        assert_eq!(shop.order().await.status, OrderStatus::Authorized);
        shop.orders()
            .settle_outside("user-alice", ORDER, Some("cash".to_owned()))
            .await
            .unwrap();
        assert!(
            shop.aliexpress
                .fulfil_settled_order(&shop.store, TENANT, ORDER)
                .await
                .unwrap()
        );
        let order = shop.order().await;
        assert_eq!(order.status, OrderStatus::Fulfilled);
        assert_eq!(order.tracking.as_deref(), Some("LP2"));
        assert_eq!(order.fulfilled_by.as_deref(), Some(ALIEXPRESS_ACTOR));
        // Told again (another node): nothing more.
        assert!(
            !shop
                .aliexpress
                .fulfil_settled_order(&shop.store, TENANT, ORDER)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_cancelled_order_closes_the_forward_without_a_tracking() {
        let shop = Shop::new().await;
        let id = shop.placed(&["81"]).await;
        let orders = shop.orders();
        orders
            .request_cancellation("user-alice", ORDER, "changed my mind".to_owned(), true)
            .await
            .unwrap();
        let refund = orders
            .request_refund("user-alice", ORDER, 1000)
            .await
            .unwrap();
        orders
            .record_refund("timada-dashboard", ORDER, "re_1", refund.amount_cents)
            .await
            .unwrap();
        orders.complete_cancellation(ORDER).await.unwrap();

        assert_eq!(shop.check(&id).await, CheckResult::Done);
        let forward = shop.forward(&id).await;
        assert_eq!(forward.status, ForwardStatus::Done);
        assert_eq!(forward.fulfilled_tracking, None);
    }

    #[tokio::test]
    async fn an_order_watched_long_enough_is_no_longer_read() {
        let shop = Shop::new().await;
        let id = shop.placed(&["81"]).await;

        let reads = shop.reads();
        let later = crate::auth::now() + timada_aliexpress::FORWARD_WATCH_SECS + 1;
        assert_eq!(
            shop.check_on(&shop.store, &id, later).await.unwrap(),
            CheckResult::Done
        );
        assert_eq!(shop.reads(), reads);
        assert_eq!(shop.order().await.status, OrderStatus::Paid);
        let forward = shop.forward(&id).await;
        assert_eq!(forward.status, ForwardStatus::Done);
        assert_eq!(forward.fulfilled_tracking, None);
    }
}
