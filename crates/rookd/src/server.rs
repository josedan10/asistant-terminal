//! Unix-socket server: owner-only socket, same-uid peers only, bounded NDJSON frames.

use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::rpc::{self, ConnState, Ctx, INVALID_REQUEST};

/// Largest accepted request line (bytes, excluding the newline).
pub const MAX_FRAME: usize = 1024 * 1024;

/// Queued outgoing lines per connection; a slow reader backs up its own attached streams only.
const OUTBOX: usize = 256;

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Line(Vec<u8>),
    Eof,
    TooLarge,
}

/// Read one newline-terminated frame without ever buffering more than `max + 1` bytes.
pub async fn read_frame<R: AsyncBufRead + Unpin>(r: &mut R, max: usize) -> io::Result<Frame> {
    let mut buf = Vec::new();
    let n = (&mut *r)
        .take(max as u64 + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Ok(Frame::Eof);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        return Ok(Frame::Line(buf));
    }
    Ok(if buf.len() > max {
        Frame::TooLarge
    } else {
        Frame::Line(buf)
    })
}

/// Only the user who owns the socket may talk to the daemon.
pub fn peer_allowed(peer_uid: u32, owner_uid: u32) -> bool {
    peer_uid == owner_uid
}

/// Bind the socket (replacing a stale file) with mode 0600. Returns the owner uid.
///
/// The caller must hold the single-instance lock, so an existing file can only be stale.
/// The parent `run/` dir is 0700, so nobody else can reach the socket in the instant before chmod.
pub fn bind(path: &Path) -> io::Result<(UnixListener, u32)> {
    match std::fs::remove_file(path) {
        Ok(()) => tracing::info!("removed stale socket"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    let owner = std::fs::metadata(path)?.uid();
    Ok((listener, owner))
}

/// Accept connections until shutdown, then wait (briefly) for open connections to finish.
pub async fn serve(
    listener: UnixListener,
    owner_uid: u32,
    ctx: Arc<Ctx>,
    shutdown: watch::Receiver<bool>,
) {
    let mut conns = JoinSet::new();
    let mut stop = shutdown.clone();
    loop {
        tokio::select! {
            _ = stop.wait_for(|stop| *stop) => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let uid = stream.peer_cred().map(|c| c.uid()).ok();
                    if !uid.is_some_and(|u| peer_allowed(u, owner_uid)) {
                        tracing::warn!(?uid, "rejected connection from another user");
                        continue;
                    }
                    conns.spawn(handle_conn(stream, ctx.clone(), shutdown.clone()));
                }
                Err(e) => tracing::warn!(error = %e, "accept failed"),
            },
        }
    }
    let drain = async { while conns.join_next().await.is_some() {} };
    if tokio::time::timeout(std::time::Duration::from_secs(2), drain)
        .await
        .is_err()
    {
        conns.abort_all();
    }
}

/// Responses and notifications share one queue, drained by a writer task, so attached output
/// never interleaves with a half-written line.
async fn handle_conn(stream: UnixStream, ctx: Arc<Ctx>, mut shutdown: watch::Receiver<bool>) {
    let (read, mut write) = stream.into_split();
    let (tx, mut rx) = mpsc::channel::<String>(OUTBOX);
    let writer = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if write.write_all(line.as_bytes()).await.is_err()
                || write.write_all(b"\n").await.is_err()
            {
                return;
            }
        }
    });
    let mut reader = BufReader::new(read);
    let mut state = ConnState::with_outbox(tx.clone());
    loop {
        let frame = tokio::select! {
            _ = shutdown.wait_for(|stop| *stop) => break,
            f = read_frame(&mut reader, MAX_FRAME) => f,
        };
        let reply = match frame {
            Ok(Frame::Line(line)) if line.iter().all(u8::is_ascii_whitespace) => continue,
            Ok(Frame::Line(line)) => rpc::dispatch(&ctx, &mut state, &line).await,
            Ok(Frame::TooLarge) => {
                let err = rpc::error_response(
                    serde_json::Value::Null,
                    INVALID_REQUEST,
                    "frame too large",
                );
                let _ = tx.send(err.to_string()).await;
                break; // can't resynchronize mid-frame: close
            }
            Ok(Frame::Eof) | Err(_) => break,
        };
        if let Some(reply) = reply
            && tx.send(reply).await.is_err()
        {
            break;
        }
        state.reply_sent();
    }
    drop(state); // stops attached streams
    drop(tx);
    let _ = writer.await; // flush what's queued, then close
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn frames(input: &[u8], max: usize) -> Vec<Frame> {
        let mut r = BufReader::new(input);
        let mut out = Vec::new();
        loop {
            let f = read_frame(&mut r, max).await.unwrap();
            let stop = matches!(f, Frame::Eof | Frame::TooLarge);
            out.push(f);
            if stop {
                return out;
            }
        }
    }

    #[tokio::test]
    async fn splits_lines_and_strips_crlf() {
        assert_eq!(
            frames(b"{\"a\":1}\r\n{}\n", 64).await,
            vec![
                Frame::Line(b"{\"a\":1}".to_vec()),
                Frame::Line(b"{}".to_vec()),
                Frame::Eof
            ]
        );
    }

    #[tokio::test]
    async fn accepts_a_line_of_exactly_max_bytes() {
        let mut input = vec![b'x'; 8];
        input.push(b'\n');
        assert_eq!(
            frames(&input, 8).await,
            vec![Frame::Line(vec![b'x'; 8]), Frame::Eof]
        );
    }

    #[tokio::test]
    async fn rejects_an_oversize_frame_without_reading_it_all() {
        let input = vec![b'x'; 100];
        assert_eq!(frames(&input, 8).await, vec![Frame::TooLarge]);
    }

    #[tokio::test]
    async fn final_line_without_newline_is_still_a_frame() {
        assert_eq!(
            frames(b"{}", 8).await,
            vec![Frame::Line(b"{}".to_vec()), Frame::Eof]
        );
    }

    #[test]
    fn only_the_owner_uid_is_allowed() {
        assert!(peer_allowed(501, 501));
        assert!(!peer_allowed(0, 501));
        assert!(!peer_allowed(502, 501));
    }
}
