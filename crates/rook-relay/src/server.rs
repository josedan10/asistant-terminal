//! The WebSocket front of the relay: handshake, limits, and glue between sockets and the hub.
//!
//! Order of events for every connection: the client has [`Config::hello_timeout`] to send a
//! valid `hello`; its credentials are checked; only then does it join the hub. Afterwards every
//! frame is rate limited and decoded strictly, and silence for [`Config::idle_timeout`] closes
//! the connection. Message bodies are never logged.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use rook_protocol::{ClientMsg, FrameError, MAX_FRAME_BYTES, SYNC_VERSION};
use tokio::sync::{mpsc, watch};

use crate::auth::{Auth, AuthError};
use crate::hub::{ConnId, Hub, Limits, Out, close};

#[derive(Debug, Clone)]
pub struct Config {
    pub limits: Limits,
    pub hello_timeout: Duration,
    pub idle_timeout: Duration,
    /// Sustained messages per second per connection, and the burst allowed on top.
    pub rate_per_sec: f64,
    pub rate_burst: f64,
    /// Messages queued for one client before it is dropped as too slow.
    pub queue: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            hello_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(60),
            rate_per_sec: 20.0,
            rate_burst: 40.0,
            queue: 256,
        }
    }
}

/// A token bucket: `rate` tokens per second up to `burst`.
struct Bucket {
    tokens: f64,
    last: Instant,
    rate: f64,
    burst: f64,
}

impl Bucket {
    fn new(rate: f64, burst: f64) -> Self {
        Self {
            tokens: burst,
            last: Instant::now(),
            rate,
            burst,
        }
    }

    fn take(&mut self) -> bool {
        let now = Instant::now();
        self.tokens =
            (self.tokens + now.duration_since(self.last).as_secs_f64() * self.rate).min(self.burst);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

struct Handle {
    tx: mpsc::Sender<String>,
    close: watch::Sender<Option<(u16, &'static str)>>,
}

pub struct Relay {
    auth: Arc<Auth>,
    cfg: Config,
    hub: Mutex<Hub>,
    conns: Mutex<HashMap<ConnId, Handle>>,
    next: AtomicU64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Relay {
    pub fn new(auth: Arc<Auth>, cfg: Config) -> Arc<Self> {
        Arc::new(Self {
            hub: Mutex::new(Hub::new(cfg.limits)),
            auth,
            cfg,
            conns: Mutex::default(),
            next: AtomicU64::new(1),
        })
    }

    /// The HTTP app: `/ws` for clients, `/healthz` for the platform.
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/ws", get(upgrade))
            .route("/healthz", get(|| async { "ok" }))
            .with_state(self.clone())
    }

    /// Serve on an already bound listener until it fails (tests, and `main` through axum).
    pub async fn serve_on(
        self: &Arc<Self>,
        listener: tokio::net::TcpListener,
    ) -> std::io::Result<()> {
        axum::serve(listener, self.router()).await
    }

    /// Disconnect a revoked device now.
    pub fn kick_device(&self, device_id: &str) {
        let outs = lock(&self.hub).kick_device(device_id);
        self.apply(outs);
    }

    fn apply(&self, outs: Vec<Out>) {
        let conns = lock(&self.conns);
        for out in outs {
            match out {
                Out::Send(id, msg) => {
                    if let Some(h) = conns.get(&id)
                        && h.tx.try_send(msg.encode()).is_err()
                    {
                        // Full or gone: a client that cannot keep up is cut loose.
                        h.close.send_replace(Some((close::LIMIT, "too slow")));
                    }
                }
                Out::Close(id, code, why) => {
                    if let Some(h) = conns.get(&id) {
                        h.close.send_replace(Some((code, why)));
                    }
                }
            }
        }
    }

    async fn serve(self: Arc<Self>, mut socket: WebSocket) {
        let Some((role, identity)) = self.handshake(&mut socket).await else {
            return;
        };
        let id: ConnId = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, mut rx) = mpsc::channel::<String>(self.cfg.queue);
        let (close_tx, mut close_rx) = watch::channel(None);
        // Cloned before anything can close us, so the writer also sees an early close.
        let mut writer_close = close_rx.clone();
        lock(&self.conns).insert(
            id,
            Handle {
                tx,
                close: close_tx,
            },
        );
        let outs = lock(&self.hub).join(id, role, identity, now_ms());
        self.apply(outs);

        let (mut sink, mut stream) = socket.split();
        let writer = tokio::spawn(async move {
            // A requested close always wins over queued messages and over a closed queue (the
            // connection's handle is dropped right after it asks to close), so the client is
            // told why.
            async fn send_close(
                sink: &mut (impl SinkExt<Message> + Unpin),
                close: &watch::Receiver<Option<(u16, &'static str)>>,
            ) {
                let (code, reason) = (*close.borrow()).unwrap_or((close::IDLE, ""));
                let _ = sink
                    .send(Message::Close(Some(CloseFrame {
                        code,
                        reason: reason.into(),
                    })))
                    .await;
            }
            loop {
                tokio::select! {
                    biased;
                    _ = writer_close.changed() => {
                        // Say what is queued (e.g. the error that explains the close), then close.
                        while let Ok(msg) = rx.try_recv() {
                            let _ = sink.send(Message::text(msg)).await;
                        }
                        send_close(&mut sink, &writer_close).await;
                        break;
                    }
                    msg = rx.recv() => match msg {
                        Some(msg) => {
                            if sink.send(Message::text(msg)).await.is_err() {
                                break;
                            }
                        }
                        None => {
                            if writer_close.borrow().is_some() {
                                send_close(&mut sink, &writer_close).await;
                            }
                            break;
                        }
                    },
                }
            }
        });

        let mut bucket = Bucket::new(self.cfg.rate_per_sec, self.cfg.rate_burst);
        loop {
            let frame = tokio::select! {
                _ = close_rx.changed() => break,
                f = tokio::time::timeout(self.cfg.idle_timeout, stream.next()) => f,
            };
            let msg = match frame {
                Err(_) => {
                    self.apply(vec![Out::Close(id, close::IDLE, "idle")]);
                    break;
                }
                Ok(None | Some(Err(_))) => break,
                Ok(Some(Ok(m))) => m,
            };
            if !bucket.take() {
                self.apply(vec![Out::Close(id, close::LIMIT, "rate limit")]);
                break;
            }
            let text = match msg {
                Message::Text(t) => t,
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(_) => break,
                Message::Binary(_) => {
                    self.apply(vec![Out::Close(id, close::BAD_FRAME, "text frames only")]);
                    break;
                }
            };
            match ClientMsg::decode(text.as_str()) {
                Ok(m) => {
                    let outs = lock(&self.hub).message(id, m, now_ms());
                    self.apply(outs);
                }
                Err(e) => {
                    tracing::debug!(conn = id, error = %e, "bad frame");
                    self.apply(vec![Out::Close(id, close::BAD_FRAME, "bad frame")]);
                    break;
                }
            }
        }

        let outs = lock(&self.hub).leave(id, now_ms());
        lock(&self.conns).remove(&id);
        self.apply(outs);
        // Let the writer flush a pending close frame, but never hang on a dead socket.
        let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    }

    /// The first frame must be a valid `hello` with working credentials.
    async fn handshake(
        &self,
        socket: &mut WebSocket,
    ) -> Option<(rook_protocol::SyncRole, crate::auth::Identity)> {
        let first = tokio::time::timeout(self.cfg.hello_timeout, socket.recv()).await;
        let Ok(Some(Ok(Message::Text(text)))) = first else {
            reject(socket, close::BAD_FRAME, "expected a hello").await;
            return None;
        };
        match ClientMsg::decode(text.as_str()) {
            Ok(ClientMsg::Hello { v, role, token }) => {
                if v != SYNC_VERSION {
                    reject(socket, close::BAD_VERSION, "unsupported protocol version").await;
                    return None;
                }
                match self.auth.authenticate(role, &token).await {
                    Ok(identity) => Some((role, identity)),
                    Err(AuthError::Unavailable) => {
                        tracing::warn!(?role, "the device store is unavailable");
                        reject(socket, close::UNAVAILABLE, "temporarily unavailable").await;
                        None
                    }
                    Err(e) => {
                        tracing::info!(?role, error = %e, "authentication failed");
                        reject(socket, close::UNAUTHORIZED, "unauthorized").await;
                        None
                    }
                }
            }
            Ok(_)
            | Err(FrameError::Malformed(_) | FrameError::Invalid(_) | FrameError::TooLarge) => {
                reject(socket, close::BAD_FRAME, "expected a hello").await;
                None
            }
        }
    }
}

async fn reject(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

async fn upgrade(State(relay): State<Arc<Relay>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| relay.serve(socket))
}
