//! Codex conversations: a structured Codex session that waits for a reply after each turn and
//! resumes the same thread for the next one. A fake `codex` replays a recorded stream.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rook_adapters::codex::Sandbox;
use rook_protocol::{EventKind, SessionState};
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule};
use rookd::profiles::Profiles;
use rookd::sessions::{Adapter, Manager, SessionError, StartRequest};
use rookd::store::{Scope, Store};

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
n=$(ls "$HOME"/argv.* 2>/dev/null | wc -l | tr -d ' ')
printf '%s\n' "$@" > "$HOME/argv.$n"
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

// The thread the recorded basic-tool-call stream starts.
const THREAD: &str = "01a2236b-270c-7082-bcbb-3c7edd7af053";

fn conv_req(e: &Env, sandbox: Option<Sandbox>) -> StartRequest {
    req(
        e,
        sandbox,
        &[("ROOK_FAKE_STREAM", fixture("basic-tool-call"))],
    )
}

async fn waiting_or_ended(m: &Manager, id: &str) -> SessionState {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = m.get(id).unwrap().state();
        if s == SessionState::WaitingInput || rookd::state::is_terminal(s) {
            return s;
        }
        assert!(Instant::now() < deadline, "the turn never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn argv(e: &Env, n: usize) -> Vec<String> {
    std::fs::read_to_string(e.root.join(format!("argv.{n}")))
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

fn states(e: &Env, id: &str) -> Vec<SessionState> {
    e.bus
        .store()
        .tail(Some(id), 500)
        .unwrap()
        .iter()
        .filter_map(|s| match &s.event.kind {
            EventKind::State { state } => Some(*state),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_conversation_waits_for_a_reply_and_resumes_its_thread() {
    let e = env();
    let live = e.m.start_conversation(conv_req(&e, None)).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );

    let next = e.m.reply(&live.id, "now add tests").await.unwrap();
    assert_eq!(next.id, live.id, "same session, same card");
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );

    // The first turn is an ordinary run; the second resumes the thread, still isolated, still
    // read-only, and the prompt comes after `--`.
    assert!(!argv(&e, 0).contains(&"resume".to_string()));
    assert_eq!(
        argv(&e, 1),
        [
            "exec",
            "--ignore-user-config",
            "resume",
            "--json",
            "--skip-git-repo-check",
            "-c",
            "sandbox_mode=\"read-only\"",
            THREAD,
            "--",
            "now add tests"
        ]
    );

    let store = e.bus.store();
    let events = store.tail(Some(&live.id), 500).unwrap();
    let kinds: Vec<&EventKind> = events.iter().map(|s| &s.event.kind).collect();
    assert_eq!(
        kinds
            .iter()
            .filter(|k| matches!(k, EventKind::Started { .. }))
            .count(),
        1,
        "one card, not one per turn"
    );
    assert!(kinds.iter().any(|k| matches!(
        k,
        EventKind::Message { role: rook_protocol::Role::User, text } if text == "now add tests"
    )));
    assert_eq!(
        states(&e, &live.id),
        [
            SessionState::Running,
            SessionState::WaitingInput,
            SessionState::Running,
            SessionState::WaitingInput
        ]
    );
    let rollup = store.rollups(Scope::Session, Some(&live.id), 10).unwrap();
    assert_eq!(rollup.len(), 1);
    assert_eq!(rollup[0].turns, 2, "each turn's usage adds to the totals");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workspace_write_conversation_keeps_that_sandbox_and_no_other() {
    let e = env();
    let live =
        e.m.start_conversation(conv_req(&e, Some(Sandbox::WorkspaceWrite)))
            .await
            .unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    e.m.reply(&live.id, "go on").await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    let second = argv(&e, 1);
    assert!(
        second.contains(&"sandbox_mode=\"workspace-write\"".to_string()),
        "{second:?}"
    );
    assert!(
        !second
            .iter()
            .any(|a| a.contains("danger") || a == "--dangerously-bypass-approvals-and-sandbox"),
        "{second:?}"
    );
}

// A conversation started read-only can be let edit its folder: the next turn resumes the same
// thread with workspace-write, and the choice can be taken back. Full access is never offered.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_conversation_can_be_let_edit_its_folder_from_the_next_turn() {
    let e = env();
    let live = e.m.start_conversation(conv_req(&e, None)).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    e.m.set_sandbox(&live.id, Sandbox::WorkspaceWrite)
        .await
        .unwrap();
    e.m.reply(&live.id, "now edit it").await.unwrap();
    waiting_or_ended(&e.m, &live.id).await;
    let second = argv(&e, 1);
    assert!(
        second.contains(&"sandbox_mode=\"workspace-write\"".to_string()),
        "{second:?}"
    );
    assert!(
        !second.iter().any(|a| a.contains("read-only")),
        "{second:?}"
    );

    e.m.set_sandbox(&live.id, Sandbox::ReadOnly).await.unwrap();
    e.m.reply(&live.id, "only look").await.unwrap();
    waiting_or_ended(&e.m, &live.id).await;
    let third = argv(&e, 2);
    assert!(
        third.contains(&"sandbox_mode=\"read-only\"".to_string()),
        "{third:?}"
    );
    assert!(matches!(
        e.m.set_sandbox("nope", Sandbox::WorkspaceWrite).await,
        Err(rookd::sessions::SessionError::Unknown(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_can_go_on_for_any_number_of_messages() {
    let e = env();
    let live =
        e.m.start_conversation(conv_req(&e, Some(Sandbox::WorkspaceWrite)))
            .await
            .unwrap();
    waiting_or_ended(&e.m, &live.id).await;
    for (n, text) in [(1, "second"), (2, "third"), (3, "fourth")] {
        e.m.reply(&live.id, text).await.unwrap();
        assert_eq!(
            waiting_or_ended(&e.m, &live.id).await,
            SessionState::WaitingInput,
            "message {text}"
        );
        // Every turn is built from the first command, so the sandbox and the resume never stack.
        let a = argv(&e, n);
        assert_eq!(a.iter().filter(|x| *x == "resume").count(), 1, "{a:?}");
        assert!(
            a.contains(&"sandbox_mode=\"workspace-write\"".to_string()),
            "{a:?}"
        );
        assert_eq!(a.last().map(String::as_str), Some(text));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_waiting_codex_conversation_ends_it() {
    let e = env();
    let live = e.m.start_conversation(conv_req(&e, None)).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    e.m.stop(&live.id).await.unwrap();
    assert_eq!(e.m.get(&live.id).unwrap().state(), SessionState::Stopped);
    assert!(matches!(
        e.m.reply(&live.id, "still there?").await,
        Err(SessionError::NotWaiting(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_codex_run_still_finishes() {
    let e = env();
    let live = e.m.start(conv_req(&e, None)).await.unwrap();
    assert_eq!(waiting_or_ended(&e.m, &live.id).await, SessionState::Done);
    assert!(matches!(
        e.m.reply(&live.id, "more").await,
        Err(SessionError::NoConversation(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_codex_turn_ends_the_conversation_as_failed() {
    let e = env();
    let live =
        e.m.start_conversation(req(
            &e,
            None,
            &[
                ("ROOK_FAKE_STREAM", fixture("basic-tool-call")),
                ("ROOK_FAKE_EXIT", "1".to_string()),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(waiting_or_ended(&e.m, &live.id).await, SessionState::Failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assisted_codex_runs_read_only_even_if_it_was_started_with_write_access() {
    let e = env();
    let mut request = conv_req(&e, Some(Sandbox::WorkspaceWrite));
    request.assisted = true;
    let live = e.m.start_conversation(request).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    let first = argv(&e, 0);
    let at = first.iter().position(|a| a == "--sandbox").unwrap();
    assert_eq!(first[at + 1], "read-only", "{first:?}");

    e.m.reply(&live.id, "go on").await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    let second = argv(&e, 1);
    assert!(
        second.contains(&"sandbox_mode=\"read-only\"".to_string()),
        "{second:?}"
    );
    assert!(
        !second.iter().any(|a| a.contains("workspace-write")),
        "{second:?}"
    );

    // Back to working: the sandbox it was started with returns, nothing was lost.
    e.m.set_assisted(&live.id, false).await.unwrap();
    e.m.reply(&live.id, "now edit").await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    let third = argv(&e, 2);
    assert!(
        third.contains(&"sandbox_mode=\"workspace-write\"".to_string()),
        "{third:?}"
    );
    e.m.stop(&live.id).await.ok();
}
