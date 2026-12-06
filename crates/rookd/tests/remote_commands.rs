//! What a remote viewer's commands do on the computer: the same approvals and stop rules as a
//! person at the keyboard, rate limits, and an audit row for every attempt, refused ones included.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use rook_protocol::{AgentKind, Decider, EventKind, RemoteCommand, Risk, SessionState};
use rookd::approvals::{Request, Waiting};
use rookd::bus::Bus;
use rookd::sessions::{Manager, StartRequest};
use rookd::sync::commands::Executor;

/// A root session that just accepts state changes.
struct Root;
impl Waiting for Root {
    fn set_waiting(&self, waiting: bool) -> Option<SessionState> {
        Some(if waiting {
            SessionState::NeedsApproval
        } else {
            SessionState::Running
        })
    }
}

struct Env {
    _dir: tempfile::TempDir,
    dir: std::path::PathBuf,
    sessions: Arc<Manager>,
    bus: Bus,
    exec: Executor,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    let (m, bus) = common::mgr::manager(&path, common::mgr::noop_awake());
    let sessions = Arc::new(m);
    let exec = Executor::new(sessions.clone(), bus.store().clone()).with_clock(|| 1_000_000);
    Env {
        _dir: dir,
        dir: path,
        sessions,
        bus,
        exec,
    }
}

/// Open an approval; the returned cell holds what the agent was told (0 = nothing yet).
async fn open_approval(e: &Env, can_allow: bool) -> (String, Arc<AtomicU8>) {
    let answered = Arc::new(AtomicU8::new(0));
    let seen = answered.clone();
    let a = e
        .sessions
        .approvals()
        .open(
            Request {
                session_id: "s1".into(),
                parent_id: None,
                root_id: "s1".into(),
                agent: AgentKind::Claude,
                tool: "Bash".into(),
                action: "touch x".into(),
                risk: Risk::Low,
                can_allow,
            },
            Box::new(move |allow| seen.store(if allow { 1 } else { 2 }, Ordering::SeqCst)),
            Arc::new(Root),
            Duration::from_secs(600),
        )
        .await;
    (a.id, answered)
}

async fn start_sleeper(e: &Env, script: &str) -> String {
    let req = StartRequest {
        agent: AgentKind::Generic,
        argv: vec!["sh".into(), "-c".into(), script.into()],
        cwd: e.dir.clone(),
        worktree: None,
        env: BTreeMap::new(),
        task: Some("t".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: None,
        prompt: None,
        assisted: false,
    };
    e.sessions.start(req).await.unwrap().id.clone()
}

async fn wait_state(e: &Env, id: &str, want: SessionState) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if e.sessions.get(id).unwrap().state() == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{id} never reached {want:?}");
}

fn approve(id: &str) -> RemoteCommand {
    RemoteCommand::Approve {
        approval_id: id.into(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn approve_and_deny_answer_the_agent_and_are_recorded_as_remote() {
    let e = env();
    let (a1, told1) = open_approval(&e, true).await;
    let (a2, told2) = open_approval(&e, true).await;
    let ok = e.exec.run("c1", "user-a", approve(&a1)).await;
    assert!(ok.ok, "{ok:?}");
    let no = e
        .exec
        .run(
            "c2",
            "user-a",
            RemoteCommand::Deny {
                approval_id: a2.clone(),
            },
        )
        .await;
    assert!(no.ok, "{no:?}");
    assert_eq!(
        told1.load(Ordering::SeqCst),
        1,
        "the agent was told: allow once"
    );
    assert_eq!(told2.load(Ordering::SeqCst), 2, "the agent was told: deny");
    assert!(e.sessions.approvals().list().is_empty());

    // The session timeline says a remote viewer decided.
    let tail = e.bus.store().tail(Some("s1"), 50).unwrap();
    let by: Vec<_> = tail
        .iter()
        .filter_map(|s| match &s.event.kind {
            EventKind::ApprovalResolved { id, allowed, by } => Some((id.clone(), *allowed, *by)),
            _ => None,
        })
        .collect();
    assert!(by.contains(&(a1, true, Decider::Remote)));
    assert!(by.contains(&(a2, false, Decider::Remote)));

    // Both were audited with who asked.
    let rows = e.bus.store().audit(None, 10).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.user_id == "user-a" && r.ok));
    assert_eq!(rows[1].kind, "approve");
    assert_eq!(rows[0].kind, "deny");
    e.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_with_no_one_time_allow_can_only_be_denied_remotely_too() {
    let e = env();
    let (id, told) = open_approval(&e, false).await;
    let out = e.exec.run("c1", "user-a", approve(&id)).await;
    assert!(!out.ok);
    assert!(out.reason.unwrap().contains("can only be denied"));
    assert_eq!(
        told.load(Ordering::SeqCst),
        0,
        "the agent was not told anything"
    );
    assert_eq!(
        e.sessions.approvals().list().len(),
        1,
        "it is still waiting"
    );
    let denied = e
        .exec
        .run("c2", "user-a", RemoteCommand::Deny { approval_id: id })
        .await;
    assert!(denied.ok);
    assert_eq!(told.load(Ordering::SeqCst), 2);
    let rows = e.bus.store().audit(None, 10).unwrap();
    assert!(!rows[1].ok, "the refused attempt is in the log too");
    e.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn answering_something_that_is_gone_is_refused_not_an_error() {
    let e = env();
    let out = e.exec.run("c1", "user-a", approve("s1.a99")).await;
    assert!(!out.ok);
    assert!(out.reason.unwrap().contains("no longer waiting"));
    let (id, _told) = open_approval(&e, true).await;
    assert!(e.exec.run("c2", "user-a", approve(&id)).await.ok);
    let twice = e.exec.run("c3", "user-a", approve(&id)).await;
    assert!(!twice.ok, "answering twice is refused");
    e.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_kill_and_stop_all_end_sessions() {
    let e = env();
    let calm = start_sleeper(&e, "sleep 30").await;
    let stubborn = start_sleeper(&e, "trap '' INT TERM; while :; do sleep 1; done").await;
    let third = start_sleeper(&e, "sleep 30").await;
    wait_state(&e, &stubborn, SessionState::Running).await;

    let stopped = e
        .exec
        .run(
            "c1",
            "user-a",
            RemoteCommand::Stop {
                session_id: calm.clone(),
            },
        )
        .await;
    assert!(stopped.ok, "{stopped:?}");
    wait_state(&e, &calm, SessionState::Stopped).await;

    let killed = e
        .exec
        .run(
            "c2",
            "user-a",
            RemoteCommand::Kill {
                session_id: stubborn.clone(),
            },
        )
        .await;
    assert!(killed.ok, "{killed:?}");
    wait_state(&e, &stubborn, SessionState::Stopped).await;

    let all = e.exec.run("c3", "user-a", RemoteCommand::StopAll).await;
    assert!(all.ok, "{all:?}");
    wait_state(&e, &third, SessionState::Stopped).await;

    let unknown = e
        .exec
        .run(
            "c4",
            "user-a",
            RemoteCommand::Stop {
                session_id: "nope".into(),
            },
        )
        .await;
    assert!(!unknown.ok);
    assert_eq!(unknown.reason.as_deref(), Some("unknown session"));
    assert_eq!(e.bus.store().audit(None, 10).unwrap().len(), 4);
    e.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_ids_are_refused_before_anything_runs_and_the_log_cannot_be_polluted() {
    let e = env();
    let sleeper = start_sleeper(&e, "sleep 30").await;
    for (cid, cmd) in [
        (
            "c1",
            RemoteCommand::Stop {
                session_id: format!("{sleeper}; rm -rf /"),
            },
        ),
        (
            "c2",
            RemoteCommand::Stop {
                session_id: String::new(),
            },
        ),
        ("bad id", RemoteCommand::StopAll),
        ("c4", approve("a b")),
    ] {
        let out = e.exec.run(cid, "user-a", cmd).await;
        assert!(!out.ok, "{cid}");
    }
    assert_eq!(
        e.sessions.get(&sleeper).unwrap().state(),
        SessionState::Running,
        "nothing was stopped by a refused command"
    );
    for row in e.bus.store().audit(None, 10).unwrap() {
        assert!(!row.ok);
        assert!(
            row.command_id.chars().all(|c| c.is_ascii_graphic()) && row.command_id.len() <= 128
        );
        assert!(
            row.target
                .as_deref()
                .unwrap_or("")
                .chars()
                .all(|c| c.is_ascii_graphic())
        );
    }
    // Even a hostile user string is stored bounded and printable.
    let hostile = format!("evil\n{}", "x".repeat(500));
    e.exec.run("c9", &hostile, RemoteCommand::StopAll).await;
    let rows = e.bus.store().audit(None, 1).unwrap();
    assert!(
        rows[0].user_id.len() <= 128 && !rows[0].user_id.contains('\n'),
        "{:?}",
        rows[0]
    );
    e.sessions.stop_all().await;
    e.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn more_than_ten_commands_a_minute_are_refused_but_the_kill_switch_still_works() {
    let e = env();
    let mut oks = 0;
    for i in 0..12 {
        let out = e
            .exec
            .run(
                &format!("c{i}"),
                "user-a",
                RemoteCommand::Stop {
                    session_id: "none".into(),
                },
            )
            .await;
        // Refused for an unknown session, or for the rate: tell them apart by the reason.
        if out.reason.as_deref() == Some("unknown session") {
            oks += 1;
        } else {
            assert!(out.reason.unwrap().contains("rate limited"));
        }
    }
    assert_eq!(oks, 10, "ten got through to be handled");
    let other = e
        .exec
        .run(
            "x1",
            "user-b",
            RemoteCommand::Stop {
                session_id: "none".into(),
            },
        )
        .await;
    assert_eq!(
        other.reason.as_deref(),
        Some("unknown session"),
        "another user is not limited"
    );
    let sleeper = start_sleeper(&e, "sleep 30").await;
    let kill_switch = e.exec.run("k1", "user-a", RemoteCommand::StopAll).await;
    assert!(kill_switch.ok, "the kill switch is never rate limited");
    wait_state(&e, &sleeper, SessionState::Stopped).await;
    let rows = e.bus.store().audit(None, 100).unwrap();
    assert_eq!(rows.len(), 14, "every attempt is logged, limited ones too");
    assert!(rows.iter().any(|r| {
        r.reason
            .as_deref()
            .is_some_and(|m| m.contains("rate limited"))
    }));
    e.bus.store().close().await;
}
