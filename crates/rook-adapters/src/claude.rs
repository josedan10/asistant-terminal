//! Claude Code `-p --output-format stream-json --verbose` → normalized events.
//!
//! Spike notes: `docs/spikes/claude.md`. What matters here:
//! - `system/init` carries the model and MCP server status; it can repeat (background tasks).
//! - Each content block arrives on its own `assistant` line; tool results on `user` lines.
//! - Subagents: `system/task_started` maps the Task tool's `tool_use_id` to a `task_id`; the
//!   child's lines carry `parent_tool_use_id`. Rook makes each subagent a child session.
//! - `rate_limit_event` reports the plan windows (5h, 7d).
//! - `result` can appear more than once and is cumulative; only the LAST `modelUsage` gives the
//!   session totals (subagents included, cost reported). Usage is therefore emitted once, at
//!   the end. Per-message usage is only a fallback when the stream ends without a `result`.

use std::collections::{BTreeMap, HashMap, HashSet};

use rook_protocol::{
    EventKind, PlanUsageSnapshot, PlanWindow, Provider, Role, SessionState, UsageEvent, UsageSource,
};
use serde_json::Value;

use crate::{Context, Out, SUMMARY_MAX, StreamParser, TEXT_MAX, truncate};

/// The Claude Code version these mappings were captured with.
pub const TESTED_VERSION: &str = "2.1.332";

/// Build the argv for a structured Claude Code run. The prompt must follow `-p` directly
/// (`--mcp-config` takes several values and would swallow a trailing prompt).
pub fn argv(program: &str, prompt: &str, model: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = [
        program,
        "-p",
        prompt,
        "--output-format",
        "stream-json",
        "--verbose",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    if let Some(m) = model {
        v.extend(["--model".to_string(), m.to_string()]);
    }
    v
}

/// Claude Code's setting that leaves the `Co-Authored-By` trailer out of the commits it makes (the
/// `attribution` key; `includeCoAuthoredBy` is the deprecated one).
pub const NO_COMMIT_TRAILER: &str = r#"{"attribution":{"commit":""}}"#;

/// The argv with the commit trailer left out when `coauthor` is false. The setting goes on the
/// command line: Rook's isolation reads only project and local settings, and `--settings` still
/// applies on top of them.
pub fn with_commit_trailer(argv: &[String], coauthor: bool) -> Vec<String> {
    let mut v = argv.to_vec();
    if !coauthor {
        v.extend(["--settings".to_string(), NO_COMMIT_TRAILER.to_string()]);
    }
    v
}

/// The MCP server Rook gives Claude Code so a permission prompt reaches the approvals inbox.
pub const PERMISSION_SERVER: &str = "rook-permissions";
/// The tool on that server Claude asks, as `--permission-prompt-tool` names it.
pub const PERMISSION_TOOL: &str = "mcp__rook-permissions__approve";

/// `argv` with `--permission-prompt-tool` right after the program, so a tool that needs a
/// permission asks Rook (through the server above) instead of being refused. Already there: no-op.
pub fn with_permission_prompt(argv: &[String]) -> Vec<String> {
    if argv.iter().any(|a| a == "--permission-prompt-tool") {
        return argv.to_vec();
    }
    let mut v = argv.to_vec();
    let at = usize::from(!v.is_empty());
    v.splice(
        at..at,
        [
            "--permission-prompt-tool".to_string(),
            PERMISSION_TOOL.to_string(),
        ],
    );
    v
}

/// Tools that run a command or change a file. An assisted session never gets them.
pub const WRITE_TOOLS: &[&str] = &[
    "Bash",
    "BashOutput",
    "KillShell",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
];

/// `argv` with `--disallowedTools` right after the program: the tools above are removed from the
/// model's reach, whatever the user's own settings would have allowed. Already there: replaced.
pub fn without_write_tools(argv: &[String]) -> Vec<String> {
    let mut v = argv.to_vec();
    while let Some(at) = v.iter().position(|a| a == "--disallowedTools") {
        let end = (at + 2).min(v.len());
        v.drain(at..end);
    }
    let at = usize::from(!v.is_empty());
    v.splice(
        at..at,
        ["--disallowedTools".to_string(), WRITE_TOOLS.join(",")],
    );
    v
}

/// A one-line description of a tool call for the inbox: the path, command or pattern, never file
/// contents.
pub fn describe_input(input: &Value) -> String {
    summary(input)
}

/// The argv for the next turn of a conversation: the same command with the new prompt after `-p`
/// and `--resume <session_id>` after it. `None` when `argv` has no `-p` to put the prompt in.
pub fn resume_argv(argv: &[String], session_id: &str, prompt: &str) -> Option<Vec<String>> {
    let at = argv.iter().position(|a| a == "-p")?;
    let mut v = argv.to_vec();
    *v.get_mut(at + 1)? = prompt.to_string();
    v.splice(
        at + 2..at + 2,
        ["--resume".to_string(), session_id.to_string()],
    );
    Some(v)
}

#[derive(Default, Clone, Copy)]
struct Tokens {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

pub struct ClaudeParser {
    ctx: Context,
    started: bool,
    version: Option<String>,
    /// Task tool `tool_use_id` → child session id.
    children: HashMap<String, String>,
    finished_children: HashSet<String>,
    /// Last plan reading per window, to skip unchanged repeats.
    plans: HashMap<&'static str, (u32, Option<u64>)>,
    /// Final `result.modelUsage` (cumulative) and summary.
    model_usage: Option<BTreeMap<String, Value>>,
    result_text: Option<String>,
    /// Fallback: latest usage per assistant `message.id` (repeated on each content line).
    messages: HashMap<String, (String, Tokens)>,
    model: Option<String>,
    /// Claude's own id for the conversation, from `system/init`, so a later turn can resume it.
    session_id: Option<String>,
    reported_garbage: bool,
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn n(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// A one-line description of a tool call: the path, command or pattern, never file contents.
fn summary(input: &Value) -> String {
    const KEYS: [&str; 8] = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ];
    let text = KEYS
        .iter()
        .find_map(|k| s(input, k))
        .unwrap_or_default()
        .replace('\n', " ");
    truncate(&text, SUMMARY_MAX)
}

fn valid_resume_id(id: &str) -> bool {
    crate::is_uuid(id)
}

impl ClaudeParser {
    pub fn new(ctx: Context) -> Self {
        Self {
            ctx,
            started: false,
            version: None,
            children: HashMap::new(),
            finished_children: HashSet::new(),
            plans: HashMap::new(),
            model_usage: None,
            result_text: None,
            messages: HashMap::new(),
            model: None,
            session_id: None,
            reported_garbage: false,
        }
    }

    /// The Claude Code version from `system/init`, if seen.
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    fn root(&self, kind: EventKind) -> Out {
        Out {
            session_id: self.ctx.session_id.clone(),
            parent_id: None,
            kind,
        }
    }

    fn child(&self, id: &str, kind: EventKind) -> Out {
        Out {
            session_id: id.to_string(),
            parent_id: Some(self.ctx.session_id.clone()),
            kind,
        }
    }

    /// Route a line to the subagent it belongs to (via `parent_tool_use_id`), else the root.
    fn out_for(&self, line: &Value, kind: EventKind) -> Out {
        match s(line, "parent_tool_use_id").and_then(|t| self.children.get(t)) {
            Some(child) => self.child(child, kind),
            None => self.root(kind),
        }
    }

    fn init(&mut self, v: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        if let Some(id) = s(v, "session_id").filter(|id| valid_resume_id(id)) {
            self.session_id = Some(id.to_string());
        }
        if let Some(ver) = s(v, "claude_code_version") {
            if self.version.is_none() && ver != TESTED_VERSION {
                // Drift is not an error: the parser is tolerant, but the mappings were not
                // re-verified for this version.
                out.push(self.root(EventKind::Progress {
                    step: Some(format!(
                        "claude {ver} (adapter tested with {TESTED_VERSION})"
                    )),
                    pct: None,
                }));
            }
            self.version = Some(ver.to_string());
        }
        if self.started {
            return out;
        }
        self.started = true;
        self.model = s(v, "model").map(String::from);
        out.push(self.root(EventKind::Started {
            cwd: self.ctx.cwd.clone(),
            model: self.model.clone(),
            task: self.ctx.task.clone(),
        }));
        for server in v
            .get("mcp_servers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if s(server, "status") == Some("failed") {
                let name = s(server, "name").unwrap_or("?");
                out.push(self.root(EventKind::Error {
                    message: format!("MCP server {name} failed to start"),
                }));
            }
        }
        out
    }

    fn assistant(&mut self, v: &Value) -> Vec<Out> {
        let Some(msg) = v.get("message") else {
            return Vec::new();
        };
        if let (Some(id), Some(u)) = (s(msg, "id"), msg.get("usage")) {
            let model = s(msg, "model")
                .map(String::from)
                .or_else(|| self.model.clone())
                .unwrap_or_default();
            let t = Tokens {
                input: n(u, "input_tokens"),
                output: n(u, "output_tokens"),
                cache_read: n(u, "cache_read_input_tokens"),
                cache_write: n(u, "cache_creation_input_tokens"),
            };
            self.messages.insert(id.to_string(), (model, t));
        }
        let mut out = Vec::new();
        for block in msg
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let kind = match s(block, "type") {
                Some("text") => match s(block, "text") {
                    Some(text) if !text.trim().is_empty() => EventKind::Message {
                        role: Role::Assistant,
                        text: truncate(text, TEXT_MAX),
                    },
                    _ => continue,
                },
                Some("tool_use") => EventKind::ToolCall {
                    id: s(block, "id").unwrap_or_default().to_string(),
                    name: s(block, "name").unwrap_or("tool").to_string(),
                    summary: summary(block.get("input").unwrap_or(&Value::Null)),
                },
                _ => continue, // thinking, redacted_thinking, …
            };
            if matches!(&kind, EventKind::ToolCall { id, .. } if id.is_empty()) {
                continue;
            }
            out.push(self.out_for(v, kind));
        }
        out
    }

    fn user(&self, v: &Value) -> Vec<Out> {
        let blocks = v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array);
        blocks
            .into_iter()
            .flatten()
            .filter(|b| s(b, "type") == Some("tool_result"))
            .filter_map(|b| {
                let id = s(b, "tool_use_id")?;
                let ok = !b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                Some(self.out_for(
                    v,
                    EventKind::ToolResult {
                        id: id.to_string(),
                        ok,
                    },
                ))
            })
            .collect()
    }

    fn task_started(&mut self, v: &Value) -> Vec<Out> {
        let (Some(task), Some(tool)) = (s(v, "task_id"), s(v, "tool_use_id")) else {
            return Vec::new();
        };
        if self.children.contains_key(tool) {
            return Vec::new();
        }
        let child = format!("{}:{task}", self.ctx.session_id);
        self.children.insert(tool.to_string(), child.clone());
        let description = s(v, "description").unwrap_or("subagent").to_string();
        let task_text = match s(v, "subagent_type") {
            Some(kind) => format!("{kind}: {description}"),
            None => description.clone(),
        };
        vec![
            self.root(EventKind::SubagentSpawned {
                child_id: child.clone(),
                task: task_text.clone(),
            }),
            self.child(
                &child,
                EventKind::Started {
                    cwd: self.ctx.cwd.clone(),
                    model: None,
                    task: Some(task_text),
                },
            ),
            self.child(
                &child,
                EventKind::State {
                    state: SessionState::Running,
                },
            ),
        ]
        .into_iter()
        .chain(
            // The prompt the parent gave the subagent: the first thing its process was asked.
            s(v, "prompt")
                .filter(|p| !p.trim().is_empty())
                .map(|prompt| {
                    self.child(
                        &child,
                        EventKind::Message {
                            role: Role::User,
                            text: truncate(prompt, TEXT_MAX),
                        },
                    )
                }),
        )
        .collect()
    }

    /// `task_updated{patch.status}` or `task_notification{status}` → the child's final state.
    fn task_finished(&mut self, v: &Value, status: Option<&str>) -> Vec<Out> {
        let child = s(v, "tool_use_id")
            .and_then(|t| self.children.get(t).cloned())
            .or_else(|| {
                let task = s(v, "task_id")?;
                let id = format!("{}:{task}", self.ctx.session_id);
                self.children.values().any(|c| *c == id).then_some(id)
            });
        let Some(child) = child else {
            return Vec::new();
        };
        let state = match status {
            Some("completed") => SessionState::Done,
            Some("failed") => SessionState::Failed,
            Some("killed" | "stopped" | "cancelled") => SessionState::Stopped,
            _ => return Vec::new(),
        };
        if !self.finished_children.insert(child.clone()) {
            return Vec::new();
        }
        vec![self.child(&child, EventKind::State { state })]
    }

    fn rate_limit(&mut self, v: &Value) -> Vec<Out> {
        let Some(windows) = v
            .get("rate_limit_info")
            .and_then(|i| i.get("unifiedWindows"))
            .and_then(Value::as_object)
        else {
            return Vec::new();
        };
        let now = (self.ctx.now_ms)();
        let mut out = Vec::new();
        for (key, window) in [
            ("five_hour", PlanWindow::FiveHour),
            ("seven_day", PlanWindow::Weekly),
        ] {
            let Some(w) = windows.get(key) else { continue };
            let Some(util) = w.get("utilization").and_then(Value::as_f64) else {
                continue;
            };
            let pct = (util * 100.0).clamp(0.0, 100.0);
            // A window that already reset has no meaningful reset time any more.
            let resets = w
                .get("resetsAt")
                .and_then(Value::as_u64)
                .map(|s| s * 1000)
                .filter(|r| *r >= now);
            let key_now = ((pct * 100.0).round() as u32, resets);
            if self.plans.get(key) == Some(&key_now) {
                continue;
            }
            self.plans.insert(key, key_now);
            out.push(self.root(EventKind::Plan(PlanUsageSnapshot {
                provider: Provider::Anthropic,
                account: "default".into(),
                plan: None,
                window,
                used_pct: Some(pct as f32),
                used: None,
                limit: None,
                unit: None,
                resets_at: resets,
                source: UsageSource::Reported,
                observed_at: now,
            })));
        }
        out
    }

    fn result(&mut self, v: &Value) -> Vec<Out> {
        if let Some(mu) = v.get("modelUsage").and_then(Value::as_object) {
            self.model_usage = Some(mu.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        }
        if let Some(text) = s(v, "result") {
            self.result_text = Some(truncate(text, TEXT_MAX));
        }
        if v.get("is_error").and_then(Value::as_bool) == Some(true) {
            // A refusal (usage limits, missing credits) arrives as subtype `success` with the
            // reason in `result`; show that reason rather than "finished with success".
            let message = match s(v, "result").map(str::trim).filter(|t| !t.is_empty()) {
                Some(text) => truncate(text, SUMMARY_MAX),
                None => format!(
                    "claude finished with {}",
                    s(v, "subtype").unwrap_or("error")
                ),
            };
            return vec![self.root(EventKind::Error { message })];
        }
        Vec::new()
    }

    fn usage(&self) -> Vec<Out> {
        if let Some(models) = &self.model_usage {
            return models
                .iter()
                .map(|(model, u)| {
                    self.root(EventKind::Usage(UsageEvent {
                        model: Some(model.clone()),
                        input_tokens: n(u, "inputTokens"),
                        output_tokens: n(u, "outputTokens"),
                        cache_read_tokens: Some(n(u, "cacheReadInputTokens")),
                        cache_write_tokens: Some(n(u, "cacheCreationInputTokens")),
                        reasoning_tokens: u.get("thinkingTokens").and_then(Value::as_u64),
                        cost_usd: u.get("costUSD").and_then(Value::as_f64),
                        cost_source: u
                            .get("costUSD")
                            .and_then(Value::as_f64)
                            .map(|_| UsageSource::Reported),
                    }))
                })
                .collect();
        }
        // No `result` (crash, kill): sum the per-message usage; the store estimates the cost.
        let mut per_model: BTreeMap<&str, Tokens> = BTreeMap::new();
        for (model, t) in self.messages.values() {
            let e = per_model.entry(model.as_str()).or_default();
            e.input += t.input;
            e.output += t.output;
            e.cache_read += t.cache_read;
            e.cache_write += t.cache_write;
        }
        per_model
            .into_iter()
            .map(|(model, t)| {
                self.root(EventKind::Usage(UsageEvent {
                    model: (!model.is_empty()).then(|| model.to_string()),
                    input_tokens: t.input,
                    output_tokens: t.output,
                    cache_read_tokens: Some(t.cache_read),
                    cache_write_tokens: Some(t.cache_write),
                    reasoning_tokens: None,
                    cost_usd: None,
                    cost_source: None,
                }))
            })
            .collect()
    }
}

impl StreamParser for ClaudeParser {
    fn resume_id(&self) -> Option<String> {
        self.session_id.clone()
    }

    fn feed(&mut self, line: &str) -> Vec<Out> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) if self.reported_garbage => return Vec::new(),
            Err(_) => {
                self.reported_garbage = true;
                return vec![self.root(EventKind::Error {
                    message: "claude printed a line that is not JSON (ignored)".into(),
                })];
            }
        };
        match (s(&v, "type"), s(&v, "subtype")) {
            (Some("system"), Some("init")) => self.init(&v),
            (Some("assistant"), _) => self.assistant(&v),
            (Some("user"), _) => self.user(&v),
            (Some("system"), Some("permission_denied")) => {
                let id = s(&v, "tool_use_id").unwrap_or_default();
                if id.is_empty() {
                    return Vec::new();
                }
                vec![self.out_for(
                    &v,
                    EventKind::PermissionDenied {
                        id: id.to_string(),
                        tool: s(&v, "tool_name").unwrap_or("tool").to_string(),
                        message: truncate(s(&v, "message").unwrap_or_default(), SUMMARY_MAX),
                    },
                )]
            }
            (Some("system"), Some("task_started")) => self.task_started(&v),
            (Some("system"), Some("task_updated")) => {
                let status = v
                    .get("patch")
                    .and_then(|p| s(p, "status"))
                    .map(String::from);
                self.task_finished(&v, status.as_deref())
            }
            (Some("system"), Some("task_notification")) => {
                let status = s(&v, "status").map(String::from);
                self.task_finished(&v, status.as_deref())
            }
            (Some("rate_limit_event"), _) => self.rate_limit(&v),
            (Some("result"), _) => self.result(&v),
            _ => Vec::new(), // hooks, thinking_tokens, background_tasks_changed, unknown
        }
    }

    fn finish(&mut self) -> Vec<Out> {
        let mut out = self.usage();
        let summary = self.result_text.take();
        out.push(self.root(EventKind::Finished { summary }));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commit_trailer_setting_is_passed_only_when_switched_off() {
        let argv = argv("claude", "fix it", Some("claude-sonnet-5-5"));
        assert_eq!(with_commit_trailer(&argv, true), argv);

        let off = with_commit_trailer(&argv, false);
        assert_eq!(off[..argv.len()], argv[..]);
        assert_eq!(off[argv.len()], "--settings");
        let value: serde_json::Value = serde_json::from_str(&off[argv.len() + 1]).unwrap();
        assert_eq!(value["attribution"]["commit"], "");
        assert_eq!(off.len(), argv.len() + 2);
    }
}
