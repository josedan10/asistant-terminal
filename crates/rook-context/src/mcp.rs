//! The `rook-context` MCP server: the code-nav tools over stdio (newline-delimited JSON-RPC 2.0).
//!
//! Synchronous on purpose: one agent, one request at a time, no runtime. Stdout carries only
//! protocol messages; nothing else may print to it.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::outline::repo_map;
use crate::read::read_file;
use crate::scope::Scope;
use crate::search::{Query, search};

pub const SERVER_NAME: &str = "rook-context";
/// Protocol versions this server speaks, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;

const SCOPE_NOTE: &str = "Files hidden by .gitignore, .ignore or .rookignore, the .git directory and \
credential files (.env, keys, .npmrc, …) are out of scope.";

/// The tool list `tools/list` returns.
pub fn tools() -> Value {
    let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });
    json!([
        {
            "name": "repo_map",
            "title": "Repository map",
            "description": format!("Outline of the project's source files: definitions (types, functions, methods) with line numbers, in path order, cut to a token budget. Start here to find where things live, then read only what you need. {SCOPE_NOTE}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Only outline this directory or file (relative to the project root)." },
                    "max_tokens": { "type": "integer", "minimum": 1, "maximum": crate::outline::MAX_TOKENS, "description": "Size budget for the map (default 3000)." }
                },
                "additionalProperties": false
            },
            "annotations": read_only,
        },
        {
            "name": "search",
            "title": "Search code",
            "description": format!("Search the project's files with ripgrep's engine. Returns path:line: text for each matching line. {SCOPE_NOTE}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression (Rust regex syntax), or plain text with literal=true." },
                    "literal": { "type": "boolean", "description": "Match the pattern as plain text." },
                    "case_insensitive": { "type": "boolean" },
                    "path": { "type": "string", "description": "Only search under this directory or file." },
                    "glob": { "type": "string", "description": "Only files matching this glob, e.g. *.rs or src/**/*.ts." },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": crate::search::MAX_RESULTS }
                },
                "required": ["pattern"],
                "additionalProperties": false
            },
            "annotations": read_only,
        },
        {
            "name": "read_file",
            "title": "Read file",
            "description": format!("Read a text file of the project with line numbers, optionally a line range. Long files are cut with a note on where to continue. {SCOPE_NOTE}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative to the project root." },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": read_only,
        }
    ])
}

pub struct Server {
    scope: Scope,
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

fn tool_text(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

/// Arguments read leniently: a wrong type is reported to the agent as a tool error.
struct Args<'a>(&'a serde_json::Map<String, Value>);

impl Args<'_> {
    fn str(&self, key: &str) -> Result<Option<String>, String> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(format!("{key} must be a string")),
        }
    }

    fn required(&self, key: &str) -> Result<String, String> {
        self.str(key)?.ok_or_else(|| format!("{key} is required"))
    }

    fn bool(&self, key: &str) -> Result<bool, String> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(format!("{key} must be a boolean")),
        }
    }

    fn uint(&self, key: &str) -> Result<Option<usize>, String> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_u64()
                .filter(|n| *n >= 1)
                .and_then(|n| usize::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| format!("{key} must be a positive integer")),
        }
    }
}

impl Server {
    pub fn new(scope: Scope) -> Self {
        Self { scope }
    }

    fn call(&self, name: &str, args: &Args) -> Result<String, String> {
        let result = match name {
            "read_file" => read_file(
                &self.scope,
                &args.required("path")?,
                args.uint("start_line")?,
                args.uint("end_line")?,
            ),
            "search" => search(
                &self.scope,
                &Query {
                    pattern: args.required("pattern")?,
                    literal: args.bool("literal")?,
                    case_insensitive: args.bool("case_insensitive")?,
                    path: args.str("path")?,
                    glob: args.str("glob")?,
                    max_results: args.uint("max_results")?,
                },
            ),
            "repo_map" => repo_map(
                &self.scope,
                args.str("path")?.as_deref(),
                args.uint("max_tokens")?,
            ),
            other => return Err(format!("unknown tool: {other}")),
        };
        result.map_err(|e| e.to_string())
    }

    /// The reply to one message, or `None` for notifications and replies from the client.
    pub fn handle(&self, line: &str) -> Option<Value> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return Some(err(Value::Null, PARSE_ERROR, format!("parse error: {e}"))),
        };
        let Some(obj) = msg.as_object() else {
            return Some(err(Value::Null, INVALID_REQUEST, "expected a JSON object"));
        };
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            // A response to something we never sent, or garbage without an id: nothing to say.
            return obj
                .get("id")
                .filter(|_| !obj.contains_key("result") && !obj.contains_key("error"))
                .map(|id| err(id.clone(), INVALID_REQUEST, "missing method"));
        };
        let id = obj.get("id")?.clone();
        let params = obj.get("params").cloned().unwrap_or(Value::Null);
        Some(match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str);
                let version = asked
                    .filter(|v| PROTOCOL_VERSIONS.contains(v))
                    .unwrap_or(PROTOCOL_VERSIONS[0]);
                ok(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": { "listChanged": false } },
                        "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
                        "instructions": "Code navigation for this project. Prefer repo_map and search over reading whole files; read_file with a line range."
                    }),
                )
            }
            "ping" => ok(id, json!({})),
            "tools/list" => ok(id, json!({ "tools": tools() })),
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return Some(err(id, INVALID_PARAMS, "tools/call needs a tool name"));
                };
                if !matches!(name, "read_file" | "search" | "repo_map") {
                    return Some(err(id, INVALID_PARAMS, format!("unknown tool: {name}")));
                }
                let empty = serde_json::Map::new();
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => &empty,
                    Some(Value::Object(m)) => m,
                    Some(_) => {
                        return Some(err(id, INVALID_PARAMS, "arguments must be an object"));
                    }
                };
                match self.call(name, &Args(args)) {
                    Ok(text) => ok(id, tool_text(text, false)),
                    Err(message) => ok(id, tool_text(message, true)),
                }
            }
            other => err(id, METHOD_NOT_FOUND, format!("method not found: {other}")),
        })
    }

    /// Answer messages from `input` until it closes.
    pub fn serve(&self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle(&line) {
                serde_json::to_writer(&mut output, &reply)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> (tempfile::TempDir, Server) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn api() {}\n").unwrap();
        std::fs::write(dir.path().join(".env"), "TOKEN=x\n").unwrap();
        let server = Server::new(Scope::new(dir.path()).unwrap());
        (dir, server)
    }

    fn call(s: &Server, name: &str, args: Value) -> Value {
        let req = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":name,"arguments":args}});
        s.handle(&req.to_string()).unwrap()
    }

    #[test]
    fn initialize_negotiates_the_protocol_version() {
        let (_d, s) = server();
        for (asked, expected) in [
            ("2025-06-18", "2025-06-18"),
            ("2024-11-05", "2024-11-05"),
            ("1999-01-01", PROTOCOL_VERSIONS[0]),
        ] {
            let reply = s
                .handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":asked,"capabilities":{},"clientInfo":{"name":"t","version":"1"}}}).to_string())
                .unwrap();
            assert_eq!(reply["id"], 1);
            assert_eq!(reply["result"]["protocolVersion"], expected);
            assert_eq!(reply["result"]["serverInfo"]["name"], SERVER_NAME);
            assert!(reply["result"]["capabilities"]["tools"].is_object());
        }
    }

    #[test]
    fn lists_three_read_only_tools_with_schemas() {
        let (_d, s) = server();
        let reply = s
            .handle(r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#)
            .unwrap();
        let tools = reply["result"]["tools"].as_array().unwrap();
        let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["repo_map", "search", "read_file"]);
        for t in tools {
            assert_eq!(t["inputSchema"]["type"], "object");
            assert_eq!(t["annotations"]["readOnlyHint"], true);
        }
        assert_eq!(tools[1]["inputSchema"]["required"], json!(["pattern"]));
    }

    #[test]
    fn tool_calls_return_text_or_tool_errors() {
        let (_d, s) = server();
        let map = call(&s, "repo_map", json!({}));
        assert_eq!(map["result"]["isError"], false);
        assert_eq!(
            map["result"]["content"][0]["text"],
            "src/lib.rs\n  fn api  L1\n"
        );
        let hit = call(&s, "search", json!({"pattern": "api"}));
        assert_eq!(
            hit["result"]["content"][0]["text"],
            "src/lib.rs:1: pub fn api() {}\n"
        );
        let read = call(
            &s,
            "read_file",
            json!({"path": "src/lib.rs", "start_line": 1}),
        );
        assert_eq!(
            read["result"]["content"][0]["text"],
            "     1\tpub fn api() {}\n"
        );
        let secret = call(&s, "read_file", json!({"path": ".env"}));
        assert_eq!(secret["result"]["isError"], true);
        assert_eq!(
            secret["result"]["content"][0]["text"],
            ".env: no such file in scope"
        );
        for (name, args, message) in [
            ("read_file", json!({}), "path is required"),
            ("read_file", json!({"path": 3}), "path must be a string"),
            (
                "read_file",
                json!({"path": "src/lib.rs", "start_line": 0}),
                "start_line must be a positive integer",
            ),
            (
                "search",
                json!({"pattern": "x", "literal": "yes"}),
                "literal must be a boolean",
            ),
        ] {
            let r = call(&s, name, args);
            assert_eq!(r["result"]["isError"], true, "{name}");
            assert_eq!(r["result"]["content"][0]["text"], message);
        }
    }

    #[test]
    fn protocol_errors() {
        let (_d, s) = server();
        assert_eq!(s.handle("{nope").unwrap()["error"]["code"], PARSE_ERROR);
        assert_eq!(s.handle("[1]").unwrap()["error"]["code"], INVALID_REQUEST);
        let unknown = s
            .handle(r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#)
            .unwrap();
        assert_eq!(unknown["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(unknown["id"], 2);
        assert_eq!(
            call(&s, "write_file", json!({}))["error"]["code"],
            INVALID_PARAMS
        );
        let bad_args = s
            .handle(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":[1]}}"#)
            .unwrap();
        assert_eq!(bad_args["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn notifications_and_client_replies_get_no_answer() {
        let (_d, s) = server();
        assert!(
            s.handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        assert!(
            s.handle(
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#
            )
            .is_none()
        );
        assert!(
            s.handle(r#"{"jsonrpc":"2.0","id":5,"result":{}}"#)
                .is_none()
        );
    }

    #[test]
    fn serve_answers_line_by_line_until_eof() {
        let (_d, s) = server();
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            "\n"
        );
        let mut out = Vec::new();
        s.serve(input.as_bytes(), &mut out).unwrap();
        let replies: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[1], json!({"jsonrpc":"2.0","id":2,"result":{}}));
    }
}
