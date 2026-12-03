//! Turning sync on and off, and keeping it on across restarts. This is the only place that
//! touches the settings file, the keychain and the client task together.
//!
//! `enable` takes the device token once, puts it in the keychain, writes the settings file (no
//! secret in it) and starts the client. `disable` stops the client and removes both. Nothing here
//! ever returns or logs the token.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::bus::Bus;
use crate::sessions::Manager;
use crate::sync::client::{self, Backoff, Params, Status};
use crate::sync::commands::Executor;
use crate::sync::config::{ConfigError, SyncConfig, normalize_relay_url};
use crate::sync::token::{TokenError, TokenStore, validate};

#[derive(thiserror::Error, Debug)]
pub enum SyncError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Token(#[from] TokenError),
    #[error(transparent)]
    Pair(#[from] crate::sync::pair::PairError),
}

/// What `sync.status` returns.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StatusView {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// `off`, `connecting`, `online` or `offline`.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Unix epoch milliseconds of the last change.
    pub since: u64,
}

struct Running {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

pub struct SyncService {
    config_path: PathBuf,
    tokens: Arc<dyn TokenStore>,
    bus: Bus,
    sessions: Arc<Manager>,
    backoff: Backoff,
    status: Arc<Mutex<Status>>,
    state: Mutex<(Option<SyncConfig>, Option<Running>)>,
}

impl SyncService {
    pub fn new(
        config_path: PathBuf,
        tokens: Arc<dyn TokenStore>,
        bus: Bus,
        sessions: Arc<Manager>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config_path,
            tokens,
            bus,
            sessions,
            backoff: Backoff::new(
                std::time::Duration::from_secs(1),
                std::time::Duration::from_secs(60),
            ),
            status: Arc::new(Mutex::new(Status::default())),
            state: Mutex::new((None, None)),
        })
    }

    /// A faster retry cadence, for tests.
    pub fn with_backoff(self: Arc<Self>, backoff: Backoff) -> Arc<Self> {
        match Arc::try_unwrap(self) {
            Ok(mut s) => {
                s.backoff = backoff;
                Arc::new(s)
            }
            Err(shared) => shared,
        }
    }

    fn start(&self, relay_url: String, token: String) -> Running {
        let (stop, stop_rx) = watch::channel(false);
        let params = Params {
            relay_url,
            token,
            bus: self.bus.clone(),
            sessions: self.sessions.clone(),
            executor: Arc::new(Executor::new(
                self.sessions.clone(),
                self.bus.store().clone(),
            )),
            status: self.status.clone(),
            backoff: self.backoff.clone(),
        };
        Running {
            stop,
            task: tokio::spawn(client::run(params, stop_rx)),
        }
    }

    async fn stop_running(running: Option<Running>) {
        if let Some(r) = running {
            let _ = r.stop.send(true);
            let _ = r.task.await;
        }
    }

    /// Start syncing with a (possibly new) relay and device token.
    pub async fn enable(&self, relay_url: &str, token: &str) -> Result<(), SyncError> {
        let relay_url = normalize_relay_url(relay_url)?;
        validate(token)?;
        // Keychain first: if it is unavailable nothing else changes.
        self.tokens.set(token)?;
        let cfg = SyncConfig {
            relay_url: relay_url.clone(),
            enabled: true,
        };
        if let Err(e) = cfg.save(&self.config_path) {
            let _ = self.tokens.delete();
            return Err(e.into());
        }
        let previous = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .take();
        Self::stop_running(previous).await;
        let running = self.start(relay_url, token.to_string());
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = (Some(cfg), Some(running));
        Ok(())
    }

    /// Pair this computer with a one-time code from a signed-in device, then start syncing. The
    /// token the relay hands back goes straight to the keychain; the caller never sees it.
    pub async fn pair(&self, relay_url: &str, code: &str) -> Result<(), SyncError> {
        let relay_url = normalize_relay_url(relay_url)?;
        let token = crate::sync::pair::redeem(&relay_url, code.trim()).await?;
        self.enable(&relay_url, &token).await
    }

    /// Stop syncing and forget the token and the settings.
    pub async fn disable(&self) -> Result<(), SyncError> {
        let previous = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .take();
        Self::stop_running(previous).await;
        self.tokens.delete()?;
        let _ = std::fs::remove_file(&self.config_path);
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = (None, None);
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = Status::default();
        Ok(())
    }

    /// At daemon start: carry on syncing if it was on and the token is still in the keychain.
    pub async fn resume(&self) {
        let cfg = match SyncConfig::load(&self.config_path) {
            Ok(Some(c)) if c.enabled => c,
            Ok(_) => return,
            Err(e) => {
                tracing::warn!(error = %e, "sync settings unusable; sync stays off");
                return;
            }
        };
        match self.tokens.get() {
            Ok(Some(token)) => {
                let running = self.start(cfg.relay_url.clone(), token);
                *self.state.lock().unwrap_or_else(|e| e.into_inner()) = (Some(cfg), Some(running));
            }
            Ok(None) => {
                tracing::warn!("sync is on but the device token is gone; run sync.enable again")
            }
            Err(e) => tracing::warn!(error = %e, "sync is on but the keychain is unavailable"),
        }
    }

    pub fn status(&self) -> StatusView {
        let (cfg, running) = {
            let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (s.0.clone(), s.1.is_some())
        };
        let st = self
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        StatusView {
            enabled: cfg.is_some() && running,
            relay_url: cfg.map(|c| c.relay_url),
            state: if running { st.state.as_str() } else { "off" },
            last_error: if running { st.last_error } else { None },
            since: st.since,
        }
    }

    /// Stop the client (daemon shutdown); settings and token stay for the next start.
    pub async fn shutdown(&self) {
        let previous = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .take();
        Self::stop_running(previous).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::token::MemoryTokens;

    struct Failing;
    impl TokenStore for Failing {
        fn get(&self) -> Result<Option<String>, TokenError> {
            Err(TokenError::Unavailable("no keychain".into()))
        }
        fn set(&self, _: &str) -> Result<(), TokenError> {
            Err(TokenError::Unavailable("no keychain".into()))
        }
        fn delete(&self) -> Result<(), TokenError> {
            Ok(())
        }
    }

    async fn service(
        dir: &std::path::Path,
        tokens: Arc<dyn TokenStore>,
    ) -> (Arc<SyncService>, Bus, Arc<Manager>) {
        let store = crate::store::Store::open(dir.join("rook.db")).unwrap();
        let bus = Bus::new(store, 64);
        let m = Arc::new(Manager::new(
            bus.clone(),
            crate::policy::Policy::default(),
            Arc::new(crate::awake::KeepAwake::platform()),
            crate::proctree::Grace::default(),
            crate::profiles::Profiles::default(),
        ));
        let s = SyncService::new(dir.join("sync.json"), tokens, bus.clone(), m.clone());
        (s, bus, m)
    }

    #[tokio::test]
    async fn off_by_default_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let (s, bus, _m) = service(dir.path(), Arc::new(MemoryTokens::default())).await;
        let st = s.status();
        assert!(!st.enabled);
        assert_eq!(st.state, "off");
        assert!(!dir.path().join("sync.json").exists());
        s.resume().await;
        assert!(!s.status().enabled);
        bus.store().close().await;
    }

    #[tokio::test]
    async fn enable_validates_before_touching_anything() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(MemoryTokens::default());
        let (s, bus, _m) = service(dir.path(), tokens.clone()).await;
        let bad_url = s.enable("http://relay.example.com", "rkd_ok").await;
        assert!(matches!(bad_url, Err(SyncError::Config(_))));
        let bad_token = s.enable("wss://relay.example.com", "has space").await;
        assert!(matches!(
            bad_token,
            Err(SyncError::Token(TokenError::Invalid))
        ));
        assert_eq!(tokens.get(), Ok(None));
        assert!(!dir.path().join("sync.json").exists());
        bus.store().close().await;
    }

    #[tokio::test]
    async fn without_a_keychain_enable_fails_and_leaves_no_settings() {
        let dir = tempfile::tempdir().unwrap();
        let (s, bus, _m) = service(dir.path(), Arc::new(Failing)).await;
        let r = s.enable("wss://relay.example.com", "rkd_secret").await;
        assert!(matches!(
            r,
            Err(SyncError::Token(TokenError::Unavailable(_)))
        ));
        assert!(
            !dir.path().join("sync.json").exists(),
            "no half-enabled state"
        );
        assert!(!s.status().enabled);
        bus.store().close().await;
    }

    #[tokio::test]
    async fn enable_stores_no_secret_on_disk_status_hides_it_and_disable_removes_everything() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(MemoryTokens::default());
        let (s, bus, _m) = service(dir.path(), tokens.clone()).await;
        s.enable("wss://relay.invalid.example/ws", "rkd_very_secret_token")
            .await
            .unwrap();
        // The token is in the keychain and nowhere on disk.
        assert_eq!(tokens.get(), Ok(Some("rkd_very_secret_token".into())));
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                let bytes = std::fs::read(&path).unwrap_or_default();
                assert!(
                    !String::from_utf8_lossy(&bytes).contains("rkd_very_secret_token"),
                    "{} holds the token",
                    path.display()
                );
            }
        }
        let st = s.status();
        assert!(st.enabled);
        assert_eq!(
            st.relay_url.as_deref(),
            Some("wss://relay.invalid.example/ws")
        );
        let json = serde_json::to_string(&st).unwrap();
        assert!(!json.contains("rkd_very_secret_token") && !json.to_lowercase().contains("token"));

        s.disable().await.unwrap();
        assert_eq!(tokens.get(), Ok(None));
        assert!(!dir.path().join("sync.json").exists());
        assert_eq!(s.status().state, "off");
        bus.store().close().await;
    }

    #[tokio::test]
    async fn sync_resumes_after_a_restart_only_when_the_token_is_still_there() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(MemoryTokens::default());
        {
            let (s, bus, _m) = service(dir.path(), tokens.clone()).await;
            s.enable("wss://relay.invalid.example/ws", "rkd_tok")
                .await
                .unwrap();
            s.shutdown().await;
            bus.store().close().await;
        }
        let (s, bus, _m) = service(dir.path(), tokens.clone()).await;
        s.resume().await;
        assert!(s.status().enabled, "settings and token survive a restart");
        s.shutdown().await;
        bus.store().close().await;

        tokens.delete().unwrap();
        let (s, bus, _m) = service(dir.path(), tokens).await;
        s.resume().await;
        assert!(!s.status().enabled, "no token, no sync");
        bus.store().close().await;
    }
}
