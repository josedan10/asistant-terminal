//! Usage rows, incremental rollups and cost estimation (R13).

mod common;

use rook_protocol::{AgentEvent, AgentKind, EventKind, UsageEvent, UsageSource};
use rookd::prices::{BUILTIN_VERSION, PriceTable};
use rookd::store::{SCHEMA_VERSION, Scope, Store};
use rusqlite::Connection;

const DAY_MS: u64 = 1_764_460_800_000; // 2025-11-30T00:00:00Z

fn usage(session: &str, ts: u64, model: &str, input: u64, output: u64) -> AgentEvent {
    AgentEvent {
        session_id: session.into(),
        parent_id: None,
        agent: AgentKind::Claude,
        ts,
        kind: EventKind::Usage(UsageEvent {
            model: Some(model.into()),
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: Some(10),
            cache_write_tokens: None,
            reasoning_tokens: Some(5),
            cost_usd: None,
            cost_source: None,
        }),
    }
}

fn with_cost(mut e: AgentEvent, cost: f64, source: Option<UsageSource>) -> AgentEvent {
    if let EventKind::Usage(u) = &mut e.kind {
        u.cost_usd = Some(cost);
        u.cost_source = source;
    }
    e
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[tokio::test]
async fn rollups_split_reported_estimated_and_unpriced_cost() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("rook.db")).unwrap();
    store.append(common::started("s1", DAY_MS)).await.unwrap(); // task "t"
    // Estimated from the price table: 1M input + 0.1M output on Opus 5.5 = $4 + $2 (+ cache read).
    store
        .append(usage(
            "s1",
            DAY_MS + 1,
            "claude-opus-5-5",
            1_000_000,
            100_000,
        ))
        .await
        .unwrap();
    // Reported by the agent.
    let reported = with_cost(
        usage("s1", DAY_MS + 2, "claude-opus-5-5", 10, 10),
        0.5,
        None,
    );
    store.append(reported).await.unwrap();
    // Unknown model: no cost at all.
    store
        .append(usage("s1", DAY_MS + 3, "mystery-1", 7, 3))
        .await
        .unwrap();
    // Another session on the next day, no task.
    store
        .append(usage("s2", DAY_MS + 86_400_000, "claude-opus-5-5", 1, 1))
        .await
        .unwrap();

    let s1 = store.rollups(Scope::Session, Some("s1"), 10).unwrap();
    assert_eq!(s1.len(), 2, "{s1:?}"); // one row per model
    let opus = s1.iter().find(|r| r.model == "claude-opus-5-5").unwrap();
    assert_eq!(
        (opus.turns, opus.input_tokens, opus.output_tokens),
        (2, 1_000_010, 100_010)
    );
    assert_eq!(
        (opus.cache_read, opus.reasoning, opus.unpriced_turns),
        (20, 10, 0)
    );
    assert!(close(opus.cost_usd, 0.5), "{opus:?}");
    assert!(
        close(opus.cost_estimated_usd, 6.0 + 10.0 * 0.20 / 1e6),
        "{opus:?}"
    );
    let mystery = s1.iter().find(|r| r.model == "mystery-1").unwrap();
    assert_eq!(
        (
            mystery.unpriced_turns,
            mystery.cost_usd,
            mystery.cost_estimated_usd
        ),
        (1, 0.0, 0.0)
    );

    let tasks = store.rollups(Scope::Task, None, 10).unwrap();
    assert!(
        tasks.iter().all(|r| r.key == "t"),
        "s2 has no task: {tasks:?}"
    );
    assert_eq!(tasks.iter().map(|r| r.turns).sum::<i64>(), 3);

    let days = store.rollups(Scope::Day, None, 10).unwrap();
    let keys: Vec<&str> = days.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(
        keys,
        vec!["2025-12-01", "2025-11-30", "2025-11-30"],
        "newest day first"
    );

    // The raw usage row records how each cost was produced.
    store.close().await;
    let conn = Connection::open(dir.path().join("rook.db")).unwrap();
    let rows: Vec<(Option<String>, Option<String>)> = conn
        .prepare("SELECT cost_source, price_version FROM usage WHERE session_id = 's1' ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        vec![
            (Some("estimated".into()), Some(BUILTIN_VERSION.into())),
            (Some("reported".into()), None),
            (None, None),
        ]
    );
}

#[tokio::test]
async fn an_agent_estimate_is_kept_as_an_estimate_and_custom_prices_apply() {
    let dir = tempfile::tempdir().unwrap();
    let prices: PriceTable = serde_json::from_str(
        r#"{"version":"custom-1","models":{"local-x":{"input":1,"output":1}}}"#,
    )
    .unwrap();
    let store = Store::open_with(dir.path().join("rook.db"), prices).unwrap();
    assert_eq!(store.price_version(), "custom-1");
    let agent_estimate = with_cost(
        usage("s", 1, "other", 1, 1),
        0.25,
        Some(UsageSource::Estimated),
    );
    store.append(agent_estimate).await.unwrap();
    store
        .append(usage("s", 2, "local-x", 1_000_000, 0))
        .await
        .unwrap();
    let rows = store.rollups(Scope::Session, Some("s"), 10).unwrap();
    let total_est: f64 = rows.iter().map(|r| r.cost_estimated_usd).sum();
    let total_reported: f64 = rows.iter().map(|r| r.cost_usd).sum();
    assert!(close(total_est, 0.25 + 1.0 + 10.0 / 1e6), "{rows:?}"); // + cache read at input rate
    assert!(close(total_reported, 0.0));
    store.close().await;
}

// S4.1 extended: a v1 database from Phase 1A upgrades in place and keeps its data.
#[tokio::test]
async fn a_v1_database_migrates_to_the_current_schema() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rook.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_id TEXT, agent TEXT NOT NULL,
               state TEXT NOT NULL, cwd TEXT NOT NULL DEFAULT '', model TEXT, task TEXT,
               created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE events (seq INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL,
               ts INTEGER NOT NULL, kind TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE INDEX events_session_seq ON events (session_id, seq);
             CREATE TABLE usage (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL,
               ts INTEGER NOT NULL, model TEXT, input_tokens INTEGER NOT NULL,
               output_tokens INTEGER NOT NULL, cache_read INTEGER, cache_write INTEGER,
               reasoning INTEGER, cost_usd REAL, cost_source TEXT);
             CREATE INDEX usage_session ON usage (session_id, ts);
             INSERT INTO usage (session_id, ts, input_tokens, output_tokens) VALUES ('old', 1, 2, 3);
             PRAGMA user_version = 1;",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    store
        .append(usage("new", 5, "claude-haiku-5-5", 1, 1))
        .await
        .unwrap();
    assert_eq!(
        store.rollups(Scope::Session, Some("new"), 1).unwrap().len(),
        1
    );
    store.close().await;
    let conn = Connection::open(&path).unwrap();
    let v: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);
    let old: i64 = conn
        .query_row(
            "SELECT count(*) FROM usage WHERE session_id = 'old'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old, 1, "existing rows are kept");
}
