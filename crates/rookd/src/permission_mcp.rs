//! `rookd permission-mcp`: the MCP server Claude Code asks (`--permission-prompt-tool`) when a
//! tool needs a permission it was not given. It forwards each request to the daemon
//! (`approvals.ask`), which puts it in the approvals inbox, and answers Claude with what the
//! person (or a policy rule) decided. Newline-delimited JSON-RPC 2.0 on stdio; stdout carries
//! protocol messages only.
//!
//! Any failure to reach the daemon is a denial: the agent never gets more than it was given.

use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::client::Client;

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
/// How long one request waits for the daemon: longer than any approval timeout.
const WAIT: Duration = Duration::from_secs(60 * 60);

/// The tool list.
fn tools() -> Value {
    json!([{
        "name": "approve",
        "title": "Ask Rook for a permission",
        "description": "Claude Code calls this when a tool needs a permission. Rook asks the person.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": { "type": "string" },
                "input": { "type": "object" },
                "tool_use_id": { "type": "string" }
            },
            "required": ["tool_name", "input"]
        }
    }])
}

fn reply(id: &Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn failure(id: &Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// What Claude reads back: allow with the input it asked about, or deny with a reason.
fn verdict(allow: bool, input: &Value) -> Value {
    let body = if allow {
        json!({ "behavior": "allow", "updatedInput": input })
    } else {
        json!({ "behavior": "deny", "message": "Not allowed in Rook." })
    };
    json!({ "content": [{ "type": "text", "text": body.to_string() }] })
}

/// Answer one JSON-RPC line. `ask(tool, input)` is `true` when the call may run. `None` for a
/// notification (no reply).
pub fn handle(line: &str, ask: &mut impl FnMut(&str, &Value) -> bool) -> Option<String> {
    let msg: Value = serde_json::from_str(line).ok()?;
    let id = msg.get("id")?.clone();
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    Some(match msg.get("method").and_then(Value::as_str)? {
        "initialize" => {
            let want = params.get("protocolVersion").and_then(Value::as_str);
            let version = PROTOCOLS
                .iter()
                .find(|v| Some(**v) == want)
                .unwrap_or(&PROTOCOLS[0]);
            reply(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "rook-permissions", "version": env!("CARGO_PKG_VERSION") }
                }),
            )
        }
        "ping" => reply(&id, json!({})),
        "tools/list" => reply(&id, json!({ "tools": tools() })),
        "tools/call" => {
            if params.get("name").and_then(Value::as_str) != Some("approve") {
                return Some(failure(&id, INVALID_PARAMS, "unknown tool"));
            }
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let Some(tool) = args.get("tool_name").and_then(Value::as_str) else {
                return Some(failure(&id, INVALID_PARAMS, "tool_name is required"));
            };
            let input = args.get("input").cloned().unwrap_or_else(|| json!({}));
            let allow = ask(tool, &input);
            reply(&id, verdict(allow, &input))
        }
        _ => failure(&id, METHOD_NOT_FOUND, "method not found"),
    })
}

/// Serve until the agent closes stdin.
pub fn serve(
    input: impl BufRead,
    mut out: impl Write,
    mut ask: impl FnMut(&str, &Value) -> bool,
) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if let Some(r) = handle(&line, &mut ask) {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

/// Ask the daemon at `socket`; any error is a refusal.
fn ask_daemon(socket: &Path, session: &str, secret: &str, tool: &str, input: &Value) -> bool {
    let go = || -> Result<bool, crate::client::ClientError> {
        let mut c = Client::connect_hello(socket)?;
        c.set_reply_timeout(WAIT)?;
        let r = c.call(
            "approvals.ask",
            json!({ "sessionId": session, "secret": secret, "tool": tool, "input": input }),
        )?;
        Ok(r.get("allow").and_then(Value::as_bool).unwrap_or(false))
    };
    match go() {
        Ok(allow) => allow,
        Err(e) => {
            eprintln!("rookd: permission-mcp: {e}");
            false
        }
    }
}

/// `rookd permission-mcp` for one session.
pub fn run(socket: &Path, session: &str, secret: &str) -> std::io::Result<()> {
    serve(
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        |tool, input| ask_daemon(socket, session, secret, tool, input),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(ask: &mut impl FnMut(&str, &Value) -> bool, line: &str) -> Value {
        serde_json::from_str(&handle(line, ask).unwrap()).unwrap()
    }

    fn approve(args: &str) -> String {
        format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"approve","arguments":{args}}}}}"#
        )
    }

    fn text(v: &Value) -> Value {
        serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn an_allowed_call_echoes_the_input_back() {
        let mut seen = Vec::new();
        let mut ask = |t: &str, i: &Value| {
            seen.push((t.to_string(), i.clone()));
            true
        };
        let r = call(
            &mut ask,
            &approve(
                r#"{"tool_name":"Edit","input":{"file_path":"docs/a.md"},"tool_use_id":"t1"}"#,
            ),
        );
        assert_eq!(
            text(&r),
            json!({"behavior":"allow","updatedInput":{"file_path":"docs/a.md"}})
        );
        assert_eq!(
            seen,
            vec![("Edit".into(), json!({"file_path":"docs/a.md"}))]
        );
    }

    #[test]
    fn a_refused_call_is_denied_with_a_reason() {
        let r = call(
            &mut |_: &str, _: &Value| false,
            &approve(r#"{"tool_name":"Bash","input":{"command":"ls"}}"#),
        );
        let t = text(&r);
        assert_eq!(t["behavior"], "deny");
        assert!(t["message"].as_str().unwrap().contains("Rook"));
    }

    #[test]
    fn it_speaks_enough_mcp_for_claude_to_list_and_call_the_tool() {
        let mut no = |_: &str, _: &Value| panic!("must not ask");
        let r = call(
            &mut no,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        let r = call(&mut no, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        assert_eq!(r["result"]["tools"][0]["name"], "approve");
        assert!(
            handle(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                &mut no
            )
            .is_none()
        );
        let r = call(&mut no, r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#);
        assert_eq!(r["error"]["code"], METHOD_NOT_FOUND);
    }

    #[test]
    fn bad_calls_are_refused_without_asking() {
        let mut no = |_: &str, _: &Value| panic!("must not ask");
        for args in [
            r#"{"name":"other","arguments":{}}"#,
            r#"{"name":"approve","arguments":{"input":{}}}"#,
        ] {
            let line =
                format!(r#"{{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{args}}}"#);
            assert_eq!(call(&mut no, &line)["error"]["code"], INVALID_PARAMS);
        }
    }

    #[test]
    fn an_unreachable_daemon_denies() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!ask_daemon(
            &dir.path().join("none.sock"),
            "s1",
            "x",
            "Edit",
            &json!({})
        ));
    }

    #[test]
    fn serve_answers_each_line_and_skips_notifications() {
        let input = b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        let mut out = Vec::new();
        serve(&input[..], &mut out, |_, _| false).unwrap();
        let lines: Vec<&str> = std::str::from_utf8(&out).unwrap().lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""id":1"#));
    }
}
