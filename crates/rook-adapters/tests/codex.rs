//! The Codex parser against the recorded Phase 0 streams and session logs (spec 2B, R5–R7).

use std::path::Path;

use rook_adapters::codex::{CodexParser, Sandbox, argv};
use rook_adapters::{Context, Out, StreamParser};
use rook_protocol::{EventKind, PlanWindow, Provider, Role, UsageEvent, UsageSource, Validate};

/// 2026-11-28T00:00:00Z: before the fixtures' reset times, so plan windows keep them.
fn clock() -> u64 {
    1_795_824_000_000
}

fn ctx() -> Context {
    Context {
        session_id: "s1".into(),
        cwd: "/work".into(),
        task: Some("t".into()),
        now_ms: clock,
    }
}

fn lines(name: &str) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/codex")
        .join(format!("{name}.jsonl"));
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

/// Feed a stream, then (as rookd does after EOF) its session log, then finish.
fn run_with_log(stream: &[String], log: Option<&[String]>) -> Vec<Out> {
    let mut p = CodexParser::new(ctx());
    let mut out: Vec<Out> = stream.iter().flat_map(|l| p.feed(l)).collect();
    if let Some(log) = log {
        assert!(
            p.log_key().is_some(),
            "a log is only read for a known thread"
        );
        for l in log {
            p.feed_log(l);
        }
    }
    out.extend(p.finish());
    out
}

fn run(name: &str) -> Vec<Out> {
    run_with_log(&lines(name), None)
}

fn kinds(out: &[Out]) -> Vec<&EventKind> {
    out.iter().map(|o| &o.kind).collect()
}

fn usage(out: &[Out]) -> Vec<&UsageEvent> {
    out.iter()
        .filter_map(|o| match &o.kind {
            EventKind::Usage(u) => Some(u),
            _ => None,
        })
        .collect()
}

fn every_event_is_valid(out: &[Out]) {
    for o in out {
        assert_eq!(o.session_id, "s1", "codex has no subagents in exec mode");
        let ev = rook_protocol::AgentEvent {
            session_id: o.session_id.clone(),
            parent_id: o.parent_id.clone(),
            agent: rook_protocol::AgentKind::Codex,
            ts: clock(),
            kind: o.kind.clone(),
        };
        ev.validate()
            .unwrap_or_else(|e| panic!("{e}: {:?}", o.kind));
    }
}

// R5: never danger-full-access; the prompt can't be read as a flag.
#[test]
fn argv_picks_the_sandbox_and_ends_options_before_the_prompt() {
    assert_eq!(
        argv("codex", "read it", None, Sandbox::default()),
        [
            "codex",
            "exec",
            "--json",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--",
            "read it"
        ]
    );
    let v = argv("codex", "fix", Some("gpt-x"), Sandbox::WorkspaceWrite);
    assert_eq!(
        &v[4..],
        [
            "--sandbox",
            "workspace-write",
            "--model",
            "gpt-x",
            "--",
            "fix"
        ]
    );
    assert_eq!(
        serde_json::to_string(&Sandbox::WorkspaceWrite).unwrap(),
        r#""workspace-write""#
    );
    assert!(serde_json::from_str::<Sandbox>(r#""danger-full-access""#).is_err());
}

// R6: thread → Started; command + MCP items → ToolCall/ToolResult; message; usage; finish.
#[test]
fn basic_tool_call_maps_items_usage_and_finish() {
    let out = run("basic-tool-call");
    every_event_is_valid(&out);
    let k = kinds(&out);
    assert!(
        matches!(k[0], EventKind::Started { cwd, model: None, task: Some(t) } if cwd == "/work" && t == "t"),
        "{:?}",
        k[0]
    );
    let calls: Vec<_> = k
        .iter()
        .filter_map(|e| match e {
            EventKind::ToolCall { id, name, summary } => {
                Some((id.as_str(), name.as_str(), summary.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("item_1", "shell", "/bin/zsh -lc 'head -n 1 README.md'"),
            (
                "item_2",
                "mcp__engram__mem_session_summary",
                "engram.mem_session_summary"
            ),
        ],
        "one call per item although each has a started and a completed line; no arguments"
    );
    for id in ["item_1", "item_2"] {
        assert!(
            k.iter()
                .any(|e| matches!(e, EventKind::ToolResult { id: i, ok: true } if i == id)),
            "{id}"
        );
    }
    assert!(k.iter().any(|e| matches!(e, EventKind::Message { role: Role::Assistant, text } if text == "Sample project for Rook agent spikes.")));
    assert!(
        k.iter()
            .any(|e| matches!(e, EventKind::Error { message } if message.contains("skills context budget"))),
        "error items are reported"
    );
    let u = usage(&out);
    assert_eq!(u.len(), 1);
    assert_eq!(u[0].model, None, "the stream has no model; the log adds it");
    assert_eq!(
        u[0].input_tokens,
        57_515 - 45_312,
        "cached input is counted apart"
    );
    assert_eq!(u[0].cache_read_tokens, Some(45_312));
    assert_eq!(u[0].output_tokens, 160);
    assert_eq!(u[0].cost_source, None, "estimated later by the store");
    assert!(matches!(
        k.last().unwrap(),
        EventKind::Finished { summary: Some(s) } if s == "Sample project for Rook agent spikes."
    ));
}

#[test]
fn failed_commands_and_tool_errors_are_not_ok() {
    let mut p = CodexParser::new(ctx());
    let failed = p.feed(r#"{"type":"item.completed","item":{"id":"i1","type":"command_execution","command":"false","exit_code":1,"status":"failed"}}"#);
    assert!(matches!(&failed[0].kind, EventKind::ToolCall { name, .. } if name == "shell"));
    assert!(matches!(
        &failed[1].kind,
        EventKind::ToolResult { ok: false, .. }
    ));
    let mcp = p.feed(r#"{"type":"item.completed","item":{"id":"i2","type":"mcp_tool_call","server":"s","tool":"t","arguments":{"secret":"x"},"error":{"message":"boom"},"status":"failed"}}"#);
    assert!(matches!(
        &mcp[1].kind,
        EventKind::ToolResult { ok: false, .. }
    ));
    let edit = p.feed(r#"{"type":"item.completed","item":{"id":"i3","type":"file_change","changes":[{"path":"a.rs","kind":"update"},{"path":"b.rs","kind":"add"}],"status":"completed"}}"#);
    assert!(
        matches!(&edit[0].kind, EventKind::ToolCall { name, summary, .. } if name == "edit" && summary == "a.rs, b.rs")
    );
    assert!(matches!(
        &edit[1].kind,
        EventKind::ToolResult { ok: true, .. }
    ));
    let turn = p.feed(r#"{"type":"turn.failed","error":{"message":"stream disconnected"}}"#);
    assert!(
        matches!(&turn[0].kind, EventKind::Error { message } if message == "stream disconnected")
    );
}

// R6: the read-only sandbox refuses the edit; the agent says so and the run still finishes.
#[test]
fn a_read_only_edit_attempt_finishes_with_the_agents_explanation() {
    let out = run("read-only-sandbox-edit");
    every_event_is_valid(&out);
    assert!(matches!(
        kinds(&out).last().unwrap(),
        EventKind::Finished { summary: Some(s) } if s.contains("read-only")
    ));
    assert_eq!(usage(&out)[0].reasoning_tokens, Some(12));
}

// R7: the log adds the model and the plan windows; the stream's usage stays authoritative.
#[test]
fn the_session_log_adds_model_and_plan_windows() {
    let log = lines("rollout-read-only-sandbox-edit");
    let out = run_with_log(&lines("read-only-sandbox-edit"), Some(&log));
    every_event_is_valid(&out);
    let u = usage(&out);
    assert_eq!(
        u.len(),
        1,
        "stream and log describe the same tokens: counted once"
    );
    assert_eq!(u[0].model.as_deref(), Some("gpt-6.2-astra"));
    assert_eq!(u[0].input_tokens, 57_434 - 46_336);

    let plans: Vec<_> = out
        .iter()
        .filter_map(|o| match &o.kind {
            EventKind::Plan(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(plans.len(), 2, "{plans:?}");
    let five = plans
        .iter()
        .find(|p| p.window == PlanWindow::FiveHour)
        .unwrap();
    assert_eq!(
        five.used_pct,
        Some(31.0),
        "the newest non-null reading wins"
    );
    assert_eq!(five.resets_at, Some(1_795_896_617_000));
    assert_eq!(five.provider, Provider::Openai);
    assert_eq!(five.plan.as_deref(), Some("plus"));
    assert_eq!(five.source, UsageSource::ParsedLog);
    let week = plans
        .iter()
        .find(|p| p.window == PlanWindow::Weekly)
        .unwrap();
    assert_eq!(week.used_pct, Some(5.0));
    // Plans and usage come before Finished.
    assert!(matches!(
        out.last().unwrap().kind,
        EventKind::Finished { .. }
    ));
}

// R7: SIGINT ends the stream without turn.completed; the log still has the tokens.
#[test]
fn a_cancelled_turn_takes_its_usage_from_the_log() {
    let stream = lines("cancel-sigint");
    let no_log = run_with_log(&stream, None);
    assert!(
        usage(&no_log).is_empty(),
        "nothing to report without the log"
    );
    assert!(matches!(
        no_log.last().unwrap().kind,
        EventKind::Finished { summary: None }
    ));

    let out = run_with_log(&stream, Some(&lines("rollout-cancel-sigint")));
    let u = usage(&out);
    assert_eq!(u.len(), 1);
    assert_eq!(u[0].model.as_deref(), Some("gpt-6.2-astra"));
    assert_eq!(u[0].input_tokens, 19_388 - 18_944);
    assert_eq!(u[0].output_tokens, 52);
    let five = out
        .iter()
        .find_map(|o| match &o.kind {
            EventKind::Plan(p) if p.window == PlanWindow::FiveHour => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(five.used_pct, Some(32.0));
}

#[test]
fn log_reader_tolerates_garbage_and_drops_past_resets() {
    let mut p = CodexParser::new(ctx());
    p.feed(r#"{"type":"thread.started","thread_id":"t1"}"#);
    assert_eq!(p.log_key().as_deref(), Some("t1"));
    p.feed_log("not json \"token_count\"");
    p.feed_log(r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":"weird"},"rate_limits":{"primary":{"used_percent":150.0,"window_minutes":300,"resets_at":1}}}}"#);
    let out = p.finish();
    let plan = out
        .iter()
        .find_map(|o| match &o.kind {
            EventKind::Plan(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(plan.used_pct, Some(100.0), "clamped");
    assert_eq!(plan.resets_at, None, "a reset in the past is dropped");
    assert!(usage(&out).is_empty(), "malformed totals are ignored");
}

#[test]
fn garbage_lines_report_once_and_threads_start_once() {
    let mut p = CodexParser::new(ctx());
    assert!(p.log_key().is_none());
    assert!(p.feed("").is_empty());
    assert_eq!(p.feed("not json").len(), 1);
    assert!(p.feed("still not json").is_empty());
    assert!(p.feed(r#"{"type":"teleport"}"#).is_empty());
    assert!(
        p.feed(r#"{"type":"item.completed","item":{"id":"r","type":"reasoning","text":"hmm"}}"#)
            .is_empty()
    );
    assert_eq!(
        p.feed(r#"{"type":"thread.started","thread_id":"a"}"#).len(),
        1
    );
    assert!(
        p.feed(r#"{"type":"thread.started","thread_id":"b"}"#)
            .is_empty()
    );
    assert_eq!(p.thread_id(), Some("a"));
    let top = p.feed(r#"{"type":"error","message":"Reconnecting... 1/5"}"#);
    assert!(
        matches!(&top[0].kind, EventKind::Error { message } if message.starts_with("Reconnecting"))
    );
}

const THREAD: &str = "01a2236b-270c-7082-bcbb-3c7edd7af053";

#[test]
fn the_next_turn_resumes_the_thread_with_the_same_model_and_sandbox() {
    use rook_adapters::codex::resume_argv;
    let first = argv(
        "codex",
        "write a test",
        Some("gpt-5"),
        Sandbox::WorkspaceWrite,
    );
    let next = resume_argv(&first, THREAD, "now fix it").unwrap();
    assert_eq!(
        next,
        [
            "codex",
            "exec",
            "resume",
            "--json",
            "--skip-git-repo-check",
            "-c",
            "sandbox_mode=\"workspace-write\"",
            "--model",
            "gpt-5",
            THREAD,
            "--",
            "now fix it"
        ]
    );
    // Read-only stays read-only, and no model means none is passed.
    let ro = resume_argv(&argv("codex", "x", None, Sandbox::ReadOnly), THREAD, "y").unwrap();
    assert!(ro.contains(&"sandbox_mode=\"read-only\"".to_string()));
    assert!(!ro.contains(&"--model".to_string()));
    // The prompt follows `--`, so a prompt that looks like a flag is still only a prompt.
    let odd = resume_argv(&first, THREAD, "--dangerously-bypass-approvals-and-sandbox").unwrap();
    let dashes = odd.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        odd[dashes + 1],
        "--dangerously-bypass-approvals-and-sandbox"
    );
    assert_eq!(dashes + 2, odd.len());
}

#[test]
fn a_resume_is_refused_for_anything_this_adapter_did_not_build() {
    use rook_adapters::codex::resume_argv;
    let first = argv("codex", "x", None, Sandbox::ReadOnly);
    for bad in [
        "--dangerously-bypass-approvals-and-sandbox",
        "not-a-uuid",
        "01a2236b-270c-7082-bcbb-3c7edd7af05",
        "",
    ] {
        assert!(resume_argv(&first, bad, "y").is_none(), "{bad:?}");
    }
    let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
    // Not an `exec` run, no sandbox, or a sandbox this adapter never offers.
    assert!(resume_argv(&v("codex review x"), THREAD, "y").is_none());
    assert!(resume_argv(&v("codex exec --json -- x"), THREAD, "y").is_none());
    assert!(
        resume_argv(
            &v("codex exec --sandbox danger-full-access -- x"),
            THREAD,
            "y"
        )
        .is_none()
    );
    assert!(resume_argv(&[], THREAD, "y").is_none());
}

#[test]
fn the_parser_remembers_the_thread_to_resume_but_only_a_real_id() {
    let id = |line: &str| {
        let mut p = CodexParser::new(ctx());
        assert_eq!(p.resume_id(), None, "nothing before the thread starts");
        p.feed(line);
        p.resume_id()
    };
    let started = |t: &str| format!(r#"{{"type":"thread.started","thread_id":"{t}"}}"#);
    assert_eq!(id(&started(THREAD)).as_deref(), Some(THREAD));
    for bad in ["--ignore-rules", "a b", "x;y", ""] {
        assert_eq!(id(&started(bad)), None, "{bad:?}");
    }
}

#[test]
fn a_later_turn_does_not_count_the_whole_threads_log_total_again() {
    let stream = lines("cancel-sigint");
    let log = lines("rollout-cancel-sigint");
    let tokens = |continuation: bool| {
        let mut p = CodexParser::new(ctx());
        if continuation {
            p.set_continuation();
        }
        let mut out: Vec<Out> = stream.iter().flat_map(|l| p.feed(l)).collect();
        for l in &log {
            p.feed_log(l);
        }
        out.extend(p.finish());
        usage(&out).len()
    };
    // A first turn that was cancelled still gets its usage from the log...
    assert_eq!(tokens(false), 1);
    // ...but a later one would count the earlier turns too, so it records none.
    assert_eq!(tokens(true), 0);
}

#[test]
fn an_assisted_run_pins_the_sandbox_to_read_only_in_both_command_shapes() {
    use rook_adapters::codex::{read_only, resume_argv};
    let first = argv("codex", "x", Some("gpt-5"), Sandbox::WorkspaceWrite);
    let pinned = read_only(&first);
    let at = pinned.iter().position(|a| a == "--sandbox").unwrap();
    assert_eq!(pinned[at + 1], "read-only");
    assert_eq!(pinned.len(), first.len());
    assert_eq!(pinned.last(), first.last(), "the prompt is untouched");

    // A resumed turn carries the sandbox as a config override.
    let resumed = resume_argv(&first, THREAD, "next").unwrap();
    assert!(resumed.contains(&"sandbox_mode=\"workspace-write\"".to_string()));
    let pinned = read_only(&resumed);
    assert!(pinned.contains(&"sandbox_mode=\"read-only\"".to_string()));
    assert!(!pinned.iter().any(|a| a.contains("workspace-write")));

    // A prompt that looks like a flag is never rewritten.
    let odd = argv("codex", "--sandbox", None, Sandbox::WorkspaceWrite);
    let pinned = read_only(&odd);
    assert_eq!(pinned.last().map(String::as_str), Some("--sandbox"));
    assert!(!pinned.iter().any(|a| a == "workspace-write"));
}

// A conversation that started read-only can be let edit its folder from its next turn, in both
// command shapes; the prompt stays as it was.
#[test]
fn a_read_only_run_can_be_let_write_its_workspace() {
    use rook_adapters::codex::{resume_argv, with_sandbox};
    let first = argv("codex", "x", None, Sandbox::ReadOnly);
    let widened = with_sandbox(&first, Sandbox::WorkspaceWrite);
    let at = widened.iter().position(|a| a == "--sandbox").unwrap();
    assert_eq!(widened[at + 1], "workspace-write");
    assert_eq!(widened.len(), first.len());

    let resumed = resume_argv(&widened, THREAD, "next").unwrap();
    assert!(resumed.contains(&"sandbox_mode=\"workspace-write\"".to_string()));
    let back = with_sandbox(&resumed, Sandbox::ReadOnly);
    assert!(back.contains(&"sandbox_mode=\"read-only\"".to_string()));
    assert_eq!(back.last().map(String::as_str), Some("next"));
}
