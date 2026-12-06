//! Mission Control board: one card per session, as `rookd` serves it to viewers
//! (`board.subscribe`). Produced by the daemon from stored events, usage rollups and resource
//! samples; viewers only render it.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::event::{AgentKind, SessionState};

/// Token totals for a session across all its models.
#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CardTokens {
    #[ts(type = "number")]
    pub input: u64,
    #[ts(type = "number")]
    pub output: u64,
    #[ts(type = "number")]
    pub cache_read: u64,
    #[ts(type = "number")]
    pub cache_write: u64,
    #[ts(type = "number")]
    pub reasoning: u64,
}

/// What a viewer shows for one agent or subagent session.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionCard {
    pub id: String,
    /// The parent session, for subagents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_id: Option<String>,
    /// The top-level session this one belongs to (its own id for roots).
    pub root_id: String,
    pub agent: AgentKind,
    pub state: SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task: Option<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    /// What the agent is doing now: its latest tool call or progress step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<String>,
    /// Unix epoch milliseconds.
    #[ts(type = "number")]
    pub created_at: u64,
    /// Unix epoch milliseconds of the latest event.
    #[ts(type = "number")]
    pub updated_at: u64,
    pub tokens: CardTokens,
    /// Cost the agent reported, in USD. Never mixed with the estimate.
    pub cost_usd: f64,
    /// Cost estimated from the price table, in USD.
    pub cost_estimated_usd: f64,
    /// Usage turns no cost is known for.
    #[ts(type = "number")]
    pub unpriced_turns: u64,
    /// Permission requests waiting for an answer.
    pub pending_approvals: u32,
    /// Memory of the session's process tree (running sessions only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub rss_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cpu_pct: Option<f32>,
    /// Whether the agent runs with an isolated profile (running sessions only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub isolated: Option<bool>,
    /// Assisted mode: the person works in a shell of their own beside the agent, and the agent
    /// only reads, explains and suggests. Set while the session is live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assisted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error: Option<String>,
    /// Subagent session ids, in the order they started.
    pub children: Vec<String>,
}

/// The whole board, up to the event `seq` it includes.
#[derive(Serialize, Deserialize, TS, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BoardSnapshot {
    pub cards: Vec<SessionCard>,
    #[ts(type = "number")]
    pub seq: i64,
}

/// Cards that changed since the last message, and cards that left the board.
#[derive(Serialize, Deserialize, TS, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BoardDelta {
    pub cards: Vec<SessionCard>,
    pub removed: Vec<String>,
}

impl SessionCard {
    /// A fresh card with no activity yet.
    pub fn new(
        id: impl Into<String>,
        parent_id: Option<String>,
        agent: AgentKind,
        ts: u64,
    ) -> Self {
        let id = id.into();
        Self {
            root_id: id.clone(),
            id,
            parent_id,
            agent,
            state: SessionState::Queued,
            task: None,
            cwd: String::new(),
            model: None,
            step: None,
            created_at: ts,
            updated_at: ts,
            tokens: CardTokens::default(),
            cost_usd: 0.0,
            cost_estimated_usd: 0.0,
            unpriced_turns: 0,
            pending_approvals: 0,
            rss_bytes: None,
            cpu_pct: None,
            isolated: None,
            assisted: None,
            last_error: None,
            children: Vec::new(),
        }
    }
}
