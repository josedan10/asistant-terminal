//! Agent Client Protocol (ACP) client over stdio: JSON-RPC 2.0, one message per line, both ways.
//!
//! Rook is the client: `initialize` → (`authenticate` with a cached login, if offered) →
//! `session/new` → one `session/prompt`, then stdin is closed. (In a live conversation stdin stays
//! open: each turn's end is reported, and [`StreamParser::send_prompt`] sends the next prompt.) Meanwhile the agent streams
//! `session/update` notifications and may call `session/request_permission`, which becomes a
//! [`PermissionAsk`] that `rookd` settles. Rook offers no file system or terminal to the agent;
//! any other agent request is answered with "method not found".
//!
//! Grok Build (`grok agent stdio`, spike notes in `docs/spikes/grok.md`) is the reference. Its
//! `_x.ai/session_notification` extensions add what plain ACP lacks:
//! - `subagent_spawned` / `subagent_finished`: the agent tree. A subagent's own updates arrive
//!   with its `child_session_id` as `sessionId`; Rook makes it a child session.
//! - `turn_completed` on the root session: tokens for the whole turn, subagents included, with
//!   the cost in ticks (10^10 per USD). `response_completed` per model call is the fallback.

use std::collections::{HashMap, HashSet};

use rook_protocol::{EventKind, Risk, Role, SessionState, UsageEvent, UsageSource};
use serde_json::{Value, json};

use crate::mcp::{McpServer, acp_servers};
use crate::{Context, Out, PermissionAsk, SUMMARY_MAX, StreamParser, TEXT_MAX, truncate};

/// The ACP protocol version Rook speaks.
pub const PROTOCOL_VERSION: u64 = 1;
/// Grok reports cost in ticks: 10^10 per USD (`total_cost_usd` 0.037864 = 378,640,000 ticks).
pub const TICKS_PER_USD: f64 = 1e10;
/// Login methods Rook may use: a login the user already made with the agent's own CLI. API-key
/// methods would need a secret in the agent's environment, which Rook never puts there.
pub const CACHED_AUTH: &[&str] = &["cached_token"];

/// `grok` in ACP mode. `--no-auto-update` is xAI's advice for automation.
pub fn grok_argv(program: &str) -> Vec<String> {
    [program, "--no-auto-update", "agent", "stdio"]
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Initialize,
    Authenticate,
    NewSession,
    Prompt,
}

#[derive(Default, Clone, Copy, Debug)]
struct Tokens {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    reasoning: u64,
}

pub struct AcpClient {
    ctx: Context,
    prompt: String,
    next_id: u64,
    calls: HashMap<u64, Call>,
    outgoing: Vec<String>,
    asks: Vec<PermissionAsk>,
    greeted: bool,
    done: bool,
    /// The agent's id for the root session.
    root: Option<String>,
    model: Option<String>,
    /// The agent's child session id → the Rook child session id.
    children: HashMap<String, String>,
    finished_children: HashSet<String>,
    /// Message chunks per Rook session, flushed as one Message.
    text: HashMap<String, String>,
    /// Rook session ids in the order their text started (deterministic flushing).
    text_order: Vec<String>,
    last_root_message: Option<String>,
    tools: HashSet<String>,
    tool_results: HashSet<String>,
    /// Root `turn_completed` usage per model, summed across turns; cost in USD.
    turns: Vec<(String, Tokens, Option<f64>)>,
    /// Fallback: every `response_completed`, summed.
    responses: Option<Tokens>,
    reported_garbage: bool,
    /// MCP servers offered in `session/new`.
    mcp_servers: Vec<McpServer>,
    /// The agent accepts HTTP MCP servers (`mcpCapabilities.http`).
    mcp_http: bool,
    /// A live conversation: a finished turn waits for the next prompt instead of ending the input.
    conversation: bool,
    /// A turn of the live conversation ended (taken by [`StreamParser::turn_done`]).
    turn_ended: bool,
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn n(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// A one-line description of a tool call: the path, command or pattern, never file contents.
fn summary(input: Option<&Value>) -> String {
    const KEYS: [&str; 8] = [
        "command",
        "file_path",
        "pattern",
        "path",
        "url",
        "query",
        "description",
        "title",
    ];
    let text = input
        .and_then(|i| KEYS.iter().find_map(|k| s(i, k)))
        .unwrap_or_default()
        .replace('\n', " ");
    truncate(&text, SUMMARY_MAX)
}

/// The tool's name: Grok's `x.ai/tool` metadata, else the ACP title.
fn tool_name(call: &Value) -> String {
    call.get("_meta")
        .and_then(|m| m.get("x.ai/tool"))
        .and_then(|t| s(t, "name"))
        .or_else(|| s(call, "title"))
        .unwrap_or("tool")
        .to_string()
}

/// Reading and searching are low risk; anything that writes, runs or delegates is high.
fn risk(call: &Value) -> Risk {
    let meta = call.get("_meta").and_then(|m| m.get("x.ai/tool"));
    if let Some(read_only) = meta
        .and_then(|t| t.get("read_only"))
        .and_then(Value::as_bool)
    {
        return if read_only { Risk::Low } else { Risk::High };
    }
    match s(call, "kind") {
        Some("read" | "search" | "fetch" | "think") => Risk::Low,
        _ => Risk::High,
    }
}

impl AcpClient {
    pub fn new(ctx: Context, prompt: impl Into<String>) -> Self {
        Self {
            ctx,
            prompt: prompt.into(),
            next_id: 1,
            calls: HashMap::new(),
            outgoing: Vec::new(),
            asks: Vec::new(),
            greeted: false,
            done: false,
            root: None,
            model: None,
            children: HashMap::new(),
            finished_children: HashSet::new(),
            text: HashMap::new(),
            text_order: Vec::new(),
            last_root_message: None,
            tools: HashSet::new(),
            tool_results: HashSet::new(),
            turns: Vec::new(),
            responses: None,
            reported_garbage: false,
            mcp_servers: Vec::new(),
            mcp_http: false,
            conversation: false,
            turn_ended: false,
        }
    }

    /// Keep the agent running between turns, so more prompts can follow.
    pub fn with_conversation(mut self, on: bool) -> Self {
        self.conversation = on;
        self
    }

    /// Offer these MCP servers to the agent's session.
    pub fn with_mcp_servers(mut self, servers: Vec<McpServer>) -> Self {
        self.mcp_servers = servers;
        self
    }

    fn out(&self, session: &str, kind: EventKind) -> Out {
        let parent_id = (session != self.ctx.session_id).then(|| self.ctx.session_id.clone());
        Out {
            session_id: session.to_string(),
            parent_id,
            kind,
        }
    }

    fn root_out(&self, kind: EventKind) -> Out {
        self.out(&self.ctx.session_id.clone(), kind)
    }

    fn request(&mut self, call: Call, method: &str, params: Value) {
        let id = self.next_id;
        self.next_id += 1;
        self.calls.insert(id, call);
        self.outgoing.push(
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string(),
        );
    }

    fn finish_input(&mut self) {
        self.done = true;
    }

    /// The Rook session an agent session id belongs to (unknown ids go to the root).
    fn route(&self, agent_session: Option<&str>) -> String {
        agent_session
            .and_then(|sid| self.children.get(sid))
            .cloned()
            .unwrap_or_else(|| self.ctx.session_id.clone())
    }

    fn flush_text(&mut self, session: &str) -> Vec<Out> {
        let Some(text) = self.text.remove(session) else {
            return Vec::new();
        };
        self.text_order.retain(|s| s != session);
        let text = text.trim().to_string();
        if text.is_empty() {
            return Vec::new();
        }
        if session == self.ctx.session_id {
            self.last_root_message = Some(text.clone());
        }
        vec![self.out(
            session,
            EventKind::Message {
                role: Role::Assistant,
                text: truncate(&text, TEXT_MAX),
            },
        )]
    }

    fn flush_all_text(&mut self) -> Vec<Out> {
        let order = std::mem::take(&mut self.text_order);
        order.iter().flat_map(|s| self.flush_text(s)).collect()
    }

    fn error(&mut self, message: String) -> Vec<Out> {
        vec![self.root_out(EventKind::Error {
            message: truncate(&message, TEXT_MAX),
        })]
    }

    fn response(&mut self, v: &Value) -> Vec<Out> {
        let Some(call) = v
            .get("id")
            .and_then(Value::as_u64)
            .and_then(|id| self.calls.remove(&id))
        else {
            return Vec::new();
        };
        if let Some(err) = v.get("error") {
            let msg = s(err, "message").unwrap_or("error");
            self.finish_input();
            let mut out = self.flush_all_text();
            out.extend(self.error(format!("acp {call:?} failed: {msg}")));
            return out;
        }
        let result = v.get("result").cloned().unwrap_or(Value::Null);
        match call {
            Call::Initialize => {
                self.mcp_http = result
                    .pointer("/agentCapabilities/mcpCapabilities/http")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let offered: Vec<&str> = result
                    .get("authMethods")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|m| s(m, "id"))
                    .collect();
                match offered.iter().find(|m| CACHED_AUTH.contains(m)) {
                    Some(m) => {
                        let m = (*m).to_string();
                        self.request(Call::Authenticate, "authenticate", json!({ "methodId": m }));
                    }
                    None => self.new_session(),
                }
                Vec::new()
            }
            Call::Authenticate => {
                self.new_session();
                Vec::new()
            }
            Call::NewSession => {
                let Some(sid) = s(&result, "sessionId") else {
                    self.finish_input();
                    return self.error("acp session/new returned no sessionId".into());
                };
                self.root = Some(sid.to_string());
                self.model = result
                    .get("models")
                    .and_then(|m| s(m, "currentModelId"))
                    .map(String::from);
                self.request(
                    Call::Prompt,
                    "session/prompt",
                    json!({
                        "sessionId": sid,
                        "prompt": [{ "type": "text", "text": self.prompt }],
                    }),
                );
                vec![self.root_out(EventKind::Started {
                    cwd: self.ctx.cwd.clone(),
                    model: self.model.clone(),
                    task: self.ctx.task.clone(),
                })]
            }
            Call::Prompt => {
                let ended_well = matches!(s(&result, "stopReason"), Some("end_turn") | None);
                let mut out = self.flush_all_text();
                if let Some(reason) = s(&result, "stopReason").filter(|_| !ended_well) {
                    out.extend(self.error(format!("turn ended: {reason}")));
                }
                if self.conversation && ended_well {
                    // This turn's usage is reported now (not at the very end), then forgotten, so
                    // every turn adds its own and nothing is counted twice.
                    out.extend(self.usage());
                    self.turns.clear();
                    self.responses = None;
                    self.turn_ended = true;
                } else {
                    self.finish_input();
                }
                out
            }
        }
    }

    fn new_session(&mut self) {
        self.request(
            Call::NewSession,
            "session/new",
            json!({
                "cwd": self.ctx.cwd,
                "mcpServers": acp_servers(&self.mcp_servers, self.mcp_http),
            }),
        );
    }

    /// An agent → client request: permissions become asks; nothing else is offered.
    fn agent_request(&mut self, v: &Value) -> Vec<Out> {
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        let reply =
            |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string();
        if s(v, "method") != Some("session/request_permission") {
            self.outgoing.push(
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": "method not found" },
                })
                .to_string(),
            );
            return Vec::new();
        }
        let params = v.get("params").cloned().unwrap_or(Value::Null);
        let call = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let session = self.route(s(&params, "sessionId"));
        let option = |kind: &str| {
            params
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|o| s(o, "kind") == Some(kind))
                .and_then(|o| s(o, "optionId"))
                .map(String::from)
        };
        let selected = |option_id: String| {
            reply(json!({ "outcome": { "outcome": "selected", "optionId": option_id } }))
        };
        // Never "allow always": that would change the agent's own settings behind the inbox.
        let allow = option("allow_once").map(selected);
        let deny = option("reject_once")
            .map(selected)
            .unwrap_or_else(|| reply(json!({ "outcome": { "outcome": "cancelled" } })));
        let tool = tool_name(&call);
        let detail = summary(call.get("rawInput"));
        let label = s(&call, "title").filter(|t| *t != tool).unwrap_or(&detail);
        let action = if label.is_empty() {
            tool.clone()
        } else {
            truncate(
                &format!("{tool}: {}", label.replace('\n', " ")),
                SUMMARY_MAX,
            )
        };
        let ask_id = s(&call, "toolCallId")
            .map(String::from)
            .unwrap_or_else(|| format!("permission-{id}"));
        let parent_id = (session != self.ctx.session_id).then(|| self.ctx.session_id.clone());
        self.asks.push(PermissionAsk {
            id: ask_id,
            session_id: session,
            parent_id,
            tool,
            action,
            risk: risk(&call),
            allow,
            deny,
        });
        Vec::new()
    }

    fn tool_call(&mut self, session: &str, u: &Value) -> Vec<Out> {
        let Some(id) = s(u, "toolCallId").map(String::from) else {
            return Vec::new();
        };
        let mut out = self.flush_text(session);
        if self.tools.insert(id.clone()) {
            out.push(self.out(
                session,
                EventKind::ToolCall {
                    id: id.clone(),
                    name: crate::tool_display_name(&tool_name(u)),
                    summary: summary(u.get("rawInput")),
                },
            ));
        }
        let ok = match s(u, "status") {
            Some("completed") => true,
            Some("failed") => false,
            _ => return out,
        };
        if self.tool_results.insert(id.clone()) {
            out.push(self.out(session, EventKind::ToolResult { id, ok }));
        }
        out
    }

    fn update(&mut self, params: &Value) -> Vec<Out> {
        let session = self.route(s(params, "sessionId"));
        let Some(u) = params.get("update") else {
            return Vec::new();
        };
        match s(u, "sessionUpdate") {
            Some("agent_message_chunk") => {
                if let Some(t) = u.get("content").filter(|c| s(c, "type") == Some("text")) {
                    let chunk = s(t, "text").unwrap_or_default();
                    if !self.text.contains_key(&session) {
                        self.text_order.push(session.clone());
                    }
                    let buf = self.text.entry(session).or_default();
                    // Bounded: a runaway message can't grow memory past the kept size.
                    if buf.len() < TEXT_MAX {
                        buf.push_str(chunk);
                    }
                }
                Vec::new()
            }
            Some("tool_call" | "tool_call_update") => self.tool_call(&session, u),
            _ => Vec::new(), // thoughts, echoed user text, commands, plans, titles
        }
    }

    fn xai(&mut self, params: &Value) -> Vec<Out> {
        let agent_session = s(params, "sessionId");
        let Some(u) = params.get("update") else {
            return Vec::new();
        };
        match s(u, "sessionUpdate") {
            Some("subagent_spawned") => {
                let Some(child) = s(u, "child_session_id").or_else(|| s(u, "subagent_id")) else {
                    return Vec::new();
                };
                if self.children.contains_key(child) {
                    return Vec::new();
                }
                let id = format!("{}:{child}", self.ctx.session_id);
                self.children.insert(child.to_string(), id.clone());
                let task = s(u, "description").unwrap_or("subagent").to_string();
                vec![
                    self.root_out(EventKind::SubagentSpawned {
                        child_id: id.clone(),
                        task: task.clone(),
                    }),
                    self.out(
                        &id,
                        EventKind::Started {
                            cwd: self.ctx.cwd.clone(),
                            model: s(u, "model").map(String::from),
                            task: Some(task),
                        },
                    ),
                    self.out(
                        &id,
                        EventKind::State {
                            state: SessionState::Running,
                        },
                    ),
                ]
            }
            Some("subagent_finished") => {
                let Some(id) = s(u, "child_session_id")
                    .or_else(|| s(u, "subagent_id"))
                    .and_then(|c| self.children.get(c))
                    .cloned()
                else {
                    return Vec::new();
                };
                if !self.finished_children.insert(id.clone()) {
                    return Vec::new();
                }
                let state = if s(u, "status") == Some("completed") {
                    SessionState::Done
                } else {
                    SessionState::Failed
                };
                let mut out = self.flush_text(&id);
                out.push(self.out(&id, EventKind::State { state }));
                out
            }
            Some("turn_completed")
                if agent_session.is_some() && agent_session == self.root.as_deref() =>
            {
                let Some(usage) = u.get("usage") else {
                    return Vec::new();
                };
                let per_model: Vec<(String, Value)> =
                    match usage.get("modelUsage").and_then(Value::as_object) {
                        Some(m) if !m.is_empty() => {
                            m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                        }
                        _ => vec![(self.model.clone().unwrap_or_default(), usage.clone())],
                    };
                for (model, m) in per_model {
                    let t = Tokens {
                        // turn totals count cached input inside inputTokens
                        input: n(&m, "inputTokens").saturating_sub(n(&m, "cachedReadTokens")),
                        output: n(&m, "outputTokens"),
                        cache_read: n(&m, "cachedReadTokens"),
                        cache_write: n(&m, "cacheCreationTokens"),
                        reasoning: n(&m, "reasoningTokens"),
                    };
                    let cost = m
                        .get("costUsdTicks")
                        .and_then(Value::as_u64)
                        .map(|ticks| ticks as f64 / TICKS_PER_USD);
                    self.turns.push((model, t, cost));
                }
                Vec::new()
            }
            Some("response_completed") => {
                if let Some(usage) = u.get("usage") {
                    let r = self.responses.get_or_insert_with(Tokens::default);
                    r.input += n(usage, "input_tokens");
                    r.output += n(usage, "output_tokens");
                    r.cache_read += n(usage, "cache_read_input_tokens");
                    r.cache_write += n(usage, "cache_creation_input_tokens");
                    r.reasoning += n(usage, "reasoning_tokens");
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn usage(&self) -> Vec<Out> {
        let event = |model: Option<String>, t: Tokens, cost: Option<f64>| UsageEvent {
            model: model.filter(|m| !m.is_empty()),
            input_tokens: t.input,
            output_tokens: t.output,
            cache_read_tokens: Some(t.cache_read),
            cache_write_tokens: Some(t.cache_write),
            reasoning_tokens: Some(t.reasoning),
            cost_usd: cost,
            cost_source: cost.map(|_| UsageSource::Reported),
        };
        if !self.turns.is_empty() {
            // Sum turns per model (one prompt is one turn today; resumes would add more).
            let mut per: Vec<(String, Tokens, Option<f64>)> = Vec::new();
            for (model, t, cost) in &self.turns {
                match per.iter_mut().find(|(m, _, _)| m == model) {
                    Some((_, acc, c)) => {
                        acc.input += t.input;
                        acc.output += t.output;
                        acc.cache_read += t.cache_read;
                        acc.cache_write += t.cache_write;
                        acc.reasoning += t.reasoning;
                        *c = match (*c, cost) {
                            (Some(a), Some(b)) => Some(a + b),
                            _ => None,
                        };
                    }
                    None => per.push((model.clone(), *t, *cost)),
                }
            }
            return per
                .into_iter()
                .map(|(m, t, c)| self.root_out(EventKind::Usage(event(Some(m), t, c))))
                .collect();
        }
        self.responses
            .map(|t| self.root_out(EventKind::Usage(event(self.model.clone(), t, None))))
            .into_iter()
            .collect()
    }
}

impl StreamParser for AcpClient {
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
                return self
                    .error("the agent printed a line that is not JSON-RPC (ignored)".into());
            }
        };
        let method = s(&v, "method");
        match (method, v.get("id")) {
            (None, Some(_)) => self.response(&v),
            (Some(_), Some(_)) => self.agent_request(&v),
            (Some("session/update"), None) => self.update(v.get("params").unwrap_or(&Value::Null)),
            (Some("_x.ai/session_notification"), None) => {
                self.xai(v.get("params").unwrap_or(&Value::Null))
            }
            _ => Vec::new(),
        }
    }

    fn finish(&mut self) -> Vec<Out> {
        let mut out = self.flush_all_text();
        out.extend(self.usage());
        let summary = self.last_root_message.take();
        out.push(self.root_out(EventKind::Finished { summary }));
        out
    }

    fn outgoing(&mut self) -> Vec<String> {
        if !self.greeted {
            self.greeted = true;
            self.request(
                Call::Initialize,
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false,
                    },
                }),
            );
        }
        std::mem::take(&mut self.outgoing)
    }

    fn asks(&mut self) -> Vec<PermissionAsk> {
        std::mem::take(&mut self.asks)
    }

    fn input_done(&self) -> bool {
        self.done
    }

    fn turn_done(&mut self) -> bool {
        std::mem::take(&mut self.turn_ended)
    }

    fn send_prompt(&mut self, text: &str) -> bool {
        let Some(root) = self
            .root
            .clone()
            .filter(|_| self.conversation && !self.done)
        else {
            return false;
        };
        self.request(
            Call::Prompt,
            "session/prompt",
            json!({ "sessionId": root, "prompt": [{ "type": "text", "text": text }] }),
        );
        true
    }
}
