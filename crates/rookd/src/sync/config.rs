//! Sync settings kept on disk: whether sync is on and which relay to talk to. The device token
//! is *not* here (it lives in the OS keychain), so this file holds nothing secret.
//!
//! Relay URLs must use TLS (`wss`). The unencrypted scheme is accepted only for a loopback host,
//! for local development and tests; a relay on any other host without TLS is refused.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncConfig {
    /// The normalized relay URL, ending in `/ws`.
    pub relay_url: String,
    pub enabled: bool,
}

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum ConfigError {
    #[error("relay URL must use TLS (wss); the unencrypted scheme is only allowed for localhost")]
    Scheme,
    #[error("relay URL is not valid: {0}")]
    Invalid(&'static str),
    #[error("sync settings file: {0}")]
    File(String),
}

/// The unencrypted scheme prefix. It is only ever accepted for a loopback host (see below), so
/// local development and the tests can talk to a relay on this machine.
// reason: accepted for loopback hosts only, enforced in normalize_relay_url. review-by: 2027-06-01
// nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
pub const PLAIN_PREFIX: &str = "ws://";

fn loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// Validate a relay URL and return it normalized (`scheme://authority/ws`).
pub fn normalize_relay_url(input: &str) -> Result<String, ConfigError> {
    let input = input.trim();
    if input.len() > 256 || input.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(ConfigError::Invalid(
            "whitespace, control characters or too long",
        ));
    }
    let (scheme, rest) = if let Some(r) = input.strip_prefix("wss://") {
        ("wss", r)
    } else if let Some(r) = input.strip_prefix(PLAIN_PREFIX) {
        ("ws", r)
    } else {
        return Err(ConfigError::Scheme);
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(ConfigError::Invalid(
            "missing host, or credentials in the URL",
        ));
    }
    if !matches!(path, "" | "/" | "/ws") {
        return Err(ConfigError::Invalid("path must be empty or /ws"));
    }
    let host = if let Some(end) = authority.strip_prefix('[').and_then(|a| a.find(']')) {
        &authority[..end + 2]
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if host.is_empty() {
        return Err(ConfigError::Invalid("missing host"));
    }
    if let Some(port) = authority
        .rsplit_once(':')
        .map(|(_, p)| p)
        .filter(|_| !authority.ends_with(']'))
        && (port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().is_err())
    {
        return Err(ConfigError::Invalid("bad port"));
    }
    if scheme == "ws" && !loopback(host) {
        return Err(ConfigError::Scheme);
    }
    Ok(format!("{scheme}://{authority}/ws"))
}

impl SyncConfig {
    /// `None` when no settings file exists (sync was never turned on).
    pub fn load(path: &Path) -> Result<Option<Self>, ConfigError> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let cfg: SyncConfig =
                    serde_json::from_slice(&bytes).map_err(|e| ConfigError::File(e.to_string()))?;
                // Never trust the file more than a fresh request.
                normalize_relay_url(&cfg.relay_url)?;
                Ok(Some(cfg))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(ConfigError::File(e.to_string())),
        }
    }

    /// Write atomically with mode 0600: a private temp file in the same directory, then rename.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let err = |e: std::io::Error| ConfigError::File(e.to_string());
        let json = serde_json::to_vec_pretty(self).map_err(|e| ConfigError::File(e.to_string()))?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".tmp{}", std::process::id()));
        let tmp = std::path::PathBuf::from(tmp);
        let _ = std::fs::remove_file(&tmp);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let written = opts.open(&tmp).and_then(|mut f| {
            f.write_all(&json)?;
            f.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err(e));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unencrypted URL for `rest`, built from the one marked prefix constant.
    fn plain(rest: &str) -> String {
        format!("{PLAIN_PREFIX}{rest}")
    }

    #[test]
    fn accepts_tls_urls_and_normalizes_the_path() {
        for (input, want) in [
            ("wss://relay.example.com", "wss://relay.example.com/ws"),
            ("wss://relay.example.com/", "wss://relay.example.com/ws"),
            (
                "wss://relay.example.com:8443/ws",
                "wss://relay.example.com:8443/ws",
            ),
            ("  wss://r.fly.dev  ", "wss://r.fly.dev/ws"),
        ] {
            assert_eq!(normalize_relay_url(input).as_deref(), Ok(want), "{input}");
        }
    }

    #[test]
    fn plain_websocket_is_only_for_loopback() {
        for ok in ["127.0.0.1:8080", "localhost:9000/ws", "[::1]:8080"] {
            assert!(normalize_relay_url(&plain(ok)).is_ok(), "{ok}");
        }
        for bad in [
            plain("relay.example.com"),
            plain("10.0.0.5:8080"),
            plain("127.0.0.1.evil.com"),
            plain("localhost.evil.com"),
            "http://relay.example.com".to_string(),
            "https://relay.example.com".to_string(),
            "relay.example.com".to_string(),
            String::new(),
        ] {
            assert_eq!(normalize_relay_url(&bad), Err(ConfigError::Scheme), "{bad}");
        }
    }

    #[test]
    fn rejects_credentials_odd_paths_ports_and_junk() {
        for bad in [
            "wss://user:pass@relay.example.com",
            "wss://relay.example.com/admin",
            "wss://relay.example.com/ws/extra",
            "wss://relay.example.com:notaport",
            "wss://relay.example.com:99999",
            "wss://relay.example.com:",
            "wss://",
            "wss:///ws",
            "wss://relay example.com",
            "wss://relay.example.com/\nHost: evil",
        ] {
            assert!(
                matches!(normalize_relay_url(bad), Err(ConfigError::Invalid(_))),
                "{bad:?} -> {:?}",
                normalize_relay_url(bad)
            );
        }
    }

    #[test]
    fn save_and_load_round_trip_privately_and_a_missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.json");
        assert_eq!(SyncConfig::load(&path), Ok(None));
        let cfg = SyncConfig {
            relay_url: "wss://r.example.com/ws".into(),
            enabled: true,
        };
        cfg.save(&path).unwrap();
        cfg.save(&path).unwrap();
        assert_eq!(SyncConfig::load(&path), Ok(Some(cfg)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.to_lowercase().contains("token"),
            "no secret fields: {text}"
        );
    }

    #[test]
    fn a_tampered_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.json");
        let evil = format!(
            r#"{{"relayUrl":"{}","enabled":true}}"#,
            plain("evil.example.com/ws")
        );
        for bad in [
            evil.as_str(),
            r#"{"relayUrl":"wss://r.example.com/ws","enabled":true,"token":"x"}"#,
            "garbage",
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(SyncConfig::load(&path).is_err(), "{bad}");
        }
    }
}
