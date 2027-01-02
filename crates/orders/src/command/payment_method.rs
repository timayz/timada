use evento::{Executor, ProjectionAggregate, WriteError};

use crate::aggregator::{MethodsRead, PaymentsDisabled, PaymentsEnabled};
use crate::error::OrderError;
use crate::value_object::payment_method_id;

/// What a shopper's browser needs to show the payment form before a payment
/// is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaymentSetup {
    /// `stripe`.
    pub provider: String,
    pub publishable_key: String,
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// How the tenant's shoppers pay, `None` while it takes no payments.
    pub async fn payment_setup(&self) -> anyhow::Result<Option<PaymentSetup>> {
        Ok(self
            .load_payment_method()
            .await?
            .and_then(|state| state.setup))
    }

    /// Brings the payment method in step with the merchant's account:
    /// `None` stops it. Already so is a no-op, so every node may tell it,
    /// and two telling it the same thing at once (the settings page and the
    /// subscription that follows it) both succeed: the one whose write lost
    /// the race reads what the other wrote and finds nothing left to do. A
    /// different setup written in between is still a conflict.
    pub async fn set_payment_method(
        &self,
        actor: &str,
        setup: Option<PaymentSetup>,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let state = self.load_payment_method().await?;
        let current = state.as_ref().and_then(|state| state.setup.clone());
        if current == setup {
            return Ok(());
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(payment_method_id());
                write.original_version(0);
                write
            }
        };
        write.routing_key_opt(routing_key);
        match &setup {
            Some(setup) => write.event(&PaymentsEnabled {
                provider: setup.provider.clone(),
                publishable_key: setup.publishable_key.clone(),
                enabled_by: actor.to_owned(),
            }),
            None => write.event(&PaymentsDisabled {
                disabled_by: actor.to_owned(),
            }),
        };
        match write.tenant(&self.tenant).commit(&self.executor).await {
            Ok(_) => Ok(()),
            Err(WriteError::InvalidOriginalVersion) if self.payment_setup().await? == setup => {
                Ok(())
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Records what the merchant's account at the provider offers, as just
    /// read from it at `now` (unix seconds): `methods` as the provider
    /// names them, in any order, each once. The same as the reading before
    /// is written again only once that one is
    /// [`PAYMENT_OFFER_SAME_SECS`](crate::PAYMENT_OFFER_SAME_SECS) old: a
    /// page read often does not fill the stream, and what is read keeps a
    /// date a day old at most. Two readings written at once both succeed:
    /// the one that lost the race found the account the same a moment ago.
    pub async fn record_payment_offer(
        &self,
        actor: &str,
        methods: &[String],
        now: u64,
        routing_key: Option<String>,
    ) -> Result<(), OrderError> {
        let mut methods: Vec<String> = methods
            .iter()
            .map(|method| method.trim().to_ascii_lowercase())
            .filter(|method| !method.is_empty())
            .collect();
        methods.sort();
        methods.dedup();
        let state = self.load_payment_offer().await?;
        if state.as_ref().is_some_and(|state| {
            state.methods == methods
                && now.saturating_sub(state.read_at) < crate::PAYMENT_OFFER_SAME_SECS
        }) {
            return Ok(());
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(crate::payment_offer_id());
                write.original_version(0);
                write
            }
        };
        write.routing_key_opt(routing_key);
        write.event(&MethodsRead {
            methods,
            read_by: actor.to_owned(),
        });
        match write.tenant(&self.tenant).commit(&self.executor).await {
            Ok(_) | Err(WriteError::InvalidOriginalVersion) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}
