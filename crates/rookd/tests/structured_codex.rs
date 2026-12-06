//! Structured Codex sessions (phase 2B, R5–R7). A fake `codex` records its argv, writes a
//! recorded session log where Codex would, and replays a recorded stream.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rook_adapters::codex::Sandbox;
use rook_protocol::{EventKind, PlanWindow, Provider, SessionState, UsageSource};
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule};
use rookd::profiles::Profiles;
use rookd::sessions::{Adapter, Manager, StartRequest};
use rookd::store::{Scope, Store};

const THREAD: &str = "01a2236b-67df-7e62-80f2-ca9c58a511a5";
const CANCELLED: &str = "01a2236b-9979-7182-963c-4d7f349fb616";

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    m: Manager,
    bus: Bus,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // Replays $ROOK_FAKE_STREAM after dropping $ROOK_FAKE_LOG where Codex keeps its logs.
    let fake = bin.join("codex");
    std::fs::write(
        &fake,
        r#"#!/bin/sh
printf '%s\n' "$@" > "$HOME/argv"
if [ -n "$ROOK_FAKE_LOG" ]; then
  d="$HOME/.codex/sessions/2026/11/28"
  mkdir -p "$d"
  cp "$ROOK_FAKE_LOG" "$d/rollout-2026-11-28T15-29-31-$ROOK_FAKE_THREAD.jsonl"
fi
cat "$ROOK_FAKE_STREAM"
exit "${ROOK_FAKE_EXIT:-0}"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let store = Store::open(root.join("rook.db")).unwrap();
    let bus = Bus::new(store, 256);
    let policy = Policy {
        rules: vec![Rule {
            command: "codex".into(),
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
    .with_parent_env(parent);
    Env {
        _dir: dir,
        root,
        m,
        bus,
    }
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rook-adapters/fixtures/codex")
        .join(format!("{name}.jsonl"))
        .canonicalize()
        .unwrap()
        .display()
        .to_string()
}

fn req(e: &Env, sandbox: Option<Sandbox>, extra: &[(&str, String)]) -> StartRequest {
    StartRequest {
        agent: Adapter::Codex.agent(),
        argv: Adapter::Codex.argv("append a line", None, sandbox),
        cwd: e.root.clone(),
        worktree: None,
        env: extra
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        task: Some("append a line".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: Some(Adapter::Codex),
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

/// The session has ended AND its events are in the store. The in-memory state flips a moment before
/// the writer has stored the last events, so a test that reads the store at once can miss them.
async fn settled(e: &Env, id: &str) -> SessionState {
    let state = final_state(&e.m, id).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let events = e.bus.store().tail(Some(id), 500).unwrap();
        let stored = events.iter().any(|s| {
            matches!(&s.event.kind, EventKind::State { state } if rookd::state::is_terminal(*state))
        });
        if stored {
            return state;
        }
        assert!(
            Instant::now() < deadline,
            "the end of the session was never stored"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn argv(e: &Env) -> Vec<String> {
    std::fs::read_to_string(e.root.join("argv"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

// R5 + R6 + R7: an isolated read-only run; the log adds the model and the plan windows.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_run_is_parsed_with_its_session_log() {
    let e = env();
    let live =
        e.m.start(req(
            &e,
            None,
            &[
                ("ROOK_FAKE_STREAM", fixture("read-only-sandbox-edit")),
                ("ROOK_FAKE_LOG", fixture("rollout-read-only-sandbox-edit")),
                ("ROOK_FAKE_THREAD", THREAD.to_string()),
            ],
        ))
        .await
        .unwrap();
    assert!(live.isolated, "codex exec runs with --ignore-user-config");
    assert_eq!(settled(&e, &live.id).await, SessionState::Done);
    assert_eq!(
        argv(&e),
        [
            "exec",
            "--ignore-user-config",
            "--json",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--",
            "append a line"
        ]
    );

    let store = e.bus.store();
    let events = store.tail(Some(&live.id), 500).unwrap();
    let kinds: Vec<&EventKind> = events.iter().map(|s| &s.event.kind).collect();
    assert!(kinds.iter().any(|k| matches!(k, EventKind::Started { .. })));
    assert!(kinds.iter().any(
        |k| matches!(k, EventKind::ToolCall { name, .. } if name == "mcp__engram__mem_session_summary")
    ));
    let pos = |f: &dyn Fn(&EventKind) -> bool| kinds.iter().position(|k| f(k)).unwrap();
    let usage = pos(&|k| matches!(k, EventKind::Usage(_)));
    let done = pos(&|k| {
        matches!(
            k,
            EventKind::State {
                state: SessionState::Done
            }
        )
    });
    assert!(usage < done, "{kinds:?}");

    let rollup = store.rollups(Scope::Session, Some(&live.id), 10).unwrap();
    assert_eq!(rollup.len(), 1, "one usage report, not stream + log");
    assert_eq!(rollup[0].model, "gpt-6.2-astra");
    assert_eq!(rollup[0].input_tokens, 57_434 - 46_336);
    assert_eq!(rollup[0].cache_read, 46_336);
    assert_eq!(rollup[0].output_tokens, 167);

    let plans = store.plans().unwrap();
    assert_eq!(
        plans
            .iter()
            .map(|p| (p.provider, p.window, p.used_pct))
            .collect::<Vec<_>>(),
        [
            (Provider::Openai, PlanWindow::FiveHour, Some(31.0)),
            (Provider::Openai, PlanWindow::Weekly, Some(5.0)),
        ]
    );
    assert!(plans.iter().all(|p| p.source == UsageSource::ParsedLog));
    store.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn workspace_write_is_passed_through() {
    let e = env();
    let live =
        e.m.start(req(
            &e,
            Some(Sandbox::WorkspaceWrite),
            &[("ROOK_FAKE_STREAM", fixture("basic-tool-call"))],
        ))
        .await
        .unwrap();
    assert_eq!(settled(&e, &live.id).await, SessionState::Done);
    let a = argv(&e);
    let i = a.iter().position(|x| x == "--sandbox").unwrap();
    assert_eq!(a[i + 1], "workspace-write");
    // No session log: the stream's usage alone, no plan windows, still done.
    let store = e.bus.store();
    let rollup = store.rollups(Scope::Session, Some(&live.id), 10).unwrap();
    assert_eq!(rollup[0].output_tokens, 160);
    assert!(store.plans().unwrap().is_empty());
    store.close().await;
}

// R7: SIGINT ends the stream without turn.completed; usage comes from the log.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_codex_turn_records_usage_from_the_log() {
    let e = env();
    let live =
        e.m.start(req(
            &e,
            None,
            &[
                ("ROOK_FAKE_STREAM", fixture("cancel-sigint")),
                ("ROOK_FAKE_LOG", fixture("rollout-cancel-sigint")),
                ("ROOK_FAKE_THREAD", CANCELLED.to_string()),
                ("ROOK_FAKE_EXIT", "1".to_string()),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(settled(&e, &live.id).await, SessionState::Failed);
    let store = e.bus.store();
    let rollup = store.rollups(Scope::Session, Some(&live.id), 10).unwrap();
    assert_eq!(rollup.len(), 1, "{rollup:?}");
    assert_eq!(rollup[0].output_tokens, 52);
    assert_eq!(rollup[0].model, "gpt-6.2-astra");
    let five = store
        .plans()
        .unwrap()
        .into_iter()
        .find(|p| p.window == PlanWindow::FiveHour)
        .unwrap();
    assert_eq!(five.used_pct, Some(32.0));
    store.close().await;
}
