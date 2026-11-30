//! `rookd context-mcp` end to end: an MCP client session over the real binary's stdio.

use assert_cmd::Command;
use serde_json::{Value, json};

fn session(root: &std::path::Path, messages: &[Value]) -> Vec<Value> {
    let input: String = messages.iter().map(|m| format!("{m}\n")).collect();
    let out = Command::cargo_bin("rookd")
        .unwrap()
        .args(["context-mcp", "--root"])
        .arg(root)
        .env_remove("ROOK_HOME")
        .write_stdin(input)
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).expect("stdout carries only JSON-RPC"))
        .collect()
}

#[test]
fn serves_the_code_nav_tools_over_stdio() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(dir.path().join(".env"), "TOKEN=x\n").unwrap();
    let call = |id: u64, name: &str, args: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
    let replies = session(
        dir.path(),
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            call(3, "repo_map", json!({})),
            call(4, "search", json!({"pattern": "TOKEN"})),
            call(5, "read_file", json!({"path": ".env"})),
        ],
    );
    assert_eq!(replies.len(), 5);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "rook-context");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 3);
    assert_eq!(
        replies[2]["result"]["content"][0]["text"],
        "src/main.rs\n  fn main  L1\n"
    );
    assert_eq!(replies[3]["result"]["content"][0]["text"], "no matches\n");
    assert_eq!(replies[4]["result"]["isError"], true);
}

#[test]
fn a_missing_root_fails_without_touching_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::cargo_bin("rookd")
        .unwrap()
        .args(["context-mcp", "--root"])
        .arg(dir.path().join("nope"))
        .assert()
        .failure()
        .get_output()
        .clone();
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("scope root"));
}
