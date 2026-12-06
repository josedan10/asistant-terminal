//! The sync client against a real in-process `rook-relay` over loopback WebSockets: what the
//! viewer receives, that nothing private is in it, and that the client recovers on its own.

mod common;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use rook_protocol::{AgentKind, ClientMsg, RemoteCard, RemoteCommand, ServerMsg, SyncRole};
use rook_relay::auth::{Auth, Device, MemoryDevices};
use rook_relay::jwt::testing::{claims, sign, verifier};
use rook_relay::server::{Config, Relay};
use rookd::sessions::{Manager, StartRequest};
use rookd::sync::client::{Backoff, Params, State, Status, run};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

const FAR: u64 = 4_000_000_000;

/// A relay on its own runtime and thread, so stopping it really drops every connection (aborting
/// a spawned server leaves established connections running).
struct TestRelay {
    addr: SocketAddr,
    runtime: Option<tokio::runtime::Runtime>,
}

impl TestRelay {
    async fn start(addr: &str) -> Self {
        let devices = Arc::new(MemoryDevices::default());
        devices.add(
            "rkd_mac",
            Device {
                id: "mac".into(),
                user_id: "user-a".into(),
                name: "Work Mac".into(),
            },
        );
        let auth = Arc::new(Auth::new(verifier(1, "k1"), devices));
        let relay = Relay::new(auth, Config::default());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let addr = addr.to_string();
        let listener = runtime
            .spawn(async move { TcpListener::bind(addr).await.unwrap() })
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        runtime.spawn(async move {
            let _ = relay.serve_on(listener).await;
        });
        Self {
            addr,
            runtime: Some(runtime),
        }
    }

    fn url(&self) -> String {
        // Plain WebSocket on loopback is what the client allows for tests.
        // reason: test relay on loopback only; production is behind TLS. review-by: 2027-06-01
        // nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
        format!("ws://{}/ws", self.addr)
    }

    /// Stop serving and drop every connection.
    async fn stop(mut self) -> SocketAddr {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.addr
    }
}

impl Drop for TestRelay {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

/// Does this message carry the session `id` (as a snapshot or a delta)?
fn has(m: &ServerMsg, id: &str) -> Option<RemoteCard> {
    match m {
        ServerMsg::Snapshot { cards, .. } | ServerMsg::Delta { cards, .. } => {
            cards.iter().find(|c| c.id == id).cloned()
        }
        _ => None,
    }
}

struct Viewer {
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    /// Every text frame received, verbatim.
    raw: Vec<String>,
}

impl Viewer {
    async fn connect(relay: &TestRelay) -> Viewer {
        let (ws, _) = tokio_tungstenite::connect_async(relay.url()).await.unwrap();
        let mut v = Viewer {
            ws,
            raw: Vec::new(),
        };
        let token = sign(
            1,
            "ES256",
            Some("k1"),
            &claims("user-a", FAR, r#","aal":"aal2""#),
        );
        v.send(&ClientMsg::Hello {
            v: 1,
            role: SyncRole::Viewer,
            token,
        })
        .await;
        v
    }

    async fn send(&mut self, m: &ClientMsg) {
        self.ws
            .send(Message::text(serde_json::to_string(m).unwrap()))
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Option<ServerMsg> {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(10), self.ws.next())
                .await
                .ok()??;
            if let Ok(Message::Text(t)) = m {
                self.raw.push(t.to_string());
                return serde_json::from_str(t.as_str()).ok();
            }
        }
    }

    /// Read until `pick` returns something, or time runs out.
    async fn until<T>(
        &mut self,
        secs: u64,
        mut pick: impl FnMut(&ServerMsg) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            let m = tokio::time::timeout(Duration::from_millis(500), self.next()).await;
            if let Ok(Some(msg)) = m
                && let Some(v) = pick(&msg)
            {
                return Some(v);
            }
        }
        None
    }

    /// Wait until `mac` is online, then watch it.
    async fn watch_online(&mut self) {
        let online = self
            .until(10, |m| match m {
                ServerMsg::Computers { computers } => {
                    computers.iter().any(|c| c.online).then_some(())
                }
                _ => None,
            })
            .await;
        assert!(online.is_some(), "the computer never came online");
        self.send(&ClientMsg::Watch {
            computer_id: "mac".into(),
        })
        .await;
    }
}

struct Daemon {
    sessions: Arc<Manager>,
    status: Arc<Mutex<Status>>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
    dir: std::path::PathBuf,
    _tmp: tempfile::TempDir,
    bus: rookd::bus::Bus,
}

fn backoff() -> Backoff {
    Backoff::new(Duration::from_millis(100), Duration::from_millis(400))
}

fn daemon(relay_url: String, token: &str) -> Daemon {
    daemon_with(relay_url, token, |m| m)
}

/// Like `daemon`, with a say in how the session manager is built (e.g. its project registry).
fn daemon_with(relay_url: String, token: &str, prep: impl FnOnce(Manager) -> Manager) -> Daemon {
    // A directory whose name is the kind of thing that must never reach the cloud.
    let tmp = tempfile::Builder::new()
        .prefix("secret-client-project-")
        .tempdir()
        .unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (m, bus) = common::mgr::manager(&dir, common::mgr::noop_awake());
    let sessions = Arc::new(prep(m));
    let status = Arc::new(Mutex::new(Status::default()));
    let (stop, stop_rx) = watch::channel(false);
    let params = Params {
        relay_url,
        token: token.into(),
        bus: bus.clone(),
        sessions: sessions.clone(),
        executor: Arc::new(rookd::sync::commands::Executor::new(
            sessions.clone(),
            bus.store().clone(),
        )),
        status: status.clone(),
        backoff: backoff(),
    };
    let task = tokio::spawn(run(params, stop_rx));
    Daemon {
        sessions,
        status,
        stop,
        task,
        dir,
        _tmp: tmp,
        bus,
    }
}

impl Daemon {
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

    fn state(&self) -> State {
        self.status.lock().unwrap().state
    }

    async fn wait_state(&self, want: State, secs: u64) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if self.state() == want {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
        self.sessions.stop_all().await;
        self.bus.store().close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_board_reaches_a_viewer_with_nothing_private_in_it() {
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    let id = d.start("read x", "fix the login bug").await;
    assert!(
        d.wait_state(State::Online, 10).await,
        "{:?}",
        d.status.lock().unwrap()
    );

    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let card = v
        .until(10, |m| has(m, &id))
        .await
        .expect("the viewer should get the board");
    assert_eq!(card.task.as_deref(), Some("fix the login bug"));

    // Everything the viewer ever received, byte for byte: no directory, no path, no env.
    let all = v.raw.join("\n");
    for leaked in [
        d.dir.to_string_lossy().as_ref(),
        "secret-client-project",
        "cwd",
        "hunter2",
        "ROOK_TEST_SECRET",
        "lastError",
    ] {
        assert!(
            !all.contains(leaked),
            "{leaked:?} leaked to the relay: {all}"
        );
    }
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_session_arrives_as_a_live_delta() {
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    assert!(d.wait_state(State::Online, 10).await);
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let id = d.start("read x", "second job").await;
    let seen = v.until(10, |m| has(m, &id)).await;
    assert!(seen.is_some(), "the new session never reached the viewer");
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_the_relay_restarts_the_client_reconnects_with_a_fresh_board() {
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    let id = d.start("read x", "survives the outage").await;
    assert!(d.wait_state(State::Online, 10).await);

    let addr = relay.stop().await;
    assert!(
        d.wait_state(State::Offline, 10).await,
        "the client should notice"
    );
    assert!(d.status.lock().unwrap().last_error.is_some());

    let relay = TestRelay::start(&addr.to_string()).await;
    assert!(
        d.wait_state(State::Online, 15).await,
        "it should come back by itself"
    );
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let found = v.until(10, |m| has(m, &id)).await;
    assert!(found.is_some(), "the new relay got the whole board again");
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_token_is_explained_and_never_goes_online() {
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_not_paired");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_ne!(d.state(), State::Online);
    let err = d
        .status
        .lock()
        .unwrap()
        .last_error
        .clone()
        .unwrap_or_default();
    assert!(err.contains("rejected the device token"), "{err}");
    assert!(
        !err.contains("rkd_not_paired"),
        "the token must not appear in status: {err}"
    );
    d.shutdown().await;
}

/// A root session that just accepts state changes.
struct Root;
impl rookd::approvals::Waiting for Root {
    fn set_waiting(&self, waiting: bool) -> Option<rook_protocol::SessionState> {
        Some(if waiting {
            rook_protocol::SessionState::NeedsApproval
        } else {
            rook_protocol::SessionState::Running
        })
    }
}

async fn open_approval(d: &Daemon, can_allow: bool) -> (String, Arc<std::sync::atomic::AtomicU8>) {
    open_approval_for(d, "s1", can_allow).await
}

async fn open_approval_for(
    d: &Daemon,
    root: &str,
    can_allow: bool,
) -> (String, Arc<std::sync::atomic::AtomicU8>) {
    let told = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let seen = told.clone();
    let a = d
        .sessions
        .approvals()
        .open(
            rookd::approvals::Request {
                session_id: root.into(),
                parent_id: None,
                root_id: root.into(),
                agent: AgentKind::Claude,
                tool: "Bash".into(),
                action: "touch /secret/path/x".into(),
                risk: rook_protocol::Risk::Low,
                can_allow,
            },
            Box::new(move |allow| {
                seen.store(
                    if allow { 1 } else { 2 },
                    std::sync::atomic::Ordering::SeqCst,
                );
            }),
            Arc::new(Root),
            Duration::from_secs(600),
        )
        .await;
    (a.id, told)
}

async fn command_result(v: &mut Viewer, id: &str) -> (bool, String) {
    v.until(10, |m| match m {
        ServerMsg::CommandResult {
            id: got,
            ok,
            reason,
            ..
        } if got == id => Some((*ok, reason.clone().unwrap_or_default())),
        _ => None,
    })
    .await
    .expect("an answer to the command")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_sees_what_is_waiting_and_approves_it_from_afar() {
    use std::sync::atomic::Ordering;
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    assert!(d.wait_state(State::Online, 10).await);
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let (approval, told) = open_approval(&d, true).await;

    let items = v
        .until(10, |m| match m {
            ServerMsg::Approvals { items, .. } if !items.is_empty() => Some(items.clone()),
            _ => None,
        })
        .await
        .expect("the waiting approval reaches the viewer");
    assert_eq!(items[0].id, approval);
    assert_eq!(items[0].tool, "Bash");
    assert!(items[0].can_allow);

    v.send(&ClientMsg::Command {
        id: "c1".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::Approve {
            approval_id: approval.clone(),
        },
    })
    .await;
    let (ok, _) = command_result(&mut v, "c1").await;
    assert!(ok);
    assert_eq!(
        told.load(Ordering::SeqCst),
        1,
        "the agent was told: allow once"
    );
    // The list empties on the viewer once the answer is in.
    let cleared = v
        .until(10, |m| match m {
            ServerMsg::Approvals { items, .. } if items.is_empty() => Some(()),
            _ => None,
        })
        .await;
    assert!(cleared.is_some());
    // The computer's own audit log says who asked.
    let rows = d.bus.store().audit(None, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].kind.as_str(), rows[0].user_id.as_str(), rows[0].ok),
        ("approve", "user-a", true)
    );
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deny_only_request_cannot_be_approved_remotely_but_can_be_denied() {
    use std::sync::atomic::Ordering;
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    assert!(d.wait_state(State::Online, 10).await);
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let (approval, told) = open_approval(&d, false).await;
    v.send(&ClientMsg::Command {
        id: "c1".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::Approve {
            approval_id: approval.clone(),
        },
    })
    .await;
    let (ok, reason) = command_result(&mut v, "c1").await;
    assert!(!ok);
    assert!(reason.contains("can only be denied"), "{reason}");
    assert_eq!(told.load(Ordering::SeqCst), 0);
    v.send(&ClientMsg::Command {
        id: "c2".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::Deny {
            approval_id: approval,
        },
    })
    .await;
    assert!(command_result(&mut v, "c2").await.0);
    assert_eq!(told.load(Ordering::SeqCst), 2);
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_can_stop_a_session_and_unknown_targets_are_refused_with_a_reason() {
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    assert!(d.wait_state(State::Online, 10).await);
    let id = d.start("sleep 60", "long job").await;
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;

    v.send(&ClientMsg::Command {
        id: "c1".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::Stop {
            session_id: "nope".into(),
        },
    })
    .await;
    let (ok, reason) = command_result(&mut v, "c1").await;
    assert!(!ok);
    assert_eq!(reason, "unknown session");

    v.send(&ClientMsg::Command {
        id: "c2".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::Stop {
            session_id: id.clone(),
        },
    })
    .await;
    assert!(command_result(&mut v, "c2").await.0);
    assert_eq!(
        d.sessions.get(&id).unwrap().state(),
        rook_protocol::SessionState::Stopped
    );

    // The kill switch ends everything still running.
    let other = d.start("sleep 60", "another").await;
    v.send(&ClientMsg::Command {
        id: "c3".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::StopAll,
    })
    .await;
    assert!(command_result(&mut v, "c3").await.0);
    assert_eq!(
        d.sessions.get(&other).unwrap().state(),
        rook_protocol::SessionState::Stopped
    );
    assert_eq!(
        d.bus.store().audit(None, 10).unwrap().len(),
        3,
        "every command is in the log"
    );
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_client_ends_the_connection_promptly() {
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    assert!(d.wait_state(State::Online, 10).await);
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let started = Instant::now();
    d.shutdown().await;
    assert!(started.elapsed() < Duration::from_secs(5));
    let offline = v
        .until(10, |m| match m {
            ServerMsg::Computers { computers } => computers.iter().all(|c| !c.online).then_some(()),
            _ => None,
        })
        .await;
    assert!(offline.is_some(), "the relay saw the computer leave");
}

#[tokio::test(flavor = "multi_thread")]
async fn enabling_through_the_service_syncs_and_disabling_stops_it() {
    use rookd::sync::service::SyncService;
    use rookd::sync::token::{MemoryTokens, TokenStore};

    let relay = TestRelay::start("127.0.0.1:0").await;
    let tmp = tempfile::tempdir().unwrap();
    let (m, bus) = common::mgr::manager(tmp.path(), common::mgr::noop_awake());
    let sessions = Arc::new(m);
    let tokens = Arc::new(MemoryTokens::default());
    let service = SyncService::new(
        tmp.path().join("sync.json"),
        tokens.clone(),
        bus.clone(),
        sessions.clone(),
    );
    let started = StartRequest {
        agent: AgentKind::Generic,
        argv: vec!["sh".into(), "-c".into(), "read x".into()],
        cwd: tmp.path().canonicalize().unwrap(),
        worktree: None,
        env: BTreeMap::new(),
        task: Some("through the service".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: None,
        prompt: None,
        assisted: false,
    };
    let id = sessions.start(started).await.unwrap().id.clone();

    service.enable(&relay.url(), "rkd_mac").await.unwrap();
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    assert!(v.until(10, |m| has(m, &id)).await.is_some());
    assert_eq!(service.status().state, "online");

    service.disable().await.unwrap();
    assert_eq!(tokens.get(), Ok(None));
    let offline = v
        .until(10, |m| match m {
            ServerMsg::Computers { computers } => computers.iter().all(|c| !c.online).then_some(()),
            _ => None,
        })
        .await;
    assert!(offline.is_some(), "disabling closes the connection");
    sessions.stop_all().await;
    bus.store().close().await;
}

// 5E: the project registry decides what a viewer sees.

async fn start_in(d: &Daemon, cwd: &std::path::Path, task: &str) -> String {
    let req = StartRequest {
        agent: AgentKind::Generic,
        argv: vec!["sh".into(), "-c".into(), "read x".into()],
        cwd: cwd.to_path_buf(),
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
    d.sessions.start(req).await.unwrap().id.clone()
}

fn two_folders() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    let (a, b) = (root.join("alpha"), root.join("beta"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    (t, a, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn with_projects_only_their_sessions_are_shared_and_labelled_without_a_path() {
    let (_t, a, b) = two_folders();
    let relay = TestRelay::start("127.0.0.1:0").await;
    let a2 = a.clone();
    let d = daemon_with(relay.url(), "rkd_mac", move |m| {
        let p = rookd::projects::Projects::in_memory();
        p.add("alpha-app", &a2).unwrap();
        m.with_projects(p)
    });
    let mine = start_in(&d, &a, "shared work").await;
    let other = start_in(&d, &b, "private work").await;
    assert!(d.wait_state(State::Online, 10).await);

    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let card = v
        .until(10, |m| has(m, &mine))
        .await
        .expect("the shared session");
    assert_eq!(card.project.as_deref(), Some("alpha-app"));
    // Give any (wrong) delta for the other session time to arrive.
    let leaked = v.until(2, |m| has(m, &other)).await;
    assert!(
        leaked.is_none(),
        "an unregistered session reached the viewer"
    );
    let all = v.raw.join("\n");
    for (what, secret) in [
        ("the first folder path", a.to_string_lossy().into_owned()),
        ("the second folder path", b.to_string_lossy().into_owned()),
        ("the unshared task text", "private work".to_string()),
    ] {
        // Name what leaked, never print it.
        assert!(!all.contains(&secret), "{what} reached the viewer");
    }
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn registering_a_project_while_syncing_rebuilds_what_viewers_see() {
    let (_t, a, b) = two_folders();
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    let mine = start_in(&d, &a, "alpha work").await;
    let other = start_in(&d, &b, "beta work").await;
    assert!(d.wait_state(State::Online, 10).await);
    {
        let mut v = Viewer::connect(&relay).await;
        v.watch_online().await;
        // Both cards can arrive in one snapshot, so collect them in a single wait.
        let mut seen = std::collections::HashSet::new();
        let both = v
            .until(10, |m| {
                for id in [&mine, &other] {
                    if has(m, id).is_some() {
                        seen.insert(id.clone());
                    }
                }
                (seen.len() == 2).then_some(())
            })
            .await;
        assert!(both.is_some(), "nothing registered shares all");
    }

    d.sessions.projects().add("alpha", &a).unwrap();
    // The client reconnects with the new rules.
    let left = Instant::now() + Duration::from_secs(5);
    while d.state() == State::Online && Instant::now() < left {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(d.wait_state(State::Online, 10).await);

    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let card = v.until(10, |m| has(m, &mine)).await.expect("alpha stays");
    assert_eq!(card.project.as_deref(), Some("alpha"));
    assert!(
        v.until(2, |m| has(m, &other)).await.is_none(),
        "beta is hidden now"
    );
    d.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn approvals_of_unregistered_sessions_are_not_shown() {
    let (_t, a, b) = two_folders();
    let relay = TestRelay::start("127.0.0.1:0").await;
    let a2 = a.clone();
    let d = daemon_with(relay.url(), "rkd_mac", move |m| {
        let p = rookd::projects::Projects::in_memory();
        p.add("alpha", &a2).unwrap();
        m.with_projects(p)
    });
    let mine = start_in(&d, &a, "shared").await;
    let other = start_in(&d, &b, "private").await;
    assert!(d.wait_state(State::Online, 10).await);
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    let (hidden, _) = open_approval_for(&d, &other, true).await;
    let (shown, _) = open_approval_for(&d, &mine, true).await;
    let items = v
        .until(10, |m| match m {
            ServerMsg::Approvals { items, .. } if !items.is_empty() => Some(items.clone()),
            _ => None,
        })
        .await
        .expect("the shared session's approval");
    assert!(items.iter().any(|i| i.id == shown));
    assert!(
        items.iter().all(|i| i.id != hidden),
        "a private approval leaked"
    );
    d.shutdown().await;
}
