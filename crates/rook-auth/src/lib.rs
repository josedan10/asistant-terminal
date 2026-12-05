//! Sign-in for Rook clients: GitHub through Supabase (PKCE), then a TOTP code for `aal2`.
//!
//! No client secret is involved: PKCE binds the one-time code to a verifier that never leaves this
//! process, so a code injected by someone else cannot be exchanged. Tokens are never logged; the
//! `Debug` of a [`Session`] is redacted.

pub mod browser;
pub mod callback;
pub mod gotrue;
pub mod pkce;
pub mod rest;

pub use gotrue::{Client, Enrollment, Session};
