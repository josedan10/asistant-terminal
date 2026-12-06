//! Assisted mode: the person gets a shell of their own in the session's folder, the agent only
//! reads, explains and suggests. A fake `claude` records its arguments and replays a stream.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rook_protocol::SessionState;
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule, ToolRule};
use rookd::profiles::Profiles;
use rookd::sessions::{Adapter, Attach, Manager, SessionError, StartRequest};
use rookd::store::Store;
use serde_json::{Value, json};

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    bin: PathBuf,
    m: Arc<Manager>,
    bus: Bus,
}

/// A manager over the store in `root`. A second one on the same store is a daemon that restarted.
fn manager(root: &Path, bin: &Path) -> (Arc<Manager>, Bus) {
    let bus = Bus::new(Store::open(root.join("rook.db")).unwrap(), 256);
    let policy = Policy {
        rules: vec![Rule {
            command: "claude".into(),
            decision: Decision::Allow,
        }],
        // A rule that would let the agent run commands: assisted mode must win over it.
        tools: vec![ToolRule {
            tool: "Bash".into(),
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
        ("SHELL".to_string(), "/bin/sh".to_string()),
        ("SECRET_TOKEN".to_string(), "hunter2".to_string()),
    ];
    let m = Manager::new(
        bus.clone(),
        policy,
        common::mgr::noop_awake(),
        common::mgr::grace(),
        Profiles::with_context_server("/opt/rook/rookd"),
    )
    .with_parent_env(parent)
    .with_refresh_dir(root.join("refresh"))
    .with_socket(root.join("rookd.sock"));
    (Arc::new(m), bus)
}

/// `script` runs after the arguments are recorded in `argv.<n>`.
fn env(script: &str) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let body = format!(
        "#!/bin/sh\nn=$(ls \"{r}\"/argv.* 2>/dev/null | wc -l | tr -d ' ')\nprintf '%s\\n' \"$@\" > \"{r}/argv.$n\"\n{script}\n",
        r = root.display()
    );
    let p = bin.join("claude");
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (m, bus) = manager(&root, &bin);
    Env {
        _dir: dir,
        root,
        bin,
        m,
        bus,
    }
}

fn stream() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rook-adapters/fixtures/claude/basic-tool-call.jsonl")
        .canonicalize()
        .unwrap()
        .display()
        .to_string()
}

/// A conversation whose turns replay a stream and end.
fn turns() -> Env {
    env(&format!("cat \"{}\"", stream()))
}

fn req(e: &Env, assisted: bool) -> StartRequest {
    StartRequest {
        agent: Adapter::Claude.agent(),
        argv: Adapter::Claude.argv("explain the build", None, None),
        cwd: e.root.clone(),
        worktree: None,
        env: Default::default(),
        task: Some("explain the build".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: Some(Adapter::Claude),
        prompt: None,
        assisted,
    }
}

async fn waiting(m: &Manager, id: &str) {
    let end = Instant::now() + Duration::from_secs(10);
    while m.get(id).unwrap().state() != SessionState::WaitingInput {
        assert!(Instant::now() < end, "the turn never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn argv(e: &Env, n: usize) -> Vec<String> {
    let f = e.root.join(format!("argv.{n}"));
    let end = Instant::now() + Duration::from_secs(10);
    while !f.exists() {
        assert!(Instant::now() < end, "the agent never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::fs::read_to_string(f)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

/// Read the terminal until `needle` shows up.
async fn see(attach: &mut Attach, needle: &str) -> String {
    let mut seen = String::from_utf8_lossy(&attach.replay).into_owned();
    let end = Instant::now() + Duration::from_secs(10);
    while !seen.contains(needle) {
        assert!(Instant::now() < end, "never saw {needle:?} in {seen:?}");
        if let Ok(Ok(b)) =
            tokio::time::timeout(Duration::from_millis(100), attach.output.recv()).await
        {
            seen.push_str(&String::from_utf8_lossy(&b));
        }
    }
    seen
}

fn disallowed(args: &[String]) -> Option<&str> {
    let at = args.iter().position(|a| a == "--disallowedTools")?;
    args.get(at + 1).map(String::as_str)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assisted_session_has_the_persons_shell_and_the_agent_loses_its_write_tools() {
    let e = turns();
    let mut request = req(&e, true);
    request.env.insert("SHELL".into(), "/bin/false".into());
    request.env.insert("SESSION_ONLY".into(), "injected".into());
    let live = e.m.start_conversation(request).await.unwrap();
    assert!(live.is_assisted());
    waiting(&e.m, &live.id).await;

    let tools = disallowed(&argv(&e, 0).await).map(String::from).unwrap();
    for t in ["Bash", "Edit", "Write"] {
        assert!(tools.split(',').any(|x| x == t), "{tools}");
    }

    // The terminal is a shell in the session's folder, on its own scrollback.
    let mut term = e.m.attach(&live.id).unwrap();
    e.m.input(
        &live.id,
        b"pwd; printf 'shell=%s token=%s extra=%s n-%s\\n' \"$SHELL\" \"${SECRET_TOKEN-unset}\" \"${SESSION_ONLY-unset}\" \"$((6*7))\"\n",
    )
    .unwrap();
    let seen = see(&mut term, "n-42").await;
    assert!(seen.contains(e.root.to_str().unwrap()), "{seen}");
    assert!(
        seen.contains("shell=/bin/sh token=unset extra=unset n-42"),
        "{seen}"
    );
    let reattached = e.m.attach(&live.id).unwrap();
    assert!(String::from_utf8_lossy(&reattached.replay).contains("n-42"));

    // Nothing the person typed is in what the agent saw: it only gets what is shared.
    let timeline = e.bus.store().tail(Some(&live.id), 500).unwrap();
    assert!(!format!("{timeline:?}").contains("n-42"));
    e.m.share(&live.id, "terminal", "n-42").await.unwrap();
    assert_eq!(e.m.shared(&live.id).await.unwrap().len(), 1);
    e.m.stop(&live.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_shell_survives_turns_and_ends_with_the_session() {
    let e = turns();
    let live = e.m.start_conversation(req(&e, true)).await.unwrap();
    waiting(&e.m, &live.id).await;
    let mut first = e.m.attach(&live.id).unwrap();
    e.m.input(&live.id, b"export KEPT=yes\n").unwrap();

    // The next turn is a new process, with the same limits and the same shell.
    e.m.reply(&live.id, "and the tests?").await.unwrap();
    waiting(&e.m, &live.id).await;
    let second = argv(&e, 1).await;
    assert!(disallowed(&second).is_some(), "{second:?}");
    assert!(second.contains(&"--resume".to_string()));
    e.m.input(&live.id, b"echo kept-$KEPT\n").unwrap();
    see(&mut first, "kept-yes").await;

    e.m.stop(&live.id).await.unwrap();
    let mut gone = first.exited.clone();
    tokio::time::timeout(Duration::from_secs(10), gone.wait_for(Option::is_some))
        .await
        .expect("the shell ended with the session")
        .unwrap();
    assert!(matches!(
        e.m.input(&live.id, b"echo hi\n"),
        Err(SessionError::NotRunning(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_normal_session_is_as_it_was() {
    let e = turns();
    let live = e.m.start_conversation(req(&e, false)).await.unwrap();
    waiting(&e.m, &live.id).await;
    assert!(!live.is_assisted());
    assert!(disallowed(&argv(&e, 0).await).is_none());
    assert!(matches!(
        e.m.input(&live.id, b"ls\n"),
        Err(SessionError::NoInput(_))
    ));
    e.m.stop(&live.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_conversation_can_be_assisted() {
    let e = turns();
    let Err(err) = e.m.start(req(&e, true)).await else {
        panic!("a single run cannot be assisted");
    };
    assert!(matches!(err, SessionError::NotAssistable(..)), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn assisted_mode_turns_on_between_turns_and_off_again() {
    let e = turns();
    let live = e.m.start_conversation(req(&e, false)).await.unwrap();
    waiting(&e.m, &live.id).await;

    e.m.set_assisted(&live.id, true).await.unwrap();
    assert!(e.m.get(&live.id).unwrap().is_assisted());
    let mut term = e.m.attach(&live.id).unwrap();
    e.m.input(&live.id, b"echo on-$((1+1))\n").unwrap();
    see(&mut term, "on-2").await;
    // Kept for a restart: the recipe and the continuation both say so.
    let (_, recipe) = e.bus.store().recipe(&live.id).unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&recipe.unwrap()).unwrap()["assisted"],
        true
    );
    let (_, cont) = e.bus.store().continuation(&live.id).unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&cont.unwrap()).unwrap()["assisted"],
        true
    );

    e.m.reply(&live.id, "next").await.unwrap();
    waiting(&e.m, &live.id).await;
    assert!(disallowed(&argv(&e, 1).await).is_some());

    e.m.set_assisted(&live.id, false).await.unwrap();
    assert!(!e.m.get(&live.id).unwrap().is_assisted());
    tokio::time::timeout(
        Duration::from_secs(10),
        term.exited.wait_for(Option::is_some),
    )
    .await
    .expect("turning it off ends the shell")
    .unwrap();
    assert!(matches!(
        e.m.input(&live.id, b"ls\n"),
        Err(SessionError::NoInput(_))
    ));
    e.m.reply(&live.id, "last").await.unwrap();
    waiting(&e.m, &live.id).await;
    assert!(
        disallowed(&argv(&e, 2).await).is_none(),
        "back to working normally"
    );
    e.m.stop(&live.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shell_that_ended_comes_back_when_assisted_mode_is_asked_for_again() {
    let e = turns();
    let live = e.m.start_conversation(req(&e, true)).await.unwrap();
    waiting(&e.m, &live.id).await;
    let mut term = e.m.attach(&live.id).unwrap();
    e.m.input(&live.id, b"exit\n").unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        term.exited.wait_for(Option::is_some),
    )
    .await
    .unwrap()
    .unwrap();
    e.m.set_assisted(&live.id, true).await.unwrap();
    let mut fresh = e.m.attach(&live.id).unwrap();
    e.m.input(&live.id, b"echo again-$((2+2))\n").unwrap();
    see(&mut fresh, "again-4").await;
    e.m.stop(&live.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_that_is_not_waiting_or_not_one_cannot_be_switched_on() {
    // This agent keeps its turn open, so the session is running, not waiting.
    let e = env("sleep 30");
    let live = e.m.start_conversation(req(&e, false)).await.unwrap();
    let Err(err) = e.m.set_assisted(&live.id, true).await else {
        panic!("a running turn keeps the powers it started with");
    };
    assert!(matches!(err, SessionError::NotAssistable(..)), "{err}");
    assert!(!e.m.get(&live.id).unwrap().is_assisted());
    e.m.kill(&live.id).await.ok();

    let one = e.m.start(req(&e, false)).await.unwrap();
    assert!(matches!(
        e.m.set_assisted(&one.id, true).await,
        Err(SessionError::NotAssistable(..))
    ));
    e.m.kill(&one.id).await.ok();
    assert!(matches!(
        e.m.set_assisted("nope", true).await,
        Err(SessionError::Unknown(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_that_restarted_keeps_the_mode_and_gives_the_shell_back() {
    let e = turns();
    let live = e.m.start_conversation(req(&e, true)).await.unwrap();
    waiting(&e.m, &live.id).await;
    let (restarted, _bus) = manager(&e.root, &e.bin);
    restarted.resolve(&live.id).await.unwrap();
    assert!(restarted.get(&live.id).unwrap().is_assisted());
    let mut term = restarted.attach(&live.id).unwrap();
    restarted.input(&live.id, b"echo back-$((3+4))\n").unwrap();
    see(&mut term, "back-7").await;

    restarted
        .reply(&live.id, "after the restart")
        .await
        .unwrap();
    waiting(&restarted, &live.id).await;
    assert!(disallowed(&argv(&e, 1).await).is_some(), "still read-only");
    restarted.stop(&live.id).await.unwrap();
    e.m.stop(&live.id).await.ok();
}

/// The `--secret` the permission server was given, read from the agent's own arguments.
fn secret(args: &[String]) -> String {
    let at = args.iter().position(|a| a == "--mcp-config").unwrap();
    let cfg: Value = serde_json::from_str(&args[at + 1]).unwrap();
    let a = cfg["mcpServers"]["rook-permissions"]["args"]
        .as_array()
        .unwrap();
    let i = a.iter().position(|x| x == "--secret").unwrap();
    a[i + 1].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assisted_agent_is_refused_shell_and_write_tools_even_when_a_rule_allows_them() {
    let e = env("sleep 30");
    let live = e.m.start_conversation(req(&e, true)).await.unwrap();
    let s = secret(&argv(&e, 0).await);
    for tool in ["Bash", "Edit", "Write"] {
        let ok =
            e.m.permission_ask(&live.id, &s, tool, &json!({"command": "rm -rf build"}))
                .await
                .unwrap();
        assert!(!ok, "{tool} is refused in code");
    }
    assert!(e.m.approvals().list().is_empty(), "nobody is asked either");
    e.m.kill(&live.id).await.ok();

    // The same rule works as before for a session that is not assisted.
    let plain = e.m.start_conversation(req(&e, false)).await.unwrap();
    let s = secret(&argv(&e, 1).await);
    assert!(
        e.m.permission_ask(&plain.id, &s, "Bash", &json!({"command": "ls"}))
            .await
            .unwrap()
    );
    e.m.kill(&plain.id).await.ok();
}
