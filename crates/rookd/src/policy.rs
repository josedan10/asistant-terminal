//! Policy engine skeleton (R10): allow / deny / ask for a command and its working directory.
//!
//! - A cwd outside the session's worktree is always denied.
//! - Otherwise the first rule whose `command` equals `argv[0]` decides.
//! - No matching rule means `ask`.
//!
//! Every decision is logged with the program name only (arguments may carry secrets).
//!
//! Tool rules (`tools`) settle an agent's permission requests the same way: the first rule whose
//! `tool` equals the tool's name decides; no match means the request waits in the approvals
//! inbox, for at most `approvalTimeoutSecs` (then it is denied).
//!
//! Context7 (remote library docs, R12) is off unless a project opts in: `context7Projects` lists
//! absolute project directories, and sessions whose cwd is inside one get the Context7 MCP server.
//! The list lives in the user's policy, so a repository cannot opt itself in.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard};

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
pub struct ToolRule {
    /// The tool's exact name as the agent reports it (`spawn_subagent`, `grep`, …).
    pub tool: String,
    pub decision: Decision,
}

/// How long a permission request waits for an answer when no rule says otherwise.
pub const APPROVAL_TIMEOUT_SECS: u64 = 600;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Policy {
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub tools: Vec<ToolRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_timeout_secs: Option<u64>,
    /// Projects (absolute directories) whose sessions get the Context7 docs MCP server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context7_projects: Vec<PathBuf>,
    /// Read plan usage from Codex's own session logs (default on). Only the rate-limit lines
    /// are used; set to `false` to stop Rook looking at those files.
    #[serde(
        default = "default_true",
        skip_serializing_if = "is_true",
        rename = "watchCodexLogs"
    )]
    pub watch_codex_logs: bool,
}

fn default_true() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

#[derive(Debug, PartialEq, Eq)]
pub struct Verdict {
    pub decision: Decision,
    pub reason: String,
}

/// The agent CLIs Rook drives are allowed by default; anything else needs a rule.
pub const DEFAULT_ALLOW: &[&str] = &["claude", "codex", "agent", "grok", "gemini", "agy"];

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
            tools: Vec::new(),
            approval_timeout_secs: None,
            context7_projects: Vec::new(),
            watch_codex_logs: true,
        }
    }
}

/// Whether an assisted session (the person works in their own shell and the agent only reads,
/// explains and suggests) must refuse this tool call, whatever the policy rules say. A tool is
/// refused when it is one of the shell or write tools, or, for agents that report how risky a call
/// is, when it is not a read.
pub fn denied_when_assisted(tool: &str, risk: Option<rook_protocol::Risk>) -> bool {
    rook_adapters::claude::WRITE_TOOLS.contains(&tool) || risk == Some(rook_protocol::Risk::High)
}

/// Longest tool name a rule may carry.
pub const MAX_TOOL_NAME: usize = 128;

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum AllowError {
    #[error("invalid tool name: {0}")]
    InvalidTool(&'static str),
    #[error("tool \"{0}\" has a deny rule; pass force to replace it")]
    DenyRule(String),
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
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes)
                .map(Self::with_default_agents)
                .map_err(|source| PolicyError::Json {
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

    /// A policy saved before an agent CLI was supported has no rule for it. Add an allow rule for
    /// each default agent CLI the file does not mention, so a new agent works without editing the
    /// file. Any rule the person wrote for a command, allow, ask or deny, is kept as it is.
    fn with_default_agents(mut self) -> Self {
        for command in DEFAULT_ALLOW {
            if !self.rules.iter().any(|r| r.command == *command) {
                self.rules.push(Rule {
                    command: (*command).into(),
                    decision: Decision::Allow,
                });
            }
        }
        self
    }

    /// Add `{tool, allow}` for exactly this tool name (no wildcards). Returns whether the policy
    /// changed. An existing deny rule is only replaced with `force`; `ask` rules are upgraded.
    pub fn allow_tool(&mut self, tool: &str, force: bool) -> Result<bool, AllowError> {
        if tool.is_empty() {
            return Err(AllowError::InvalidTool("empty"));
        }
        if tool.len() > MAX_TOOL_NAME {
            return Err(AllowError::InvalidTool("too long"));
        }
        if tool.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(AllowError::InvalidTool("whitespace or control character"));
        }
        if tool.contains('*') || tool.contains('?') {
            return Err(AllowError::InvalidTool("wildcards are not allowed"));
        }
        match self.tools.iter_mut().find(|r| r.tool == tool) {
            Some(r) if r.decision == Decision::Allow => Ok(false),
            Some(r) if r.decision == Decision::Deny && !force => {
                Err(AllowError::DenyRule(tool.into()))
            }
            Some(r) => {
                r.decision = Decision::Allow;
                Ok(true)
            }
            None => {
                self.tools.push(ToolRule {
                    tool: tool.into(),
                    decision: Decision::Allow,
                });
                Ok(true)
            }
        }
    }

    /// Write the policy to `path` atomically: a private (0600) temp file in the same directory,
    /// flushed to disk, then renamed over the target.
    pub fn save(&self, path: &Path) -> Result<(), PolicyError> {
        use std::io::Write;
        let shown = path.display().to_string();
        let io = |source| PolicyError::Io {
            path: shown.clone(),
            source,
        };
        let json = serde_json::to_vec_pretty(self).map_err(|source| PolicyError::Json {
            path: shown.clone(),
            source,
        })?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".tmp{}", std::process::id()));
        let tmp = PathBuf::from(tmp);
        let _ = std::fs::remove_file(&tmp);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let written = opts.open(&tmp).and_then(|mut f| {
            f.write_all(&json)?;
            f.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(io(e));
        }
        Ok(())
    }

    pub fn decide(&self, argv: &[String], cwd: &Path, worktree: &Path) -> Verdict {
        let program = argv.first().map(String::as_str).unwrap_or_default();
        let verdict = self.verdict(program, cwd, worktree);
        tracing::info!(program, decision = ?verdict.decision, reason = %verdict.reason, "policy");
        verdict
    }

    /// Settle an agent's permission request for `tool` without asking, if a rule says so.
    pub fn decide_tool(&self, tool: &str) -> Decision {
        let decision = self
            .tools
            .iter()
            .find(|r| r.tool == tool)
            .map_or(Decision::Ask, |r| r.decision);
        tracing::info!(tool, ?decision, "tool policy");
        decision
    }

    /// How long a permission request may wait in the inbox.
    pub fn approval_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.approval_timeout_secs
                .unwrap_or(APPROVAL_TIMEOUT_SECS)
                .max(1),
        )
    }

    /// Whether a session working in `cwd` gets Context7: `cwd` is inside an opted-in project.
    /// Paths are compared after resolving symlinks and `..`; relative entries never match.
    pub fn context7_for(&self, cwd: &Path) -> bool {
        let Ok(cwd) = cwd.canonicalize() else {
            return false;
        };
        self.context7_projects
            .iter()
            .filter(|p| p.is_absolute())
            .filter_map(|p| p.canonicalize().ok())
            .any(|p| cwd.starts_with(p))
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

#[derive(thiserror::Error, Debug)]
pub enum ChangeError {
    #[error(transparent)]
    Invalid(#[from] AllowError),
    #[error(transparent)]
    Save(#[from] PolicyError),
}

/// The live policy, shared by the daemon and every session worker, so a rule added while an
/// agent is running applies to its next request. Changes are written to the file first.
#[derive(Clone)]
pub struct PolicyHandle {
    inner: Arc<RwLock<Policy>>,
    path: Option<Arc<PathBuf>>,
}

impl PolicyHandle {
    pub fn new(policy: Policy) -> Self {
        Self {
            inner: Arc::new(RwLock::new(policy)),
            path: None,
        }
    }

    /// Persist changes to `path` (the user's policy.json).
    pub fn with_file(mut self, path: PathBuf) -> Self {
        self.path = Some(Arc::new(path));
        self
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Policy> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Allow `tool` (exact name). The file is written before the live policy changes, so a
    /// failed write leaves both untouched. Returns whether anything changed.
    pub fn allow_tool(&self, tool: &str, force: bool) -> Result<bool, ChangeError> {
        let mut live = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let mut next = live.clone();
        let changed = next.allow_tool(tool, force)?;
        if changed {
            if let Some(path) = &self.path {
                next.save(path)?;
            }
            tracing::warn!(tool, "policy: tool allowed by the user");
            *live = next;
        }
        Ok(changed)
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
            ..Default::default()
        }
    }

    #[test]
    fn watching_codex_logs_is_on_by_default_and_a_file_can_turn_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        assert!(Policy::default().watch_codex_logs);
        std::fs::write(&path, r#"{"rules":[]}"#).unwrap();
        assert!(Policy::load(&path).unwrap().watch_codex_logs);
        std::fs::write(&path, r#"{"rules":[],"watchCodexLogs":false}"#).unwrap();
        let off = Policy::load(&path).unwrap();
        assert!(!off.watch_codex_logs);
        // It survives a save, and the default is not written out.
        off.save(&path).unwrap();
        assert!(!Policy::load(&path).unwrap().watch_codex_logs);
        Policy::default().save(&path).unwrap();
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("watchCodexLogs")
        );
    }

    #[test]
    fn allow_tool_adds_an_exact_rule_once() {
        let mut p = Policy::default();
        assert_eq!(p.allow_tool("Edit", false), Ok(true));
        assert_eq!(p.allow_tool("Edit", false), Ok(false), "idempotent");
        assert_eq!(p.decide_tool("Edit"), Decision::Allow);
        assert_eq!(p.decide_tool("Edit2"), Decision::Ask, "exact match only");
        assert_eq!(p.tools.len(), 1);
    }

    #[test]
    fn allow_tool_rejects_bad_names() {
        let mut p = Policy::default();
        for bad in ["", "a b", "a\nb", "Ed*", "x?"] {
            assert!(matches!(
                p.allow_tool(bad, false),
                Err(AllowError::InvalidTool(_))
            ));
        }
        let long = "a".repeat(MAX_TOOL_NAME + 1);
        assert!(p.allow_tool(&long, false).is_err());
        assert!(p.tools.is_empty());
    }

    #[test]
    fn a_deny_rule_needs_force_and_ask_is_upgraded() {
        let mut p = Policy {
            tools: vec![
                ToolRule {
                    tool: "Bash".into(),
                    decision: Decision::Deny,
                },
                ToolRule {
                    tool: "Read".into(),
                    decision: Decision::Ask,
                },
            ],
            ..Policy::default()
        };
        assert_eq!(
            p.allow_tool("Bash", false),
            Err(AllowError::DenyRule("Bash".into()))
        );
        assert_eq!(p.decide_tool("Bash"), Decision::Deny);
        assert_eq!(p.allow_tool("Bash", true), Ok(true));
        assert_eq!(p.allow_tool("Read", false), Ok(true));
        assert_eq!(p.decide_tool("Read"), Decision::Allow);
    }

    #[test]
    fn save_round_trips_privately_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        let mut p = Policy::default();
        p.allow_tool("Edit", false).unwrap();
        p.save(&path).unwrap();
        p.save(&path).unwrap(); // overwriting works
        assert_eq!(Policy::load(&path).unwrap(), p);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "policy must be owner-only");
        }
        let files = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(files, 1, "no temp file left behind");
    }

    #[test]
    fn the_handle_applies_changes_live_and_persists_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        let handle = PolicyHandle::new(Policy::default()).with_file(path.clone());
        let other = handle.clone();
        assert_eq!(other.read().decide_tool("Edit"), Decision::Ask);
        assert!(handle.allow_tool("Edit", false).unwrap());
        assert_eq!(other.read().decide_tool("Edit"), Decision::Allow);
        assert_eq!(
            Policy::load(&path).unwrap().decide_tool("Edit"),
            Decision::Allow
        );
        assert!(!handle.allow_tool("Edit", false).unwrap());
    }

    #[test]
    fn a_failed_save_leaves_the_live_policy_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope").join("policy.json");
        let handle = PolicyHandle::new(Policy::default()).with_file(missing);
        assert!(matches!(
            handle.allow_tool("Edit", false),
            Err(ChangeError::Save(_))
        ));
        assert_eq!(handle.read().decide_tool("Edit"), Decision::Ask);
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

    #[test]
    fn a_saved_policy_gains_allow_rules_for_agents_it_does_not_mention() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        std::fs::write(
            &path,
            r#"{"rules":[{"command":"claude","decision":"allow"},{"command":"codex","decision":"deny"},{"command":"sh","decision":"allow"}]}"#,
        )
        .unwrap();
        let p = Policy::load(&path).unwrap();
        let decision = |c: &str| p.rules.iter().find(|r| r.command == c).map(|r| r.decision);
        for agent in DEFAULT_ALLOW.iter().filter(|c| **c != "codex") {
            assert_eq!(decision(agent), Some(Decision::Allow), "{agent}");
        }
        assert_eq!(decision("codex"), Some(Decision::Deny));
        assert_eq!(decision("sh"), Some(Decision::Allow));
        assert_eq!(p.rules.iter().filter(|r| r.command == "claude").count(), 1);
        let cwd = dir.path();
        assert_eq!(p.decide(&argv("agy"), cwd, cwd).decision, Decision::Allow);
    }

    #[test]
    fn tool_rules_settle_permission_requests_or_leave_them_to_the_inbox() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        std::fs::write(
            &path,
            r#"{"rules":[],"tools":[{"tool":"grep","decision":"allow"},{"tool":"spawn_subagent","decision":"deny"}],"approvalTimeoutSecs":30}"#,
        )
        .unwrap();
        let p = Policy::load(&path).unwrap();
        assert_eq!(p.decide_tool("grep"), Decision::Allow);
        assert_eq!(p.decide_tool("spawn_subagent"), Decision::Deny);
        assert_eq!(p.decide_tool("bash"), Decision::Ask, "no rule: ask");
        assert_eq!(p.approval_timeout(), std::time::Duration::from_secs(30));

        let d = Policy::default();
        assert!(d.tools.is_empty(), "every tool asks by default");
        assert_eq!(
            d.approval_timeout(),
            std::time::Duration::from_secs(APPROVAL_TIMEOUT_SECS)
        );
        let zero = Policy {
            approval_timeout_secs: Some(0),
            ..Policy::default()
        };
        assert_eq!(zero.approval_timeout(), std::time::Duration::from_secs(1));
    }

    #[test]
    fn context7_is_only_for_opted_in_projects() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        let other = dir.path().join("application");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let path = dir.path().join("policy.json");
        let json = serde_json::json!({"rules": [], "context7Projects": [app, "relative/app"]});
        std::fs::write(&path, json.to_string()).unwrap();
        let p = Policy::load(&path).unwrap();
        assert!(p.context7_for(&app));
        assert!(p.context7_for(&app.join("src")));
        assert!(p.context7_for(&app.join("src/../src")));
        assert!(
            !p.context7_for(&other),
            "a shared name prefix is not inside"
        );
        assert!(!p.context7_for(dir.path()));
        assert!(!p.context7_for(&dir.path().join("relative/app")));
        assert!(!p.context7_for(&app.join("missing")));
        assert!(!Policy::default().context7_for(&app), "off by default");
    }

    #[test]
    fn an_assisted_session_refuses_shell_and_write_tools_and_keeps_reads() {
        use rook_protocol::Risk;
        for tool in [
            "Bash",
            "Edit",
            "Write",
            "MultiEdit",
            "NotebookEdit",
            "KillShell",
        ] {
            assert!(denied_when_assisted(tool, None), "{tool}");
            assert!(
                denied_when_assisted(tool, Some(Risk::Low)),
                "a low risk label does not lift the ban on {tool}"
            );
        }
        for tool in [
            "Read",
            "Grep",
            "Glob",
            "WebFetch",
            "mcp__rook-context__search",
        ] {
            assert!(!denied_when_assisted(tool, None), "{tool}");
        }
        assert!(!denied_when_assisted("read_file", Some(Risk::Low)));
        assert!(
            denied_when_assisted("run_command", Some(Risk::High)),
            "an agent that reports a call as more than a read is refused"
        );
    }
}
