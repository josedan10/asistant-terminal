//! The ACP client against the recorded Grok Build ACP session (spec 2C, R8).

use std::collections::HashMap;
use std::path::Path;

use rook_adapters::acp::{AcpClient, grok_argv};
use rook_adapters::mcp::McpServer;
use rook_adapters::{Context, Out, PermissionAsk, StreamParser};
use rook_protocol::{EventKind, Risk, SessionState, UsageSource, Validate};
use serde_json::{Value, json};

const ROOT: &str = "01a227ff-76e8-7402-83f2-5d5847ef0a46";
const CHILD: &str = "01a227ff-893e-7fd3-8d2c-35aa47b85322";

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

fn fixture() -> Vec<(String, Value)> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/grok/acp-subagent-approved.jsonl");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .skip(1)
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            (
                v["direction"].as_str().unwrap().to_string(),
                v["message"].clone(),
            )
        })
        .collect()
}

struct Replay {
    out: Vec<Out>,
    sent: Vec<Value>,
    asks: Vec<PermissionAsk>,
    done_after_prompt: bool,
}

/// Play the recorded agent side against the client. Recorded client requests are matched to
/// the client's own (same method, in order) so recorded responses can be re-addressed; the
/// permission request is approved through the ask's `allow` line, as the inbox would.
fn replay(mut p: AcpClient) -> Replay {
    let mut out = Vec::new();
    let mut sent: Vec<Value> = Vec::new();
    let mut asks = Vec::new();
    let mut ids: HashMap<u64, u64> = HashMap::new();
    let mut matched = 0;
    let mut done_after_prompt = false;
    let drain = |p: &mut AcpClient, sent: &mut Vec<Value>, asks: &mut Vec<PermissionAsk>| {
        sent.extend(
            p.outgoing()
                .iter()
                .map(|l| serde_json::from_str::<Value>(l).unwrap()),
        );
        asks.extend(p.asks());
    };
    drain(&mut p, &mut sent, &mut asks);
    for (dir, mut msg) in fixture() {
        if dir == "client->agent" {
            if let Some(method) = msg["method"].as_str() {
                let ours = sent
                    .iter()
                    .filter(|m| m.get("method").is_some())
                    .nth(matched)
                    .unwrap_or_else(|| panic!("client never sent {method}"));
                assert_eq!(ours["method"], method);
                ids.insert(msg["id"].as_u64().unwrap(), ours["id"].as_u64().unwrap());
                matched += 1;
            } else {
                // Rook's answer to the permission request: the allow line, exactly as recorded.
                let ask = asks.pop().expect("an ask to answer");
                let line = ask.allow.clone().expect("allow_once offered");
                assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), msg);
                asks.push(ask);
            }
            continue;
        }
        if msg.get("method").is_none()
            && let Some(id) = msg["id"].as_u64()
        {
            msg["id"] = json!(ids[&id]);
        }
        out.extend(p.feed(&msg.to_string()));
        drain(&mut p, &mut sent, &mut asks);
        if msg["result"]["stopReason"].is_string() {
            done_after_prompt = p.input_done();
        }
    }
    out.extend(p.finish());
    Replay {
        out,
        sent,
        asks,
        done_after_prompt,
    }
}

fn kinds<'a>(out: &'a [Out], session: &str) -> Vec<&'a EventKind> {
    out.iter()
        .filter(|o| o.session_id == session)
        .map(|o| &o.kind)
        .collect()
}

#[test]
fn grok_runs_in_acp_mode_without_auto_update() {
    assert_eq!(
        grok_argv("grok"),
        ["grok", "--no-auto-update", "agent", "stdio"]
    );
}

// R8: initialize → authenticate(cached login) → session/new (no MCP servers) → session/prompt.
#[test]
fn the_handshake_uses_the_cached_login_and_no_mcp_servers() {
    let r = replay(AcpClient::new(ctx(), "find add"));
    let methods: Vec<&str> = r.sent.iter().filter_map(|m| m["method"].as_str()).collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "authenticate",
            "session/new",
            "session/prompt"
        ]
    );
    let init = &r.sent[0]["params"];
    assert_eq!(init["clientCapabilities"]["terminal"], false);
    assert_eq!(init["clientCapabilities"]["fs"]["writeTextFile"], false);
    assert_eq!(r.sent[1]["params"]["methodId"], "cached_token");
    assert_eq!(
        r.sent[2]["params"],
        json!({ "cwd": "/work", "mcpServers": [] })
    );
    assert_eq!(r.sent[3]["params"]["sessionId"], ROOT);
    assert_eq!(r.sent[3]["params"]["prompt"][0]["text"], "find add");
    assert!(
        r.done_after_prompt,
        "stdin closes once the prompt is answered"
    );
}

// R8/R9: request_permission becomes an ask with ready-made allow (once) and deny lines.
#[test]
fn a_permission_request_becomes_an_ask() {
    let r = replay(AcpClient::new(ctx(), "find add"));
    assert_eq!(r.asks.len(), 1, "{:?}", r.asks);
    let a = &r.asks[0];
    assert_eq!(a.id, "call-06bfc6ad-db1a-4344-a91b-2d77bdad591c-0");
    assert_eq!(a.session_id, "s1");
    assert_eq!(a.tool, "spawn_subagent");
    assert_eq!(a.action, "spawn_subagent: Find function add");
    assert_eq!(a.risk, Risk::High);
    let deny: Value = serde_json::from_str(&a.deny).unwrap();
    assert_eq!(deny["id"], 0);
    assert_eq!(deny["result"]["outcome"]["optionId"], "reject-once");
}

// R8: tools, subagent tree, messages, usage with reported cost, finish.
#[test]
fn the_session_maps_to_events_with_a_subagent_child() {
    let r = replay(AcpClient::new(ctx(), "find add"));
    for o in &r.out {
        let ev = rook_protocol::AgentEvent {
            session_id: o.session_id.clone(),
            parent_id: o.parent_id.clone(),
            agent: rook_protocol::AgentKind::Grok,
            ts: clock(),
            kind: o.kind.clone(),
        };
        ev.validate()
            .unwrap_or_else(|e| panic!("{e}: {:?}", o.kind));
    }
    let root = kinds(&r.out, "s1");
    assert!(
        matches!(root[0], EventKind::Started { model: Some(m), cwd, .. } if m == "grok-4.7" && cwd == "/work"),
        "{:?}",
        root[0]
    );
    let child_id = format!("s1:{CHILD}");
    assert!(root.iter().any(
        |e| matches!(e, EventKind::SubagentSpawned { child_id: c, task } if *c == child_id && task == "Find function add")
    ));
    assert!(
        root.iter()
            .any(|e| matches!(e, EventKind::ToolCall { name, .. } if name == "spawn_subagent"))
    );
    assert!(
        root.iter()
            .any(|e| matches!(e, EventKind::ToolResult { ok: true, .. }))
    );

    let child = kinds(&r.out, &child_id);
    assert!(matches!(child[0], EventKind::Started { .. }));
    assert!(matches!(
        child[1],
        EventKind::State {
            state: SessionState::Running
        }
    ));
    assert!(child.iter().any(
        |e| matches!(e, EventKind::ToolCall { name, summary, .. } if name == "grep" && summary.starts_with("def add"))
    ));
    assert!(
        child.iter().any(|e| matches!(e, EventKind::Message { .. })),
        "the child's answer"
    );
    assert!(matches!(
        child.last().unwrap(),
        EventKind::State {
            state: SessionState::Done
        }
    ));
    assert!(
        r.out
            .iter()
            .filter(|o| o.session_id == child_id)
            .all(|o| o.parent_id.as_deref() == Some("s1"))
    );

    // Chunks are joined into whole messages, not one event per chunk.
    let messages = root
        .iter()
        .filter(|e| matches!(e, EventKind::Message { .. }))
        .count();
    assert!(messages <= 3, "{messages} messages");

    let usage: Vec<_> = root
        .iter()
        .filter_map(|e| match e {
            EventKind::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(
        usage.len(),
        1,
        "the root turn covers the subagent: counted once"
    );
    let u = usage[0];
    assert_eq!(u.model.as_deref(), Some("grok-4.7-build"));
    assert_eq!(
        u.input_tokens,
        74_689 - 31_488,
        "cached input counted apart"
    );
    assert_eq!(u.cache_read_tokens, Some(31_488));
    assert_eq!(u.output_tokens, 459);
    assert_eq!(u.reasoning_tokens, Some(135));
    assert_eq!(u.cost_usd, Some(0.1049), "1,049,000,000 ticks");
    assert_eq!(u.cost_source, Some(UsageSource::Reported));
    assert!(matches!(
        root.last().unwrap(),
        EventKind::Finished { summary: Some(s) } if s.contains("src/math.ts")
    ));
}

#[test]
fn without_turn_totals_response_usage_is_summed() {
    let mut p = AcpClient::new(ctx(), "x");
    p.outgoing();
    for line in [
        json!({"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":ROOT,"update":{"sessionUpdate":"response_completed","usage":{"input_tokens":10,"output_tokens":2,"cache_read_input_tokens":5,"cache_creation_input_tokens":0,"reasoning_tokens":1}}}}),
        json!({"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":CHILD,"update":{"sessionUpdate":"response_completed","usage":{"input_tokens":3,"output_tokens":1,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"reasoning_tokens":0}}}}),
    ] {
        p.feed(&line.to_string());
    }
    let out = p.finish();
    let u = out
        .iter()
        .find_map(|o| match &o.kind {
            EventKind::Usage(u) => Some(u),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.cache_read_tokens),
        (13, 3, Some(5))
    );
    assert_eq!(
        u.cost_source, None,
        "estimated later, if the model is priced"
    );
}

fn context_servers() -> Vec<McpServer> {
    vec![
        McpServer::stdio(
            "rook-context",
            "/opt/rookd",
            &["context-mcp", "--root", "/work"],
        ),
        McpServer::http("context7", "https://mcp.context7.com/mcp"),
    ]
}

// R12: the session gets Rook's MCP servers; Grok advertises HTTP support, so both go.
#[test]
fn session_new_offers_rooks_mcp_servers() {
    let r = replay(AcpClient::new(ctx(), "find add").with_mcp_servers(context_servers()));
    let new = r
        .sent
        .iter()
        .find(|m| m["method"] == "session/new")
        .unwrap();
    assert_eq!(
        new["params"]["mcpServers"],
        json!([
            {"name": "rook-context", "command": "/opt/rookd", "args": ["context-mcp", "--root", "/work"], "env": []},
            {"type": "http", "name": "context7", "url": "https://mcp.context7.com/mcp", "headers": []}
        ])
    );
}

#[test]
fn http_servers_are_withheld_from_agents_without_http_support() {
    let mut p = AcpClient::new(ctx(), "x").with_mcp_servers(context_servers());
    let init: Value = serde_json::from_str(&p.outgoing()[0]).unwrap();
    p.feed(
        &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1,"agentCapabilities":{"mcpCapabilities":{"http":false}}}})
            .to_string(),
    );
    let new: Value = serde_json::from_str(&p.outgoing()[0]).unwrap();
    assert_eq!(new["method"], "session/new");
    let names: Vec<_> = new["params"]["mcpServers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["rook-context"]);
}

#[test]
fn no_cached_login_goes_straight_to_a_session() {
    let mut p = AcpClient::new(ctx(), "x");
    let init: Value = serde_json::from_str(&p.outgoing()[0]).unwrap();
    let id = init["id"].clone();
    p.feed(
        &json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":1,"authMethods":[{"id":"xai.api_key"}]}})
            .to_string(),
    );
    let next: Value = serde_json::from_str(&p.outgoing()[0]).unwrap();
    assert_eq!(
        next["method"], "session/new",
        "API-key login is never attempted"
    );
}

#[test]
fn errors_end_the_conversation_and_other_agent_requests_are_refused() {
    let mut p = AcpClient::new(ctx(), "x");
    let init: Value = serde_json::from_str(&p.outgoing()[0]).unwrap();
    // The agent asks for something Rook doesn't offer.
    p.feed(r#"{"jsonrpc":"2.0","id":"r1","method":"fs/read_text_file","params":{"path":"/etc/passwd"}}"#);
    let refused: Value = serde_json::from_str(&p.outgoing()[0]).unwrap();
    assert_eq!(refused["id"], "r1");
    assert_eq!(refused["error"]["code"], -32601);
    assert!(p.asks().is_empty());
    assert!(!p.input_done());

    let out = p.feed(
        &json!({"jsonrpc":"2.0","id":init["id"],"error":{"code":-32000,"message":"not logged in"}})
            .to_string(),
    );
    assert!(
        matches!(&out[0].kind, EventKind::Error { message } if message.contains("not logged in"))
    );
    assert!(p.input_done());
}

#[test]
fn a_permission_without_a_one_time_allow_can_only_be_denied() {
    let mut p = AcpClient::new(ctx(), "x");
    p.outgoing();
    p.feed(
        &json!({"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{
            "sessionId": ROOT,
            "toolCall": {"toolCallId":"c1","title":"rm -rf build","kind":"execute","rawInput":{"command":"rm -rf build"}},
            "options": [{"optionId":"always","kind":"allow_always"}]
        }})
        .to_string(),
    );
    let asks = p.asks();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].allow, None, "allow_always is never chosen");
    assert_eq!(asks[0].risk, Risk::High);
    assert_eq!(asks[0].action, "rm -rf build: rm -rf build");
    let deny: Value = serde_json::from_str(&asks[0].deny).unwrap();
    assert_eq!(
        deny,
        json!({"jsonrpc":"2.0","id":7,"result":{"outcome":{"outcome":"cancelled"}}})
    );
}

#[test]
fn garbage_is_reported_once() {
    let mut p = AcpClient::new(ctx(), "x");
    assert_eq!(p.feed("not json").len(), 1);
    assert!(p.feed("still not json").is_empty());
    assert!(
        p.feed(r#"{"jsonrpc":"2.0","method":"_x.ai/queue/changed","params":{}}"#)
            .is_empty()
    );
    assert!(
        p.feed(r#"{"jsonrpc":"2.0","id":999,"result":{}}"#)
            .is_empty(),
        "unknown response ids are ignored"
    );
}

// ---- Live conversations: one process, several prompts ----

fn say(p: &mut AcpClient, v: Value) -> Vec<Out> {
    p.feed(&v.to_string())
}

fn turn_totals(input: u64, output: u64, ticks: u64) -> Value {
    json!({ "jsonrpc": "2.0", "method": "_x.ai/session_notification", "params": {
        "sessionId": "root",
        "update": { "sessionUpdate": "turn_completed", "usage": {
            "inputTokens": input, "outputTokens": output, "costUsdTicks": ticks,
            "modelUsage": { "fake-1": { "inputTokens": input, "outputTokens": output,
                                        "cachedReadTokens": 0, "costUsdTicks": ticks } } } } } })
}

fn answer(id: u64, stop: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": stop } })
}

/// A client that has done the handshake and sent its first prompt (request id 3).
fn greeted(conversation: bool) -> AcpClient {
    let mut p = AcpClient::new(ctx(), "first").with_conversation(conversation);
    let sent: Vec<Value> = p
        .outgoing()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(sent[0]["method"], "initialize");
    say(
        &mut p,
        json!({ "jsonrpc": "2.0", "id": 1, "result": { "authMethods": [] } }),
    );
    let sent: Vec<Value> = p
        .outgoing()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(sent[0]["method"], "session/new");
    say(
        &mut p,
        json!({ "jsonrpc": "2.0", "id": 2, "result": {
            "sessionId": "root", "models": { "currentModelId": "fake-1" } } }),
    );
    let sent: Vec<Value> = p
        .outgoing()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(sent[0]["method"], "session/prompt");
    assert_eq!(sent[0]["id"], 3);
    p
}

fn usage_of(out: &[Out]) -> Vec<(u64, u64)> {
    out.iter()
        .filter_map(|o| match &o.kind {
            EventKind::Usage(u) => Some((u.input_tokens, u.output_tokens)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_live_conversation_waits_after_a_turn_and_takes_the_next_prompt() {
    let mut p = greeted(true);
    assert!(!p.input_done());
    say(&mut p, turn_totals(100, 10, 20_000_000));
    let first = say(&mut p, answer(3, "end_turn"));
    assert_eq!(
        usage_of(&first),
        [(100, 10)],
        "the turn's usage is reported when it ends"
    );
    assert!(p.turn_done(), "the end of the turn is reported once");
    assert!(!p.turn_done());
    assert!(
        !p.input_done(),
        "the agent keeps its input: more prompts may follow"
    );

    assert!(p.send_prompt("second"));
    let sent: Vec<Value> = p
        .outgoing()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["method"], "session/prompt");
    assert_eq!(sent[0]["params"]["sessionId"], "root");
    assert_eq!(sent[0]["params"]["prompt"][0]["text"], "second");
    let id = sent[0]["id"].as_u64().unwrap();

    say(&mut p, turn_totals(50, 5, 10_000_000));
    let second = say(&mut p, answer(id, "end_turn"));
    assert_eq!(
        usage_of(&second),
        [(50, 5)],
        "only this turn's usage, not the running total"
    );
    assert!(p.turn_done());

    // The end of the conversation adds no usage a second time, and one Finished.
    let end = p.finish();
    assert!(usage_of(&end).is_empty());
    assert_eq!(
        end.iter()
            .filter(|o| matches!(o.kind, EventKind::Finished { .. }))
            .count(),
        1
    );
}

#[test]
fn a_single_prompt_client_is_unchanged_and_takes_no_more_prompts() {
    let mut p = greeted(false);
    say(&mut p, turn_totals(100, 10, 20_000_000));
    let out = say(&mut p, answer(3, "end_turn"));
    assert!(
        usage_of(&out).is_empty(),
        "usage still comes once, at the end"
    );
    assert!(!p.turn_done());
    assert!(p.input_done(), "the input is closed after the one prompt");
    assert!(!p.send_prompt("again"));
    assert_eq!(usage_of(&p.finish()), [(100, 10)]);
}

#[test]
fn a_prompt_cannot_be_sent_before_there_is_a_session_or_after_the_end() {
    let mut early = AcpClient::new(ctx(), "first").with_conversation(true);
    early.outgoing();
    assert!(!early.send_prompt("too soon"));
    let mut p = greeted(true);
    say(&mut p, answer(3, "cancelled"));
    assert!(
        p.input_done(),
        "a turn that did not end well ends the conversation"
    );
    assert!(!p.turn_done());
    assert!(!p.send_prompt("after the end"));
}
