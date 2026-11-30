//! Minimal blocking client: `rookd status|stop`, the desktop app, the benchmark and tests.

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

pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
}

impl Client {
    pub fn connect(socket: &Path) -> io::Result<Self> {
        let stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            next_id: 1,
        })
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

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let line = self.raw(req.to_string().as_bytes())?;
        let resp: Value =
            serde_json::from_str(&line).map_err(|e| ClientError::Protocol(e.to_string()))?;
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
}
