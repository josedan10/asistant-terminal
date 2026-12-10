//! End-to-end: the real `rookd` binary against a temporary Rook home.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::cargo::cargo_bin;
use rookd::client::{Client, ClientError};
use rookd::paths::Paths;
use rookd::rpc::{HELLO_REQUIRED, PROTOCOL_MISMATCH};
use rookd::store::Store;
use serde_json::{Value, json};

struct Daemon {
    child: Child,
    paths: Paths,
}

impl Daemon {
    fn start(home: &Path) -> Self {
        Self::start_with(home, &[])
    }

    fn start_with(home: &Path, envs: &[(&str, &str)]) -> Self {
        let child = Command::new(cargo_bin("rookd"))
            .arg("run")
            .env("ROOK_HOME", home)
            .envs(envs.iter().copied())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let d = Self {
            child,
            paths: Paths::new(home),
        };
        d.wait_ready();
        d
    }

    fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if Client::connect_hello(&self.paths.socket()).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("rookd did not become ready");
    }

    fn client(&self) -> Client {
        Client::connect_hello(&self.paths.socket()).unwrap()
    }

    fn cli(&self, cmd: &str) -> std::process::Output {
        rookd(&self.paths.home, cmd)
    }

    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("rookd did not exit");
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn rookd(home: &Path, cmd: &str) -> std::process::Output {
    Command::new(cargo_bin("rookd"))
        .arg(cmd)
        .env("ROOK_HOME", home)
        .output()
        .unwrap()
}

fn stdout(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

// S1.1
#[test]
fn run_status_stop_lifecycle() {
    let h = home();
    let mut d = Daemon::start(h.path());
    let status = d.cli("status");
    assert!(status.status.success());
    let out = stdout(&status);
    assert!(out.contains("running"), "{out}");
    assert!(out.contains(&format!("pid {}", d.child.id())), "{out}");

    let stop = d.cli("stop");
    assert!(stop.status.success(), "{}", stdout(&stop));
    assert!(d.wait_exit().success());
    assert!(
        !d.paths.socket().exists(),
        "socket must be removed on shutdown"
    );
}

// S1.2
#[test]
fn status_and_stop_without_a_daemon_report_not_running() {
    let h = home();
    for cmd in ["status", "stop"] {
        let o = rookd(h.path(), cmd);
        assert_eq!(o.status.code(), Some(1), "{cmd}");
        assert!(stdout(&o).contains("not running"), "{cmd}: {}", stdout(&o));
    }
}

// S1.3
#[test]
fn a_second_instance_refuses_to_start() {
    let h = home();
    let d = Daemon::start(h.path());
    let second = rookd(h.path(), "run");
    assert_eq!(second.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));
    assert!(
        d.cli("status").status.success(),
        "the first daemon keeps serving"
    );
}

// S1.4
#[test]
fn a_stale_socket_from_a_crash_is_replaced() {
    let h = home();
    let paths = Paths::new(h.path());
    paths.ensure().unwrap();
    drop(UnixListener::bind(paths.socket()).unwrap()); // leaves the socket file behind
    assert!(paths.socket().exists());
    let d = Daemon::start(h.path());
    assert!(d.cli("status").status.success());
}

// S2.1
#[test]
fn socket_and_run_dir_are_owner_only() {
    let h = home();
    let d = Daemon::start(h.path());
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&d.paths.run_dir()), 0o700);
    assert_eq!(mode(&d.paths.socket()), 0o600);
}

// S2.2
#[test]
fn an_oversize_frame_closes_that_connection_only() {
    let h = home();
    let d = Daemon::start(h.path());
    let mut c = d.client();
    let big = vec![b'x'; rookd::server::MAX_FRAME + 10];
    let reply: Value = serde_json::from_str(&c.raw(&big).unwrap()).unwrap();
    assert_eq!(reply["error"]["code"], -32600);
    assert!(
        c.call("daemon.status", Value::Null).is_err(),
        "connection is closed"
    );
    assert!(
        d.client().call("daemon.status", Value::Null).is_ok(),
        "daemon keeps serving"
    );
}

// S3.1, S3.2 over the real socket
#[test]
fn hello_is_required_and_version_checked_over_the_socket() {
    let h = home();
    let d = Daemon::start(h.path());
    let mut c = Client::connect(&d.paths.socket()).unwrap();
    match c.call("daemon.status", Value::Null) {
        Err(ClientError::Rpc { code, .. }) => assert_eq!(code, HELLO_REQUIRED),
        other => panic!("{other:?}"),
    }
    match c.call("rook.hello", json!({ "protocolVersion": 2 })) {
        Err(ClientError::Rpc { code, .. }) => assert_eq!(code, PROTOCOL_MISMATCH),
        other => panic!("{other:?}"),
    }
    let ok = c
        .call("rook.hello", json!({ "protocolVersion": 1 }))
        .unwrap();
    assert_eq!(ok["daemonVersion"], env!("CARGO_PKG_VERSION"));
}

// S4.4
#[test]
fn events_persist_across_daemon_restarts() {
    let h = home();
    let paths = Paths::new(h.path());
    paths.ensure().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let store = Store::open(paths.db()).unwrap();
        store.append(common::started("s1", 1)).await.unwrap();
        store
            .append(common::message("s1", 2, "kept"))
            .await
            .unwrap();
        store.close().await;
    });

    for _ in 0..2 {
        let mut d = Daemon::start(h.path());
        let tail = d
            .client()
            .call("events.tail", json!({ "sessionId": "s1" }))
            .unwrap();
        let texts: Vec<&str> = tail
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["event"]["kind"]["text"].as_str())
            .collect();
        assert_eq!(texts, vec!["kept"]);
        let sessions = d.client().call("sessions.list", json!({})).unwrap();
        assert_eq!(sessions[0]["id"], "s1");
        assert!(d.cli("stop").status.success());
        assert!(d.wait_exit().success());
    }
}

#[test]
fn sigterm_shuts_down_cleanly() {
    let h = home();
    let mut d = Daemon::start(h.path());
    let killed = Command::new("kill")
        .arg("-TERM")
        .arg(d.child.id().to_string())
        .status()
        .unwrap();
    assert!(killed.success());
    assert!(d.wait_exit().success());
    assert!(!d.paths.socket().exists());
}

#[test]
fn a_too_long_home_fails_with_an_actionable_message() {
    let h = home();
    let long = h.path().join("x".repeat(rookd::paths::MAX_SOCKET_PATH));
    let o = rookd(&long, "run");
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("set ROOK_HOME to a shorter directory"));
}

fn wait_session(c: &mut Client, id: &str, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let live = c.call("sessions.live", json!({})).unwrap();
        let state = live
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .map(|s| s["state"].clone());
        if state == Some(json!(want)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("session {id} never reached {want}");
}

// R9 + R10 + R8 end to end: policy file, secrets not inherited, sessions stopped on shutdown.
#[test]
fn sessions_over_the_socket_with_policy_clean_env_and_shutdown() {
    let h = home();
    std::fs::write(
        h.path().join("policy.json"),
        r#"{"rules":[{"command":"sh","decision":"allow"}]}"#,
    )
    .unwrap();
    let mut d = Daemon::start_with(h.path(), &[("ROOK_TEST_SECRET", "hunter2")]);
    let mut c = d.client();
    let cwd = h.path().canonicalize().unwrap();
    let start = |c: &mut Client, script: &str| {
        c.call(
            "sessions.start",
            json!({ "agent": "generic", "command": ["sh", "-c", script], "cwd": cwd }),
        )
    };

    // Exits 0 only if the daemon's secret is not visible to the child.
    let r = start(
        &mut c,
        r#"test -z "$ROOK_TEST_SECRET" && test -n "$ROOK_SESSION_ID""#,
    )
    .unwrap();
    wait_session(&mut c, r["sessionId"].as_str().unwrap(), "done");

    let denied = c.call(
        "sessions.start",
        json!({ "agent": "generic", "command": ["sh"], "cwd": "/" , "worktree": cwd }),
    );
    assert!(
        matches!(denied, Err(ClientError::Rpc { code: -32010, .. })),
        "{denied:?}"
    );

    let r = start(&mut c, "sleep 300").unwrap();
    let pid = r["pid"].as_u64().unwrap() as u32;
    wait_session(&mut c, r["sessionId"].as_str().unwrap(), "running");
    assert_eq!(c.call("daemon.status", Value::Null).unwrap()["running"], 1);

    assert!(d.cli("stop").status.success());
    assert!(d.wait_exit().success());
    assert!(
        !common::pid_alive(pid),
        "session process outlived the daemon"
    );
}

// 4A R1: policy.allow over the socket persists an exact tool rule (private file) and rejects bad names.
#[test]
fn policy_allow_writes_the_rule_and_rejects_bad_names() {
    let h = home();
    let mut d = Daemon::start(h.path());
    let mut c = d.client();
    let r = c.call("policy.allow", json!({ "tool": "Edit" })).unwrap();
    assert_eq!(r["changed"], true);
    let again = c.call("policy.allow", json!({ "tool": "Edit" })).unwrap();
    assert_eq!(again["changed"], false);
    for bad in ["", "Ed*", "a b"] {
        let e = c.call("policy.allow", json!({ "tool": bad }));
        assert!(
            matches!(e, Err(ClientError::Rpc { code: -32602, .. })),
            "{bad:?}: {e:?}"
        );
    }
    let path = h.path().join("policy.json");
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved["tools"],
        json!([{ "tool": "Edit", "decision": "allow" }])
    );
    assert_eq!(saved["rules"][0]["command"], "claude", "defaults kept");
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }
    assert!(d.cli("stop").status.success());
    assert!(d.wait_exit().success());
}

// 4B R5/R6 over the socket: force-stop a stubborn session, restart it, and the errors.
#[test]
fn stop_force_and_restart_over_the_socket() {
    let h = home();
    std::fs::write(
        h.path().join("policy.json"),
        r#"{"rules":[{"command":"sh","decision":"allow"}]}"#,
    )
    .unwrap();
    let mut d = Daemon::start(h.path());
    let mut c = d.client();
    let cwd = h.path().canonicalize().unwrap();
    let r = c
        .call(
            "sessions.start",
            json!({ "agent": "generic", "command": ["sh", "-c", "trap '' INT TERM; while :; do sleep 1; done"], "cwd": cwd }),
        )
        .unwrap();
    let id = r["sessionId"].as_str().unwrap().to_string();
    wait_session(&mut c, &id, "running");

    let busy = c.call("sessions.restart", json!({ "sessionId": id }));
    assert!(
        matches!(busy, Err(ClientError::Rpc { code: -32602, .. })),
        "{busy:?}"
    );
    let stopped = c
        .call("sessions.stop", json!({ "sessionId": id, "force": true }))
        .unwrap();
    assert_eq!(stopped["stoppedWith"], "kill");
    wait_session(&mut c, &id, "stopped");

    let again = c
        .call("sessions.restart", json!({ "sessionId": id }))
        .unwrap();
    assert_eq!(again["restartedFrom"], id.as_str());
    let new_id = again["sessionId"].as_str().unwrap();
    assert_ne!(new_id, id);
    wait_session(&mut c, new_id, "running");

    let unknown = c.call("sessions.restart", json!({ "sessionId": "nope" }));
    assert!(
        matches!(unknown, Err(ClientError::Rpc { code: -32012, .. })),
        "{unknown:?}"
    );
    assert!(d.cli("stop").status.success());
    assert!(d.wait_exit().success());
}

// 4C R8 over the socket: create a worktree of a temp repo, run a session in it, list, remove.
#[test]
fn worktrees_over_the_socket() {
    let git = |cwd: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    let h = home();
    std::fs::write(
        h.path().join("policy.json"),
        r#"{"rules":[{"command":"sh","decision":"allow"}]}"#,
    )
    .unwrap();
    let repo = tempfile::tempdir().unwrap();
    let repo_path = repo.path().canonicalize().unwrap();
    git(&repo_path, &["init", "-q"]);
    std::fs::write(repo_path.join("a.txt"), "one").unwrap();
    git(&repo_path, &["add", "."]);
    git(&repo_path, &["commit", "-q", "-m", "first"]);

    let mut d = Daemon::start(h.path());
    let mut c = d.client();
    let bad = c.call("worktrees.create", json!({ "repo": h.path() }));
    assert!(
        matches!(bad, Err(ClientError::Rpc { code: -32602, .. })),
        "{bad:?}"
    );

    let made = c
        .call("worktrees.create", json!({ "repo": repo_path }))
        .unwrap();
    let id = made["id"].as_str().unwrap().to_string();
    let path = std::path::PathBuf::from(made["path"].as_str().unwrap());
    assert!(path.join("a.txt").is_file());
    assert!(path.starts_with(h.path().canonicalize().unwrap().join("worktrees")));

    // A session runs inside it and sees the checked-out file.
    let r = c
        .call(
            "sessions.start",
            json!({ "agent": "generic", "command": ["sh", "-c", "test -f a.txt"], "cwd": path }),
        )
        .unwrap();
    wait_session(&mut c, r["sessionId"].as_str().unwrap(), "done");

    let listed = c.call("worktrees.list", json!({})).unwrap();
    assert_eq!(listed["worktrees"][0]["id"], id.as_str());
    assert_eq!(listed["worktrees"][0]["dirty"], false);

    std::fs::write(path.join("scratch.txt"), "x").unwrap();
    let status = c
        .call("directories.status", json!({ "paths": [path] }))
        .unwrap();
    assert_eq!(status["directories"][0]["git"], true);
    assert_eq!(status["directories"][0]["branch"], format!("rook/{id}"));
    assert!(status["directories"][0]["changedFiles"].as_u64().unwrap() >= 1);
    let relative = c.call("directories.status", json!({ "paths": ["relative"] }));
    assert!(
        matches!(relative, Err(ClientError::Rpc { code: -32602, .. })),
        "{relative:?}"
    );
    // The sweep keeps what has uncommitted changes, however old.
    let kept = c
        .call("worktrees.sweep", json!({ "maxAgeSecs": 0 }))
        .unwrap();
    assert_eq!(kept["worktrees"]["keptDirty"], json!([id]));
    assert!(path.exists());
    let bad = c.call("worktrees.sweep", json!({ "maxAge": 1 }));
    assert!(
        matches!(bad, Err(ClientError::Rpc { code: -32602, .. })),
        "{bad:?}"
    );
    let dirty = c.call("worktrees.remove", json!({ "id": id }));
    assert!(
        matches!(dirty, Err(ClientError::Rpc { code: -32602, .. })),
        "{dirty:?}"
    );
    c.call("worktrees.remove", json!({ "id": id, "force": true }))
        .unwrap();
    assert!(!path.exists());
    let gone = c.call("worktrees.remove", json!({ "id": id }));
    assert!(
        matches!(gone, Err(ClientError::Rpc { code: -32015, .. })),
        "{gone:?}"
    );
    assert!(d.cli("stop").status.success());
    assert!(d.wait_exit().success());
}

// 3A R2/R4: a viewer subscribes over the real socket and sees a new session arrive as a delta,
// while calls on the same connection still get their replies.
#[test]
fn the_board_streams_over_the_socket() {
    let h = home();
    std::fs::write(
        h.path().join("policy.json"),
        r#"{"rules":[{"command":"sh","decision":"allow"}]}"#,
    )
    .unwrap();
    let mut d = Daemon::start(h.path());
    let mut viewer = d.client();
    let snapshot = viewer.call("board.subscribe", json!({})).unwrap();
    assert_eq!(snapshot["cards"], json!([]));
    let cwd = h.path().canonicalize().unwrap();
    let r = d
        .client()
        .call(
            "sessions.start",
            json!({ "agent": "generic", "command": ["sh", "-c", "sleep 300"], "cwd": cwd, "task": "watch me" }),
        )
        .unwrap();
    let id = r["sessionId"].as_str().unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = None;
    while seen.is_none() && Instant::now() < deadline {
        if let Some(n) = viewer
            .read_notification(Duration::from_millis(500))
            .unwrap()
        {
            assert_eq!(n.method, "board.delta");
            seen = n.params["cards"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == id.as_str() && c["state"] == "running")
                .cloned();
        }
    }
    let card = seen.expect("the new session reached the viewer");
    assert_eq!(card["task"], "watch me");
    // A call on the subscribed connection still gets its own reply.
    assert_eq!(
        viewer.call("daemon.status", Value::Null).unwrap()["running"],
        1
    );
    assert_eq!(
        viewer.call("board.unsubscribe", Value::Null).unwrap()["ok"],
        true
    );
    assert!(d.cli("stop").status.success());
    assert!(d.wait_exit().success());
}

// R15: the service dry run renders the unit for this platform and changes nothing.
#[test]
fn service_install_dry_run_prints_the_plan_only() {
    let h = home();
    let user_home = h.path().join("user");
    std::fs::create_dir_all(&user_home).unwrap();
    for (action, needle) in [("install", "would write"), ("uninstall", "would remove")] {
        let o = Command::new(cargo_bin("rookd"))
            .args(["service", action, "--dry-run"])
            .env("ROOK_HOME", h.path())
            .env("HOME", &user_home)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let out = stdout(&o);
        assert!(out.contains(needle), "{out}");
        if cfg!(target_os = "macos") {
            assert!(out.contains("rook.rookd"), "{out}");
        } else {
            assert!(out.contains("rookd.service"), "{out}");
        }
        if action == "install" {
            assert!(
                out.contains(&h.path().display().to_string()),
                "ROOK_HOME is passed: {out}"
            );
        }
    }
    let entries = std::fs::read_dir(&user_home).unwrap().count();
    assert_eq!(entries, 0, "dry run must not write anything");
}

/// A Codex home with one session log whose newest reading is `pct` (windows reset in an hour).
fn codex_home_with_log(dir: &Path, pct: f64) -> std::path::PathBuf {
    let home = dir.join("codex");
    let log = home.join("sessions/2026/12/02");
    std::fs::create_dir_all(&log).unwrap();
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let line = format!(
        r#"{{"type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"plan_type":"plus","primary":{{"used_percent":{pct},"window_minutes":300,"resets_at":{}}},"secondary":{{"used_percent":{pct},"window_minutes":10080,"resets_at":{}}}}}}}}}"#,
        now_s + 3600,
        now_s + 86_400
    );
    std::fs::write(
        log.join("rollout-2026-12-02T10-00-00-abc.jsonl"),
        format!("{line}\n"),
    )
    .unwrap();
    home
}

// Plan usage from Codex sessions Rook did not start: read from Codex's own log, labelled as such.
#[test]
fn plan_usage_follows_codex_logs_outside_rook_and_can_be_switched_off() {
    let h = home();
    let codex = codex_home_with_log(h.path(), 41.0);
    let mut d = Daemon::start_with(h.path(), &[("CODEX_HOME", codex.to_str().unwrap())]);
    let mut c = d.client();
    let deadline = Instant::now() + Duration::from_secs(10);
    let plans = loop {
        let p = c.call("usage.plans", json!({})).unwrap();
        if p.as_array().is_some_and(|a| a.len() == 2) || Instant::now() > deadline {
            break p;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let plans = plans.as_array().unwrap();
    assert_eq!(plans.len(), 2, "{plans:?}");
    assert!(
        plans
            .iter()
            .all(|p| p["provider"] == "openai" && p["source"] == "parsed_log")
    );
    assert!(plans.iter().all(|p| p["usedPct"] == 41.0));
    assert!(d.cli("stop").status.success());
    assert!(d.wait_exit().success());

    // With watching turned off in the policy, the same log is never read.
    let off = home();
    let codex = codex_home_with_log(off.path(), 41.0);
    std::fs::write(
        off.path().join("policy.json"),
        r#"{"rules":[],"watchCodexLogs":false}"#,
    )
    .unwrap();
    let mut d = Daemon::start_with(off.path(), &[("CODEX_HOME", codex.to_str().unwrap())]);
    let mut c = d.client();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        c.call("usage.plans", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(d.cli("stop").status.success());
    assert!(d.wait_exit().success());
}
