use evento::{Executor, ProjectionAggregate};

use crate::aggregator::{Renamed, SlugChanged, TimeZoneSet};
use crate::error::TenancyError;
use crate::value_object::{PERMISSION_TENANT_MANAGE, normalize_name, normalize_slug};

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Changes the display name, and only it: the address stays
    /// ([`change_tenant_slug`](Self::change_tenant_slug) moves it). Needs
    /// `tenant:manage`; the same name is a no-op.
    pub async fn rename_tenant(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        name: &str,
        routing_key: Option<String>,
    ) -> Result<(), TenancyError> {
        let name = normalize_name(name)?;
        let tenant = self.require_active(tenant_id).await?;
        if !tenant.can(actor_user_id, PERMISSION_TENANT_MANAGE) {
            return Err(TenancyError::Forbidden);
        }
        if tenant.name == name {
            return Ok(());
        }
        tenant
            .write()?
            .routing_key_opt(routing_key)
            .event(&Renamed { name })
            .commit(&self.0)
            .await?;
        Ok(())
    }

    /// Moves the tenant to another address (its slug), under the rules of a
    /// slug, and gives it back normalized. Needs `tenant:manage`; the same
    /// address is a no-op, one another tenant holds is refused. The address
    /// it leaves keeps leading to it for
    /// [`FORMER_SLUG_KEEP_SECS`](crate::FORMER_SLUG_KEEP_SECS)
    /// ([`load_tenant_by_slug`](Self::load_tenant_by_slug)), and it may move
    /// back to it at any time.
    ///
    /// The address is claimed, then the tenant moved. A move that fails
    /// keeps the claim, as its write may land yet: a claim the tenant never
    /// moved to is taken over once it is no longer fresh.
    pub async fn change_tenant_slug(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        slug: &str,
        routing_key: Option<String>,
    ) -> Result<String, TenancyError> {
        let slug = normalize_slug(slug)?;
        let tenant = self.require_active(tenant_id).await?;
        if !tenant.can(actor_user_id, PERMISSION_TENANT_MANAGE) {
            return Err(TenancyError::Forbidden);
        }
        if tenant.slug == slug {
            return Ok(slug);
        }
        self.claim_slug(&slug, tenant_id, actor_user_id, routing_key.clone())
            .await?;
        tenant
            .write()?
            .routing_key_opt(routing_key)
            .event(&SlugChanged {
                slug: slug.clone(),
                changed_by: actor_user_id.to_owned(),
            })
            .commit(&self.0)
            .await?;
        Ok(slug)
    }

    /// Sets where the shop lives (an IANA name). Needs `tenant:manage`; the
    /// same zone is a no-op.
    pub async fn set_time_zone(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        time_zone: &str,
        routing_key: Option<String>,
    ) -> Result<(), TenancyError> {
        let time_zone = timada_core::time_zone(time_zone).ok_or(TenancyError::InvalidTimeZone)?;
        let tenant = self.require_active(tenant_id).await?;
        if !tenant.can(actor_user_id, PERMISSION_TENANT_MANAGE) {
            return Err(TenancyError::Forbidden);
        }
        if tenant.time_zone.as_deref() == Some(time_zone.as_str()) {
            return Ok(());
        }
        tenant
            .write()?
            .routing_key_opt(routing_key)
            .event(&TimeZoneSet {
                time_zone,
                set_by: actor_user_id.to_owned(),
            })
            .commit(&self.0)
            .await?;
        Ok(())
    }
}
