//! Read-only view of the daemon for the UI (R16): is rookd online, its status, the stored
//! sessions and the live ones. The desktop never owns state; it only asks rookd.

use std::io::ErrorKind;
use std::path::Path;

use rook_client::client::{Client, ClientError};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub online: bool,
    pub status: Option<Value>,
    pub sessions: Vec<Value>,
    pub live: Vec<Value>,
    /// Set when the daemon is reachable but answered with an error, or the socket is broken.
    pub error: Option<String>,
}

fn not_running(e: &ClientError) -> bool {
    matches!(e, ClientError::Io(io) if matches!(io.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused))
}

fn list(v: Value) -> Vec<Value> {
    match v {
        Value::Array(items) => items,
        _ => Vec::new(),
    }
}

/// Ask the daemon behind `socket` for an overview. Never fails: offline is a normal state.
pub fn fetch(socket: &Path) -> Overview {
    let result = (|| -> Result<Overview, ClientError> {
        let mut c = Client::connect_hello(socket)?;
        let status = c.call("daemon.status", Value::Null)?;
        let sessions = list(c.call("sessions.list", json!({}))?);
        let live = list(c.call("sessions.live", json!({}))?);
        Ok(Overview {
            online: true,
            status: Some(status),
            sessions,
            live,
            error: None,
        })
    })();
    match result {
        Ok(o) => o,
        Err(e) if not_running(&e) => Overview::default(),
        Err(e) => Overview {
            error: Some(e.to_string()),
            ..Overview::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    /// A stand-in daemon that answers each request line with the next canned result.
    fn fake_daemon(dir: &Path, results: Vec<Value>) -> std::path::PathBuf {
        let socket = dir.join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            for result in results {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    return;
                }
                let req: Value = serde_json::from_str(&line).unwrap();
                let resp = match result.get("error") {
                    Some(err) => json!({ "jsonrpc": "2.0", "id": req["id"], "error": err }),
                    None => json!({ "jsonrpc": "2.0", "id": req["id"], "result": result }),
                };
                writeln!(writer, "{resp}").unwrap();
            }
        });
        socket
    }

    #[test]
    fn no_socket_means_offline_without_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(fetch(&dir.path().join("missing.sock")), Overview::default());
    }

    #[test]
    fn online_daemon_returns_status_sessions_and_live() {
        let dir = tempfile::tempdir().unwrap();
        let socket = fake_daemon(
            dir.path(),
            vec![
                json!({ "daemonVersion": "0.0.1", "protocolVersion": 1 }),
                json!({ "pid": 7, "version": "0.0.1", "running": 1 }),
                json!([{ "id": "s1", "state": "running" }]),
                json!([{ "id": "s1", "isolated": true }]),
            ],
        );
        let o = fetch(&socket);
        assert!(o.online);
        assert_eq!(o.status.unwrap()["pid"], 7);
        assert_eq!(o.sessions[0]["id"], "s1");
        assert_eq!(o.live[0]["isolated"], true);
        assert_eq!(o.error, None);
    }

    #[test]
    fn an_rpc_error_is_reported_not_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let socket = fake_daemon(
            dir.path(),
            vec![json!({ "error": { "code": -32003, "message": "protocol v1 not supported" } })],
        );
        let o = fetch(&socket);
        assert!(!o.online);
        assert!(o.error.unwrap().contains("-32003"));
    }
}
