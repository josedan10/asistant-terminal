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
        Profiles::new(root.join("profiles")),
    )
    .with_parent_env(parent);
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
