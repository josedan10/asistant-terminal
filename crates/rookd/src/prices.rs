//! Versioned price table (R13): estimates a turn's cost when the agent doesn't report one.
//!
//! Prices are USD per million tokens. The built-in table covers models with published API
//! prices; anything else stays unpriced (an unknown cost is never guessed). `$ROOK_HOME/prices.json`
//! replaces the built-in table when present. Subscription plans don't bill per token, so these
//! estimates are "API-equivalent" cost.

use std::collections::BTreeMap;
use std::path::Path;

use rook_protocol::UsageEvent;
use serde::{Deserialize, Serialize};

/// Bump whenever the built-in prices change; it is stored with every estimate.
pub const BUILTIN_VERSION: &str = "builtin-2026-11-03";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LongContext {
    /// Prompts with more input tokens than this use the long-context rates.
    pub above_input_tokens: u64,
    pub input: f64,
    pub output: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_read: Option<f64>,
    #[serde(default)]
    pub cache_write: Option<f64>,
    #[serde(default)]
    pub long_context: Option<LongContext>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PriceTable {
    pub version: String,
    /// Model id (or id prefix) → price.
    pub models: BTreeMap<String, Price>,
}

#[derive(thiserror::Error, Debug)]
pub enum PriceError {
    #[error("reading {0}: {1}")]
    Io(String, std::io::Error),
    #[error("parsing {0}: {1}")]
    Json(String, serde_json::Error),
    #[error("{0}: invalid price for {1} (must be finite and >= 0)")]
    Invalid(String, String),
}

fn anthropic(input: f64, output: f64, cache_read: f64) -> Price {
    Price {
        input,
        output,
        cache_read: Some(cache_read),
        cache_write: Some(input * 1.25), // 5-minute cache writes
        long_context: None,
    }
}

impl PriceTable {
    /// Anthropic first-party API prices (Claude API reference, cached 2026-11-03).
    pub fn builtin() -> Self {
        let mut haiku = anthropic(0.10, 0.50, 0.01);
        haiku.long_context = Some(LongContext {
            above_input_tokens: 100_000,
            input: 0.50,
            output: 2.50,
        });
        let models = BTreeMap::from([
            ("claude-fable-5-2".to_string(), anthropic(8.0, 40.0, 0.20)),
            ("claude-opus-5-5".to_string(), anthropic(4.0, 20.0, 0.20)),
            ("claude-sonnet-5-5".to_string(), anthropic(2.0, 10.0, 0.10)),
            ("claude-haiku-5-5".to_string(), haiku),
        ]);
        Self {
            version: BUILTIN_VERSION.into(),
            models,
        }
    }

    /// Load `path` if it exists, else the built-in table.
    pub fn load(path: &Path) -> Result<Self, PriceError> {
        let shown = path.display().to_string();
        let table: Self = match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| PriceError::Json(shown.clone(), e))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::builtin()),
            Err(e) => return Err(PriceError::Io(shown, e)),
        };
        for (model, p) in &table.models {
            let rates = [Some(p.input), Some(p.output), p.cache_read, p.cache_write]
                .into_iter()
                .flatten()
                .chain(p.long_context.iter().flat_map(|l| [l.input, l.output]));
            if rates.into_iter().any(|r| !r.is_finite() || r < 0.0) {
                return Err(PriceError::Invalid(shown, model.clone()));
            }
        }
        Ok(table)
    }

    /// Exact model id first, else the longest table key that prefixes it at a `-`, `[` or `@`
    /// boundary (`claude-opus-5-5[1m]`, `claude-opus-5-5@2026…`).
    pub fn price(&self, model: &str) -> Option<&Price> {
        if let Some(p) = self.models.get(model) {
            return Some(p);
        }
        self.models
            .iter()
            .filter(|(k, _)| {
                model.starts_with(k.as_str())
                    && matches!(model.as_bytes().get(k.len()), Some(b'-' | b'[' | b'@'))
            })
            .max_by_key(|(k, _)| k.len())
            .map(|(_, p)| p)
    }

    /// Estimated USD for one usage report, or `None` when the model is unknown.
    pub fn estimate(&self, u: &UsageEvent) -> Option<f64> {
        let p = self.price(u.model.as_deref()?)?;
        let (input, output) = match &p.long_context {
            Some(l) if u.input_tokens > l.above_input_tokens => (l.input, l.output),
            _ => (p.input, p.output),
        };
        let per = |tokens: u64, rate: f64| tokens as f64 * rate / 1_000_000.0;
        Some(
            per(u.input_tokens, input)
                + per(u.output_tokens, output)
                + per(
                    u.cache_read_tokens.unwrap_or(0),
                    p.cache_read.unwrap_or(input),
                )
                + per(
                    u.cache_write_tokens.unwrap_or(0),
                    p.cache_write.unwrap_or(input),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(model: &str, input: u64, output: u64) -> UsageEvent {
        UsageEvent {
            model: Some(model.into()),
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_usd: None,
            cost_source: None,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn estimates_input_output_and_cache() {
        let t = PriceTable::builtin();
        let mut u = usage("claude-opus-5-5", 1_000_000, 100_000);
        assert!(close(t.estimate(&u).unwrap(), 4.0 + 2.0));
        u.cache_read_tokens = Some(2_000_000);
        u.cache_write_tokens = Some(1_000_000);
        assert!(close(t.estimate(&u).unwrap(), 6.0 + 0.4 + 5.0));
    }

    #[test]
    fn long_context_rates_apply_above_the_threshold() {
        let t = PriceTable::builtin();
        let short = t.estimate(&usage("claude-haiku-5-5", 100_000, 0)).unwrap();
        let long = t.estimate(&usage("claude-haiku-5-5", 200_000, 0)).unwrap();
        assert!(close(short, 0.01));
        assert!(close(long, 0.10));
    }

    #[test]
    fn suffixed_ids_match_but_unknown_models_stay_unpriced() {
        let t = PriceTable::builtin();
        assert!(t.estimate(&usage("claude-sonnet-5-5[1m]", 1, 1)).is_some());
        assert!(
            t.estimate(&usage("claude-sonnet-5-5x", 1, 1)).is_none(),
            "no boundary"
        );
        assert!(t.estimate(&usage("gpt-5.5", 1, 1)).is_none());
        let mut no_model = usage("x", 1, 1);
        no_model.model = None;
        assert!(t.estimate(&no_model).is_none());
    }

    #[test]
    fn load_overrides_validates_and_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prices.json");
        assert_eq!(PriceTable::load(&path).unwrap(), PriceTable::builtin());
        std::fs::write(
            &path,
            r#"{"version":"mine-1","models":{"local-x":{"input":1,"output":2}}}"#,
        )
        .unwrap();
        let t = PriceTable::load(&path).unwrap();
        assert_eq!(t.version, "mine-1");
        assert!(close(
            t.estimate(&usage("local-x", 1_000_000, 0)).unwrap(),
            1.0
        ));
        std::fs::write(
            &path,
            r#"{"version":"bad","models":{"m":{"input":-1,"output":2}}}"#,
        )
        .unwrap();
        assert!(matches!(
            PriceTable::load(&path),
            Err(PriceError::Invalid(..))
        ));
    }
}
