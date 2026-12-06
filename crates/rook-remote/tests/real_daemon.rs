//! The whole chain with nothing stood in: a real `rookd` sync client and session manager, a real
//! relay, and the real `rook-remote` binary, over loopback. What the terminal sees and what it
//! can do must match what the computer actually did.

#[path = "../../rookd/tests/common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rook_protocol::{AgentKind, Risk, SessionState};
use rook_relay::auth::{Auth, Device, MemoryDevices};
use rook_relay::jwt::testing::{claims, sign, verifier};
use rook_relay::server::{Config, Relay};
use rookd::approvals::{Request, Waiting};
use rookd::sessions::{Manager, StartRequest};
use rookd::sync::client::{Backoff, Params, State, Status, run};
use tokio::sync::watch;

const FAR: u64 = 4_000_000_000;

struct Root;
impl Waiting for Root {
    fn set_waiting(&self, waiting: bool) -> Option<SessionState> {
        Some(if waiting {
            SessionState::NeedsApproval
        } else {
            SessionState::Running
        })
    }
}

struct Chain {
    relay_url: String,
    sessions: Arc<Manager>,
    status: Arc<Mutex<Status>>,
    dir: std::path::PathBuf,
    token: tempfile::TempDir,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    store: rookd::store::Store,
    _tmp: tempfile::TempDir,
}

async fn chain() -> Chain {
    let devices = Arc::new(MemoryDevices::default());
    devices.add(
        "rkd_mac",
        Device {
            id: "mac".into(),
            user_id: "user-a".into(),
            name: "work-mac".into(),
        },
    );
    let relay = Relay::new(
        Arc::new(Auth::new(verifier(1, "k1"), devices)),
        Config::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { relay.serve_on(listener).await.unwrap() });
    // Plain WebSocket on loopback only, as in the other tests.
    // reason: test relay on loopback only. review-by: 2027-06-01
    // nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
    let relay_url = format!("ws://{addr}/ws");

    let tmp = tempfile::Builder::new()
        .prefix("secret-client-project-")
        .tempdir()
        .unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (m, bus) = common::mgr::manager(&dir, common::mgr::noop_awake());
    let sessions = Arc::new(m);
    let status = Arc::new(Mutex::new(Status::default()));
    let (stop, stop_rx) = watch::channel(false);
    let store = bus.store().clone();
    let task = tokio::spawn(run(
        Params {
            relay_url: relay_url.clone(),
            token: "rkd_mac".into(),
            bus: bus.clone(),
            sessions: sessions.clone(),
            executor: Arc::new(rookd::sync::commands::Executor::new(
                sessions.clone(),
                store.clone(),
            )),
            status: status.clone(),
            backoff: Backoff::new(Duration::from_millis(100), Duration::from_millis(400)),
        },
        stop_rx,
    ));

    let token = tempfile::tempdir().unwrap();
    let path = token.path().join("token");
    let jwt = sign(
        1,
        "ES256",
        Some("k1"),
        &claims("user-a", FAR, r#","aal":"aal2""#),
    );
    std::fs::write(&path, jwt).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    Chain {
        relay_url,
        sessions,
        status,
        dir,
        token,
        stop,
        task,
        store,
        _tmp: tmp,
    }
}

impl Chain {
    async fn online(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if self.status.lock().unwrap().state == State::Online {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the daemon never came online: {:?}", self.status.lock());
    }

    async fn start(&self, script: &str, task: &str) -> String {
        let req = StartRequest {
            agent: AgentKind::Generic,
            argv: vec!["sh".into(), "-c".into(), script.into()],
            cwd: self.dir.clone(),
            worktree: None,
            env: BTreeMap::new(),
            task: Some(task.into()),
            rows: 24,
            cols: 80,
            isolate: true,
            adapter: None,
            prompt: None,
            assisted: false,
        };
        self.sessions.start(req).await.unwrap().id.clone()
    }

    async fn ask(&self, root: &str, can_allow: bool) -> (String, Arc<AtomicU8>) {
        let told = Arc::new(AtomicU8::new(0));
        let seen = told.clone();
        let a = self
            .sessions
            .approvals()
            .open(
                Request {
                    session_id: root.into(),
                    parent_id: None,
                    root_id: root.into(),
                    agent: AgentKind::Claude,
                    tool: "Bash".into(),
                    action: "cargo test".into(),
                    risk: Risk::Low,
                    can_allow,
                },
                Box::new(move |allow| seen.store(if allow { 1 } else { 2 }, Ordering::SeqCst)),
                Arc::new(Root),
                Duration::from_secs(600),
            )
            .await;
        (a.id, told)
    }

    async fn remote(&self, args: &[&str]) -> Output {
        let relay = self.relay_url.clone();
        let file = self.token.path().join("token");
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        tokio::task::spawn_blocking(move || {
            Command::new(env!("CARGO_BIN_EXE_rook-remote"))
                .arg("--relay")
                .arg(relay)
                .arg("--token-file")
                .arg(file)
                .args(args)
                .env_remove("ROOK_REMOTE_TOKEN")
                .output()
                .unwrap()
        })
        .await
        .unwrap()
    }

    /// `rook-remote watch --once` until `want` shows up (the board takes a moment to arrive).
    async fn watch_until(&self, want: &str) -> String {
        for _ in 0..50 {
            let o = self.remote(&["watch", "work-mac", "--once"]).await;
            let text = String::from_utf8_lossy(&o.stdout).into_owned();
            if text.contains(want) {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("`{want}` never showed up in rook-remote watch");
    }

    async fn wait_state(&self, id: &str, want: SessionState) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if self.sessions.get(id).unwrap().state() == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{id} never reached {want:?}");
    }

    async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
        self.sessions.stop_all().await;
        self.store.close().await;
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_terminal_sees_the_real_board_and_nothing_private() {
    let c = chain().await;
    let id = c.start("read x", "fix the login bug").await;
    c.online().await;
    let text = c.watch_until("fix the login bug").await;
    assert!(text.contains(&id), "the board lists the session id: {text}");
    for private in [
        c.dir.to_string_lossy().as_ref(),
        "secret-client-project",
        "ROOK_TEST_SECRET",
        "hunter2",
    ] {
        assert!(!text.contains(private), "{private:?} reached the terminal");
    }
    c.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn approve_from_the_terminal_tells_the_agent_and_is_audited() {
    let c = chain().await;
    let id = c.start("read x", "needs a yes").await;
    let (approval, told) = c.ask(&id, true).await;
    c.online().await;
    c.watch_until(&approval).await;

    let o = c.remote(&["approve", "work-mac", &approval]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).contains("done"), "{}", out(&o));
    assert_eq!(
        told.load(Ordering::SeqCst),
        1,
        "the agent was told: allow once"
    );

    let rows = c.store.audit(None, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].kind.as_str(), rows[0].user_id.as_str(), rows[0].ok),
        ("approve", "user-a", true)
    );
    c.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deny_only_request_cannot_be_approved_from_the_terminal() {
    let c = chain().await;
    let id = c.start("read x", "dangerous").await;
    let (approval, told) = c.ask(&id, false).await;
    c.online().await;
    c.watch_until(&approval).await;

    let o = c.remote(&["approve", "work-mac", &approval]).await;
    assert!(!o.status.success(), "{}", out(&o));
    assert_eq!(told.load(Ordering::SeqCst), 0, "the agent was not told yes");

    let o = c.remote(&["deny", "work-mac", &approval]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(told.load(Ordering::SeqCst), 2, "denying is always allowed");
    c.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_and_the_kill_switch_end_real_sessions() {
    let c = chain().await;
    let one = c.start("sleep 30", "one").await;
    let two = c.start("sleep 30", "two").await;
    c.online().await;
    c.watch_until("two").await;

    let o = c.remote(&["stop", "work-mac", &one]).await;
    assert!(o.status.success(), "{}", err(&o));
    c.wait_state(&one, SessionState::Stopped).await;

    let o = c.remote(&["stop-all", "work-mac"]).await;
    assert!(o.status.success(), "{}", err(&o));
    c.wait_state(&two, SessionState::Stopped).await;
    c.shutdown().await;
}
