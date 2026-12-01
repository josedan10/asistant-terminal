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
    fn page_params_include_only_what_was_set() {
        assert_eq!(page_params("s", None, None), json!({ "sessionId": "s" }));
        assert_eq!(
            page_params("s", Some(5), Some(50)),
            json!({ "sessionId": "s", "beforeSeq": 5, "limit": 50 })
        );
    }
}
