//! In-process session tests: real PTYs, real processes, temp store.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::mgr::{manager, noop_awake};
use common::pid_alive;
use rook_protocol::{AgentKind, EventKind, SessionState};
use rookd::awake::{Inhibitor, KeepAwake};
use rookd::proctree::StopLevel;
use rookd::sessions::{Attach, Manager, SessionError, StartRequest};
use tokio::sync::broadcast::error::TryRecvError;

fn sh(cwd: &Path, script: &str) -> StartRequest {
    StartRequest {
        agent: AgentKind::Generic,
        argv: vec!["sh".into(), "-c".into(), script.into()],
        cwd: cwd.to_path_buf(),
        worktree: None,
        env: BTreeMap::new(),
        task: Some("test".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: None,
        prompt: None,
        assisted: false,
    }
}

async fn wait_state(m: &Manager, id: &str, want: SessionState) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if m.get(id).unwrap().state() == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "session {id} never reached {want:?} (now {:?})",
        m.get(id).unwrap().state()
    );
}

/// Collect attached output until `needle` shows up.
async fn read_until(a: &mut Attach, mut seen: Vec<u8>, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = String::from_utf8_lossy(&seen).into_owned();
        if text.contains(needle) {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "never saw {needle:?}; got {text:?}"
        );
        match a.output.try_recv() {
            Ok(chunk) => seen.extend_from_slice(&chunk),
            Err(TryRecvError::Empty) => tokio::time::sleep(Duration::from_millis(10)).await,
            Err(e) => panic!("output closed before {needle:?}: {e:?}; got {text:?}"),
        }
    }
}

// R7: spawn in a PTY, attach replays the buffer, input reaches the process, final state recorded.
#[tokio::test(flavor = "multi_thread")]
async fn runs_in_a_pty_with_replay_input_and_a_final_state() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let live = m
        .start(sh(
            dir.path(),
            "printf 'ready\\n'; [ -t 0 ] && echo tty; read x; echo got-$x",
        ))
        .await
        .unwrap();
    let mut first = m.attach(&live.id).unwrap();
    let replay = first.replay.clone();
    read_until(&mut first, replay, "tty").await;

    // A second viewer attaching later gets the scrollback replayed.
    let late = m.attach(&live.id).unwrap();
    let replayed = String::from_utf8_lossy(&late.replay).into_owned();
    assert!(
        replayed.contains("ready") && replayed.contains("tty"),
        "{replayed:?}"
    );

    m.input(&live.id, b"abc\n").unwrap();
    read_until(&mut first, Vec::new(), "got-abc").await;
    wait_state(&m, &live.id, SessionState::Done).await;
    assert!(matches!(
        m.input(&live.id, b"x"),
        Err(SessionError::NotRunning(_))
    ));

    let events = bus.store().tail(Some(&live.id), 10).unwrap();
    let kinds: Vec<String> = events
        .iter()
        .map(|e| match &e.event.kind {
            EventKind::Started { .. } => "started".into(),
            EventKind::State { state } => format!("{state:?}"),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(kinds, vec!["started", "Running", "Done"]);
    bus.store().close().await;
}

// R7: detaching (dropping the attach) keeps the session running.
#[tokio::test(flavor = "multi_thread")]
async fn detach_keeps_the_session_running() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let live = m.start(sh(dir.path(), "read x; exit 3")).await.unwrap();
    drop(m.attach(&live.id).unwrap());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(live.state(), SessionState::Running);
    m.input(&live.id, b"\n").unwrap();
    wait_state(&m, &live.id, SessionState::Failed).await; // non-zero exit
    bus.store().close().await;
}

// R9: the child sees only allowlisted variables plus its session id.
#[tokio::test(flavor = "multi_thread")]
async fn the_child_environment_is_clean() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let mut req = sh(dir.path(), "env | sort; echo END");
    req.env.insert("EXTRA_VAR".into(), "yes".into());
    let live = m.start(req).await.unwrap();
    wait_state(&m, &live.id, SessionState::Done).await;
    let mut a = m.attach(&live.id).unwrap();
    let replay = a.replay.clone();
    let out = read_until(&mut a, replay, "END").await;
    assert!(!out.contains("hunter2"), "secret leaked: {out}");
    assert!(!out.contains("ROOK_TEST_SECRET"), "{out}");
    assert!(out.contains("PATH=/usr/bin:/bin"), "{out}");
    assert!(out.contains("TERM=xterm-256color"), "{out}");
    assert!(out.contains("EXTRA_VAR=yes"), "{out}");
    assert!(
        out.contains(&format!("ROOK_SESSION_ID={}", live.id)),
        "{out}"
    );
    bus.store().close().await;
}

// R8: stop escalates until the tree is gone; the session ends as Stopped.
#[tokio::test(flavor = "multi_thread")]
async fn stop_escalates_to_kill_for_a_stubborn_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let script = "trap '' INT TERM; sleep 300 & echo child=$!; while :; do sleep 1; done";
    let live = m.start(sh(dir.path(), script)).await.unwrap();
    let mut a = m.attach(&live.id).unwrap();
    let replay = a.replay.clone();
    let out = read_until(&mut a, replay, "\n").await;
    let child: u32 = out
        .split("child=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no child pid in {out:?}"));
    assert!(pid_alive(child));

    assert_eq!(m.stop(&live.id).await.unwrap(), StopLevel::Kill);
    assert_eq!(live.state(), SessionState::Stopped);
    assert!(!pid_alive(live.pid), "root survived");
    assert!(!pid_alive(child), "child survived");
    assert_eq!(m.stop(&live.id).await.unwrap(), StopLevel::AlreadyExited);
    bus.store().close().await;
}

// 4B R5: kill skips the grace steps and ends a tree that ignores INT and TERM.
#[tokio::test(flavor = "multi_thread")]
async fn kill_ends_a_stubborn_tree_without_the_grace_steps() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let script = "trap '' INT TERM; sleep 300 & echo child=$!; while :; do sleep 1; done";
    let live = m.start(sh(dir.path(), script)).await.unwrap();
    let mut a = m.attach(&live.id).unwrap();
    let replay = a.replay.clone();
    let out = read_until(&mut a, replay, "\n").await;
    let child: u32 = out
        .split("child=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no child pid in {out:?}"));

    assert_eq!(m.kill(&live.id).await.unwrap(), StopLevel::Kill);
    assert_eq!(live.state(), SessionState::Stopped);
    assert!(!pid_alive(live.pid) && !pid_alive(child));
    assert_eq!(m.kill(&live.id).await.unwrap(), StopLevel::AlreadyExited);
    assert!(matches!(
        m.kill("nope").await,
        Err(SessionError::Unknown(_))
    ));
    bus.store().close().await;
}

// 4B R6: an ended session restarts as a new session with the same command, cwd and task.
#[tokio::test(flavor = "multi_thread")]
async fn restart_runs_the_same_request_again_once_it_has_ended() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let first = m.start(sh(dir.path(), "echo again; read x")).await.unwrap();
    wait_state(&m, &first.id, SessionState::Running).await;
    assert!(matches!(
        m.restart(&first.id).await,
        Err(SessionError::StillRunning(_))
    ));
    m.stop(&first.id).await.unwrap();
    wait_state(&m, &first.id, SessionState::Stopped).await;

    let second = m.restart(&first.id).await.unwrap();
    assert_ne!(second.id, first.id);
    let mut a = m.attach(&second.id).unwrap();
    let replay = a.replay.clone();
    read_until(&mut a, replay, "again").await;
    let tail = bus.store().tail(Some(&second.id), 20).unwrap();
    assert!(tail.iter().any(|s| matches!(
        &s.event.kind,
        EventKind::Started { task: Some(t), .. } if t == "test"
    )));
    assert!(matches!(
        m.restart("nope").await,
        Err(SessionError::Unknown(_))
    ));
    m.stop(&second.id).await.unwrap();
    bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cooperative_process_stops_on_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let live = m.start(sh(dir.path(), "exec sleep 300")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(m.stop(&live.id).await.unwrap(), StopLevel::Interrupt);
    assert_eq!(live.state(), SessionState::Stopped);
    bus.store().close().await;
}

// R8: processes left behind when the root exits on its own are cleaned up (no orphans).
#[tokio::test(flavor = "multi_thread")]
async fn orphans_are_reaped_when_the_root_exits() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let live = m
        .start(sh(dir.path(), "sleep 300 & echo orphan=$!; sleep 0.2"))
        .await
        .unwrap();
    let mut a = m.attach(&live.id).unwrap();
    let replay = a.replay.clone();
    let out = read_until(&mut a, replay, "\n").await;
    let orphan: u32 = out
        .split("orphan=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {out:?}"));
    wait_state(&m, &live.id, SessionState::Done).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while pid_alive(orphan) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!pid_alive(orphan), "orphan {orphan} survived its session");
    bus.store().close().await;
}

// R11: the session snapshot carries sampled RSS/CPU for the process tree.
#[tokio::test(flavor = "multi_thread")]
async fn resources_are_sampled_per_session_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let live = m
        .start(sh(dir.path(), "sleep 300 & sleep 300"))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    m.sample();
    let info = m.live().into_iter().find(|l| l.id == live.id).unwrap();
    assert_eq!(info.state, SessionState::Running);
    assert_eq!(info.pid, live.pid);
    assert!(info.usage.processes >= 3, "{:?}", info.usage); // sh + 2 sleeps
    assert!(info.usage.rss_bytes > 0, "{:?}", info.usage);
    m.stop(&live.id).await.unwrap();
    bus.store().close().await;
}

// R10 at the session boundary: deny outside the worktree, ask for unknown commands.
#[tokio::test(flavor = "multi_thread")]
async fn policy_gates_session_start() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let mut outside = sh(other.path(), "true");
    outside.worktree = Some(dir.path().to_path_buf());
    assert!(matches!(
        m.start(outside).await,
        Err(SessionError::Denied(_))
    ));
    let mut unknown = sh(dir.path(), "true");
    unknown.argv[0] = "make".into();
    assert!(matches!(
        m.start(unknown).await,
        Err(SessionError::NeedsApproval(_))
    ));
    assert!(m.live().is_empty(), "nothing was spawned");
    bus.store().close().await;
}

fn login(cwd: &Path, argv: Vec<String>) -> StartRequest {
    StartRequest {
        agent: AgentKind::Generic,
        argv,
        cwd: cwd.to_path_buf(),
        worktree: None,
        env: BTreeMap::new(),
        task: Some("Terminal".into()),
        rows: 24,
        cols: 80,
        isolate: false,
        adapter: None,
        prompt: None,
        assisted: false,
    }
}

/// The Terminal button runs the daemon's login shell. The test policy allows bare `sh` only, so
/// `/bin/sh` has no rule and used to fail with "needs approval: no matching rule".
#[tokio::test(flavor = "multi_thread")]
async fn a_person_terminal_does_not_need_a_policy_rule() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let live = m
        .start_terminal(dir.path().to_path_buf(), 24, 80)
        .await
        .unwrap();
    let mut view = m.attach(&live.id).unwrap();
    let replay = view.replay.clone();
    m.input(&live.id, b"printf 'rook-ready\\n'\n").unwrap();
    read_until(&mut view, replay, "rook-ready").await;

    let other = login(
        dir.path(),
        vec!["/bin/sh".into(), "-c".into(), "true".into()],
    );
    assert!(matches!(
        m.start(other).await,
        Err(SessionError::NeedsApproval(_))
    ));
    let mut with_env = login(dir.path(), vec!["/bin/sh".into(), "-l".into()]);
    with_env.env.insert("FOO".into(), "bar".into());
    assert!(
        matches!(m.start(with_env).await, Err(SessionError::NeedsApproval(_))),
        "an environment from the request is not the person's terminal"
    );

    let other_dir = tempfile::tempdir().unwrap();
    let mut outside = login(other_dir.path(), vec!["/bin/sh".into(), "-l".into()]);
    outside.worktree = Some(dir.path().to_path_buf());
    assert!(matches!(
        m.start(outside).await,
        Err(SessionError::Denied(_))
    ));

    m.input(&live.id, b"exit\n").unwrap();
    wait_state(&m, &live.id, SessionState::Done).await;
    let again = m.restart(&live.id).await.unwrap();
    m.stop(&again.id).await.unwrap();
    bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deny_rule_for_the_shell_path_refuses_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let mut policy = common::mgr::policy();
    policy.rules.push(rookd::policy::Rule {
        command: "/bin/sh".into(),
        decision: rookd::policy::Decision::Deny,
    });
    let store = rookd::store::Store::open(dir.path().join("rook.db")).unwrap();
    let bus = rookd::bus::Bus::new(store, 64);
    let parent = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), dir.path().display().to_string()),
    ];
    let m = Manager::new(
        bus.clone(),
        policy,
        noop_awake(),
        common::mgr::grace(),
        rookd::profiles::Profiles::default(),
    )
    .with_parent_env(parent);
    let err = match m.start_terminal(dir.path().to_path_buf(), 24, 80).await {
        Err(e) => e,
        Ok(_) => panic!("a denied terminal started"),
    };
    assert!(matches!(err, SessionError::Denied(_)), "{err}");
    assert!(m.live().is_empty(), "a denied terminal never starts");
    bus.store().close().await;
}

// R12: keep-awake is held while a session runs and released when the last one ends.
#[tokio::test(flavor = "multi_thread")]
async fn keep_awake_follows_running_sessions() {
    use std::sync::atomic::{AtomicIsize, Ordering};
    struct Count(Arc<AtomicIsize>);
    impl Inhibitor for Count {
        fn acquire(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn release(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let held = Arc::new(AtomicIsize::new(0));
    let awake = Arc::new(KeepAwake::new(Box::new(Count(held.clone()))));
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), awake.clone());
    let a = m.start(sh(dir.path(), "read x")).await.unwrap();
    let b = m.start(sh(dir.path(), "read x")).await.unwrap();
    assert_eq!((held.load(Ordering::SeqCst), awake.active()), (1, 2));
    m.input(&a.id, b"\n").unwrap();
    wait_state(&m, &a.id, SessionState::Done).await;
    assert_eq!(held.load(Ordering::SeqCst), 1, "still one running");
    m.stop(&b.id).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while awake.active() > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!((held.load(Ordering::SeqCst), awake.active()), (0, 0));
    bus.store().close().await;
}

// Shutdown stops sessions concurrently: three stubborn sessions take about one escalation.
#[tokio::test(flavor = "multi_thread")]
async fn stop_all_stops_sessions_concurrently() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let m = Arc::new(m);
    let mut pids = Vec::new();
    for _ in 0..3 {
        let live = m
            .start(sh(
                dir.path(),
                "trap '' INT TERM; while :; do sleep 1; done",
            ))
            .await
            .unwrap();
        pids.push(live.pid);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t = Instant::now();
    m.stop_all().await;
    // One escalation is interrupt + terminate grace (0.5 s + 0.5 s) plus the kill; one after
    // another would take at least 3 s.
    assert!(
        t.elapsed() < Duration::from_millis(2500),
        "took {:?}",
        t.elapsed()
    );
    assert_eq!(m.running(), 0);
    assert!(m.live().iter().all(|l| l.state == SessionState::Stopped));
    assert!(pids.iter().all(|p| !pid_alive(*p)));
    bus.store().close().await;
}

/// Wait until the store (not just memory) has `session` in `state`: the restart reads the store.
async fn wait_stored(bus: &rookd::bus::Bus, session: &str, state: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if matches!(bus.store().recipe(session), Ok(Some((s, _))) if s == state) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("session {session} never reached {state} in the store");
}

// `sessions.restart` after the daemon restarted: an ended session runs again from the recipe the
// store kept (same command and task), as a new session. The environment is not kept.
#[tokio::test(flavor = "multi_thread")]
async fn an_ended_session_restarts_after_the_daemon_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    let mut req = sh(dir.path(), "echo again");
    req.env.insert("ROOK_TEST_NOTE".into(), "hunter2".into());
    let first = m.start(req).await.unwrap();
    wait_state(&m, &first.id, SessionState::Done).await;
    wait_stored(&bus, &first.id, "done").await;
    let (_, recipe) = bus.store().recipe(&first.id).unwrap().unwrap();
    let recipe = recipe.expect("the recipe is stored when the session starts");
    assert!(!recipe.contains("hunter2"), "the environment is not stored");
    bus.store().close().await;

    // The daemon restarts: the new one knows the session only from the store.
    let (restarted, bus) = manager(dir.path(), noop_awake());
    assert!(
        restarted.get(&first.id).is_err(),
        "not live after a restart"
    );
    let second = restarted.restart(&first.id).await.unwrap();
    assert_ne!(second.id, first.id);
    wait_state(&restarted, &second.id, SessionState::Done).await;
    let tail = bus.store().tail(Some(&second.id), 20).unwrap();
    assert!(tail.iter().any(|s| matches!(
        &s.event.kind,
        EventKind::Started { task: Some(t), .. } if t == "test"
    )));
    assert!(matches!(
        restarted.restart("nope").await,
        Err(SessionError::Unknown(_))
    ));
    bus.store().close().await;
}

// A session the store knows as ended, but that was started before its recipe was kept, cannot be
// run again: the error says so instead of "unknown session".
#[tokio::test(flavor = "multi_thread")]
async fn a_session_without_a_stored_recipe_cannot_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (m, bus) = manager(dir.path(), noop_awake());
    bus.publish(rook_protocol::AgentEvent {
        session_id: "s-old".into(),
        parent_id: None,
        agent: AgentKind::Generic,
        ts: 1,
        kind: EventKind::State {
            state: SessionState::Done,
        },
    })
    .await
    .unwrap();
    assert!(matches!(
        m.restart("s-old").await,
        Err(SessionError::NoRecipe(id)) if id == "s-old"
    ));
    bus.store().close().await;
}
