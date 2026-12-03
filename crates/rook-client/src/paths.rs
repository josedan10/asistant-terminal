//! Where the daemon keeps its files.
//!
//! Layout under the Rook home:
//! - `run/` (0700): `rookd.sock` (0600) and `rookd.lock`
//! - `rook.db`: the SQLite store

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// Longest usable socket path: `sun_path` is 104 bytes on macOS, 108 on Linux, minus the NUL.
pub const MAX_SOCKET_PATH: usize = if cfg!(target_os = "macos") { 103 } else { 107 };

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub home: PathBuf,
}

impl Paths {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    /// `ROOK_HOME` if set, else the platform data directory.
    pub fn resolve() -> io::Result<Self> {
        platform_home(|k| std::env::var_os(k), cfg!(target_os = "macos"))
            .map(Self::new)
            .ok_or_else(|| {
                io::Error::other("cannot determine the Rook home: set ROOK_HOME or HOME")
            })
    }

    pub fn run_dir(&self) -> PathBuf {
        self.home.join("run")
    }
    pub fn socket(&self) -> PathBuf {
        self.run_dir().join("rookd.sock")
    }
    pub fn lock(&self) -> PathBuf {
        self.run_dir().join("rookd.lock")
    }
    pub fn db(&self) -> PathBuf {
        self.home.join("rook.db")
    }
    /// Optional session policy (`policy::Policy` JSON); defaults apply when absent.
    pub fn policy(&self) -> PathBuf {
        self.home.join("policy.json")
    }
    /// Optional price table override (`prices::PriceTable` JSON).
    pub fn prices(&self) -> PathBuf {
        self.home.join("prices.json")
    }
    /// Isolated per-agent profiles (`profiles::Profiles`).
    pub fn profiles(&self) -> PathBuf {
        self.home.join("profiles")
    }
    /// Extra model ids for the launcher's dropdown (`models::Custom`), optional.
    pub fn models(&self) -> PathBuf {
        self.home.join("models.json")
    }
    /// Sync settings (`sync::config::SyncConfig`): no secrets, the token lives in the OS keychain.
    pub fn sync(&self) -> PathBuf {
        self.home.join("sync.json")
    }
    /// Folders that may be shown to remote viewers (`projects::Projects`).
    pub fn projects(&self) -> PathBuf {
        self.home.join("projects.json")
    }
    /// Scratch working directory for the plan-usage refresh run (kept empty).
    pub fn refresh(&self) -> PathBuf {
        self.home.join("refresh")
    }
    /// Git worktrees rookd creates for agents (`worktrees::Worktrees`).
    pub fn worktrees(&self) -> PathBuf {
        self.home.join("worktrees")
    }
    pub fn logs(&self) -> PathBuf {
        self.home.join("logs")
    }

    /// Unix socket paths are short (`sun_path`): fail early with an actionable message.
    pub fn check_socket_len(&self) -> io::Result<()> {
        let len = self.socket().as_os_str().len();
        if len > MAX_SOCKET_PATH {
            return Err(io::Error::other(format!(
                "socket path is {len} bytes but Unix sockets allow at most {MAX_SOCKET_PATH}; \
                 set ROOK_HOME to a shorter directory"
            )));
        }
        Ok(())
    }

    /// Create the home and `run/` with owner-only permissions (tightened if they already exist).
    pub fn ensure(&self) -> io::Result<()> {
        for dir in [&self.home, &self.run_dir(), &self.logs()] {
            fs::create_dir_all(dir)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
}

/// Resolve the home from an environment lookup (injected for tests).
pub fn platform_home(env: impl Fn(&str) -> Option<OsString>, macos: bool) -> Option<PathBuf> {
    let non_empty = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(home) = non_empty("ROOK_HOME") {
        return Some(home);
    }
    if macos {
        return non_empty("HOME").map(|h| h.join("Library/Application Support/Rook"));
    }
    non_empty("XDG_DATA_HOME")
        .map(|d| d.join("rook"))
        .or_else(|| non_empty("HOME").map(|h| h.join(".local/share/rook")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn rook_home_wins_everywhere() {
        let e = env(&[("ROOK_HOME", "/x/rook"), ("HOME", "/h")]);
        assert_eq!(platform_home(&e, true), Some(PathBuf::from("/x/rook")));
        assert_eq!(platform_home(&e, false), Some(PathBuf::from("/x/rook")));
    }

    #[test]
    fn macos_uses_application_support() {
        let e = env(&[("HOME", "/h")]);
        assert_eq!(
            platform_home(e, true),
            Some(PathBuf::from("/h/Library/Application Support/Rook"))
        );
    }

    #[test]
    fn linux_prefers_xdg_data_home_then_home() {
        let e = env(&[("XDG_DATA_HOME", "/d"), ("HOME", "/h")]);
        assert_eq!(platform_home(e, false), Some(PathBuf::from("/d/rook")));
        let e = env(&[("HOME", "/h")]);
        assert_eq!(
            platform_home(e, false),
            Some(PathBuf::from("/h/.local/share/rook"))
        );
    }

    #[test]
    fn empty_values_are_ignored() {
        let e = env(&[("ROOK_HOME", ""), ("HOME", "")]);
        assert_eq!(platform_home(e, false), None);
    }

    #[test]
    fn socket_path_length_is_checked() {
        assert!(Paths::new("/tmp/rk").check_socket_len().is_ok());
        let long = Paths::new(format!("/{}", "x".repeat(MAX_SOCKET_PATH)));
        let err = long.check_socket_len().unwrap_err().to_string();
        assert!(err.contains("ROOK_HOME"), "{err}");
    }

    #[test]
    fn ensure_creates_owner_only_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let p = Paths::new(tmp.path().join("home"));
        p.ensure().unwrap();
        for dir in [&p.home, &p.run_dir()] {
            let mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", dir.display());
        }
    }
}
