//! The root account as the host's configuration defines it: an address and
//! the hash of a password. Nobody registers it and no page changes it; it
//! is who the host says it is.

use argon2::password_hash::PasswordHash;

use crate::error::IdentityError;
use crate::password::{verify_dummy_password, verify_password};
use crate::value_object::normalize_email;

/// The configured address and password hash of the root account.
#[derive(Clone, PartialEq, Eq)]
pub struct RootAccount {
    email: String,
    password_hash: String,
}

impl std::fmt::Debug for RootAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootAccount")
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

/// What root's sessions are opened under: a mark of the configured address
/// and password hash, under a key derived from the operator's secret. A
/// session of root holds while the configuration still makes the seal it
/// was opened under, so changing either value ends the sessions opened
/// before, on each node as soon as it runs with the new values. The store
/// keeps the seal and learns nothing of the password from it.
#[derive(Clone, PartialEq, Eq)]
pub struct RootSeal([u8; 32]);

impl std::fmt::Debug for RootSeal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RootSeal(..)")
    }
}

impl RootSeal {
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl RootAccount {
    /// The seal of this address and password hash under the operator's
    /// `secret`: every node with the same three values makes the same one.
    pub fn seal(&self, secret: &str) -> RootSeal {
        RootSeal(timada_core::keyed_mark(
            "root-session",
            secret,
            &[self.email.as_bytes(), self.password_hash.as_bytes()],
        ))
    }

    /// Checks both values as they are read from the configuration, so a
    /// mistyped one stops the start instead of locking root out:
    /// `InvalidEmail` for the address, `MalformedPasswordHash` for a hash
    /// that is not an argon2 PHC string ([`crate::hash_password`] makes
    /// one).
    pub fn new(email: &str, password_hash: &str) -> Result<Self, IdentityError> {
        let email = normalize_email(email)?;
        let is_argon2 = PasswordHash::new(password_hash)
            .is_ok_and(|hash| hash.algorithm.as_str().starts_with("argon2"));
        if !is_argon2 {
            return Err(IdentityError::MalformedPasswordHash);
        }
        Ok(Self {
            email,
            password_hash: password_hash.to_owned(),
        })
    }

    /// The normalized address root signs in with.
    pub fn email(&self) -> &str {
        &self.email
    }

    /// Whether `email`, as someone typed it, is root's address.
    pub fn has_email(&self, email: &str) -> bool {
        normalize_email(email).is_ok_and(|email| email == self.email)
    }

    /// Whether the pair is root's. Any address costs the time of a password
    /// check, so how long the answer takes tells nothing.
    pub(crate) async fn check(&self, email: &str, password: &str) -> Result<bool, IdentityError> {
        if !self.has_email(email) {
            verify_dummy_password(password.to_owned()).await?;
            return Ok(false);
        }
        verify_password(self.password_hash.clone(), password.to_owned()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password::hash_password;

    #[tokio::test]
    async fn the_configured_values_are_checked_and_the_pair_verified() {
        let hash = hash_password("correct horse battery").await.unwrap();
        let root = RootAccount::new(" Root@Example.com ", &hash).unwrap();
        assert_eq!(root.email(), "root@example.com");
        assert!(root.has_email("ROOT@example.com"));
        assert!(!root.has_email("other@example.com"));
        assert!(
            !format!("{root:?}").contains("argon2"),
            "the hash stays out"
        );

        assert!(
            root.check("root@example.com", "correct horse battery")
                .await
                .unwrap()
        );
        assert!(!root.check("root@example.com", "wrong").await.unwrap());
        assert!(
            !root
                .check("other@example.com", "correct horse battery")
                .await
                .unwrap()
        );

        let seal = root.seal("secret");
        assert_eq!(seal, root.seal("secret"), "the same on every node");
        assert_ne!(seal, root.seal("another secret"));
        let moved = RootAccount::new("moved@example.com", &hash).unwrap();
        assert_ne!(seal, moved.seal("secret"), "another address");
        let other_hash = hash_password("correct horse battery").await.unwrap();
        let rehashed = RootAccount::new("root@example.com", &other_hash).unwrap();
        assert_ne!(seal, rehashed.seal("secret"), "another hash");
        assert!(!format!("{seal:?}").contains(char::is_numeric));

        let err = RootAccount::new("not an address", &hash).unwrap_err();
        assert!(matches!(err, IdentityError::InvalidEmail), "{err}");
        for bad in ["", "correct horse battery", "$2b$12$abcdefghijklmnopqrstuv"] {
            let err = RootAccount::new("root@example.com", bad).unwrap_err();
            assert!(
                matches!(err, IdentityError::MalformedPasswordHash),
                "{bad:?}: {err}"
            );
        }
    }
}
