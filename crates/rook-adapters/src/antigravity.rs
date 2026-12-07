//! Antigravity (`agy`) in print mode: NDJSON on stdout, one event per line. The schema, the
//! approval modes and the subagent tree are in `docs/spikes/antigravity.md`; the fixtures under
//! `fixtures/antigravity/` are real runs.
//!
//! Print mode has no channel for answering permission requests, so Rook never leaves the mode to
//! the agent's default (which edited files without asking in the spike). A read-only run gets
//! `--mode plan`; a run that may write gets `--mode accept-edits --sandbox`, with the terminal
//! restricted. Gemini models are reached through this agent: Gemini CLI does not serve personal
//! Google accounts.

use std::collections::{BTreeMap, HashMap};

use rook_protocol::{EventKind, Role, SessionState, UsageEvent};
use serde_json::Value;

use crate::codex::Sandbox;
use crate::{Context, Out, SUMMARY_MAX, StreamParser, TEXT_MAX, is_uuid, truncate};

/// The program name; `agy` lives in `~/.gemini/bin` after the Antigravity installer.
pub const PROGRAM: &str = "agy";

/// The command line for one print-mode run.
pub fn argv(program: &str, prompt: &str, model: Option<&str>, sandbox: Sandbox) -> Vec<String> {
    let mut v: Vec<String> = [
        program,
        "-p",
        prompt,
        "--output-format",
        "stream-json",
        "--disable-slash-commands",
        "--mode",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    match sandbox {
        Sandbox::ReadOnly => v.push("plan".into()),
        Sandbox::WorkspaceWrite => {
            v.push("accept-edits".into());
            v.push("--sandbox".into());
        }
    }
    if let Some(m) = model {
        v.push("--model".into());
        v.push(m.into());
    }
    v
}

/// The command line that continues a conversation: its prompt replaced, `--conversation <id>`
/// added. `None` unless the id is a UUID, since it ends up on the command line.
pub fn resume_argv(argv: &[String], conversation: &str, prompt: &str) -> Option<Vec<String>> {
    if !is_uuid(conversation) {
        return None;
    }
    let mut v = argv.to_vec();
    if let Some(slot) = v
        .iter()
        .position(|a| a == "-p")
        .and_then(|i| v.get_mut(i + 1))
    {
        *slot = prompt.to_string();
    }
    while let Some(at) = v.iter().position(|a| a == "--conversation") {
        let end = (at + 2).min(v.len());
        v.drain(at..end);
    }
    v.push("--conversation".into());
    v.push(conversation.into());
    Some(v)
}

/// Tokens one step or the whole run reported.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Tokens {
    input: u64,
    output: u64,
    cache_read: u64,
    reasoning: u64,
}

impl Tokens {
    fn of(u: &Value) -> Self {
        let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        Tokens {
            input: n("input_tokens"),
            output: n("output_tokens"),
            cache_read: n("cache_read_tokens"),
            reasoning: n("thinking_tokens"),
        }
    }

    fn add(&mut self, o: Tokens) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.reasoning += o.reasoning;
    }
}

pub struct AntigravityParser {
    ctx: Context,
    started: bool,
    /// Antigravity's conversation id, from `init`; a later turn resumes it.
    conversation: Option<String>,
    /// Text of each agent response step, by step index, until the step is done.
    text: BTreeMap<u64, String>,
    /// Subagent child session ids, by the step index that spawned them.
    children: HashMap<u64, Vec<String>>,
    /// Usage of the steps that finished (used only if the run never reported a result).
    steps: Tokens,
    result: Option<Value>,
    reported_garbage: bool,
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

impl AntigravityParser {
    pub fn new(ctx: Context) -> Self {
        Self {
            ctx,
            started: false,
            conversation: None,
            text: BTreeMap::new(),
            children: HashMap::new(),
            steps: Tokens::default(),
            result: None,
            reported_garbage: false,
        }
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

    fn init(&mut self, v: &Value) -> Vec<Out> {
        if let Some(id) = s(v, "conversation_id").filter(|id| is_uuid(id)) {
            self.conversation = Some(id.to_string());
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

    fn step(&mut self, u: &Value) -> Vec<Out> {
        let index = u.get("step_index").and_then(Value::as_u64).unwrap_or(0);
        let state = s(u, "state").unwrap_or_default();
        let done = state == "DONE";
        match s(u, "step_type") {
            Some("agent_response") => {
                if let Some(delta) = s(u, "text_delta") {
                    self.text.entry(index).or_default().push_str(delta);
                }
                if !done {
                    return Vec::new();
                }
                if let Some(usage) = u.get("usage") {
                    self.steps.add(Tokens::of(usage));
                }
                let text = self.text.remove(&index).unwrap_or_default();
                if text.trim().is_empty() {
                    return Vec::new();
                }
                vec![self.root(EventKind::Message {
                    role: Role::Assistant,
                    text: truncate(text.trim_end(), TEXT_MAX),
                })]
            }
            Some("subagent") => self.subagents(u, index, done),
            // The user's own prompt, and system notices, carry nothing to show.
            _ => Vec::new(),
        }
    }

    /// A subagent step: each subagent it names is a child session, running until the step is done.
    fn subagents(&mut self, u: &Value, index: u64, done: bool) -> Vec<Out> {
        let subs = u
            .get("subagent_info")
            .and_then(|i| i.get("subagents"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if done {
            let ids = self.children.remove(&index).unwrap_or_default();
            return ids
                .into_iter()
                .map(|id| {
                    self.child(
                        &id,
                        EventKind::State {
                            state: SessionState::Done,
                        },
                    )
                })
                .collect();
        }
        if self.children.contains_key(&index) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut ids = Vec::new();
        for (n, sub) in subs.iter().enumerate() {
            let id = format!("{}:{index}-{n}", self.ctx.session_id);
            let kind = s(sub, "type_name").unwrap_or("subagent");
            let role = s(sub, "role").unwrap_or_default();
            let task = if role.is_empty() {
                kind.to_string()
            } else {
                format!("{kind}: {role}")
            };
            out.push(self.root(EventKind::SubagentSpawned {
                child_id: id.clone(),
                task: task.clone(),
            }));
            out.push(self.child(
                &id,
                EventKind::Started {
                    cwd: self.ctx.cwd.clone(),
                    model: None,
                    task: Some(task),
                },
            ));
            if let Some(prompt) = s(sub, "initial_prompt").filter(|p| !p.trim().is_empty()) {
                out.push(self.child(
                    &id,
                    EventKind::Message {
                        role: Role::User,
                        text: truncate(prompt, TEXT_MAX),
                    },
                ));
            }
            out.push(self.child(
                &id,
                EventKind::State {
                    state: SessionState::Running,
                },
            ));
            ids.push(id);
        }
        self.children.insert(index, ids);
        out
    }

    fn result(&mut self, r: &Value) -> Vec<Out> {
        self.result = Some(r.clone());
        // A failed or interrupted run says why; a successful one has no error to report.
        match s(r, "error").filter(|e| !e.is_empty()) {
            Some(message) => vec![self.root(EventKind::Error {
                message: truncate(message, SUMMARY_MAX),
            })],
            None => Vec::new(),
        }
    }

    fn usage(&self) -> Vec<Out> {
        let total = match self.result.as_ref().and_then(|r| r.get("usage")) {
            Some(u) => Tokens::of(u),
            // No result (crash, kill): the steps that finished are what is known.
            None => self.steps,
        };
        if total == Tokens::default() {
            return Vec::new();
        }
        vec![self.root(EventKind::Usage(UsageEvent {
            model: None,
            input_tokens: total.input,
            output_tokens: total.output,
            cache_read_tokens: Some(total.cache_read),
            cache_write_tokens: None,
            reasoning_tokens: Some(total.reasoning),
            cost_usd: None,
            cost_source: None,
        }))]
    }
}

impl StreamParser for AntigravityParser {
    fn resume_id(&self) -> Option<String> {
        self.conversation.clone()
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
                    message: "agy printed a line that is not JSON (ignored)".into(),
                })];
            }
        };
        match s(&v, "event") {
            Some("init") => self.init(&v),
            Some("step_update") => match v.get("step_update") {
                Some(u) => self.step(u),
                None => Vec::new(),
            },
            Some("result") => match v.get("result") {
                Some(r) => self.result(r),
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn finish(&mut self) -> Vec<Out> {
        let mut out = self.usage();
        let summary = self
            .result
            .as_ref()
            .and_then(|r| s(r, "response"))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| truncate(t, SUMMARY_MAX));
        out.push(self.root(EventKind::Finished { summary }));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASIC: &str = include_str!("../fixtures/antigravity/basic-with-subagent.jsonl");
    const CANCEL: &str = include_str!("../fixtures/antigravity/cancel-sigint.jsonl");

    fn ctx() -> Context {
        Context {
            session_id: "s1".into(),
            cwd: "/repo".into(),
            task: None,
            now_ms: || 0,
        }
    }

    fn run(fixture: &str) -> Vec<Out> {
        let mut p = AntigravityParser::new(ctx());
        let mut out: Vec<Out> = fixture.lines().flat_map(|l| p.feed(l)).collect();
        out.extend(p.finish());
        out
    }

    fn kinds(out: &[Out]) -> Vec<&EventKind> {
        out.iter().map(|o| &o.kind).collect()
    }

    #[test]
    fn a_run_shows_its_subagent_its_answer_and_its_usage() {
        let out = run(BASIC);
        assert!(matches!(kinds(&out)[0], EventKind::Started { cwd, .. } if cwd == "/repo"));
        let spawned = out
            .iter()
            .find_map(|o| match &o.kind {
                EventKind::SubagentSpawned { child_id, task } => Some((child_id, task)),
                _ => None,
            })
            .expect("a subagent");
        assert_eq!(spawned.1, "research: README Reader");
        let child = out
            .iter()
            .find(|o| &o.session_id == spawned.0)
            .expect("the child session has events");
        assert_eq!(child.parent_id.as_deref(), Some("s1"));
        assert!(out.iter().any(|o| {
            o.session_id == *spawned.0
                && matches!(
                    o.kind,
                    EventKind::State {
                        state: SessionState::Done
                    }
                )
        }));
        assert!(out.iter().any(|o| matches!(
            &o.kind,
            EventKind::Message { role: Role::Assistant, text } if text == "Sample project for Rook agent spikes."
        )));
        let usage = out
            .iter()
            .find_map(|o| match &o.kind {
                EventKind::Usage(u) => Some(u),
                _ => None,
            })
            .expect("usage");
        assert_eq!((usage.input_tokens, usage.output_tokens), (25_480, 1_980));
        assert_eq!(usage.reasoning_tokens, Some(1_775));
        assert_eq!(
            usage.cost_usd, None,
            "the stream has no price; the store estimates it"
        );
        assert!(matches!(
            out.last().map(|o| &o.kind),
            Some(EventKind::Finished { summary: Some(s) }) if s == "Sample project for Rook agent spikes."
        ));
    }

    #[test]
    fn an_interrupted_run_reports_the_error_and_the_usage_it_spent() {
        let out = run(CANCEL);
        assert!(
            out.iter().any(
                |o| matches!(&o.kind, EventKind::Error { message } if message == "interrupted")
            )
        );
        assert!(out.iter().any(|o| matches!(
            &o.kind,
            EventKind::Usage(u) if u.input_tokens == 21_110
        )));
        assert!(matches!(
            out.last().map(|o| &o.kind),
            Some(EventKind::Finished { .. })
        ));
    }

    #[test]
    fn the_conversation_id_is_kept_for_a_later_turn() {
        let mut p = AntigravityParser::new(ctx());
        assert_eq!(p.resume_id(), None);
        for line in BASIC.lines() {
            p.feed(line);
        }
        assert_eq!(
            p.resume_id().as_deref(),
            Some("caff8fac-24c2-47f1-a5cc-998777f238f0")
        );
    }

    #[test]
    fn a_line_that_is_not_json_is_reported_once() {
        let mut p = AntigravityParser::new(ctx());
        assert_eq!(p.feed("not json").len(), 1);
        assert!(p.feed("still not json").is_empty());
    }

    #[test]
    fn a_read_only_run_is_in_plan_mode_and_a_writing_one_is_sandboxed() {
        let ro = argv("agy", "look", Some("gemini-4-neon-high"), Sandbox::ReadOnly);
        assert!(ro.windows(2).any(|w| w == ["--mode", "plan"]));
        assert!(!ro.iter().any(|a| a == "--sandbox"));
        assert!(
            !ro.iter()
                .any(|a| a.contains("dangerously") || a == "--yolo")
        );
        let rw = argv("agy", "change", None, Sandbox::WorkspaceWrite);
        assert!(rw.windows(2).any(|w| w == ["--mode", "accept-edits"]));
        assert!(rw.iter().any(|a| a == "--sandbox"));
        assert!(!rw.iter().any(|a| a == "--model"));
        assert_eq!(rw[1..3], ["-p".to_string(), "change".to_string()]);
    }

    #[test]
    fn a_resumed_turn_replaces_the_prompt_and_needs_a_uuid() {
        let first = argv("agy", "first", Some("m"), Sandbox::ReadOnly);
        let id = "caff8fac-24c2-47f1-a5cc-998777f238f0";
        let next = resume_argv(&first, id, "second").unwrap();
        assert_eq!(next[2], "second");
        assert_eq!(next.iter().filter(|a| *a == "--conversation").count(), 1);
        assert_eq!(&next[next.len() - 2..], ["--conversation", id]);
        assert_eq!(resume_argv(&first, "--yolo", "x"), None);
    }
}
