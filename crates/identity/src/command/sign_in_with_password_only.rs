use evento::Executor;

use crate::error::IdentityError;
use crate::value_object::{LoginContext, SignInKind};

use super::PasswordSignIn;
use super::sign_in::SignInFacts;

/// The login form of a host that asks no code at sign-in: an address and
/// its password.
#[derive(Clone)]
pub struct SignInWithPasswordOnly {
    pub email: String,
    pub password: String,
    /// The user the browser is signed in as, if any. Signing in as another
    /// user switches accounts.
    pub session_user_id: Option<String>,
    pub context: LoginContext,
}

impl std::fmt::Debug for SignInWithPasswordOnly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignInWithPasswordOnly")
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Signs a user in on their address and password, with no mailed code:
    /// the pair is checked as [`Self::check_password`] does
    /// (`InvalidCredentials` otherwise) and the sign-in recorded in the same
    /// step. A host that wants the code as a second factor uses
    /// [`Self::check_password`] then [`Self::sign_in_with_password`]
    /// instead; which of the two a host offers is its choice.
    pub async fn sign_in_with_password_only(
        &self,
        cmd: SignInWithPasswordOnly,
        routing_key: Option<String>,
    ) -> Result<PasswordSignIn, IdentityError> {
        let owner = self.check_password(&cmd.email, &cmd.password).await?;
        self.record_sign_in(
            &owner.user_id,
            SignInFacts {
                kind: SignInKind::Password,
                provider: None,
                credential_id: None,
                context: cmd.context,
            },
            routing_key,
        )
        .await
        .map_err(|err| match err {
            // Deleted since the password was checked: the pair is nobody's.
            IdentityError::UserNotFound => IdentityError::InvalidCredentials,
            err => err,
        })?;
        Ok(PasswordSignIn {
            switched_from: cmd.session_user_id.filter(|me| *me != owner.user_id),
            user_id: owner.user_id,
            label: owner.label,
        })
    }
}
