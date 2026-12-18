use evento::Executor;

use crate::root::RootSeal;

use super::{Command, SessionState, UserState};

/// A presented session token that checks out, with the user behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSession {
    pub session: SessionState,
    pub user: UserState,
}

impl<E: Executor> Command<E> {
    /// The session and user behind a presented token, or `None` when the
    /// session is unknown, ended, expired at `now` (unix seconds), revoked by
    /// a "sign out everywhere", or its user is gone. A session of root also
    /// has to have been opened under `root`, the seal of the address and
    /// password configured now: one opened under other values is over, and
    /// nothing is written for it, so nodes restarting one after the other
    /// with the old and the new values each go by their own. This runs on
    /// every authenticated request.
    pub async fn resolve_session(
        &self,
        token_hash: &[u8; 32],
        now: u64,
        root: &RootSeal,
    ) -> anyhow::Result<Option<ResolvedSession>> {
        let Some(session) = self.load_session(token_hash).await? else {
            return Ok(None);
        };
        if !session.is_valid_at(now) {
            return Ok(None);
        }
        let Some(user) = self.load_user(&session.user_id).await? else {
            return Ok(None);
        };
        if user
            .sessions_revoked
            .as_ref()
            .is_some_and(|revocation| revocation.covers(&session))
        {
            return Ok(None);
        }
        if user.is_root() && !session.opened_under(root) {
            return Ok(None);
        }
        Ok(Some(ResolvedSession { session, user }))
    }
}
