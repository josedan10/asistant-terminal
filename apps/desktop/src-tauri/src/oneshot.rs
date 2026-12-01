//! One request to rookd on a fresh connection, for reads the UI makes now and then: plan
//! readings (R8) and timeline pages (R9).

use std::path::Path;

use rook_client::client::Client;
use serde_json::Value;

/// Call `method` on the daemon behind `socket`; the error is text for the UI.
pub fn call(socket: &Path, method: &str, params: Value) -> Result<Value, String> {
    let mut c = Client::connect_hello(socket).map_err(|e| e.to_string())?;
    c.call(method, params).map_err(|e| e.to_string())
}

/// The calls that answer an approval, in order. "Always allow" first writes the rule, so a
/// failed write leaves the request waiting rather than answering without the rule. Only an allow
/// can be "always"; a deny never touches the policy.
pub fn resolve_calls(
    id: &str,
    allow: bool,
    always_tool: Option<&str>,
) -> Vec<(&'static str, Value)> {
    let mut calls = Vec::new();
    if let (true, Some(tool)) = (allow, always_tool) {
        calls.push(("policy.allow", serde_json::json!({ "tool": tool })));
    }
    calls.push((
        "approvals.resolve",
        serde_json::json!({ "id": id, "allow": allow }),
    ));
    calls
}

/// Run `calls` in order on one connection; stops at the first error and returns the last result.
pub fn call_all(socket: &Path, calls: Vec<(&'static str, Value)>) -> Result<Value, String> {
    let mut c = Client::connect_hello(socket).map_err(|e| e.to_string())?;
    let mut last = Value::Null;
    for (method, params) in calls {
        last = c.call(method, params).map_err(|e| e.to_string())?;
    }
    Ok(last)
}

/// `sessions.stop` params: `force` is sent only when set.
pub fn stop_params(session_id: &str, force: bool) -> Value {
    let mut p = serde_json::json!({ "sessionId": session_id });
    if force {
        p["force"] = true.into();
    }
    p
}

/// `events.page` params: only the fields the caller set.
pub fn page_params(session_id: &str, before_seq: Option<i64>, limit: Option<u32>) -> Value {
    let mut p = serde_json::json!({ "sessionId": session_id });
    if let Some(b) = before_seq {
        p["beforeSeq"] = b.into();
    }
    if let Some(l) = limit {
        p["limit"] = l.into();
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    #[test]
    fn calls_once_and_reports_errors() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut w = stream;
            for result in [
                json!({ "daemonVersion": "0.0.1", "protocolVersion": 1 }),
                json!({ "events": [], "nextBefore": null }),
            ] {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                seen.send(req.clone()).unwrap();
                writeln!(
                    w,
                    "{}",
                    json!({ "jsonrpc": "2.0", "id": req["id"], "result": result })
                )
                .unwrap();
            }
        });
        let page = call(&socket, "events.page", page_params("s1", Some(42), None)).unwrap();
        assert_eq!(page["nextBefore"], Value::Null);
        let req = requests.iter().nth(1).unwrap();
        assert_eq!(req["method"], "events.page");
        assert_eq!(req["params"], json!({ "sessionId": "s1", "beforeSeq": 42 }));
        assert!(call(&dir.path().join("missing.sock"), "usage.plans", Value::Null).is_err());
    }

    #[test]
    fn always_allow_writes_the_rule_before_answering() {
        let calls = resolve_calls("a1", true, Some("Edit"));
        let methods: Vec<_> = calls.iter().map(|c| c.0).collect();
        assert_eq!(methods, ["policy.allow", "approvals.resolve"]);
        assert_eq!(calls[0].1, json!({ "tool": "Edit" }));
        assert_eq!(calls[1].1, json!({ "id": "a1", "allow": true }));
    }

    #[test]
    fn deny_and_plain_allow_never_touch_the_policy() {
        assert_eq!(resolve_calls("a1", false, Some("Edit")).len(), 1);
        assert_eq!(resolve_calls("a1", true, None).len(), 1);
    }

    #[test]
    fn call_all_stops_at_the_first_error() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut w = stream;
            let replies = [
                json!({ "result": { "daemonVersion": "0.0.1", "protocolVersion": 1 } }),
                json!({ "error": { "code": -32603, "message": "disk full" } }),
            ];
            for reply in replies {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                seen.send(req["method"].as_str().unwrap().to_string())
                    .unwrap();
                let mut msg = json!({ "jsonrpc": "2.0", "id": req["id"] });
                msg.as_object_mut()
                    .unwrap()
                    .extend(reply.as_object().unwrap().clone());
                writeln!(w, "{msg}").unwrap();
            }
        });
        let err = call_all(&socket, resolve_calls("a1", true, Some("Edit"))).unwrap_err();
        assert!(err.contains("disk full"), "{err}");
        let methods: Vec<String> = requests.try_iter().collect();
        assert!(
            !methods.contains(&"approvals.resolve".to_string()),
            "{methods:?}"
        );
    }

    #[test]
    fn stop_params_send_force_only_when_set() {
        assert_eq!(stop_params("s1", false), json!({ "sessionId": "s1" }));
        assert_eq!(
            stop_params("s1", true),
            json!({ "sessionId": "s1", "force": true })
        );
    }

    #[test]
    fn page_params_include_only_what_was_set() {
        assert_eq!(page_params("s", None, None), json!({ "sessionId": "s" }));
        assert_eq!(
            page_params("s", Some(5), Some(50)),
            json!({ "sessionId": "s", "beforeSeq": 5, "limit": 50 })
        );
    }
}
