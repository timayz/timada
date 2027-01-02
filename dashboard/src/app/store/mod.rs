//! What a storefront calls over HTTP, with its store API key: the writes the
//! store API does not carry, because they come with files (reviews), must
//! not be forged by whoever holds a key (shopper sign-ins), or come from
//! anyone at all and are counted (the contact form's messages); and the
//! carts and orders, which the key may not read as streams, answered one
//! at a time by their id ([`carts`], [`orders`]).

pub mod automations;
pub mod build;
pub mod carts;
pub mod contact;
pub mod live;
pub mod newsletter;
pub mod orders;
pub mod places;
pub mod reviews;
pub mod shoppers;

use timada_tenancy::{ApiKeyAccess, SCOPE_STORE_CHECKOUT, TenancyError};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, header::AUTHORIZATION, request::headers},
};

use crate::cluster::{Executor, LocalReads};

/// The storefront behind a request: its key (`Authorization: Bearer tk_…`)
/// names the tenant and must allow `store:checkout`. `Err` is the status to
/// answer: 401 for a missing, unknown or revoked key, 403 for a key that may
/// not sell, 503 for a suspended tenant. Every call asks, so the key is read
/// from this node's file and asked of the cluster only before it is refused
/// ([`crate::store_api::authenticate`]).
///
/// A storefront that states its build with the call is heard
/// ([`crate::storefront_build`]): a new one asks for the shop's markets
/// to be checked again.
pub async fn storefront(cx: &Cx) -> Result<std::result::Result<ApiKeyAccess, StatusCode>> {
    let token = headers(cx)
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim);
    let Some(token) = token else {
        return Ok(Err(StatusCode::UNAUTHORIZED));
    };
    let access = match crate::store_api::authenticate(
        context::<LocalReads>(cx),
        context::<Executor>(cx),
        token,
    )
    .await
    {
        Ok(access) => access,
        Err(TenancyError::ApiKeyInvalid) => return Ok(Err(StatusCode::UNAUTHORIZED)),
        Err(TenancyError::Suspended | TenancyError::Closing) => {
            return Ok(Err(StatusCode::SERVICE_UNAVAILABLE));
        }
        Err(err) => return Err(topcoat::Error::from_anyhow(err.into())),
    };
    if !access.key.allows(SCOPE_STORE_CHECKOUT) {
        return Ok(Err(StatusCode::FORBIDDEN));
    }
    if let Some(build) = headers(cx)
        .get(crate::storefront_build::HEADER)
        .and_then(|value| value.to_str().ok())
    {
        crate::storefront_build::hear(
            context::<LocalReads>(cx),
            context::<Executor>(cx),
            &access.tenant.id,
            build,
            headers(cx)
                .get(crate::storefront_build::ADDRESS_HEADER)
                .and_then(|value| value.to_str().ok()),
        );
    }
    Ok(Ok(access))
}

/// The store, pinned to the key's tenant: every gateway a route builds
/// from it acts in that tenant's streams.
pub struct TenantStore {
    executor: Executor,
    tenant_id: String,
}

impl TenantStore {
    pub fn executor(&self) -> &Executor {
        &self.executor
    }

    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }
}

/// The key's tenant's store.
pub fn store(cx: &Cx, access: &ApiKeyAccess) -> TenantStore {
    TenantStore {
        executor: context::<Executor>(cx).clone(),
        tenant_id: access.tenant.id.clone(),
    }
}
