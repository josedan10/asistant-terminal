//! Who is connecting. A daemon proves itself with a device token (issued at pairing, stored only
//! as a hash); a viewer with a user's access token (a Supabase-style JWT) that passed MFA.
//! The two never mix: a viewer cannot present a device token, nor a daemon a user token.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};

use rook_protocol::SyncRole;
use sha2::{Digest, Sha256};

use crate::jwt::{JwtError, JwtVerifier};

/// A paired computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub user_id: String,
    pub name: String,
}

/// Who a connection is, once proven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub user_id: String,
    /// Set for daemons: the computer this connection speaks for.
    pub device: Option<Device>,
}

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum AuthError {
    #[error("invalid or expired credentials")]
    Invalid,
    #[error("multi-factor authentication required")]
    MfaRequired,
    /// The device store could not be reached: not the caller's fault, and worth retrying.
    #[error("the device store is unavailable")]
    Unavailable,
}

/// A boxed future, so stores can be asked over the network without an extra crate.
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `sha256(token)` as lowercase hex: all the relay ever stores of a device token.
pub fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Paired devices, by token hash: in memory (development, tests) or in Postgres.
pub trait DeviceStore: Send + Sync {
    /// The live (not revoked) device for a token hash. `Err` means the store could not answer,
    /// which is different from "no such device".
    fn find<'a>(&'a self, token_hash: &'a str) -> BoxFut<'a, Result<Option<Device>, StoreError>>;

    /// Which of these device ids are no longer live (revoked or deleted). Used to disconnect
    /// computers that were revoked while connected.
    fn gone<'a>(&'a self, device_ids: &'a [String]) -> BoxFut<'a, Result<Vec<String>, StoreError>>;
}

/// A device store that could not be reached or answered badly. The text never holds a secret.
#[derive(thiserror::Error, Debug, PartialEq, Eq)]
#[error("{0}")]
pub struct StoreError(pub String);

#[derive(Default)]
pub struct MemoryDevices {
    by_hash: Mutex<HashMap<String, Device>>,
}

impl MemoryDevices {
    pub fn add(&self, token: &str, device: Device) {
        self.by_hash
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token_hash(token), device);
    }

    /// Add a device whose token is already hashed (loaded from a file; the token is never seen).
    pub fn add_hashed(&self, token_hash: String, device: Device) {
        self.by_hash
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token_hash, device);
    }

    /// A synchronous lookup (tests and tools that already hold the store).
    pub fn find_sync(&self, token_hash: &str) -> Option<Device> {
        self.by_hash
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(token_hash)
            .cloned()
    }

    /// Forget a device (revocation): its token stops working at the next connection.
    pub fn revoke(&self, device_id: &str) {
        self.by_hash
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, d| d.id != device_id);
    }
}

impl DeviceStore for MemoryDevices {
    fn gone<'a>(&'a self, device_ids: &'a [String]) -> BoxFut<'a, Result<Vec<String>, StoreError>> {
        Box::pin(async move {
            let live: std::collections::HashSet<String> = self
                .by_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .map(|d| d.id.clone())
                .collect();
            Ok(device_ids
                .iter()
                .filter(|id| !live.contains(*id))
                .cloned()
                .collect())
        })
    }

    fn find<'a>(&'a self, token_hash: &'a str) -> BoxFut<'a, Result<Option<Device>, StoreError>> {
        Box::pin(async move {
            Ok(self
                .by_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(token_hash)
                .cloned())
        })
    }
}

pub struct Auth {
    jwt: RwLock<JwtVerifier>,
    devices: Arc<dyn DeviceStore>,
    now: fn() -> u64,
}

fn system_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Auth {
    pub fn new(jwt: JwtVerifier, devices: Arc<dyn DeviceStore>) -> Self {
        Self {
            jwt: RwLock::new(jwt),
            devices,
            now: system_now,
        }
    }

    /// A fixed clock, for tests.
    pub fn with_clock(mut self, now: fn() -> u64) -> Self {
        self.now = now;
        self
    }

    /// Swap in a fresh JWKS (the refresher calls this); a bad document leaves the old keys.
    pub fn set_jwks(&self, json: &str) -> Result<usize, JwtError> {
        self.jwt
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .set_jwks(json)
    }

    /// Which of these devices are no longer live (see [`DeviceStore::gone`]).
    pub async fn gone(&self, ids: &[String]) -> Result<Vec<String>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.devices.gone(ids).await
    }

    pub async fn authenticate(&self, role: SyncRole, token: &str) -> Result<Identity, AuthError> {
        match role {
            SyncRole::Daemon => {
                let device = self
                    .devices
                    .find(&token_hash(token))
                    .await
                    .map_err(|_| AuthError::Unavailable)?
                    .ok_or(AuthError::Invalid)?;
                Ok(Identity {
                    user_id: device.user_id.clone(),
                    device: Some(device),
                })
            }
            SyncRole::Viewer => {
                let claims = self
                    .jwt
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .verify(token, (self.now)())
                    .map_err(|_| AuthError::Invalid)?;
                if claims.aal.as_deref() != Some("aal2") {
                    return Err(AuthError::MfaRequired);
                }
                Ok(Identity {
                    user_id: claims.sub,
                    device: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jwt::testing::{claims, sign, verifier};

    const NOW: u64 = 1_800_000_000;

    fn auth() -> (Auth, Arc<MemoryDevices>) {
        let devices = Arc::new(MemoryDevices::default());
        devices.add(
            "rkd_secret",
            Device {
                id: "mac-1".into(),
                user_id: "user-1".into(),
                name: "Work Mac".into(),
            },
        );
        let a = Auth::new(verifier(1, "k1"), devices.clone()).with_clock(|| NOW);
        (a, devices)
    }

    fn viewer_token(extra: &str) -> String {
        sign(1, "ES256", Some("k1"), &claims("user-1", NOW + 600, extra))
    }

    #[tokio::test]
    async fn a_daemon_needs_a_known_device_token() {
        let (a, _) = auth();
        let id = a
            .authenticate(SyncRole::Daemon, "rkd_secret")
            .await
            .unwrap();
        assert_eq!(id.user_id, "user-1");
        assert_eq!(id.device.unwrap().id, "mac-1");
        assert_eq!(
            a.authenticate(SyncRole::Daemon, "rkd_other").await,
            Err(AuthError::Invalid)
        );
        assert_eq!(
            a.authenticate(SyncRole::Daemon, "").await,
            Err(AuthError::Invalid)
        );
    }

    #[tokio::test]
    async fn a_viewer_needs_a_valid_token_that_passed_mfa() {
        let (a, _) = auth();
        let id = a
            .authenticate(SyncRole::Viewer, &viewer_token(r#","aal":"aal2""#))
            .await
            .unwrap();
        assert_eq!((id.user_id.as_str(), id.device), ("user-1", None));
        assert_eq!(
            a.authenticate(SyncRole::Viewer, &viewer_token(r#","aal":"aal1""#))
                .await,
            Err(AuthError::MfaRequired)
        );
        assert_eq!(
            a.authenticate(SyncRole::Viewer, &viewer_token("")).await,
            Err(AuthError::MfaRequired),
            "no aal claim is not MFA"
        );
        let expired = sign(
            1,
            "ES256",
            Some("k1"),
            &claims("user-1", NOW - 600, r#","aal":"aal2""#),
        );
        assert_eq!(
            a.authenticate(SyncRole::Viewer, &expired).await,
            Err(AuthError::Invalid)
        );
        assert_eq!(
            a.authenticate(SyncRole::Viewer, "garbage").await,
            Err(AuthError::Invalid)
        );
    }

    #[tokio::test]
    async fn the_two_credential_kinds_do_not_mix() {
        let (a, _) = auth();
        assert_eq!(
            a.authenticate(SyncRole::Viewer, "rkd_secret").await,
            Err(AuthError::Invalid)
        );
        assert_eq!(
            a.authenticate(SyncRole::Daemon, &viewer_token(r#","aal":"aal2""#))
                .await,
            Err(AuthError::Invalid)
        );
    }

    #[tokio::test]
    async fn a_revoked_device_token_stops_working() {
        let (a, devices) = auth();
        devices.revoke("mac-1");
        assert_eq!(
            a.authenticate(SyncRole::Daemon, "rkd_secret").await,
            Err(AuthError::Invalid)
        );
    }

    /// A store that cannot answer.
    struct Down;
    impl DeviceStore for Down {
        fn find<'a>(&'a self, _: &'a str) -> BoxFut<'a, Result<Option<Device>, StoreError>> {
            Box::pin(async { Err(StoreError("connection refused".into())) })
        }
        fn gone<'a>(&'a self, _: &'a [String]) -> BoxFut<'a, Result<Vec<String>, StoreError>> {
            Box::pin(async { Err(StoreError("connection refused".into())) })
        }
    }

    #[tokio::test]
    async fn a_store_outage_is_unavailable_not_invalid_credentials() {
        let a = Auth::new(verifier(1, "k1"), Arc::new(Down)).with_clock(|| NOW);
        assert_eq!(
            a.authenticate(SyncRole::Daemon, "rkd_secret").await,
            Err(AuthError::Unavailable)
        );
        // Viewers do not depend on the store.
        assert!(
            a.authenticate(SyncRole::Viewer, &viewer_token(r#","aal":"aal2""#))
                .await
                .is_ok()
        );
    }

    #[test]
    fn only_the_hash_of_a_token_is_kept() {
        let h = token_hash("rkd_secret");
        assert_eq!(h.len(), 64);
        assert!(!h.contains("rkd_secret"));
        assert_eq!(h, token_hash("rkd_secret"));
        assert_ne!(h, token_hash("rkd_secreT"));
    }
}
