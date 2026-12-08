//! SQLite store: WAL mode, versioned migrations, one writer thread.
//!
//! All writes go through a single thread that owns the read-write connection, so there is never
//! write contention. Reads open short-lived read-only connections (WAL allows them concurrently).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rook_protocol::{
    AgentEvent, AgentKind, CardTokens, EventKind, PlanUsageSnapshot, SessionCard, SessionState,
    UsageEvent, UsageSource,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::board::UsageTotals;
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
    // Remote commands received through the sync relay, accepted or refused (phase 5C).
    r"
CREATE TABLE remote_audit (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ts         INTEGER NOT NULL,
  user_id    TEXT NOT NULL,
  command_id TEXT NOT NULL,
  kind       TEXT NOT NULL,
  target     TEXT,
  ok         INTEGER NOT NULL,
  reason     TEXT
);
",
    // How a conversation continues (JSON, see `sessions::Continuation`), so a reply can resume it
    // after the daemon restarts. NULL for sessions that cannot be resumed.
    "ALTER TABLE sessions ADD COLUMN continuation TEXT;",
    // How a session was started (JSON, see `sessions::Recipe`), so `sessions.restart` can run it
    // again after the daemon restarts. NULL for sessions started before this was kept.
    "ALTER TABLE sessions ADD COLUMN recipe TEXT;",
    // Each team's state (JSON, see `teams::Saved`), so a team can be read again after the daemon
    // restarts.
    r"
CREATE TABLE teams (
  id         TEXT PRIMARY KEY,
  data       TEXT NOT NULL,
  updated_at INTEGER NOT NULL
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
    Continuation(String, String, oneshot::Sender<Result<(), StoreError>>),
    /// Session id, agent, time, and the recipe (JSON). Creates the session row when it is new.
    Recipe(
        String,
        AgentKind,
        i64,
        String,
        oneshot::Sender<Result<(), StoreError>>,
    ),
    /// Team id, time, and the team's state (JSON). Replaces what was stored for the id.
    Team(String, i64, String, oneshot::Sender<Result<(), StoreError>>),
    Audit(Box<AuditEntry>, oneshot::Sender<Result<i64, StoreError>>),
    Plan(
        Box<PlanUsageSnapshot>,
        oneshot::Sender<Result<(), StoreError>>,
    ),
    Shutdown(oneshot::Sender<()>),
}

/// How many audit rows are kept; older ones are dropped as new ones arrive.
pub const AUDIT_KEEP: i64 = 10_000;

/// One remote command and what became of it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    /// Row id, set by the store (ignored when appending).
    #[serde(default)]
    pub id: i64,
    /// Unix epoch milliseconds when the computer handled it.
    pub ts: u64,
    /// Who sent it: the user id the relay stamped on the command.
    pub user_id: String,
    pub command_id: String,
    /// `approve`, `deny`, `stop`, `kill`, `stop_all`, or `unknown` for something refused as invalid.
    pub kind: String,
    /// The approval or session it was about, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub ok: bool,
    /// Why it was refused or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn append_audit(conn: &Connection, e: &AuditEntry) -> Result<i64, StoreError> {
    conn.execute(
        "INSERT INTO remote_audit (ts, user_id, command_id, kind, target, ok, reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            e.ts as i64,
            e.user_id,
            e.command_id,
            e.kind,
            e.target,
            e.ok,
            e.reason
        ],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "DELETE FROM remote_audit WHERE id <= ?1",
        params![id - AUDIT_KEEP],
    )?;
    Ok(id)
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

    /// Store how a conversation continues (JSON) under its session id.
    pub async fn set_continuation(
        &self,
        session_id: String,
        json: String,
    ) -> Result<(), StoreError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Continuation(session_id, json, reply))
            .map_err(|_| StoreError::Closed)?;
        rx.await.map_err(|_| StoreError::Closed)?
    }

    /// Store how a session was started (JSON) under its id. Called before the session's first
    /// event, so the row may not exist yet: it is created here, as the event path would create it.
    pub async fn set_recipe(
        &self,
        session_id: String,
        agent: AgentKind,
        ts: i64,
        json: String,
    ) -> Result<(), StoreError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Recipe(session_id, agent, ts, json, reply))
            .map_err(|_| StoreError::Closed)?;
        rx.await.map_err(|_| StoreError::Closed)?
    }

    /// Store a team's state (JSON) under its id, replacing the last one.
    pub async fn save_team(&self, id: String, ts: i64, json: String) -> Result<(), StoreError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Team(id, ts, json, reply))
            .map_err(|_| StoreError::Closed)?;
        rx.await.map_err(|_| StoreError::Closed)?
    }

    /// Every stored team's state (JSON), oldest first.
    pub fn teams(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare("SELECT data FROM teams ORDER BY updated_at ASC, id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub async fn teams_async(&self) -> Result<Vec<String>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.teams())
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    /// A session's state and stored recipe; `None` when the store has no such session.
    pub fn recipe(&self, session_id: &str) -> Result<Option<(String, Option<String>)>, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare("SELECT state, recipe FROM sessions WHERE id = ?1")?;
        let row = stmt
            .query_row(params![session_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row)
    }

    pub async fn recipe_async(
        &self,
        session_id: String,
    ) -> Result<Option<(String, Option<String>)>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.recipe(&session_id))
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    /// A session's state and stored continuation; `None` when the store has no such session.
    pub fn continuation(
        &self,
        session_id: &str,
    ) -> Result<Option<(String, Option<String>)>, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare("SELECT state, continuation FROM sessions WHERE id = ?1")?;
        let row = stmt
            .query_row(params![session_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row)
    }

    pub async fn continuation_async(
        &self,
        session_id: String,
    ) -> Result<Option<(String, Option<String>)>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.continuation(&session_id))
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    /// Record a remote command in the audit log; returns its row id.
    pub async fn append_audit(&self, entry: AuditEntry) -> Result<i64, StoreError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Audit(Box::new(entry), reply))
            .map_err(|_| StoreError::Closed)?;
        rx.await.map_err(|_| StoreError::Closed)?
    }

    /// The newest audit rows first, older than row `before` when given.
    pub fn audit(&self, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, ts, user_id, command_id, kind, target, ok, reason FROM remote_audit
             WHERE id < ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![before.unwrap_or(i64::MAX), limit], |r| {
            Ok(AuditEntry {
                id: r.get(0)?,
                ts: r.get::<_, i64>(1)? as u64,
                user_id: r.get(2)?,
                command_id: r.get(3)?,
                kind: r.get(4)?,
                target: r.get(5)?,
                ok: r.get(6)?,
                reason: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub async fn audit_async(
        &self,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<AuditEntry>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.audit(before, limit))
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    /// Record a plan reading that did not come from a session's event stream (for example one read
    /// from an agent's own log). Like event readings, an older one never replaces a newer one.
    pub async fn record_plan(&self, plan: PlanUsageSnapshot) -> Result<(), StoreError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Plan(Box::new(plan), reply))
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

    /// `(agent, model)` of top-level sessions, most recently active first, one row per pair.
    pub fn recent_models(&self, limit: u32) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT agent, model FROM sessions
             WHERE parent_id IS NULL AND model IS NOT NULL AND model <> ''
             GROUP BY agent, model ORDER BY MAX(updated_at) DESC, agent ASC, model ASC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub async fn recent_models_async(
        &self,
        limit: u32,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.recent_models(limit))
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

/// Ids per SQL statement when a query takes a list (well under SQLite's variable limit).
const ID_CHUNK: usize = 500;

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// A serde enum from its wire name, or `fallback` for names this build does not know.
fn from_wire<T: serde::de::DeserializeOwned>(name: &str, fallback: T) -> T {
    serde_json::from_value(serde_json::Value::String(name.into())).unwrap_or(fallback)
}

/// One page of a session's events, oldest first, and where the previous page ends.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventPage {
    pub events: Vec<StoredEvent>,
    /// Pass as `beforeSeq` for older events; `None` when this page reaches the first event.
    pub next_before: Option<i64>,
}

impl Store {
    /// Cards for the newest `max_roots` root sessions and all their subagents, with usage
    /// totals, current step and last error, plus the newest event `seq` they include. Read in
    /// one transaction, so the cards and the `seq` agree.
    pub fn board(&self, max_roots: usize) -> Result<(Vec<SessionCard>, i64), StoreError> {
        let conn = self.read_conn()?;
        let tx = conn.unchecked_transaction()?;
        let seq: i64 =
            tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?;
        let mut stmt = tx.prepare(
            "WITH RECURSIVE roots(id) AS (
               SELECT id FROM sessions WHERE parent_id IS NULL
               ORDER BY updated_at DESC, id DESC LIMIT ?1
             ),
             tree(id, root) AS (
               SELECT id, id FROM roots
               UNION
               SELECT s.id, tree.root FROM sessions s JOIN tree ON s.parent_id = tree.id
             )
             SELECT s.id, s.parent_id, tree.root, s.agent, s.state, s.cwd, s.model, s.task,
                    s.created_at, s.updated_at
             FROM tree JOIN sessions s ON s.id = tree.id
             ORDER BY s.created_at ASC, s.id ASC",
        )?;
        let rows = stmt.query_map(params![max_roots as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
            ))
        })?;
        let mut cards: Vec<SessionCard> = Vec::new();
        for row in rows {
            let (id, parent, root, agent, state, cwd, model, task, created, updated) = row?;
            let mut card = SessionCard::new(
                id,
                parent,
                from_wire(&agent, AgentKind::Generic),
                created.max(0) as u64,
            );
            card.root_id = root;
            card.state = from_wire(&state, SessionState::Queued);
            card.cwd = cwd;
            card.model = model;
            card.task = task;
            card.updated_at = updated.max(0) as u64;
            cards.push(card);
        }
        drop(stmt);
        let ids: Vec<String> = cards.iter().map(|c| c.id.clone()).collect();
        let usage = session_usage(&tx, &ids)?;
        let steps = latest_payloads(&tx, &ids, &["tool_call", "progress", "finished"])?;
        let errors = latest_payloads(&tx, &ids, &["error"])?;
        let index: HashMap<String, usize> = cards
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id.clone(), i))
            .collect();
        for i in 0..cards.len() {
            if let Some(p) = cards[i].parent_id.clone()
                && let Some(&pi) = index.get(&p)
            {
                let child = cards[i].id.clone();
                cards[pi].children.push(child);
            }
        }
        for card in &mut cards {
            if let Some(u) = usage.get(&card.id) {
                card.tokens = u.tokens;
                card.cost_usd = u.cost_usd;
                card.cost_estimated_usd = u.cost_estimated_usd;
                card.unpriced_turns = u.unpriced_turns;
            }
            let live = !matches!(
                card.state,
                SessionState::Done | SessionState::Failed | SessionState::Stopped
            );
            card.step = steps
                .get(&card.id)
                .filter(|_| live)
                .and_then(|e| match &e.kind {
                    EventKind::ToolCall { name, summary, .. } if summary.is_empty() => {
                        Some(name.clone())
                    }
                    EventKind::ToolCall { name, summary, .. } => Some(format!("{name}: {summary}")),
                    EventKind::Progress { step, .. } => step.clone(),
                    _ => None,
                })
                .map(|s| cut(&s, crate::board::STEP_MAX));
            card.last_error = errors.get(&card.id).and_then(|e| match &e.kind {
                EventKind::Error { message } => Some(cut(message, crate::board::ERROR_MAX)),
                _ => None,
            });
        }
        tx.commit()?;
        Ok((cards, seq))
    }

    pub async fn board_async(
        &self,
        max_roots: usize,
    ) -> Result<(Vec<SessionCard>, i64), StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.board(max_roots))
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    /// Usage totals per session (all models summed), from the session rollups.
    pub fn session_usage(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, UsageTotals>, StoreError> {
        let conn = self.read_conn()?;
        session_usage(&conn, ids)
    }

    pub async fn session_usage_async(
        &self,
        ids: Vec<String>,
    ) -> Result<HashMap<String, UsageTotals>, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.session_usage(&ids))
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }

    /// Up to `limit` events of a session before `before` (newest when `None`), oldest first.
    pub fn events_page(
        &self,
        session_id: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<EventPage, StoreError> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT seq, payload FROM events
             WHERE session_id = ?1 AND (?2 IS NULL OR seq < ?2)
             ORDER BY seq DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![session_id, before, limit as i64 + 1], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut events = rows
            .map(|row| {
                let (seq, payload) = row?;
                Ok(StoredEvent {
                    seq,
                    event: serde_json::from_str(&payload)?,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let more = events.len() > limit;
        events.truncate(limit);
        events.reverse();
        let next_before = more.then(|| events.first().map(|e| e.seq)).flatten();
        Ok(EventPage {
            events,
            next_before,
        })
    }

    pub async fn events_page_async(
        &self,
        session_id: String,
        before: Option<i64>,
        limit: usize,
    ) -> Result<EventPage, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || s.events_page(&session_id, before, limit))
            .await
            .map_err(|e| StoreError::Join(e.to_string()))?
    }
}

fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

fn session_usage(
    conn: &Connection,
    ids: &[String],
) -> Result<HashMap<String, UsageTotals>, StoreError> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(ID_CHUNK) {
        let sql = format!(
            "SELECT key, SUM(input_tokens), SUM(output_tokens), SUM(cache_read), SUM(cache_write),
                    SUM(reasoning), SUM(cost_usd), SUM(cost_estimated_usd), SUM(unpriced_turns)
             FROM usage_rollup WHERE scope = 'session' AND key IN ({}) GROUP BY key",
            placeholders(chunk.len())
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(chunk), |r| {
            let n = |i: usize| r.get::<_, i64>(i).map(|v| v.max(0) as u64);
            Ok((
                r.get::<_, String>(0)?,
                UsageTotals {
                    tokens: CardTokens {
                        input: n(1)?,
                        output: n(2)?,
                        cache_read: n(3)?,
                        cache_write: n(4)?,
                        reasoning: n(5)?,
                    },
                    cost_usd: r.get(6)?,
                    cost_estimated_usd: r.get(7)?,
                    unpriced_turns: n(8)?,
                },
            ))
        })?;
        for row in rows {
            let (key, totals) = row?;
            out.insert(key, totals);
        }
    }
    Ok(out)
}

/// The newest event of one of `kinds` for each session.
fn latest_payloads(
    conn: &Connection,
    ids: &[String],
    kinds: &[&str],
) -> Result<HashMap<String, AgentEvent>, StoreError> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(ID_CHUNK) {
        let sql = format!(
            "SELECT session_id, payload FROM events WHERE seq IN (
               SELECT MAX(seq) FROM events
               WHERE session_id IN ({}) AND kind IN ({})
               GROUP BY session_id)",
            placeholders(chunk.len()),
            placeholders(kinds.len())
        );
        let mut stmt = conn.prepare(&sql)?;
        let args = chunk
            .iter()
            .map(String::as_str)
            .chain(kinds.iter().copied());
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, payload) = row?;
            out.insert(id, serde_json::from_str(&payload)?);
        }
    }
    Ok(out)
}

fn writer_loop(mut conn: Connection, rx: mpsc::Receiver<Cmd>, prices: PriceTable) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Append(event, reply) => {
                let _ = reply.send(append_tx(&mut conn, &event, &prices));
            }
            Cmd::Continuation(session_id, json, reply) => {
                let result = conn
                    .execute(
                        "UPDATE sessions SET continuation = ?2 WHERE id = ?1",
                        params![session_id, json],
                    )
                    .map(|_| ())
                    .map_err(StoreError::from);
                let _ = reply.send(result);
            }
            Cmd::Recipe(session_id, agent, ts, json, reply) => {
                let result = wire_name(&agent)
                    .map_err(StoreError::from)
                    .and_then(|agent| {
                        conn.execute(
                            "INSERT INTO sessions (id, agent, state, created_at, updated_at, recipe)
                             VALUES (?1, ?2, 'running', ?3, ?3, ?4)
                             ON CONFLICT(id) DO UPDATE SET recipe = excluded.recipe",
                            params![session_id, agent, ts, json],
                        )
                        .map(|_| ())
                        .map_err(StoreError::from)
                    });
                let _ = reply.send(result);
            }
            Cmd::Team(id, ts, json, reply) => {
                let result = conn
                    .execute(
                        "INSERT INTO teams (id, data, updated_at) VALUES (?1, ?3, ?2)
                         ON CONFLICT(id) DO UPDATE SET data = excluded.data,
                                                       updated_at = excluded.updated_at",
                        params![id, ts, json],
                    )
                    .map(|_| ())
                    .map_err(StoreError::from);
                let _ = reply.send(result);
            }
            Cmd::Audit(entry, reply) => {
                let _ = reply.send(append_audit(&conn, &entry));
            }
            Cmd::Plan(plan, reply) => {
                let result = conn.transaction().map_err(StoreError::from).and_then(|tx| {
                    record_plan(&tx, &plan)?;
                    tx.commit().map_err(StoreError::from)
                });
                let _ = reply.send(result);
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
