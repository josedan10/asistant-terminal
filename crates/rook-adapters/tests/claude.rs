//! The Claude Code parser against the recorded Phase 0 streams (spec 2A, R2).

use std::path::Path;

use rook_adapters::claude::{ClaudeParser, argv};
use rook_adapters::{Context, Out, StreamParser};
use rook_protocol::{EventKind, PlanWindow, Role, SessionState, UsageSource, Validate};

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
        .join("fixtures/claude")
        .join(format!("{name}.jsonl"));
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

fn run_lines(lines: &[String]) -> Vec<Out> {
    let mut p = ClaudeParser::new(ctx());
    let mut out: Vec<Out> = lines.iter().flat_map(|l| p.feed(l)).collect();
    out.extend(p.finish());
    out
}

fn run(name: &str) -> Vec<Out> {
    run_lines(&lines(name))
}

fn kinds<'a>(out: &'a [Out], session: &str) -> Vec<&'a EventKind> {
    out.iter()
        .filter(|o| o.session_id == session)
        .map(|o| &o.kind)
        .collect()
}

fn every_event_is_valid(out: &[Out]) {
    for o in out {
        let ev = rook_protocol::AgentEvent {
            session_id: o.session_id.clone(),
            parent_id: o.parent_id.clone(),
            agent: rook_protocol::AgentKind::Claude,
            ts: clock(),
            kind: o.kind.clone(),
        };
        ev.validate()
            .unwrap_or_else(|e| panic!("{e}: {:?}", o.kind));
    }
}

#[test]
fn argv_puts_the_prompt_right_after_p() {
    assert_eq!(
        argv("claude", "read it", Some("haiku")),
        [
            "claude",
            "-p",
            "read it",
            "--output-format",
            "stream-json",
            "--verbose",
            "--model",
            "haiku"
        ]
    );
}

// S2.1, S2.2, S2.3, S2.8
#[test]
fn basic_tool_call_maps_start_tool_result_message_and_finish() {
    let out = run("basic-tool-call");
    every_event_is_valid(&out);
    let k = kinds(&out, "s1");
    assert!(
        matches!(k[0], EventKind::Started { cwd, model: Some(m), task: Some(t) }
            if cwd == "/work" && m == "claude-haiku-5-5" && t == "t"),
        "{:?}",
        k[0]
    );
    let call = k
        .iter()
        .find_map(|e| match e {
            EventKind::ToolCall { id, name, summary } => Some((id, name, summary)),
            _ => None,
        })
        .unwrap();
    assert_eq!(call.1, "Read");
    assert!(!call.2.is_empty() && call.2.len() <= 200, "{}", call.2);
    assert!(
        k.iter()
            .any(|e| matches!(e, EventKind::ToolResult { id, ok: true } if id == call.0))
    );
    assert!(k.iter().any(|e| matches!(e, EventKind::Message { .. })));
    assert!(matches!(
        k.last().unwrap(),
        EventKind::Finished { summary: Some(_) }
    ));
    let starts = k
        .iter()
        .filter(|e| matches!(e, EventKind::Started { .. }))
        .count();
    assert_eq!(starts, 1);
}

// S2.4
#[test]
fn permission_denials_are_reported() {
    let out = run("permission-denied");
    let denied: Vec<_> = kinds(&out, "s1")
        .into_iter()
        .filter_map(|e| match e {
            EventKind::PermissionDenied { tool, message, .. } => Some((tool.as_str(), message)),
            _ => None,
        })
        .collect();
    assert_eq!(
        denied.iter().map(|d| d.0).collect::<Vec<_>>(),
        ["Bash", "Edit"]
    );
    assert!(denied.iter().all(|d| !d.1.is_empty() && d.1.len() <= 203));
}

// S2.5
#[test]
fn subagents_become_child_sessions() {
    let out = run("subagent");
    every_event_is_valid(&out);
    let child = out
        .iter()
        .find_map(|o| match &o.kind {
            EventKind::SubagentSpawned { child_id, task } => Some((child_id.clone(), task.clone())),
            _ => None,
        })
        .expect("subagent spawned");
    assert_eq!(child.0, "s1:a3febd626f573b688");
    assert!(child.1.starts_with("Explore: "), "{}", child.1);

    let ck = kinds(&out, &child.0);
    assert!(matches!(ck[0], EventKind::Started { .. }));
    assert!(matches!(
        ck[1],
        EventKind::State {
            state: SessionState::Running
        }
    ));
    assert!(
        ck.iter()
            .any(|e| matches!(e, EventKind::ToolCall { name, .. } if name == "Bash"))
    );
    assert!(ck.iter().any(|e| matches!(e, EventKind::ToolResult { .. })));
    let done: Vec<_> = ck
        .iter()
        .filter(|e| {
            matches!(
                e,
                EventKind::State {
                    state: SessionState::Done
                }
            )
        })
        .collect();
    assert_eq!(done.len(), 1, "task_updated + task_notification count once");
    assert!(
        out.iter()
            .filter(|o| o.session_id == child.0)
            .all(|o| o.parent_id.as_deref() == Some("s1"))
    );
    // The parent's own Task call stays on the root session.
    assert!(
        kinds(&out, "s1")
            .iter()
            .any(|e| matches!(e, EventKind::ToolCall { name, .. } if name == "Agent"))
    );
}

// S2.6
#[test]
fn rate_limits_become_plan_snapshots_without_repeats() {
    let out = run("subagent"); // two identical rate_limit_events
    let plans: Vec<_> = kinds(&out, "s1")
        .into_iter()
        .filter_map(|e| match e {
            EventKind::Plan(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(plans.len(), 2, "5h + weekly once each: {plans:?}");
    let five = plans
        .iter()
        .find(|p| p.window == PlanWindow::FiveHour)
        .unwrap();
    assert!((five.used_pct.unwrap() - 31.0).abs() < 1e-3);
    assert_eq!(five.resets_at, Some(1_795_896_600_000));
    assert_eq!(five.source, UsageSource::Reported);
    let week = plans
        .iter()
        .find(|p| p.window == PlanWindow::Weekly)
        .unwrap();
    assert!((week.used_pct.unwrap() - 74.0).abs() < 1e-3);
}

// The prompt the parent gave a subagent is the first thing its session shows, after it starts.
#[test]
fn a_subagent_session_starts_with_the_prompt_it_was_given() {
    let out = run("subagent");
    let (child, _) = out
        .iter()
        .find_map(|o| match &o.kind {
            EventKind::SubagentSpawned { child_id, task } => Some((child_id.clone(), task.clone())),
            _ => None,
        })
        .expect("subagent spawned");
    let ck = kinds(&out, &child);
    assert!(
        matches!(ck[2], EventKind::Message { role: Role::User, text } if text.starts_with("In the repository at")),
        "{:?}",
        ck[2]
    );
}

// S2.7: totals come from the last cumulative modelUsage, subagents included, counted once.
#[test]
fn usage_is_the_final_model_usage_with_reported_cost() {
    let out = run("subagent");
    let usage: Vec<_> = kinds(&out, "s1")
        .into_iter()
        .filter_map(|e| match e {
            EventKind::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usage.len(), 1, "two results in the stream, one usage");
    let u = usage[0];
    assert_eq!(u.model.as_deref(), Some("claude-haiku-5-5"));
    let total = u.input_tokens
        + u.output_tokens
        + u.cache_read_tokens.unwrap()
        + u.cache_write_tokens.unwrap();
    assert_eq!(total, 114_196, "matches the spike's session total");
    assert_eq!(u.cost_usd, Some(0.00631718));
    assert_eq!(u.cost_source, Some(UsageSource::Reported));
}

// S2.9
#[test]
fn a_cancelled_run_still_records_its_usage() {
    let out = run("cancel-sigint");
    let k = kinds(&out, "s1");
    let u = k
        .iter()
        .find_map(|e| match e {
            EventKind::Usage(u) => Some(u),
            _ => None,
        })
        .expect("usage despite SIGINT");
    assert_eq!(u.output_tokens, 600);
    assert!(k.iter().any(
        |e| matches!(e, EventKind::Error { message } if message.contains("error_during_execution"))
    ));
}

// A refused run (e.g. no usage credits) reports `is_error` with subtype `success`; the error
// carries Claude's reason, not "finished with success".
#[test]
fn a_refused_run_reports_claudes_reason() {
    let reason = "Model requires usage credits. Switch to another model to continue.";
    let refused: Vec<String> = lines("basic-tool-call")
        .into_iter()
        .map(|l| {
            if l.contains(r#""type":"result""#) {
                l.replace(r#""is_error":false"#, r#""is_error":true"#)
                    .replace("Sample project for Rook agent spikes.", reason)
            } else {
                l
            }
        })
        .collect();
    let out = run_lines(&refused);
    let errors: Vec<&String> = kinds(&out, "s1")
        .into_iter()
        .filter_map(|e| match e {
            EventKind::Error { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(errors.last().map(|m| m.as_str()), Some(reason));
    assert!(!errors.iter().any(|m| m.contains("finished with")));
}

// Fallback: the stream ends without a `result` → per-message usage, deduplicated by message id.
#[test]
fn without_a_result_per_message_usage_is_summed_once_per_message() {
    let all = lines("basic-tool-call");
    let cut: Vec<String> = all
        .into_iter()
        .filter(|l| !l.contains(r#""type":"result""#))
        .collect();
    let out = run_lines(&cut);
    let u = kinds(&out, "s1")
        .into_iter()
        .find_map(|e| match e {
            EventKind::Usage(u) => Some(u.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(u.cost_source, None, "estimated later by the store");
    assert_eq!(u.input_tokens, 4, "2 + 2 across two messages");
    assert_eq!(u.cache_write_tokens, Some(16_700 + 193));
}

// S2.8: tolerant of garbage and unknown events.
#[test]
fn garbage_lines_report_once_and_parsing_continues() {
    let mut p = ClaudeParser::new(ctx());
    assert!(p.feed("").is_empty());
    assert_eq!(p.feed("not json").len(), 1);
    assert!(p.feed("still not json").is_empty());
    assert!(p.feed(r#"{"type":"teleport"}"#).is_empty());
    assert!(
        p.feed(r#"{"type":"system","subtype":"hook_started"}"#)
            .is_empty()
    );
    let started = p.feed(r#"{"type":"system","subtype":"init","model":"m","claude_code_version":"9.9.9","mcp_servers":[{"name":"rook","status":"failed"}]}"#);
    assert!(started.iter().any(
        |o| matches!(&o.kind, EventKind::Progress { step: Some(s), .. } if s.contains("9.9.9"))
    ));
    assert!(
        started
            .iter()
            .any(|o| matches!(&o.kind, EventKind::Started { .. }))
    );
    assert!(
        started
            .iter()
            .any(|o| matches!(&o.kind, EventKind::Error { message } if message.contains("rook")))
    );
    assert_eq!(p.version(), Some("9.9.9"));
}

#[test]
fn the_next_turn_resumes_the_conversation_with_the_new_prompt_after_p() {
    use rook_adapters::claude::{argv, resume_argv};
    let first = argv("claude", "write a test", Some("claude-sonnet-5-5"));
    let next = resume_argv(&first, "f3b09ab3-deb8-4697-bfee-2005ce950bdb", "now fix it").unwrap();
    let p = next.iter().position(|a| a == "-p").unwrap();
    assert_eq!(next[p + 1], "now fix it");
    assert_eq!(next[p + 2], "--resume");
    assert_eq!(next[p + 3], "f3b09ab3-deb8-4697-bfee-2005ce950bdb");
    // Everything else is as it was, and the old prompt is gone.
    assert!(!next.contains(&"write a test".to_string()));
    assert!(next.contains(&"--output-format".to_string()));
    assert!(
        next.windows(2)
            .any(|w| w == ["--model", "claude-sonnet-5-5"])
    );
    assert_eq!(next.len(), first.len() + 2);
    // No `-p`, nothing to put the prompt in.
    assert!(resume_argv(&["claude".to_string()], "id", "x").is_none());
    assert!(resume_argv(&["claude".into(), "-p".into()], "id", "x").is_none());
}

#[test]
fn the_parser_remembers_claudes_conversation_id_but_only_a_sane_one() {
    use rook_adapters::{Context, StreamParser, claude::ClaudeParser};
    let parser = |line: &str| {
        let mut p = ClaudeParser::new(Context {
            session_id: "s1".into(),
            cwd: "/w".into(),
            task: None,
            now_ms: || 0,
        });
        assert_eq!(p.resume_id(), None, "nothing before init");
        p.feed(line);
        p.resume_id()
    };
    let init = |id: &str| {
        format!(r#"{{"type":"system","subtype":"init","session_id":"{id}","model":"m"}}"#)
    };
    assert_eq!(
        parser(&init("f3b09ab3-deb8-4697-bfee-2005ce950bdb")).as_deref(),
        Some("f3b09ab3-deb8-4697-bfee-2005ce950bdb")
    );
    // An id that could be read as a flag or smuggle an argument is never kept.
    for bad in [
        "--dangerously-skip-permissions",
        "-f3b09ab3-deb8-4697-bfee-2005ce950bd",
        "f3b09ab3-deb8-4697-bfee-2005ce950bdbX",
        "f3b09ab3deb84697bfee2005ce950bdb",
        "g3b09ab3-deb8-4697-bfee-2005ce950bdb",
        "a b",
        "x;y",
        "",
    ] {
        assert_eq!(parser(&init(bad)), None, "{bad:?}");
    }
}

#[test]
fn a_permission_prompt_tool_is_added_once_and_the_prompt_stays_after_p() {
    use rook_adapters::claude::{PERMISSION_TOOL, argv, resume_argv, with_permission_prompt};
    let base = argv("claude", "fix it", None);
    let v = with_permission_prompt(&base);
    assert_eq!(
        &v[..3],
        ["claude", "--permission-prompt-tool", PERMISSION_TOOL]
    );
    assert_eq!(
        with_permission_prompt(&v),
        v,
        "adding it twice changes nothing"
    );
    let p = v.iter().position(|a| a == "-p").unwrap();
    assert_eq!(v[p + 1], "fix it");
    // A later turn still finds `-p` and puts the new prompt there.
    let next = resume_argv(&v, "f3b09ab3-deb8-4697-bfee-2005ce950bdb", "again").unwrap();
    assert_eq!(
        next[next.iter().position(|a| a == "-p").unwrap() + 1],
        "again"
    );
    assert!(with_permission_prompt(&[]).len() == 2);
}

#[test]
fn an_assisted_run_removes_the_shell_and_write_tools_and_never_stacks_the_flag() {
    use rook_adapters::claude::{WRITE_TOOLS, resume_argv, without_write_tools};
    let first = argv("claude", "explain this", None);
    let once = without_write_tools(&first);
    assert_eq!(
        &once[..3],
        ["claude", "--disallowedTools", &WRITE_TOOLS.join(",")]
    );
    assert_eq!(&once[3..], &first[1..], "everything else stays as it was");
    assert!(WRITE_TOOLS.contains(&"Bash") && WRITE_TOOLS.contains(&"Edit"));

    assert_eq!(
        without_write_tools(&once),
        once,
        "applying it twice changes nothing"
    );
    let resumed = resume_argv(&once, "abc", "next").unwrap();
    assert_eq!(
        without_write_tools(&resumed)
            .iter()
            .filter(|a| *a == "--disallowedTools")
            .count(),
        1
    );
}
