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
