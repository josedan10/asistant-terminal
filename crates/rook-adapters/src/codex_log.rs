//! Codex session log (`$CODEX_HOME/sessions/YYYY/MM/DD/rollout-*-<thread>.jsonl`): the facts the
//! `exec --json` stream lacks.
//! - `turn_context.payload.model`: the model name.
//! - `event_msg/token_count.info.total_token_usage`: cumulative tokens, also for a turn that a
//!   SIGINT cut short (the stream then has no `turn.completed`).
//! - `event_msg/token_count.rate_limits`: plan windows (`primary` 300 min, `secondary`
//!   10080 min), `resets_at` in Unix seconds. Later lines may carry `null` readings; the last
//!   non-null one wins.

use rook_protocol::{EventKind, PlanUsageSnapshot, PlanWindow, Provider, UsageSource};
use serde_json::Value;

use crate::Out;
use crate::codex::{CodexParser, Tokens};

/// What the log said, newest values winning.
#[derive(Default, Debug)]
pub struct LogFacts {
    pub(crate) model: Option<String>,
    pub(crate) total: Option<Tokens>,
    rate_limits: Option<Value>,
}

impl LogFacts {
    /// Read one log line; anything else in the log (prompts, outputs) is ignored unparsed
    /// beyond the type check.
    pub fn feed(&mut self, line: &str) {
        // Cheap filter first: most lines are large response items Rook never needs.
        if !(line.contains("\"token_count\"") || line.contains("\"turn_context\"")) {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let Some(payload) = v.get("payload") else {
            return;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("turn_context") => {
                if let Some(m) = payload.get("model").and_then(Value::as_str) {
                    self.model = Some(m.to_string());
                }
            }
            Some("event_msg")
                if payload.get("type").and_then(Value::as_str) == Some("token_count") =>
            {
                if let Some(t) = payload
                    .get("info")
                    .and_then(|i| i.get("total_token_usage"))
                    .filter(|t| t.is_object())
                {
                    self.total = Some(Tokens::from_json(t));
                }
                if let Some(r) = payload.get("rate_limits").filter(|r| {
                    r.get("primary").is_some_and(Value::is_object)
                        || r.get("secondary").is_some_and(Value::is_object)
                }) {
                    self.rate_limits = Some(r.clone());
                }
            }
            _ => {}
        }
    }
}

impl CodexParser {
    /// Plan snapshots from the newest rate-limit reading in the log.
    pub(crate) fn log_plans(&self) -> Vec<Out> {
        let Some(r) = &self.log.rate_limits else {
            return Vec::new();
        };
        let now = (self.ctx.now_ms)();
        let plan = r.get("plan_type").and_then(Value::as_str).map(String::from);
        ["primary", "secondary"]
            .iter()
            .filter_map(|key| r.get(*key).filter(|w| w.is_object()))
            .filter_map(|w| {
                let window = match w.get("window_minutes").and_then(Value::as_u64)? {
                    300 => PlanWindow::FiveHour,
                    1440 => PlanWindow::Daily,
                    10080 => PlanWindow::Weekly,
                    _ => return None,
                };
                let pct = w
                    .get("used_percent")
                    .and_then(Value::as_f64)?
                    .clamp(0.0, 100.0);
                // A window that already reset has no meaningful reset time any more.
                let resets = w
                    .get("resets_at")
                    .and_then(Value::as_u64)
                    .map(|s| s * 1000)
                    .filter(|r| *r >= now);
                Some(self.root(EventKind::Plan(PlanUsageSnapshot {
                    provider: Provider::Openai,
                    account: "default".into(),
                    plan: plan.clone(),
                    window,
                    used_pct: Some(pct as f32),
                    used: None,
                    limit: None,
                    unit: None,
                    resets_at: resets,
                    source: UsageSource::ParsedLog,
                    observed_at: now,
                })))
            })
            .collect()
    }
}
