//! Claude Code asks Rook for permissions: a session started with a socket gets a permission
//! server and `--permission-prompt-tool`, and what that server asks lands in the approvals inbox.
//! A fake `claude` records its arguments and stays alive.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rook_protocol::{Decider, EventKind, SessionState};
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule, ToolRule};
use rookd::profiles::Profiles;
use rookd::sessions::{Adapter, Manager, SessionError, StartRequest};
use rookd::store::Store;
use serde_json::{Value, json};

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    m: Arc<Manager>,
    bus: Bus,
}

fn env(tools: Vec<ToolRule>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let p = bin.join("claude");
    std::fs::write(
        &p,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$ROOK_ROOT/argv\"\nsleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bus = Bus::new(Store::open(root.join("rook.db")).unwrap(), 256);
    let policy = Policy {
        rules: vec![Rule {
            command: "claude".into(),
            decision: Decision::Allow,
        }],
        tools,
        ..Default::default()
    };
    let parent = vec![
        (
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", bin.display()),
        ),
        ("HOME".to_string(), root.display().to_string()),
    ];
    let m = Manager::new(
        bus.clone(),
        policy,
        common::mgr::noop_awake(),
        common::mgr::grace(),
        Profiles::with_context_server("/opt/rook/rookd"),
    )
    .with_parent_env(parent)
    .with_refresh_dir(root.join("refresh"))
    .with_socket(root.join("rookd.sock"));
    Env {
        _dir: dir,
        root,
        m: Arc::new(m),
        bus,
    }
}

fn req(e: &Env, isolate: bool) -> StartRequest {
    StartRequest {
        agent: Adapter::Claude.agent(),
        argv: Adapter::Claude.argv("edit docs", None, None),
        cwd: e.root.clone(),
        worktree: None,
        env: [("ROOK_ROOT".to_string(), e.root.display().to_string())].into(),
        task: Some("edit docs".into()),
        rows: 24,
        cols: 80,
        isolate,
        adapter: Some(Adapter::Claude),
        prompt: None,
        assisted: false,
    }
}

async fn argv(e: &Env) -> Vec<String> {
    let f: &Path = &e.root.join("argv");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f.exists() {
        assert!(Instant::now() < deadline, "the agent never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::fs::read_to_string(f)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

/// The `--secret` the permission server was given, read from the agent's own arguments.
fn secret(args: &[String]) -> String {
    let at = args.iter().position(|a| a == "--mcp-config").unwrap();
    let cfg: Value = serde_json::from_str(&args[at + 1]).unwrap();
    let a = cfg["mcpServers"]["rook-permissions"]["args"]
        .as_array()
        .unwrap();
    let i = a.iter().position(|x| x == "--secret").unwrap();
    a[i + 1].as_str().unwrap().to_string()
}

async fn pending(e: &Env) -> rookd::approvals::Approval {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(a) = e.m.approvals().list().into_iter().next() {
            return a;
        }
        assert!(Instant::now() < deadline, "nothing reached the inbox");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_session_is_started_with_a_permission_prompt_tool() {
    let e = env(vec![]);
    let live = e.m.start(req(&e, false)).await.unwrap();
    let a = argv(&e).await;
    let at = a
        .iter()
        .position(|x| x == "--permission-prompt-tool")
        .unwrap();
    assert_eq!(a[at + 1], "mcp__rook-permissions__approve");
    let cfg: Value =
        serde_json::from_str(&a[a.iter().position(|x| x == "--mcp-config").unwrap() + 1]).unwrap();
    let server = &cfg["mcpServers"]["rook-permissions"];
    assert_eq!(server["command"], "/opt/rook/rookd");
    let args = server["args"].as_array().unwrap();
    assert_eq!(args[0], "permission-mcp");
    assert!(args.contains(&json!(live.id)));
    assert_eq!(secret(&a).len(), 32);
    // The prompt still follows `-p` directly.
    let p = a.iter().position(|x| x == "-p").unwrap();
    assert_eq!(a[p + 1], "edit docs");
    e.m.kill(&live.id).await.ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_isolated_session_gets_the_same_server_next_to_rooks_others() {
    let e = env(vec![]);
    let live = e.m.start(req(&e, true)).await.unwrap();
    let a = argv(&e).await;
    assert!(a.contains(&"--permission-prompt-tool".to_string()));
    let cfg: Value =
        serde_json::from_str(&a[a.iter().position(|x| x == "--mcp-config").unwrap() + 1]).unwrap();
    assert!(cfg["mcpServers"]["rook-permissions"].is_object());
    assert!(cfg["mcpServers"]["rook-context"].is_object());
    e.m.kill(&live.id).await.ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_waits_in_the_inbox_until_a_person_allows_it() {
    let e = env(vec![]);
    let live = e.m.start(req(&e, false)).await.unwrap();
    let s = secret(&argv(&e).await);

    let m = e.m.clone();
    let id = live.id.clone();
    let asked = tokio::spawn(async move {
        m.permission_ask(&id, &s, "Edit", &json!({"file_path": "docs/ROADMAP.md"}))
            .await
    });
    let a = pending(&e).await;
    assert_eq!(a.tool, "Edit");
    assert_eq!(a.action, "Edit: docs/ROADMAP.md");
    assert!(a.can_allow);
    assert_eq!(
        e.m.get(&live.id).unwrap().state(),
        SessionState::NeedsApproval
    );

    e.m.approvals()
        .resolve(&a.id, true, Decider::User)
        .await
        .unwrap();
    assert!(asked.await.unwrap().unwrap());
    assert_eq!(e.m.get(&live.id).unwrap().state(), SessionState::Running);
    e.m.kill(&live.id).await.ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_request_is_refused() {
    let e = env(vec![]);
    let live = e.m.start(req(&e, false)).await.unwrap();
    let s = secret(&argv(&e).await);
    let m = e.m.clone();
    let id = live.id.clone();
    let asked = tokio::spawn(async move {
        m.permission_ask(&id, &s, "Bash", &json!({"command": "rm -rf build"}))
            .await
    });
    let a = pending(&e).await;
    assert_eq!(a.risk, rook_protocol::Risk::High);
    e.m.approvals()
        .resolve(&a.id, false, Decider::User)
        .await
        .unwrap();
    assert!(!asked.await.unwrap().unwrap());
    e.m.kill(&live.id).await.ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_policy_rule_answers_without_asking_and_is_recorded() {
    let e = env(vec![
        ToolRule {
            tool: "Edit".into(),
            decision: Decision::Allow,
        },
        ToolRule {
            tool: "Bash".into(),
            decision: Decision::Deny,
        },
    ]);
    let live = e.m.start(req(&e, false)).await.unwrap();
    let s = secret(&argv(&e).await);
    assert!(
        e.m.permission_ask(&live.id, &s, "Edit", &json!({}))
            .await
            .unwrap()
    );
    assert!(
        !e.m.permission_ask(&live.id, &s, "Bash", &json!({}))
            .await
            .unwrap()
    );
    assert!(e.m.approvals().list().is_empty());
    let resolved: Vec<_> = e
        .bus
        .store()
        .tail(Some(&live.id), 100)
        .unwrap()
        .into_iter()
        .filter_map(|s| match s.event.kind {
            EventKind::ApprovalResolved { allowed, by, .. } => Some((allowed, by)),
            _ => None,
        })
        .collect();
    assert_eq!(
        resolved,
        vec![(true, Decider::Policy), (false, Decider::Policy)]
    );
    e.m.kill(&live.id).await.ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_sessions_own_agent_may_ask() {
    let e = env(vec![]);
    let live = e.m.start(req(&e, false)).await.unwrap();
    let s = secret(&argv(&e).await);
    let wrong =
        e.m.permission_ask(&live.id, "not-the-secret", "Edit", &json!({}))
            .await;
    assert!(matches!(wrong, Err(SessionError::Unknown(_))), "{wrong:?}");
    let other = e.m.permission_ask("nope", &s, "Edit", &json!({})).await;
    assert!(matches!(other, Err(SessionError::Unknown(_))), "{other:?}");
    assert!(e.m.approvals().list().is_empty());
    e.m.kill(&live.id).await.ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_socket_nothing_is_added() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = env(vec![]);
    e.m = Arc::new(
        Manager::new(
            e.bus.clone(),
            Policy {
                rules: vec![Rule {
                    command: "claude".into(),
                    decision: Decision::Allow,
                }],
                ..Default::default()
            },
            common::mgr::noop_awake(),
            common::mgr::grace(),
            Profiles::with_context_server("/opt/rook/rookd"),
        )
        .with_parent_env(vec![(
            "PATH".to_string(),
            format!("{}/bin:/usr/bin:/bin", e.root.display()),
        )])
        .with_refresh_dir(dir.path().join("refresh")),
    );
    let live = e.m.start(req(&e, false)).await.unwrap();
    let a = argv(&e).await;
    assert!(
        !a.contains(&"--permission-prompt-tool".to_string()),
        "{a:?}"
    );
    e.m.kill(&live.id).await.ok();
}
