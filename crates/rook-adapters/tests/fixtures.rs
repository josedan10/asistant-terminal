//! Recorded agent streams (Phase 0 spikes). These tests keep fixtures valid and
//! sanitized, and pin the behaviours the Phase 2 adapters will depend on.
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;

const AGENTS: [&str; 7] = [
    "claude",
    "codex",
    "cursor",
    "gemini",
    "junie",
    "local",
    "antigravity",
];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn all_fixtures() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for agent in AGENTS {
        let dir = fixtures_dir().join(agent);
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|_| panic!("missing fixtures/{agent}"))
        {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "jsonl") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .enumerate()
        .map(|(i, l)| {
            serde_json::from_str(l)
                .unwrap_or_else(|e| panic!("{}:{}: invalid JSON: {e}", path.display(), i + 1))
        })
        .collect()
}

fn events(rel: &str) -> Vec<Value> {
    lines(&fixtures_dir().join(rel))
        .into_iter()
        .skip(1)
        .collect()
}

#[test]
fn every_agent_dir_has_fixtures() {
    for agent in AGENTS {
        let n = std::fs::read_dir(fixtures_dir().join(agent))
            .unwrap()
            .count();
        assert!(n > 0, "fixtures/{agent} is empty");
    }
}

#[test]
fn fixtures_parse_and_have_a_header() {
    let date = Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
    for path in all_fixtures() {
        let all = lines(&path);
        let h = &all[0]["_fixture"];
        for key in ["agent", "version", "capturedAt", "command"] {
            assert!(
                h[key].as_str().is_some_and(|s| !s.is_empty()),
                "{}: header missing {key}",
                path.display()
            );
        }
        let dir = path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(
            h["agent"],
            dir,
            "{}: header agent must match its directory",
            path.display()
        );
        assert!(date.is_match(h["capturedAt"].as_str().unwrap()));
        assert!(
            all.len() > 1,
            "{}: no events after the header",
            path.display()
        );
    }
}

#[test]
fn fixtures_are_sanitized() {
    // The repo is public: no home paths (plain or dash-encoded), emails or key-shaped strings.
    let leaks = Regex::new(concat!(
        r"/(Users|home)/[^/<\s]+|-(Users|home)-[A-Za-z0-9._]+-",
        r"|[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}",
        r"|\bsk-[A-Za-z0-9_-]{20,}|\bgh[pousr]_[A-Za-z0-9]{30,}|\bAKIA[0-9A-Z]{16}\b|\bAIza[0-9A-Za-z_-]{35}\b"
    ))
    .unwrap();
    for path in all_fixtures() {
        let text = std::fs::read_to_string(&path).unwrap();
        let found: Vec<_> = leaks
            .find_iter(&text)
            .map(|m| m.as_str().to_string())
            .collect();
        assert!(
            found.is_empty(),
            "{}: unsanitized values {found:?}",
            path.display()
        );
    }
}

// ---- Behaviours the adapters will rely on (spike findings) ----

#[test]
fn claude_reports_plan_windows_in_rate_limit_events() {
    let ev = events("claude/basic-tool-call.jsonl");
    let rl = ev
        .iter()
        .find(|e| e["type"] == "rate_limit_event")
        .expect("rate_limit_event");
    let windows = &rl["rate_limit_info"]["unifiedWindows"];
    for w in ["five_hour", "seven_day"] {
        let u = windows[w]["utilization"].as_f64().expect("utilization");
        assert!((0.0..=1.0).contains(&u));
        assert!(windows[w]["resetsAt"].as_u64().is_some());
    }
}

#[test]
fn claude_model_usage_includes_subagent_tokens_but_result_usage_does_not() {
    let ev = events("claude/subagent.jsonl");
    assert!(
        ev.iter().any(|e| e["subtype"] == "task_started"),
        "subagent start event"
    );
    assert!(
        ev.iter().any(|e| e["parent_tool_use_id"].is_string()),
        "child messages link to the parent tool use"
    );
    let result = ev.iter().rev().find(|e| e["type"] == "result").unwrap();
    let u = &result["usage"];
    let last_turn: u64 = [
        "input_tokens",
        "output_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ]
    .iter()
    .map(|k| u[*k].as_u64().unwrap())
    .sum();
    let session: u64 = result["modelUsage"]
        .as_object()
        .unwrap()
        .values()
        .map(|m| {
            [
                "inputTokens",
                "outputTokens",
                "cacheReadInputTokens",
                "cacheCreationInputTokens",
            ]
            .iter()
            .map(|k| m[*k].as_u64().unwrap())
            .sum::<u64>()
        })
        .sum();
    assert!(
        session > last_turn,
        "task totals must come from modelUsage, not result.usage"
    );
    assert!(result["total_cost_usd"].as_f64().unwrap() > 0.0);
}

#[test]
fn claude_headless_denies_edits_with_permission_denied_events() {
    let ev = events("claude/permission-denied.jsonl");
    assert!(
        ev.iter()
            .any(|e| e["subtype"] == "permission_denied" && e["tool_name"].is_string())
    );
}

#[test]
fn claude_sigint_ends_with_an_error_result() {
    let ev = events("claude/cancel-sigint.jsonl");
    let r = ev.iter().rev().find(|e| e["type"] == "result").unwrap();
    assert_eq!(r["subtype"], "error_during_execution");
}

#[test]
fn codex_reports_turn_usage_with_cached_and_reasoning_tokens() {
    let ev = events("codex/basic-tool-call.jsonl");
    let done = ev.iter().find(|e| e["type"] == "turn.completed").unwrap();
    for k in [
        "input_tokens",
        "cached_input_tokens",
        "output_tokens",
        "reasoning_output_tokens",
    ] {
        assert!(done["usage"][k].as_u64().is_some(), "missing {k}");
    }
    assert!(ev.iter().any(|e| e["item"]["type"] == "command_execution"));
}

#[test]
fn codex_cancel_has_no_turn_completed() {
    let ev = events("codex/cancel-sigint.jsonl");
    assert!(
        !ev.iter().any(|e| e["type"] == "turn.completed"),
        "usage is lost on cancel"
    );
}

#[test]
fn cursor_reports_result_usage_and_typed_tool_calls() {
    let ev = events("cursor/basic-tool-call.jsonl");
    let init = ev.iter().find(|e| e["type"] == "system").unwrap();
    assert!(init["permissionMode"].is_string());
    assert!(
        ev.iter()
            .any(|e| e["type"] == "tool_call" && e["tool_call"]["readToolCall"].is_object())
    );
    let r = ev.iter().find(|e| e["type"] == "result").unwrap();
    for k in [
        "inputTokens",
        "outputTokens",
        "cacheReadTokens",
        "cacheWriteTokens",
        "reasoningTokens",
    ] {
        assert!(r["usage"][k].as_u64().is_some(), "missing {k}");
    }
}

#[test]
fn cursor_default_mode_runs_shell_and_edits_without_approval() {
    // Security finding: Rook must always launch Cursor with --mode plan and enforce its own policy.
    let ev = events("cursor/default-mode-edits-without-approval.jsonl");
    let done = |kind: &str| {
        ev.iter().any(|e| {
            e["type"] == "tool_call"
                && e["subtype"] == "completed"
                && e["tool_call"][kind].is_object()
        })
    };
    assert!(done("shellToolCall") || done("editToolCall"));
}

#[test]
fn cursor_cancel_has_no_result() {
    let ev = events("cursor/cancel-sigint.jsonl");
    assert!(
        !ev.iter().any(|e| e["type"] == "result"),
        "usage is lost on cancel"
    );
}

#[test]
fn gemini_acp_handshake_advertises_capabilities() {
    let ev = events("gemini/acp-handshake-account-blocked.jsonl");
    let init = ev
        .iter()
        .find(|e| e["direction"] == "agent->client" && e["message"]["id"] == 1)
        .unwrap();
    assert_eq!(init["message"]["result"]["protocolVersion"], 1);
    assert_eq!(
        init["message"]["result"]["agentCapabilities"]["loadSession"],
        true
    );
    // Account-level failures (quota / "client no longer supported for individuals") surface as a
    // JSON-RPC error on session/new, before any model call: the adapter must map them to a blocked state.
    let new_session = ev
        .iter()
        .find(|e| e["direction"] == "agent->client" && e["message"]["id"] == 2)
        .unwrap();
    assert_eq!(new_session["message"]["error"]["code"], -32000);
    assert!(
        new_session["message"]["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty())
    );
}

#[test]
fn junie_failures_end_with_a_failed_result() {
    let ev = events("junie/account-error.jsonl");
    let r = ev.iter().find(|e| e["type"] == "result").unwrap();
    assert_eq!(r["status"], "failed");
    assert!(r["llmUsage"].is_array());
}

#[test]
fn antigravity_reports_subagents_and_usage_even_when_interrupted() {
    let ok = events("antigravity/basic-with-subagent.jsonl");
    assert!(
        ok.iter()
            .any(|e| e["step_update"]["step_type"] == "subagent")
    );
    let r = ok.iter().find(|e| e["event"] == "result").unwrap();
    let steps: u64 = ok
        .iter()
        .filter(|e| e["step_update"]["state"] == "DONE")
        .filter_map(|e| e["step_update"]["usage"]["input_tokens"].as_u64())
        .sum();
    assert_eq!(
        steps,
        r["result"]["usage"]["input_tokens"].as_u64().unwrap(),
        "step usage sums to the result"
    );

    let cancel = events("antigravity/cancel-sigint.jsonl");
    let r = cancel.iter().find(|e| e["event"] == "result").unwrap();
    assert_eq!(r["result"]["error"], "interrupted");
    assert!(r["result"]["usage"]["input_tokens"].as_u64().unwrap() > 0);
}

#[test]
fn local_harnesses_report_token_usage_at_zero_cost() {
    let codex = events("local/codex-oss-ollama.jsonl");
    assert!(codex.iter().any(|e| e["type"] == "turn.completed" && e["usage"]["input_tokens"].as_u64().is_some()));
    let oc = events("local/opencode-ollama.jsonl");
    let finish = oc.iter().find(|e| e["type"] == "step_finish").unwrap();
    assert!(finish["part"]["tokens"]["total"].as_u64().unwrap() > 0);
    assert_eq!(finish["part"]["cost"], 0);
}
