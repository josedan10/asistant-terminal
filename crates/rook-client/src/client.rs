//! Minimal blocking client: `rookd status|stop`, the desktop app, the benchmark and tests.
//!
//! A connection that subscribed to something (`board.subscribe`, `sessions.attach`) also
//! receives notifications. `call` matches its reply by id and queues the notifications it reads
//! meanwhile; `read_notification` hands them out.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

#[derive(thiserror::Error, Debug)]
pub enum ClientError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("rpc error {code}: {message}")]
    Rpc { code: i64, message: String },
    #[error("bad response: {0}")]
    Protocol(String),
}

/// The default time to wait for a reply.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// A message the daemon sent without being asked (no id).
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub method: String,
    pub params: Value,
}

pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
    /// Notifications read while waiting for a reply.
    queued: VecDeque<Notification>,
    /// A line cut short by a read timeout; the rest comes with the next read.
    partial: String,
}

fn timed_out(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

impl Client {
    pub fn connect(socket: &Path) -> io::Result<Self> {
        let stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            next_id: 1,
            queued: VecDeque::new(),
            partial: String::new(),
        })
    }

    /// How long a call waits for its reply (for a call that waits on a person, such as an approval).
    pub fn set_reply_timeout(&mut self, wait: Duration) -> io::Result<()> {
        self.writer.set_read_timeout(Some(wait))
    }

    /// Connect and complete the `rook.hello` handshake.
    pub fn connect_hello(socket: &Path) -> Result<Self, ClientError> {
        let mut c = Self::connect(socket)?;
        c.call(
            "rook.hello",
            json!({ "protocolVersion": crate::PROTOCOL_VERSION }),
        )?;
        Ok(c)
    }

    /// Send a raw line and read one raw response line (for protocol tests).
    pub fn raw(&mut self, line: &[u8]) -> io::Result<String> {
        self.writer.write_all(line)?;
        self.writer.write_all(b"\n")?;
        let mut out = String::new();
        self.reader.read_line(&mut out)?;
        Ok(out)
    }

    /// One whole line from the daemon. A timeout keeps what was read so far for next time.
    fn read_line(&mut self) -> io::Result<String> {
        match self.reader.read_line(&mut self.partial) {
            Ok(0) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the daemon closed the connection",
            )),
            Ok(_) if self.partial.ends_with('\n') => Ok(std::mem::take(&mut self.partial)),
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the daemon closed the connection mid-message",
            )),
            Err(e) => Err(e),
        }
    }

    fn parse(line: &str) -> Result<Value, ClientError> {
        serde_json::from_str(line).map_err(|e| ClientError::Protocol(e.to_string()))
    }

    fn as_notification(v: &Value) -> Option<Notification> {
        if v.get("id").is_some() {
            return None;
        }
        Some(Notification {
            method: v.get("method")?.as_str()?.to_string(),
            params: v.get("params").cloned().unwrap_or(Value::Null),
        })
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.writer.write_all(req.to_string().as_bytes())?;
        self.writer.write_all(b"\n")?;
        let resp = loop {
            let v = Self::parse(&self.read_line()?)?;
            if let Some(n) = Self::as_notification(&v) {
                self.queued.push_back(n);
                continue;
            }
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                break v;
            }
            return Err(ClientError::Protocol(format!("unexpected message: {v}")));
        };
        if let Some(err) = resp.get("error") {
            return Err(ClientError::Rpc {
                code: err.get("code").and_then(Value::as_i64).unwrap_or_default(),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
            });
        }
        resp.get("result")
            .cloned()
            .ok_or_else(|| ClientError::Protocol("no result".into()))
    }

    /// The next notification, waiting at most `wait` (`None` when none came in time). An error
    /// means the connection is gone.
    pub fn read_notification(
        &mut self,
        wait: Duration,
    ) -> Result<Option<Notification>, ClientError> {
        if let Some(n) = self.queued.pop_front() {
            return Ok(Some(n));
        }
        // On macOS, changing the timeout of a socket the daemon already closed fails (EINVAL);
        // the read below then reports the real state (end of stream), so that error is ignored.
        let _ = self
            .writer
            .set_read_timeout(Some(wait.max(Duration::from_millis(1))));
        let line = self.read_line();
        let _ = self.writer.set_read_timeout(Some(REPLY_TIMEOUT));
        let line = match line {
            Ok(l) => l,
            Err(e) if timed_out(&e) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let v = Self::parse(&line)?;
        Self::as_notification(&v)
            .map(Some)
            .ok_or_else(|| ClientError::Protocol(format!("unexpected reply: {v}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// A stand-in daemon: for each request line, writes the scripted lines (`{id}` is replaced
    /// by the request id). After the script, `tail` is written and the connection is closed.
    fn daemon(dir: &Path, script: Vec<Vec<String>>, tail: Vec<String>) -> std::path::PathBuf {
        let socket = dir.join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            for lines in script {
                let mut req = String::new();
                if reader.read_line(&mut req).unwrap() == 0 {
                    return;
                }
                let id = serde_json::from_str::<Value>(&req).unwrap()["id"].to_string();
                for l in lines {
                    writer.write_all(l.replace("{id}", &id).as_bytes()).unwrap();
                }
            }
            for l in tail {
                writer.write_all(l.as_bytes()).unwrap();
                std::thread::sleep(Duration::from_millis(150));
            }
        });
        socket
    }

    fn note(method: &str, n: u64) -> String {
        format!(
            "{}\n",
            json!({"jsonrpc":"2.0","method":method,"params":{"n":n}})
        )
    }

    #[test]
    fn calls_skip_and_queue_notifications_that_arrive_first() {
        let dir = tempfile::tempdir().unwrap();
        let socket = daemon(
            dir.path(),
            vec![vec![
                note("board.delta", 1),
                r#"{"jsonrpc":"2.0","id":{id},"result":{"ok":true}}"#.to_string() + "\n",
            ]],
            vec![note("board.delta", 2)],
        );
        let mut c = Client::connect(&socket).unwrap();
        assert_eq!(
            c.call("board.subscribe", json!({})).unwrap(),
            json!({"ok": true})
        );
        let first = c
            .read_notification(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert_eq!(first.method, "board.delta");
        assert_eq!(first.params["n"], 1);
        let second = c
            .read_notification(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert_eq!(second.params["n"], 2);
    }

    #[test]
    fn a_quiet_connection_times_out_and_a_closed_one_errors() {
        let dir = tempfile::tempdir().unwrap();
        // The tail writes half a line, pauses, then the rest: the timeout must not lose it.
        let half = note("board.reset", 3);
        let (a, b) = half.split_at(10);
        let socket = daemon(dir.path(), vec![], vec![a.into(), b.into()]);
        let mut c = Client::connect(&socket).unwrap();
        let mut got = None;
        for _ in 0..20 {
            if let Some(n) = c.read_notification(Duration::from_millis(50)).unwrap() {
                got = Some(n);
                break;
            }
        }
        assert_eq!(got.unwrap().params["n"], 3);
        let gone = loop {
            match c.read_notification(Duration::from_millis(100)) {
                Ok(None) => continue,
                other => break other,
            }
        };
        assert!(
            matches!(&gone, Err(ClientError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof),
            "{gone:?}"
        );
    }

    #[test]
    fn rpc_errors_are_returned() {
        let dir = tempfile::tempdir().unwrap();
        let socket = daemon(
            dir.path(),
            vec![vec![
                r#"{"jsonrpc":"2.0","id":{id},"error":{"code":-32602,"message":"already subscribed"}}"#.to_string() + "\n",
            ]],
            vec![],
        );
        let mut c = Client::connect(&socket).unwrap();
        match c.call("board.subscribe", json!({})) {
            Err(ClientError::Rpc { code, message }) => {
                assert_eq!((code, message.as_str()), (-32602, "already subscribed"));
            }
            other => panic!("{other:?}"),
        }
    }
}
