mod common;

use std::time::Instant;

use common::{message, started};
use rookd::bus::Bus;
use rookd::rpc::{
    ConnState, Ctx, HELLO_REQUIRED, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR,
    PROTOCOL_MISMATCH, dispatch,
};
use rookd::store::Store;
use serde_json::{Value, json};
use tokio::sync::watch;

struct Harness {
    _dir: tempfile::TempDir,
    ctx: Ctx,
    conn: ConnState,
    shutdown: watch::Receiver<bool>,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("rook.db")).unwrap();
    let (tx, rx) = watch::channel(false);
    let ctx = Ctx {
        bus: Bus::new(store, 16),
        started: Instant::now(),
        shutdown: tx,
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
