use evento::ProjectionAggregate;
use evento::{Executor, WriteError};
use timada_core::claim::claim_is_fresh;

use crate::aggregator::Claimed;
use crate::error::TenancyError;
use crate::value_object::tenant_slug_id;

use super::{Command, TenantSlugState};

/// How many times a claim reads the entry again after losing a race for
/// it.
const CLAIM_ATTEMPTS: usize = 3;

impl<E: Executor> Command<E> {
    /// Points a normalized slug at `tenant_id`, for `claimer` (the account
    /// behind the claim). The entry is created, or taken over when it is
    /// free, already the tenant's, or let go: its tenant was deleted and
    /// leaves the address to the claimer
    /// ([`TenantState::leaves_slug_to`](super::TenantState::leaves_slug_to)),
    /// or the claim is no longer fresh and its tenant never got written or
    /// does not answer at the slug (a node died between the claim and the
    /// tenant's write, or the tenant left the address long enough ago).
    /// Fails when another tenant holds it, or wins the race for it.
    pub(crate) async fn claim_slug(
        &self,
        slug: &str,
        tenant_id: &str,
        claimer: &str,
        routing_key: Option<String>,
    ) -> Result<(), TenancyError> {
        let claimed = Claimed {
            tenant_id: tenant_id.to_owned(),
        };
        let created = evento::append(tenant_slug_id(slug))
            .original_version(0)
            .routing_key_opt(routing_key.clone())
            .event(&claimed)
            .commit(&self.0)
            .await;
        match created {
            Ok(_) => return Ok(()),
            Err(WriteError::InvalidOriginalVersion) => {}
            Err(err) => return Err(err.into()),
        }
        for _ in 0..CLAIM_ATTEMPTS {
            let Some(existing) = self.load_slug_index_any(slug).await? else {
                return Err(TenancyError::SlugTaken);
            };
            let free = existing.released
                || existing.tenant_id == tenant_id
                || self.slug_let_go(slug, &existing, claimer).await?;
            if !free {
                return Err(TenancyError::SlugTaken);
            }
            let taken = existing
                .write()?
                .routing_key_opt(routing_key.clone())
                .event(&claimed)
                .commit(&self.0)
                .await;
            match taken {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(TenancyError::SlugTaken)
    }

    /// Whether `claimer` may take `slug` from the claim on it. From a
    /// deleted tenant: the address it had goes to those who owned it first
    /// ([`TenantState::leaves_slug_to`](super::TenantState::leaves_slug_to)),
    /// one it had left already to anyone. Else when the claim is no longer
    /// fresh and its tenant never got written, or does not answer at the
    /// slug: it never moved there (the write after the claim failed), or
    /// left it more than
    /// [`FORMER_SLUG_KEEP_SECS`](crate::FORMER_SLUG_KEEP_SECS) ago.
    async fn slug_let_go(
        &self,
        slug: &str,
        index: &TenantSlugState,
        claimer: &str,
    ) -> anyhow::Result<bool> {
        let now = timada_core::unix_now();
        let tenant = self.load_tenant_any(&index.tenant_id).await?;
        // A deleted tenant got written: its claim is not one still
        // committing, however fresh.
        if let Some(deleted) = tenant.as_ref().filter(|tenant| tenant.is_deleted()) {
            return Ok(deleted.slug != slug || deleted.leaves_slug_to(claimer, now));
        }
        if claim_is_fresh(index.claimed_at, now) {
            return Ok(false);
        }
        Ok(tenant.is_none_or(|tenant| !tenant.answers_at(slug, now)))
    }
}
