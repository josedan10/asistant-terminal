mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{message, started};
use rook_protocol::{AgentEvent, AgentKind, EventKind};
use rookd::bus::Bus;
use rookd::rpc::{
    ConnState, Ctx, HELLO_REQUIRED, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST,
    METHOD_NOT_FOUND, NEEDS_APPROVAL, PARSE_ERROR, POLICY_DENIED, PROTOCOL_MISMATCH,
    UNKNOWN_APPROVAL, UNKNOWN_SESSION, dispatch,
};
use rookd::sessions::Manager;
use rookd::store::Store;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

struct Harness {
    _dir: tempfile::TempDir,
    ctx: Ctx,
    conn: ConnState,
    shutdown: watch::Receiver<bool>,
}

fn harness() -> Harness {
    harness_with(None)
}

fn harness_with_models_file(path: std::path::PathBuf) -> Harness {
    harness_with(Some(path))
}

fn harness_with(models_file: Option<std::path::PathBuf>) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("rook.db")).unwrap();
    let bus = Bus::new(store, 16);
    let (tx, rx) = watch::channel(false);
    let sessions = Manager::new(
        bus.clone(),
        common::mgr::policy(),
        common::mgr::noop_awake(),
        common::mgr::grace(),
        rookd::profiles::Profiles::default(),
    );
    let sessions = match models_file {
        Some(path) => sessions.with_models_file(path),
        None => sessions,
    };
    let sessions = Arc::new(sessions);
    let teams = Arc::new(rookd::teams::Teams::new(
        sessions.clone(),
        bus.clone(),
        rookd::teams::RolesSource::File(None),
    ));
    let ctx = Ctx {
        bus,
        started: Instant::now(),
        shutdown: tx,
        sessions,
        sync: None,
        teams,
    };
    Harness {
        _dir: dir,
        ctx,
        conn: ConnState::default(),
        shutdown: rx,
    }
}

impl Harness {
    async fn raw(&mut self, line: &str) -> Option<Value> {
        dispatch(&self.ctx, &mut self.conn, line.as_bytes())
            .await
            .map(|s| serde_json::from_str(&s).unwrap())
    }
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let req = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
        self.raw(&req.to_string()).await.expect("a response")
    }
    async fn hello(&mut self) {
        let r = self
            .call("rook.hello", json!({ "protocolVersion": 1 }))
            .await;
        assert_eq!(r["result"]["protocolVersion"], 1, "{r}");
    }
}

fn code(v: &Value) -> i64 {
    v["error"]["code"]
        .as_i64()
        .unwrap_or_else(|| panic!("expected an error: {v}"))
}

// S3.1
#[tokio::test]
async fn hello_returns_versions() {
    let mut h = harness();
    let r = h.call("rook.hello", json!({ "protocolVersion": 1 })).await;
    assert_eq!(r["id"], 7);
    assert_eq!(r["result"]["daemonVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(r["result"]["protocolVersion"], 1);
}

// S3.2
#[tokio::test]
async fn methods_before_hello_are_refused() {
    let mut h = harness();
    assert_eq!(
        code(&h.call("daemon.status", Value::Null).await),
        HELLO_REQUIRED
    );
    assert_eq!(
        code(&h.call("rook.hello", json!({ "protocolVersion": 99 })).await),
        PROTOCOL_MISMATCH
    );
    assert_eq!(
        code(&h.call("daemon.status", Value::Null).await),
        HELLO_REQUIRED
    );
}

// S3.3
#[tokio::test]
async fn protocol_errors_use_json_rpc_codes() {
    let mut h = harness();
    assert_eq!(code(&h.raw("{not json").await.unwrap()), PARSE_ERROR);
    assert_eq!(
        code(&h.raw(r#"{"id":1,"method":"x"}"#).await.unwrap()),
        INVALID_REQUEST
    );
    assert_eq!(
        code(&h.raw(r#"{"jsonrpc":"2.0","id":1}"#).await.unwrap()),
        INVALID_REQUEST
    );
    h.hello().await;
    assert_eq!(
        code(&h.call("nope.nope", Value::Null).await),
        METHOD_NOT_FOUND
    );
    assert_eq!(
        code(&h.call("events.tail", json!({ "limit": 0 })).await),
        INVALID_PARAMS
    );
    assert_eq!(
        code(&h.call("events.tail", json!({ "limit": 501 })).await),
        INVALID_PARAMS
    );
    assert_eq!(
        code(&h.call("events.tail", json!({ "bogus": 1 })).await),
        INVALID_PARAMS
    );
    assert_eq!(code(&h.call("rook.hello", json!({})).await), INVALID_PARAMS);
}

#[tokio::test]
async fn notifications_get_no_response() {
    let mut h = harness();
    let r = h
        .raw(r#"{"jsonrpc":"2.0","method":"rook.hello","params":{"protocolVersion":1}}"#)
        .await;
    assert!(r.is_none());
    assert!(h.conn.hello, "the notification still ran");
}

#[tokio::test]
async fn status_sessions_and_tail() {
    let mut h = harness();
    h.hello().await;
    h.ctx.bus.publish(started("s1", 1)).await.unwrap();
    h.ctx.bus.publish(message("s1", 2, "hi")).await.unwrap();

    let s = h.call("daemon.status", Value::Null).await;
    assert_eq!(s["result"]["pid"], std::process::id());
    assert_eq!(s["result"]["sessions"], 1);

    let list = h.call("sessions.list", json!({})).await;
    assert_eq!(list["result"][0]["id"], "s1");
    assert_eq!(list["result"][0]["agent"], "codex");

    let tail = h
        .call("events.tail", json!({ "sessionId": "s1", "limit": 1 }))
        .await;
    let events = tail["result"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"]["kind"]["text"], "hi");
    assert!(events[0]["seq"].as_i64().unwrap() > 0);
    h.ctx.bus.store().close().await;
}

#[tokio::test]
async fn shutdown_signals_the_server() {
    let mut h = harness();
    h.hello().await;
    let r = h.call("daemon.shutdown", json!({})).await;
    assert_eq!(r["result"]["ok"], true);
    assert!(*h.shutdown.borrow());
}

fn start_params(cwd: &std::path::Path, script: &str) -> Value {
    json!({ "agent": "generic", "command": ["sh", "-c", script], "cwd": cwd })
}

#[tokio::test(flavor = "multi_thread")]
async fn session_methods_validate_params_and_map_errors() {
    let mut h = harness();
    h.hello().await;
    let dir = h._dir.path().to_path_buf();
    let other = tempfile::tempdir().unwrap();

    let relative = json!({ "agent": "generic", "command": ["sh"], "cwd": "rel" });
    assert_eq!(
        code(&h.call("sessions.start", relative).await),
        INVALID_PARAMS
    );
    let empty = json!({ "agent": "generic", "command": [], "cwd": dir });
    assert_eq!(code(&h.call("sessions.start", empty).await), INVALID_PARAMS);
    let bad_env =
        json!({ "agent": "generic", "command": ["sh"], "cwd": dir, "env": { "a-b": "x" } });
    assert_eq!(
        code(&h.call("sessions.start", bad_env).await),
        INVALID_PARAMS
    );
    let huge = json!({ "agent": "generic", "command": ["sh"], "cwd": dir, "rows": 0 });
    assert_eq!(code(&h.call("sessions.start", huge).await), INVALID_PARAMS);

    let mut outside = start_params(other.path(), "true");
    outside["worktree"] = json!(dir);
    assert_eq!(
        code(&h.call("sessions.start", outside).await),
        POLICY_DENIED
    );
    let ask = json!({ "agent": "generic", "command": ["make"], "cwd": dir });
    assert_eq!(code(&h.call("sessions.start", ask).await), NEEDS_APPROVAL);

    for m in ["sessions.stop", "sessions.input", "sessions.attach"] {
        let mut p = json!({ "sessionId": "nope" });
        if m == "sessions.input" {
            p["text"] = json!("x");
        }
        assert_eq!(code(&h.call(m, p).await), UNKNOWN_SESSION, "{m}");
    }
    // No outbox in this harness: attach is refused rather than silently not streaming.
    let r = h
        .call("sessions.start", start_params(&dir, "sleep 30"))
        .await;
    let id = r["result"]["sessionId"].as_str().unwrap().to_string();
    assert_eq!(
        code(&h.call("sessions.attach", json!({ "sessionId": id })).await),
        INTERNAL_ERROR
    );
    let stop = h.call("sessions.stop", json!({ "sessionId": id })).await;
    assert_eq!(stop["result"]["stoppedWith"], "interrupt");
    h.ctx.bus.store().close().await;
}

/// Clicking Terminal used to return -32011: the login shell is not an agent CLI, so no rule matched.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_starts_without_a_policy_rule_for_the_shell() {
    let mut h = harness();
    h.hello().await;
    let dir = h._dir.path().to_path_buf();

    assert_eq!(
        code(&h.call("sessions.terminal", json!({ "cwd": "rel" })).await),
        INVALID_PARAMS
    );
    assert_eq!(
        code(
            &h.call(
                "sessions.terminal",
                json!({ "cwd": dir, "command": ["/bin/sh"] })
            )
            .await
        ),
        INVALID_PARAMS
    );
    assert_eq!(
        code(
            &h.call("sessions.terminal", json!({ "cwd": dir, "rows": 0 }))
                .await
        ),
        INVALID_PARAMS
    );
    // The same shell with a command is still an ordinary start, and `/bin/sh` has no rule.
    assert_eq!(
        code(
            &h.call(
                "sessions.start",
                json!({ "agent": "generic", "command": ["/bin/sh", "-c", "true"], "cwd": dir }),
            )
            .await
        ),
        NEEDS_APPROVAL
    );

    let r = h.call("sessions.terminal", json!({ "cwd": dir })).await;
    let id = r["result"]["sessionId"]
        .as_str()
        .unwrap_or_else(|| panic!("terminal did not start: {r}"))
        .to_string();
    assert!(r["result"]["pid"].as_u64().unwrap() > 0);
    // A login shell ignores the interrupt (that is how Ctrl-C works), so the stop may escalate.
    let stop = h.call("sessions.stop", json!({ "sessionId": id })).await;
    assert!(
        matches!(
            stop["result"]["stoppedWith"].as_str(),
            Some("interrupt" | "terminate" | "kill")
        ),
        "{stop}"
    );
    h.ctx.bus.store().close().await;
}

// R7 over RPC: start → attach (replay) → input → streamed output → exit notification.
#[tokio::test(flavor = "multi_thread")]
async fn attach_streams_output_then_exit() {
    let mut h = harness();
    let (tx, mut rx) = mpsc::channel(64);
    h.conn = ConnState::with_outbox(tx);
    h.hello().await;
    let dir = h._dir.path().to_path_buf();

    let r = h
        .call(
            "sessions.start",
            start_params(&dir, "echo hello; read x; echo got-$x"),
        )
        .await;
    let id = r["result"]["sessionId"].as_str().unwrap().to_string();
    assert!(r["result"]["pid"].as_u64().unwrap() > 0);

    let attach = h.call("sessions.attach", json!({ "sessionId": id })).await;
    assert_eq!(attach["result"]["state"], "running");
    let mut seen = common::b64_decode(attach["result"]["replay"].as_str().unwrap());
    assert_eq!(
        code(&h.call("sessions.attach", json!({ "sessionId": id })).await),
        INVALID_PARAMS
    );
    h.conn.reply_sent();

    let live = h.call("sessions.live", json!({})).await;
    assert_eq!(live["result"][0]["id"], id.as_str());
    let status = h.call("daemon.status", Value::Null).await;
    assert_eq!(status["result"]["running"], 1);

    let ok = h
        .call(
            "sessions.input",
            json!({ "sessionId": id, "text": "abc\n" }),
        )
        .await;
    assert_eq!(ok["result"]["ok"], true);

    let deadline = Instant::now() + Duration::from_secs(10);
    let exit = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = tokio::time::timeout(left, rx.recv())
            .await
            .expect("timed out")
            .unwrap();
        let msg: Value = serde_json::from_str(&line).unwrap();
        match msg["method"].as_str() {
            Some("session.output") => {
                assert_eq!(msg["params"]["sessionId"], id.as_str());
                seen.extend(common::b64_decode(msg["params"]["data"].as_str().unwrap()));
            }
            Some("session.exit") => break msg,
            _ => {} // responses to the calls above
        }
    };
    let text = String::from_utf8_lossy(&seen);
    assert!(
        text.contains("hello") && text.contains("got-abc"),
        "{text:?}"
    );
    assert_eq!(exit["params"]["state"], "done");
    assert_eq!(h.conn.attached(), 1);
    let d = h.call("sessions.detach", json!({ "sessionId": id })).await;
    assert_eq!(d["result"]["ok"], true);
    assert_eq!(h.conn.attached(), 0);
    h.ctx.bus.store().close().await;
}

#[tokio::test]
async fn usage_rollups_over_rpc() {
    let mut h = harness();
    h.hello().await;
    let ev = rook_protocol::AgentEvent {
        session_id: "s1".into(),
        parent_id: None,
        agent: rook_protocol::AgentKind::Claude,
        ts: 1,
        kind: rook_protocol::EventKind::Usage(rook_protocol::UsageEvent {
            model: Some("claude-sonnet-5-5".into()),
            input_tokens: 1_000_000,
            output_tokens: 0,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_usd: None,
            cost_source: None,
        }),
    };
    h.ctx.bus.publish(ev).await.unwrap();
    let r = h
        .call("usage.rollups", json!({ "scope": "session", "key": "s1" }))
        .await;
    assert_eq!(r["result"]["priceVersion"], rookd::prices::BUILTIN_VERSION);
    let row = &r["result"]["rows"][0];
    assert_eq!(row["model"], "claude-sonnet-5-5");
    assert_eq!(row["costEstimatedUsd"], 2.0);
    assert_eq!(
        code(&h.call("usage.rollups", json!({ "scope": "week" })).await),
        INVALID_PARAMS
    );
    assert_eq!(
        code(
            &h.call("usage.rollups", json!({ "scope": "day", "limit": 0 }))
                .await
        ),
        INVALID_PARAMS
    );
    h.ctx.bus.store().close().await;
}

// S1.2 and the flag-injection guard.
#[tokio::test]
async fn adapter_start_params_are_validated() {
    let mut h = harness();
    h.hello().await;
    let dir = h._dir.path().to_path_buf();
    let cases = [
        json!({ "adapter": "claude", "command": ["claude"], "prompt": "x", "cwd": dir }),
        json!({ "cwd": dir }),
        json!({ "adapter": "claude", "cwd": dir }),
        json!({ "adapter": "claude", "prompt": "  ", "cwd": dir }),
        json!({ "adapter": "claude", "prompt": "--dangerously-skip-permissions", "cwd": dir }),
        json!({ "adapter": "claude", "prompt": "x", "model": "--yolo", "cwd": dir }),
        json!({ "adapter": "claude", "prompt": "x", "model": "a b", "cwd": dir }),
        json!({ "adapter": "claude", "prompt": "x", "agent": "codex", "cwd": dir }),
        json!({ "command": ["sh"], "cwd": dir }),
        json!({ "agent": "generic", "command": ["sh"], "prompt": "x", "cwd": dir }),
        json!({ "adapter": "nope", "prompt": "x", "cwd": dir }),
        // sandbox: codex only, never danger-full-access, never with a plain command
        json!({ "adapter": "claude", "prompt": "x", "sandbox": "read-only", "cwd": dir }),
        json!({ "adapter": "codex", "prompt": "x", "sandbox": "danger-full-access", "cwd": dir }),
        json!({ "agent": "codex", "command": ["codex"], "sandbox": "read-only", "cwd": dir }),
        json!({ "adapter": "codex", "prompt": "-c x", "cwd": dir }),
        // grok (ACP): the agent picks its model; no sandbox flag
        json!({ "adapter": "grok", "prompt": "x", "model": "grok-4.7", "cwd": dir }),
        json!({ "adapter": "grok", "prompt": "x", "sandbox": "read-only", "cwd": dir }),
    ];
    for p in cases {
        assert_eq!(
            code(&h.call("sessions.start", p.clone()).await),
            INVALID_PARAMS,
            "{p}"
        );
    }
    // A valid adapter request reaches the policy: `claude` has no rule in this harness.
    let ok = json!({ "adapter": "claude", "prompt": "hi", "model": "claude-sonnet-5-5[1m]", "cwd": dir });
    assert_eq!(code(&h.call("sessions.start", ok).await), NEEDS_APPROVAL);
    let codex =
        json!({ "adapter": "codex", "prompt": "hi", "sandbox": "workspace-write", "cwd": dir });
    assert_eq!(code(&h.call("sessions.start", codex).await), NEEDS_APPROVAL);
    let grok = json!({ "adapter": "grok", "prompt": "hi", "cwd": dir });
    assert_eq!(code(&h.call("sessions.start", grok).await), NEEDS_APPROVAL);
    h.ctx.bus.store().close().await;
}

#[tokio::test]
async fn the_approvals_inbox_lists_and_refuses_unknown_answers() {
    let mut h = harness();
    h.hello().await;
    let list = h.call("approvals.list", json!({})).await;
    assert_eq!(list["result"]["approvals"], json!([]));
    let unknown = h
        .call("approvals.resolve", json!({ "id": "s1.a0", "allow": true }))
        .await;
    assert_eq!(code(&unknown), UNKNOWN_APPROVAL);
    for bad in [
        json!({ "id": "x" }),
        json!({ "id": "x", "allow": "yes" }),
        json!({ "id": "x", "allow": true, "extra": 1 }),
    ] {
        assert_eq!(
            code(&h.call("approvals.resolve", bad.clone()).await),
            INVALID_PARAMS,
            "{bad}"
        );
    }
    h.ctx.bus.store().close().await;
}

#[tokio::test]
async fn usage_plans_returns_the_newest_reading_per_window() {
    let mut h = harness();
    h.hello().await;
    let plan = |pct: f32, at: u64| {
        rook_protocol::EventKind::Plan(rook_protocol::PlanUsageSnapshot {
            provider: rook_protocol::Provider::Anthropic,
            account: "default".into(),
            plan: None,
            window: rook_protocol::PlanWindow::FiveHour,
            used_pct: Some(pct),
            used: None,
            limit: None,
            unit: None,
            resets_at: None,
            source: rook_protocol::UsageSource::Reported,
            observed_at: at,
        })
    };
    for (pct, at) in [(10.0, 2), (99.0, 1), (20.0, 3)] {
        let ev = rook_protocol::AgentEvent {
            session_id: "s".into(),
            parent_id: None,
            agent: rook_protocol::AgentKind::Claude,
            ts: at,
            kind: plan(pct, at),
        };
        h.ctx.bus.publish(ev).await.unwrap();
    }
    let r = h.call("usage.plans", json!({})).await;
    let rows = r["result"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["usedPct"], 20.0,
        "an older reading never overwrites a newer one"
    );
    assert_eq!(rows[0]["window"], "5h");
    h.ctx.bus.store().close().await;
}

// 3A R3: events.page pages a session's events backwards.
#[tokio::test]
async fn events_page_pages_backwards_and_validates() {
    let mut h = harness();
    h.hello().await;
    for i in 0..3 {
        h.ctx
            .bus
            .publish(message("s1", i, &format!("m{i}")))
            .await
            .unwrap();
    }
    let p1 = h
        .call("events.page", json!({ "sessionId": "s1", "limit": 2 }))
        .await;
    let events = p1["result"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["event"]["kind"]["text"], "m1");
    let before = p1["result"]["nextBefore"].clone();
    assert!(before.is_i64());
    let p2 = h
        .call(
            "events.page",
            json!({ "sessionId": "s1", "beforeSeq": before, "limit": 2 }),
        )
        .await;
    assert_eq!(p2["result"]["events"][0]["event"]["kind"]["text"], "m0");
    assert!(p2["result"]["nextBefore"].is_null());
    for bad in [
        json!({}),
        json!({ "sessionId": "s1", "limit": 0 }),
        json!({ "sessionId": "s1", "limit": 501 }),
        json!({ "sessionId": "s1", "extra": 1 }),
    ] {
        assert_eq!(code(&h.call("events.page", bad).await), INVALID_PARAMS);
    }
    h.ctx.bus.store().close().await;
}

/// A harness whose `sync.*` calls use an in-memory token store (no OS keychain in tests).
fn sync_harness() -> (Harness, Arc<rookd::sync::token::MemoryTokens>) {
    let mut h = harness();
    let tokens = Arc::new(rookd::sync::token::MemoryTokens::default());
    let service = rookd::sync::service::SyncService::new(
        h._dir.path().join("sync.json"),
        tokens.clone(),
        h.ctx.bus.clone(),
        h.ctx.sessions.clone(),
    );
    h.ctx.sync = Some(service);
    (h, tokens)
}

// 5B R5: sync is off by default; enabling takes the token once and nothing ever echoes it.
#[tokio::test(flavor = "multi_thread")]
async fn sync_is_off_until_enabled_and_never_echoes_the_token() {
    use rookd::sync::token::TokenStore;
    let (mut h, tokens) = sync_harness();
    h.hello().await;
    let off = h.call("sync.status", json!({})).await;
    assert_eq!(off["result"]["enabled"], false);
    assert_eq!(off["result"]["state"], "off");

    let on = h
        .call(
            "sync.enable",
            json!({ "relayUrl": "wss://relay.invalid.example", "token": "rkd_top_secret_value" }),
        )
        .await;
    assert_eq!(on["result"]["ok"], true);
    assert_eq!(tokens.get(), Ok(Some("rkd_top_secret_value".into())));

    let status = h.call("sync.status", json!({})).await;
    assert_eq!(status["result"]["enabled"], true);
    assert_eq!(
        status["result"]["relayUrl"],
        "wss://relay.invalid.example/ws"
    );
    for reply in [&on, &status] {
        let text = reply.to_string();
        assert!(!text.contains("rkd_top_secret_value"), "{text}");
    }

    let off = h.call("sync.disable", json!({})).await;
    assert_eq!(off["result"]["ok"], true);
    assert_eq!(tokens.get(), Ok(None));
    assert_eq!(
        h.call("sync.status", json!({})).await["result"]["state"],
        "off"
    );
    h.ctx.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_enable_refuses_bad_input_without_echoing_it() {
    let (mut h, tokens) = sync_harness();
    h.hello().await;
    use rookd::sync::token::TokenStore;
    for params in [
        json!({ "relayUrl": "http://relay.example.com", "token": "rkd_ok" }),
        json!({ "relayUrl": "wss://relay.example.com", "token": "has a space rkd_leak" }),
        json!({ "relayUrl": "wss://user:pw@relay.example.com", "token": "rkd_ok" }),
        json!({ "relayUrl": "wss://relay.example.com" }),
        json!({ "relayUrl": "wss://relay.example.com", "token": "rkd_ok", "extra": true }),
    ] {
        let reply = h.call("sync.enable", params).await;
        assert_eq!(code(&reply), INVALID_PARAMS, "{reply}");
        assert!(!reply.to_string().contains("rkd_leak"), "{reply}");
    }
    assert_eq!(tokens.get(), Ok(None), "a refused request stores nothing");
    assert_eq!(
        h.call("sync.status", json!({})).await["result"]["enabled"],
        false
    );
    h.ctx.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_calls_say_so_when_the_daemon_has_no_sync() {
    let mut h = harness();
    h.hello().await;
    for (method, params) in [
        ("sync.status", json!({})),
        ("sync.disable", json!({})),
        (
            "sync.enable",
            json!({ "relayUrl": "wss://r.example.com", "token": "rkd_x" }),
        ),
    ] {
        assert_eq!(
            code(&h.call(method, params).await),
            INTERNAL_ERROR,
            "{method}"
        );
    }
    h.ctx.bus.store().close().await;
}

fn started_with(
    session: &str,
    parent: Option<&str>,
    agent: AgentKind,
    model: &str,
    ts: u64,
) -> AgentEvent {
    AgentEvent {
        session_id: session.into(),
        parent_id: parent.map(String::from),
        agent,
        ts,
        kind: EventKind::Started {
            cwd: "/work".into(),
            model: Some(model.into()),
            task: None,
        },
    }
}

// The launcher's dropdown: built-in Claude models, models sessions really used, and the user's own.
#[tokio::test(flavor = "multi_thread")]
async fn models_list_combines_builtin_recent_and_custom_models() {
    let mut h = harness();
    h.hello().await;
    let bus = h.ctx.bus.clone();
    for ev in [
        started_with("s1", None, AgentKind::Codex, "gpt-5.5", 10),
        started_with("s2", None, AgentKind::Claude, "claude-opus-5-5", 20),
        // A subagent's model is not a choice the user made.
        started_with(
            "s2:a",
            Some("s2"),
            AgentKind::Claude,
            "claude-haiku-5-5-sub",
            30,
        ),
        started_with("s3", None, AgentKind::Codex, "gpt-5.5", 40),
        started_with("s4", None, AgentKind::Codex, "codex-mini", 50),
    ] {
        bus.publish(ev).await.unwrap();
    }
    let r = h.call("models.list", json!({})).await;
    let res = &r["result"];
    let ids = |k: &str| -> Vec<String> {
        res[k]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        ids("claude"),
        [
            "claude-fable-5-2",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5"
        ]
    );
    assert_eq!(res["claude"][1]["label"], "Opus 5.5");
    assert_eq!(res["claude"][0]["source"], "builtin");
    let codex = ids("codex");
    assert_eq!(
        &codex[..6],
        rookd::models::CODEX_BUILTIN,
        "the documented models come first"
    );
    assert_eq!(
        &codex[6..],
        ["codex-mini", "gpt-5.5"],
        "then those used, newest first, once each"
    );
    assert_eq!(res["codex"][0]["label"], "GPT-6.2 Astra");
    assert_eq!(res["codex"][0]["source"], "builtin");
    assert_eq!(res["codex"][6]["source"], "recent");
    assert!(res["grok"].as_array().unwrap().is_empty());
    assert!(res.get("warning").is_none());
    assert_eq!(
        code(&h.call("models.list", json!({ "x": 1 })).await),
        INVALID_PARAMS
    );
    h.ctx.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn models_list_reads_the_users_models_file_and_survives_a_broken_one() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("models.json");
    let mut h = harness_with_models_file(file.clone());
    h.hello().await;
    std::fs::write(
        &file,
        r#"{"claude":["claude-mine"],"codex":["my-codex","--bad"]}"#,
    )
    .unwrap();
    let r = h.call("models.list", json!({})).await;
    assert_eq!(r["result"]["claude"][0]["id"], "claude-mine");
    assert_eq!(r["result"]["claude"][0]["source"], "custom");
    let codex: Vec<&str> = r["result"]["codex"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert_eq!(codex[0], "my-codex", "the user's own come first");
    assert!(
        !codex.contains(&"--bad"),
        "an id that could be a flag is dropped"
    );

    std::fs::write(&file, "not json").unwrap();
    let r = h.call("models.list", json!({})).await;
    assert!(
        r["result"]["warning"]
            .as_str()
            .unwrap()
            .contains("models.json ignored")
    );
    assert_eq!(
        r["result"]["claude"].as_array().unwrap().len(),
        4,
        "the built-in list stays"
    );
    h.ctx.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_audit_pages_the_remote_command_log_newest_first() {
    let mut h = harness();
    h.hello().await;
    for n in 1..=3u64 {
        h.ctx
            .bus
            .store()
            .append_audit(rookd::store::AuditEntry {
                id: 0,
                ts: n,
                user_id: "user-a".into(),
                command_id: format!("c{n}"),
                kind: "stop".into(),
                target: Some("s1".into()),
                ok: n != 2,
                reason: (n == 2).then(|| "unknown session".to_string()),
            })
            .await
            .unwrap();
    }
    let page = h.call("sync.audit", json!({ "limit": 2 })).await;
    let entries = page["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["commandId"], "c3");
    assert_eq!(entries[0]["userId"], "user-a");
    let before = page["result"]["nextBefore"].clone();
    assert!(before.is_i64());
    let rest = h
        .call("sync.audit", json!({ "before": before, "limit": 2 }))
        .await;
    let entries = rest["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["commandId"], "c1");
    assert_eq!(entries[0]["ok"], true);
    assert!(rest["result"]["nextBefore"].is_null(), "the end");
    for bad in [
        json!({ "limit": 0 }),
        json!({ "limit": 201 }),
        json!({ "x": 1 }),
    ] {
        assert_eq!(code(&h.call("sync.audit", bad).await), INVALID_PARAMS);
    }
    h.ctx.bus.store().close().await;
}

// 5E: the project registry over RPC.
#[tokio::test(flavor = "multi_thread")]
async fn projects_are_added_listed_and_removed_over_rpc() {
    let mut h = harness();
    h.hello().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();

    let empty = h.call("projects.list", json!({})).await;
    assert_eq!(empty["result"]["projects"], json!([]));
    assert_eq!(empty["result"]["restricts"], false);

    let added = h
        .call("projects.add", json!({ "name": "api", "path": path }))
        .await;
    assert_eq!(added["result"]["project"]["id"], "api", "{added}");
    let list = h.call("projects.list", json!({})).await;
    assert_eq!(list["result"]["restricts"], true);
    assert_eq!(list["result"]["projects"][0]["id"], "api");

    let dup = h
        .call("projects.add", json!({ "name": "api", "path": path }))
        .await;
    assert_eq!(code(&dup), INVALID_PARAMS);

    let gone = h.call("projects.remove", json!({ "name": "api" })).await;
    assert_eq!(gone["result"]["ok"], true);
    assert_eq!(
        h.call("projects.list", json!({})).await["result"]["restricts"],
        false
    );
    assert_eq!(
        code(&h.call("projects.remove", json!({ "name": "api" })).await),
        INVALID_PARAMS
    );
    h.ctx.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn project_calls_refuse_bad_input() {
    let mut h = harness();
    h.hello().await;
    for params in [
        json!({ "name": "has space", "path": "/tmp" }),
        json!({ "name": "ok", "path": "/definitely/not/a/folder" }),
        json!({ "name": "ok" }),
        json!({ "name": "ok", "path": "/tmp", "extra": 1 }),
    ] {
        let reply = h.call("projects.add", params).await;
        assert_eq!(code(&reply), INVALID_PARAMS, "{reply}");
    }
    assert_eq!(
        h.call("projects.list", json!({})).await["result"]["projects"],
        json!([])
    );
    h.ctx.bus.store().close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_list_stays_inside_the_projects() {
    let mut h = harness();
    h.hello().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let api = root.join("api");
    std::fs::create_dir_all(api.join("src")).unwrap();
    std::fs::write(api.join("README.md"), "x").unwrap();
    std::fs::create_dir_all(root.join("secret")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("secret"), api.join("escape")).unwrap();

    // Nothing registered allows nothing.
    let none = h.call("files.list", json!({ "path": api })).await;
    assert_eq!(code(&none), INVALID_PARAMS, "{none}");

    let added = h
        .call("projects.add", json!({ "name": "api", "path": api }))
        .await;
    assert_eq!(added["result"]["project"]["id"], "api", "{added}");

    let top = h.call("files.list", json!({ "path": api })).await;
    assert_eq!(top["result"]["path"], api.to_str().unwrap(), "{top}");
    assert_eq!(top["result"]["parent"], Value::Null);
    assert_eq!(top["result"]["truncated"], false);
    assert_eq!(top["result"]["entries"][0]["name"], "src");
    assert_eq!(top["result"]["entries"][0]["kind"], "dir");
    assert_eq!(
        top["result"]["entries"].as_array().unwrap().last().unwrap(),
        &json!({ "name": "README.md", "kind": "file" })
    );

    let child = h
        .call("files.list", json!({ "path": api.join("src") }))
        .await;
    assert_eq!(child["result"]["parent"], api.to_str().unwrap(), "{child}");
    assert_eq!(child["result"]["entries"], json!([]));

    #[cfg(unix)]
    {
        assert!(
            top["result"]["entries"]
                .as_array()
                .unwrap()
                .contains(&json!({ "name": "escape", "kind": "link" }))
        );
        let link = h
            .call("files.list", json!({ "path": api.join("escape") }))
            .await;
        assert_eq!(code(&link), INVALID_PARAMS, "{link}");
    }
    for params in [
        json!({ "path": root }),
        json!({ "path": api.join("..") }),
        json!({ "path": "api" }),
        json!({ "path": api.join("missing") }),
        json!({ "path": api.join("README.md") }),
        json!({ "path": api, "extra": 1 }),
        json!({}),
    ] {
        let reply = h.call("files.list", params.clone()).await;
        assert_eq!(code(&reply), INVALID_PARAMS, "{params} {reply}");
    }
    h.ctx.bus.store().close().await;
}

// 5E: sync.pair refuses bad input before any network, never echoes the code, stores nothing.
#[tokio::test(flavor = "multi_thread")]
async fn sync_pair_refuses_bad_input_without_echoing_it() {
    use rookd::sync::token::TokenStore;
    let (mut h, tokens) = sync_harness();
    h.hello().await;
    for params in [
        json!({ "relayUrl": "wss://relay.example.com", "code": "rkp_not-a-real-code-leak" }),
        json!({ "relayUrl": "http://relay.example.com", "code": format!("rkp_{}", "a".repeat(64)) }),
        json!({ "relayUrl": "wss://relay.example.com" }),
        json!({ "relayUrl": "wss://relay.example.com", "code": "x", "token": "rkd_ok" }),
    ] {
        let reply = h.call("sync.pair", params).await;
        assert_eq!(code(&reply), INVALID_PARAMS, "{reply}");
        assert!(
            !reply.to_string().contains("not-a-real-code-leak"),
            "{reply}"
        );
    }
    assert_eq!(tokens.get(), Ok(None));
    assert_eq!(
        h.call("sync.status", json!({})).await["result"]["enabled"],
        false
    );
    h.ctx.bus.store().close().await;
}

// Conversations over RPC: replies are validated before anything runs, and only Claude Code can
// start a conversation.
#[tokio::test(flavor = "multi_thread")]
async fn replies_and_conversations_are_validated() {
    let mut h = harness();
    h.hello().await;
    let dir = h._dir.path().to_path_buf();

    // Bad text is refused before the session is even looked up.
    for text in [
        "",
        "   ",
        "has\u{0}nul",
        "-looks like a flag",
        &"x".repeat(20_001),
    ] {
        let r = h
            .call("sessions.reply", json!({ "sessionId": "s1", "text": text }))
            .await;
        assert_eq!(code(&r), INVALID_PARAMS, "{text:?}");
    }
    assert_eq!(
        code(&h.call("sessions.reply", json!({ "sessionId": "s1" })).await),
        INVALID_PARAMS,
        "text is required"
    );
    assert_eq!(
        code(
            &h.call(
                "sessions.reply",
                json!({ "sessionId": "s1", "text": "hi", "x": 1 })
            )
            .await
        ),
        INVALID_PARAMS,
        "unknown fields are refused"
    );
    assert_eq!(
        code(
            &h.call(
                "sessions.reply",
                json!({ "sessionId": "nope", "text": "hello" })
            )
            .await
        ),
        UNKNOWN_SESSION
    );

    // A PTY session is not a conversation.
    let r = h
        .call("sessions.start", start_params(&dir, "sleep 30"))
        .await;
    let id = r["result"]["sessionId"].as_str().unwrap().to_string();
    let r = h
        .call(
            "sessions.reply",
            json!({ "sessionId": id, "text": "hello" }),
        )
        .await;
    assert!(r["error"].is_object(), "{r}");
    h.call("sessions.stop", json!({ "sessionId": id })).await;

    // Only a structured session can be a conversation, not a PTY one.
    let p = json!({
        "agent": "generic", "command": ["sleep", "30"], "cwd": dir, "conversation": true
    });
    assert_eq!(code(&h.call("sessions.start", p).await), INVALID_PARAMS);
    h.ctx.bus.store().close().await;
}

// A permission prompt from Claude Code is refused before it can reach the inbox unless it names a
// real tool and a live session with the right secret.
#[tokio::test(flavor = "multi_thread")]
async fn permission_asks_are_validated() {
    let mut h = harness();
    h.hello().await;
    let ask = |tool: &str| json!({ "sessionId": "s1", "secret": "x", "tool": tool, "input": {} });
    for tool in ["", "bad\u{1b}name", &"t".repeat(201)] {
        assert_eq!(
            code(&h.call("approvals.ask", ask(tool)).await),
            INVALID_PARAMS,
            "{tool:?}"
        );
    }
    assert_eq!(
        code(&h.call("approvals.ask", json!({ "sessionId": "s1" })).await),
        INVALID_PARAMS
    );
    assert_eq!(
        code(&h.call("approvals.ask", ask("Edit")).await),
        UNKNOWN_SESSION
    );
}

// Teams over RPC: the preview routes a task without starting anything, and bad input is refused
// with the code that says why (-32602 invalid params, -32016 unknown team).
#[tokio::test]
async fn teams_plan_previews_the_routing_and_bad_input_is_refused() {
    let mut h = harness();
    h.hello().await;
    let plan = h.call("teams.plan", json!({ "complexity": "high" })).await;
    assert_eq!(plan["result"]["profile"], "balanced", "{plan}");
    assert_eq!(
        plan["result"]["roles"]["coder"]["picks"][0]["model"], "claude-opus-5-5",
        "{plan}"
    );
    assert_eq!(
        code(&h.call("teams.plan", json!({ "profile": "nope" })).await),
        -32602
    );
    assert_eq!(
        code(&h.call("teams.get", json!({ "teamId": "t1" })).await),
        -32016
    );
    assert_eq!(
        code(
            &h.call("teams.start", json!({ "goal": "x", "cwd": "relative" }))
                .await
        ),
        -32602
    );
    // A follow-up needs a goal, and a team that exists.
    assert_eq!(
        code(
            &h.call("teams.followUp", json!({ "teamId": "t1", "goal": " " }))
                .await
        ),
        -32602
    );
    assert_eq!(
        code(
            &h.call(
                "teams.followUp",
                json!({ "teamId": "t1", "goal": "x".repeat(4_001) })
            )
            .await
        ),
        -32602
    );
    assert_eq!(
        code(
            &h.call(
                "teams.followUp",
                json!({ "teamId": "t1", "goal": "open the pull request" })
            )
            .await
        ),
        -32016
    );
    assert_eq!(h.call("teams.list", json!({})).await["result"], json!([]));
}

// Model choice and shared context over RPC: bad input is refused with -32602, an unknown session
// with -32012, and a role choice on an unknown team with -32016.
#[tokio::test]
async fn model_share_and_role_choices_are_checked_over_rpc() {
    let mut h = harness();
    h.hello().await;
    assert_eq!(
        code(
            &h.call(
                "sessions.setModel",
                json!({ "sessionId": "s1", "model": "-x" })
            )
            .await
        ),
        -32602
    );
    assert_eq!(
        code(
            &h.call(
                "sessions.setModel",
                json!({ "sessionId": "nope", "model": "claude-opus-5-5" })
            )
            .await
        ),
        -32012
    );
    // A sandbox is read-only or workspace-write; full access is never offered.
    assert_eq!(
        code(
            &h.call(
                "sessions.setSandbox",
                json!({ "sessionId": "s1", "sandbox": "danger-full-access" })
            )
            .await
        ),
        -32602
    );
    assert_eq!(
        code(
            &h.call(
                "sessions.setSandbox",
                json!({ "sessionId": "nope", "sandbox": "workspace-write" })
            )
            .await
        ),
        -32012
    );
    assert_eq!(
        code(
            &h.call(
                "sessions.share",
                json!({ "sessionId": "nope", "source": "t", "text": "x" })
            )
            .await
        ),
        -32012
    );
    assert_eq!(
        code(
            &h.call("sessions.shared", json!({ "sessionId": "nope" }))
                .await
        ),
        -32012
    );
    assert_eq!(
        code(
            &h.call(
                "teams.setRole",
                json!({ "teamId": "t1", "role": "coder", "agent": "claude", "model": null })
            )
            .await
        ),
        -32016
    );
}

// The Changes tab: the folder comes from the daemon's record of the session, never the caller.
#[tokio::test]
async fn session_changes_diff_the_sessions_own_folder() {
    let mut h = harness();
    h.hello().await;
    assert_eq!(
        code(
            &h.call("sessions.changes", json!({ "sessionId": "nope" }))
                .await
        ),
        -32012
    );
    assert_eq!(
        code(
            &h.call(
                "sessions.changes",
                json!({ "sessionId": "s1", "cwd": "/etc" })
            )
            .await
        ),
        -32602,
        "no path from the caller"
    );

    let repo_dir = tempfile::tempdir().unwrap();
    let repo = repo_dir.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "-C",
            ])
            .arg(&repo)
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "first"]);
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();

    let mut ev = common::started("s1", 1);
    ev.kind = rook_protocol::EventKind::Started {
        cwd: repo.display().to_string(),
        model: None,
        task: None,
    };
    h.ctx.bus.store().append(ev).await.unwrap();

    let r = h
        .call("sessions.changes", json!({ "sessionId": "s1" }))
        .await;
    let c = &r["result"];
    assert_eq!(c["git"], true, "{r}");
    assert_eq!(c["against"], "head");
    assert!(c["patch"].as_str().unwrap().contains("-one\n+two\n"), "{r}");
}

// Assisted mode over RPC: it only goes with a structured conversation, the call takes exactly a
// session and a flag, and an unknown session is -32012.
#[tokio::test(flavor = "multi_thread")]
async fn assisted_mode_is_only_for_structured_conversations() {
    let mut h = harness();
    h.hello().await;
    let dir = h._dir.path().to_path_buf();
    for p in [
        // A terminal command, a single run, and no adapter at all.
        json!({ "agent": "generic", "command": ["sleep", "30"], "cwd": dir, "assisted": true }),
        json!({ "agent": "generic", "command": ["sleep", "30"], "cwd": dir,
                "conversation": true, "assisted": true }),
        json!({ "adapter": "claude", "prompt": "hi", "cwd": dir, "assisted": true }),
    ] {
        assert_eq!(
            code(&h.call("sessions.start", p.clone()).await),
            INVALID_PARAMS,
            "{p}"
        );
    }
    assert_eq!(
        code(
            &h.call(
                "sessions.setAssisted",
                json!({ "sessionId": "nope", "assisted": true })
            )
            .await
        ),
        UNKNOWN_SESSION
    );
    for bad in [
        json!({ "sessionId": "s1" }),
        json!({ "assisted": true }),
        json!({ "sessionId": "s1", "assisted": "yes" }),
        json!({ "sessionId": "s1", "assisted": true, "shell": "/bin/zsh" }),
    ] {
        assert_eq!(
            code(&h.call("sessions.setAssisted", bad.clone()).await),
            INVALID_PARAMS,
            "{bad}"
        );
    }
    h.ctx.bus.store().close().await;
}
