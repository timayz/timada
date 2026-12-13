//! Who the current request is: the signed-in user behind the session
//! cookie, and the clock the pages and the sagas date their writes with.
//! How a browser signs in (OIDC, WebAuthn, the cookies between the steps)
//! is the sign-in pages' own, in the dashboard.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use timada_identity::{
    Command, LoginContext, ResolvedSession, SessionState, UserState, users_by_ids,
};
use topcoat::{
    Result,
    context::{Cx, context, memoize},
    router::{
        error::RouterErrorExt,
        href,
        request::{client_ip, headers},
    },
    session::{self, TokenHash},
};

use crate::cluster::Executor;
use crate::config::Config;
use crate::db::Db;

/// The command gateway over this node's executor.
pub fn identity(cx: &Cx) -> Command<Executor> {
    Command::new(
        context::<Executor>(cx).clone(),
        context::<crate::seal::EmailCodes>(cx).0.clone(),
    )
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The signed-in user, resolved once per request from the session cookie.
/// `None` when there is no session, it expired, was revoked, or the user is
/// gone. A session past half its lifetime is renewed on the way.
#[memoize(as_ref)]
pub async fn current_user(cx: &Cx) -> Option<UserState> {
    let hash = match session::token_hash(cx).await {
        Ok(Some(hash)) => hash,
        Ok(None) => return None,
        Err(err) => {
            tracing::warn!(%err, "cannot read the session token");
            return None;
        }
    };
    let resolved = match resolve_session(cx, &hash).await {
        Ok(Some(resolved)) => resolved,
        Ok(None) => return None,
        Err(err) => {
            tracing::error!(%err, "cannot resolve the session");
            return None;
        }
    };
    slide_expiry(cx, &hash, &resolved.session).await;
    Some(resolved.user)
}

/// The session the token opens and its user, read as every request reads
/// what it asks first ([`crate::reads::first`]): from this node's file, and
/// from the cluster before the browser is taken for signed out (a session
/// started a moment ago on another node, whose redirect landed here).
async fn resolve_session(cx: &Cx, hash: &TokenHash) -> anyhow::Result<Option<ResolvedSession>> {
    let codes = &context::<crate::seal::EmailCodes>(cx).0;
    let now = now();
    crate::reads::first(
        cx,
        |store| async move {
            Command::new(store, codes.clone())
                .resolve_session(hash, now)
                .await
        },
        |resolved| matches!(resolved, Ok(Some(_))),
    )
    .await
}

/// Sliding expiration: once half the lifetime has elapsed, re-issue the
/// cookie for a full lifetime and extend the record. Best effort: the
/// request proceeds on the current session whatever happens here.
async fn slide_expiry(cx: &Cx, hash: &TokenHash, session: &SessionState) {
    let lifetime = context::<Config>(cx).auth.session_lifetime_secs;
    if session.expires_at.saturating_sub(now()) >= lifetime / 2 {
        return;
    }
    let refreshed = match session::refresh(cx).await {
        Ok(Some(refreshed)) => refreshed,
        Ok(None) => return,
        Err(err) => {
            tracing::warn!(%err, "cannot re-issue the session cookie");
            return;
        }
    };
    if let Err(err) = identity(cx)
        .refresh_session(hash, unix_seconds(refreshed.expires_at))
        .await
    {
        tracing::warn!(%err, "cannot extend the session record");
    }
}

/// Display labels of users, by id, from the read model; an id it does not
/// know (yet) is shown as is.
pub async fn user_labels(cx: &Cx, ids: &[String]) -> Result<HashMap<String, String>> {
    let rows = users_by_ids(context::<Db>(cx), ids)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let mut labels: HashMap<String, String> = rows.into_iter().map(|u| (u.id, u.label)).collect();
    for id in ids {
        labels.entry(id.clone()).or_insert_with(|| id.clone());
    }
    Ok(labels)
}

/// The signed-in user, or a redirect to the login page. The page's path is
/// written out: it is declared in the dashboard, above this crate, which
/// cannot name it by type.
pub async fn require_user(cx: &Cx) -> Result<&UserState> {
    Ok(current_user(cx)
        .await
        .ok_or_redirect(href!("/auth/login").resolve(cx))?)
}

/// Where this request comes from, for the sign-in history.
pub fn login_context(cx: &Cx) -> LoginContext {
    LoginContext {
        user_agent: headers(cx)
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .map(|ua| ua.chars().take(512).collect()),
        ip: client_ip(cx).map(|ip| ip.to_string()),
    }
}

/// Signs the browser in as `user_id` after a successful sign-in or
/// registration. A session already present (switching accounts, or signing in
/// again) is replaced: its token is rotated and its record ended, so no token
/// ever outlives the user it was issued to.
pub async fn sign_in_as(cx: &Cx, user_id: &str) -> Result<()> {
    let session = match session::rotate(cx).await? {
        Some(rotation) => {
            identity(cx).end_session(&rotation.revoked).await?;
            rotation.session
        }
        None => session::start(cx).await?,
    };
    identity(cx)
        .start_session(
            &session.token_hash,
            user_id,
            unix_seconds(session.expires_at),
            login_context(cx),
        )
        .await?;
    Ok(())
}
