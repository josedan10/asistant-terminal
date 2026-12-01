//! Benchmark report (written as JSON; shape documented in `bench/report.schema.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

const MB: f64 = 1024.0 * 1024.0;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProcessSummary {
    pub pid: u32,
    pub name: String,
    pub p50_bytes: u64,
    pub max_bytes: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub os: String,
    pub method: String,
    pub git_sha: String,
    pub budget_mb: f64,
    pub samples: usize,
    pub processes: Vec<ProcessSummary>,
    pub total_p50_mb: f64,
    pub total_max_mb: f64,
    pub gate: String,
    /// `idle` or `loaded`.
    #[serde(default = "idle")]
    pub scenario: String,
    /// Streaming sessions during a `loaded` run.
    #[serde(default)]
    pub sessions: u32,
    /// Frame-time percentiles reported by the app during a `loaded` run.
    /// App memory added per streaming session (loaded p50 − idle p50) / sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_session_mb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_p50_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_p95_ms: Option<f64>,
}

fn idle() -> String {
    "idle".into()
}

/// Lower median: deterministic and always an observed value.
fn p50(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values
        .get((values.len().saturating_sub(1)) / 2)
        .copied()
        .unwrap_or(0)
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// One map per sampling tick: pid -> (name, bytes).
pub fn summarize(ticks: &[BTreeMap<u32, (String, u64)>]) -> Report {
    let mut per_pid: BTreeMap<u32, (String, Vec<u64>)> = BTreeMap::new();
    let mut totals: Vec<u64> = Vec::with_capacity(ticks.len());
    for tick in ticks {
        totals.push(tick.values().map(|(_, b)| b).sum());
        for (pid, (name, bytes)) in tick {
            per_pid
                .entry(*pid)
                .or_insert_with(|| (name.clone(), Vec::new()))
                .1
                .push(*bytes);
        }
    }
    let processes = per_pid
        .into_iter()
        .map(|(pid, (name, mut v))| ProcessSummary {
            pid,
            name,
            max_bytes: v.iter().copied().max().unwrap_or(0),
            p50_bytes: p50(&mut v),
        })
        .collect();
    let max_total = totals.iter().copied().max().unwrap_or(0);
    Report {
        os: String::new(),
        method: String::new(),
        git_sha: String::new(),
        budget_mb: 0.0,
        samples: ticks.len(),
        processes,
        total_p50_mb: round1(p50(&mut totals) as f64 / MB),
        total_max_mb: round1(max_total as f64 / MB),
        gate: String::new(),
        scenario: idle(),
        sessions: 0,
        per_session_mb: None,
        frame_p50_ms: None,
        frame_p95_ms: None,
    }
}

impl Report {
    /// A fully populated report, used by schema tests.
    pub fn example() -> Self {
        Report {
            os: "linux".into(),
            method: "pss".into(),
            git_sha: "abc1234".into(),
            budget_mb: 120.0,
            samples: 40,
            processes: vec![ProcessSummary {
                pid: 1,
                name: "desktop".into(),
                p50_bytes: 1,
                max_bytes: 2,
            }],
            total_p50_mb: 80.5,
            total_max_mb: 82.0,
            gate: "pass".into(),
            scenario: "loaded".into(),
            sessions: 10,
            per_session_mb: Some(4.5),
            frame_p50_ms: Some(16.7),
            frame_p95_ms: Some(18.2),
        }
    }
}
