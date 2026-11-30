//! JSON-RPC 2.0 dispatch. One request per line in, one response per line out.
//!
//! Every connection must start with `rook.hello` (protocol version check). Params are never
//! logged: only method names and error codes.

use std::time::Instant;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::PROTOCOL_VERSION;
use crate::bus::Bus;

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const HELLO_REQUIRED: i64 = -32002;
pub const PROTOCOL_MISMATCH: i64 = -32003;

pub const MAX_TAIL: u32 = 500;

pub struct Ctx {
    pub bus: Bus,
    pub started: Instant,
    pub shutdown: watch::Sender<bool>,
}

#[derive(Default)]
pub struct ConnState {
    pub hello: bool,
}

#[derive(Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn params<T: DeserializeOwned>(p: Value) -> Result<T, RpcError> {
    let p = if p.is_null() { json!({}) } else { p };
    serde_json::from_value(p).map_err(|e| RpcError::new(INVALID_PARAMS, e.to_string()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HelloParams {
    protocol_version: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TailParams {
    session_id: Option<String>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// Handle one raw line. Returns the response line (`None` for notifications).
pub async fn dispatch(ctx: &Ctx, conn: &mut ConnState, line: &[u8]) -> Option<String> {
    let msg: Value = match serde_json::from_slice(line) {
        Ok(v) => v,
        Err(_) => return Some(error_response(Value::Null, PARSE_ERROR, "parse error").to_string()),
    };
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str);
    let (Some(method), Some("2.0")) = (method, msg.get("jsonrpc").and_then(Value::as_str)) else {
        let id = id.unwrap_or(Value::Null);
        return Some(error_response(id, INVALID_REQUEST, "invalid request").to_string());
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = call(ctx, conn, method, params).await;
    if let Err(e) = &result {
        tracing::debug!(method, code = e.code, "rpc error");
    }
    let id = id?; // a notification gets no response
    Some(
        match result {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
            Err(e) => error_response(id, e.code, &e.message),
        }
        .to_string(),
    )
}

async fn call(ctx: &Ctx, conn: &mut ConnState, method: &str, p: Value) -> Result<Value, RpcError> {
    if method == "rook.hello" {
        let HelloParams { protocol_version } = params(p)?;
        if protocol_version != PROTOCOL_VERSION {
            return Err(RpcError::new(
                PROTOCOL_MISMATCH,
                format!(
                    "protocol v{protocol_version} not supported (daemon speaks v{PROTOCOL_VERSION})"
                ),
            ));
        }
        conn.hello = true;
        return Ok(json!({
            "daemonVersion": env!("CARGO_PKG_VERSION"),
            "protocolVersion": PROTOCOL_VERSION,
        }));
    }
    if !conn.hello {
        return Err(RpcError::new(HELLO_REQUIRED, "send rook.hello first"));
    }
    let internal = |e: crate::store::StoreError| RpcError::new(INTERNAL_ERROR, e.to_string());
    match method {
        "daemon.status" => {
            let NoParams {} = params(p)?;
            let sessions = ctx.bus.store().sessions_async().await.map_err(internal)?;
            Ok(json!({
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "uptimeMs": ctx.started.elapsed().as_millis() as u64,
                "sessions": sessions.len(),
            }))
        }
        "daemon.shutdown" => {
            let NoParams {} = params(p)?;
            tracing::info!("shutdown requested over IPC");
            let _ = ctx.shutdown.send(true);
            Ok(json!({ "ok": true }))
        }
        "sessions.list" => {
            let NoParams {} = params(p)?;
            let sessions = ctx.bus.store().sessions_async().await.map_err(internal)?;
            Ok(serde_json::to_value(sessions).unwrap_or_default())
        }
        "events.tail" => {
            let TailParams { session_id, limit } = params(p)?;
            let limit = limit.unwrap_or(100);
            if limit == 0 || limit > MAX_TAIL {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("limit must be 1..={MAX_TAIL}"),
                ));
            }
            let events = ctx
                .bus
                .store()
                .tail_async(session_id, limit as usize)
                .await
                .map_err(internal)?;
            Ok(serde_json::to_value(events).unwrap_or_default())
        }
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("unknown method {method}"),
        )),
    }
}
