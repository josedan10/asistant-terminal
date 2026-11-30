//! `rookd` memory budget (R17): idle RSS, and the extra RSS per idle PTY session.
//!
//! Pure logic only: the `rookd-bench` binary launches the daemon and samples it.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::gate::{GateMode, GateResult};

const MB: f64 = 1024.0 * 1024.0;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonBudget {
    pub idle_mb: f64,
    pub per_session_mb: f64,
    /// true = enforce (fail CI), false = report only.
    pub gate: bool,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    rookd: DaemonBudget,
}

impl DaemonBudget {
    pub fn load(path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        Ok(toml::from_str::<File>(&text)
            .with_context(|| format!("parsing {path}"))?
            .rookd)
    }

    fn mode(&self) -> GateMode {
        if self.gate {
            GateMode::Enforce
        } else {
            GateMode::ReportOnly
        }
    }
}

/// Median of RSS samples (bytes); 0 for no samples.
pub fn median(samples: &[u64]) -> u64 {
    let mut s = samples.to_vec();
    s.sort_unstable();
    s.get(s.len() / 2).copied().unwrap_or(0)
}

#[derive(Debug, Serialize, PartialEq)]
pub struct DaemonReport {
    pub os: String,
    pub idle_mb: f64,
    pub sessions: u32,
    pub with_sessions_mb: f64,
    pub per_session_mb: f64,
    pub budget_idle_mb: f64,
    pub budget_per_session_mb: f64,
    pub gate: String,
}

/// Compare idle and per-session RSS against the budget.
pub fn evaluate(
    idle: u64,
    with_sessions: u64,
    sessions: u32,
    budget: &DaemonBudget,
) -> (DaemonReport, GateResult) {
    let idle_mb = idle as f64 / MB;
    let with_mb = with_sessions as f64 / MB;
    let per_session_mb = if sessions == 0 {
        0.0
    } else {
        (with_mb - idle_mb).max(0.0) / f64::from(sessions)
    };
    let mut problems = Vec::new();
    if idle_mb > budget.idle_mb {
        problems.push(format!(
            "rookd idle {idle_mb:.1} MB exceeds {} MB",
            budget.idle_mb
        ));
    }
    if per_session_mb > budget.per_session_mb {
        problems.push(format!(
            "rookd +{per_session_mb:.2} MB per session exceeds {} MB",
            budget.per_session_mb
        ));
    }
    let result = match (problems.is_empty(), budget.mode()) {
        (true, _) => GateResult::Pass,
        (false, GateMode::Enforce) => GateResult::Fail(problems.join("; ")),
        (false, GateMode::ReportOnly) => GateResult::Warn(problems.join("; ")),
    };
    let report = DaemonReport {
        os: std::env::consts::OS.into(),
        idle_mb,
        sessions,
        with_sessions_mb: with_mb,
        per_session_mb,
        budget_idle_mb: budget.idle_mb,
        budget_per_session_mb: budget.per_session_mb,
        gate: result.label().into(),
    };
    (report, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(gate: bool) -> DaemonBudget {
        DaemonBudget {
            idle_mb: 15.0,
            per_session_mb: 2.0,
            gate,
            reason: "test".into(),
        }
    }

    const M: u64 = 1024 * 1024;

    #[test]
    fn median_picks_the_middle() {
        assert_eq!(median(&[5, 1, 3]), 3);
        assert_eq!(median(&[]), 0);
    }

    #[test]
    fn passes_within_budget() {
        let (r, g) = evaluate(9 * M, 11 * M, 5, &budget(true));
        assert_eq!(g, GateResult::Pass);
        assert!((r.per_session_mb - 0.4).abs() < 1e-9);
        assert_eq!(r.gate, "pass");
    }

    #[test]
    fn fails_on_idle_or_per_session_overrun() {
        let (_, g) = evaluate(16 * M, 16 * M, 1, &budget(true));
        assert!(matches!(g, GateResult::Fail(m) if m.contains("idle 16.0 MB")));
        let (_, g) = evaluate(5 * M, 20 * M, 5, &budget(true));
        assert!(matches!(g, GateResult::Fail(m) if m.contains("+3.00 MB per session")));
        let (_, g) = evaluate(16 * M, 16 * M, 1, &budget(false));
        assert!(matches!(g, GateResult::Warn(_)));
    }

    #[test]
    fn a_shrinking_daemon_is_not_negative() {
        let (r, _) = evaluate(10 * M, 9 * M, 2, &budget(true));
        assert_eq!(r.per_session_mb, 0.0);
    }

    #[test]
    fn the_repo_budget_file_parses() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../bench/rookd.toml");
        let b = DaemonBudget::load(path).unwrap();
        assert_eq!((b.idle_mb, b.per_session_mb, b.gate), (15.0, 2.0, true));
        assert!(!b.reason.is_empty());
    }
}
