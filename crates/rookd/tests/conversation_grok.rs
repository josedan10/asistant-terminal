//! Grok conversations: one agent process stays up between turns and takes each reply as another
//! ACP prompt. A fake `grok` speaks just enough ACP: it answers every prompt and records them.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rook_protocol::{EventKind, Role, SessionState};
use rookd::awake::KeepAwake;
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule};
use rookd::profiles::Profiles;
use rookd::sessions::{Adapter, Manager, SessionError, StartRequest};
use rookd::store::Scope;

/// Each prompt is recorded (`$HOME/prompts`), answered with a message and the turn's usage, and
/// ended with `end_turn`. The process id is recorded once, so a second process would show.
const FAKE_GROK: &str = r#"#!/bin/sh
id_of() { printf '%s' "$1" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p'; }
say() { printf '%s\n' "$1"; }
echo $$ >> "$HOME/pids"
while IFS= read -r line; do
  id=$(id_of "$line")
  case "$line" in
    *'"method":"initialize"'*)
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"authMethods\":[]}}" ;;
    *'"method":"session/new"'*)
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"root\",\"models\":{\"currentModelId\":\"fake-1\"}}}" ;;
    *'"method":"session/prompt"'*)
      printf '%s\n' "$line" >> "$HOME/prompts"
      say '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"root","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}}}'
      say '{"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"root","update":{"sessionUpdate":"turn_completed","usage":{"inputTokens":100,"outputTokens":10,"cachedReadTokens":0,"costUsdTicks":20000000,"modelUsage":{"fake-1":{"inputTokens":100,"outputTokens":10,"cachedReadTokens":0,"costUsdTicks":20000000}}}}}}'
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
touch "$HOME/stdin_closed"
"#;

struct CountingInhibitor;
impl rookd::awake::Inhibitor for CountingInhibitor {
    fn acquire(&mut self) {}
    fn release(&mut self) {}
}

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    m: Manager,
    bus: Bus,
    awake: Arc<KeepAwake>,
}

fn env() -> Env {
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
        ..Default::default()
    };
    let parent = vec![
        (
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", bin.display()),
        ),
        ("HOME".to_string(), root.display().to_string()),
    ];
    let awake = Arc::new(KeepAwake::new(Box::new(CountingInhibitor)));
    let m = Manager::new(
        bus.clone(),
        policy,
        awake.clone(),
        common::mgr::grace(),
        Profiles::default(),
    )
    .with_parent_env(parent);
    Env {
        _dir: dir,
        root,
        m,
        bus,
        awake,
    }
}

fn req(e: &Env) -> StartRequest {
    StartRequest {
        agent: Adapter::Grok.agent(),
        argv: Adapter::Grok.argv("first", None, None),
        cwd: e.root.clone(),
        worktree: None,
        env: BTreeMap::new(),
        task: Some("first".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: Some(Adapter::Grok),
        prompt: Some("first".into()),
        assisted: false,
    }
}

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn state_is(e: &Env, id: &str, want: SessionState) {
    until(&format!("{want:?}"), || {
        (e.m.get(id).unwrap().state() == want).then_some(())
    })
    .await;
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

fn prompts(e: &Env) -> Vec<String> {
    std::fs::read_to_string(e.root.join("prompts"))
        .unwrap_or_default()
        .lines()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            v["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grok_conversation_waits_with_its_agent_still_running() {
    let e = env();
    let live = e.m.start_conversation(req(&e)).await.unwrap();
    state_is(&e, &live.id, SessionState::WaitingInput).await;
    assert!(
        common::pid_alive(live.pid),
        "the same agent stays up between turns"
    );
    assert_eq!(prompts(&e), ["first"]);
    assert!(
        !states(&e, &live.id).contains(&SessionState::Done),
        "waiting, not finished"
    );
    e.m.stop(&live.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_goes_to_the_same_process_as_another_prompt() {
    let e = env();
    let live = e.m.start_conversation(req(&e)).await.unwrap();
    state_is(&e, &live.id, SessionState::WaitingInput).await;

    e.m.reply(&live.id, "and now the second thing")
        .await
        .unwrap();
    until("the second prompt", || {
        (prompts(&e).len() == 2).then_some(())
    })
    .await;
    assert_eq!(prompts(&e), ["first", "and now the second thing"]);
    state_is(&e, &live.id, SessionState::WaitingInput).await;
    until("the waiting state to be stored", || {
        (states(&e, &live.id).len() == 4).then_some(())
    })
    .await;

    let pids = std::fs::read_to_string(e.root.join("pids")).unwrap();
    assert_eq!(
        pids.lines().count(),
        1,
        "one process for the whole conversation"
    );

    let store = e.bus.store();
    let events = store.tail(Some(&live.id), 500).unwrap();
    let kinds: Vec<&EventKind> = events.iter().map(|s| &s.event.kind).collect();
    assert_eq!(
        kinds
            .iter()
            .filter(|k| matches!(k, EventKind::Started { .. }))
            .count(),
        1
    );
    assert!(kinds.iter().any(|k| matches!(
        k,
        EventKind::Message { role: Role::User, text } if text == "and now the second thing"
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
    // Each turn reports its own usage when it ends, so the totals add up without double counting.
    let rollup = store.rollups(Scope::Session, Some(&live.id), 10).unwrap();
    assert_eq!(rollup.len(), 1, "{kinds:?}");
    assert_eq!(rollup[0].turns, 2);
    assert_eq!(rollup[0].input_tokens, 200);
    e.m.stop(&live.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_waiting_grok_conversation_stops_its_agent() {
    let e = env();
    let live = e.m.start_conversation(req(&e)).await.unwrap();
    state_is(&e, &live.id, SessionState::WaitingInput).await;
    e.m.stop(&live.id).await.unwrap();
    state_is(&e, &live.id, SessionState::Stopped).await;
    until("the agent to exit", || {
        (!common::pid_alive(live.pid)).then_some(())
    })
    .await;
    assert!(matches!(
        e.m.reply(&live.id, "still there?").await,
        Err(SessionError::NotWaiting(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_one_of_two_simultaneous_replies_is_sent() {
    let e = env();
    let live = e.m.start_conversation(req(&e)).await.unwrap();
    state_is(&e, &live.id, SessionState::WaitingInput).await;
    let (a, b) = tokio::join!(e.m.reply(&live.id, "one"), e.m.reply(&live.id, "two"));
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(), 1);
    until("the reply", || (prompts(&e).len() == 2).then_some(())).await;
    state_is(&e, &live.id, SessionState::WaitingInput).await;
    assert_eq!(
        prompts(&e).len(),
        2,
        "first, and exactly one of the replies"
    );
    e.m.stop(&live.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_conversation_does_not_keep_the_machine_awake() {
    let e = env();
    assert_eq!(e.awake.active(), 0);
    let live = e.m.start_conversation(req(&e)).await.unwrap();
    assert_eq!(e.awake.active(), 1, "a running turn holds it");
    state_is(&e, &live.id, SessionState::WaitingInput).await;
    until("the hold to be released", || {
        (e.awake.active() == 0).then_some(())
    })
    .await;

    e.m.reply(&live.id, "more").await.unwrap();
    assert_eq!(e.awake.active(), 1, "a turn holds it again");
    until("prompt", || (prompts(&e).len() == 2).then_some(())).await;
    state_is(&e, &live.id, SessionState::WaitingInput).await;
    until("the hold to be released again", || {
        (e.awake.active() == 0).then_some(())
    })
    .await;

    e.m.stop(&live.id).await.unwrap();
    state_is(&e, &live.id, SessionState::Stopped).await;
    assert_eq!(e.awake.active(), 0, "never released twice");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_grok_run_still_ends_after_its_one_prompt() {
    let e = env();
    let live = e.m.start(req(&e)).await.unwrap();
    state_is(&e, &live.id, SessionState::Done).await;
    assert!(matches!(
        e.m.reply(&live.id, "more").await,
        Err(SessionError::NoConversation(_))
    ));
    until("the agent to see the end of input", || {
        e.root.join("stdin_closed").exists().then_some(())
    })
    .await;
}
