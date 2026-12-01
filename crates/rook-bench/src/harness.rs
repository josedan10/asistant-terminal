//! A private `rookd` for benchmarks: its own home, a policy that allows `sh`, stopped on drop.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rook_client::client::Client;
use rook_client::paths::Paths;
use serde_json::json;

/// Stops the daemon (gracefully, so its sessions are cleaned up) and removes the temp home.
pub struct Daemon {
    child: Child,
    rookd: PathBuf,
    home: tempfile::TempDir,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = Command::new(&self.rookd)
            .arg("stop")
            .env("ROOK_HOME", self.home.path())
            .stdout(Stdio::null())
            .status();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A short, randomly named, owner-only home (macOS sockets must fit in 103 bytes, so prefer
/// `/tmp` over the long per-user temp dir). Its policy allows `sh` without approval.
pub fn temp_home() -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("rkb");
    let home = if Path::new("/tmp").is_dir() {
        builder.tempdir_in("/tmp")
    } else {
        builder.tempdir()
    }
    .context("creating a private temp home")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700))?;
    }
    std::fs::write(
        home.path().join("policy.json"),
        r#"{"rules":[{"command":"sh","decision":"allow"}]}"#,
    )?;
    Ok(home)
}

impl Daemon {
    /// Launch `rookd run` in a fresh home and wait until it answers `hello`.
    pub fn start(rookd: &Path) -> Result<(Self, Client)> {
        let home = temp_home()?;
        let child = Command::new(rookd)
            .arg("run")
            .env("ROOK_HOME", home.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("launching {}", rookd.display()))?;
        let daemon = Daemon {
            child,
            rookd: rookd.to_path_buf(),
            home,
        };
        let socket = Paths::new(daemon.home()).socket();
        let deadline = Instant::now() + Duration::from_secs(15);
        let client = loop {
            match Client::connect_hello(&socket) {
                Ok(c) => break c,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => bail!("rookd did not become ready: {e}"),
            }
        };
        Ok((daemon, client))
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }
}

/// Start a PTY session running `script` under `sh -c`, in the daemon's home.
pub fn start_shell(client: &mut Client, home: &Path, script: &str) -> Result<()> {
    let cwd = home.canonicalize()?;
    client
        .call(
            "sessions.start",
            json!({ "agent": "generic", "command": ["sh", "-c", script], "cwd": cwd }),
        )
        .context("starting a session")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_home_is_short_private_and_allows_sh() {
        let home = temp_home().unwrap();
        assert!(home.path().to_string_lossy().len() < 40);
        let policy = std::fs::read_to_string(home.path().join("policy.json")).unwrap();
        assert!(policy.contains(r#""command":"sh""#));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "home must be owner-only");
        }
    }
}
