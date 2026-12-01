//! Budget gate: turns a measured total into pass / warn / fail.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateMode {
    Enforce,
    ReportOnly,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GateResult {
    Pass,
    Warn(String),
    Fail(String),
}

impl GateResult {
    pub fn label(&self) -> &'static str {
        match self {
            GateResult::Pass => "pass",
            GateResult::Warn(_) => "warn",
            GateResult::Fail(_) => "fail",
        }
    }
}

pub fn gate(total_bytes: f64, budget_mb: f64, mode: GateMode) -> GateResult {
    gate_named("idle", total_bytes, budget_mb, mode)
}

/// Like [`gate`], naming the scenario in the message (`idle`, `loaded`).
pub fn gate_named(scenario: &str, total_bytes: f64, budget_mb: f64, mode: GateMode) -> GateResult {
    let total_mb = total_bytes / (1024.0 * 1024.0);
    if total_mb <= budget_mb {
        return GateResult::Pass;
    }
    let msg = format!("{scenario} memory {total_mb:.1} MB exceeds budget {budget_mb} MB");
    match mode {
        GateMode::Enforce => GateResult::Fail(msg),
        GateMode::ReportOnly => GateResult::Warn(msg),
    }
}
