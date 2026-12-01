//! Event bus: persist first, then broadcast.
//!
//! A subscriber gets a snapshot (the last N stored events) followed by live events, with no gap
//! and no duplicate: it subscribes to the broadcast *before* reading the snapshot and drops live
//! events whose `seq` is already covered. A subscriber that falls behind gets `Resync` and should
//! subscribe again; it never slows the publisher down.

use rook_protocol::{AgentEvent, Validate, ValidationError};
use tokio::sync::broadcast;

use crate::store::{Store, StoreError, StoredEvent};

#[derive(thiserror::Error, Debug)]
pub enum BusError {
    #[error("invalid event: {0}")]
    Invalid(#[from] ValidationError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Debug, PartialEq)]
pub enum BusItem {
    Event(StoredEvent),
    /// Events were dropped for this subscriber; re-subscribe to get a fresh snapshot.
    Resync,
}

#[derive(Clone)]
pub struct Bus {
    store: Store,
    tx: broadcast::Sender<StoredEvent>,
}

impl Bus {
    pub fn new(store: Store, capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { store, tx }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Validate, persist, then broadcast. Returns the stored event.
    pub async fn publish(&self, event: AgentEvent) -> Result<StoredEvent, BusError> {
        event.validate()?;
        let seq = self.store.append(event.clone()).await?;
        let stored = StoredEvent { seq, event };
        let _ = self.tx.send(stored.clone()); // no subscribers is fine
        Ok(stored)
    }

    pub async fn subscribe(&self, snapshot: usize) -> Result<Subscription, BusError> {
        let rx = self.tx.subscribe();
        let snapshot = self.store.tail_async(None, snapshot).await?;
        let last_seq = snapshot.last().map_or(0, |e| e.seq);
        Ok(Subscription {
            snapshot,
            rx,
            last_seq,
        })
    }
}

pub struct Subscription {
    pub snapshot: Vec<StoredEvent>,
    rx: broadcast::Receiver<StoredEvent>,
    last_seq: i64,
}

impl Subscription {
    /// Skip live events up to `seq` (already covered by a snapshot read elsewhere).
    pub fn skip_through(&mut self, seq: i64) {
        self.last_seq = self.last_seq.max(seq);
    }

    /// The next live event after the snapshot. `None` when the bus is gone.
    pub async fn next(&mut self) -> Option<BusItem> {
        loop {
            match self.rx.recv().await {
                Ok(e) if e.seq <= self.last_seq => continue,
                Ok(e) => {
                    self.last_seq = e.seq;
                    return Some(BusItem::Event(e));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => return Some(BusItem::Resync),
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}
