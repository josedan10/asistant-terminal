//! The outbound connection to the relay: connect, say hello, send the board, keep it current,
//! and start over (with a growing pause) whenever anything goes wrong. The relay's state is only
//! ever a copy: after every reconnect the daemon sends a fresh snapshot, so nothing needs
//! replaying and a long outage costs no memory.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use rook_protocol::{ClientMsg, MAX_APPROVALS, RemoteApproval, SYNC_VERSION, ServerMsg, SyncRole};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::board_feed::{DEFAULT_ROOTS, Feed, FeedEvent};
use crate::bus::Bus;
use crate::sessions::Manager;
use crate::sync::commands::Executor;
use crate::sync::minimize::{Coalescer, delta_frames, minimize, snapshot_frames};

/// A connection that stayed up this long resets the retry pause.
const STABLE_AFTER: Duration = Duration::from_secs(30);
const PING_EVERY: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Online,
    Offline,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Connecting => "connecting",
            State::Online => "online",
            State::Offline => "offline",
        }
    }
}

/// What `sync.status` reports. Never contains the token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub last_error: Option<String>,
    /// Unix epoch milliseconds of the last state change.
    pub since: u64,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: State::Offline,
            last_error: None,
            since: now_ms(),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Pause between attempts: doubles up to `max`, with up to 25% jitter, reset by a good run.
#[derive(Debug, Clone)]
pub struct Backoff {
    min: Duration,
    max: Duration,
    next: Duration,
}

impl Backoff {
    pub fn new(min: Duration, max: Duration) -> Self {
        Self {
            min,
            max,
            next: min,
        }
    }

    pub fn reset(&mut self) {
        self.next = self.min;
    }

    /// The pause to take now; `jitter` is in 0.0..1.0.
    pub fn pause(&mut self, jitter: f64) -> Duration {
        let base = self.next;
        self.next = (self.next * 2).min(self.max);
        base + base.mul_f64(0.25 * jitter.clamp(0.0, 1.0))
    }
}

pub struct Params {
    /// The normalized `wss://…/ws` URL (see `config::normalize_relay_url`).
    pub relay_url: String,
    pub token: String,
    pub bus: Bus,
    pub sessions: Arc<Manager>,
    /// Carries out the commands viewers send.
    pub executor: Arc<Executor>,
    pub status: Arc<Mutex<Status>>,
    pub backoff: Backoff,
}

fn set_status(status: &Mutex<Status>, state: State, error: Option<String>) {
    let mut s = status.lock().unwrap_or_else(|e| e.into_inner());
    if s.state != state || error.is_some() {
        s.since = now_ms();
    }
    s.state = state;
    if state == State::Online {
        s.last_error = None;
    } else if error.is_some() {
        s.last_error = error;
    }
}

/// A cheap source of jitter that needs no random crate.
fn jitter() -> f64 {
    f64::from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos())
            % 1000,
    ) / 1000.0
}

/// Run until `stop` fires. Every failure ends in a pause and a new attempt.
pub async fn run(mut p: Params, mut stop: watch::Receiver<bool>) {
    loop {
        set_status(&p.status, State::Connecting, None);
        let started = Instant::now();
        let outcome = tokio::select! {
            r = session(&p) => r,
            _ = stop.changed() => return,
        };
        if started.elapsed() >= STABLE_AFTER {
            p.backoff.reset();
        }
        let reason = match outcome {
            Ok(()) => "the relay closed the connection".to_string(),
            Err(e) => e,
        };
        tracing::info!(reason = %reason, "sync disconnected");
        set_status(&p.status, State::Offline, Some(reason));
        let pause = p.backoff.pause(jitter());
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            _ = stop.changed() => return,
        }
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send(ws: &mut Socket, msg: &ClientMsg) -> Result<(), String> {
    let text = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    ws.send(Message::text(text))
        .await
        .map_err(|e| e.to_string())
}

async fn send_all(ws: &mut Socket, frames: Vec<ClientMsg>) -> Result<(), String> {
    for f in &frames {
        send(ws, f).await?;
    }
    Ok(())
}

/// Wait for the relay's answer to `hello`.
async fn ready(ws: &mut Socket) -> Result<(), String> {
    let first = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .map_err(|_| "the relay did not answer the hello".to_string())?;
    match first {
        Some(Ok(Message::Text(t))) => match serde_json::from_str::<ServerMsg>(t.as_str()) {
            Ok(ServerMsg::Ready { .. }) => Ok(()),
            Ok(ServerMsg::Error { message, .. }) => Err(format!("the relay refused: {message}")),
            _ => Err("unexpected reply to the hello".into()),
        },
        Some(Ok(Message::Close(Some(f)))) => Err(match u16::from(f.code) {
            4401 => "the relay rejected the device token (unauthorized or revoked)".to_string(),
            4426 => "the relay speaks a different protocol version".to_string(),
            4429 => "the relay is limiting this computer (too many connections)".to_string(),
            4503 => {
                "the relay cannot check credentials right now (its database is down)".to_string()
            }
            code => format!("the relay closed the connection ({code})"),
        }),
        Some(Ok(_)) | None => Err("the relay closed the connection".into()),
        Some(Err(e)) => Err(e.to_string()),
    }
}

/// One connection, from connect to disconnect. `Ok` means the relay closed it cleanly.
async fn session(p: &Params) -> Result<(), String> {
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(p.relay_url.as_str()),
    )
    .await
    .map_err(|_| "timed out connecting to the relay".to_string())?
    .map_err(|e| format!("could not connect to the relay: {e}"))?;

    send(
        &mut ws,
        &ClientMsg::Hello {
            v: SYNC_VERSION,
            role: SyncRole::Daemon,
            token: p.token.clone(),
        },
    )
    .await?;
    ready(&mut ws).await?;

    let feed = Feed::open(p.bus.clone(), p.sessions.clone(), DEFAULT_ROOTS)
        .await
        .map_err(|e| e.to_string())?;
    let mut seq = 0u64;
    let board = feed.snapshot().cards;
    send_all(
        &mut ws,
        snapshot_frames(&mut seq, view(&p.sessions, &board)),
    )
    .await?;
    set_status(&p.status, State::Online, None);

    let (events_tx, mut events) = mpsc::channel::<FeedEvent>(1);
    let feed_task = tokio::spawn(feed.run_events(move |ev| {
        let tx = events_tx.clone();
        async move { tx.send(ev).await.is_ok() }
    }));
    let result = pump(&mut ws, &mut events, &mut seq, p).await;
    feed_task.abort();
    let _ = ws.close(None).await;
    result
}

/// The folder whose project a session belongs to: its own, or the repository of a worktree
/// rookd made for it.
fn project_dir(sessions: &Manager, cwd: &std::path::Path) -> std::path::PathBuf {
    sessions
        .worktrees()
        .and_then(|w| w.repo_of(cwd))
        .unwrap_or_else(|| cwd.to_path_buf())
}

/// The cards a viewer may see, minimized and labelled with their project. With projects
/// registered, a session outside every one of them is not shared at all.
fn view(
    sessions: &Manager,
    cards: &[rook_protocol::SessionCard],
) -> Vec<rook_protocol::RemoteCard> {
    let projects = sessions.projects();
    let restricts = projects.restricts();
    let label = |cwd: &str| projects.lookup(&project_dir(sessions, std::path::Path::new(cwd)));
    let shared: Vec<rook_protocol::SessionCard> = cards
        .iter()
        .filter(|c| !restricts || label(&c.cwd).is_some())
        .cloned()
        .collect();
    minimize(&shared, label)
}

/// The approvals waiting right now, as a viewer may see them.
fn approvals_view(sessions: &Manager) -> Vec<RemoteApproval> {
    sessions
        .approvals()
        .list()
        .into_iter()
        .filter(|a| {
            !sessions.projects().restricts()
                || sessions.get(&a.root_id).is_ok_and(|live| {
                    sessions
                        .projects()
                        .lookup(&project_dir(sessions, live.cwd()))
                        .is_some()
                })
        })
        .take(MAX_APPROVALS)
        .map(|a| {
            RemoteApproval {
                id: a.id,
                session_id: a.session_id,
                agent: a.agent,
                tool: a.tool,
                action: a.action,
                risk: a.risk,
                can_allow: a.can_allow,
                expires_at: a.expires_at,
            }
            .clipped()
        })
        .collect()
}

async fn pump(
    ws: &mut Socket,
    events: &mut mpsc::Receiver<FeedEvent>,
    seq: &mut u64,
    p: &Params,
) -> Result<(), String> {
    let epoch = Instant::now();
    let mut coalescer = Coalescer::default();
    let projects_at = p.sessions.projects().generation();
    // Commands run off this loop (a stop can take seconds) and answer through here.
    let (results_tx, mut results) = mpsc::channel::<ClientMsg>(16);
    let mut last_approvals: Option<Vec<RemoteApproval>> = None;
    let mut tick = tokio::time::interval(TICK);
    let mut ping = tokio::time::interval(PING_EVERY);
    loop {
        tokio::select! {
            ev = events.recv() => match ev {
                None => return Err("the board feed stopped".into()),
                Some(FeedEvent::Delta(d)) => {
                    let cards = view(&p.sessions, &d.cards);
                    coalescer.push(cards, d.removed);
                }
                Some(FeedEvent::Reset(snapshot)) => {
                    coalescer.reset();
                    send_all(ws, snapshot_frames(seq, view(&p.sessions, &snapshot.cards))).await?;
                }
            },
            _ = tick.tick() => {
                // The set of shared folders changed: start over so the relay's copy is rebuilt
                // from the new rules (cards that are no longer shared disappear).
                if p.sessions.projects().generation() != projects_at {
                    return Err("the shared folders changed; reconnecting".into());
                }
                let now = epoch.elapsed().as_millis() as u64;
                if let Some((cards, removed)) = coalescer.take_due(now) {
                    send_all(ws, delta_frames(seq, cards, removed)).await?;
                }
                // Tell the relay what is waiting for an answer, when that changes.
                let items = approvals_view(&p.sessions);
                let changed = match &last_approvals {
                    Some(prev) => *prev != items,
                    None => !items.is_empty(),
                };
                if changed {
                    send(ws, &ClientMsg::Approvals { items: items.clone() }).await?;
                    last_approvals = Some(items);
                }
            }
            Some(answer) = results.recv() => send(ws, &answer).await?,
            _ = ping.tick() => send(ws, &ClientMsg::Ping).await?,
            msg = ws.next() => match msg {
                None | Some(Ok(Message::Close(_))) => return Ok(()),
                Some(Err(e)) => return Err(e.to_string()),
                Some(Ok(Message::Text(t))) => {
                    if let Ok(ServerMsg::Command { id, by, command }) =
                        serde_json::from_str::<ServerMsg>(t.as_str())
                    {
                        let executor = p.executor.clone();
                        let tx = results_tx.clone();
                        tokio::spawn(async move {
                            let out = executor.run(&id, &by, command).await;
                            let _ = tx
                                .send(ClientMsg::CommandResult { id, ok: out.ok, reason: out.reason })
                                .await;
                        });
                    }
                }
                Some(Ok(_)) => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_a_cap_adds_bounded_jitter_and_resets() {
        let mut b = Backoff::new(Duration::from_secs(1), Duration::from_secs(60));
        let pauses: Vec<u64> = (0..8).map(|_| b.pause(0.0).as_secs()).collect();
        assert_eq!(pauses, [1, 2, 4, 8, 16, 32, 60, 60]);
        b.reset();
        assert_eq!(b.pause(0.0), Duration::from_secs(1));
        let mut b = Backoff::new(Duration::from_secs(4), Duration::from_secs(60));
        assert_eq!(b.pause(1.0), Duration::from_secs(5), "at most +25%");
        assert_eq!(b.pause(7.0), Duration::from_secs(10), "jitter is clamped");
    }

    #[test]
    fn status_tracks_state_and_keeps_the_last_error_until_online() {
        let s = Mutex::new(Status::default());
        set_status(&s, State::Connecting, None);
        set_status(&s, State::Offline, Some("boom".into()));
        assert_eq!(s.lock().unwrap().last_error.as_deref(), Some("boom"));
        set_status(&s, State::Connecting, None);
        assert_eq!(
            s.lock().unwrap().last_error.as_deref(),
            Some("boom"),
            "kept while retrying"
        );
        set_status(&s, State::Online, None);
        assert_eq!(s.lock().unwrap().last_error, None);
        assert_eq!(s.lock().unwrap().state.as_str(), "online");
    }
}
