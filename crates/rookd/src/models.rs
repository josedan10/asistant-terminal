//! The models a session can be started with (the launcher's dropdown).
//!
//! There is no command that lists what an agent CLI will accept, so the list is assembled from
//! what Rook knows: the Claude models in its price table, the Codex models OpenAI's Codex
//! documentation names, the models sessions on this computer actually used, and anything the user
//! adds in `$ROOK_HOME/models.json`. Grok picks its own model. The dropdown also lets the user
//! type any other id.

/// Codex model ids from OpenAI's Codex models guide (<https://developers.openai.com/codex/models>,
/// which redirects to learn.chatgpt.com/docs/models), read 2026-12-02: each appears there in a
/// `codex -m <id>` line. Flagship first. Which of them a person can use depends on their plan and
/// client; the guide names no default, so "Default" in the dropdown leaves the choice to Codex.
/// (`gpt-6-sol` is left out: the guide only mentions it as a replacement for an older model.)
pub const CODEX_BUILTIN: [&str; 6] = [
    "gpt-6.2-astra",
    "gpt-6.2-sol",
    "gpt-6-astra",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6-luna",
];

/// Antigravity's models, as `agy models` listed them on 2026-12-06 (its Gemini 4 family, the
/// Orchestrator, and Claude). Gemini models are reached only through Antigravity: Gemini CLI does
/// not serve personal Google accounts. `agy models` is the source of truth; a newer list can be
/// added in `models.json`.
pub const ANTIGRAVITY_BUILTIN: [&str; 20] = [
    "gemini-4-neon-high",
    "gemini-4-neon-xhigh",
    "gemini-4-neon-medium",
    "gemini-4-neon-low",
    "gemini-4-carbon-medium",
    "gemini-4-carbon-high",
    "gemini-4-carbon-low",
    "gemini-4-hydrogen-high",
    "gemini-4-hydrogen-xhigh",
    "gemini-4-hydrogen-medium",
    "gemini-4-hydrogen-low",
    "gemini-pro-orchestrator-neon",
    "gemini-pro-orchestrator",
    "gemini-pro-orchestrator-argon",
    "claude-opus-5-5-high",
    "claude-opus-5-5-medium",
    "claude-opus-5-5-low",
    "claude-sonnet-5-5-high",
    "claude-sonnet-5-5-medium",
    "claude-sonnet-5-5-low",
];

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::prices::PriceTable;

/// Where an entry came from, so the UI can say so.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Builtin,
    Recent,
    Custom,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
    pub source: Source,
}

/// `{ "claude": [...], "codex": [...], "grok": [] }`, in the order they should be shown.
#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Models {
    pub claude: Vec<ModelOption>,
    pub codex: Vec<ModelOption>,
    /// Grok chooses its own model, so there is nothing to pick.
    pub grok: Vec<ModelOption>,
    /// Antigravity's models: Gemini 4 and the Orchestrator, and Claude through Antigravity.
    pub antigravity: Vec<ModelOption>,
}

/// The user's additions: `{"claude": ["id", …], "codex": ["id", …]}`.
#[derive(Deserialize, Default, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Custom {
    #[serde(default)]
    pub claude: Vec<String>,
    #[serde(default)]
    pub codex: Vec<String>,
    #[serde(default)]
    pub antigravity: Vec<String>,
}

/// A model id that may become a command-line argument: letters, digits and `._-[]`, not
/// starting with `-`. (The same rule `sessions.start` applies.)
pub fn valid_id(m: &str) -> bool {
    !m.is_empty()
        && !m.starts_with('-')
        && m.len() <= 100
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '[' | ']'))
}

/// Antigravity's effort suffixes and how they read.
const EFFORT_NAMES: [(&str, &str); 4] = [
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "XHigh"),
];

/// `gemini-4-neon-high` -> `Gemini 4 Neon (High)`, `gemini-pro-orchestrator` -> `Orchestrator
/// (Carbon)`, `claude-opus-5-5-low` -> `Claude Opus 5.5 (Low)`. `None` for any other id.
fn antigravity_label(id: &str) -> Option<String> {
    let capitalize = |s: &str| -> String {
        let mut chars = s.chars();
        chars
            .next()
            .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
            .unwrap_or_default()
    };
    let (rest, effort) = match id.rsplit_once('-') {
        Some((head, tail)) => match EFFORT_NAMES.iter().find(|(e, _)| *e == tail) {
            Some((_, shown)) => (head, Some(*shown)),
            None => (id, None),
        },
        None => (id, None),
    };
    let base = if let Some(name) = rest.strip_prefix("gemini-4-") {
        format!("Gemini 4 {}", capitalize(name))
    } else if let Some(name) = rest.strip_prefix("gemini-pro-orchestrator") {
        let name = name.trim_start_matches('-');
        format!(
            "Orchestrator ({})",
            capitalize(if name.is_empty() { "carbon" } else { name })
        )
    } else if rest.starts_with("claude-") {
        plain_label(rest)
    } else {
        return None;
    };
    Some(match effort {
        Some(e) => format!("{base} ({e})"),
        None => base,
    })
}

/// `claude-opus-5-5` -> `Opus 5.5`, `gpt-6.2-astra` -> `GPT-6.2 Astra`; anything unrecognized is
/// shown as its id.
pub fn label(id: &str) -> String {
    antigravity_label(id).unwrap_or_else(|| plain_label(id))
}

/// The labels of the other ids (Claude and Codex).
fn plain_label(id: &str) -> String {
    if let Some(rest) = id.strip_prefix("gpt-")
        && let Some((version, name)) = rest.split_once('-')
        && !version.is_empty()
        && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_lowercase())
    {
        let mut chars = name.chars();
        let first: String = chars
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .collect();
        return format!("GPT-{version} {first}{}", chars.as_str());
    }
    let Some(rest) = id.strip_prefix("claude-") else {
        return id.into();
    };
    let mut parts = rest.split('-');
    let (Some(family), Some(major), Some(minor), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return id.into();
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(major) || !digits(minor) {
        return id.into();
    }
    let mut chars = family.chars();
    let name: String = chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default();
    format!("{name} {major}.{minor}")
}

/// Load the user's additions. A missing file is fine; a broken one is ignored (and reported to
/// the caller) rather than hiding the built-in list.
pub fn load_custom(path: &Path) -> (Custom, Option<String>) {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<Custom>(&bytes) {
            Ok(c) => (c, None),
            Err(e) => (Custom::default(), Some(format!("{}: {e}", path.display()))),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Custom::default(), None),
        Err(e) => (Custom::default(), Some(format!("{}: {e}", path.display()))),
    }
}

fn option(id: &str, source: Source) -> ModelOption {
    ModelOption {
        id: id.into(),
        label: label(id),
        source,
    }
}

/// First occurrence wins, so the order of the sources is the order of preference.
fn dedupe(options: Vec<ModelOption>) -> Vec<ModelOption> {
    let mut seen = HashSet::new();
    options
        .into_iter()
        .filter(|o| valid_id(&o.id) && seen.insert(o.id.clone()))
        .collect()
}

/// Build the lists. `recent` is `(agent, model)` pairs from past sessions, newest first.
pub fn assemble(prices: &PriceTable, recent: &[(String, String)], custom: &Custom) -> Models {
    // Claude models in the price table, most capable (most expensive) first.
    let mut priced: Vec<(&String, f64)> = prices
        .models
        .iter()
        .filter(|(id, _)| id.starts_with("claude-"))
        .map(|(id, p)| (id, p.output))
        .collect();
    priced.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let recent_for = |agent: &str| -> Vec<ModelOption> {
        recent
            .iter()
            .filter(|(a, _)| a == agent)
            .map(|(_, m)| option(m, Source::Recent))
            .collect()
    };
    let custom_for = |ids: &[String]| -> Vec<ModelOption> {
        ids.iter().map(|m| option(m, Source::Custom)).collect()
    };

    let claude = custom_for(&custom.claude)
        .into_iter()
        .chain(priced.iter().map(|(id, _)| option(id, Source::Builtin)))
        .chain(recent_for("claude"))
        .collect();
    let codex = custom_for(&custom.codex)
        .into_iter()
        .chain(CODEX_BUILTIN.iter().map(|id| option(id, Source::Builtin)))
        .chain(recent_for("codex"))
        .collect();
    let antigravity = custom_for(&custom.antigravity)
        .into_iter()
        .chain(
            ANTIGRAVITY_BUILTIN
                .iter()
                .map(|id| option(id, Source::Builtin)),
        )
        .chain(recent_for("antigravity"))
        .collect();
    Models {
        claude: dedupe(claude),
        codex: dedupe(codex),
        grok: Vec::new(),
        antigravity: dedupe(antigravity),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[ModelOption]) -> Vec<&str> {
        v.iter().map(|o| o.id.as_str()).collect()
    }

    #[test]
    fn labels_read_like_names_and_unknown_ids_stay_as_they_are() {
        assert_eq!(label("gpt-6.2-astra"), "GPT-6.2 Astra");
        assert_eq!(label("gpt-6-luna"), "GPT-6 Luna");
        assert_eq!(
            label("gpt-5.5"),
            "gpt-5.5",
            "no family name: left as the id"
        );
        assert_eq!(label("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(label("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(label("claude-haiku-5-5"), "Haiku 5.5");
        for same in [
            "gpt-5.5",
            "claude-opus",
            "claude-opus-5-5[1m]",
            "claude-x-a-b",
            "",
        ] {
            assert_eq!(label(same), same);
        }
    }

    #[test]
    fn claude_lists_the_priced_models_most_capable_first() {
        let m = assemble(&PriceTable::builtin(), &[], &Custom::default());
        assert_eq!(
            ids(&m.claude),
            [
                "claude-fable-5-2",
                "claude-opus-5-5",
                "claude-sonnet-5-5",
                "claude-haiku-5-5"
            ]
        );
        assert!(m.claude.iter().all(|o| o.source == Source::Builtin));
        assert_eq!(m.claude[0].label, "Fable 5.2");
    }

    #[test]
    fn codex_lists_the_documented_models_flagship_first_and_grok_none_at_all() {
        let m = assemble(&PriceTable::builtin(), &[], &Custom::default());
        assert_eq!(ids(&m.codex), CODEX_BUILTIN);
        assert_eq!(m.codex[0].label, "GPT-6.2 Astra");
        assert!(m.codex.iter().all(|o| o.source == Source::Builtin));
        assert!(m.grok.is_empty());
    }

    #[test]
    fn antigravity_lists_gemini_the_orchestrator_and_claude_with_readable_names() {
        let m = assemble(&PriceTable::builtin(), &[], &Custom::default());
        assert_eq!(ids(&m.antigravity), ANTIGRAVITY_BUILTIN);
        assert_eq!(m.antigravity[0].label, "Gemini 4 Neon (High)");
        assert_eq!(m.antigravity[11].label, "Orchestrator (Neon)");
        assert_eq!(m.antigravity[12].label, "Orchestrator (Carbon)");
        assert_eq!(m.antigravity[16].label, "Opus 5.5 (Low)");
        assert!(m.antigravity.iter().all(|o| o.source == Source::Builtin));
    }

    #[test]
    fn antigravity_takes_custom_ids_too() {
        let custom = Custom {
            antigravity: vec!["gemini-5-preview".into()],
            ..Custom::default()
        };
        let m = assemble(&PriceTable::builtin(), &[], &custom);
        assert_eq!(m.antigravity[0].id, "gemini-5-preview");
        assert_eq!(m.antigravity[0].source, Source::Custom);
    }

    #[test]
    fn every_documented_codex_id_is_a_valid_argument() {
        assert!(CODEX_BUILTIN.iter().all(|id| valid_id(id)));
    }

    #[test]
    fn recent_and_custom_models_are_added_once_with_custom_first() {
        let recent = vec![
            ("codex".to_string(), "gpt-5.5".to_string()),
            ("claude".to_string(), "claude-opus-5-5".to_string()),
            ("claude".to_string(), "claude-future-9-9".to_string()),
            ("grok".to_string(), "ignored".to_string()),
            ("codex".to_string(), "gpt-5.5".to_string()),
        ];
        let custom = Custom {
            claude: vec!["claude-mine".into(), "claude-opus-5-5".into()],
            codex: vec!["my-codex".into()],
            antigravity: Vec::new(),
        };
        let m = assemble(&PriceTable::builtin(), &recent, &custom);
        assert_eq!(
            ids(&m.claude),
            [
                "claude-mine",
                "claude-opus-5-5",
                "claude-fable-5-2",
                "claude-sonnet-5-5",
                "claude-haiku-5-5",
                "claude-future-9-9"
            ]
        );
        assert_eq!(
            m.claude[1].source,
            Source::Custom,
            "custom wins over builtin"
        );
        assert_eq!(
            ids(&m.codex),
            [
                "my-codex",
                "gpt-6.2-astra",
                "gpt-6.2-sol",
                "gpt-6-astra",
                "gpt-6.1-sol",
                "gpt-6.1-terra",
                "gpt-6-luna",
                "gpt-5.5"
            ]
        );
        assert!(m.grok.is_empty());
    }

    #[test]
    fn ids_that_could_become_flags_or_junk_are_dropped() {
        let custom = Custom {
            claude: vec![
                "--dangerous".into(),
                "has space".into(),
                "ok-id".into(),
                String::new(),
            ],
            codex: vec!["a;b".into(), "x".repeat(101)],
            antigravity: Vec::new(),
        };
        let recent = vec![("codex".to_string(), "-rf".to_string())];
        let m = assemble(&PriceTable::builtin(), &recent, &custom);
        assert!(ids(&m.claude).contains(&"ok-id"));
        for list in [&m.claude, &m.codex] {
            assert!(list.iter().all(|o| valid_id(&o.id)), "{list:?}");
        }
        assert_eq!(
            ids(&m.codex),
            CODEX_BUILTIN,
            "only the documented ones survive"
        );
    }

    #[test]
    fn the_custom_file_is_optional_and_a_broken_one_is_reported_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        assert_eq!(load_custom(&path), (Custom::default(), None));
        std::fs::write(&path, r#"{"claude":["a-b"],"codex":["c.d"]}"#).unwrap();
        let (c, err) = load_custom(&path);
        assert_eq!(
            (c.claude, c.codex, err),
            (vec!["a-b".into()], vec!["c.d".into()], None)
        );
        for bad in ["not json", r#"{"claude":"a-b"}"#, r#"{"grok":["x"]}"#] {
            std::fs::write(&path, bad).unwrap();
            let (c, err) = load_custom(&path);
            assert_eq!(c, Custom::default(), "{bad}");
            assert!(err.is_some(), "{bad}");
        }
    }
}
