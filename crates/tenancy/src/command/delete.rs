//! Deleting a tenant (#925): asked for, then done later.
//!
//! A request takes the shop offline at once, as a suspension does, and the
//! shop is deleted [`DELETION_DELAY_SECS`] later unless the request is taken
//! back before. A shop that holds nothing yet is deleted at once. What a
//! shop holds lives in other contexts, which this crate cannot see: the host
//! says whether something is still open there (it refuses the request then,
//! before it gets here) and whether the shop is empty (`at_once`), as it
//! says who is an administrator.
//!
//! A deleted tenant keeps its stream, which nothing but
//! [`load_tenant_any`](super::Command::load_tenant_any) reads from then on:
//! to every page, key and job it is a tenant that never was. Its address is
//! taken over by the next claim, those who owned it first
//! ([`TenantState::leaves_slug_to`]).

use evento::{Executor, ProjectionAggregate};

use crate::aggregator::{Deleted, DeletionCancelled, DeletionRequested};
use crate::error::TenancyError;
use crate::value_object::DELETION_DELAY_SECS;

use super::{Command, TenantState};

/// What a request to delete a shop came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletionOutcome {
    /// The shop is offline and is deleted at `delete_at` (unix seconds)
    /// unless the request is taken back.
    Asked { delete_at: u64 },
    /// The shop is deleted.
    Deleted,
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// An owner asks for their shop to be deleted, typing its name
    /// (`confirm_name`) to say they mean this one. The shop goes offline
    /// and is deleted [`DELETION_DELAY_SECS`] after `now` (unix seconds);
    /// with `at_once` (the host found it empty) it is deleted now. Asked
    /// again, the first request stands, and `at_once` carries it out.
    /// Refused to anyone but an owner, and while the platform suspended the
    /// shop: what it holds is not the owner's to erase then.
    pub async fn request_tenant_deletion(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        confirm_name: &str,
        at_once: bool,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<DeletionOutcome, TenancyError> {
        let tenant = self.require_tenant(tenant_id).await?;
        if !tenant.is_owner(actor_user_id) {
            return Err(TenancyError::Forbidden);
        }
        if tenant.is_suspended() {
            return Err(TenancyError::Suspended);
        }
        self.request_deletion(
            tenant,
            actor_user_id,
            false,
            confirm_name,
            at_once,
            now,
            routing_key,
        )
        .await
    }

    /// [`request_tenant_deletion`](Self::request_tenant_deletion) for a
    /// platform administrator (`admin_user_id`; the web layer restricts it
    /// to them), suspended shop or not. Only an administrator takes such a
    /// request back.
    pub async fn request_tenant_deletion_by_platform(
        &self,
        admin_user_id: &str,
        tenant_id: &str,
        confirm_name: &str,
        at_once: bool,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<DeletionOutcome, TenancyError> {
        let tenant = self.require_tenant(tenant_id).await?;
        self.request_deletion(
            tenant,
            admin_user_id,
            true,
            confirm_name,
            at_once,
            now,
            routing_key,
        )
        .await
    }

    /// An owner takes the request back: the shop is online again, as it
    /// was. Refused when an administrator asked for the deletion
    /// (`DeletionByPlatform`), and when none is asked (`NotClosing`).
    pub async fn cancel_tenant_deletion(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), TenancyError> {
        let tenant = self.require_tenant(tenant_id).await?;
        if !tenant.is_owner(actor_user_id) {
            return Err(TenancyError::Forbidden);
        }
        let closing = tenant.closing().ok_or(TenancyError::NotClosing)?;
        if closing.by_platform {
            return Err(TenancyError::DeletionByPlatform);
        }
        self.cancel_deletion(tenant, actor_user_id, routing_key)
            .await
    }

    /// A platform administrator takes a request back, whoever asked.
    pub async fn cancel_tenant_deletion_by_platform(
        &self,
        admin_user_id: &str,
        tenant_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), TenancyError> {
        let tenant = self.require_tenant(tenant_id).await?;
        if !tenant.is_closing() {
            return Err(TenancyError::NotClosing);
        }
        self.cancel_deletion(tenant, admin_user_id, routing_key)
            .await
    }

    /// Deletes a shop whose request is due at `now` (unix seconds), in the
    /// name of `job`. Says whether it deleted it: a shop not asked to be
    /// deleted, not due yet or deleted already is left as it is, so every
    /// node may look.
    pub async fn delete_tenant_when_due(
        &self,
        tenant_id: &str,
        job: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<bool, TenancyError> {
        let Some(tenant) = self.load_tenant(tenant_id).await? else {
            return Ok(false);
        };
        if tenant.closing().is_none_or(|asked| now < asked.delete_at) {
            return Ok(false);
        }
        let deleted = tenant
            .write()?
            .routing_key_opt(routing_key)
            .event(&Deleted {
                deleted_by: job.to_owned(),
            })
            .commit(&self.0)
            .await;
        match deleted {
            Ok(_) => Ok(true),
            // Another node deleted it, or the request was taken back, between
            // the look and the write.
            Err(evento::WriteError::InvalidOriginalVersion) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }
}

impl<E: Executor> Command<E> {
    #[allow(clippy::too_many_arguments)]
    async fn request_deletion(
        &self,
        tenant: TenantState,
        requested_by: &str,
        by_platform: bool,
        confirm_name: &str,
        at_once: bool,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<DeletionOutcome, TenancyError> {
        if confirm_name.trim() != tenant.name {
            return Err(TenancyError::NameNotConfirmed);
        }
        let asked = tenant.closing().map(|asked| asked.delete_at);
        if let (Some(delete_at), false) = (asked, at_once) {
            return Ok(DeletionOutcome::Asked { delete_at });
        }
        let delete_at = match (asked, at_once) {
            (Some(delete_at), _) => delete_at,
            (None, true) => now,
            (None, false) => now.saturating_add(DELETION_DELAY_SECS),
        };
        let mut write = tenant.write()?;
        write
            .routing_key_opt(routing_key)
            .requested_by(requested_by.to_owned());
        if asked.is_none() {
            write.event(&DeletionRequested {
                requested_by: requested_by.to_owned(),
                delete_at,
                by_platform,
            });
        }
        if at_once {
            write.event(&Deleted {
                deleted_by: requested_by.to_owned(),
            });
        }
        write.commit(&self.0).await?;
        Ok(if at_once {
            DeletionOutcome::Deleted
        } else {
            DeletionOutcome::Asked { delete_at }
        })
    }

    async fn cancel_deletion(
        &self,
        tenant: TenantState,
        cancelled_by: &str,
        routing_key: Option<String>,
    ) -> Result<(), TenancyError> {
        tenant
            .write()?
            .routing_key_opt(routing_key)
            .requested_by(cancelled_by.to_owned())
            .event(&DeletionCancelled {
                cancelled_by: cancelled_by.to_owned(),
            })
            .commit(&self.0)
            .await?;
        Ok(())
    }
}
