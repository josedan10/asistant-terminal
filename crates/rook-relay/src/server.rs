//! The WebSocket front of the relay: handshake, limits, and glue between sockets and the hub.
//!
//! Order of events for every connection: the client has [`Config::hello_timeout`] to send a
//! valid `hello`; its credentials are checked; only then does it join the hub. Afterwards every
//! frame is rate limited and decoded strictly, and silence for [`Config::idle_timeout`] closes
//! the connection. Message bodies are never logged.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use rook_protocol::{ClientMsg, FrameError, MAX_FRAME_BYTES, SYNC_VERSION, ServerMsg};
use tokio::sync::{mpsc, watch};

use crate::audit::{AuditSink, record_in_background};
use crate::auth::{Auth, AuthError, token_hash};
use crate::hub::{ConnId, Hub, Limits, Out, close};
use crate::pairing::{PairLimiter, PairingStore, new_token};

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
    /// Pairing attempts per client address: this many at once, then one more per `pair_refill`.
    pub pair_burst: u32,
    pub pair_refill: Duration,
    /// Take the client address from this request header instead of the socket. Only set it
    /// behind a proxy that overwrites the header (for example `fly-client-ip` on Fly.io).
    pub client_ip_header: Option<String>,
    /// Sign-in for the web page (Supabase URL and anon key). Without it the page asks for a token.
    pub web_auth: Option<crate::web::WebAuth>,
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
            pair_burst: 5,
            pair_refill: Duration::from_secs(60),
            client_ip_header: None,
            web_auth: None,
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
    pairing: Option<Arc<dyn PairingStore>>,
    audit: Option<Arc<dyn AuditSink>>,
    pair_limiter: Mutex<PairLimiter>,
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
        Self::build(auth, None, None, cfg)
    }

    /// A relay that also pairs new computers through `pairing`.
    pub fn with_pairing(auth: Arc<Auth>, pairing: Arc<dyn PairingStore>, cfg: Config) -> Arc<Self> {
        Self::build(auth, Some(pairing), None, cfg)
    }

    /// A relay with everything optional switched on: pairing and the audit log.
    pub fn with_parts(
        auth: Arc<Auth>,
        pairing: Option<Arc<dyn PairingStore>>,
        audit: Option<Arc<dyn AuditSink>>,
        cfg: Config,
    ) -> Arc<Self> {
        Self::build(auth, pairing, audit, cfg)
    }

    fn build(
        auth: Arc<Auth>,
        pairing: Option<Arc<dyn PairingStore>>,
        audit: Option<Arc<dyn AuditSink>>,
        cfg: Config,
    ) -> Arc<Self> {
        Arc::new(Self {
            hub: Mutex::new(Hub::new(cfg.limits)),
            pair_limiter: Mutex::new(PairLimiter::new(cfg.pair_burst, cfg.pair_refill)),
            auth,
            pairing,
            audit,
            cfg,
            conns: Mutex::default(),
            next: AtomicU64::new(1),
        })
    }

    /// The HTTP app: `/ws` for clients, `/healthz` for the platform, and the web viewer's files.
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/ws", get(upgrade))
            .route("/healthz", get(|| async { "ok" }))
            .merge(crate::web::routes(self.cfg.web_auth.as_ref()))
            .with_state(self.clone())
    }

    /// The app as a service that knows each connection's peer address (pairing is limited per
    /// address). Use this, not `router()`, to serve.
    pub fn service(
        self: &Arc<Self>,
    ) -> axum::extract::connect_info::IntoMakeServiceWithConnectInfo<Router, SocketAddr> {
        self.router()
            .into_make_service_with_connect_info::<SocketAddr>()
    }

    /// Serve on an already bound listener until it fails (tests, and `main` through axum).
    pub async fn serve_on(
        self: &Arc<Self>,
        listener: tokio::net::TcpListener,
    ) -> std::io::Result<()> {
        axum::serve(listener, self.service()).await
    }

    /// Disconnect every connected computer that is no longer a live device. Returns how many
    /// were disconnected. A store that cannot answer disconnects nobody.
    pub async fn sweep_revoked(&self) -> usize {
        let ids = lock(&self.hub).connected_devices();
        match self.auth.gone(&ids).await {
            Ok(gone) => {
                for id in &gone {
                    self.kick_device(id);
                }
                gone.len()
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not check for revoked devices");
                0
            }
        }
    }

    /// Run [`Relay::sweep_revoked`] forever, every `every`.
    pub async fn sweep_revoked_forever(self: Arc<Self>, every: Duration) {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let n = self.sweep_revoked().await;
            if n > 0 {
                tracing::info!(devices = n, "disconnected revoked devices");
            }
        }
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
                Out::Audit(rec) => {
                    if let Some(sink) = &self.audit {
                        record_in_background(sink, rec);
                    }
                }
            }
        }
    }

    async fn serve(self: Arc<Self>, mut socket: WebSocket, ip: IpAddr) {
        let Some((role, identity)) = self.handshake(&mut socket, ip).await else {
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
        ip: IpAddr,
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
            Ok(ClientMsg::Pair { code }) => {
                self.pair(socket, ip, &code).await;
                None
            }
            Ok(_)
            | Err(FrameError::Malformed(_) | FrameError::Invalid(_) | FrameError::TooLarge) => {
                reject(socket, close::BAD_FRAME, "expected a hello").await;
                None
            }
        }
    }

    /// Trade a pairing code for a device token, once, and close. Neither the code nor the token
    /// is ever logged.
    async fn pair(&self, socket: &mut WebSocket, ip: IpAddr, code: &str) {
        let Some(store) = &self.pairing else {
            reject(socket, close::FORBIDDEN, "pairing is not available here").await;
            return;
        };
        if !lock(&self.pair_limiter).allow(ip, Instant::now()) {
            tracing::info!(%ip, "pairing attempts limited");
            reject(socket, close::LIMIT, "too many pairing attempts").await;
            return;
        }
        let Ok(token) = new_token() else {
            reject(socket, close::UNAVAILABLE, "temporarily unavailable").await;
            return;
        };
        match store.redeem(&token_hash(code), &token_hash(&token)).await {
            Ok(Some(device_id)) => {
                tracing::info!(device = %device_id, "a computer was paired");
                let reply = ServerMsg::Paired { device_id, token };
                let _ = socket.send(Message::text(reply.encode())).await;
                reject(socket, 1000, "paired").await;
            }
            // Unknown, used and expired are not told apart.
            Ok(None) => {
                reject(
                    socket,
                    close::UNAUTHORIZED,
                    "invalid or expired pairing code",
                )
                .await
            }
            Err(e) => {
                tracing::warn!(error = %e, "pairing store unavailable");
                reject(socket, close::UNAVAILABLE, "temporarily unavailable").await;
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

/// The caller's address: the configured proxy header when there is one and it parses, else the
/// socket's peer.
fn client_ip(headers: &HeaderMap, peer: SocketAddr, header: Option<&str>) -> IpAddr {
    header
        .and_then(|name| headers.get(name))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| peer.ip())
}

async fn upgrade(
    State(relay): State<Arc<Relay>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ip = client_ip(&headers, peer, relay.cfg.client_ip_header.as_deref());
    ws.max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| relay.serve(socket, ip))
}
