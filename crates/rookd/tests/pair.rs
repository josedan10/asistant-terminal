//! Pairing a computer with a one-time code against a real in-process relay.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use rook_protocol::{ClientMsg, ServerMsg, SyncRole};
use rook_relay::auth::{Auth, MemoryDevices};
use rook_relay::jwt::testing::verifier;
use rook_relay::pairing::MemoryPairing;
use rook_relay::server::{Config, Relay};
use rookd::sync::pair::{PairError, redeem};
use rookd::sync::service::SyncService;
use rookd::sync::token::{MemoryTokens, TokenStore};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

fn code(n: u8) -> String {
    format!("rkp_{}", format!("{n:02x}").repeat(32))
}

struct Env {
    url: String,
    pairing: Arc<MemoryPairing>,
}

async fn start(cfg: Config) -> Env {
    let devices = Arc::new(MemoryDevices::default());
    let pairing = Arc::new(MemoryPairing::new(devices.clone()));
    pairing.add_code(&code(1), "user-a", "Work Mac", Duration::from_secs(300));
    pairing.add_code(&code(2), "user-a", "Old", Duration::ZERO);
    let auth = Arc::new(Auth::new(verifier(1, "k1"), devices));
    let relay = Relay::with_pairing(auth, pairing.clone(), cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = relay.serve_on(listener).await;
    });
    // Plain WebSocket on loopback is what the client allows for tests.
    // reason: test relay on loopback only; production is behind TLS. review-by: 2027-06-01
    // nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
    let url = format!("ws://{addr}/ws");
    Env { url, pairing }
}

/// Does the relay accept `token` as a daemon?
async fn accepted_as_daemon(url: &str, token: &str) -> bool {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let hello = ClientMsg::Hello {
        v: rook_protocol::SYNC_VERSION,
        role: SyncRole::Daemon,
        token: token.into(),
    };
    ws.send(Message::text(serde_json::to_string(&hello).unwrap()))
        .await
        .unwrap();
    match ws.next().await {
        Some(Ok(Message::Text(t))) => {
            matches!(
                serde_json::from_str(t.as_str()),
                Ok(ServerMsg::Ready { .. })
            )
        }
        _ => false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_gives_a_token_the_relay_accepts_once() {
    let env = start(Config::default()).await;
    let token = redeem(&env.url, &code(1)).await.unwrap();
    assert!(token.starts_with("rkd_"));
    assert!(accepted_as_daemon(&env.url, &token).await);
    assert_eq!(
        redeem(&env.url, &code(1)).await,
        Err(PairError::Refused),
        "a code works once"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_expired_and_malformed_codes_are_refused() {
    let env = start(Config::default()).await;
    assert_eq!(redeem(&env.url, &code(9)).await, Err(PairError::Refused));
    assert_eq!(redeem(&env.url, &code(2)).await, Err(PairError::Refused));
    assert_eq!(redeem(&env.url, "rkp_short").await, Err(PairError::BadCode));
    assert_eq!(redeem(&env.url, "").await, Err(PairError::BadCode));
    let _ = &env.pairing;
}

#[tokio::test(flavor = "multi_thread")]
async fn guessing_is_rate_limited() {
    let env = start(Config {
        pair_burst: 2,
        pair_refill: Duration::from_secs(3600),
        ..Config::default()
    })
    .await;
    assert_eq!(redeem(&env.url, &code(7)).await, Err(PairError::Refused));
    assert_eq!(redeem(&env.url, &code(8)).await, Err(PairError::Refused));
    assert_eq!(redeem(&env.url, &code(9)).await, Err(PairError::Limited));
    // Even the right code is held back while limited.
    assert_eq!(redeem(&env.url, &code(1)).await, Err(PairError::Limited));
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_listening_is_a_network_error() {
    // Plain WebSocket on loopback, a port nothing listens on.
    // reason: loopback only. review-by: 2027-06-01
    // nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
    let url = "ws://127.0.0.1:9/ws";
    assert!(matches!(
        redeem(url, &code(1)).await,
        Err(PairError::Network(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_through_the_service_stores_the_token_and_goes_online() {
    let env = start(Config::default()).await;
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

    // A refused code changes nothing.
    assert!(service.pair(&env.url, &code(9)).await.is_err());
    assert_eq!(tokens.get(), Ok(None));
    assert!(!service.status().enabled);

    service.pair(&env.url, &code(1)).await.unwrap();
    let stored = tokens.get().unwrap().expect("the token is in the keychain");
    assert!(stored.starts_with("rkd_"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while service.status().state != "online" && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let status = service.status();
    assert_eq!(status.state, "online", "{status:?}");
    assert!(
        !serde_json::to_string(&status).unwrap().contains(&stored),
        "status never carries the token"
    );
    service.disable().await.unwrap();
    sessions.stop_all().await;
    bus.store().close().await;
}
