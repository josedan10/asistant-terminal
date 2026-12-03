//! One viewer connection to the relay.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rook_protocol::{ClientMsg, ComputerInfo, RemoteCommand, SYNC_VERSION, ServerMsg, SyncRole};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use crate::url::{UrlError, normalize};

/// The relay drops a connection that is silent for 60 s.
const PING_EVERY: Duration = Duration::from_secs(20);
const STEP_TIMEOUT: Duration = Duration::from_secs(15);
/// A computer that is offline or busy still answers (or the relay reports it) well within this.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(thiserror::Error, Debug)]
pub enum ViewerError {
    #[error(transparent)]
    Url(#[from] UrlError),
    #[error("could not connect to the relay: {0}")]
    Connect(String),
    #[error("the relay closed the connection ({0})")]
    Closed(String),
    #[error("the relay refused: {0}")]
    Refused(String),
    #[error("no answer from the relay")]
    Timeout,
    #[error("the relay sent something unexpected")]
    Protocol,
    #[error("no computer matches {0:?}")]
    NoComputer(String),
    #[error("{0:?} matches more than one computer; use its id")]
    Ambiguous(String),
}

/// What the relay said about the close, in words a person can act on.
fn close_reason(code: Option<u16>) -> String {
    match code {
        Some(4401) => "not signed in: the token is wrong or expired".into(),
        Some(4403) => "the token needs two-factor sign-in (aal2)".into(),
        Some(4426) => "this viewer is too old or too new for the relay".into(),
        Some(4429) => "too many connections or messages; wait a moment".into(),
        Some(4503) => "the relay's database is unavailable; try again".into(),
        Some(c) => format!("code {c}"),
        None => "no reason given".into(),
    }
}

pub struct Viewer {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    ping: tokio::time::Interval,
    pub user_id: String,
    next_id: u64,
}

impl Viewer {
    /// Connect and sign in. The token goes in the first frame, never in the URL.
    pub async fn connect(relay_url: &str, token: &str) -> Result<Self, ViewerError> {
        let url = normalize(relay_url)?;
        let (ws, _) = tokio::time::timeout(STEP_TIMEOUT, connect_async(url))
            .await
            .map_err(|_| ViewerError::Timeout)?
            .map_err(|e| ViewerError::Connect(short(&e.to_string())))?;
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.reset();
        let mut v = Viewer {
            ws,
            ping,
            user_id: String::new(),
            next_id: 0,
        };
        v.send(&ClientMsg::Hello {
            v: SYNC_VERSION,
            role: SyncRole::Viewer,
            token: token.to_string(),
        })
        .await?;
        match tokio::time::timeout(STEP_TIMEOUT, v.next())
            .await
            .map_err(|_| ViewerError::Timeout)??
        {
            ServerMsg::Ready { user_id, .. } => {
                v.user_id = user_id;
                Ok(v)
            }
            ServerMsg::Error { message, .. } => Err(ViewerError::Refused(short(&message))),
            _ => Err(ViewerError::Protocol),
        }
    }

    pub async fn send(&mut self, m: &ClientMsg) -> Result<(), ViewerError> {
        let text = serde_json::to_string(m).map_err(|_| ViewerError::Protocol)?;
        self.ws
            .send(Message::text(text))
            .await
            .map_err(|e| ViewerError::Closed(short(&e.to_string())))
    }

    /// The next message from the relay; keeps the connection alive while it waits.
    pub async fn next(&mut self) -> Result<ServerMsg, ViewerError> {
        loop {
            tokio::select! {
                _ = self.ping.tick() => self.send(&ClientMsg::Ping).await?,
                m = self.ws.next() => match m {
                    Some(Ok(Message::Text(t))) => {
                        match serde_json::from_str::<ServerMsg>(t.as_str()) {
                            Ok(ServerMsg::Pong) => continue,
                            Ok(m) => return Ok(m),
                            Err(_) => return Err(ViewerError::Protocol),
                        }
                    }
                    Some(Ok(Message::Close(f))) => {
                        return Err(ViewerError::Closed(close_reason(f.map(|f| u16::from(f.code)))));
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(ViewerError::Closed(short(&e.to_string()))),
                    None => return Err(ViewerError::Closed(close_reason(None))),
                }
            }
        }
    }

    /// The user's computers (the relay sends them right after sign-in).
    pub async fn computers(&mut self) -> Result<Vec<ComputerInfo>, ViewerError> {
        tokio::time::timeout(STEP_TIMEOUT, async {
            loop {
                match self.next().await? {
                    ServerMsg::Computers { computers } => return Ok(computers),
                    ServerMsg::Error { message, .. } => {
                        return Err(ViewerError::Refused(short(&message)));
                    }
                    _ => continue,
                }
            }
        })
        .await
        .map_err(|_| ViewerError::Timeout)?
    }

    pub async fn watch(&mut self, computer_id: &str) -> Result<(), ViewerError> {
        self.send(&ClientMsg::Watch {
            computer_id: computer_id.to_string(),
        })
        .await
    }

    /// Send one command and wait for the computer's answer. `Ok(())` means it did it.
    pub async fn command(
        &mut self,
        computer_id: &str,
        command: RemoteCommand,
    ) -> Result<(), ViewerError> {
        self.next_id += 1;
        let id = format!("cli-{}-{}", std::process::id(), self.next_id);
        self.send(&ClientMsg::Command {
            id: id.clone(),
            computer_id: computer_id.to_string(),
            command,
        })
        .await?;
        tokio::time::timeout(COMMAND_TIMEOUT, async {
            loop {
                match self.next().await? {
                    ServerMsg::CommandResult {
                        id: got,
                        ok,
                        reason,
                        ..
                    } if got == id => {
                        return if ok {
                            Ok(())
                        } else {
                            Err(ViewerError::Refused(short(
                                reason.as_deref().unwrap_or("the computer refused"),
                            )))
                        };
                    }
                    ServerMsg::Error { message, .. } => {
                        return Err(ViewerError::Refused(short(&message)));
                    }
                    _ => continue,
                }
            }
        })
        .await
        .map_err(|_| ViewerError::Timeout)?
    }
}

/// Pick a computer by id, or by name when exactly one has it.
pub fn pick<'a>(
    computers: &'a [ComputerInfo],
    wanted: &str,
) -> Result<&'a ComputerInfo, ViewerError> {
    if let Some(c) = computers.iter().find(|c| c.computer_id == wanted) {
        return Ok(c);
    }
    let mut by_name = computers.iter().filter(|c| c.name == wanted);
    match (by_name.next(), by_name.next()) {
        (Some(c), None) => Ok(c),
        (Some(_), Some(_)) => Err(ViewerError::Ambiguous(wanted.to_string())),
        _ => Err(ViewerError::NoComputer(wanted.to_string())),
    }
}

/// Error text from the network stack, cut so a log line stays a line.
fn short(s: &str) -> String {
    crate::render::clean(s).chars().take(160).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str, name: &str) -> ComputerInfo {
        ComputerInfo {
            computer_id: id.into(),
            name: name.into(),
            online: true,
            last_seen: 0,
        }
    }

    #[test]
    fn picks_by_id_or_by_a_unique_name() {
        let list = [c("a1", "mac"), c("b2", "pc"), c("c3", "pc")];
        assert_eq!(pick(&list, "a1").unwrap().name, "mac");
        assert_eq!(pick(&list, "mac").unwrap().computer_id, "a1");
        assert!(matches!(pick(&list, "pc"), Err(ViewerError::Ambiguous(_))));
        assert_eq!(pick(&list, "c3").unwrap().computer_id, "c3");
        assert!(matches!(
            pick(&list, "nope"),
            Err(ViewerError::NoComputer(_))
        ));
    }

    #[test]
    fn close_codes_are_explained() {
        assert!(close_reason(Some(4401)).contains("expired"));
        assert!(close_reason(Some(4403)).contains("two-factor"));
        assert!(close_reason(Some(4999)).contains("4999"));
    }
}
