//! Store API keys: a member with `api-keys:manage` creates one with its
//! scopes and gets the token once; a storefront presenting it is served the
//! tenant's event store, as far as the scopes allow. The stream is keyed by the hash of the token, so the store never
//! holds anything a connection could be made from.

use evento::{Executor, ProjectionAggregate, WriteError};

use crate::aggregator::api_key::{Created, Revoked, Scoped};
use crate::error::TenancyError;
use crate::value_object::{
    PERMISSION_API_KEYS_MANAGE, api_key_hint, api_key_id, generate_api_key_token,
    normalize_api_key_label, normalize_api_key_scopes,
};

use super::{ApiKeyState, TenantState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateApiKey {
    pub tenant_id: String,
    pub label: String,
    /// From [`API_KEY_SCOPES`](crate::API_KEY_SCOPES); at least one.
    pub scopes: Vec<String>,
}

/// A created key with its token. The plaintext token exists only in this
/// value (and wherever the person who created it pastes it).
#[derive(Clone, PartialEq, Eq)]
pub struct CreatedApiKey {
    pub token: String,
    pub key: ApiKeyState,
}

impl std::fmt::Debug for CreatedApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatedApiKey")
            .field("token", &"******")
            .field("key", &self.key)
            .finish()
    }
}

/// A key that opened a connection, and the tenant it belongs to.
#[derive(Debug)]
pub struct ApiKeyAccess {
    pub key: ApiKeyState,
    pub tenant: TenantState,
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Records a key and returns its token. Needs `api-keys:manage`.
    pub async fn create_api_key(
        &self,
        actor_user_id: &str,
        cmd: CreateApiKey,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<CreatedApiKey, TenancyError> {
        let label = normalize_api_key_label(&cmd.label)?;
        let scopes = normalize_api_key_scopes(&cmd.scopes)?;
        let tenant = self.require_active(&cmd.tenant_id).await?;
        if !tenant.can(actor_user_id, PERMISSION_API_KEYS_MANAGE) {
            return Err(TenancyError::Forbidden);
        }

        let token = generate_api_key_token();
        let id = api_key_id(&token);
        evento::append(&id)
            .original_version(0)
            .routing_key_opt(routing_key)
            .event(&Created {
                tenant_id: tenant.id,
                label,
                hint: api_key_hint(&token),
                scopes: scopes.into_iter().collect(),
                created_by: actor_user_id.to_owned(),
                created_at: now,
            })
            .commit(&self.0)
            .await
            .map_err(|err| match err {
                // 256 random bits collided: not a user's doing.
                WriteError::InvalidOriginalVersion => {
                    TenancyError::Other(anyhow::anyhow!("API key token collision"))
                }
                err => err.into(),
            })?;
        let key = self
            .load_api_key(&id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("API key {id} vanished after creation"))?;
        Ok(CreatedApiKey { token, key })
    }

    /// Revokes a key for good. Needs `api-keys:manage` on its tenant; a key
    /// already revoked, or unknown, is `ApiKeyInvalid`.
    pub async fn revoke_api_key(
        &self,
        actor_user_id: &str,
        key_id: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<(), TenancyError> {
        let key = self
            .load_api_key(key_id)
            .await?
            .ok_or(TenancyError::ApiKeyInvalid)?;
        let tenant = self.require_active(&key.tenant_id).await?;
        if !tenant.can(actor_user_id, PERMISSION_API_KEYS_MANAGE) {
            return Err(TenancyError::Forbidden);
        }
        if !key.is_active() {
            return Err(TenancyError::ApiKeyInvalid);
        }
        key.write()?
            .routing_key_opt(routing_key)
            .event(&Revoked {
                revoked_by: actor_user_id.to_owned(),
                revoked_at: now,
            })
            .commit(&self.0)
            .await?;
        Ok(())
    }

    /// Replaces the scopes of an active key. Needs `api-keys:manage` on its
    /// tenant. Connections already open keep what they were opened with:
    /// the caller ends them so they reconnect under the new scopes.
    pub async fn change_api_key_scopes(
        &self,
        actor_user_id: &str,
        key_id: &str,
        scopes: Vec<String>,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<(), TenancyError> {
        let scopes = normalize_api_key_scopes(&scopes)?;
        let key = self
            .load_api_key(key_id)
            .await?
            .ok_or(TenancyError::ApiKeyInvalid)?;
        let tenant = self.require_active(&key.tenant_id).await?;
        if !tenant.can(actor_user_id, PERMISSION_API_KEYS_MANAGE) {
            return Err(TenancyError::Forbidden);
        }
        if !key.is_active() {
            return Err(TenancyError::ApiKeyInvalid);
        }
        if key.scopes == scopes {
            return Ok(());
        }
        key.write()?
            .routing_key_opt(routing_key)
            .event(&Scoped {
                scopes: scopes.into_iter().collect(),
                scoped_by: actor_user_id.to_owned(),
                scoped_at: now,
            })
            .commit(&self.0)
            .await?;
        Ok(())
    }

    /// The key and tenant a presented token opens: `ApiKeyInvalid` for a
    /// token nobody issued, one that was revoked or one of a deleted
    /// tenant, `Suspended` or `Closing` while the tenant is offline (its
    /// store is not served).
    pub async fn authenticate_api_key(&self, token: &str) -> Result<ApiKeyAccess, TenancyError> {
        let key = self
            .load_api_key_by_token(token)
            .await?
            .filter(ApiKeyState::is_active)
            .ok_or(TenancyError::ApiKeyInvalid)?;
        let tenant = match self.require_active(&key.tenant_id).await {
            Err(TenancyError::NotFound) => return Err(TenancyError::ApiKeyInvalid),
            tenant => tenant?,
        };
        Ok(ApiKeyAccess { key, tenant })
    }
}
