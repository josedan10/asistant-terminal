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

/// Plan snapshots for the windows in one `rate_limits` object. `observed_at` is when the log
/// recorded it. A window whose reset time has already passed describes nothing current: with
/// `keep_expired` it stays (without a reset time, as before), otherwise it is skipped.
fn plan_snapshots(
    r: &Value,
    now: u64,
    observed_at: u64,
    keep_expired: bool,
) -> Vec<PlanUsageSnapshot> {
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
            let resets_at = w.get("resets_at").and_then(Value::as_u64).map(|s| s * 1000);
            if !keep_expired && resets_at.is_none_or(|r| r < now) {
                return None;
            }
            Some(PlanUsageSnapshot {
                provider: Provider::Openai,
                account: "default".into(),
                plan: plan.clone(),
                window,
                used_pct: Some(pct as f32),
                used: None,
                limit: None,
                unit: None,
                // A window that already reset has no meaningful reset time any more.
                resets_at: resets_at.filter(|r| *r >= now),
                source: UsageSource::ParsedLog,
                observed_at,
            })
        })
        .collect()
}

/// The newest plan readings in the text of a Codex session log, for windows still open at `now`.
/// Used to learn plan usage from Codex sessions Rook did not start; only the rate-limit readings
/// are read, nothing else from the log is kept.
pub fn plans_in_log(text: &str, now: u64, observed_at: u64) -> Vec<PlanUsageSnapshot> {
    let mut facts = LogFacts::default();
    for line in text.lines() {
        facts.feed(line);
    }
    facts
        .rate_limits
        .as_ref()
        .map(|r| plan_snapshots(r, now, observed_at, false))
        .unwrap_or_default()
}

impl CodexParser {
    /// Plan snapshots from the newest rate-limit reading in the log.
    pub(crate) fn log_plans(&self) -> Vec<Out> {
        let Some(r) = &self.log.rate_limits else {
            return Vec::new();
        };
        let now = (self.ctx.now_ms)();
        plan_snapshots(r, now, now, true)
            .into_iter()
            .map(|p| self.root(EventKind::Plan(p)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn line(
        primary_pct: f64,
        primary_reset: u64,
        secondary_pct: f64,
        secondary_reset: u64,
    ) -> String {
        format!(
            r#"{{"timestamp":"2026-12-02T10:00:00Z","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"plan_type":"plus","primary":{{"used_percent":{primary_pct},"window_minutes":300,"resets_at":{primary_reset}}},"secondary":{{"used_percent":{secondary_pct},"window_minutes":10080,"resets_at":{secondary_reset}}}}}}}}}"#
        )
    }

    #[test]
    fn the_newest_reading_wins_and_both_open_windows_are_reported() {
        let text = [
            r#"{"type":"response_item","payload":{"text":"a long private prompt"}}"#.to_string(),
            line(10.0, NOW / 1000 + 3600, 20.0, NOW / 1000 + 86_400),
            line(42.5, NOW / 1000 + 3600, 55.0, NOW / 1000 + 86_400),
        ]
        .join("\n");
        let plans = plans_in_log(&text, NOW, NOW - 5_000);
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].window, PlanWindow::FiveHour);
        assert_eq!(plans[0].used_pct, Some(42.5));
        assert_eq!(plans[1].window, PlanWindow::Weekly);
        assert_eq!(plans[1].used_pct, Some(55.0));
        assert!(plans.iter().all(|p| p.provider == Provider::Openai
            && p.source == UsageSource::ParsedLog
            && p.observed_at == NOW - 5_000
            && p.plan.as_deref() == Some("plus")));
        assert_eq!(plans[0].resets_at, Some(NOW + 3_600_000));
    }

    #[test]
    fn a_window_that_has_already_reset_is_not_reported_as_current() {
        let text = line(80.0, NOW / 1000 - 60, 30.0, NOW / 1000 + 86_400);
        let plans = plans_in_log(&text, NOW, NOW);
        assert_eq!(plans.len(), 1, "only the weekly window is still open");
        assert_eq!(plans[0].window, PlanWindow::Weekly);
    }

    #[test]
    fn nothing_useful_in_the_log_means_no_plans() {
        for text in [
            "",
            "not json at all",
            r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":null}}"#,
            r#"{"type":"event_msg","payload":{"type":"agent_message","text":"token_count"}}"#,
        ] {
            assert!(plans_in_log(text, NOW, NOW).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_later_null_reading_does_not_erase_an_earlier_one() {
        let text = [
            line(33.0, NOW / 1000 + 3600, 44.0, NOW / 1000 + 86_400),
            r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":null}}"#
                .to_string(),
        ]
        .join("\n");
        assert_eq!(plans_in_log(&text, NOW, NOW).len(), 2);
    }
}
