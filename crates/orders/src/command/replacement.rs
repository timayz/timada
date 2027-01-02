//! Goods the supplier no longer has: the shopper is offered other products
//! of the shop in their place, or their money back for them, and the order
//! follows their answer.
//!
//! A replacement is a change to the order, not another order: its payment
//! is the one the shopper's card holds, taken once and for what the order
//! is then worth, so a cheaper product leaves the difference on the card
//! and a dearer one is sent at the price paid. While the money is only
//! held and the supplier has no order
//! ([`may_replace`](OrderState::may_replace)), nothing was bought, nothing
//! taken, no invoice issued, and the invoice, when it comes, names what was
//! sent.
//!
//! Once the money is taken (the supplier took the order, then closed it),
//! the order stays worth what was charged and its invoice stands
//! ([`replaces_paid`](OrderState::replaces_paid)): what the shopper is
//! owed back, the difference for a cheaper product or what the goods were
//! charged when they take none, is asked for as a refund in the write that
//! records their answer (`RefundRequested`, settled like any refund, with
//! its credit note), and the documents that name what was sent are the
//! host's to issue from the answer.

use evento::{Executor, ProjectionAggregate, WriteError};

use crate::aggregator::{
    CancellationRequested, LineUnfilled, RefundRequested, ReplacementAccepted, ReplacementDeclined,
    ReplacementOffered, ReplacementWithdrawn,
};
use crate::error::OrderError;
use crate::value_object::{
    MAX_REASON_LEN, MAX_REPLACEMENT_CHOICES, MISSING_GOODS_REASON, NOT_ORDERED_REASON,
    REPLACEMENT_REFUND_REASON, REPLACEMENT_UNANSWERED_REASON, ReplacementChoice,
    UNSENT_GOODS_REASON,
};

use super::{CancelPath, OrderState, Unsent};

/// How many times a write to an order is tried again when another one
/// landed at the same moment.
const ORDER_WRITE_ATTEMPTS: usize = 3;

/// What a shopper taking their money back for goods came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Declined {
    /// The goods left the order, which goes on with the others: worth that
    /// much less while its money is only held, and, once it is taken,
    /// with what they were charged asked for as a refund.
    Dropped,
    /// They were all of it: the order is being cancelled, and this is what
    /// its cancellation still needs.
    Cancelling(CancelPath),
}

impl OrderState {
    /// Why `choices` cannot be offered in place of the lines of that
    /// product and variant at `now` (unix seconds), to be answered before
    /// `answer_before`, if anything.
    fn replacement_refusal(
        &self,
        product_id: &str,
        variant_id: Option<&str>,
        choices: &[ReplacementChoice],
        now: u64,
        answer_before: u64,
    ) -> Result<(), OrderError> {
        if !self.may_replace() {
            return Err(OrderError::NotReplaceable);
        }
        if !self
            .lines
            .iter()
            .any(|line| line.product_id == product_id && line.variant_id.as_deref() == variant_id)
        {
            return Err(OrderError::LineNotFound);
        }
        if choices.is_empty() || choices.len() > MAX_REPLACEMENT_CHOICES {
            return Err(OrderError::InvalidReplacement);
        }
        for (n, choice) in choices.iter().enumerate() {
            let named = !choice.product_id.is_empty() && !choice.name.trim().is_empty();
            // Not what went, and not twice.
            let other = !choice.is(product_id, variant_id)
                && !choices[..n]
                    .iter()
                    .any(|earlier| earlier.is(&choice.product_id, choice.variant_id.as_deref()));
            if !named || !other || choice.unit_amount_cents == 0 {
                return Err(OrderError::InvalidReplacement);
            }
        }
        // Time for the shopper to answer, then for the goods to be bought.
        if now >= answer_before {
            return Err(OrderError::HoldExpiring);
        }
        Ok(())
    }

    /// The refund the answer to the offer for those goods asks for, in the
    /// write that records it: what a paid order owes the shopper back
    /// ([`replacement_back_cents`](Self::replacement_back_cents)), under a
    /// key of its own so that asking the provider twice refunds once.
    /// `None` when nothing is owed; refused while another refund is on its
    /// way (`RefundPending`), as an order settles one at a time.
    fn replacement_refund(
        &self,
        actor: &str,
        product_id: &str,
        variant_id: Option<&str>,
        choice: Option<&ReplacementChoice>,
    ) -> Result<Option<RefundRequested>, OrderError> {
        let amount_cents = self.replacement_back_cents(product_id, variant_id, choice);
        if amount_cents == 0 {
            return Ok(None);
        }
        if self.pending_refund.is_some() {
            return Err(OrderError::RefundPending);
        }
        Ok(Some(RefundRequested {
            payment_id: self.payment.payment_id.clone(),
            amount_cents,
            idempotency_key: format!("timada-refund-{}-{}", self.id, self.refund_ids.len() + 1),
            requested_by: actor.to_owned(),
        }))
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Records that `supplier` cannot fill the lines of that product and
    /// variant, and why. A no-op for an order that is not one to replace
    /// goods in, for goods it does not hold, and when the same is recorded
    /// already.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_unfilled_line(
        &self,
        actor: &str,
        order_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        supplier: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let held = order.lines.iter().any(|line| {
                line.product_id == product_id && line.variant_id.as_deref() == variant_id
            });
            let known = order.unfilled.iter().any(|line| {
                line.product_id == product_id
                    && line.variant_id.as_deref() == variant_id
                    && line.reason == reason
            });
            if !order.may_replace() || !held || known {
                return Ok(());
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&LineUnfilled {
                    product_id: product_id.to_owned(),
                    variant_id: variant_id.map(str::to_owned),
                    supplier: supplier.to_owned(),
                    reason: reason.clone(),
                    found_by: actor.to_owned(),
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

    /// Offers the shopper `choices` (one to three other products of the
    /// shop, as it sells them now, in the order's currency) in place of the lines
    /// of that product and variant, or their money back for them: returns
    /// the unix seconds their answer is due before. That is a day before
    /// the hold on their card lapses while the money is only held, and
    /// `answer_secs` from `now` once it is taken (the time the shop gives).
    /// Offered again, the latest stands. Refused unless goods may still be
    /// replaced (`NotReplaceable`), for goods the order does not hold
    /// (`LineNotFound`), for choices that are none, too many, the goods
    /// themselves or twice the same (`InvalidReplacement`), and when the
    /// hold lapses too soon to wait for an answer (`HoldExpiring`).
    #[allow(clippy::too_many_arguments)]
    pub async fn offer_replacement(
        &self,
        actor: &str,
        order_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        choices: Vec<ReplacementChoice>,
        now: u64,
        answer_secs: u64,
        routing_key: Option<String>,
    ) -> Result<u64, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let answer_before = order.replacement_answer_before(now, answer_secs);
            order.replacement_refusal(product_id, variant_id, &choices, now, answer_before)?;
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&ReplacementOffered {
                    product_id: product_id.to_owned(),
                    variant_id: variant_id.map(str::to_owned),
                    choices: choices.clone(),
                    answer_before,
                    offered_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(answer_before),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// Takes back the offer standing for the lines of that product and
    /// variant, before the shopper answered; none standing is a no-op.
    pub async fn withdraw_replacement(
        &self,
        actor: &str,
        order_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if order.replacement_offer(product_id, variant_id).is_none() {
                return Ok(());
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&ReplacementWithdrawn {
                    product_id: product_id.to_owned(),
                    variant_id: variant_id.map(str::to_owned),
                    withdrawn_by: actor.to_owned(),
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

    /// The offer for the lines of that product and variant is answered with
    /// one of its choices (`choice_product_id`, `choice_variant_id`): it is
    /// sent in their place, and the order is worth what it then holds. On
    /// an order whose money was taken, it is sent at the price paid and
    /// the difference for a cheaper one is asked for as a refund in the
    /// same write (settled by [`record_refund`](Self::record_refund)).
    /// Answered already with that choice is a no-op. Refused when no offer
    /// stands or it does not hold that choice (`NoReplacementOffered`),
    /// past the time to answer (`ReplacementExpired`), once goods may no
    /// longer be replaced (`NotReplaceable`), and while another refund of
    /// the order is on its way (`RefundPending`).
    #[allow(clippy::too_many_arguments)]
    pub async fn accept_replacement(
        &self,
        actor: &str,
        order_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        choice_product_id: &str,
        choice_variant_id: Option<&str>,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let Some(offer) = order.replacement_offer(product_id, variant_id) else {
                // Told twice: the answer stands.
                let answered = order.replacements.iter().any(|answer| {
                    answer.product_id == product_id
                        && answer.variant_id.as_deref() == variant_id
                        && answer
                            .accepted
                            .as_ref()
                            .is_some_and(|taken| taken.is(choice_product_id, choice_variant_id))
                });
                return if answered {
                    Ok(())
                } else {
                    Err(OrderError::NoReplacementOffered)
                };
            };
            let Some(choice) = offer
                .choices
                .iter()
                .find(|choice| choice.is(choice_product_id, choice_variant_id))
                .cloned()
            else {
                return Err(OrderError::NoReplacementOffered);
            };
            if !order.may_replace() {
                return Err(OrderError::NotReplaceable);
            }
            if now >= offer.answer_before {
                return Err(OrderError::ReplacementExpired);
            }
            let refund = order.replacement_refund(actor, product_id, variant_id, Some(&choice))?;
            let mut write = order.write()?;
            write
                .routing_key_opt(routing_key.clone())
                .event(&ReplacementAccepted {
                    product_id: product_id.to_owned(),
                    variant_id: variant_id.map(str::to_owned),
                    choice,
                    accepted_by: actor.to_owned(),
                });
            if let Some(refund) = &refund {
                write.event(refund);
            }
            let written = write.tenant(&self.tenant).commit(&self.executor).await;
            match written {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// The offer for the lines of that product and variant is answered with
    /// the money back: they leave the order ([`Declined::Dropped`]), or,
    /// being all of it, the order is to be cancelled
    /// ([`Declined::Cancelling`], with what its cancellation still needs:
    /// the hold given back, or what was taken refunded). On an order whose
    /// money was taken, what the goods were charged is asked for as a
    /// refund in the same write. Refused like
    /// [`accept_replacement`](Self::accept_replacement).
    pub async fn decline_replacement(
        &self,
        actor: &str,
        order_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<Declined, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let Some(offer) = order.replacement_offer(product_id, variant_id) else {
                // Told twice: the answer stands, and so does what it began.
                let answered = order.replacements.iter().any(|answer| {
                    answer.product_id == product_id
                        && answer.variant_id.as_deref() == variant_id
                        && answer.accepted.is_none()
                });
                if !answered {
                    return Err(OrderError::NoReplacementOffered);
                }
                return Ok(
                    if order.pending_cancellation.is_some()
                        || order.status == super::OrderStatus::Cancelled
                    {
                        Declined::Cancelling(order.cancel_path())
                    } else {
                        Declined::Dropped
                    },
                );
            };
            if !order.may_replace() {
                return Err(OrderError::NotReplaceable);
            }
            if now >= offer.answer_before {
                return Err(OrderError::ReplacementExpired);
            }
            let whole = order.is_only(product_id, variant_id);
            let path = order.cancel_path();
            let refund = order.replacement_refund(actor, product_id, variant_id, None)?;
            let declined = ReplacementDeclined {
                product_id: product_id.to_owned(),
                variant_id: variant_id.map(str::to_owned),
                declined_by: actor.to_owned(),
            };
            let mut write = order.write()?;
            write.routing_key_opt(routing_key.clone()).event(&declined);
            if whole {
                write.event(&CancellationRequested {
                    reason: REPLACEMENT_REFUND_REASON.to_owned(),
                    requested_by: actor.to_owned(),
                });
            } else if let Some(refund) = &refund {
                write.event(refund);
            }
            let written = write.tenant(&self.tenant).commit(&self.executor).await;
            match written {
                Ok(_) if whole => return Ok(Declined::Cancelling(path)),
                Ok(_) => return Ok(Declined::Dropped),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// The goods of that product and variant, told missing with nothing
    /// offered in their place, are taken out of the order by a member:
    /// settled as a shopper taking their money back for them would have,
    /// when the shop has nothing to send instead or chooses to offer
    /// nothing. Told twice, the first stands. Refused for goods nobody said
    /// were missing (`LineNotFound`), while an offer stands for them
    /// (`ReplacementPending`: it is answered, or taken back first), once
    /// goods may no longer be replaced (`NotReplaceable`), and while
    /// another refund of the order is on its way (`RefundPending`).
    pub async fn refund_missing(
        &self,
        actor: &str,
        order_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        routing_key: Option<String>,
    ) -> Result<Declined, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            if order.replacement_offer(product_id, variant_id).is_some() {
                return Err(OrderError::ReplacementPending);
            }
            let missing = order.unfilled.iter().any(|line| {
                line.product_id == product_id && line.variant_id.as_deref() == variant_id
            });
            if !missing {
                // Told twice: they left the order already.
                let answered = order.replacements.iter().any(|answer| {
                    answer.product_id == product_id
                        && answer.variant_id.as_deref() == variant_id
                        && answer.accepted.is_none()
                });
                if !answered {
                    return Err(OrderError::LineNotFound);
                }
                return Ok(
                    if order.pending_cancellation.is_some()
                        || order.status == super::OrderStatus::Cancelled
                    {
                        Declined::Cancelling(order.cancel_path())
                    } else {
                        Declined::Dropped
                    },
                );
            }
            if !order.may_replace() {
                return Err(OrderError::NotReplaceable);
            }
            let whole = order.is_only(product_id, variant_id);
            let path = order.cancel_path();
            let refund = order.replacement_refund(actor, product_id, variant_id, None)?;
            let mut write = order.write()?;
            write
                .routing_key_opt(routing_key.clone())
                .event(&ReplacementDeclined {
                    product_id: product_id.to_owned(),
                    variant_id: variant_id.map(str::to_owned),
                    declined_by: actor.to_owned(),
                });
            if whole {
                write.event(&CancellationRequested {
                    reason: MISSING_GOODS_REASON.to_owned(),
                    requested_by: actor.to_owned(),
                });
            } else if let Some(refund) = &refund {
                write.event(refund);
            }
            let written = write.tenant(&self.tenant).commit(&self.executor).await;
            match written {
                Ok(_) if whole => return Ok(Declined::Cancelling(path)),
                Ok(_) => return Ok(Declined::Dropped),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// The time to answer the offer for the lines of that product and
    /// variant is over at `now`, on an order whose money was taken: the
    /// goods are settled as if the shopper had taken their money back for
    /// them, and the rest of the order goes on. What it came to, or `None`
    /// when there is nothing to settle so: no offer stands, its time is
    /// not over, or the order is not one whose money was taken (an order
    /// whose money is only held is cancelled whole when nobody answers,
    /// its hold lapsing: the host's to ask for). Refused while another
    /// refund of the order is on its way (`RefundPending`): asked again
    /// once that one is settled.
    pub async fn expire_replacement(
        &self,
        actor: &str,
        order_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<Option<Declined>, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let overdue = order
                .replacement_offer(product_id, variant_id)
                .is_some_and(|offer| now >= offer.answer_before);
            if !overdue || !order.replaces_paid() || !order.may_replace() {
                return Ok(None);
            }
            let whole = order.is_only(product_id, variant_id);
            let path = order.cancel_path();
            let refund = order.replacement_refund(actor, product_id, variant_id, None)?;
            let mut write = order.write()?;
            write
                .routing_key_opt(routing_key.clone())
                .event(&ReplacementDeclined {
                    product_id: product_id.to_owned(),
                    variant_id: variant_id.map(str::to_owned),
                    declined_by: actor.to_owned(),
                });
            if whole {
                write.event(&CancellationRequested {
                    reason: REPLACEMENT_UNANSWERED_REASON.to_owned(),
                    requested_by: actor.to_owned(),
                });
            } else if let Some(refund) = &refund {
                write.event(refund);
            }
            let written = write.tenant(&self.tenant).commit(&self.executor).await;
            match written {
                Ok(_) if whole => return Ok(Some(Declined::Cancelling(path))),
                Ok(_) => return Ok(Some(Declined::Dropped)),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// The shop's time to offer something for the goods of that product
    /// and variant, told missing on an order whose money was taken, is over
    /// at `now` (`wait_secs` after nothing was offered for them): they are
    /// settled as if the shopper had taken their money back for them, and
    /// the rest of the order goes on. What it came to, or `None` when
    /// there is nothing to settle so: the goods are not missing, an offer
    /// stands for them (the shopper's answer is waited for instead), the
    /// time is not over, or the order is not one whose money was taken.
    /// Refused while another refund of the order is on its way
    /// (`RefundPending`): asked again once that one is settled.
    #[allow(clippy::too_many_arguments)]
    pub async fn expire_missing(
        &self,
        actor: &str,
        order_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        now: u64,
        wait_secs: u64,
        routing_key: Option<String>,
    ) -> Result<Option<Declined>, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let overdue = order.replacement_offer(product_id, variant_id).is_none()
                && order.unfilled.iter().any(|line| {
                    line.product_id == product_id
                        && line.variant_id.as_deref() == variant_id
                        && order.missing_since(line).saturating_add(wait_secs) <= now
                });
            if !overdue || !order.replaces_paid() || !order.may_replace() {
                return Ok(None);
            }
            let whole = order.is_only(product_id, variant_id);
            let path = order.cancel_path();
            let refund = order.replacement_refund(actor, product_id, variant_id, None)?;
            let mut write = order.write()?;
            write
                .routing_key_opt(routing_key.clone())
                .event(&ReplacementDeclined {
                    product_id: product_id.to_owned(),
                    variant_id: variant_id.map(str::to_owned),
                    declined_by: actor.to_owned(),
                });
            if whole {
                write.event(&CancellationRequested {
                    reason: UNSENT_GOODS_REASON.to_owned(),
                    requested_by: actor.to_owned(),
                });
            } else if let Some(refund) = &refund {
                write.event(refund);
            }
            let written = write.tenant(&self.tenant).commit(&self.executor).await;
            match written {
                Ok(_) if whole => return Ok(Some(Declined::Cancelling(path))),
                Ok(_) => return Ok(Some(Declined::Dropped)),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }

    /// The shop's time to give the order to its supplier is over at `now`
    /// (`wait_secs` after its money was taken, the supplier last said no,
    /// or the shopper last answered an offer): its cancellation is asked
    /// for, and what it still needs comes back, the money to be refunded.
    /// `None` when there is nothing to cancel so: the order does not wait
    /// for its supplier to be given it ([`Unsent::Order`]: it was placed
    /// since, left, goods of it are missing or offered), or the time is not
    /// over.
    pub async fn expire_unordered(
        &self,
        actor: &str,
        order_id: &str,
        now: u64,
        wait_secs: u64,
        routing_key: Option<String>,
    ) -> Result<Option<CancelPath>, OrderError> {
        for attempt in 1..=ORDER_WRITE_ATTEMPTS {
            let order = self.require_order(order_id).await?;
            let overdue = matches!(
                order.unsent(),
                Some((Unsent::Order, since)) if since.saturating_add(wait_secs) <= now
            );
            if !overdue {
                return Ok(None);
            }
            let written = order
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&CancellationRequested {
                    reason: NOT_ORDERED_REASON.to_owned(),
                    requested_by: actor.to_owned(),
                })
                .tenant(&self.tenant)
                .commit(&self.executor)
                .await;
            match written {
                Ok(_) => return Ok(Some(order.cancel_path())),
                Err(WriteError::InvalidOriginalVersion) if attempt < ORDER_WRITE_ATTEMPTS => {}
                Err(err) => return Err(err.into()),
            }
        }
        Err(OrderError::Write(WriteError::InvalidOriginalVersion))
    }
}
