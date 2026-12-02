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
    // A directory whose name is the kind of thing that must never reach the cloud.
    let tmp = tempfile::Builder::new()
        .prefix("secret-client-project-")
        .tempdir()
        .unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (m, bus) = common::mgr::manager(&dir, common::mgr::noop_awake());
    let sessions = Arc::new(m);
    let status = Arc::new(Mutex::new(Status::default()));
    let (stop, stop_rx) = watch::channel(false);
    let params = Params {
        relay_url,
        token: token.into(),
        bus: bus.clone(),
        sessions: sessions.clone(),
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

#[tokio::test(flavor = "multi_thread")]
async fn commands_are_refused_until_remote_commands_are_enabled() {
    let relay = TestRelay::start("127.0.0.1:0").await;
    let d = daemon(relay.url(), "rkd_mac");
    assert!(d.wait_state(State::Online, 10).await);
    let mut v = Viewer::connect(&relay).await;
    v.watch_online().await;
    v.send(&ClientMsg::Command {
        id: "c1".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::StopAll,
    })
    .await;
    let reply = v
        .until(10, |m| match m {
            ServerMsg::CommandResult { id, ok, reason, .. } if id == "c1" => {
                Some((*ok, reason.clone()))
            }
            _ => None,
        })
        .await
        .expect("an answer");
    assert!(!reply.0);
    assert!(reply.1.unwrap_or_default().contains("not enabled"));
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
