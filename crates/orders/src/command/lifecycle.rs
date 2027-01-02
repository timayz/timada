use evento::{Executor, ProjectionAggregate, WriteError};

use crate::aggregator::{
    CancellationRequested, Cancelled, CaptureFailed, CaptureRequested, CostsKept, Fulfilled,
    HoldLapseReminded, InvoicingFailed, InvoicingRequested, Paid, PaymentReleased, RefundAwaited,
    RefundConfirmed, RefundFailed, RefundFailureTold, RefundMadeGood, RefundPaidBack,
    RefundRequested, RefundToldApart, Refunded, SettledOutside, SupplierOrderBoughtByHand,
    SupplierOrderByHandTakenBack, SupplierOrderRefused, SupplierOrderRuledOut,
    SupplierOrderStarted, SupplierOrderUncertain, UnsentGoodsTold,
};
use crate::error::OrderError;
use crate::value_object::{
    MAX_REASON_LEN, OrderCosts, SHOPPER_CANCEL_REASON, STOREFRONT_ACTOR, normalize_note,
    normalize_reason, normalize_tracking, normalize_tracking_url,
};

use super::{
    OrderRefund, OrderState, OrderStatus, PaidBack, PendingCapture, PendingRefund, RefundProgress,
    RefundRead, RefundStanding, SupplierOrder, Unsent,
};

/// How many times a write to an order is tried again when another one
/// landed at the same moment.
const ORDER_WRITE_ATTEMPTS: usize = 3;

/// What asking for the held money came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureClaim {
    /// This call asked: it is the one to speak to the provider.
    Claimed(PendingCapture),
    /// Someone asked already and the provider has not answered yet.
    Pending(PendingCapture),
    /// The money was taken already.
    Paid,
}

/// What a hold that went back came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Released {
    /// The order is cancelled with it (now, or already).
    Cancelled,
    /// The supplier may have the order and nobody chose to cancel it: the
    /// hold is recorded gone, and the order stays open for the merchant to
    /// settle (now, or already).
    KeptOpen,
}

/// What a cancellation still needs once asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelPath {
    /// Nothing was taken: the hold goes back to the shopper with the
    /// provider, then [`record_release`](super::Command::record_release)
    /// cancels the order.
    Release { payment_id: String },
    /// The money was taken: what is outstanding is refunded first
    /// ([`request_refund`](super::Command::request_refund), the provider,
    /// [`record_refund`](super::Command::record_refund)), then
    /// [`complete_cancellation`](super::Command::complete_cancellation).
    Refund,
    /// It is cancelled already.
    Done,
}

impl OrderState {
    /// What the cancellation of this order needs, now that it is asked for.
    pub fn cancel_path(&self) -> CancelPath {
        if self.status == OrderStatus::Cancelled {
            CancelPath::Done
        } else if self.is_paid() {
            CancelPath::Refund
        } else {
            CancelPath::Release {
                payment_id: self.payment.payment_id.clone(),
            }
        }
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Records that an order left, with its tracking number if any and the
    /// carrier's page for it when known; already fulfilled is a no-op. The
    /// money must have been taken first, and nothing may wait about goods
    /// the supplier will not send ([`may_leave`](OrderState::may_leave)):
    /// refused while the shopper is choosing a replacement
    /// (`ReplacementPending`) and while goods are told missing with nothing
    /// settled for them (`GoodsMissing`).
    pub async fn fulfil_order(
        &self,
        actor: &str,
        order_id: &str,
        tracking: Option<String>,
        tracking_url: Option<String>,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let tracking = normalize_tracking(tracking.as_deref())?;
        let tracking_url = normalize_tracking_url(tracking_url.as_deref())?;
        let order = self.require_order(order_id).await?;
        match order.status {
            OrderStatus::Paid => {}
            OrderStatus::Fulfilled => return Ok(()),
            OrderStatus::Cancelled => return Err(OrderError::OrderCancelled),
            OrderStatus::Authorized => return Err(OrderError::PaymentNotCaptured),
        }
        if order.pending_cancellation.is_some() {
            return Err(OrderError::CancellationPending);
        }
        order.may_leave()?;
        order
            .write()?
            .routing_key_opt(routing_key)
            .event(&Fulfilled {
                tracking,
                tracking_url,
                fulfilled_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Asks for the money held on the shopper's card, before the provider
    /// is: whoever writes the request is the one to speak to it
    /// ([`CaptureClaim::Claimed`]). A request already standing, or the money
    /// taken, is told rather than asked again; a cancelled order, or one
    /// being cancelled, refuses, and so does one whose shopper is choosing a
    /// replacement (`ReplacementPending`).
    pub async fn request_capture(
        &self,
        actor: &str,
        order_id: &str,
        routing_key: Option<String>,
    ) -> Result<CaptureClaim, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if order.is_paid() {
                return Ok(CaptureClaim::Paid);
            }
            if let Some(pending) = &order.pending_capture {
                return Ok(CaptureClaim::Pending(pending.clone()));
            }
            if order.status == OrderStatus::Cancelled || order.released_at.is_some() {
                return Err(OrderError::OrderCancelled);
            }
            if order.pending_cancellation.is_some() {
                return Err(OrderError::CancellationPending);
            }
            // What is taken is what the order is worth once they answered.
            if !order.replacement_offers.is_empty() {
                return Err(OrderError::ReplacementPending);
            }
            let requested = CaptureRequested {
                payment_id: order.payment.payment_id.clone(),
                amount_cents: order.payment.amount_cents,
                requested_by: actor.to_owned(),
            };
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&requested)
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => {
                    return Ok(CaptureClaim::Claimed(
                        self.require_order(order_id)
                            .await?
                            .pending_capture
                            .unwrap_or(PendingCapture {
                                payment_id: requested.payment_id,
                                amount_cents: requested.amount_cents,
                                requested_by: requested.requested_by,
                                requested_at: 0,
                            }),
                    ));
                }
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Records that the provider took the money; told twice, the second
    /// time is a no-op. A cancelled order refuses (`OrderCancelled`): the
    /// caller gives the money back.
    pub async fn record_payment(
        &self,
        actor: &str,
        order_id: &str,
        payment_id: &str,
        amount_cents: u64,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if order.is_paid() {
                return Ok(());
            }
            if order.payment.payment_id != payment_id {
                return Err(OrderError::PaymentNotFound);
            }
            if order.status == OrderStatus::Cancelled {
                return Err(OrderError::OrderCancelled);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&Paid {
                    payment_id: payment_id.to_owned(),
                    amount_cents,
                    paid_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    /// Records that the provider would not take the money; `reason` is what
    /// it said. Only a standing request is settled this way: anything else
    /// is a no-op.
    pub async fn record_capture_failure(
        &self,
        actor: &str,
        order_id: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let Some(pending) = order.pending_capture.clone() else {
                return Ok(());
            };
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&CaptureFailed {
                    payment_id: pending.payment_id,
                    reason: reason.clone(),
                    failed_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    /// Records that the order's invoice, or a credit note of one of its
    /// refunds, could not be issued for a reason of the order's own
    /// (`reason`: what went wrong, in one line), so the merchant sees it and
    /// asks again. An order that is not paid has nothing to invoice: a
    /// no-op.
    pub async fn record_invoicing_failure(
        &self,
        actor: &str,
        order_id: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if !order.is_paid() {
                return Ok(());
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&InvoicingFailed {
                    reason: reason.clone(),
                    failed_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    /// Asks for the order's documents to be issued again (the invoice it
    /// has none of, the credit notes its refunds have none of), after an
    /// `InvoicingFailed`: whoever issues them follows the request. An order
    /// whose money was not taken has nothing to invoice yet
    /// (`PaymentNotCaptured`).
    pub async fn request_invoicing(
        &self,
        actor: &str,
        order_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if !order.is_paid() {
                return Err(OrderError::PaymentNotCaptured);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&InvoicingRequested {
                    requested_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Asks for an order to be cancelled, before the provider is asked to
    /// give anything back; returns what is left to do. Asked again while it
    /// stands, the same path comes back. A fulfilled order is
    /// `NotCancellable`; one whose money is being asked for is
    /// `CapturePending` until the provider answered; one whose goods were
    /// ordered from the supplier is `SupplierOrdered` unless the caller
    /// knows (`supplier_known`: the merchant cancels it there, or the
    /// supplier closed it).
    pub async fn request_cancellation(
        &self,
        actor: &str,
        order_id: &str,
        reason: String,
        supplier_known: bool,
        routing_key: Option<String>,
    ) -> Result<CancelPath, OrderError> {
        let reason = normalize_reason(&reason)?;
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            match order.status {
                OrderStatus::Cancelled => return Ok(CancelPath::Done),
                OrderStatus::Fulfilled => return Err(OrderError::NotCancellable),
                OrderStatus::Authorized | OrderStatus::Paid => {}
            }
            if order.pending_cancellation.is_some() {
                return Ok(order.cancel_path());
            }
            if order.pending_capture.is_some() {
                return Err(OrderError::CapturePending);
            }
            if order.supplier_order == SupplierOrder::Started && !supplier_known {
                return Err(OrderError::SupplierOrdered);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&CancellationRequested {
                    reason: reason.clone(),
                    requested_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(order.cancel_path()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// The shopper asks for their order to be cancelled, before the provider
    /// gives the hold back, or refunds what a method that cannot hold money
    /// took at checkout; returns what is left to do. Only while
    /// [`cancellable_by_shopper`](OrderState::cancellable_by_shopper) holds:
    /// once the supplier may have it, or its money is being taken, the shop
    /// is preparing it (`OrderInPreparation`); a fulfilled order is
    /// `NotCancellable`. Asked again, the same path comes back.
    pub async fn request_shopper_cancellation(
        &self,
        order_id: &str,
        routing_key: Option<String>,
    ) -> Result<CancelPath, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            match order.status {
                OrderStatus::Cancelled => return Ok(CancelPath::Done),
                OrderStatus::Fulfilled => return Err(OrderError::NotCancellable),
                OrderStatus::Authorized | OrderStatus::Paid => {}
            }
            if order
                .pending_cancellation
                .as_ref()
                .is_some_and(|asked| asked.requested_by == STOREFRONT_ACTOR)
            {
                return Ok(order.cancel_path());
            }
            if !order.cancellable_by_shopper() {
                return Err(OrderError::OrderInPreparation);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&CancellationRequested {
                    reason: SHOPPER_CANCEL_REASON.to_owned(),
                    requested_by: STOREFRONT_ACTOR.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(order.cancel_path()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Asks for the goods to be ordered from `supplier`, right before it is:
    /// written at the version read, on every try, so a cancellation landing
    /// first refuses it and one landing after finds it. Refused as
    /// [`may_order_from_supplier`](OrderState::may_order_from_supplier) says
    /// at `now` (unix seconds).
    pub async fn begin_supplier_order(
        &self,
        actor: &str,
        order_id: &str,
        supplier: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            order.may_order_from_supplier(now)?;
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&SupplierOrderStarted {
                    supplier: supplier.to_owned(),
                    started_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Records that the order to `supplier` begun last never said how it
    /// went (the supplier did not answer, or what asked it stopped or could
    /// not record the answer): the supplier may have it, so the fence stays
    /// whatever a later order to it is told, until the merchant rules it out
    /// ([`rule_out_supplier_order`](Self::rule_out_supplier_order)). A no-op
    /// unless that order is open: begun, and neither refused nor said
    /// uncertain since.
    pub async fn record_supplier_uncertainty(
        &self,
        actor: &str,
        order_id: &str,
        supplier: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if !order.supplier_attempt_open {
                return Ok(());
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&SupplierOrderUncertain {
                    supplier: supplier.to_owned(),
                    reason: reason.clone(),
                    marked_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// The merchant looked at `supplier` and found no order there: it surely
    /// has none, and the shopper may cancel again. Refused while an order to
    /// it is open (`SupplierAsking`): it may be asking now, or the supplier
    /// took it. A no-op when nothing is uncertain.
    pub async fn rule_out_supplier_order(
        &self,
        actor: &str,
        order_id: &str,
        supplier: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if !order.supplier_uncertain {
                return Ok(());
            }
            if order.supplier_attempt_open {
                return Err(OrderError::SupplierAsking);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&SupplierOrderRuledOut {
                    supplier: supplier.to_owned(),
                    ruled_out_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// A member bought the goods from `supplier` themselves, on its own
    /// site, and says so (#1249): the supplier has the order, so it waits
    /// for nothing here, neither a notice nor the sweep that cancels and
    /// refunds a paid order nobody placed. `supplier_order_id` is the
    /// supplier's number for it, `note` what the member adds; both may be
    /// empty, and are cut to what a tracking number and a reason may hold.
    /// Refused as
    /// [`may_say_bought_by_hand`](OrderState::may_say_bought_by_hand)
    /// says. Said again with the same number and note is a no-op.
    pub async fn record_bought_by_hand(
        &self,
        actor: &str,
        order_id: &str,
        supplier: &str,
        supplier_order_id: &str,
        note: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let number: String = supplier_order_id
            .trim()
            .chars()
            .take(crate::MAX_TRACKING_LEN)
            .collect();
        let number = (!number.is_empty()).then_some(number);
        let note: String = note.trim().chars().take(MAX_REASON_LEN).collect();
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            order.may_say_bought_by_hand()?;
            if order
                .bought_by_hand
                .as_ref()
                .is_some_and(|said| said.supplier_order_id == number && said.note == note)
            {
                return Ok(());
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&SupplierOrderBoughtByHand {
                    supplier: supplier.to_owned(),
                    supplier_order_id: number.clone(),
                    note: note.clone(),
                    said_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// The member who said the goods were bought by hand was mistaken: the
    /// supplier has no order for it, and the order stands as it did before,
    /// its time to be placed counted again from now, and it may be placed
    /// from here. A no-op when nothing was said bought by hand. Refused for
    /// an order that left or was cancelled.
    pub async fn take_back_bought_by_hand(
        &self,
        actor: &str,
        order_id: &str,
        supplier: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if order.bought_by_hand.is_none() {
                return Ok(());
            }
            match order.status {
                OrderStatus::Cancelled => return Err(OrderError::OrderCancelled),
                OrderStatus::Fulfilled => return Err(OrderError::OrderFulfilled),
                OrderStatus::Authorized | OrderStatus::Paid => {}
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&SupplierOrderByHandTakenBack {
                    supplier: supplier.to_owned(),
                    taken_back_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Records that the supplier surely refused the order it was asked for
    /// (it took nothing): the shopper may cancel again, unless an earlier
    /// order to it may have gone through and was not ruled out. A no-op
    /// unless an order to the supplier is open.
    pub async fn record_supplier_refusal(
        &self,
        actor: &str,
        order_id: &str,
        supplier: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if !order.supplier_attempt_open {
                return Ok(());
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&SupplierOrderRefused {
                    supplier: supplier.to_owned(),
                    reason: reason.clone(),
                    refused_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    /// Records that the merchant collected the money outside timada for an
    /// order kept open ([`is_kept_open`](OrderState::is_kept_open)): the
    /// order is paid, nothing through the provider, and its invoice follows.
    /// Settled twice is a no-op. Refused for any other order
    /// (`NotKeptOpen`): one whose money is held is taken through the
    /// provider, one taken is paid already; a cancelled or fulfilled order,
    /// or one being cancelled, says so.
    pub async fn settle_outside(
        &self,
        actor: &str,
        order_id: &str,
        note: Option<String>,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let note = normalize_note(note.as_deref())?;
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if order.settled_outside.is_some() {
                return Ok(());
            }
            match order.status {
                OrderStatus::Cancelled => return Err(OrderError::OrderCancelled),
                OrderStatus::Fulfilled => return Err(OrderError::OrderFulfilled),
                OrderStatus::Authorized | OrderStatus::Paid => {}
            }
            if order.pending_cancellation.is_some() {
                return Err(OrderError::CancellationPending);
            }
            if !order.is_kept_open() {
                return Err(OrderError::NotKeptOpen);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&SettledOutside {
                    note: note.clone(),
                    settled_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Takes the reminding of the merchant that the hold lapses soon while
    /// the supplier may have the order, before the mail goes out: whether
    /// this caller took it. `false` when it is not due at `now` (unix
    /// seconds; [`hold_reminder_due_at`](OrderState::hold_reminder_due_at)),
    /// no longer called for (the money taken, the supplier ruled out, a
    /// cancellation asked), or taken already, by another node say.
    pub async fn claim_hold_reminder(
        &self,
        actor: &str,
        order_id: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<bool, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if !order.hold_reminder_due_at().is_some_and(|due| due <= now) {
                return Ok(false);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&HoldLapseReminded {
                    payment_id: order.payment.payment_id.clone(),
                    reminded_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(true),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Takes the telling of the merchants that the order, its money taken,
    /// waits with goods nobody will send, before the mail goes out: what it
    /// waits for and since when, when this caller took it. `None` when it
    /// is not due at `now` (unix seconds;
    /// [`unsent_notice_due_at`](OrderState::unsent_notice_due_at)), no
    /// longer called for (something was offered, the order placed or
    /// cancelled), or taken already, by another node say.
    pub async fn claim_unsent_notice(
        &self,
        actor: &str,
        order_id: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<Option<(Unsent, u64)>, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if !order.unsent_notice_due_at().is_some_and(|due| due <= now) {
                return Ok(None);
            }
            let unsent = order.unsent();
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&UnsentGoodsTold {
                    told_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(unsent),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Says again what the order `order_id` costs beyond its goods, once
    /// an answer about goods its supplier no longer had made it worth
    /// less while its money was only held: the payment's fee, the
    /// border's share and the VAT it is expected to carry are then those
    /// of what it is worth now, not of what it was placed for (#1082).
    /// `beyond` is the order reckoned as it stands
    /// ([`costs_as_it_stands`](Self::costs_as_it_stands)) with the VAT the
    /// caller knows; what the goods cost stays what the order kept, line
    /// for line. Whether it was written: an order that kept no costs, or
    /// keeps these already, is left as it is.
    pub async fn say_costs_again(
        &self,
        actor: &str,
        order_id: &str,
        beyond: &OrderCosts,
        routing_key: Option<String>,
    ) -> Result<bool, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let Some(kept) = order.costs.as_ref() else {
                return Ok(false);
            };
            let costs = OrderCosts {
                unit_costs: kept.unit_costs.clone(),
                ..beyond.clone()
            };
            if *kept == costs {
                return Ok(false);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&CostsKept {
                    costs,
                    kept_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(true),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Records that the hold went back to the shopper, nothing taken, and
    /// cancels the order in the same write: with the reason the cancellation
    /// was asked with, or `reason` when the provider dropped the hold on its
    /// own (it lapsed). Told twice, the second time is a no-op; an order
    /// whose money was taken refuses (`NotCancellable`): there is nothing
    /// held to release.
    ///
    /// A hold the provider dropped on its own while the supplier may have the
    /// order ([`SupplierOrder::Started`], no cancellation asked) cancels
    /// nothing: the supplier may be shipping it, so the order stays open,
    /// its hold recorded gone, for the merchant to settle
    /// ([`Released::KeptOpen`]). A cancellation the merchant asks for then is
    /// settled here like any other.
    pub async fn record_release(
        &self,
        actor: &str,
        order_id: &str,
        payment_id: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<Released, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if order.status == OrderStatus::Cancelled {
                return Ok(Released::Cancelled);
            }
            if order.payment.payment_id != payment_id {
                return Err(OrderError::PaymentNotFound);
            }
            if order.is_paid() || order.status == OrderStatus::Fulfilled {
                return Err(OrderError::NotCancellable);
            }
            let kept_open = order.supplier_order == SupplierOrder::Started
                && order.pending_cancellation.is_none();
            if kept_open && order.released_at.is_some() {
                return Ok(Released::KeptOpen);
            }
            let mut write = order.write()?;
            write.routing_key_opt(routing_key.clone());
            if order.released_at.is_none() {
                write.event(&PaymentReleased {
                    payment_id: payment_id.to_owned(),
                    released_by: actor.to_owned(),
                });
            }
            if !kept_open {
                let (reason, cancelled_by) = match &order.pending_cancellation {
                    Some(asked) => (asked.reason.clone(), asked.requested_by.clone()),
                    None => (reason.to_owned(), actor.to_owned()),
                };
                write.event(&Cancelled {
                    reason,
                    cancelled_by,
                });
            }
            let written = write.tenant(&self.tenant).commit(&self.executor).await;
            match written {
                Ok(_) if kept_open => return Ok(Released::KeptOpen),
                Ok(_) => return Ok(Released::Cancelled),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Cancels an order whose money was taken, once all of it went back:
    /// with the reason and the person of the cancellation asked for. A no-op
    /// when it is cancelled already, or no cancellation stands;
    /// `RefundPending` while a refund is asked for and not recorded, and
    /// `InvalidRefund` while money is still outstanding.
    pub async fn complete_cancellation(
        &self,
        order_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if order.status == OrderStatus::Cancelled {
                return Ok(());
            }
            let Some(asked) = order.pending_cancellation.clone() else {
                return Ok(());
            };
            if order.pending_refund.is_some() {
                return Err(OrderError::RefundPending);
            }
            if order.outstanding_cents() > 0 {
                return Err(OrderError::InvalidRefund);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&Cancelled {
                    reason: asked.reason,
                    cancelled_by: asked.requested_by,
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    /// Asks for `amount_cents` of the money taken to go back, before the
    /// provider is: the key the provider must be asked with comes back, and
    /// asking again while the refund is pending gives the same key, so a
    /// retry (or another node) makes the same refund. The money must have
    /// been taken (`PaymentNotCaptured`: a hold is released, not refunded),
    /// the order not left (`NotCancellable`), and the amount within what is
    /// still outstanding (`InvalidRefund`). Settled by
    /// [`record_refund`](Self::record_refund).
    pub async fn request_refund(
        &self,
        actor: &str,
        order_id: &str,
        amount_cents: u64,
        routing_key: Option<String>,
    ) -> Result<PendingRefund, OrderError> {
        let order = self.require_order(order_id).await?;
        if let Some(pending) = &order.pending_refund {
            return Ok(pending.clone());
        }
        if !order.is_paid() {
            return Err(OrderError::PaymentNotCaptured);
        }
        if order.status == OrderStatus::Fulfilled {
            return Err(OrderError::NotCancellable);
        }
        if amount_cents == 0 || amount_cents > order.outstanding_cents() {
            return Err(OrderError::InvalidRefund);
        }
        let idempotency_key = format!("timada-refund-{order_id}-{}", order.refund_ids.len() + 1);
        let requested = RefundRequested {
            payment_id: order.payment.payment_id.clone(),
            amount_cents,
            idempotency_key: idempotency_key.clone(),
            requested_by: actor.to_owned(),
        };
        order
            .write()?
            .routing_key_opt(routing_key)
            .event(&requested)
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(self
            .require_order(order_id)
            .await?
            .pending_refund
            .unwrap_or(PendingRefund {
                payment_id: requested.payment_id,
                amount_cents,
                idempotency_key,
                requested_at: 0,
                answer: None,
            }))
    }

    /// Asks for money the provider took for the payment of an order
    /// cancelled without it (`amount_cents` taken: by hand in the provider's
    /// own dashboard, say) to go back, before the provider is asked, as
    /// [`request_refund`](Self::request_refund) does for a paid order: the
    /// key comes back, the same while the refund is pending. `None` once that
    /// much went back. Only for a cancelled order whose money was never
    /// recorded taken (`InvalidRefund` otherwise) and its own payment
    /// (`PaymentNotFound`). Settled by [`record_refund`](Self::record_refund).
    pub async fn request_cancelled_refund(
        &self,
        actor: &str,
        order_id: &str,
        payment_id: &str,
        amount_cents: u64,
        routing_key: Option<String>,
    ) -> Result<Option<PendingRefund>, OrderError> {
        let order = self.require_order(order_id).await?;
        if order.payment.payment_id != payment_id {
            return Err(OrderError::PaymentNotFound);
        }
        if let Some(pending) = &order.pending_refund {
            return Ok(Some(pending.clone()));
        }
        if order.status != OrderStatus::Cancelled || order.is_paid() {
            return Err(OrderError::InvalidRefund);
        }
        if order.refunded_cents >= amount_cents {
            return Ok(None);
        }
        let idempotency_key = format!("timada-refund-{order_id}-{}", order.refund_ids.len() + 1);
        let requested = RefundRequested {
            payment_id: payment_id.to_owned(),
            amount_cents: amount_cents - order.refunded_cents,
            idempotency_key: idempotency_key.clone(),
            requested_by: actor.to_owned(),
        };
        order
            .write()?
            .routing_key_opt(routing_key)
            .event(&requested)
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(Some(
            self.require_order(order_id)
                .await?
                .pending_refund
                .unwrap_or(PendingRefund {
                    payment_id: requested.payment_id,
                    amount_cents: requested.amount_cents,
                    idempotency_key,
                    requested_at: 0,
                    answer: None,
                }),
        ))
    }

    /// Records money the provider gave back for the order's payment; the same
    /// refund recorded twice is a no-op. Settles the pending request, if any.
    pub async fn record_refund(
        &self,
        actor: &str,
        order_id: &str,
        refund_id: &str,
        amount_cents: u64,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let refund = ReadRefund {
            refund_id,
            amount_cents,
            progress: &RefundProgress::Made,
            asked_here: false,
        };
        self.write_refund(actor, order_id, refund, routing_key)
            .await
            .map(|_| ())
    }

    /// Records a refund the provider took for the order's payment, and how
    /// the provider says it stands: whether anything was written. One the
    /// order does not know is recorded (`Refunded`, which settles the
    /// pending request, if any), awaited or failed when the provider says
    /// so. One it knows moves on: an awaited one is made or fails, a made
    /// one may still fail. Nothing goes back: a failed refund stays failed,
    /// a made one is never awaited again, and the same word twice is a
    /// no-op. One the order does not know may be of the money of refunds
    /// that failed and were not paid back yet, the merchant having refunded
    /// the payment again at the provider
    /// ([`read_refund`](OrderState::read_refund)): those are made good
    /// (`RefundMadeGood`) and not counted again, and what it gives back
    /// beside them, if anything, is a refund of its own. It is followed as
    /// any other until the provider made it; were it to fail in turn, the
    /// refunds it made good are failed again.
    pub async fn record_refund_as(
        &self,
        actor: &str,
        order_id: &str,
        refund_id: &str,
        amount_cents: u64,
        progress: &RefundProgress,
        routing_key: Option<String>,
    ) -> Result<bool, OrderError> {
        let refund = ReadRefund {
            refund_id,
            amount_cents,
            progress,
            asked_here: false,
        };
        self.write_refund(actor, order_id, refund, routing_key)
            .await
    }

    /// [`record_refund_as`](Self::record_refund_as) for a refund the host
    /// knows it asked the provider for itself (the provider answered it, or
    /// gives back the mark it was asked with): a refund of its own,
    /// whatever its amount, and never one the merchant made there in place
    /// of one that failed.
    pub async fn record_asked_refund(
        &self,
        actor: &str,
        order_id: &str,
        refund_id: &str,
        amount_cents: u64,
        progress: &RefundProgress,
        routing_key: Option<String>,
    ) -> Result<bool, OrderError> {
        let refund = ReadRefund {
            refund_id,
            amount_cents,
            progress,
            asked_here: true,
        };
        self.write_refund(actor, order_id, refund, routing_key)
            .await
    }

    /// Records that the money of a refund that failed was sent to the
    /// shopper another way, with the member's word of how (`note`, which
    /// must say something: `PaidBackNoteMissing`; at most
    /// [`MAX_NOTE_LEN`](crate::MAX_NOTE_LEN) characters, `InvalidNote`).
    /// No money moves and no document is issued. Said twice is a no-op;
    /// refused for a refund the order does not hold as failed
    /// (`RefundNotFailed`): one made, on its way, unknown, or made good
    /// meanwhile by a second refund at the provider, which pays the shopper
    /// twice: their word is not dropped without one.
    pub async fn mark_refund_paid_back(
        &self,
        actor: &str,
        order_id: &str,
        refund_id: &str,
        note: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let Some(note) = normalize_note(Some(note))? else {
            return Err(OrderError::PaidBackNoteMissing);
        };
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            match order.refund(refund_id) {
                Some(refund) if refund.standing == RefundStanding::Failed => {}
                Some(refund)
                    if refund
                        .paid_back
                        .as_ref()
                        .is_some_and(|paid| paid.refund_id.is_none()) =>
                {
                    return Ok(());
                }
                _ => return Err(OrderError::RefundNotFailed),
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&RefundPaidBack {
                    refund_id: refund_id.to_owned(),
                    note: note.clone(),
                    paid_back_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Records that the provider's refund `by_refund_id`, taken for a failed
    /// one made good because of its amount, was for something else, as the
    /// member `actor` says: what it made good is owed to the shopper again,
    /// and it counts as a refund of its own, with its credit note. Said
    /// twice is a no-op. Refused for one the order has not as much left to
    /// give back as (`RefundNotApart`): it can only be of the money of the
    /// refunds that failed; and while a refund is asked for
    /// (`RefundPending`), which this one would be taken for.
    pub async fn tell_refund_apart(
        &self,
        actor: &str,
        order_id: &str,
        by_refund_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let made_good: Vec<&PaidBack> = order
                .refunds_made_good_by(by_refund_id)
                .filter_map(|refund| refund.paid_back.as_ref())
                .collect();
            if made_good.is_empty() && order.refund(by_refund_id).is_some() {
                return Ok(());
            }
            if !order.may_tell_apart(by_refund_id) {
                return Err(OrderError::RefundNotApart);
            }
            if order.pending_refund.is_some() {
                return Err(OrderError::RefundPending);
            }
            let amount_cents = order
                .refunds_made_good_by(by_refund_id)
                .map(|refund| refund.amount_cents)
                .sum();
            let awaited = made_good.iter().any(|paid| paid.awaited);
            let mut write = order.write()?;
            write
                .routing_key_opt(routing_key.clone())
                .event(&RefundToldApart {
                    by_refund_id: by_refund_id.to_owned(),
                    told_apart_by: actor.to_owned(),
                })
                .event(&Refunded {
                    payment_id: order.payment.payment_id.clone(),
                    refund_id: by_refund_id.to_owned(),
                    amount_cents,
                    refunded_by: actor.to_owned(),
                });
            if awaited {
                write.event(&RefundAwaited {
                    refund_id: by_refund_id.to_owned(),
                    awaited_by: actor.to_owned(),
                });
            }
            match write.tenant(&self.tenant).commit(&self.executor).await {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Takes the telling of the merchants that the refund failed, before
    /// the mail goes out: whether this caller took it. `false` when the
    /// order does not hold that refund as failed, or the telling was taken
    /// already, by another node say.
    pub async fn claim_refund_failure_notice(
        &self,
        actor: &str,
        order_id: &str,
        refund_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let due = order.refund(refund_id).is_some_and(|refund| {
                refund.standing == RefundStanding::Failed && refund.failure_told_at.is_none()
            });
            if !due {
                return Ok(false);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&RefundFailureTold {
                    refund_id: refund_id.to_owned(),
                    told_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(true),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }
}

/// A refund as the provider holds it, to record on the order.
struct ReadRefund<'a> {
    refund_id: &'a str,
    amount_cents: u64,
    progress: &'a RefundProgress,
    /// Asked for through the host: it makes no failed refund good.
    asked_here: bool,
}

impl<E: Executor> super::Command<E> {
    /// What [`record_refund_as`](Self::record_refund_as) writes.
    async fn write_refund(
        &self,
        actor: &str,
        order_id: &str,
        refund: ReadRefund<'_>,
        routing_key: Option<String>,
    ) -> Result<bool, OrderError> {
        let ReadRefund {
            refund_id,
            amount_cents,
            progress,
            asked_here,
        } = refund;
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let own = order.refund(refund_id);
            let mut write = order.write()?;
            write.routing_key_opt(routing_key.clone());
            let awaited = RefundAwaited {
                refund_id: refund_id.to_owned(),
                awaited_by: actor.to_owned(),
            };
            let failed = |refund_id: &str, reason: &Option<String>, amount_cents| RefundFailed {
                refund_id: refund_id.to_owned(),
                amount_cents,
                reason: reason.clone(),
                failed_by: actor.to_owned(),
            };
            if !order.knows_refund(refund_id) {
                // One refused from its first word gave nothing back: it
                // makes nothing good.
                let read = match progress {
                    _ if asked_here => RefundRead {
                        own_cents: amount_cents,
                        ..RefundRead::default()
                    },
                    RefundProgress::Failed { .. } => RefundRead {
                        own_cents: amount_cents,
                        ..RefundRead::default()
                    },
                    _ => order.read_refund(amount_cents),
                };
                for original in &read.makes_good {
                    write.event(&RefundMadeGood {
                        refund_id: original.clone(),
                        by_refund_id: refund_id.to_owned(),
                        made_good_by: actor.to_owned(),
                    });
                }
                if read.own_cents > 0 || read.makes_good.is_empty() {
                    write.event(&Refunded {
                        payment_id: order.payment.payment_id.clone(),
                        refund_id: refund_id.to_owned(),
                        amount_cents: read.own_cents,
                        refunded_by: actor.to_owned(),
                    });
                }
                match progress {
                    RefundProgress::Made => {}
                    RefundProgress::Awaited => {
                        write.event(&awaited);
                    }
                    RefundProgress::Failed { reason } => {
                        write.event(&failed(refund_id, reason, amount_cents));
                    }
                }
            } else {
                // One it knows, whether as a refund of its own, as a second
                // one that makes failed ones good, or as both at once.
                let waits = own.is_some_and(|own| own.standing == RefundStanding::Awaited)
                    || order
                        .refunds_made_good_by(refund_id)
                        .any(|good| good.paid_back.as_ref().is_some_and(|paid| paid.awaited));
                match progress {
                    RefundProgress::Made if waits => {
                        write.event(&RefundConfirmed {
                            refund_id: refund_id.to_owned(),
                            confirmed_by: actor.to_owned(),
                        });
                    }
                    RefundProgress::Failed { reason } => {
                        let stood = own.filter(|own| {
                            matches!(own.standing, RefundStanding::Awaited | RefundStanding::Made)
                        });
                        // What it made good is owed again.
                        let fallen: Vec<&OrderRefund> = stood
                            .into_iter()
                            .chain(order.refunds_made_good_by(refund_id))
                            .collect();
                        if fallen.is_empty() {
                            return Ok(false);
                        }
                        for refund in fallen {
                            write.event(&failed(&refund.refund_id, reason, refund.amount_cents));
                        }
                    }
                    RefundProgress::Made | RefundProgress::Awaited => return Ok(false),
                }
            }
            match write.tenant(&self.tenant).commit(&self.executor).await {
                Ok(_) => return Ok(true),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }
}
