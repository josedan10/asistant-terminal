//! Where the token-signing public keys (a JWKS) come from: a file, or the identity provider's own
//! address (for Supabase, `https://<project>.supabase.co/auth/v1/.well-known/jwks.json`).
//!
//! Both are re-read on a timer, so rotating a signing key needs no restart and no manual copy. A
//! fetch that fails or returns nothing usable never replaces keys the relay already holds.

use std::path::PathBuf;
use std::time::Duration;

#[derive(thiserror::Error, Debug)]
pub enum KeyError {
    #[error("the keys address must use https (plain http is only allowed for localhost)")]
    Insecure,
    #[error("could not read the keys file: {0}")]
    File(String),
    #[error("could not fetch the keys: {0}")]
    Fetch(String),
}

/// A JWKS is a handful of small keys; anything bigger is not one.
const MAX_BYTES: u64 = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
const PLAIN: &str = "http://";

#[derive(Debug, Clone)]
pub enum KeySource {
    File(PathBuf),
    Url(String),
}

fn host_of(rest: &str) -> &str {
    let authority = rest.split('/').next().unwrap_or("");
    if authority.starts_with('[') {
        return authority.split_inclusive(']').next().unwrap_or("");
    }
    authority.split(':').next().unwrap_or("")
}

impl KeySource {
    /// A keys address, checked: https, or http to this computer only.
    pub fn url(url: &str) -> Result<Self, KeyError> {
        let url = url.trim();
        let ok = url.starts_with("https://")
            || url
                .strip_prefix(PLAIN)
                .is_some_and(|r| matches!(host_of(r), "localhost" | "127.0.0.1" | "[::1]"));
        if !ok || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(KeyError::Insecure);
        }
        Ok(Self::Url(url.to_string()))
    }

    /// Read the keys. Blocking: call from `spawn_blocking` in async code.
    pub fn load(&self) -> Result<String, KeyError> {
        match self {
            Self::File(p) => {
                std::fs::read_to_string(p).map_err(|e| KeyError::File(e.kind().to_string()))
            }
            Self::Url(u) => fetch(u),
        }
    }

    /// Words for logs and errors; an address carries no secret, a path none either.
    pub fn describe(&self) -> String {
        match self {
            Self::File(p) => p.display().to_string(),
            Self::Url(u) => u.clone(),
        }
    }
}

fn fetch(url: &str) -> Result<String, KeyError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        // A redirect could send the relay to somewhere that was never checked.
        .max_redirects(0)
        .build()
        .into();
    let mut res = agent
        .get(url)
        .call()
        .map_err(|e| KeyError::Fetch(clean(&e.to_string())))?;
    let status = res.status().as_u16();
    if status != 200 {
        return Err(KeyError::Fetch(format!("the server answered {status}")));
    }
    res.body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_string()
        .map_err(|e| KeyError::Fetch(clean(&e.to_string())))
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(160).collect()
}
