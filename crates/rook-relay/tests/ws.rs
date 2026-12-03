//! The relay over real WebSockets: handshake, routing between a daemon and viewers, and the
//! limits. Each test runs its own relay on an ephemeral loopback port.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rook_protocol::{
    AgentKind, CardTokens, ClientMsg, RemoteCard, RemoteCommand, ServerMsg, SessionState, SyncRole,
};
use rook_relay::auth::{Auth, Device, MemoryDevices, token_hash};
use rook_relay::hub::{Limits, close};
use rook_relay::jwt::testing::{claims, sign, verifier};
use rook_relay::pairing::{MemoryPairing, PairingStore};
use rook_relay::server::{Config, Relay};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const FAR: u64 = 4_000_000_000;

struct Server {
    addr: std::net::SocketAddr,
    devices: Arc<MemoryDevices>,
    relay: Arc<Relay>,
}

async fn start(cfg: Config) -> Server {
    start_with(cfg, None).await
}

/// Like `start`, but the relay checks daemons against `store` instead of the in-memory devices.
async fn start_with(cfg: Config, store: Option<Arc<dyn rook_relay::auth::DeviceStore>>) -> Server {
    let devices = Arc::new(MemoryDevices::default());
    for (token, id, user) in [
        ("rkd_mac", "mac", "user-a"),
        ("rkd_pc", "pc", "user-b"),
        ("rkd_mac2", "mac2", "user-a"),
    ] {
        devices.add(
            token,
            Device {
                id: id.into(),
                user_id: user.into(),
                name: format!("name-{id}"),
            },
        );
    }
    let checked: Arc<dyn rook_relay::auth::DeviceStore> = match store {
        Some(s) => s,
        None => devices.clone(),
    };
    let auth = Arc::new(Auth::new(verifier(1, "k1"), checked));
    let relay = Relay::new(auth, cfg);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = relay.clone();
    tokio::spawn(async move { serving.serve_on(listener).await.unwrap() });
    Server {
        addr,
        devices,
        relay,
    }
}

fn viewer_token(user: &str, aal: &str) -> String {
    sign(
        1,
        "ES256",
        Some("k1"),
        &claims(user, FAR, &format!(r#","aal":"{aal}""#)),
    )
}

#[derive(Debug)]
enum Event {
    Msg(ServerMsg),
    Closed(Option<u16>),
}

struct Client(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Client {
    async fn connect(s: &Server) -> Client {
        // Plain (unencrypted) WebSocket is intended here: the test relay listens on loopback
        // only, and production runs behind TLS.
        // reason: test relay on loopback only; production is behind TLS. review-by: 2027-06-01
        // nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
        let url = format!("ws://{}/ws", s.addr);
        let (ws, _) = connect_async(url).await.unwrap();
        Client(ws)
    }

    async fn send(&mut self, m: &ClientMsg) {
        self.send_raw(&serde_json::to_string(m).unwrap()).await;
    }

    async fn send_raw(&mut self, text: &str) {
        let _ = self.0.send(Message::text(text.to_string())).await;
    }

    async fn next(&mut self) -> Event {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(5), self.0.next())
                .await
                .expect("timed out waiting for the relay");
            match m {
                Some(Ok(Message::Text(t))) => {
                    return Event::Msg(serde_json::from_str(t.as_str()).expect("a server message"));
                }
                Some(Ok(Message::Close(f))) => return Event::Closed(f.map(|f| u16::from(f.code))),
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return Event::Closed(None),
            }
        }
    }

    async fn msg(&mut self) -> ServerMsg {
        match self.next().await {
            Event::Msg(m) => m,
            Event::Closed(c) => panic!("closed ({c:?}) while waiting for a message"),
        }
    }

    /// Skip anything until the connection closes; returns the close code.
    async fn closed(&mut self) -> Option<u16> {
        loop {
            if let Event::Closed(c) = self.next().await {
                return c;
            }
        }
    }

    async fn hello(&mut self, role: SyncRole, token: &str) {
        self.send(&ClientMsg::Hello {
            v: 1,
            role,
            token: token.into(),
        })
        .await;
    }
}

async fn daemon(s: &Server, token: &str) -> Client {
    let mut c = Client::connect(s).await;
    c.hello(SyncRole::Daemon, token).await;
    assert!(matches!(c.msg().await, ServerMsg::Ready { .. }));
    c
}

async fn viewer(s: &Server, user: &str) -> Client {
    let mut c = Client::connect(s).await;
    c.hello(SyncRole::Viewer, &viewer_token(user, "aal2")).await;
    assert!(matches!(c.msg().await, ServerMsg::Ready { .. }));
    assert!(matches!(c.msg().await, ServerMsg::Computers { .. }));
    c
}

fn card(id: &str) -> RemoteCard {
    RemoteCard {
        id: id.into(),
        parent_id: None,
        root_id: id.into(),
        agent: AgentKind::Claude,
        state: SessionState::Running,
        task: Some("fix the bug".into()),
        step: None,
        created_at: 1,
        updated_at: 1,
        tokens: CardTokens::default(),
        cost_usd: 0.0,
        cost_estimated_usd: 0.0,
        pending_approvals: 0,
        project: None,
    }
}

#[tokio::test]
async fn the_handshake_accepts_good_credentials_for_both_roles() {
    let s = start(Config::default()).await;
    let mut d = Client::connect(&s).await;
    d.hello(SyncRole::Daemon, "rkd_mac").await;
    assert_eq!(
        d.msg().await,
        ServerMsg::Ready {
            user_id: "user-a".into(),
            device_id: Some("mac".into())
        }
    );
    let mut v = Client::connect(&s).await;
    v.hello(SyncRole::Viewer, &viewer_token("user-a", "aal2"))
        .await;
    assert_eq!(
        v.msg().await,
        ServerMsg::Ready {
            user_id: "user-a".into(),
            device_id: None
        }
    );
}

#[tokio::test]
async fn bad_handshakes_are_closed_with_the_right_code_and_route_nothing() {
    let s = start(Config::default()).await;
    let cases: Vec<(&str, String, u16)> = vec![
        ("not json", "garbage".into(), close::BAD_FRAME),
        (
            "first frame is not a hello",
            r#"{"type":"ping"}"#.into(),
            close::BAD_FRAME,
        ),
        (
            "unknown field",
            r#"{"type":"hello","v":1,"role":"daemon","token":"rkd_mac","admin":true}"#.into(),
            close::BAD_FRAME,
        ),
        (
            "wrong version",
            r#"{"type":"hello","v":2,"role":"daemon","token":"rkd_mac"}"#.into(),
            close::BAD_VERSION,
        ),
        (
            "unknown device token",
            r#"{"type":"hello","v":1,"role":"daemon","token":"rkd_nope"}"#.into(),
            close::UNAUTHORIZED,
        ),
        (
            "viewer without MFA",
            format!(
                r#"{{"type":"hello","v":1,"role":"viewer","token":"{}"}}"#,
                viewer_token("user-a", "aal1")
            ),
            close::UNAUTHORIZED,
        ),
        (
            "viewer with a device token",
            r#"{"type":"hello","v":1,"role":"viewer","token":"rkd_mac"}"#.into(),
            close::UNAUTHORIZED,
        ),
        (
            "daemon with a user token",
            format!(
                r#"{{"type":"hello","v":1,"role":"daemon","token":"{}"}}"#,
                viewer_token("user-a", "aal2")
            ),
            close::UNAUTHORIZED,
        ),
        (
            "forged algorithm",
            format!(
                r#"{{"type":"hello","v":1,"role":"viewer","token":"{}"}}"#,
                sign(
                    1,
                    "none",
                    Some("k1"),
                    &claims("user-a", FAR, r#","aal":"aal2""#)
                )
            ),
            close::UNAUTHORIZED,
        ),
    ];
    for (name, frame, want) in cases {
        let mut c = Client::connect(&s).await;
        c.send_raw(&frame).await;
        assert_eq!(c.closed().await, Some(want), "{name}");
    }
}

#[tokio::test]
async fn silence_before_hello_and_binary_frames_are_closed() {
    let s = start(Config {
        hello_timeout: Duration::from_millis(200),
        ..Config::default()
    })
    .await;
    let mut quiet = Client::connect(&s).await;
    assert_eq!(quiet.closed().await, Some(close::BAD_FRAME));

    let s = start(Config::default()).await;
    let mut d = daemon(&s, "rkd_mac").await;
    let _ = d.0.send(Message::Binary(vec![1, 2, 3].into())).await;
    assert_eq!(d.closed().await, Some(close::BAD_FRAME));
}

#[tokio::test]
async fn an_oversize_frame_closes_the_connection() {
    let s = start(Config::default()).await;
    let mut d = daemon(&s, "rkd_mac").await;
    d.send_raw(&format!(
        r#"{{"type":"ping","pad":"{}"}}"#,
        "x".repeat(70_000)
    ))
    .await;
    // axum refuses the frame itself (close 1009) or we close it as a bad frame; either way it ends.
    let _ = d.closed().await;
    // The relay is still serving others.
    let _ = viewer(&s, "user-a").await;
}

#[tokio::test]
async fn a_viewer_watches_a_daemons_board_live_and_a_late_one_gets_the_cache() {
    let s = start(Config::default()).await;
    let mut d = daemon(&s, "rkd_mac").await;
    let mut v = viewer(&s, "user-a").await;
    d.send(&ClientMsg::Snapshot {
        seq: 1,
        cards: vec![card("s1")],
    })
    .await;
    v.send(&ClientMsg::Watch {
        computer_id: "mac".into(),
    })
    .await;
    // The watch may race the snapshot; either way the viewer ends with the board.
    let first = v.msg().await;
    match first {
        ServerMsg::Snapshot {
            computer_id, cards, ..
        } => {
            assert_eq!((computer_id.as_str(), cards.len()), ("mac", 1));
        }
        other => panic!("{other:?}"),
    }
    d.send(&ClientMsg::Delta {
        seq: 2,
        cards: vec![card("s2")],
        removed: vec![],
    })
    .await;
    assert!(matches!(v.msg().await, ServerMsg::Delta { seq: 2, .. }));
    let mut late = viewer(&s, "user-a").await;
    late.send(&ClientMsg::Watch {
        computer_id: "mac".into(),
    })
    .await;
    match late.msg().await {
        ServerMsg::Snapshot { cards, seq, .. } => assert_eq!((cards.len(), seq), (2, 2)),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_command_goes_to_the_daemon_and_the_result_comes_back() {
    let s = start(Config::default()).await;
    let mut d = daemon(&s, "rkd_mac").await;
    let mut v = viewer(&s, "user-a").await;
    // Presence arrives when the daemon is already online; ignore it and send a command.
    v.send(&ClientMsg::Command {
        id: "c1".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::Stop {
            session_id: "s1".into(),
        },
    })
    .await;
    match d.msg().await {
        ServerMsg::Command { id, by, command } => {
            assert_eq!(id, "c1");
            assert_eq!(by, "user-a", "the relay stamps who asked");
            assert_eq!(
                command,
                RemoteCommand::Stop {
                    session_id: "s1".into()
                }
            );
        }
        other => panic!("{other:?}"),
    }
    d.send(&ClientMsg::CommandResult {
        id: "c1".into(),
        ok: true,
        reason: None,
    })
    .await;
    assert_eq!(
        v.msg().await,
        ServerMsg::CommandResult {
            id: "c1".into(),
            computer_id: "mac".into(),
            ok: true,
            reason: None
        }
    );
}

#[tokio::test]
async fn approvals_travel_from_the_daemon_to_watchers_of_the_same_user_only() {
    let s = start(Config::default()).await;
    let mut d = daemon(&s, "rkd_mac").await;
    let mut v = viewer(&s, "user-a").await;
    let mut other = viewer(&s, "user-b").await;
    v.send(&ClientMsg::Watch {
        computer_id: "mac".into(),
    })
    .await;
    d.send(&ClientMsg::Approvals {
        items: vec![rook_protocol::RemoteApproval {
            id: "s1.a0".into(),
            session_id: "s1".into(),
            agent: AgentKind::Claude,
            tool: "Bash".into(),
            action: "touch x".into(),
            risk: rook_protocol::Risk::Low,
            can_allow: true,
            expires_at: 1,
        }],
    })
    .await;
    match v.msg().await {
        ServerMsg::Approvals { computer_id, items } => {
            assert_eq!((computer_id.as_str(), items.len()), ("mac", 1));
        }
        other => panic!("{other:?}"),
    }
    // User b never hears about it: its next message is the answer to its own ping.
    other.send(&ClientMsg::Ping).await;
    assert!(matches!(other.msg().await, ServerMsg::Pong));
}

#[tokio::test]
async fn users_are_isolated_over_the_wire() {
    let s = start(Config::default()).await;
    let mut a_daemon = daemon(&s, "rkd_mac").await;
    let mut b_viewer = viewer(&s, "user-b").await;
    a_daemon
        .send(&ClientMsg::Snapshot {
            seq: 1,
            cards: vec![card("secret-session")],
        })
        .await;
    b_viewer
        .send(&ClientMsg::Watch {
            computer_id: "mac".into(),
        })
        .await;
    match b_viewer.msg().await {
        ServerMsg::Error { code, .. } => assert_eq!(code, "unknown_computer"),
        other => panic!("{other:?}"),
    }
    b_viewer
        .send(&ClientMsg::Command {
            id: "c1".into(),
            computer_id: "mac".into(),
            command: RemoteCommand::StopAll,
        })
        .await;
    match b_viewer.msg().await {
        ServerMsg::Error { code, .. } => assert_eq!(code, "unknown_computer"),
        other => panic!("{other:?}"),
    }
    // The daemon was never bothered: its next message is the one we send it ourselves.
    let mut a_viewer = viewer(&s, "user-a").await;
    a_viewer
        .send(&ClientMsg::Command {
            id: "c9".into(),
            computer_id: "mac".into(),
            command: RemoteCommand::StopAll,
        })
        .await;
    assert!(matches!(a_daemon.msg().await, ServerMsg::Command { id, .. } if id == "c9"));
}

#[tokio::test]
async fn presence_reaches_viewers_when_a_daemon_connects_and_leaves() {
    let s = start(Config::default()).await;
    let mut v = viewer(&s, "user-a").await;
    let d = daemon(&s, "rkd_mac").await;
    match v.msg().await {
        ServerMsg::Computers { computers } => assert!(computers[0].online),
        other => panic!("{other:?}"),
    }
    drop(d);
    match v.msg().await {
        ServerMsg::Computers { computers } => assert!(!computers[0].online),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_flood_is_throttled_then_closed() {
    let s = start(Config {
        rate_per_sec: 5.0,
        rate_burst: 10.0,
        ..Config::default()
    })
    .await;
    let mut d = daemon(&s, "rkd_mac").await;
    for _ in 0..200 {
        d.send(&ClientMsg::Ping).await;
    }
    // The relay closes with our pings still unread, so the close frame can be lost to a TCP
    // reset: what matters is that the connection ends, with our code when it gets through.
    assert!(matches!(d.closed().await, Some(close::LIMIT) | None));
}

#[tokio::test]
async fn connections_per_user_are_capped_but_other_users_are_unaffected() {
    let s = start(Config {
        limits: Limits {
            conns_per_user: 2,
            ..Limits::default()
        },
        ..Config::default()
    })
    .await;
    let _d = daemon(&s, "rkd_mac").await;
    let _v = viewer(&s, "user-a").await;
    let mut third = Client::connect(&s).await;
    third
        .hello(SyncRole::Viewer, &viewer_token("user-a", "aal2"))
        .await;
    assert_eq!(third.closed().await, Some(close::LIMIT));
    let _other = daemon(&s, "rkd_pc").await;
}

#[tokio::test]
async fn an_idle_connection_is_closed() {
    let s = start(Config {
        idle_timeout: Duration::from_millis(300),
        ..Config::default()
    })
    .await;
    let mut d = daemon(&s, "rkd_mac").await;
    assert_eq!(d.closed().await, Some(close::IDLE));
}

/// A snapshot of `n` cards: big enough that a few hundred of them overrun the socket buffers.
fn big_snapshot(seq: u64, n: usize) -> ClientMsg {
    ClientMsg::Snapshot {
        seq,
        cards: (0..n)
            .map(|i| {
                let mut c = card(&format!("session-{i}"));
                c.task = Some("x".repeat(120));
                c.step = Some("y".repeat(120));
                c
            })
            .collect(),
    }
}

#[tokio::test]
async fn a_slow_reader_is_dropped_without_blocking_others() {
    let s = start(Config {
        queue: 64,
        // This test floods on purpose; the rate limit has its own test.
        rate_per_sec: 100_000.0,
        rate_burst: 100_000.0,
        ..Config::default()
    })
    .await;
    let mut d = daemon(&s, "rkd_mac").await;
    d.send(&big_snapshot(1, 100)).await;
    let mut slow = viewer(&s, "user-a").await;
    slow.send(&ClientMsg::Watch {
        computer_id: "mac".into(),
    })
    .await;
    let mut healthy = viewer(&s, "user-a").await;
    healthy
        .send(&ClientMsg::Watch {
            computer_id: "mac".into(),
        })
        .await;
    // The healthy viewer reads as fast as messages come.
    let reader = tokio::spawn(async move {
        let mut got = 0u32;
        while let Event::Msg(_) = healthy.next().await {
            got += 1;
        }
        got
    });
    // `slow` never reads: ~10 MB toward it far outruns its socket buffers and its queue.
    for seq in 2..=300u64 {
        d.send(&big_snapshot(seq, 100)).await;
    }
    // The slow client is cut loose. Its close frame has to queue behind the data it never read,
    // so on a slow machine it may be lost; what matters is that the connection ends.
    assert!(matches!(slow.closed().await, Some(close::LIMIT) | None));
    // The relay was never blocked by it: the daemon still gets answers and a brand-new viewer
    // still gets the board. (The reader above races the flood, so it is not asserted on.)
    d.send(&ClientMsg::Ping).await;
    assert!(matches!(d.msg().await, ServerMsg::Pong));
    reader.abort();
    let mut fresh = viewer(&s, "user-a").await;
    fresh
        .send(&ClientMsg::Watch {
            computer_id: "mac".into(),
        })
        .await;
    match fresh.msg().await {
        ServerMsg::Snapshot { cards, .. } => assert_eq!(cards.len(), 100),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_revoked_device_is_disconnected_and_cannot_come_back() {
    let s = start(Config::default()).await;
    let mut d = daemon(&s, "rkd_mac").await;
    s.devices.revoke("mac");
    s.relay.kick_device("mac");
    assert_eq!(d.closed().await, Some(close::UNAUTHORIZED));
    let mut again = Client::connect(&s).await;
    again.hello(SyncRole::Daemon, "rkd_mac").await;
    assert_eq!(again.closed().await, Some(close::UNAUTHORIZED));
}

/// A device store that is down.
struct DownStore;
impl rook_relay::auth::DeviceStore for DownStore {
    fn find<'a>(
        &'a self,
        _: &'a str,
    ) -> rook_relay::auth::BoxFut<'a, Result<Option<Device>, rook_relay::auth::StoreError>> {
        Box::pin(async { Err(rook_relay::auth::StoreError("connection refused".into())) })
    }
    fn gone<'a>(
        &'a self,
        _: &'a [String],
    ) -> rook_relay::auth::BoxFut<'a, Result<Vec<String>, rook_relay::auth::StoreError>> {
        Box::pin(async { Err(rook_relay::auth::StoreError("connection refused".into())) })
    }
}

#[tokio::test]
async fn a_database_outage_is_told_apart_from_bad_credentials_and_viewers_carry_on() {
    let s = start_with(Config::default(), Some(Arc::new(DownStore))).await;
    let mut d = Client::connect(&s).await;
    d.hello(SyncRole::Daemon, "rkd_mac").await;
    assert_eq!(d.closed().await, Some(close::UNAVAILABLE));
    // Viewers authenticate by token signature, not through the store.
    let _ = viewer(&s, "user-a").await;
}

// ---- revocation ----

#[tokio::test]
async fn a_device_revoked_while_connected_is_disconnected_by_the_sweep() {
    let s = start(Config::default()).await;
    let mut d = daemon(&s, "rkd_mac").await;
    let mut other = daemon(&s, "rkd_pc").await;
    assert_eq!(s.relay.sweep_revoked().await, 0, "nobody is revoked yet");
    s.devices.revoke("mac");
    assert_eq!(s.relay.sweep_revoked().await, 1);
    assert_eq!(d.closed().await, Some(close::UNAUTHORIZED));
    // The other computer is untouched.
    other.send(&ClientMsg::Ping).await;
    assert!(matches!(other.msg().await, ServerMsg::Pong));
}

#[tokio::test]
async fn a_store_outage_during_the_sweep_disconnects_nobody() {
    let s = start_with(Config::default(), Some(Arc::new(DownStore))).await;
    assert_eq!(s.relay.sweep_revoked().await, 0);
}

// ---- audit ----

#[tokio::test]
async fn the_relay_writes_each_command_and_its_outcome_to_the_audit_sink() {
    let devices = Arc::new(MemoryDevices::default());
    devices.add(
        "rkd_mac",
        Device {
            id: "mac".into(),
            user_id: "user-a".into(),
            name: "n".into(),
        },
    );
    let audit = Arc::new(rook_relay::audit::MemoryAudit::default());
    let auth = Arc::new(Auth::new(verifier(1, "k1"), devices.clone()));
    let relay = Relay::with_parts(auth, None, Some(audit.clone()), Config::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = relay.clone();
    tokio::spawn(async move { serving.serve_on(listener).await.unwrap() });
    let s = Server {
        addr,
        devices,
        relay,
    };
    let mut d = daemon(&s, "rkd_mac").await;
    let mut v = viewer(&s, "user-a").await;
    v.send(&ClientMsg::Command {
        id: "c1".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::Kill {
            session_id: "s1".into(),
        },
    })
    .await;
    loop {
        if matches!(d.msg().await, ServerMsg::Command { .. }) {
            break;
        }
    }
    d.send(&ClientMsg::CommandResult {
        id: "c1".into(),
        ok: true,
        reason: None,
    })
    .await;
    for _ in 0..100 {
        if !audit.records().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rec = audit.records();
    assert_eq!(rec.len(), 1, "{rec:?}");
    assert_eq!(
        (
            rec[0].user_id.as_str(),
            rec[0].computer_id.as_str(),
            rec[0].kind
        ),
        ("user-a", "mac", "kill")
    );
    assert_eq!(rec[0].target.as_deref(), Some("s1"));
    assert!(rec[0].ok);
}

// ---- pairing ----

fn code(n: u64) -> String {
    format!("rkp_{n:064x}")
}

/// A relay that can pair; returns it with the memory pairing store and the device store.
async fn start_pairing(cfg: Config) -> (Server, Arc<MemoryPairing>) {
    let devices = Arc::new(MemoryDevices::default());
    let pairing = Arc::new(MemoryPairing::new(devices.clone()));
    let auth = Arc::new(Auth::new(verifier(1, "k1"), devices.clone()));
    let relay = Relay::with_pairing(auth, pairing.clone(), cfg);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = relay.clone();
    tokio::spawn(async move { serving.serve_on(listener).await.unwrap() });
    (
        Server {
            addr,
            devices,
            relay,
        },
        pairing,
    )
}

async fn pair_with(s: &Server, code: &str) -> Client {
    let mut c = Client::connect(s).await;
    c.send(&ClientMsg::Pair { code: code.into() }).await;
    c
}

#[tokio::test]
async fn a_valid_code_is_traded_for_a_token_once_and_the_token_works() {
    let (s, pairing) = start_pairing(Config::default()).await;
    pairing.add_code(&code(1), "user-a", "New Mac", Duration::from_secs(300));
    let mut c = pair_with(&s, &code(1)).await;
    let (device_id, token) = match c.msg().await {
        ServerMsg::Paired { device_id, token } => (device_id, token),
        other => panic!("{other:?}"),
    };
    assert!(token.starts_with("rkd_") && token.len() == 68, "{token}");
    assert_eq!(
        c.closed().await,
        Some(1000),
        "the connection ends after pairing"
    );

    // Only the hash of the token is kept, and the token opens a daemon connection.
    assert!(s.devices.find_sync(&token_hash(&token)).is_some());
    let mut d = Client::connect(&s).await;
    d.hello(SyncRole::Daemon, &token).await;
    assert_eq!(
        d.msg().await,
        ServerMsg::Ready {
            user_id: "user-a".into(),
            device_id: Some(device_id)
        }
    );

    // The same code cannot be used again.
    let mut again = pair_with(&s, &code(1)).await;
    assert_eq!(again.closed().await, Some(close::UNAUTHORIZED));
}

#[tokio::test]
async fn unknown_expired_and_malformed_codes_are_refused() {
    let (s, pairing) = start_pairing(Config::default()).await;
    pairing.add_code(&code(2), "user-a", "Late", Duration::ZERO);
    let mut unknown = pair_with(&s, &code(99)).await;
    assert_eq!(unknown.closed().await, Some(close::UNAUTHORIZED));
    let mut expired = pair_with(&s, &code(2)).await;
    assert_eq!(
        expired.closed().await,
        Some(close::UNAUTHORIZED),
        "expired looks exactly like unknown"
    );
    let mut bad = Client::connect(&s).await;
    bad.send_raw(r#"{"type":"pair","code":"not-a-code"}"#).await;
    assert_eq!(bad.closed().await, Some(close::BAD_FRAME));
}

#[tokio::test]
async fn pairing_attempts_are_limited_per_address() {
    let (s, _) = start_pairing(Config {
        pair_burst: 3,
        pair_refill: Duration::from_secs(3600),
        ..Config::default()
    })
    .await;
    for n in 0..3 {
        let mut c = pair_with(&s, &code(100 + n)).await;
        assert_eq!(c.closed().await, Some(close::UNAUTHORIZED), "attempt {n}");
    }
    let mut over = pair_with(&s, &code(200)).await;
    assert_eq!(over.closed().await, Some(close::LIMIT));
}

#[tokio::test]
async fn a_forwarded_address_header_is_trusted_only_when_configured() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    async fn attempt(s: &Server, ip: &str) -> Option<u16> {
        // reason: test relay on loopback only; production is behind TLS. review-by: 2027-06-01
        // nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
        let mut req = format!("ws://{}/ws", s.addr).into_client_request().unwrap();
        req.headers_mut().insert("x-client-ip", ip.parse().unwrap());
        let (ws, _) = connect_async(req).await.unwrap();
        let mut c = Client(ws);
        c.send(&ClientMsg::Pair { code: code(300) }).await;
        c.closed().await
    }
    // Configured: each forwarded address has its own allowance.
    let (s, _) = start_pairing(Config {
        pair_burst: 1,
        pair_refill: Duration::from_secs(3600),
        client_ip_header: Some("x-client-ip".into()),
        ..Config::default()
    })
    .await;
    assert_eq!(attempt(&s, "203.0.113.1").await, Some(close::UNAUTHORIZED));
    assert_eq!(attempt(&s, "203.0.113.1").await, Some(close::LIMIT));
    assert_eq!(
        attempt(&s, "203.0.113.2").await,
        Some(close::UNAUTHORIZED),
        "a different client"
    );
    // Not configured: the header is ignored, so changing it buys nothing.
    let (s, _) = start_pairing(Config {
        pair_burst: 1,
        pair_refill: Duration::from_secs(3600),
        ..Config::default()
    })
    .await;
    assert_eq!(attempt(&s, "203.0.113.1").await, Some(close::UNAUTHORIZED));
    assert_eq!(
        attempt(&s, "203.0.113.9").await,
        Some(close::LIMIT),
        "a spoofed header does not help"
    );
}

#[tokio::test]
async fn pairing_is_refused_where_it_is_not_configured() {
    let s = start(Config::default()).await;
    let mut c = pair_with(&s, &code(1)).await;
    assert_eq!(c.closed().await, Some(close::FORBIDDEN));
}

struct BrokenPairing;
impl PairingStore for BrokenPairing {
    fn redeem<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
    ) -> rook_relay::auth::BoxFut<'a, Result<Option<String>, rook_relay::auth::StoreError>> {
        Box::pin(async { Err(rook_relay::auth::StoreError("connection refused".into())) })
    }
}

#[tokio::test]
async fn a_database_outage_while_pairing_is_reported_as_unavailable() {
    let devices = Arc::new(MemoryDevices::default());
    let auth = Arc::new(Auth::new(verifier(1, "k1"), devices.clone()));
    let relay = Relay::with_pairing(auth, Arc::new(BrokenPairing), Config::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = relay.clone();
    tokio::spawn(async move { serving.serve_on(listener).await.unwrap() });
    let s = Server {
        addr,
        devices,
        relay,
    };
    let mut c = pair_with(&s, &code(1)).await;
    assert_eq!(c.closed().await, Some(close::UNAVAILABLE));
}

#[tokio::test]
async fn healthz_answers_and_unknown_paths_do_not() {
    let s = start(Config::default()).await;
    let mut c = TcpStream::connect(s.addr).await.unwrap();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    c.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut body = String::new();
    c.read_to_string(&mut body).await.unwrap();
    assert!(
        body.starts_with("HTTP/1.1 200") && body.ends_with("ok"),
        "{body}"
    );
    let mut c = TcpStream::connect(s.addr).await.unwrap();
    c.write_all(b"GET /admin HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut body = String::new();
    c.read_to_string(&mut body).await.unwrap();
    assert!(body.starts_with("HTTP/1.1 404"), "{body}");
}
