//! The signed-in session `rook-remote login` leaves behind: a private file with the access token,
//! the refresh token and the (public) project URL and anon key needed to refresh. The access token
//! lives for about an hour, so each run refreshes it when it is about to expire.

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use rook_auth::{Client, Session};
use serde::{Deserialize, Serialize};

#[derive(thiserror::Error, Debug)]
pub enum SessionError {
    #[error("not signed in: run `rook-remote login`")]
    Missing,
    #[error("session file: {0}")]
    File(String),
    #[error("could not refresh the sign-in ({0}): run `rook-remote login` again")]
    Refresh(String),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Stored {
    pub supabase_url: String,
    pub anon_key: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: u64,
}

impl fmt::Debug for Stored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stored")
            .field("supabase_url", &self.supabase_url)
            .field("tokens", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl Stored {
    pub fn new(supabase_url: &str, anon_key: &str, s: &Session) -> Self {
        Self {
            supabase_url: supabase_url.to_string(),
            anon_key: anon_key.to_string(),
            access_token: s.access_token.clone(),
            refresh_token: s.refresh_token.clone(),
            expires_at: s.expires_at,
        }
    }
}

/// `$ROOK_REMOTE_SESSION_FILE`, else `~/.config/rook/remote-session.json` (`%APPDATA%` on Windows).
pub fn default_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ROOK_REMOTE_SESSION_FILE").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("rook").join("remote-session.json"))
}

pub fn load(path: &Path) -> Result<Stored, SessionError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(path) {
            Ok(m) if m.permissions().mode() & 0o077 != 0 => {
                return Err(SessionError::File(
                    "must not be readable by others (chmod 600)".into(),
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(SessionError::Missing);
            }
            Err(e) => return Err(SessionError::File(e.kind().to_string())),
        }
    }
    let raw = std::fs::read_to_string(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => SessionError::Missing,
        k => SessionError::File(k.to_string()),
    })?;
    serde_json::from_str(&raw).map_err(|_| SessionError::File("not a valid session file".into()))
}

/// Write the session so that it is private from the first byte, and replace the old one atomically.
pub fn save(path: &Path, s: &Stored) -> Result<(), SessionError> {
    let io = |e: std::io::Error| SessionError::File(e.kind().to_string());
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Only tighten a directory we may own; ignore failures on shared parents.
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let tmp = dir.join(format!(".remote-session.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let body = serde_json::to_vec(s).map_err(|_| SessionError::File("encode".into()))?;
    let mut f = opts.open(&tmp).map_err(io)?;
    f.write_all(&body).map_err(io)?;
    f.sync_all().map_err(io)?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(io)
}

pub fn remove(path: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// An access token with at least a minute left, refreshing (and saving) when needed.
pub fn fresh_token(path: &Path, now: u64) -> Result<String, SessionError> {
    let stored = load(path)?;
    if stored.expires_at > now + 60 {
        return Ok(stored.access_token);
    }
    let client = Client::new(&stored.supabase_url, &stored.anon_key)
        .map_err(|e| SessionError::Refresh(e.to_string()))?;
    let s = client
        .refresh(&stored.refresh_token)
        .map_err(|e| SessionError::Refresh(e.to_string()))?;
    let next = Stored::new(&stored.supabase_url, &stored.anon_key, &s);
    save(path, &next)?;
    Ok(next.access_token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Stored {
        Stored {
            supabase_url: "https://x.supabase.co".into(),
            anon_key: "anon".into(),
            access_token: "at".into(),
            refresh_token: "rt".into(),
            expires_at: 1000,
        }
    }

    #[test]
    fn saves_privately_and_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("s.json");
        save(&p, &sample()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(load(&p).unwrap().refresh_token, "rt");
        // A second save replaces it and leaves no temp file behind.
        let mut s = sample();
        s.access_token = "at2".into();
        save(&p, &s).unwrap();
        assert_eq!(load(&p).unwrap().access_token, "at2");
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_missing_file_says_to_log_in_and_debug_hides_tokens() {
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(
            load(&d.path().join("none")),
            Err(SessionError::Missing)
        ));
        let shown = format!("{:?}", sample());
        assert!(
            !shown.contains("\"at\"") && !shown.contains("\"rt\""),
            "{shown}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_session_file_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        save(&p, &sample()).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(load(&p), Err(SessionError::File(_))));
    }

    #[test]
    fn a_token_with_time_left_is_used_without_the_network() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        save(&p, &sample()).unwrap(); // expires_at 1000
        assert_eq!(fresh_token(&p, 900).unwrap(), "at");
    }

    #[test]
    fn remove_reports_whether_there_was_a_session() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        assert!(!remove(&p).unwrap());
        save(&p, &sample()).unwrap();
        assert!(remove(&p).unwrap());
    }
}
