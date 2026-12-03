//! The real `rook-remote` binary against a real relay and a stand-in daemon, over loopback.

use std::path::Path;
use std::process::{Command, Output};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rook_protocol::{
    AgentKind, CardTokens, ClientMsg, RemoteApproval, RemoteCard, RemoteCommand, Risk, ServerMsg,
    SessionState, SyncRole,
};
use rook_relay::auth::{Auth, Device, MemoryDevices};
use rook_relay::jwt::testing::{claims, sign, verifier};
use rook_relay::server::{Config, Relay};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

const FAR: u64 = 4_000_000_000;

struct Env {
    relay_url: String,
    token_file: tempfile::TempDir,
    seen: Arc<std::sync::Mutex<Vec<RemoteCommand>>>,
}

fn token(aal: &str) -> String {
    sign(
        1,
        "ES256",
        Some("k1"),
        &claims("user-a", FAR, &format!(r#","aal":"{aal}""#)),
    )
}

fn card(task: &str) -> RemoteCard {
    RemoteCard {
        id: "sess-1".into(),
        parent_id: None,
        root_id: "sess-1".into(),
        agent: AgentKind::Claude,
        state: SessionState::NeedsApproval,
        task: Some(task.into()),
        step: None,
        created_at: 1,
        updated_at: 2,
        tokens: CardTokens::default(),
        cost_usd: 0.25,
        cost_estimated_usd: 0.0,
        pending_approvals: 1,
        project: None,
    }
}

/// A relay on an ephemeral port and a daemon ("name-mac") that shows one session and one
/// approval and answers every command with ok, recording what it was sent.
async fn start(task: &'static str, token_aal: &str) -> Env {
    let devices = Arc::new(MemoryDevices::default());
    devices.add(
        "rkd_mac",
        Device {
            id: "mac".into(),
            user_id: "user-a".into(),
            name: "name-mac".into(),
        },
    );
    let relay = Relay::new(
        Arc::new(Auth::new(verifier(1, "k1"), devices)),
        Config::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { relay.serve_on(listener).await.unwrap() });

    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    // Plain WebSocket on loopback only, as in the relay's own tests.
    // reason: test relay on loopback only. review-by: 2027-06-01
    // nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
    let url = format!("ws://{addr}/ws");
    let daemon_url = url.clone();
    tokio::spawn(async move {
        let (mut ws, _) = connect_async(daemon_url).await.unwrap();
        let send = |m: ClientMsg| Message::text(serde_json::to_string(&m).unwrap());
        ws.send(send(ClientMsg::Hello {
            v: rook_protocol::SYNC_VERSION,
            role: SyncRole::Daemon,
            token: "rkd_mac".into(),
        }))
        .await
        .unwrap();
        ws.send(send(ClientMsg::Snapshot {
            seq: 1,
            cards: vec![card(task)],
        }))
        .await
        .unwrap();
        ws.send(send(ClientMsg::Approvals {
            items: vec![RemoteApproval {
                id: "ap-1".into(),
                session_id: "sess-1".into(),
                agent: AgentKind::Claude,
                tool: "Bash".into(),
                action: "cargo test".into(),
                risk: Risk::Low,
                can_allow: true,
                expires_at: FAR,
            }],
        }))
        .await
        .unwrap();
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Text(t) = m
                && let Ok(ServerMsg::Command { id, command, .. }) = serde_json::from_str(t.as_str())
            {
                log.lock().unwrap().push(command);
                ws.send(send(ClientMsg::CommandResult {
                    id,
                    ok: true,
                    reason: None,
                }))
                .await
                .unwrap();
            }
        }
    });

    let dir = tempfile::tempdir().unwrap();
    write_token(&dir.path().join("token"), &token(token_aal));
    Env {
        relay_url: url,
        token_file: dir,
        seen,
    }
}

fn write_token(path: &Path, t: &str) {
    std::fs::write(path, t).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

async fn remote(env: &Env, args: &[&str]) -> Output {
    let relay = env.relay_url.clone();
    let file = env.token_file.path().join("token");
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

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// The daemon connects in the background; wait until the relay lists it online.
async fn until_online(env: &Env) {
    for _ in 0..50 {
        let o = remote(env, &["computers"]).await;
        if out(&o).contains("online") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the daemon never came online");
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_computers_and_shows_the_board_with_its_approvals() {
    let env = start("fix the build", "aal2").await;
    until_online(&env).await;

    let o = remote(&env, &["computers"]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).contains("name-mac"), "{}", out(&o));

    let o = remote(&env, &["watch", "name-mac", "--once"]).await;
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(text.contains("fix the build"), "{text}");
    assert!(text.contains("needs_approval"), "{text}");
    assert!(text.contains("approval ap-1"), "{text}");
    assert!(text.contains("cargo test"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_command_reaches_the_computer_and_reports_done() {
    let env = start("t", "aal2").await;
    until_online(&env).await;
    for (args, want) in [
        (
            vec!["approve", "name-mac", "ap-1"],
            RemoteCommand::Approve {
                approval_id: "ap-1".into(),
            },
        ),
        (
            vec!["deny", "name-mac", "ap-1"],
            RemoteCommand::Deny {
                approval_id: "ap-1".into(),
            },
        ),
        (
            vec!["stop", "name-mac", "sess-1"],
            RemoteCommand::Stop {
                session_id: "sess-1".into(),
            },
        ),
        (
            vec!["kill", "name-mac", "sess-1"],
            RemoteCommand::Kill {
                session_id: "sess-1".into(),
            },
        ),
        (vec!["stop-all", "name-mac"], RemoteCommand::StopAll),
    ] {
        let o = remote(&env, &args).await;
        assert!(o.status.success(), "{args:?}: {}", err(&o));
        assert!(out(&o).contains("done"), "{args:?}");
        assert_eq!(env.seen.lock().unwrap().last(), Some(&want));
    }
    assert_eq!(env.seen.lock().unwrap().len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_written_text_cannot_inject_terminal_escapes() {
    let env = start("ok\u{1b}]0;pwned\u{7}\u{1b}[2Jdone", "aal2").await;
    until_online(&env).await;
    let o = remote(&env, &["watch", "name-mac", "--once"]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert!(!out(&o).contains('\u{1b}'), "{:?}", out(&o));
    assert!(!out(&o).contains('\u{7}'));
    assert!(out(&o).contains("done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_without_two_factor_is_refused_with_a_clear_message() {
    let env = start("t", "aal1").await;
    let o = remote(&env, &["computers"]).await;
    assert!(!o.status.success());
    let e = err(&o);
    assert!(e.contains("rook-remote:"), "{e}");
    assert!(
        !e.contains(&token("aal1")),
        "the token must never be printed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_computer_and_missing_setup_fail_cleanly() {
    let env = start("t", "aal2").await;
    until_online(&env).await;
    let o = remote(&env, &["stop-all", "nobody"]).await;
    assert!(!o.status.success());
    assert!(err(&o).contains("no computer matches"), "{}", err(&o));
    assert!(env.seen.lock().unwrap().is_empty());

    // No relay configured, no token configured: say what to set, don't connect anywhere.
    let o = tokio::task::spawn_blocking(|| {
        Command::new(env!("CARGO_BIN_EXE_rook-remote"))
            .arg("computers")
            .env_remove("ROOK_REMOTE_RELAY")
            .env_remove("ROOK_REMOTE_TOKEN")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(!o.status.success());
    assert!(err(&o).contains("ROOK_REMOTE_RELAY"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_websocket_to_another_host_is_refused_before_connecting() {
    let plain = format!("{}relay.example.com", rook_remote::url::PLAIN_PREFIX);
    let o = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_rook-remote"))
            .args(["--relay", plain.as_str(), "computers"])
            .env("ROOK_REMOTE_TOKEN", "abc")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(!o.status.success());
    assert!(err(&o).contains("TLS"), "{}", err(&o));
}
