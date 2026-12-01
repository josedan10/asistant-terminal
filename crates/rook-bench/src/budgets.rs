//! Per-OS memory budgets from `bench/budgets.toml`.

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

use crate::gate::GateMode;

#[derive(Debug, Deserialize)]
pub struct OsBudget {
    pub idle_mb: f64,
    /// Budget with the load scenario (10 streaming sessions + a visible terminal); optional.
    #[serde(default)]
    pub loaded_mb: Option<f64>,
    /// true = enforce (fail CI), false = report only.
    pub gate: bool,
    /// Why this number; required so baselines are always justified.
    pub reason: String,
}

impl OsBudget {
    pub fn mode(&self) -> GateMode {
        if self.gate {
            GateMode::Enforce
        } else {
            GateMode::ReportOnly
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub struct Budgets(BTreeMap<String, OsBudget>);

impl Budgets {
    pub fn load(path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        toml::from_str(&text).with_context(|| format!("parsing {path}"))
    }

    pub fn for_os(&self, os: &str) -> Result<&OsBudget> {
        self.0
            .get(os)
            .ok_or_else(|| anyhow!("no budget for OS \"{os}\" in budgets.toml"))
    }
}
