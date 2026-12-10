//! The cleanup pass: idle conversations are stopped, then old worktrees are removed.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rook_protocol::SessionState;
use rookd::bus::Bus;
use rookd::cleanup;
use rookd::policy::{Decision, Policy, Rule};
use rookd::profiles::Profiles;
use rookd::sessions::{Adapter, Manager, StartRequest};
use rookd::store::Store;

fn manager(root: &Path) -> Arc<Manager> {
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    std::fs::write(&claude, "#!/bin/sh\ncat \"$ROOK_FAKE_STREAM\"\n").unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bus = Bus::new(Store::open(root.join("rook.db")).unwrap(), 256);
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
    Arc::new(
        Manager::new(
            bus,
            policy,
            common::mgr::noop_awake(),
            common::mgr::grace(),
            Profiles::default(),
        )
        .with_parent_env(parent)
        .with_refresh_dir(root.join("refresh"))
        .with_codex_home(Some(root.join("codex"))),
    )
}

fn request(root: &Path) -> StartRequest {
    let stream = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rook-adapters/fixtures/claude/basic-tool-call.jsonl")
        .canonicalize()
        .unwrap();
    StartRequest {
        agent: Adapter::Claude.agent(),
        argv: Adapter::Claude.argv("find add", None, None),
        cwd: root.to_path_buf(),
        worktree: None,
        env: BTreeMap::from([("ROOK_FAKE_STREAM".to_string(), stream.display().to_string())]),
        task: Some("find add".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: Some(Adapter::Claude),
        prompt: None,
        assisted: false,
    }
}

async fn waiting(m: &Manager, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while m.get(id).unwrap().state() != SessionState::WaitingInput {
        assert!(Instant::now() < deadline, "the turn never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_conversation_is_stopped_only_once_it_is_old_enough() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let m = manager(&root);
    let live = m.start_conversation(request(&root)).await.unwrap();
    waiting(&m, &live.id).await;

    let young = cleanup::run(&m, cleanup::MAX_AGE).await;
    assert!(young.stopped.is_empty(), "{young:?}");
    assert_eq!(m.get(&live.id).unwrap().state(), SessionState::WaitingInput);

    let old = cleanup::run(&m, Duration::ZERO).await;
    assert_eq!(old.stopped, vec![live.id.clone()]);
    assert!(rookd::state::is_terminal(m.get(&live.id).unwrap().state()));
    // Nothing left to stop on the next pass.
    assert!(cleanup::run(&m, Duration::ZERO).await.stopped.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_timer_cleans_up_and_stops_with_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let m = manager(&root);
    let live = m.start_conversation(request(&root)).await.unwrap();
    waiting(&m, &live.id).await;

    let (tx, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(cleanup::watch(
        m.clone(),
        Duration::from_millis(50),
        Duration::ZERO,
        rx,
    ));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rookd::state::is_terminal(m.get(&live.id).unwrap().state()) {
        assert!(Instant::now() < deadline, "the timer never stopped it");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the timer stops on shutdown")
        .unwrap();
}
