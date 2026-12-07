//! Codex `exec --json` → normalized events.
//!
//! Spike notes: `docs/spikes/codex.md`. What matters here:
//! - `thread.started` names the thread; `item.started`/`item.completed` carry tool calls
//!   (`command_execution`, `mcp_tool_call`, `file_change`, `web_search`), `agent_message` and
//!   `error` items. `reasoning` items are ignored.
//! - `turn.completed.usage` reports tokens. `input_tokens` includes the cached part and
//!   `output_tokens` includes reasoning. There is no cost, so the store estimates it.
//! - The stream has no model name and no plan windows, and a SIGINT ends it without
//!   `turn.completed`. Those come from the session log (see [`StreamParser::log_key`]).

use std::collections::HashSet;

use rook_protocol::{EventKind, Role, UsageEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Context, Out, SUMMARY_MAX, StreamParser, TEXT_MAX, truncate};

/// The Codex CLI version these mappings were captured with.
pub const TESTED_VERSION: &str = "0.172.0";

/// What a Codex run may touch. `danger-full-access` is deliberately not offered.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Sandbox {
    #[default]
    ReadOnly,
    WorkspaceWrite,
}

impl Sandbox {
    pub fn as_str(self) -> &'static str {
        match self {
            Sandbox::ReadOnly => "read-only",
            Sandbox::WorkspaceWrite => "workspace-write",
        }
    }
}

/// Build the argv for a structured Codex run. Stdin must be closed (Codex otherwise waits for
/// more input); `--` keeps the prompt from ever being read as a flag.
pub fn argv(program: &str, prompt: &str, model: Option<&str>, sandbox: Sandbox) -> Vec<String> {
    let mut v: Vec<String> = [
        program,
        "exec",
        "--json",
        "--skip-git-repo-check",
        "--sandbox",
        sandbox.as_str(),
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    if let Some(m) = model {
        v.extend(["--model".to_string(), m.to_string()]);
    }
    v.extend(["--".to_string(), prompt.to_string()]);
    v
}

/// `argv` with the sandbox pinned to read-only, whatever it was: both the `--sandbox` flag of a
/// first turn and the `sandbox_mode` override of a resumed one. An assisted session runs this way.
pub fn read_only(argv: &[String]) -> Vec<String> {
    with_sandbox(argv, Sandbox::ReadOnly)
}

/// `argv` with the sandbox set to `sandbox`: the `--sandbox` flag of a first turn and the
/// `sandbox_mode` override of a resumed one. The prompt (after `--`) is never touched.
pub fn with_sandbox(argv: &[String], sandbox: Sandbox) -> Vec<String> {
    let mut v = argv.to_vec();
    // Nothing after `--` is a flag: that is the prompt.
    let end = v.iter().rposition(|a| a == "--").unwrap_or(v.len());
    let mut i = 0;
    while i < end {
        match v[i].as_str() {
            "--sandbox" if i + 1 < end => {
                v[i + 1] = sandbox.as_str().to_string();
                i += 1;
            }
            "-c" if v.get(i + 1).is_some_and(|c| c.starts_with("sandbox_mode=")) => {
                v[i + 1] = format!("sandbox_mode=\"{}\"", sandbox.as_str());
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    v
}

/// The argv for the next turn of a conversation: `codex exec resume` on the thread, with the same
/// model and the same sandbox as the first turn. `exec resume` takes no `--sandbox` flag, so the
/// sandbox is pinned with a config override instead; it is never wider than what was chosen at
/// the start. `None` when `argv` is not a run this adapter built, or the thread id is not a UUID.
pub fn resume_argv(argv: &[String], thread_id: &str, prompt: &str) -> Option<Vec<String>> {
    if !crate::is_uuid(thread_id) || argv.get(1).map(String::as_str) != Some("exec") {
        return None;
    }
    let value_after = |flag: &str| {
        argv.iter()
            .position(|a| a == flag)
            .and_then(|i| argv.get(i + 1))
    };
    let sandbox = match value_after("--sandbox").map(String::as_str) {
        Some("read-only") => Sandbox::ReadOnly,
        Some("workspace-write") => Sandbox::WorkspaceWrite,
        _ => return None,
    };
    let mut v: Vec<String> = [
        argv.first()?.as_str(),
        "exec",
        "resume",
        "--json",
        "--skip-git-repo-check",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    v.extend([
        "-c".to_string(),
        format!("sandbox_mode=\"{}\"", sandbox.as_str()),
    ]);
    if let Some(m) = value_after("--model") {
        v.extend(["--model".to_string(), m.clone()]);
    }
    v.extend([thread_id.to_string(), "--".to_string(), prompt.to_string()]);
    Some(v)
}

/// Token totals as Codex reports them.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tokens {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
    reasoning: u64,
}

impl Tokens {
    pub(crate) fn from_json(u: &Value) -> Self {
        Self {
            input: n(u, "input_tokens"),
            cached: n(u, "cached_input_tokens"),
            cache_write: n(u, "cache_write_input_tokens"),
            output: n(u, "output_tokens"),
            reasoning: n(u, "reasoning_output_tokens"),
        }
    }

    fn add(&mut self, o: Tokens) {
        self.input += o.input;
        self.cached += o.cached;
        self.cache_write += o.cache_write;
        self.output += o.output;
        self.reasoning += o.reasoning;
    }

    /// Rook counts cached input separately (as Anthropic does), so it is taken out of input.
    pub(crate) fn usage(self, model: Option<String>) -> UsageEvent {
        UsageEvent {
            model,
            input_tokens: self.input.saturating_sub(self.cached),
            output_tokens: self.output,
            cache_read_tokens: Some(self.cached),
            cache_write_tokens: Some(self.cache_write),
            reasoning_tokens: Some(self.reasoning),
            cost_usd: None,
            cost_source: None,
        }
    }
}

pub struct CodexParser {
    pub(crate) ctx: Context,
    started: bool,
    thread_id: Option<String>,
    /// Tool items already announced with a `ToolCall`.
    tools: HashSet<String>,
    /// Sum of `turn.completed` usage (several turns after a resume).
    pub(crate) stream_usage: Option<Tokens>,
    last_message: Option<String>,
    reported_garbage: bool,
    pub(crate) log: crate::codex_log::LogFacts,
    /// A later turn of a conversation (see [`StreamParser::set_continuation`]).
    continuation: bool,
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn n(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

const TOOL_ITEMS: [&str; 4] = [
    "command_execution",
    "mcp_tool_call",
    "file_change",
    "web_search",
];

/// Tool name and a one-line summary: the command, the MCP tool, the paths or the query, never
/// arguments or file contents.
fn tool(item: &Value) -> (String, String) {
    let one_line = |t: &str| truncate(&t.replace('\n', " "), SUMMARY_MAX);
    match s(item, "type").unwrap_or_default() {
        "command_execution" => (
            "shell".into(),
            one_line(s(item, "command").unwrap_or_default()),
        ),
        "mcp_tool_call" => {
            let server = s(item, "server").unwrap_or_default();
            let name = s(item, "tool").unwrap_or_default();
            (
                format!("mcp__{server}__{name}"),
                one_line(&format!("{server}.{name}")),
            )
        }
        "file_change" => {
            let paths: Vec<&str> = item
                .get("changes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| s(c, "path"))
                .collect();
            ("edit".into(), one_line(&paths.join(", ")))
        }
        other => (
            other.to_string(),
            one_line(s(item, "query").unwrap_or_default()),
        ),
    }
}

fn tool_ok(item: &Value) -> bool {
    let completed = s(item, "status") == Some("completed");
    match s(item, "type") {
        Some("command_execution") => {
            completed && item.get("exit_code").and_then(Value::as_i64) == Some(0)
        }
        Some("mcp_tool_call") => completed && item.get("error").is_none_or(Value::is_null),
        Some("web_search") => !matches!(s(item, "status"), Some("failed")),
        _ => completed,
    }
}

impl CodexParser {
    pub fn new(ctx: Context) -> Self {
        Self {
            ctx,
            started: false,
            thread_id: None,
            tools: HashSet::new(),
            stream_usage: None,
            last_message: None,
            reported_garbage: false,
            log: Default::default(),
            continuation: false,
        }
    }

    /// The Codex thread id from `thread.started`, if seen.
    pub fn thread_id(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    pub(crate) fn root(&self, kind: EventKind) -> Out {
        Out {
            session_id: self.ctx.session_id.clone(),
            parent_id: None,
            kind,
        }
    }

    fn call(&mut self, item: &Value) -> Vec<Out> {
        let Some(id) = s(item, "id") else {
            return Vec::new();
        };
        if !self.tools.insert(id.to_string()) {
            return Vec::new();
        }
        let (name, summary) = tool(item);
        vec![self.root(EventKind::ToolCall {
            id: id.to_string(),
            name: crate::tool_display_name(&name),
            summary,
        })]
    }

    fn item(&mut self, v: &Value, completed: bool) -> Vec<Out> {
        let Some(item) = v.get("item") else {
            return Vec::new();
        };
        let kind = s(item, "type").unwrap_or_default();
        if TOOL_ITEMS.contains(&kind) {
            let mut out = self.call(item);
            if completed && let Some(id) = s(item, "id") {
                out.push(self.root(EventKind::ToolResult {
                    id: id.to_string(),
                    ok: tool_ok(item),
                }));
            }
            return out;
        }
        if !completed {
            return Vec::new();
        }
        match kind {
            "agent_message" => {
                let text = s(item, "text").unwrap_or_default();
                if text.is_empty() {
                    return Vec::new();
                }
                self.last_message = Some(text.to_string());
                vec![self.root(EventKind::Message {
                    role: Role::Assistant,
                    text: truncate(text, TEXT_MAX),
                })]
            }
            "error" => self.error(s(item, "message")),
            _ => Vec::new(), // reasoning, todo_list, …
        }
    }

    fn error(&self, message: Option<&str>) -> Vec<Out> {
        let message = message
            .filter(|m| !m.is_empty())
            .unwrap_or("codex reported an error");
        vec![self.root(EventKind::Error {
            message: truncate(message, TEXT_MAX),
        })]
    }

    fn thread_started(&mut self, v: &Value) -> Vec<Out> {
        if let Some(id) = s(v, "thread_id") {
            self.thread_id.get_or_insert_with(|| id.to_string());
        }
        if self.started {
            return Vec::new();
        }
        self.started = true;
        vec![self.root(EventKind::Started {
            cwd: self.ctx.cwd.clone(),
            model: None,
            task: self.ctx.task.clone(),
        })]
    }
}

impl StreamParser for CodexParser {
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
                    message: "codex printed a line that is not JSON (ignored)".into(),
                })];
            }
        };
        match s(&v, "type") {
            Some("thread.started") => self.thread_started(&v),
            Some("item.started") => self.item(&v, false),
            Some("item.completed") => self.item(&v, true),
            Some("turn.completed") => {
                if let Some(u) = v.get("usage") {
                    self.stream_usage
                        .get_or_insert_with(Tokens::default)
                        .add(Tokens::from_json(u));
                }
                Vec::new()
            }
            Some("turn.failed") => self.error(v.get("error").and_then(|e| s(e, "message"))),
            Some("error") => self.error(s(&v, "message")),
            _ => Vec::new(), // turn.started, item.updated, unknown
        }
    }

    fn finish(&mut self) -> Vec<Out> {
        let mut out = self.log_plans();
        let model = self.log.model.clone();
        // The session log's total covers the whole thread. After a resume it would count earlier
        // turns again, so a later turn that ended without reporting its own usage records none.
        let from_log = if self.continuation {
            None
        } else {
            self.log.total
        };
        let tokens = self.stream_usage.or(from_log);
        if let Some(t) = tokens {
            out.push(self.root(EventKind::Usage(t.usage(model))));
        }
        let summary = self.last_message.take().map(|m| truncate(&m, TEXT_MAX));
        out.push(self.root(EventKind::Finished { summary }));
        out
    }

    fn log_key(&self) -> Option<String> {
        self.thread_id.clone()
    }

    fn resume_id(&self) -> Option<String> {
        self.thread_id.clone().filter(|id| crate::is_uuid(id))
    }

    fn set_continuation(&mut self) {
        self.continuation = true;
    }

    fn feed_log(&mut self, line: &str) {
        self.log.feed(line);
    }
}
