//! Live board for the UI (R5): one subscription to rookd's `board.subscribe`, forwarded to the
//! WebView as messages. The desktop never builds the board itself; it only relays what the
//! daemon sends, and reconnects (with backoff) when the daemon goes away or restarts.

use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rook_client::client::{Client, ClientError};
use serde::Serialize;
use serde_json::{Value, json};

/// How long one wait for a notification lasts (also how fast a stop is noticed).
pub const POLL: Duration = Duration::from_millis(250);
pub const BACKOFF_MIN: Duration = Duration::from_secs(1);
pub const BACKOFF_MAX: Duration = Duration::from_secs(10);

/// What the WebView receives.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Msg {
    /// The whole board (first message after connecting, and after the daemon's reset).
    Snapshot {
        cards: Value,
        seq: Value,
        version: Option<String>,
    },
    /// Changed cards and ids that left the board.
    Delta { cards: Value, removed: Value },
    /// No daemon. `error` is set when it is there but failed, unset when it is just not running.
    Offline { error: Option<String> },
}

fn not_running(e: &ClientError) -> bool {
    matches!(e, ClientError::Io(io) if matches!(io.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused))
}

fn field(v: &Value, key: &str) -> Value {
    v.get(key).cloned().unwrap_or(Value::Null)
}

enum End {
    /// The watcher was told to stop, or nobody listens any more.
    Stopped,
    Lost(ClientError),
}

/// One connection: subscribe, then relay until it breaks or `stop` is set.
fn session(socket: &Path, stop: &AtomicBool, send: &mut impl FnMut(Msg) -> bool) -> End {
    let mut run = || -> Result<End, ClientError> {
        let mut c = Client::connect_hello(socket)?;
        let status = c.call("daemon.status", Value::Null)?;
        let version = status
            .get("version")
            .and_then(Value::as_str)
            .map(String::from);
        let snap = c.call("board.subscribe", json!({}))?;
        let snapshot = |s: &Value| Msg::Snapshot {
            cards: field(s, "cards"),
            seq: field(s, "seq"),
            version: version.clone(),
        };
        if !send(snapshot(&snap)) {
            return Ok(End::Stopped);
        }
        while !stop.load(Ordering::Relaxed) {
            let Some(n) = c.read_notification(POLL)? else {
                continue;
            };
            let msg = match n.method.as_str() {
                "board.delta" => Msg::Delta {
                    cards: field(&n.params, "cards"),
                    removed: field(&n.params, "removed"),
                },
                "board.reset" => snapshot(&n.params),
                _ => continue,
            };
            if !send(msg) {
                return Ok(End::Stopped);
            }
        }
        Ok(End::Stopped)
    };
    run().unwrap_or_else(End::Lost)
}

/// Relay the board until `stop` is set or `send` returns false (the WebView went away).
pub fn watch(socket: &Path, stop: &AtomicBool, mut send: impl FnMut(Msg) -> bool) {
    let mut backoff = BACKOFF_MIN;
    while !stop.load(Ordering::Relaxed) {
        let err = match session(socket, stop, &mut send) {
            End::Stopped => return,
            End::Lost(e) => e,
        };
        let error = (!not_running(&err)).then(|| err.to_string());
        let connected_before =
            matches!(err, ClientError::Io(ref io) if io.kind() == ErrorKind::UnexpectedEof);
        if !send(Msg::Offline { error }) {
            return;
        }
        if connected_before {
            backoff = BACKOFF_MIN; // the daemon was there a moment ago: retry soon
        }
        let mut waited = Duration::ZERO;
        while waited < backoff {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(POLL);
            waited += POLL;
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;
    use std::sync::mpsc;

    /// A stand-in daemon for one connection: answers hello, status and board.subscribe, then
    /// writes `notes` and closes.
    fn fake_daemon(socket: &Path, notes: Vec<Value>) {
        let listener = UnixListener::bind(socket).unwrap();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut w = stream;
            let results = [
                json!({ "daemonVersion": "0.0.1", "protocolVersion": 1 }),
                json!({ "version": "0.0.9", "running": 1 }),
                json!({ "cards": [{ "id": "s1", "state": "running" }], "seq": 4 }),
            ];
            for result in results {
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
            for n in notes {
                writeln!(w, "{n}").unwrap();
            }
        });
    }

    fn collect(socket: &Path, until: usize) -> Vec<Msg> {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (socket, flag) = (socket.to_path_buf(), stop.clone());
        let t = std::thread::spawn(move || watch(&socket, &flag, |m| tx.send(m).is_ok()));
        let mut out = Vec::new();
        while out.len() < until {
            out.push(rx.recv_timeout(Duration::from_secs(5)).expect("a message"));
        }
        stop.store(true, Ordering::Relaxed);
        drop(rx);
        t.join().unwrap();
        out
    }

    #[test]
    fn relays_the_snapshot_deltas_and_resets_then_reports_the_loss() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        fake_daemon(
            &socket,
            vec![
                json!({ "jsonrpc": "2.0", "method": "board.delta", "params": { "cards": [{ "id": "s1", "state": "done" }], "removed": ["s0"] } }),
                json!({ "jsonrpc": "2.0", "method": "session.output", "params": {} }),
                json!({ "jsonrpc": "2.0", "method": "board.reset", "params": { "cards": [], "seq": 9 } }),
            ],
        );
        let msgs = collect(&socket, 4);
        assert_eq!(
            msgs[0],
            Msg::Snapshot {
                cards: json!([{ "id": "s1", "state": "running" }]),
                seq: json!(4),
                version: Some("0.0.9".into()),
            }
        );
        assert_eq!(
            msgs[1],
            Msg::Delta {
                cards: json!([{ "id": "s1", "state": "done" }]),
                removed: json!(["s0"]),
            }
        );
        assert_eq!(
            msgs[2],
            Msg::Snapshot {
                cards: json!([]),
                seq: json!(9),
                version: Some("0.0.9".into()),
            }
        );
        assert!(
            matches!(&msgs[3], Msg::Offline { error: Some(e) } if e.contains("closed")),
            "{:?}",
            msgs[3]
        );
    }

    #[test]
    fn no_daemon_is_offline_without_an_error_and_stop_ends_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let msgs = collect(&dir.path().join("missing.sock"), 1);
        assert_eq!(msgs, [Msg::Offline { error: None }]);
        assert!(
            started.elapsed() < BACKOFF_MIN * 2,
            "stop is noticed during the backoff"
        );
    }

    #[test]
    fn messages_serialize_with_a_type_tag() {
        let v = serde_json::to_value(Msg::Offline { error: None }).unwrap();
        assert_eq!(v, json!({ "type": "offline", "error": null }));
        let v = serde_json::to_value(Msg::Delta {
            cards: json!([]),
            removed: json!([]),
        })
        .unwrap();
        assert_eq!(v["type"], "delta");
    }
}
