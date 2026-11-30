//! SQLite store: WAL mode, versioned migrations, one writer thread.
//!
//! All writes go through a single thread that owns the read-write connection, so there is never
//! write contention. Reads open short-lived read-only connections (WAL allows them concurrently).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rook_protocol::{AgentEvent, EventKind, PlanUsageSnapshot, UsageEvent, UsageSource};
use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;
use tokio::sync::oneshot;

use crate::prices::PriceTable;

/// Ordered schema migrations. Index `i` upgrades `user_version` from `i` to `i + 1`.
/// Never edit a released entry; append a new one.
const MIGRATIONS: &[&str] = &[
    r"
CREATE TABLE sessions (
  id         TEXT PRIMARY KEY,
  parent_id  TEXT,
  agent      TEXT NOT NULL,
  state      TEXT NOT NULL,
  cwd        TEXT NOT NULL DEFAULT '',
  model      TEXT,
  task       TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE events (
  seq        INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id TEXT NOT NULL,
  ts         INTEGER NOT NULL,
  kind       TEXT NOT NULL,
  payload    TEXT NOT NULL
);
CREATE INDEX events_session_seq ON events (session_id, seq);
CREATE TABLE usage (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id    TEXT NOT NULL,
  ts            INTEGER NOT NULL,
  model         TEXT,
  input_tokens  INTEGER NOT NULL,
  output_tokens INTEGER NOT NULL,
  cache_read    INTEGER,
  cache_write   INTEGER,
  reasoning     INTEGER,
  cost_usd      REAL,
  cost_source   TEXT
);
CREATE INDEX usage_session ON usage (session_id, ts);
",
    r"
ALTER TABLE usage ADD COLUMN price_version TEXT;
CREATE TABLE usage_rollup (
  scope              TEXT NOT NULL,
  key                TEXT NOT NULL,
  model              TEXT NOT NULL,
  turns              INTEGER NOT NULL,
  input_tokens       INTEGER NOT NULL,
  output_tokens      INTEGER NOT NULL,
  cache_read         INTEGER NOT NULL,
  cache_write        INTEGER NOT NULL,
  reasoning          INTEGER NOT NULL,
  cost_usd           REAL NOT NULL,
  cost_estimated_usd REAL NOT NULL,
  unpriced_turns     INTEGER NOT NULL,
  PRIMARY KEY (scope, key, model)
);
",
    r"
CREATE TABLE plan_snapshots (
  provider    TEXT NOT NULL,
  account     TEXT NOT NULL,
  window      TEXT NOT NULL,
  snapshot    TEXT NOT NULL,
  observed_at INTEGER NOT NULL,
  PRIMARY KEY (provider, account, window)
);
",
];

pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

#[derive(thiserror::Error, Debug)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error(
        "database schema v{found} is newer than this rookd supports (v{supported}); upgrade rookd"
    )]
    NewerSchema { found: i64, supported: i64 },
    #[error("the store is closed")]
    Closed,
    #[error("background task failed: {0}")]
    Join(String),
}

/// An event with its position in the global log.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StoredEvent {
    pub seq: i64,
    pub event: AgentEvent,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionRow {
    pub id: String,
    pub parent_id: Option<String>,
    pub agent: String,
    pub state: String,
    pub cwd: String,
    pub model: Option<String>,
    pub task: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Rollup granularity (R13): per session, per task, per UTC day.
#[derive(Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Session,
    Task,
    Day,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Scope::Session => "session",
            Scope::Task => "task",
            Scope::Day => "day",
        }
    }
}

/// Totals for one (scope, key, model). Reported and estimated cost are kept apart so an
/// estimate is never shown as a fact; `unpriced_turns` counts turns with no cost at all.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RollupRow {
    pub key: String,
    pub model: String,
    pub turns: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub reasoning: i64,
    pub cost_usd: f64,
    pub cost_estimated_usd: f64,
    pub unpriced_turns: i64,
}

/// Apply pending migrations. Refuses databases written by a newer schema.
pub fn migrate(conn: &mut Connection) -> Result<i64, StoreError> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(StoreError::NewerSchema {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(SCHEMA_VERSION)
}

fn open_rw(path: &Path) -> Result<Connection, StoreError> {
    let mut conn = Connection::open(path)?;
    let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
    debug_assert_eq!(mode.to_lowercase(), "wal");
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(Duration::from_secs(5))?;
    migrate(&mut conn)?;
    Ok(conn)
}

enum Cmd {
    Append(Box<AgentEvent>, oneshot::Sender<Result<i64, StoreError>>),
    Shutdown(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct Store {
    path: Arc<PathBuf>,
    price_version: Arc<str>,
    tx: mpsc::Sender<Cmd>,
    writer: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Store {
    /// Open (creating and migrating if needed) and start the writer thread.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, StoreError> {
        Self::open_with(path, PriceTable::builtin())
    }

    /// Like [`Store::open`], estimating unreported costs with `prices`.
    pub fn open_with(path: impl Into<PathBuf>, prices: PriceTable) -> Result<Self, StoreError> {
        let path = path.into();
        let conn = open_rw(&path)?;
        let (tx, rx) = mpsc::channel();
        let price_version: Arc<str> = prices.version.as_str().into();
        let writer = std::thread::Builder::new()
            .name("rookd-store-writer".into())
            .spawn(move || writer_loop(conn, rx, prices))
            .map_err(|e| StoreError::Join(e.to_string()))?;
        Ok(Self {
            path: Arc::new(path),
            price_version,
            tx,
            writer: Arc::new(Mutex::new(Some(writer))),
        })
    }

    /// Append an event; returns its sequence number once committed.
    pub async fn append(&self, event: AgentEvent) -> Result<i64, StoreError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Append(Box::new(event), reply))
            .map_err(|_| StoreError::Closed)?;
        rx.await.map_err(|_| StoreError::Closed)?
    }

    /// Flush and stop the writer thread. Idempotent.
    pub async fn close(&self) {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Cmd::Shutdown(reply)).is_ok() {
            let _ = rx.await;
        }
        let handle = self.writer.lock().ok().and_then(|mut w| w.take());
        if let Some(h) = handle {
            let _ = tokio::task::spawn_blocking(move || h.join()).await;
        }
    }

    fn read_conn(&self) -> Result<Connection, StoreError> {
        let conn = Connection::open_with_flags(
            self.path.as_path(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(conn)
    }

    /// The last `limit` events (optionally of one session), oldest first.
    pub fn tail(
        &self,
        session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        let conn = self.read_conn()?;
        let sql = "SELECT seq, payload FROM (
                     SELECT seq, payload FROM events
                     WHERE (?1 IS NULL OR session_id = ?1)
                     ORDER BY seq DESC LIMIT ?2
                   ) ORDER BY seq ASC";
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![session_id, limit as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (seq, payload) = row?;
            Ok(StoredEvent {
                seq,
                event: serde_json::from_str(&payload)?,
            })
        })
        .collect()
    }

    pub async fn tail_async(
        &self,
        session_id: Option<String>,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.tail(session_id.as_deref(), limit))
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    pub fn sessions(&self) -> Result<Vec<SessionRow>, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, parent_id, agent, state, cwd, model, task, created_at, updated_at
             FROM sessions ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SessionRow {
                id: r.get(0)?,
                parent_id: r.get(1)?,
                agent: r.get(2)?,
                state: r.get(3)?,
                cwd: r.get(4)?,
                model: r.get(5)?,
                task: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub async fn sessions_async(&self) -> Result<Vec<SessionRow>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.sessions())
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    /// The price table version used for new estimates.
    pub fn price_version(&self) -> &str {
        &self.price_version
    }

    /// Rollups for `scope`, optionally one key, newest keys first for days.
    pub fn rollups(
        &self,
        scope: Scope,
        key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RollupRow>, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT key, model, turns, input_tokens, output_tokens, cache_read, cache_write,
                    reasoning, cost_usd, cost_estimated_usd, unpriced_turns
             FROM usage_rollup WHERE scope = ?1 AND (?2 IS NULL OR key = ?2)
             ORDER BY key DESC, model ASC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![scope.as_str(), key, limit as i64], |r| {
            Ok(RollupRow {
                key: r.get(0)?,
                model: r.get(1)?,
                turns: r.get(2)?,
                input_tokens: r.get(3)?,
                output_tokens: r.get(4)?,
                cache_read: r.get(5)?,
                cache_write: r.get(6)?,
                reasoning: r.get(7)?,
                cost_usd: r.get(8)?,
                cost_estimated_usd: r.get(9)?,
                unpriced_turns: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub async fn rollups_async(
        &self,
        scope: Scope,
        key: Option<String>,
        limit: usize,
    ) -> Result<Vec<RollupRow>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.rollups(scope, key.as_deref(), limit))
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    /// The latest reading of every plan window, ordered by provider, account and window.
    pub fn plans(&self) -> Result<Vec<PlanUsageSnapshot>, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt =
            conn.prepare("SELECT snapshot FROM plan_snapshots ORDER BY provider, account, window")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    pub async fn plans_async(&self) -> Result<Vec<PlanUsageSnapshot>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.plans())
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }
}

fn writer_loop(mut conn: Connection, rx: mpsc::Receiver<Cmd>, prices: PriceTable) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Append(event, reply) => {
                let _ = reply.send(append_tx(&mut conn, &event, &prices));
            }
            Cmd::Shutdown(reply) => {
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
                let _ = reply.send(());
                return;
            }
        }
    }
}

/// A serde enum's wire name (`"claude"`, `"running"`, `"tool_call"`).
fn wire_name<T: Serialize>(v: &T) -> Result<String, serde_json::Error> {
    let value = serde_json::to_value(v)?;
    Ok(match value {
        serde_json::Value::String(s) => s,
        serde_json::Value::Object(m) => m
            .get("type")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    })
}

/// Keep the newest reading per (provider, account, window); an older one never overwrites it.
fn record_plan(tx: &rusqlite::Transaction<'_>, p: &PlanUsageSnapshot) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO plan_snapshots (provider, account, window, snapshot, observed_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (provider, account, window) DO UPDATE SET
           snapshot = excluded.snapshot, observed_at = excluded.observed_at
         WHERE excluded.observed_at >= plan_snapshots.observed_at",
        params![
            wire_name(&p.provider)?,
            p.account,
            wire_name(&p.window)?,
            serde_json::to_string(p)?,
            p.observed_at as i64,
        ],
    )?;
    Ok(())
}

/// How a usage report is costed: reported by the agent, estimated from the price table, or unknown.
enum Cost {
    Reported(f64, UsageSource),
    Estimated(f64, Option<String>),
    Unknown,
}

fn cost_of(u: &UsageEvent, prices: &PriceTable) -> Cost {
    match (u.cost_usd, u.cost_source) {
        (Some(c), Some(UsageSource::Estimated)) => Cost::Estimated(c, None),
        (Some(c), source) => Cost::Reported(c, source.unwrap_or(UsageSource::Reported)),
        (None, _) => match prices.estimate(u) {
            Some(c) => Cost::Estimated(c, Some(prices.version.clone())),
            None => Cost::Unknown,
        },
    }
}

fn record_usage(
    tx: &rusqlite::Transaction<'_>,
    session_id: &str,
    ts: i64,
    u: &UsageEvent,
    prices: &PriceTable,
) -> Result<(), StoreError> {
    let cost = cost_of(u, prices);
    let (cost_usd, source, version) = match &cost {
        Cost::Reported(c, s) => (Some(*c), Some(wire_name(s)?), None),
        Cost::Estimated(c, v) => (Some(*c), Some("estimated".to_string()), v.clone()),
        Cost::Unknown => (None, None, None),
    };
    tx.execute(
        "INSERT INTO usage (session_id, ts, model, input_tokens, output_tokens, cache_read,
                            cache_write, reasoning, cost_usd, cost_source, price_version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            session_id,
            ts,
            u.model,
            u.input_tokens as i64,
            u.output_tokens as i64,
            u.cache_read_tokens.map(|v| v as i64),
            u.cache_write_tokens.map(|v| v as i64),
            u.reasoning_tokens.map(|v| v as i64),
            cost_usd,
            source,
            version,
        ],
    )?;
    let (reported, estimated, unpriced) = match cost {
        Cost::Reported(c, _) => (c, 0.0, 0),
        Cost::Estimated(c, _) => (0.0, c, 0),
        Cost::Unknown => (0.0, 0.0, 1),
    };
    let task: Option<String> = tx.query_row(
        "SELECT task FROM sessions WHERE id = ?1",
        params![session_id],
        |r| r.get(0),
    )?;
    let day: String = tx.query_row("SELECT date(?1 / 1000, 'unixepoch')", params![ts], |r| {
        r.get(0)
    })?;
    let keys = [
        (Scope::Session, Some(session_id.to_string())),
        (Scope::Task, task.filter(|t| !t.is_empty())),
        (Scope::Day, Some(day)),
    ];
    for (scope, key) in keys {
        let Some(key) = key else { continue };
        tx.execute(
            "INSERT INTO usage_rollup VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (scope, key, model) DO UPDATE SET
               turns = turns + 1,
               input_tokens = input_tokens + excluded.input_tokens,
               output_tokens = output_tokens + excluded.output_tokens,
               cache_read = cache_read + excluded.cache_read,
               cache_write = cache_write + excluded.cache_write,
               reasoning = reasoning + excluded.reasoning,
               cost_usd = cost_usd + excluded.cost_usd,
               cost_estimated_usd = cost_estimated_usd + excluded.cost_estimated_usd,
               unpriced_turns = unpriced_turns + excluded.unpriced_turns",
            params![
                scope.as_str(),
                key,
                u.model.clone().unwrap_or_default(),
                u.input_tokens as i64,
                u.output_tokens as i64,
                u.cache_read_tokens.unwrap_or(0) as i64,
                u.cache_write_tokens.unwrap_or(0) as i64,
                u.reasoning_tokens.unwrap_or(0) as i64,
                reported,
                estimated,
                unpriced,
            ],
        )?;
    }
    Ok(())
}

fn append_tx(
    conn: &mut Connection,
    ev: &AgentEvent,
    prices: &PriceTable,
) -> Result<i64, StoreError> {
    let ts = ev.ts as i64;
    let agent = wire_name(&ev.agent)?;
    let kind = wire_name(&ev.kind)?;
    let payload = serde_json::to_string(ev)?;
    let tx = conn.transaction()?;
    // Every event makes sure its session row exists; `started` and `state` events update it.
    tx.execute(
        "INSERT INTO sessions (id, parent_id, agent, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'running', ?4, ?4)
         ON CONFLICT(id) DO UPDATE SET updated_at = MAX(updated_at, excluded.updated_at)",
        params![ev.session_id, ev.parent_id, agent, ts],
    )?;
    match &ev.kind {
        EventKind::Started { cwd, model, task } => {
            tx.execute(
                "UPDATE sessions SET cwd = ?2, model = ?3, task = ?4 WHERE id = ?1",
                params![ev.session_id, cwd, model, task],
            )?;
        }
        EventKind::State { state } => {
            tx.execute(
                "UPDATE sessions SET state = ?2 WHERE id = ?1",
                params![ev.session_id, wire_name(state)?],
            )?;
        }
        EventKind::Usage(u) => record_usage(&tx, &ev.session_id, ts, u, prices)?,
        EventKind::Plan(p) => record_plan(&tx, p)?,
        _ => {}
    }
    tx.execute(
        "INSERT INTO events (session_id, ts, kind, payload) VALUES (?1, ?2, ?3, ?4)",
        params![ev.session_id, ts, kind, payload],
    )?;
    let seq = tx.last_insert_rowid();
    tx.commit()?;
    Ok(seq)
}
