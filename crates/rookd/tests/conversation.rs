//! Conversations: a structured Claude Code session that waits for a reply after each turn and
//! resumes the same conversation for the next one. A fake `claude` replays a recorded stream.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rook_protocol::{EventKind, SessionState};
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

/// A manager over the store in `root`. A second one on the same store is a daemon that restarted.
fn manager(root: &Path, bin: &Path) -> (Manager, Bus) {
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
    .with_codex_home(Some(root.join("codex")));
    (m, bus)
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let (m, bus) = manager(&root, &bin);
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

const SESSION: &str = "f3b09ab3-deb8-4697-bfee-2005ce950bdb";

/// A fake claude that records each run's arguments, then replays the stream.
fn recording_claude(e: &Env) {
    fake_claude(
        &e.bin,
        r#"n=$(ls "$ROOK_ROOT"/argv.* 2>/dev/null | wc -l | tr -d ' ')
printf '%s\n' "$@" > "$ROOK_ROOT/argv.$n"
cat "$ROOK_FAKE_STREAM"
exit "${ROOK_FAKE_EXIT:-0}""#,
    );
}

fn conv_req(e: &Env, extra: &[(&str, String)]) -> StartRequest {
    let mut env = vec![
        ("ROOK_ROOT", e.root.display().to_string()),
        ("ROOK_FAKE_STREAM", fixture("basic-tool-call")),
    ];
    env.extend(extra.iter().map(|(k, v)| (*k, v.clone())));
    req(e, &env)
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
async fn a_conversation_waits_for_a_reply_instead_of_finishing() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    // The session stays open; its first turn is in the timeline, with no Done after it.
    let s = states(&e, &live.id);
    assert_eq!(s.last(), Some(&SessionState::WaitingInput), "{s:?}");
    assert!(!s.contains(&SessionState::Done), "{s:?}");
    assert!(
        e.m.get(&live.id).unwrap().is_running(),
        "still a live conversation"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_resumes_the_same_conversation_on_the_same_session() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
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

    // The second process resumed Claude's own conversation with the new prompt.
    let second = argv(&e, 1);
    let p = second.iter().position(|a| a == "-p").unwrap();
    assert_eq!(second[p + 1], "now add tests");
    assert_eq!(second[p + 2], "--resume");
    assert_eq!(second[p + 3], SESSION);
    assert!(
        !argv(&e, 0).contains(&"--resume".to_string()),
        "the first turn did not resume"
    );

    let store = e.bus.store();
    let events = store.tail(Some(&live.id), 500).unwrap();
    let kinds: Vec<&EventKind> = events.iter().map(|s| &s.event.kind).collect();
    let started = kinds
        .iter()
        .filter(|k| matches!(k, EventKind::Started { .. }))
        .count();
    assert_eq!(started, 1, "one card, not one per turn");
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
    // Each turn's usage adds to the session's totals.
    let rollup = store.rollups(Scope::Session, Some(&live.id), 10).unwrap();
    assert_eq!(rollup.len(), 1);
    assert_eq!(rollup[0].turns, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_one_of_two_simultaneous_replies_starts_a_turn() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    let (a, b) = tokio::join!(e.m.reply(&live.id, "one"), e.m.reply(&live.id, "two"));
    assert_eq!(
        [a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(),
        1,
        "exactly one reply wins"
    );
    let loser = if a.is_err() { a } else { b };
    assert!(matches!(loser, Err(SessionError::NotWaiting(_))));
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    assert_eq!(
        std::fs::read_dir(&e.root)
            .unwrap()
            .filter(|f| {
                f.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("argv.")
            })
            .count(),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_is_refused_unless_the_conversation_is_waiting_for_one() {
    let e = env();
    recording_claude(&e);
    // A plain structured run is not a conversation.
    let single = e.m.start(conv_req(&e, &[])).await.unwrap();
    assert_eq!(final_state(&e.m, &single.id).await, SessionState::Done);
    assert!(matches!(
        e.m.reply(&single.id, "more").await,
        Err(SessionError::NoConversation(_))
    ));
    assert!(matches!(
        e.m.reply("nope", "x").await,
        Err(SessionError::Unknown(_))
    ));

    // While a turn runs there is nothing to reply to.
    fake_claude(&e.bin, "sleep 30");
    let busy = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert!(matches!(
        e.m.reply(&busy.id, "too soon").await,
        Err(SessionError::NoConversation(_) | SessionError::NotWaiting(_))
    ));
    e.m.stop(&busy.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_waiting_conversation_ends_it_for_good() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    e.m.stop(&live.id).await.unwrap();
    assert_eq!(e.m.get(&live.id).unwrap().state(), SessionState::Stopped);
    assert_eq!(states(&e, &live.id).last(), Some(&SessionState::Stopped));
    assert!(!e.m.get(&live.id).unwrap().is_running());
    assert!(matches!(
        e.m.reply(&live.id, "still there?").await,
        Err(SessionError::NotWaiting(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_all_ends_waiting_conversations_too() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    let m = std::sync::Arc::new(e.m);
    m.stop_all().await;
    assert_eq!(m.get(&live.id).unwrap().state(), SessionState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_fails_ends_the_conversation_as_failed() {
    let e = env();
    recording_claude(&e);
    let live =
        e.m.start_conversation(conv_req(&e, &[("ROOK_FAKE_EXIT", "1".to_string())]))
            .await
            .unwrap();
    assert_eq!(waiting_or_ended(&e.m, &live.id).await, SessionState::Failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_with_nothing_to_resume_just_finishes() {
    let e = env();
    // The agent never says which conversation it is: there is nothing a reply could resume.
    fake_claude(
        &e.bin,
        "echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false}'",
    );
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert_eq!(waiting_or_ended(&e.m, &live.id).await, SessionState::Done);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_that_cannot_start_leaves_the_conversation_waiting() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    // The agent has gone from the machine: the next turn cannot be spawned.
    std::fs::remove_file(e.bin.join("claude")).unwrap();
    assert!(e.m.reply(&live.id, "go on").await.is_err());
    assert_eq!(
        e.m.get(&live.id).unwrap().state(),
        SessionState::WaitingInput
    );
    // And it can still be ended.
    e.m.stop(&live.id).await.unwrap();
    assert_eq!(e.m.get(&live.id).unwrap().state(), SessionState::Stopped);
}

/// Wait until the store has the continuation of `id` (it is written just after the turn ends).
/// The continuation a restarted daemon would bring back: stored, and with the session stored as
/// waiting. The state is written from events, so it can trail the live session's own state and
/// the continuation; a restart before then would not find the conversation.
async fn stored_continuation(bus: &Bus, id: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some((state, Some(json))) = bus.store().continuation(id).unwrap()
            && state == "waiting_input"
        {
            return json;
        }
        assert!(Instant::now() < deadline, "no continuation was stored");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_conversation_resumes_after_the_daemon_restarts() {
    let e = env();
    // The request's env is not kept across a restart, so this fake claude names its paths itself.
    fake_claude(
        &e.bin,
        &format!(
            r#"n=$(ls "{root}"/argv.* 2>/dev/null | wc -l | tr -d ' ')
printf '%s\n' "$@" > "{root}/argv.$n"
cat "{stream}""#,
            root = e.root.display(),
            stream = fixture("basic-tool-call"),
        ),
    );
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    let json = stored_continuation(&e.bus, &live.id).await;
    // The daemon restarts: the new one knows the session only from the store.
    let (restarted, _bus) = manager(&e.root, &e.bin);
    assert!(restarted.get(&live.id).is_err(), "not live after a restart");

    let next = restarted.reply(&live.id, "now add tests").await.unwrap();
    assert_eq!(next.id, live.id, "same session, same card");
    assert_eq!(
        waiting_or_ended(&restarted, &live.id).await,
        SessionState::WaitingInput
    );
    // The new process resumed Claude's own conversation, with the new prompt.
    let second = argv(&e, 1);
    let p = second.iter().position(|a| a == "-p").unwrap();
    assert_eq!(second[p + 1], "now add tests");
    assert_eq!(second[p + 2], "--resume");
    assert_eq!(second[p + 3], SESSION);
    // What was stored is the command, not the environment it ran with.
    assert!(!json.contains(&e.root.join("bin").display().to_string()));
    assert!(!json.contains("ROOK_FAKE_STREAM"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_restarted_can_still_be_stopped() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    waiting_or_ended(&e.m, &live.id).await;
    stored_continuation(&e.bus, &live.id).await;
    let (restarted, _bus) = manager(&e.root, &e.bin);

    restarted.stop(&live.id).await.unwrap();
    assert_eq!(
        e.bus.store().continuation(&live.id).unwrap().unwrap().0,
        "stopped"
    );
    assert!(restarted.reply(&live.id, "too late").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_conversation_is_not_brought_back_after_a_restart() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    waiting_or_ended(&e.m, &live.id).await;
    stored_continuation(&e.bus, &live.id).await;
    e.m.stop(&live.id).await.unwrap();
    let (restarted, _bus) = manager(&e.root, &e.bin);

    let Err(err) = restarted.reply(&live.id, "still there?").await else {
        panic!("a finished conversation must not come back");
    };
    assert!(matches!(err, SessionError::Unknown(_)), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_conversation_can_be_attached_to_as_it_waits() {
    let e = env();
    recording_claude(&e);
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    waiting_or_ended(&e.m, &live.id).await;
    stored_continuation(&e.bus, &live.id).await;
    let (restarted, _bus) = manager(&e.root, &e.bin);

    let back = restarted.resolve(&live.id).await.unwrap();
    assert_eq!(back.state(), SessionState::WaitingInput);
    assert!(restarted.attach(&live.id).is_ok());
    // Asking for it again gives the same session, not a second copy.
    let again = restarted.resolve(&live.id).await.unwrap();
    assert!(Arc::ptr_eq(&back, &again));
}

// Switching the model and sharing context: a model choice survives a daemon restart (it is in the
// stored continuation), shared text goes out with the next message in a block, and the timeline
// keeps only what the person typed.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_switch_and_shared_context_go_with_the_next_message() {
    let e = env();
    fake_claude(
        &e.bin,
        &format!(
            r#"n=$(ls "{root}"/argv.* 2>/dev/null | wc -l | tr -d ' ')
printf '%s\n' "$@" > "{root}/argv.$n"
cat "{stream}""#,
            root = e.root.display(),
            stream = fixture("basic-tool-call"),
        ),
    );
    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    assert_eq!(
        waiting_or_ended(&e.m, &live.id).await,
        SessionState::WaitingInput
    );
    e.m.set_model(&live.id, Some("claude-opus-5-5".into()))
        .await
        .unwrap();

    // The daemon restarts before the next message: the model choice came back from the store.
    let (restarted, bus) = manager(&e.root, &e.bin);
    let selection = "error[E0308]: mismatched types";
    let pending = restarted
        .share(&live.id, "terminal · cargo test", selection)
        .await
        .unwrap();
    assert_eq!(pending, 1);
    assert_eq!(
        restarted.shared(&live.id).await.unwrap(),
        vec![(
            "terminal · cargo test".to_string(),
            selection.chars().count()
        )]
    );

    let text = "why does this fail?";
    restarted.reply(&live.id, text).await.unwrap();
    assert_eq!(
        waiting_or_ended(&restarted, &live.id).await,
        SessionState::WaitingInput
    );

    let raw = std::fs::read_to_string(e.root.join("argv.1")).unwrap();
    assert!(
        raw.contains("--model\nclaude-opus-5-5\n"),
        "the chosen model runs: {raw}"
    );
    assert!(
        raw.contains(
            "<shared source=\"terminal · cargo test\">\nerror[E0308]: mismatched types\n</shared>"
        ),
        "the shared text goes with the message: {raw}"
    );
    assert!(raw.contains("Their message:\nwhy does this fail?"), "{raw}");
    assert!(
        restarted.shared(&live.id).await.unwrap().is_empty(),
        "sent once"
    );

    let typed: Vec<String> = bus
        .store()
        .tail(Some(&live.id), 100)
        .unwrap()
        .into_iter()
        .filter_map(|s| match s.event.kind {
            EventKind::Message {
                role: rook_protocol::Role::User,
                text,
            } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        typed,
        vec![text.to_string()],
        "the timeline keeps what was typed"
    );
}

// Only conversations take a model choice or shared context, and a shared selection is checked.
#[tokio::test(flavor = "multi_thread")]
async fn sharing_and_model_choice_are_refused_where_they_cannot_apply() {
    let e = env();
    fake_claude(&e.bin, &format!("cat \"{}\"", fixture("basic-tool-call")));
    // A single run, not a conversation: it has no next message to share into.
    let single = e.m.start(conv_req(&e, &[])).await.unwrap();
    assert!(matches!(
        e.m.share(&single.id, "t", "x").await,
        Err(SessionError::NoConversation(_))
    ));
    assert!(matches!(
        e.m.set_model(&single.id, Some("claude-opus-5-5".into()))
            .await,
        Err(SessionError::NoConversation(_))
    ));

    let live = e.m.start_conversation(conv_req(&e, &[])).await.unwrap();
    waiting_or_ended(&e.m, &live.id).await;
    assert!(matches!(
        e.m.share(&live.id, "t", "token AKIA").await,
        Err(SessionError::Shared(_))
    ));
    assert_eq!(e.m.clear_shared(&live.id).await.unwrap(), 0);
}

// The model flag is replaced, never stacked, and the prompt stays where each agent reads it.
#[test]
fn switching_the_model_replaces_the_flag_for_each_agent() {
    use rookd::sessions::Adapter;
    let claude = Adapter::Claude.argv("hi", Some("claude-sonnet-5-5"), None);
    let v = Adapter::Claude
        .with_model(&claude, Some("claude-opus-5-5"))
        .unwrap();
    assert_eq!(v.iter().filter(|a| *a == "--model").count(), 1);
    assert!(v.windows(2).any(|w| w == ["--model", "claude-opus-5-5"]));
    let cleared = Adapter::Claude.with_model(&v, None).unwrap();
    assert!(!cleared.iter().any(|a| a == "--model"));

    let codex = Adapter::Codex.argv("hi", Some("gpt-6-luna"), None);
    let w = Adapter::Codex
        .with_model(&codex, Some("gpt-6.2-sol"))
        .unwrap();
    assert_eq!(w.last().unwrap(), "hi", "the prompt stays last");
    assert!(w.windows(2).any(|x| x == ["--model", "gpt-6.2-sol"]));
    let flag = w.iter().position(|a| a == "--model").unwrap();
    assert!(flag < w.iter().rposition(|a| a == "--").unwrap());
    assert_eq!(w.iter().filter(|a| *a == "--model").count(), 1);

    assert!(Adapter::Grok.with_model(&[], Some("grok-4")).is_none());
}
