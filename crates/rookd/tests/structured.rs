//! Structured sessions (phase 2A, R1): an agent on pipes, its stdout parsed by an adapter.
//! A fake `claude` replays a recorded stream so no account is needed.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rook_protocol::{EventKind, PlanWindow, SessionState};
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule};
use rookd::profiles::Profiles;
use rookd::sessions::{Adapter, Manager, SessionError, StartRequest};
use rookd::store::{Scope, Store};

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    bin: PathBuf,
    m: Manager,
    bus: Bus,
}

fn env() -> Env {
    env_with_raw_log(false)
}

/// An environment that copies what the agent prints to `<root>/raw-logs` when `raw` is set.
fn env_with_raw_log(raw: bool) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let store = Store::open(root.join("rook.db")).unwrap();
    let bus = Bus::new(store, 256);
    let policy = Policy {
        rules: vec![Rule {
            command: "claude".into(),
            decision: Decision::Allow,
        }],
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
        Profiles::default(),
    )
    .with_parent_env(parent)
    .with_refresh_dir(root.join("refresh"))
    .with_codex_home(Some(root.join("codex")))
    .with_raw_log_dir(raw.then(|| root.join("raw-logs")));
    Env {
        _dir: dir,
        root,
        bin,
        m,
        bus,
    }
}

fn fake_claude(bin: &Path, script: &str) {
    let p = bin.join("claude");
    std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rook-adapters/fixtures/claude")
        .join(format!("{name}.jsonl"))
        .canonicalize()
        .unwrap()
        .display()
        .to_string()
}

fn req(e: &Env, extra: &[(&str, String)]) -> StartRequest {
    StartRequest {
        agent: Adapter::Claude.agent(),
        argv: Adapter::Claude.argv("find add", None, None),
        cwd: e.root.clone(),
        worktree: None,
        env: extra
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        task: Some("find add".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: Some(Adapter::Claude),
        prompt: None,
        assisted: false,
    }
}

async fn final_state(m: &Manager, id: &str) -> SessionState {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = m.get(id).unwrap().state();
        if rookd::state::is_terminal(s) {
            return s;
        }
        assert!(Instant::now() < deadline, "session never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// S1.1: a recorded subagent run flows through the parser into the store.
#[tokio::test(flavor = "multi_thread")]
async fn a_structured_claude_run_is_parsed_into_events_usage_and_plans() {
    let e = env();
    fake_claude(&e.bin, r#"cat "$ROOK_FAKE_STREAM""#);
    let live =
        e.m.start(req(&e, &[("ROOK_FAKE_STREAM", fixture("subagent"))]))
            .await
            .unwrap();
    assert!(live.isolated);
    assert_eq!(live.adapter, Some(Adapter::Claude));
    assert_eq!(final_state(&e.m, &live.id).await, SessionState::Done);

    let store = e.bus.store();
    let events = store.tail(Some(&live.id), 500).unwrap();
    let kinds: Vec<&EventKind> = events.iter().map(|s| &s.event.kind).collect();
    assert!(
        matches!(
            kinds[0],
            EventKind::State {
                state: SessionState::Running
            }
        ),
        "{:?}",
        kinds[0]
    );
    assert!(kinds.iter().any(
        |k| matches!(k, EventKind::Started { model: Some(m), .. } if m == "claude-haiku-5-5")
    ));
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, EventKind::SubagentSpawned { .. }))
    );
    // Usage and Finished are recorded before the final state.
    let pos = |f: &dyn Fn(&EventKind) -> bool| kinds.iter().position(|k| f(k)).unwrap();
    let usage = pos(&|k| matches!(k, EventKind::Usage(_)));
    let finished = pos(&|k| matches!(k, EventKind::Finished { .. }));
    let done = pos(&|k| {
        matches!(
            k,
            EventKind::State {
                state: SessionState::Done
            }
        )
    });
    assert!(usage < done && finished < done, "{kinds:?}");

    let rollup = store.rollups(Scope::Session, Some(&live.id), 10).unwrap();
    assert_eq!(rollup.len(), 1);
    assert_eq!(
        rollup[0].cost_usd, 0.00631718,
        "reported cost, not estimated"
    );
    assert_eq!(rollup[0].cost_estimated_usd, 0.0);

    let sessions = store.sessions().unwrap();
    let root = sessions.iter().find(|s| s.id == live.id).unwrap();
    assert_eq!(root.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(root.task.as_deref(), Some("find add"));
    let child = sessions
        .iter()
        .find(|s| s.parent_id.as_deref() == Some(live.id.as_str()))
        .expect("the subagent is a child session");
    assert_eq!(child.state, "done");

    let plans = store.plans().unwrap();
    assert_eq!(
        plans.iter().map(|p| p.window).collect::<Vec<_>>(),
        [PlanWindow::FiveHour, PlanWindow::Weekly]
    );
    e.bus.store().close().await;
}

// S1.3
#[tokio::test(flavor = "multi_thread")]
async fn structured_sessions_take_no_input() {
    let e = env();
    fake_claude(&e.bin, "sleep 30");
    let live = e.m.start(req(&e, &[])).await.unwrap();
    assert!(matches!(
        e.m.input(&live.id, b"hi\n"),
        Err(SessionError::NoInput(_))
    ));
    e.m.stop(&live.id).await.unwrap();
    e.bus.store().close().await;
}

// S1.4: an orphan that left the descendant tree (double fork) but kept the process group and
// the stdout pipe is still stopped, and the session still ends.
#[tokio::test(flavor = "multi_thread")]
async fn stop_reaches_orphans_in_the_process_group() {
    let e = env();
    let pidfile = e.root.join("orphan.pid");
    fake_claude(
        &e.bin,
        r#"( trap '' INT TERM; sleep 300 & echo $! > "$ROOK_PIDFILE" )
echo '{"type":"system","subtype":"init","model":"m"}'
sleep 300"#,
    );
    let live =
        e.m.start(req(&e, &[("ROOK_PIDFILE", pidfile.display().to_string())]))
            .await
            .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let orphan: u32 = loop {
        if let Some(pid) = std::fs::read_to_string(&pidfile)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "no orphan pid");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(common::pid_alive(orphan));
    e.m.stop(&live.id).await.unwrap();
    assert_eq!(final_state(&e.m, &live.id).await, SessionState::Stopped);
    let deadline = Instant::now() + Duration::from_secs(5);
    while common::pid_alive(orphan) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!common::pid_alive(orphan), "orphan {orphan} survived");
    e.bus.store().close().await;
}

// A run that dies without a `result` still records usage from its messages.
#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_run_falls_back_to_message_usage_and_fails() {
    let e = env();
    fake_claude(
        &e.bin,
        r#"grep -v '"type":"result"' "$ROOK_FAKE_STREAM"; exit 3"#,
    );
    let live =
        e.m.start(req(&e, &[("ROOK_FAKE_STREAM", fixture("basic-tool-call"))]))
            .await
            .unwrap();
    assert_eq!(final_state(&e.m, &live.id).await, SessionState::Failed);
    let rollup = e
        .bus
        .store()
        .rollups(Scope::Session, Some(&live.id), 10)
        .unwrap();
    assert_eq!(rollup[0].input_tokens, 4);
    assert!(
        rollup[0].cost_estimated_usd > 0.0,
        "estimated from the price table"
    );
    e.bus.store().close().await;
}

fn call(method: &str, params: serde_json::Value) -> String {
    serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string()
}

async fn rpc(
    ctx: &rookd::rpc::Ctx,
    conn: &mut rookd::rpc::ConnState,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let reply = rookd::rpc::dispatch(ctx, conn, call(method, params).as_bytes())
        .await
        .expect("a reply");
    serde_json::from_str(&reply).unwrap()
}

/// A dispatch context over the environment's manager. The returned `TempDir` owns the files and
/// must stay alive for the whole test.
fn rpc_ctx(e: Env) -> (rookd::rpc::Ctx, Bus, tempfile::TempDir) {
    let (tx, _rx) = tokio::sync::watch::channel(false);
    let bus = e.bus.clone();
    let sessions = std::sync::Arc::new(e.m);
    let teams = std::sync::Arc::new(rookd::teams::Teams::new(
        sessions.clone(),
        e.bus.clone(),
        rookd::teams::RolesSource::File(None),
    ));
    let ctx = rookd::rpc::Ctx {
        bus: e.bus,
        started: Instant::now(),
        shutdown: tx,
        sessions,
        sync: None,
        teams,
    };
    (ctx, bus, e._dir)
}

// Plans panel "Refresh": one tiny Claude run (cheapest model, one-word prompt, empty scratch dir,
// no tools), at most one a minute, and the plan windows land in the store.
#[tokio::test(flavor = "multi_thread")]
async fn usage_refresh_runs_one_tiny_claude_request_and_the_plans_follow() {
    use serde_json::json;
    let e = env();
    let log = e.root.join("run.log");
    fake_claude(
        &e.bin,
        &format!(
            "printf '%s\\n' \"$*\" > {log}; pwd >> {log}; cat '{fixture}'",
            log = log.display(),
            fixture = fixture("basic-tool-call")
        ),
    );
    let (ctx, bus, _keep) = rpc_ctx(e);
    let mut conn = rookd::rpc::ConnState::default();
    rpc(
        &ctx,
        &mut conn,
        "rook.hello",
        json!({ "protocolVersion": 1 }),
    )
    .await;

    let r = rpc(
        &ctx,
        &mut conn,
        "usage.refresh",
        json!({ "agent": "claude" }),
    )
    .await;
    let id = r["result"]["sessionId"]
        .as_str()
        .unwrap_or_else(|| panic!("no session id in {r}"))
        .to_string();
    assert_eq!(final_state(&ctx.sessions, &id).await, SessionState::Done);

    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.contains("--model claude-haiku-5-5"), "{ran}");
    assert!(
        ran.contains("Reply with exactly the single word: ok"),
        "{ran}"
    );
    assert!(!ran.contains("--allowedTools"), "no tools: {ran}");
    let cwd = ran.lines().last().unwrap();
    assert!(
        cwd.ends_with("/refresh"),
        "an empty scratch directory, not a project: {cwd}"
    );
    assert_eq!(
        bus.store()
            .plans()
            .unwrap()
            .iter()
            .map(|p| p.window)
            .collect::<Vec<_>>(),
        [PlanWindow::FiveHour, PlanWindow::Weekly]
    );

    // A second press right away is refused, and costs nothing.
    let again = rpc(
        &ctx,
        &mut conn,
        "usage.refresh",
        json!({ "agent": "claude" }),
    )
    .await;
    assert_eq!(again["error"]["code"], -32602, "{again}");
    assert!(
        again["error"]["message"]
            .as_str()
            .unwrap()
            .contains("a moment ago")
    );
    for bad in [
        json!({ "agent": "grok" }),
        json!({}),
        json!({ "agent": "claude", "x": 1 }),
    ] {
        let r = rpc(&ctx, &mut conn, "usage.refresh", bad).await;
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    bus.store().close().await;
}

// A refresh that cannot start (here: the policy does not allow `claude`) is reported and does
// not use up the minute.
#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_that_cannot_start_is_reported_and_can_be_retried() {
    use serde_json::json;
    let e = env();
    fake_claude(&e.bin, "cat /dev/null");
    let policy = Policy {
        rules: vec![],
        ..Default::default()
    };
    let m = Manager::new(
        e.bus.clone(),
        policy,
        common::mgr::noop_awake(),
        common::mgr::grace(),
        Profiles::default(),
    )
    .with_parent_env(vec![(
        "PATH".to_string(),
        format!("{}:/usr/bin:/bin", e.bin.display()),
    )])
    .with_refresh_dir(e.root.join("refresh"));
    let (tx, _rx) = tokio::sync::watch::channel(false);
    let sessions = std::sync::Arc::new(m);
    let teams = std::sync::Arc::new(rookd::teams::Teams::new(
        sessions.clone(),
        e.bus.clone(),
        rookd::teams::RolesSource::File(None),
    ));
    let ctx = rookd::rpc::Ctx {
        bus: e.bus.clone(),
        started: Instant::now(),
        shutdown: tx,
        sessions,
        sync: None,
        teams,
    };
    let mut conn = rookd::rpc::ConnState::default();
    rpc(
        &ctx,
        &mut conn,
        "rook.hello",
        json!({ "protocolVersion": 1 }),
    )
    .await;
    for _ in 0..2 {
        let r = rpc(
            &ctx,
            &mut conn,
            "usage.refresh",
            json!({ "agent": "claude" }),
        )
        .await;
        let msg = r["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(
            !msg.contains("a moment ago"),
            "a failed start must not burn the turn: {r}"
        );
    }
    e.bus.store().close().await;
}

// Codex's refresh is free: it reads Codex's own log at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_refresh_reads_the_log_now() {
    use serde_json::json;
    let e = env();
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let dir = e.root.join("codex/sessions/2026/12/02");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("rollout-2026-12-02T09-00-00-abc.jsonl"),
        format!(
            r#"{{"type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"plan_type":"pro","primary":{{"used_percent":12.0,"window_minutes":300,"resets_at":{}}},"secondary":{{"used_percent":34.0,"window_minutes":10080,"resets_at":{}}}}}}}}}
"#,
            now_s + 3600,
            now_s + 86_400
        ),
    )
    .unwrap();
    let (ctx, bus, _keep) = rpc_ctx(e);
    let mut conn = rookd::rpc::ConnState::default();
    rpc(
        &ctx,
        &mut conn,
        "rook.hello",
        json!({ "protocolVersion": 1 }),
    )
    .await;
    let r = rpc(
        &ctx,
        &mut conn,
        "usage.refresh",
        json!({ "agent": "codex" }),
    )
    .await;
    assert_eq!(r["result"]["readings"], 2, "{r}");
    let plans = bus.store().plans().unwrap();
    assert_eq!(plans.len(), 2);
    assert!(
        plans
            .iter()
            .all(|p| p.provider == rook_protocol::Provider::Openai)
    );
    bus.store().close().await;
}

// What the agent printed is copied line for line to a private file when that is turned on, and
// to nothing when it is off.
#[tokio::test(flavor = "multi_thread")]
async fn the_raw_output_is_kept_only_when_asked_for() {
    for on in [true, false] {
        let e = env_with_raw_log(on);
        fake_claude(&e.bin, r#"cat "$ROOK_FAKE_STREAM""#);
        let live =
            e.m.start(req(&e, &[("ROOK_FAKE_STREAM", fixture("subagent"))]))
                .await
                .unwrap();
        assert_eq!(final_state(&e.m, &live.id).await, SessionState::Done);
        let file = e.root.join("raw-logs").join(format!("{}.jsonl", live.id));
        if on {
            let copy = std::fs::read_to_string(&file).unwrap();
            let original = std::fs::read_to_string(fixture("subagent")).unwrap();
            let lines = |t: &str| t.lines().filter(|l| !l.trim().is_empty()).count();
            assert_eq!(lines(&copy), lines(&original));
            assert!(copy.starts_with(original.lines().next().unwrap()));
        } else {
            assert!(!e.root.join("raw-logs").exists());
        }
    }
}
