//! Pairing this computer: trade a one-time code (made on a signed-in device, valid five minutes,
//! used once) for this computer's device token. The relay answers once and closes; the token goes
//! straight to the keychain through `SyncService::pair` and is never returned to a caller.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rook_protocol::{ClientMsg, ServerMsg, valid_pairing_code};
use tokio_tungstenite::tungstenite::Message;

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum PairError {
    #[error("that is not a pairing code")]
    BadCode,
    #[error("the pairing code is wrong, already used, or expired")]
    Refused,
    #[error("too many pairing attempts; wait a minute")]
    Limited,
    #[error("pairing is not available on this relay")]
    Unavailable,
    #[error("could not pair: {0}")]
    Network(String),
}

const STEP: Duration = Duration::from_secs(15);

/// Present `code` to the relay at `relay_url` (already normalized) and return the new token.
pub async fn redeem(relay_url: &str, code: &str) -> Result<String, PairError> {
    if !valid_pairing_code(code) {
        return Err(PairError::BadCode);
    }
    let net = |e: String| PairError::Network(e);
    let (mut ws, _) = tokio::time::timeout(STEP, tokio_tungstenite::connect_async(relay_url))
        .await
        .map_err(|_| net("timed out connecting to the relay".into()))?
        .map_err(|e| net(format!("could not connect to the relay: {e}")))?;
    let frame = serde_json::to_string(&ClientMsg::Pair { code: code.into() })
        .map_err(|e| net(e.to_string()))?;
    ws.send(Message::text(frame))
        .await
        .map_err(|e| net(e.to_string()))?;
    let reply = tokio::time::timeout(STEP, async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    return match serde_json::from_str::<ServerMsg>(t.as_str()) {
                        Ok(ServerMsg::Paired { token, .. }) => Ok(token),
                        _ => Err(net("unexpected reply from the relay".into())),
                    };
                }
                Some(Ok(Message::Close(Some(f)))) => {
                    return Err(match u16::from(f.code) {
                        4401 => PairError::Refused,
                        4429 => PairError::Limited,
                        4403 => PairError::Unavailable,
                        4503 => net("the relay's database is unavailable; try again".into()),
                        c => net(format!("the relay closed the connection ({c})")),
                    });
                }
                Some(Ok(_)) => continue,
                Some(Err(e)) => return Err(net(e.to_string())),
                None => return Err(net("the relay closed the connection".into())),
            }
        }
    })
    .await
    .map_err(|_| net("the relay did not answer".into()))?;
    let _ = ws.close(None).await;
    reply
}
