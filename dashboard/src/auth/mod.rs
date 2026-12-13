//! Request-side glue for the identity bounded context: who the current
//! request is (the kernel's, shared with every area), and what is the
//! sign-in pages' own: the protocol adapters (OIDC, WebAuthn) and the
//! encrypted cookies that carry a sign-in attempt between its steps.

pub mod cookies;
pub mod oidc;
pub mod webauthn;

pub use timada_dashboard_kernel::auth::*;
