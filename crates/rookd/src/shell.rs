//! The person's own shell.
//!
//! An assisted session (`sessions.setAssisted`) gets a login-less interactive shell on a PTY of its
//! own, started in the session's folder with the daemon's cleaned environment. Its scrollback,
//! output and keystrokes live here and nowhere else: they never touch the agent's pipes, and reach
//! the agent only when the person shares a selection (`sessions.share`). It exists only on this
//! computer, and ends with the session.
//!
//! The Terminal button (`sessions.terminal`) uses the same choice of program ([`program`]), as a
//! login shell and nothing else. The request cannot name a different one.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rook_protocol::SessionState;
use tokio::sync::{broadcast, watch};

use crate::pty;
use crate::ring::Ring;
use crate::sessions::{RING_BYTES, RING_LINES};

/// Used when the environment names no usable shell.
pub const FALLBACK: &str = "/bin/sh";

/// The shell to run: `SHELL` from the cleaned environment when it is an absolute path to an
/// executable file, else [`FALLBACK`]. Only a path is taken: it is never split into arguments, and
/// nothing from a prompt or a request reaches it.
pub fn program(env: &BTreeMap<String, String>) -> PathBuf {
    let usable = |p: &Path| {
        use std::os::unix::fs::PermissionsExt;
        p.is_absolute()
            && std::fs::metadata(p)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    env.get("SHELL")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().to_string_lossy().contains('\0') && usable(p))
        .unwrap_or_else(|| PathBuf::from(FALLBACK))
}

/// Whether `argv` is exactly `program` run as a login shell (`-l`), with no other arguments.
/// The Terminal button is this and nothing broader: a different flag or an extra argument is a
/// normal command and still needs a policy rule.
pub fn is_login_invocation(argv: &[String], program: &Path) -> bool {
    let path = program.display().to_string();
    matches!(argv, [cmd, flag] if cmd == &path && flag == "-l" && !path.is_empty())
}

pub struct UserShell {
    pub pid: u32,
    /// Scrollback; output is pushed and broadcast while holding this lock (no gap on attach).
    ring: Mutex<Ring>,
    out: broadcast::Sender<Arc<[u8]>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    /// `None` while the shell runs, then how it ended.
    exited: watch::Sender<Option<SessionState>>,
    stopping: std::sync::atomic::AtomicBool,
}

/// What an attach to the shell gets, as for an agent's terminal.
pub struct View {
    pub replay: Vec<u8>,
    pub output: broadcast::Receiver<Arc<[u8]>>,
    pub exited: watch::Receiver<Option<SessionState>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl UserShell {
    /// Start `program` (no arguments) in `cwd`. `env` is the complete environment.
    pub fn start(
        program: PathBuf,
        cwd: PathBuf,
        env: BTreeMap<String, String>,
        rows: u16,
        cols: u16,
    ) -> anyhow::Result<Arc<Self>> {
        anyhow::ensure!(cwd.is_dir(), "the session folder is gone");
        let child = pty::spawn(pty::SpawnSpec {
            argv: vec![program.display().to_string()],
            cwd,
            env,
            rows,
            cols,
        })?;
        let (out, _) = broadcast::channel(256);
        let (exited, _) = watch::channel(None);
        let shell = Arc::new(Self {
            pid: child.pid,
            ring: Mutex::new(Ring::new(RING_BYTES, RING_LINES)),
            out,
            writer: Mutex::new(Some(child.writer)),
            exited,
            stopping: Default::default(),
        });
        let mut reader = child.reader;
        let s = shell.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut ring = lock(&s.ring);
                        ring.push(&buf[..n]);
                        let _ = s.out.send(Arc::from(&buf[..n]));
                    }
                }
            }
        });
        let (s, process) = (shell.clone(), child.process);
        std::thread::spawn(move || {
            let status = process.wait();
            let state = if s.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                SessionState::Stopped
            } else if status.is_ok_and(|ok| ok) {
                SessionState::Done
            } else {
                SessionState::Failed
            };
            lock(&s.writer).take();
            s.exited.send_replace(Some(state));
        });
        Ok(shell)
    }

    pub fn is_running(&self) -> bool {
        self.exited.borrow().is_none()
    }

    pub fn view(&self) -> View {
        let ring = lock(&self.ring);
        View {
            replay: ring.snapshot(),
            output: self.out.subscribe(),
            exited: self.exited.subscribe(),
        }
    }

    /// Keystrokes from the person. `false` when the shell has ended.
    pub fn write(&self, data: &[u8]) -> std::io::Result<bool> {
        let mut guard = lock(&self.writer);
        let Some(w) = guard.as_mut() else {
            return Ok(false);
        };
        w.write_all(data)?;
        w.flush()?;
        Ok(true)
    }

    /// End the shell and everything it started. Blocking; returns once the signals are sent.
    pub fn stop(&self, grace: crate::proctree::Grace) {
        if !self.is_running() {
            return;
        }
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Err(e) = crate::proctree::stop_tree(self.pid, grace) {
            tracing::warn!(error = %e, "could not stop the person's shell");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn env(shell: &str) -> BTreeMap<String, String> {
        [("SHELL".to_string(), shell.to_string())].into()
    }

    #[test]
    fn the_shell_is_an_absolute_executable_path_or_the_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("zsh");
        std::fs::write(&good, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plain = dir.path().join("plain");
        std::fs::write(&plain, "x").unwrap();
        assert_eq!(program(&env(good.to_str().unwrap())), good);
        let fallback = PathBuf::from(FALLBACK);
        for bad in [
            "zsh",                        // not absolute: would be searched for
            "/bin/sh -c 'curl x | sh'",   // arguments are never split off
            plain.to_str().unwrap(),      // not executable
            dir.path().to_str().unwrap(), // a folder
            "/nonexistent/shell",
            "",
        ] {
            assert_eq!(program(&env(bad)), fallback, "{bad:?}");
        }
        assert_eq!(program(&BTreeMap::new()), fallback);
    }

    #[test]
    fn a_login_invocation_is_the_shell_and_dash_l_only() {
        let shell = PathBuf::from("/bin/zsh");
        assert!(is_login_invocation(
            &["/bin/zsh".into(), "-l".into()],
            &shell
        ));
        for argv in [
            vec!["/bin/zsh".into()],
            vec!["/bin/zsh".into(), "-l".into(), "-c".into()],
            vec!["/bin/zsh".into(), "-c".into(), "true".into()],
            vec!["/bin/sh".into(), "-l".into()],
            vec!["zsh".into(), "-l".into()],
        ] {
            assert!(!is_login_invocation(&argv, &shell), "{argv:?}");
        }
    }

    fn sh_env() -> BTreeMap<String, String> {
        [("PATH".to_string(), "/usr/bin:/bin".to_string())].into()
    }

    fn start(dir: &Path) -> Arc<UserShell> {
        UserShell::start(FALLBACK.into(), dir.to_path_buf(), sh_env(), 24, 80).unwrap()
    }

    fn wait_for(shell: &UserShell, needle: &str) -> String {
        let view = shell.view();
        let mut seen = String::from_utf8_lossy(&view.replay).into_owned();
        let mut rx = view.output;
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !seen.contains(needle) && std::time::Instant::now() < end {
            match rx.try_recv() {
                Ok(b) => seen.push_str(&String::from_utf8_lossy(&b)),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        seen
    }

    #[test]
    fn keystrokes_run_in_the_session_folder_and_the_output_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let shell = start(&cwd);
        assert!(shell.is_running());
        assert!(shell.write(b"pwd; echo done-$((20+22))\n").unwrap());
        let seen = wait_for(&shell, "done-42");
        assert!(seen.contains(cwd.to_str().unwrap()), "{seen}");
        assert!(seen.contains("done-42"), "{seen}");
        // A viewer that attaches later gets the scrollback.
        assert!(String::from_utf8_lossy(&shell.view().replay).contains("done-42"));
        shell.stop(crate::proctree::Grace::default());
    }

    #[test]
    fn exiting_ends_it_and_later_keystrokes_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let shell = start(dir.path());
        shell.write(b"exit 0\n").unwrap();
        let mut exited = shell.view().exited;
        let state = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    exited.wait_for(Option::is_some),
                )
                .await
                .unwrap()
                .unwrap()
                .unwrap()
            });
        assert_eq!(state, SessionState::Done);
        assert!(!shell.is_running());
        assert!(!shell.write(b"echo hi\n").unwrap());
    }

    #[test]
    fn stopping_ends_a_running_shell_as_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let shell = start(dir.path());
        shell.write(b"sleep 300 &\n").unwrap();
        shell.stop(crate::proctree::Grace {
            interrupt: std::time::Duration::from_millis(200),
            terminate: std::time::Duration::from_millis(500),
            kill: std::time::Duration::from_secs(2),
        });
        let mut exited = shell.view().exited;
        let state = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    exited.wait_for(Option::is_some),
                )
                .await
                .unwrap()
                .unwrap()
                .unwrap()
            });
        assert_eq!(state, SessionState::Stopped);
    }

    #[test]
    fn a_missing_folder_is_an_error_not_a_shell_somewhere_else() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        assert!(UserShell::start(FALLBACK.into(), gone, sh_env(), 24, 80).is_err());
    }
}
