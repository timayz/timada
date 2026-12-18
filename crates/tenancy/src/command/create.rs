use evento::Executor;
use ulid::Ulid;

use crate::aggregator::{AliexpressPricingSet, Created, MemberGranted};
use crate::error::TenancyError;
use crate::value_object::{Pricing, ROLE_OWNER, normalize_name, slugify, suffixed_slug};

use super::{Command, TenantState};

/// Tries at the plain slug, then with fresh random suffixes.
const SLUG_ATTEMPTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateTenant {
    /// The display name; the URL handle (slug) derives from it.
    pub name: String,
    /// The signed-in user creating the tenant; becomes its owner.
    pub owner_user_id: String,
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Derives the slug from the name (`Acme Shop` → `acme-shop`; a taken one
    /// gets a short random suffix, `acme-shop-k3x9p`), claims it, then creates
    /// the tenant with its owner and the default price rule in one commit. A
    /// creation that fails keeps the claim, as its write may land yet (the
    /// store could not tell): a claim whose tenant never got written is taken
    /// over once it is no longer fresh.
    pub async fn create_tenant(
        &self,
        cmd: CreateTenant,
        routing_key: Option<String>,
    ) -> Result<TenantState, TenancyError> {
        self.create_tenant_under_opt(&Ulid::generate().to_string(), cmd, routing_key)
            .await
    }

    /// [`create_tenant`](Self::create_tenant) under an id its maker chose,
    /// fresh to them: asked for again with the same id, the tenant is made
    /// once and given back as it stands. What a saga that may be delivered
    /// twice creates a shop with.
    pub async fn create_tenant_under(
        &self,
        tenant_id: &str,
        cmd: CreateTenant,
        routing_key: Option<String>,
    ) -> Result<TenantState, TenancyError> {
        let name = normalize_name(&cmd.name)?;
        if let Some(made) = self.load_tenant(tenant_id).await? {
            return Ok(made);
        }

        let base = slugify(&name);
        let mut slug = base.clone();
        for attempt in 0..SLUG_ATTEMPTS {
            match self
                .claim_slug(&slug, tenant_id, &cmd.owner_user_id, routing_key.clone())
                .await
            {
                Ok(()) => break,
                Err(TenancyError::SlugTaken) if attempt + 1 < SLUG_ATTEMPTS => {
                    slug = suffixed_slug(&base);
                }
                Err(err) => return Err(err),
            }
        }

        let made = evento::append(tenant_id)
            .original_version(0)
            .routing_key_opt(routing_key)
            .requested_by(cmd.owner_user_id.clone())
            .event(&Created {
                slug,
                name,
                created_by: cmd.owner_user_id.clone(),
            })
            .event(&MemberGranted {
                user_id: cmd.owner_user_id.clone(),
                role: ROLE_OWNER.to_owned(),
            })
            .event(&AliexpressPricingSet {
                pricing: Some(Pricing::default()),
                set_by: cmd.owner_user_id,
            })
            .commit(&self.0)
            .await;
        match made {
            // Another delivery made it between the look and the write.
            Ok(_) | Err(evento::WriteError::InvalidOriginalVersion) => {}
            Err(err) => return Err(err.into()),
        }

        self.load_tenant(tenant_id)
            .await?
            .ok_or(TenancyError::NotFound)
    }
}

impl<E: Executor> Command<E> {
    /// The tenant, or `NotFound`.
    pub(crate) async fn require_tenant(
        &self,
        tenant_id: &str,
    ) -> Result<TenantState, TenancyError> {
        self.load_tenant(tenant_id)
            .await?
            .ok_or(TenancyError::NotFound)
    }

    /// The tenant, or `NotFound`; `Suspended` or `Closing` while it is
    /// offline. Every change a member makes starts here: a tenant that is
    /// suspended, or waiting to be deleted, is read-only.
    pub(crate) async fn require_active(
        &self,
        tenant_id: &str,
    ) -> Result<TenantState, TenancyError> {
        let tenant = self.require_tenant(tenant_id).await?;
        if tenant.is_suspended() {
            return Err(TenancyError::Suspended);
        }
        if tenant.is_closing() {
            return Err(TenancyError::Closing);
        }
        Ok(tenant)
    }
}
