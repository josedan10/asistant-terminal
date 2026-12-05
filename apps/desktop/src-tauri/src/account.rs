//! The signed-in person: GitHub in the browser, then an authenticator code, then the calls that need
//! them (list, pair and revoke computers).
//!
//! The access token lives in this process's memory only. The refresh token, which lets the next launch
//! pick the session up without another round trip, lives in the operating system's keychain and
//! nowhere else (never a file). Supabase rotates it on every refresh, so each new one replaces the old
//! in the keychain; signing out, or a refusal from the server, deletes it. No token is ever returned
//! to the page: it sees stages and results, never a secret.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rook_auth::callback::{CallbackError, Loopback};
use rook_auth::gotrue::AuthError;
use rook_auth::pkce::Pkce;
use rook_auth::rest::{Device, Pairing};
use rook_auth::{Client, Session};
use serde::Serialize;

#[derive(thiserror::Error, Debug)]
pub enum AccountError {
    #[error("sign in first")]
    NotSignedIn,
    #[error("a sign-in is already waiting for the browser")]
    Busy,
    #[error("there is no code to answer: sign in first")]
    NoCodeExpected,
    #[error("no random source for the sign-in")]
    Random,
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Callback(#[from] CallbackError),
}

/// Where the person is, for the page. Never carries a token.
#[derive(Serialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    SignedOut,
    NeedsCode,
    SignedIn,
}

/// What the page needs to ask for the code; `enrollment` is present on a first sign-in only.
#[derive(Serialize, Debug, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub stage: Stage,
    pub enrollment: Option<EnrollmentView>,
}

#[derive(Serialize, PartialEq, Eq, Clone)]
pub struct EnrollmentView {
    pub secret: String,
    pub uri: String,
}

impl std::fmt::Debug for EnrollmentView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EnrollmentView(<redacted>)")
    }
}

enum State {
    SignedOut,
    NeedsCode {
        client: Arc<Client>,
        first: Session,
        factor: String,
    },
    SignedIn {
        client: Arc<Client>,
        session: Session,
    },
}

/// Where the refresh token is kept between launches.
pub trait SessionStore: Send + Sync {
    fn get(&self) -> Result<Option<String>, String>;
    fn set(&self, refresh_token: &str) -> Result<(), String>;
    /// Removing what is not there is not an error.
    fn delete(&self) -> Result<(), String>;
}

/// Keeps nothing: every launch signs in again.
pub struct NoStore;

impl SessionStore for NoStore {
    fn get(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn set(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn delete(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The operating system's keychain (Keychain, Credential Manager, Secret Service). Errors never
/// contain the token.
pub struct Keychain;

impl Keychain {
    const SERVICE: &'static str = "dev.rook.desktop";
    const USER: &'static str = "refresh-token";

    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new(Self::SERVICE, Self::USER).map_err(|e| e.to_string())
    }
}

impl SessionStore for Keychain {
    fn get(&self) -> Result<Option<String>, String> {
        match Self::entry()?.get_password() {
            Ok(t) => Ok(Some(t)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn set(&self, refresh_token: &str) -> Result<(), String> {
        Self::entry()?
            .set_password(refresh_token)
            .map_err(|e| e.to_string())
    }
    fn delete(&self) -> Result<(), String> {
        match Self::entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

pub struct Account {
    state: Mutex<State>,
    waiting: AtomicBool,
    store: Arc<dyn SessionStore>,
    /// Whether the refresh token is in the store, so the page can say so honestly.
    remembered: AtomicBool,
}

impl Default for Account {
    /// An account that keeps nothing between launches (tests, and a build without a keychain).
    fn default() -> Self {
        Self::with_store(Arc::new(NoStore))
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Clears the "a sign-in is waiting" flag however the sign-in ends.
struct Waiting<'a>(&'a AtomicBool);
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Account {
    pub fn with_store(store: Arc<dyn SessionStore>) -> Self {
        Self {
            state: Mutex::new(State::SignedOut),
            waiting: AtomicBool::new(false),
            store,
            remembered: AtomicBool::new(false),
        }
    }

    /// Whether the next launch will pick this session up.
    pub fn remembered(&self) -> bool {
        self.remembered.load(Ordering::SeqCst)
    }

    /// Keep the newest refresh token. A keychain that refuses means signing in again next launch,
    /// not a failure now.
    fn remember(&self, session: &Session) {
        let kept = self.store.set(&session.refresh_token).is_ok();
        self.remembered.store(kept, Ordering::SeqCst);
    }

    fn forget(&self) {
        let _ = self.store.delete();
        self.remembered.store(false, Ordering::SeqCst);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn stage(&self) -> Stage {
        match &*self.lock() {
            State::SignedOut => Stage::SignedOut,
            State::NeedsCode { .. } => Stage::NeedsCode,
            State::SignedIn { .. } => Stage::SignedIn,
        }
    }

    /// Run GitHub sign-in. `show_url` gets the address to send the browser to; this blocks until
    /// the browser comes back (or `timeout`). Ends at the authenticator step.
    pub fn sign_in(
        &self,
        supabase_url: &str,
        anon_key: &str,
        timeout: Duration,
        show_url: &dyn Fn(&str),
    ) -> Result<Step, AccountError> {
        if self.waiting.swap(true, Ordering::SeqCst) {
            return Err(AccountError::Busy);
        }
        let _waiting = Waiting(&self.waiting);
        let client = Arc::new(Client::new(supabase_url, anon_key)?);
        let pkce = Pkce::generate().map_err(|_| AccountError::Random)?;
        let loopback = Loopback::bind()?;
        show_url(&client.authorize_url("github", &loopback.redirect_uri(), &pkce.challenge));
        let code = loopback.wait_for_code(timeout)?;
        let first = client.exchange_code(&code, &pkce.verifier)?;
        let (factor, enrollment) = match client.verified_totp(&first.access_token)? {
            Some(id) => (id, None),
            None => {
                let e = client.enroll_totp(&first.access_token, "Rook")?;
                (
                    e.factor_id,
                    Some(EnrollmentView {
                        secret: e.secret,
                        uri: e.uri,
                    }),
                )
            }
        };
        *self.lock() = State::NeedsCode {
            client,
            first,
            factor,
        };
        Ok(Step {
            stage: Stage::NeedsCode,
            enrollment,
        })
    }

    /// Pick up the session the last launch left in the keychain: refresh it, and accept it only if
    /// it is still a two-factor (`aal2`) session. Anything else leaves the person signed out. A
    /// server that cannot be reached keeps the saved session for next time.
    pub fn resume(&self, supabase_url: &str, anon_key: &str) -> Result<Stage, AccountError> {
        if self.stage() != Stage::SignedOut {
            return Ok(self.stage());
        }
        let Some(saved) = self.store.get().ok().flatten() else {
            return Ok(Stage::SignedOut);
        };
        let client = Arc::new(Client::new(supabase_url, anon_key)?);
        let session = match client.refresh(&saved) {
            Ok(s) => s,
            Err(AuthError::Refused(_)) => {
                self.forget();
                return Ok(Stage::SignedOut);
            }
            Err(e) => return Err(e.into()),
        };
        if session.aal().as_deref() != Some("aal2") {
            self.forget();
            client.sign_out(&session.access_token);
            return Ok(Stage::SignedOut);
        }
        self.remember(&session);
        *self.lock() = State::SignedIn { client, session };
        Ok(Stage::SignedIn)
    }

    /// Answer the authenticator code. A wrong code leaves the person at this step.
    pub fn verify(&self, code: &str) -> Result<Stage, AccountError> {
        let (client, first, factor) = match &*self.lock() {
            State::NeedsCode {
                client,
                first,
                factor,
            } => (client.clone(), first.clone(), factor.clone()),
            _ => return Err(AccountError::NoCodeExpected),
        };
        let session = client.verify_totp(&first.access_token, &factor, code)?;
        self.remember(&session);
        *self.lock() = State::SignedIn { client, session };
        Ok(Stage::SignedIn)
    }

    /// Forget the session here and end it on the server.
    pub fn sign_out(&self) {
        self.forget();
        let old = std::mem::replace(&mut *self.lock(), State::SignedOut);
        match old {
            State::SignedIn { client, session } => client.sign_out(&session.access_token),
            State::NeedsCode { client, first, .. } => client.sign_out(&first.access_token),
            State::SignedOut => {}
        }
    }

    /// An access token with time left, refreshed (and kept) when it is about to run out.
    fn token(&self) -> Result<(Arc<Client>, String), AccountError> {
        let (client, session) = match &*self.lock() {
            State::SignedIn { client, session } => (client.clone(), session.clone()),
            _ => return Err(AccountError::NotSignedIn),
        };
        if session.expires_at == 0 || session.expires_at > now() + 60 {
            return Ok((client, session.access_token));
        }
        let fresh = match client.refresh(&session.refresh_token) {
            Ok(s) => s,
            Err(e) => {
                // A refresh that is refused means the session is over.
                if matches!(e, AuthError::Refused(_)) {
                    self.forget();
                }
                *self.lock() = State::SignedOut;
                return Err(e.into());
            }
        };
        self.remember(&fresh);
        let access = fresh.access_token.clone();
        *self.lock() = State::SignedIn {
            client: client.clone(),
            session: fresh,
        };
        Ok((client, access))
    }

    pub fn devices(&self) -> Result<Vec<Device>, AccountError> {
        let (c, t) = self.token()?;
        Ok(c.devices(&t)?)
    }

    pub fn revoke(&self, device_id: &str) -> Result<bool, AccountError> {
        let (c, t) = self.token()?;
        Ok(c.revoke_device(&t, device_id)?)
    }

    pub fn create_pairing(&self, name: &str) -> Result<Pairing, AccountError> {
        let (c, t) = self.token()?;
        Ok(c.create_pairing(&t, name)?)
    }
}
