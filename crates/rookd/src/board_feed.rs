//! `board.subscribe` (R2): a viewer's live copy of the board. Built only while someone watches,
//! so an idle daemon keeps no board in memory.
//!
//! The bus subscription is taken before the store is read, so no event falls between the
//! snapshot and the live stream; events already in the snapshot are skipped by `seq`. Changes
//! are sent as one `board.delta` per flush interval at most, usage totals are re-read from the
//! store's rollups (the one source of cost, estimates included), and resource samples are folded
//! in every few seconds. A viewer that fell behind gets a fresh `board.reset`.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use rook_protocol::{BoardDelta, BoardSnapshot, EventKind};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio::time::MissedTickBehavior;

use crate::board::{Board, Resources};
use crate::bus::{Bus, BusError, BusItem, Subscription};
use crate::rpc::notification;
use crate::sessions::Manager;
use crate::store::StoreError;

/// At most this many deltas per second reach a viewer (≈10/s).
pub const FLUSH_EVERY: Duration = Duration::from_millis(100);
/// How often resource samples (RSS, CPU) are folded into the cards.
pub const RESOURCES_EVERY: Duration = Duration::from_secs(2);
pub const DEFAULT_ROOTS: usize = 200;
pub const MAX_ROOTS: usize = 1000;

#[derive(thiserror::Error, Debug)]
pub enum FeedError {
    #[error(transparent)]
    Bus(#[from] BusError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What a running feed reports.
#[derive(Debug, Clone, PartialEq)]
pub enum FeedEvent {
    /// Cards that changed and cards that left, at most once per [`FLUSH_EVERY`].
    Delta(BoardDelta),
    /// The feed fell behind and rebuilt itself: the whole board again.
    Reset(BoardSnapshot),
}

/// A built board and the live subscription that continues it.
pub struct Feed {
    bus: Bus,
    sessions: Arc<Manager>,
    roots: usize,
    sub: Subscription,
    board: Board,
    seq: i64,
}

/// Live sessions' resources; a session the sampler has not measured yet has none.
fn resources(sessions: &Manager) -> HashMap<String, Resources> {
    sessions
        .live()
        .into_iter()
        .map(|l| {
            let sampled = l.usage.processes > 0;
            let r = Resources {
                rss_bytes: sampled.then_some(l.usage.rss_bytes),
                cpu_pct: sampled.then_some(l.usage.cpu_pct),
                isolated: l.isolated,
                assisted: l.assisted,
            };
            (l.id, r)
        })
        .collect()
}

impl Feed {
    /// Subscribe, then build the board of the newest `roots` root sessions.
    pub async fn open(bus: Bus, sessions: Arc<Manager>, roots: usize) -> Result<Self, FeedError> {
        let mut sub = bus.subscribe(0).await?;
        let (cards, seq) = bus.store().board_async(roots).await?;
        sub.skip_through(seq);
        let mut board = Board::new(roots);
        for card in cards {
            board.insert(card);
        }
        for a in sessions.approvals().list() {
            board.add_pending(&a.id, &a.session_id);
        }
        board.set_resources(&resources(&sessions));
        board.clear_changes();
        Ok(Self {
            bus,
            sessions,
            roots,
            sub,
            board,
            seq,
        })
    }

    pub fn snapshot(&self) -> BoardSnapshot {
        BoardSnapshot {
            cards: self.board.cards(),
            seq: self.seq,
        }
    }

    /// Stream deltas to `outbox` once `go` fires (after the subscribe reply is queued).
    pub async fn run(self, outbox: mpsc::Sender<String>, go: oneshot::Receiver<()>) {
        if go.await.is_err() {
            return;
        }
        self.run_events(|event| {
            let outbox = outbox.clone();
            async move {
                let message = match event {
                    FeedEvent::Delta(delta) => notification("board.delta", json!(delta)),
                    FeedEvent::Reset(snapshot) => notification("board.reset", json!(snapshot)),
                };
                outbox.send(message).await.is_ok()
            }
        })
        .await;
    }

    /// Keep the board current and hand each [`FeedEvent`] to `emit` until it returns `false` or
    /// the bus closes. `emit` is awaited before the next event is read, so a slow consumer slows
    /// the feed down and, past the bus's capacity, gets a [`FeedEvent::Reset`] instead of a gap.
    pub async fn run_events<F, Fut>(mut self, mut emit: F)
    where
        F: FnMut(FeedEvent) -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let mut flush = tokio::time::interval(FLUSH_EVERY);
        flush.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut samples = tokio::time::interval(RESOURCES_EVERY);
        samples.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut usage: BTreeSet<String> = BTreeSet::new();
        loop {
            tokio::select! {
                item = self.sub.next() => match item {
                    Some(BusItem::Event(e)) => {
                        if matches!(e.event.kind, EventKind::Usage(_)) {
                            usage.insert(e.event.session_id.clone());
                        }
                        self.board.apply(&e.event);
                        self.seq = e.seq;
                    }
                    Some(BusItem::Resync) => {
                        let Ok(fresh) = Feed::open(self.bus.clone(), self.sessions.clone(), self.roots).await else {
                            return;
                        };
                        self = fresh;
                        usage.clear();
                        if !emit(FeedEvent::Reset(self.snapshot())).await {
                            return;
                        }
                    }
                    None => return,
                },
                _ = flush.tick() => {
                    if !usage.is_empty() {
                        let ids: Vec<String> = std::mem::take(&mut usage).into_iter().collect();
                        if let Ok(totals) = self.bus.store().session_usage_async(ids).await {
                            for (id, t) in totals {
                                self.board.set_usage(&id, t);
                            }
                        }
                    }
                    if let Some(delta) = self.board.take_delta()
                        && !emit(FeedEvent::Delta(delta)).await
                    {
                        return;
                    }
                }
                _ = samples.tick() => self.board.set_resources(&resources(&self.sessions)),
            }
        }
    }
}
