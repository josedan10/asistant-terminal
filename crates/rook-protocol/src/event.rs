use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::usage::{PlanUsageSnapshot, UsageEvent};

/// Which agent produced an event.
#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Claude,
    Codex,
    Cursor,
    Gemini,
    Antigravity,
    Junie,
    Grok,
    Local,
    Generic,
}

/// Lifecycle state of an agent or subagent session.
#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Queued,
    Running,
    WaitingInput,
    NeedsApproval,
    Paused,
    Done,
    Failed,
    Stopped,
}

#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Assistant,
    User,
}

#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    High,
}

/// Who settled an approval request.
#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decider {
    /// A person, from the approvals inbox.
    User,
    /// A policy rule, without asking.
    Policy,
    /// Nobody answered in time: denied.
    Timeout,
    /// The session ended first: denied.
    SessionEnded,
    /// A viewer of the same user, through the sync relay.
    Remote,
}

/// A normalized event emitted by any agent adapter.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentEvent {
    pub session_id: String,
    /// Set for subagents: the parent session id (builds the agent tree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_id: Option<String>,
    pub agent: AgentKind,
    /// Unix epoch milliseconds.
    #[ts(type = "number")]
    pub ts: u64,
    pub kind: EventKind,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum EventKind {
    Started {
        cwd: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task: Option<String>,
    },
    State {
        state: SessionState,
    },
    Message {
        role: Role,
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        summary: String,
    },
    ToolResult {
        id: String,
        ok: bool,
    },
    ApprovalRequest {
        id: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        risk: Option<Risk>,
    },
    /// The answer to an [`EventKind::ApprovalRequest`] with the same id.
    ApprovalResolved {
        id: String,
        allowed: bool,
        by: Decider,
    },
    /// The agent's own permission system refused a tool call (no approval was asked).
    PermissionDenied {
        id: String,
        tool: String,
        message: String,
    },
    SubagentSpawned {
        child_id: String,
        task: String,
    },
    Progress {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        step: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pct: Option<f32>,
    },
    Usage(UsageEvent),
    /// A reading of a subscription plan window, as reported by the agent.
    Plan(PlanUsageSnapshot),
    Error {
        message: String,
    },
    Finished {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        summary: Option<String>,
    },
}
