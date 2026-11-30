//! Policy engine skeleton (R10): allow / deny / ask for a command and its working directory.
//!
//! - A cwd outside the session's worktree is always denied.
//! - Otherwise the first rule whose `command` equals `argv[0]` decides.
//! - No matching rule means `ask`.
//!
//! Every decision is logged with the program name only (arguments may carry secrets).

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
    Ask,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Exact `argv[0]`: a bare name (resolved through the clean PATH) or an absolute path.
    pub command: String,
    pub decision: Decision,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub rules: Vec<Rule>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Verdict {
    pub decision: Decision,
    pub reason: String,
}

/// The agent CLIs Rook drives are allowed by default; anything else needs a rule.
pub const DEFAULT_ALLOW: &[&str] = &["claude", "codex", "agent", "grok", "gemini"];

impl Default for Policy {
    fn default() -> Self {
        Self {
            rules: DEFAULT_ALLOW
                .iter()
                .map(|c| Rule {
                    command: (*c).into(),
                    decision: Decision::Allow,
                })
                .collect(),
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum PolicyError {
    #[error("reading {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("parsing {path}: {source}")]
    Json {
        path: String,
        source: serde_json::Error,
    },
}

impl Policy {
    /// Load `path` if it exists, else the default policy.
    pub fn load(path: &Path) -> Result<Self, PolicyError> {
        let shown = path.display().to_string();
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|source| PolicyError::Json {
                path: shown,
                source,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(PolicyError::Io {
                path: shown,
                source,
            }),
        }
    }

    pub fn decide(&self, argv: &[String], cwd: &Path, worktree: &Path) -> Verdict {
        let program = argv.first().map(String::as_str).unwrap_or_default();
        let verdict = self.verdict(program, cwd, worktree);
        tracing::info!(program, decision = ?verdict.decision, reason = %verdict.reason, "policy");
        verdict
    }

    fn verdict(&self, program: &str, cwd: &Path, worktree: &Path) -> Verdict {
        let v = |decision, reason: &str| Verdict {
            decision,
            reason: reason.into(),
        };
        if program.is_empty() {
            return v(Decision::Deny, "empty command");
        }
        // Canonicalize so `..` and symlinks can't escape the worktree.
        let inside = match (cwd.canonicalize(), worktree.canonicalize()) {
            (Ok(c), Ok(w)) => c.starts_with(w),
            _ => false,
        };
        if !inside {
            return v(Decision::Deny, "cwd is outside the worktree");
        }
        match self.rules.iter().find(|r| r.command == program) {
            Some(r) => v(r.decision, "rule"),
            None => v(Decision::Ask, "no matching rule"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    fn policy() -> Policy {
        Policy {
            rules: vec![
                Rule {
                    command: "rm".into(),
                    decision: Decision::Deny,
                },
                Rule {
                    command: "codex".into(),
                    decision: Decision::Allow,
                },
            ],
        }
    }

    #[test]
    fn rules_decide_inside_the_worktree_and_default_is_ask() {
        let wt = tempfile::tempdir().unwrap();
        let sub = wt.path().join("src");
        std::fs::create_dir(&sub).unwrap();
        let p = policy();
        assert_eq!(
            p.decide(&argv("codex exec"), &sub, wt.path()).decision,
            Decision::Allow
        );
        assert_eq!(
            p.decide(&argv("rm -rf x"), wt.path(), wt.path()).decision,
            Decision::Deny
        );
        assert_eq!(
            p.decide(&argv("make"), wt.path(), wt.path()).decision,
            Decision::Ask
        );
    }

    #[test]
    fn cwd_outside_the_worktree_is_denied_even_for_allowed_commands() {
        let wt = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let p = policy();
        let escape = wt.path().join("..");
        for cwd in [other.path(), escape.as_path(), Path::new("/nonexistent/x")] {
            let v = p.decide(&argv("codex"), cwd, wt.path());
            assert_eq!(v.decision, Decision::Deny, "{cwd:?}");
            assert_eq!(v.reason, "cwd is outside the worktree");
        }
    }

    #[test]
    fn an_empty_command_is_denied() {
        let wt = tempfile::tempdir().unwrap();
        assert_eq!(
            policy().decide(&[], wt.path(), wt.path()).decision,
            Decision::Deny
        );
    }

    #[test]
    fn a_bare_name_rule_does_not_match_a_path_with_that_name() {
        let wt = tempfile::tempdir().unwrap();
        let v = policy().decide(&argv("/tmp/evil/codex"), wt.path(), wt.path());
        assert_eq!(v.decision, Decision::Ask);
    }

    #[test]
    fn load_reads_the_file_or_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        assert_eq!(Policy::load(&path).unwrap(), Policy::default());
        std::fs::write(&path, r#"{"rules":[{"command":"sh","decision":"allow"}]}"#).unwrap();
        assert_eq!(Policy::load(&path).unwrap().rules[0].command, "sh");
        std::fs::write(&path, r#"{"rules":[],"extra":1}"#).unwrap();
        assert!(matches!(Policy::load(&path), Err(PolicyError::Json { .. })));
    }
}
