//! Terminal bridge (R10): one rookd connection per visible terminal. It attaches to the session
//! (replay, then live output), forwards output in frame-sized batches, sends keystrokes with
//! `sessions.input`, and detaches when the view goes away.

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use rook_client::client::Client;
use serde::Serialize;
use serde_json::{Value, json};

/// Output is gathered for at most one frame before it is sent.
pub const BATCH: Duration = Duration::from_millis(16);

/// What the WebView receives. Output stays base64 (as rookd sends it); the view decodes it.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TermMsg {
    /// Attached. `input` tells whether keystrokes reach a program: a PTY session, or the person's
    /// own shell in an assisted session. Other structured sessions are read-only.
    Attached {
        state: Value,
        input: bool,
    },
    /// Output chunks, in order.
    Output {
        data: Vec<String>,
    },
    /// This view fell behind and `dropped` chunks were skipped.
    Lagged {
        dropped: Value,
    },
    /// The session ended.
    Exit {
        state: Value,
    },
    Error {
        message: String,
    },
}

pub enum Control {
    Input(String),
    Detach,
}

/// Whether keystrokes go anywhere for this live session. A PTY session takes them. A structured
/// one (an adapter on pipes) does not, unless it is assisted: then the terminal is the person's
/// own shell, and the daemon sends their keystrokes there and nowhere else.
fn takes_input(live: &Value) -> bool {
    live["adapter"].is_null() || live["assisted"] == true
}

/// Run one attachment until the session ends, the view detaches, or nobody listens.
pub fn run(
    socket: &Path,
    session_id: &str,
    control: Receiver<Control>,
    mut send: impl FnMut(TermMsg) -> bool,
) {
    let mut c = match Client::connect_hello(socket) {
        Ok(c) => c,
        Err(e) => {
            send(TermMsg::Error {
                message: e.to_string(),
            });
            return;
        }
    };
    let attached = match c.call("sessions.attach", json!({ "sessionId": session_id })) {
        Ok(v) => v,
        Err(e) => {
            send(TermMsg::Error {
                message: e.to_string(),
            });
            return;
        }
    };
    let input = c
        .call("sessions.live", Value::Null)
        .ok()
        .and_then(|live| {
            live.as_array()?
                .iter()
                .find(|l| l["id"] == session_id)
                .map(takes_input)
        })
        .unwrap_or(false);
    let state = attached.get("state").cloned().unwrap_or(Value::Null);
    if !send(TermMsg::Attached { state, input }) {
        return;
    }
    let mut batch: Vec<String> = attached
        .get("replay")
        .and_then(Value::as_str)
        .filter(|r| !r.is_empty())
        .map(|r| vec![r.to_string()])
        .unwrap_or_default();
    let mut since = Instant::now();
    loop {
        match control.try_recv() {
            Ok(Control::Input(text)) => {
                if let Err(e) = c.call(
                    "sessions.input",
                    json!({ "sessionId": session_id, "text": text }),
                ) && !send(TermMsg::Error {
                    message: e.to_string(),
                }) {
                    return;
                }
                continue;
            }
            Ok(Control::Detach) | Err(TryRecvError::Disconnected) => {
                let _ = c.call("sessions.detach", json!({ "sessionId": session_id }));
                return;
            }
            Err(TryRecvError::Empty) => {}
        }
        let n = match c.read_notification(BATCH) {
            Ok(n) => n,
            Err(e) => {
                send(TermMsg::Error {
                    message: e.to_string(),
                });
                return;
            }
        };
        let mut end = None;
        if let Some(n) = n
            && n.params["sessionId"] == session_id
        {
            match n.method.as_str() {
                "session.output" => {
                    if let Some(d) = n.params["data"].as_str() {
                        batch.push(d.to_string());
                    }
                }
                "session.lagged" => {
                    end = Some(TermMsg::Lagged {
                        dropped: n.params["dropped"].clone(),
                    })
                }
                "session.exit" => {
                    end = Some(TermMsg::Exit {
                        state: n.params["state"].clone(),
                    })
                }
                _ => {}
            }
        }
        let due = since.elapsed() >= BATCH || end.is_some();
        if due && !batch.is_empty() {
            if !send(TermMsg::Output {
                data: std::mem::take(&mut batch),
            }) {
                return;
            }
            since = Instant::now();
        }
        if let Some(msg) = end {
            let exit = matches!(msg, TermMsg::Exit { .. });
            if !send(msg) || exit {
                return;
            }
        }
        if batch.is_empty() {
            since = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{Arc, Mutex, mpsc};

    /// A stand-in daemon: answers by method, streams two output chunks after attach and exits
    /// when it receives the text "exit\n". Records every input it gets.
    fn fake_daemon(socket: &Path, adapter: Value, assisted: bool) -> mpsc::Receiver<String> {
        let listener = UnixListener::bind(socket).unwrap();
        let (inputs, got) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let w = Arc::new(Mutex::new(stream));
            let note =
                |w: &Arc<Mutex<std::os::unix::net::UnixStream>>, method: &str, params: Value| {
                    let line = json!({ "jsonrpc": "2.0", "method": method, "params": params });
                    writeln!(w.lock().unwrap(), "{line}").unwrap();
                };
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let req: Value = serde_json::from_str(&line).unwrap();
                let result = match req["method"].as_str().unwrap() {
                    "rook.hello" => json!({ "daemonVersion": "0", "protocolVersion": 1 }),
                    "sessions.attach" => json!({ "state": "running", "replay": "cmVwbGF5" }),
                    "sessions.live" => {
                        json!([{ "id": "s1", "adapter": adapter, "assisted": assisted }])
                    }
                    "sessions.input" => {
                        let text = req["params"]["text"].as_str().unwrap().to_string();
                        inputs.send(text.clone()).unwrap();
                        if text == "exit\n" {
                            let reply = json!({ "jsonrpc": "2.0", "id": req["id"], "result": { "ok": true } });
                            writeln!(w.lock().unwrap(), "{reply}").unwrap();
                            note(
                                &w,
                                "session.output",
                                json!({ "sessionId": "s1", "data": "Ynll" }),
                            );
                            note(
                                &w,
                                "session.exit",
                                json!({ "sessionId": "s1", "state": "done" }),
                            );
                            continue;
                        }
                        json!({ "ok": true })
                    }
                    "sessions.detach" => json!({ "ok": true }),
                    other => panic!("unexpected {other}"),
                };
                let reply = json!({ "jsonrpc": "2.0", "id": req["id"], "result": result });
                writeln!(w.lock().unwrap(), "{reply}").unwrap();
                if req["method"] == "sessions.live" {
                    note(
                        &w,
                        "session.output",
                        json!({ "sessionId": "s1", "data": "YQ==" }),
                    );
                    note(
                        &w,
                        "session.output",
                        json!({ "sessionId": "other", "data": "eA==" }),
                    );
                    note(
                        &w,
                        "session.output",
                        json!({ "sessionId": "s1", "data": "Yg==" }),
                    );
                }
            }
        });
        got
    }

    fn start(
        socket: &Path,
    ) -> (
        mpsc::Sender<Control>,
        mpsc::Receiver<TermMsg>,
        std::thread::JoinHandle<()>,
    ) {
        let (ctl, control) = mpsc::channel();
        let (tx, msgs) = mpsc::channel();
        let socket = socket.to_path_buf();
        let t = std::thread::spawn(move || run(&socket, "s1", control, |m| tx.send(m).is_ok()));
        (ctl, msgs, t)
    }

    fn next(msgs: &mpsc::Receiver<TermMsg>) -> TermMsg {
        msgs.recv_timeout(Duration::from_secs(5))
            .expect("a message")
    }

    #[test]
    fn replays_streams_batches_sends_input_and_reports_exit() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let inputs = fake_daemon(&socket, Value::Null, false);
        let (ctl, msgs, t) = start(&socket);
        assert_eq!(
            next(&msgs),
            TermMsg::Attached {
                state: json!("running"),
                input: true
            }
        );
        let mut chunks = Vec::new();
        while chunks.len() < 3 {
            match next(&msgs) {
                TermMsg::Output { data } => chunks.extend(data),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(
            chunks,
            ["cmVwbGF5", "YQ==", "Yg=="],
            "replay first, other sessions skipped"
        );
        ctl.send(Control::Input("ls\n".into())).unwrap();
        ctl.send(Control::Input("exit\n".into())).unwrap();
        assert_eq!(inputs.recv_timeout(Duration::from_secs(5)).unwrap(), "ls\n");
        let mut rest = Vec::new();
        loop {
            let m = next(&msgs);
            let done = matches!(m, TermMsg::Exit { .. });
            rest.push(m);
            if done {
                break;
            }
        }
        assert_eq!(
            rest,
            [
                TermMsg::Output {
                    data: vec!["Ynll".into()]
                },
                TermMsg::Exit {
                    state: json!("done")
                }
            ]
        );
        t.join().unwrap();
    }

    #[test]
    fn structured_sessions_are_read_only_and_detach_ends_the_attachment() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let _inputs = fake_daemon(&socket, json!("claude"), false);
        let (ctl, msgs, t) = start(&socket);
        assert_eq!(
            next(&msgs),
            TermMsg::Attached {
                state: json!("running"),
                input: false
            }
        );
        ctl.send(Control::Detach).unwrap();
        t.join().unwrap();
    }

    #[test]
    fn an_assisted_session_has_a_writable_terminal_and_its_keystrokes_go_to_the_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let inputs = fake_daemon(&socket, json!("claude"), true);
        let (ctl, msgs, t) = start(&socket);
        assert_eq!(
            next(&msgs),
            TermMsg::Attached {
                state: json!("running"),
                input: true
            }
        );
        ctl.send(Control::Input("ls\n".into())).unwrap();
        assert_eq!(inputs.recv_timeout(Duration::from_secs(5)).unwrap(), "ls\n");
        ctl.send(Control::Detach).unwrap();
        t.join().unwrap();
    }

    #[test]
    fn only_a_pty_or_an_assisted_session_takes_input() {
        assert!(takes_input(&json!({ "id": "a", "adapter": null })));
        assert!(takes_input(
            &json!({ "id": "a", "adapter": "codex", "assisted": true })
        ));
        assert!(!takes_input(
            &json!({ "id": "a", "adapter": "codex", "assisted": false })
        ));
        assert!(!takes_input(&json!({ "id": "a", "adapter": "grok" })));
        assert!(!takes_input(
            &json!({ "id": "a", "adapter": "claude", "assisted": "yes" })
        ));
    }

    #[test]
    fn an_unreachable_daemon_is_an_error_message() {
        let dir = tempfile::tempdir().unwrap();
        let (_ctl, msgs, t) = start(&dir.path().join("missing.sock"));
        assert!(matches!(next(&msgs), TermMsg::Error { .. }));
        t.join().unwrap();
    }
}
