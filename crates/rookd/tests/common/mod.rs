#![allow(dead_code)] // each test binary uses a different subset

use rook_protocol::{AgentEvent, AgentKind, EventKind, Role, SessionState};

pub fn message(session: &str, ts: u64, text: &str) -> AgentEvent {
    AgentEvent {
        session_id: session.into(),
        parent_id: None,
        agent: AgentKind::Claude,
        ts,
        kind: EventKind::Message {
            role: Role::Assistant,
            text: text.into(),
        },
    }
}

pub fn started(session: &str, ts: u64) -> AgentEvent {
    AgentEvent {
        session_id: session.into(),
        parent_id: None,
        agent: AgentKind::Codex,
        ts,
        kind: EventKind::Started {
            cwd: "/work".into(),
            model: Some("m1".into()),
            task: Some("t".into()),
        },
    }
}

pub fn state(session: &str, ts: u64, state: SessionState) -> AgentEvent {
    AgentEvent {
        session_id: session.into(),
        parent_id: None,
        agent: AgentKind::Codex,
        ts,
        kind: EventKind::State { state },
    }
}

/// Base64 decode (test-only counterpart of `rookd::b64::encode`).
pub fn b64_decode(s: &str) -> Vec<u8> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = A.iter().position(|a| *a == c).expect("base64 char") as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// A session manager over a temp store that allows `sh` (and nothing else by rule).
pub mod mgr {
    use std::sync::Arc;
    use std::time::Duration;

    use rookd::awake::{Inhibitor, KeepAwake};
    use rookd::bus::Bus;
    use rookd::policy::{Decision, Policy, Rule};
    use rookd::proctree::Grace;
    use rookd::sessions::Manager;
    use rookd::store::Store;

    pub struct Noop;
    impl Inhibitor for Noop {
        fn acquire(&mut self) {}
        fn release(&mut self) {}
    }

    pub fn policy() -> Policy {
        Policy {
            rules: vec![Rule {
                command: "sh".into(),
                decision: Decision::Allow,
            }],
            ..Default::default()
        }
    }

    pub fn grace() -> Grace {
        Grace {
            interrupt: Duration::from_millis(500),
            terminate: Duration::from_millis(500),
            kill: Duration::from_secs(2),
        }
    }

    pub fn manager(dir: &std::path::Path, awake: Arc<KeepAwake>) -> (Manager, Bus) {
        let store = Store::open(dir.join("rook.db")).unwrap();
        let bus = Bus::new(store, 64);
        let parent = vec![
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("HOME".to_string(), dir.display().to_string()),
            ("ROOK_TEST_SECRET".to_string(), "hunter2".to_string()),
        ];
        let profiles = rookd::profiles::Profiles::new(dir.join("profiles"));
        let m =
            Manager::new(bus.clone(), policy(), awake, grace(), profiles).with_parent_env(parent);
        (m, bus)
    }

    pub fn noop_awake() -> Arc<KeepAwake> {
        Arc::new(KeepAwake::new(Box::new(Noop)))
    }
}

/// Is `pid` still a live (non-zombie) process?
pub fn pid_alive(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    !stat.is_empty() && !stat.starts_with('Z')
}
