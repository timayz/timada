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
    /// Points a normalized slug at `tenant_id`. The entry is created, or
    /// taken over when it is free, already the tenant's, or let go: the
    /// claim is no longer fresh and its tenant never got written or does not
    /// answer at the slug (a node died between the claim and the tenant's
    /// write, or the tenant left the address long enough ago). Fails when
    /// another tenant holds it, or wins the race for it.
    pub(crate) async fn claim_slug(
        &self,
        slug: &str,
        tenant_id: &str,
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
                || self.slug_let_go(slug, &existing).await?;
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

    /// Whether the claim on `slug` is no longer fresh and its tenant never
    /// got written, or does not answer at the slug: it never moved there
    /// (the write after the claim failed), or left it more than
    /// [`FORMER_SLUG_KEEP_SECS`](crate::FORMER_SLUG_KEEP_SECS) ago.
    async fn slug_let_go(&self, slug: &str, index: &TenantSlugState) -> anyhow::Result<bool> {
        let now = timada_core::unix_now();
        if claim_is_fresh(index.claimed_at, now) {
            return Ok(false);
        }
        Ok(self
            .load_tenant(&index.tenant_id)
            .await?
            .is_none_or(|tenant| !tenant.answers_at(slug, now)))
    }
}
