//! R14: agents started by rookd can't reach the user's global MCP servers or settings.
//!
//! Real agent CLIs need accounts, so these tests put fake `claude` and `codex` executables on
//! PATH. Each fake exits 0 only when started with the isolation flags that make the real CLI
//! ignore the user's global MCP configuration, and fails otherwise (the negative control
//! proves the check bites). The flags were verified against the installed CLIs: Claude Code's
//! `--strict-mcp-config` / `--setting-sources` and `codex exec --ignore-user-config`.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use rook_protocol::{AgentKind, SessionState};
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule};
use rookd::profiles::Profiles;
use rookd::sessions::{Manager, StartRequest};
use rookd::store::Store;

const FAKE_CLAUDE: &str = r#"#!/bin/sh
strict=0; cfg=""; src=""
while [ $# -gt 0 ]; do
  case "$1" in
    --strict-mcp-config) strict=1 ;;
    --mcp-config) shift; cfg="$1" ;;
    --setting-sources) shift; src="$1" ;;
  esac
  shift
done
# Without these flags the real CLI would load the servers in $HOME/.claude.json.
[ "$strict" = 1 ] || exit 11
grep -q '"mcpServers":{}' "$cfg" || exit 12
[ "$src" = "project,local" ] || exit 13
exit 0
"#;

const FAKE_CODEX: &str = r#"#!/bin/sh
# Without --ignore-user-config the real CLI would load the servers in $CODEX_HOME/config.toml.
for a in "$@"; do [ "$a" = "--ignore-user-config" ] && exit 0; done
exit 21
"#;

fn fake_bin(dir: &Path, name: &str, script: &str) {
    let p = dir.join(name);
    std::fs::write(&p, script).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Env {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    m: Manager,
    bus: Bus,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = root.join("bin");
    let home = root.join("home");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    // A user-global MCP server the agents must not see.
    std::fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers":{"user-memory":{"command":"memory-server"}}}"#,
    )
    .unwrap();
    std::fs::write(
        home.join(".codex/config.toml"),
        "[mcp_servers.user-memory]\ncommand = \"memory-server\"\n",
    )
    .unwrap();
    fake_bin(&bin, "claude", FAKE_CLAUDE);
    fake_bin(&bin, "codex", FAKE_CODEX);

    let store = Store::open(root.join("rook.db")).unwrap();
    let bus = Bus::new(store, 64);
    let policy = Policy {
        rules: ["claude", "codex"]
            .into_iter()
            .map(|c| Rule {
                command: c.into(),
                decision: Decision::Allow,
            })
            .collect(),
        ..Default::default()
    };
    let parent = vec![
        (
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", bin.display()),
        ),
        ("HOME".to_string(), home.display().to_string()),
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
        m,
        bus,
    }
}

fn req(cwd: &Path, argv: &[&str], isolate: bool) -> StartRequest {
    StartRequest {
        agent: AgentKind::Generic,
        argv: argv.iter().map(|s| (*s).to_string()).collect(),
        cwd: cwd.to_path_buf(),
        worktree: None,
        env: BTreeMap::new(),
        task: None,
        rows: 24,
        cols: 80,
        isolate,
        adapter: None,
        prompt: None,
    }
}

async fn final_state(m: &Manager, id: &str) -> SessionState {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = m.get(id).unwrap().state();
        if !rookd::state::is_terminal(s) {
            assert!(Instant::now() < deadline, "session never ended");
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        return s;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn isolated_agents_cannot_reach_user_global_mcp_servers() {
    let e = env();
    let cases: [&[&str]; 2] = [&["claude", "-p", "hi"], &["codex", "exec", "--json", "hi"]];
    for argv in cases {
        let live = e.m.start(req(&e.root, argv, true)).await.unwrap();
        assert!(live.isolated, "{argv:?}");
        assert_eq!(
            final_state(&e.m, &live.id).await,
            SessionState::Done,
            "{argv:?}"
        );
    }
    e.bus.store().close().await;
}

// Negative control: without isolation the same fakes fail, so the check above is meaningful.
#[tokio::test(flavor = "multi_thread")]
async fn without_isolation_the_fakes_detect_global_config() {
    let e = env();
    let cases: [&[&str]; 2] = [&["claude", "-p", "hi"], &["codex", "exec", "hi"]];
    for argv in cases {
        let live = e.m.start(req(&e.root, argv, false)).await.unwrap();
        assert!(!live.isolated);
        assert_eq!(
            final_state(&e.m, &live.id).await,
            SessionState::Failed,
            "{argv:?}"
        );
    }
    // Interactive codex has no isolation flag: it runs, reported as not isolated.
    let live = e.m.start(req(&e.root, &["codex"], true)).await.unwrap();
    assert!(!live.isolated);
    assert!(
        !e.m.live()
            .iter()
            .find(|l| l.id == live.id)
            .unwrap()
            .isolated
    );
    e.bus.store().close().await;
}
