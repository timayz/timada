use evento::{Executor, ProjectionAggregate, WriteError};
use timada_catalog::MAX_AMOUNT_CENTS;
use ulid::Ulid;

use crate::aggregator::{
    AmountSetByHand, AmountWorkedOut, Archived, Created, Deactivated, Reactivated,
};
use crate::error::DiscountError;
use crate::value_object::{
    DiscountValue, MAX_PERCENT_BPS, MAX_USES, WorkedAmount, normalize_code, normalize_currency,
};

use super::DiscountState;

/// What a merchant gives to create a discount.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateDiscount {
    /// Normalized here: case does not matter.
    pub code: String,
    pub value: DiscountValue,
    /// Unix seconds; `None` is from now on.
    pub starts_at: Option<u64>,
    /// Unix seconds, excluded; `None` is no end.
    pub ends_at: Option<u64>,
    /// `None` is no limit.
    pub max_uses: Option<u32>,
    pub once_per_email: bool,
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Creates an active discount: claims its code, then appends `Created`.
    /// A creation that fails keeps the claim, as its write may land yet (the
    /// store could not tell): a claim whose discount never got written is
    /// taken over once it is no longer fresh.
    pub async fn create_discount(
        &self,
        actor: &str,
        cmd: CreateDiscount,
        routing_key: Option<String>,
    ) -> Result<DiscountState, DiscountError> {
        self.create_discount_as(actor, &Ulid::generate().to_string(), cmd, routing_key)
            .await
    }

    /// Creates a discount under an id of the caller's (one derived from
    /// what it is for), so asking again gives the same discount: created
    /// already, it is returned as it is.
    pub async fn create_discount_with_id(
        &self,
        actor: &str,
        discount_id: &str,
        cmd: CreateDiscount,
        routing_key: Option<String>,
    ) -> Result<DiscountState, DiscountError> {
        if let Some(existing) = self.load_discount(discount_id).await? {
            return Ok(existing);
        }
        self.create_discount_as(actor, discount_id, cmd, routing_key)
            .await
    }

    /// Stops shoppers from using it; already inactive is a no-op. A checkout
    /// that already holds a use keeps it.
    pub async fn deactivate_discount(
        &self,
        actor: &str,
        discount_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), DiscountError> {
        let discount = self.require_editable(discount_id).await?;
        if discount.status == super::DiscountStatus::Inactive {
            return Ok(());
        }
        discount
            .write()?
            .routing_key_opt(routing_key)
            .event(&Deactivated {
                deactivated_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Lets shoppers use it again; already active is a no-op.
    pub async fn reactivate_discount(
        &self,
        actor: &str,
        discount_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), DiscountError> {
        let discount = self.require_editable(discount_id).await?;
        if discount.status == super::DiscountStatus::Active {
            return Ok(());
        }
        discount
            .write()?
            .routing_key_opt(routing_key)
            .event(&Reactivated {
                reactivated_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Retires the discount for good. Its code is free to any claim at once,
    /// and the release subscription frees its entry. Already archived is a
    /// no-op.
    pub async fn archive_discount(
        &self,
        actor: &str,
        discount_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), DiscountError> {
        let discount = match self.require_editable(discount_id).await {
            Ok(discount) => discount,
            Err(DiscountError::Archived) => return Ok(()),
            Err(err) => return Err(err),
        };
        discount
            .write()?
            .routing_key_opt(routing_key)
            .event(&Archived {
                archived_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Keeps what a fixed amount is worth in another currency, as worked
    /// out from it at a day's rate. Once only: an amount worked out for the
    /// currency already stands, since a discount's own amount never
    /// changes. `false` when nothing was written: no such discount, an
    /// archived one, a percentage, its own currency, or one worked out
    /// already.
    pub async fn keep_worked_amount(
        &self,
        actor: &str,
        discount_id: &str,
        worked: WorkedAmount,
        routing_key: Option<String>,
    ) -> Result<bool, DiscountError> {
        let Some(discount) = self.load_discount(discount_id).await? else {
            return Ok(false);
        };
        let currency = normalize_currency(&worked.currency)?;
        if discount.is_archived()
            || discount.currency().is_none_or(|own| own == currency)
            || discount
                .amount_in(&currency)
                .is_some_and(|held| held.worked.is_some())
        {
            return Ok(false);
        }
        if worked.amount_cents == 0 || worked.amount_cents > MAX_AMOUNT_CENTS {
            return Err(DiscountError::InvalidAmount);
        }
        discount
            .write()?
            .routing_key_opt(routing_key)
            .event(&AmountWorkedOut {
                currency,
                amount_cents: worked.amount_cents,
                rate_micros: worked.rate_micros,
                rate_day: worked.rate_day,
                worked_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(true)
    }

    /// Sets what a fixed amount is worth in another currency, which stands
    /// before the one worked out; `None` goes back to that one. Refused for
    /// a percentage, which is the same in every currency, and for the
    /// discount's own currency.
    pub async fn set_discount_amount(
        &self,
        actor: &str,
        discount_id: &str,
        currency: &str,
        amount_cents: Option<u64>,
        routing_key: Option<String>,
    ) -> Result<(), DiscountError> {
        let discount = self.require_editable(discount_id).await?;
        let own = discount.currency().ok_or(DiscountError::NotAnAmount)?;
        let currency = normalize_currency(currency)?;
        if own == currency {
            return Err(DiscountError::OwnCurrency);
        }
        if amount_cents.is_some_and(|cents| cents == 0 || cents > MAX_AMOUNT_CENTS) {
            return Err(DiscountError::InvalidAmount);
        }
        if discount.amount_in(&currency).and_then(|held| held.by_hand) == amount_cents {
            return Ok(());
        }
        discount
            .write()?
            .routing_key_opt(routing_key)
            .event(&AmountSetByHand {
                currency,
                amount_cents,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }
}

impl<E: Executor> super::Command<E> {
    /// Claims the code for `discount_id`, then appends `Created`; a
    /// discount created at the same moment under the same id is returned.
    async fn create_discount_as(
        &self,
        actor: &str,
        discount_id: &str,
        cmd: CreateDiscount,
        routing_key: Option<String>,
    ) -> Result<DiscountState, DiscountError> {
        let code = normalize_code(&cmd.code)?;
        let (percent_bps, amount_cents, currency) = match cmd.value {
            DiscountValue::Percent(bps) if (1..=MAX_PERCENT_BPS).contains(&bps) => {
                (Some(bps), None, None)
            }
            DiscountValue::Percent(_) => return Err(DiscountError::InvalidPercent),
            DiscountValue::Amount { cents, currency } => {
                if cents == 0 || cents > MAX_AMOUNT_CENTS {
                    return Err(DiscountError::InvalidAmount);
                }
                (None, Some(cents), Some(normalize_currency(&currency)?))
            }
        };
        if let (Some(start), Some(end)) = (cmd.starts_at, cmd.ends_at)
            && end <= start
        {
            return Err(DiscountError::InvalidWindow);
        }
        if cmd.max_uses.is_some_and(|max| max == 0 || max > MAX_USES) {
            return Err(DiscountError::InvalidMaxUses);
        }

        self.claim_code(&code, discount_id, routing_key.clone())
            .await?;
        let created = evento::append(discount_id)
            .original_version(0)
            .routing_key_opt(routing_key)
            .event(&Created {
                code,
                percent_bps,
                amount_cents,
                currency,
                starts_at: cmd.starts_at,
                ends_at: cmd.ends_at,
                max_uses: cmd.max_uses,
                once_per_email: cmd.once_per_email,
                created_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await;
        if let Err(WriteError::InvalidOriginalVersion) = created
            && let Some(existing) = self.load_discount(discount_id).await?
        {
            return Ok(existing);
        }
        created?;

        self.load_discount(discount_id)
            .await?
            .ok_or(DiscountError::NotFound)
    }
}
