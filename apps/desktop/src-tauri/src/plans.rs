//! Plan-window readings for the plans panel (R8): the latest `usage.plans` from rookd.

use std::path::Path;

use rook_client::client::Client;
use serde_json::Value;

/// The daemon's latest plan readings, or why they could not be read.
pub fn fetch(socket: &Path) -> Result<Value, String> {
    let mut c = Client::connect_hello(socket).map_err(|e| e.to_string())?;
    c.call("usage.plans", Value::Null)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn returns_the_daemons_plans_or_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut w = stream;
            for result in [
                json!({ "daemonVersion": "0.0.1", "protocolVersion": 1 }),
                json!([{ "provider": "anthropic", "window": "5h", "usedPct": 40.0 }]),
            ] {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                writeln!(
                    w,
                    "{}",
                    json!({ "jsonrpc": "2.0", "id": req["id"], "result": result })
                )
                .unwrap();
            }
        });
        let plans = fetch(&socket).unwrap();
        assert_eq!(plans[0]["window"], "5h");
        assert!(fetch(&dir.path().join("missing.sock")).is_err());
    }
}
