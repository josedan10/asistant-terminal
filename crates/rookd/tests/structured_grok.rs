//! ACP sessions and the approvals inbox (phase 2C, R8–R9). A fake `grok` speaks just enough
//! ACP over stdio: it answers the handshake, asks permission for one tool, reports what it was
//! told, then ends the turn.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rook_protocol::{Decider, EventKind, SessionState, UsageSource};
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule, ToolRule};
use rookd::profiles::Profiles;
use rookd::sessions::{Adapter, Manager, StartRequest};

/// `$FAKE_LINGER` makes it ignore the end of input; `$HOME/answer` gets the permission reply.
const FAKE_GROK: &str = r#"#!/bin/sh
id_of() { printf '%s' "$1" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p'; }
say() { printf '%s\n' "$1"; }
while IFS= read -r line; do
  id=$(id_of "$line")
  case "$line" in
    *'"method":"initialize"'*)
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"authMethods\":[]}}" ;;
    *'"method":"session/new"'*)
      printf '%s\n' "$line" > "$HOME/session_new"
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"root\",\"models\":{\"currentModelId\":\"fake-1\"}}}" ;;
    *'"method":"session/prompt"'*)
      echo "$id" > "$HOME/prompt_id"
      say '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"root","update":{"sessionUpdate":"tool_call","toolCallId":"c1","title":"fake_tool","kind":"execute","rawInput":{"command":"touch x"}}}}'
      say '{"jsonrpc":"2.0","id":100,"method":"session/request_permission","params":{"sessionId":"root","toolCall":{"toolCallId":"c1","title":"fake_tool","kind":"execute","rawInput":{"command":"touch x"}},"options":[{"optionId":"allow-once","kind":"allow_once"},{"optionId":"reject-once","kind":"reject_once"}]}}' ;;
    *'"id":100'*)
      printf '%s\n' "$line" > "$HOME/answer"
      case "$line" in
        *allow-once*) status=completed; word=allowed ;;
        *) status=failed; word=denied ;;
      esac
      say "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"root\",\"update\":{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"c1\",\"status\":\"$status\"}}}"
      say "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"root\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$word\"}}}}"
      say '{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"root","update":{"sessionUpdate":"turn_completed","usage":{"inputTokens":100,"outputTokens":10,"cachedReadTokens":40,"costUsdTicks":20000000,"modelUsage":{"fake-1":{"inputTokens":100,"outputTokens":10,"cachedReadTokens":40,"costUsdTicks":20000000}}}}}}'
      say "{\"jsonrpc\":\"2.0\",\"id\":$(cat "$HOME/prompt_id"),\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
touch "$HOME/stdin_closed"
if [ -n "$FAKE_LINGER" ]; then trap '' INT; sleep 300; fi
"#;

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    m: Manager,
    bus: Bus,
}

fn env(tools: Vec<ToolRule>, timeout_secs: Option<u64>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("grok");
    std::fs::write(&fake, FAKE_GROK).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let store = rookd::store::Store::open(root.join("rook.db")).unwrap();
    let bus = Bus::new(store, 256);
    let policy = Policy {
        rules: vec![Rule {
            command: "grok".into(),
            decision: Decision::Allow,
        }],
        tools,
        approval_timeout_secs: timeout_secs,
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
    .with_parent_env(parent);
    Env {
        _dir: dir,
        root,
        m,
        bus,
    }
}

fn req(e: &Env, extra: &[(&str, &str)]) -> StartRequest {
    StartRequest {
        agent: Adapter::Grok.agent(),
        argv: Adapter::Grok.argv("touch x", None, None),
        cwd: e.root.clone(),
        worktree: None,
        env: extra
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        task: Some("touch x".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: Some(Adapter::Grok),
        prompt: Some("touch x".into()),
        assisted: false,
    }
}

async fn until<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn final_state(m: &Manager, id: &str) -> SessionState {
    until("the session to end", 15, || {
        let s = m.get(id).unwrap().state();
        rookd::state::is_terminal(s).then_some(s)
    })
    .await
}

fn kinds(e: &Env, id: &str) -> Vec<EventKind> {
    e.bus
        .store()
        .tail(Some(id), 500)
        .unwrap()
        .into_iter()
        .map(|s| s.event.kind)
        .collect()
}

fn answer(e: &Env) -> String {
    std::fs::read_to_string(e.root.join("answer")).unwrap_or_default()
}

// R8 + R9: the request waits in the inbox, the session needs approval, a person allows it,
// the agent goes on and finishes on its own once stdin closes.
#[tokio::test(flavor = "multi_thread")]
async fn a_person_allows_a_waiting_request() {
    let e = env(vec![], None);
    let live = e.m.start(req(&e, &[])).await.unwrap();
    assert_eq!(live.adapter, Some(Adapter::Grok));
    let waiting = until("an approval", 10, || e.m.approvals().list().pop()).await;
    assert_eq!(waiting.session_id, live.id);
    assert_eq!(waiting.tool, "fake_tool");
    assert_eq!(waiting.action, "fake_tool: touch x");
    assert!(waiting.can_allow);
    assert_eq!(live.state(), SessionState::NeedsApproval);

    e.m.approvals()
        .resolve(&waiting.id, true, Decider::User)
        .await
        .unwrap();
    assert_eq!(final_state(&e.m, &live.id).await, SessionState::Done);
    assert!(answer(&e).contains("allow-once"), "{}", answer(&e));
    assert!(e.root.join("stdin_closed").exists(), "stdin was closed");

    let k = kinds(&e, &live.id);
    assert!(
        k.iter()
            .any(|x| matches!(x, EventKind::Started { model: Some(m), .. } if m == "fake-1"))
    );
    assert!(
        k.iter()
            .any(|x| matches!(x, EventKind::ApprovalRequest { id, .. } if *id == waiting.id))
    );
    assert!(k.iter().any(
        |x| matches!(x, EventKind::ApprovalResolved { id, allowed: true, by: Decider::User } if *id == waiting.id)
    ));
    assert!(k.iter().any(|x| matches!(
        x,
        EventKind::State {
            state: SessionState::NeedsApproval
        }
    )));
    assert!(
        k.iter()
            .any(|x| matches!(x, EventKind::ToolResult { ok: true, .. }))
    );
    assert!(
        k.iter()
            .any(|x| matches!(x, EventKind::Message { text, .. } if text == "allowed"))
    );
    let usage = k
        .iter()
        .find_map(|x| match x {
            EventKind::Usage(u) => Some(u.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(usage.input_tokens, 60);
    assert_eq!(usage.cost_usd, Some(0.002));
    assert_eq!(usage.cost_source, Some(UsageSource::Reported));
    assert!(e.m.approvals().list().is_empty());
    e.bus.store().close().await;
}

// R9: a policy rule answers without asking; the decision is still on record.
#[tokio::test(flavor = "multi_thread")]
async fn a_policy_rule_denies_without_asking() {
    let e = env(
        vec![ToolRule {
            tool: "fake_tool".into(),
            decision: Decision::Deny,
        }],
        None,
    );
    let live = e.m.start(req(&e, &[])).await.unwrap();
    assert_eq!(final_state(&e.m, &live.id).await, SessionState::Done);
    assert!(answer(&e).contains("reject-once"), "{}", answer(&e));
    let k = kinds(&e, &live.id);
    assert!(k.iter().any(|x| matches!(
        x,
        EventKind::ApprovalResolved {
            allowed: false,
            by: Decider::Policy,
            ..
        }
    )));
    assert!(
        !k.iter().any(|x| matches!(
            x,
            EventKind::State {
                state: SessionState::NeedsApproval
            }
        )),
        "the session never waited"
    );
    assert!(
        k.iter()
            .any(|x| matches!(x, EventKind::ToolResult { ok: false, .. }))
    );
    e.bus.store().close().await;
}

// 4A R1: "always allow" added while a session waits settles the next request for that tool.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_added_while_running_settles_the_next_session_without_asking() {
    let e = env(vec![], None);
    let first = e.m.start(req(&e, &[])).await.unwrap();
    let waiting = until("an approval", 10, || e.m.approvals().list().pop()).await;
    assert!(e.m.policy().allow_tool(&waiting.tool, false).unwrap());
    e.m.approvals()
        .resolve(&waiting.id, true, Decider::User)
        .await
        .unwrap();
    assert_eq!(final_state(&e.m, &first.id).await, SessionState::Done);
    std::fs::remove_file(e.root.join("answer")).unwrap();

    let second = e.m.start(req(&e, &[])).await.unwrap();
    assert_eq!(final_state(&e.m, &second.id).await, SessionState::Done);
    assert!(answer(&e).contains("allow-once"), "{}", answer(&e));
    let k = kinds(&e, &second.id);
    assert!(k.iter().any(|x| matches!(
        x,
        EventKind::ApprovalResolved {
            allowed: true,
            by: Decider::Policy,
            ..
        }
    )));
    assert!(e.m.approvals().list().is_empty(), "it never waited");
    e.bus.store().close().await;
}

// 4D R12: a day of work without leaving the app, end to end in the daemon: launch in a fresh
// worktree, an approval waits, "always allow" it, finish, restart (no waiting this time), clean up.
#[tokio::test(flavor = "multi_thread")]
async fn a_day_of_work_from_launch_to_cleanup() {
    use rookd::worktrees::Worktrees;
    let e = env(vec![], None);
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
    let repo = e.root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "one").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let worktrees = Worktrees::open(e.root.join("wts")).unwrap();
    let wt = worktrees.create(&repo, None).unwrap();

    // Launch in the worktree; the agent asks permission and waits for the user.
    let mut request = req(&e, &[]);
    request.cwd = wt.path.clone();
    let first = e.m.start(request.clone()).await.unwrap();
    let waiting = until("an approval", 10, || e.m.approvals().list().pop()).await;
    assert!(
        wt.path.join("a.txt").is_file(),
        "the agent works in the checked-out worktree"
    );
    // "Always allow" writes the rule, then the person allows this one.
    assert!(e.m.policy().allow_tool(&waiting.tool, false).unwrap());
    e.m.approvals()
        .resolve(&waiting.id, true, Decider::User)
        .await
        .unwrap();
    assert_eq!(final_state(&e.m, &first.id).await, SessionState::Done);

    // Restart: same request, and this time the rule settles it without waiting.
    std::fs::remove_file(e.root.join("answer")).unwrap();
    let second = e.m.restart(&first.id).await.unwrap();
    assert_eq!(final_state(&e.m, &second.id).await, SessionState::Done);
    assert!(answer(&e).contains("allow-once"));
    assert!(e.m.approvals().list().is_empty(), "no second wait");

    // Clean up: the worktree has no changes, so it is removed without force.
    worktrees.remove(&wt.id, false).unwrap();
    assert!(!wt.path.exists());
    assert!(
        repo.join("a.txt").is_file(),
        "the user's checkout is untouched"
    );
    e.bus.store().close().await;
}

// R9: nobody answers → denied after the policy's timeout.
#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_request_is_denied_after_the_timeout() {
    let e = env(vec![], Some(1));
    let live = e.m.start(req(&e, &[])).await.unwrap();
    assert_eq!(final_state(&e.m, &live.id).await, SessionState::Done);
    assert!(answer(&e).contains("reject-once"));
    assert!(kinds(&e, &live.id).iter().any(|x| matches!(
        x,
        EventKind::ApprovalResolved {
            allowed: false,
            by: Decider::Timeout,
            ..
        }
    )));
    e.bus.store().close().await;
}

// Stopping a session that waits for approval denies the request and empties the inbox.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_waiting_session_clears_its_requests() {
    let e = env(vec![], None);
    let live = e.m.start(req(&e, &[])).await.unwrap();
    until("an approval", 10, || e.m.approvals().list().pop()).await;
    e.m.stop(&live.id).await.unwrap();
    assert_eq!(final_state(&e.m, &live.id).await, SessionState::Stopped);
    assert!(e.m.approvals().list().is_empty());
    assert!(kinds(&e, &live.id).iter().any(|x| matches!(
        x,
        EventKind::ApprovalResolved {
            allowed: false,
            by: Decider::SessionEnded,
            ..
        }
    )));
    e.bus.store().close().await;
}

// An agent that keeps running after its conversation ended is stopped.
#[tokio::test(flavor = "multi_thread")]
async fn a_lingering_agent_is_stopped_after_its_turn() {
    let e = env(
        vec![ToolRule {
            tool: "fake_tool".into(),
            decision: Decision::Allow,
        }],
        None,
    );
    let live = e.m.start(req(&e, &[("FAKE_LINGER", "1")])).await.unwrap();
    until("stdin to close", 10, || {
        e.root.join("stdin_closed").exists().then_some(())
    })
    .await;
    let state = final_state(&e.m, &live.id).await;
    assert!(
        matches!(state, SessionState::Done | SessionState::Failed),
        "{state:?}"
    );
    assert!(answer(&e).contains("allow-once"));
    e.bus.store().close().await;
}

// R12: the ACP agent gets rook-context (rooted at the session's cwd) through session/new.
#[tokio::test(flavor = "multi_thread")]
async fn the_acp_session_gets_rook_context() {
    let allow = ToolRule {
        tool: "fake_tool".into(),
        decision: Decision::Allow,
    };
    let e = env(vec![allow], None);
    let live = e.m.start(req(&e, &[])).await.unwrap();
    assert_eq!(final_state(&e.m, &live.id).await, SessionState::Done);
    let line = std::fs::read_to_string(e.root.join("session_new")).unwrap();
    let msg: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(
        msg["params"]["mcpServers"],
        serde_json::json!([{
            "name": "rook-context",
            "command": "/opt/rook/rookd",
            "args": ["context-mcp", "--root", e.root.display().to_string()],
            "env": []
        }])
    );
    e.bus.store().close().await;
}

// Assisted mode: the agent only reads, so a request to run something is refused in code, without
// a person being asked, even when a rule would allow the tool.
#[tokio::test(flavor = "multi_thread")]
async fn an_assisted_grok_is_refused_a_command_even_when_a_rule_allows_it() {
    let e = env(
        vec![ToolRule {
            tool: "fake_tool".into(),
            decision: Decision::Allow,
        }],
        None,
    );
    let mut request = req(&e, &[]);
    request.assisted = true;
    let live = e.m.start_conversation(request).await.unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !e.root.join("answer").exists() {
        assert!(std::time::Instant::now() < end, "the request never settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(answer(&e).contains("reject-once"), "{}", answer(&e));
    assert!(e.m.approvals().list().is_empty(), "nobody was asked");
    e.m.stop(&live.id).await.ok();
    e.bus.store().close().await;
}
