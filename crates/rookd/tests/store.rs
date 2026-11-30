mod common;

use common::{message, started, state};
use rook_protocol::SessionState;
use rookd::store::{SCHEMA_VERSION, Store, StoreError, migrate};
use rusqlite::Connection;

fn db() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rook.db");
    (dir, path)
}

// S4.1
#[tokio::test]
async fn fresh_db_migrates_to_latest_in_wal_mode_and_reopen_is_a_noop() {
    let (_d, path) = db();
    let store = Store::open(&path).unwrap();
    store.close().await;

    let mut conn = Connection::open(&path).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
    assert_eq!(migrate(&mut conn).unwrap(), SCHEMA_VERSION); // idempotent
    drop(conn);

    let again = Store::open(&path).unwrap();
    assert!(again.tail(None, 10).unwrap().is_empty());
    again.close().await;
}

// S4.3
#[tokio::test]
async fn refuses_a_database_from_a_newer_schema() {
    let (_d, path) = db();
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    drop(conn);
    match Store::open(&path) {
        Err(StoreError::NewerSchema { found, supported }) => {
            assert_eq!(found, SCHEMA_VERSION + 1);
            assert_eq!(supported, SCHEMA_VERSION);
        }
        other => panic!("expected NewerSchema, got {:?}", other.err()),
    }
}

// S4.2
#[tokio::test]
async fn appends_in_order_and_tails_the_last_n_oldest_first() {
    let (_d, path) = db();
    let store = Store::open(&path).unwrap();
    let mut seqs = Vec::new();
    for i in 0..5 {
        seqs.push(
            store
                .append(message("s1", i, &format!("m{i}")))
                .await
                .unwrap(),
        );
    }
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "seq must increase: {seqs:?}"
    );

    let tail = store.tail(None, 3).unwrap();
    let ts: Vec<u64> = tail.iter().map(|e| e.event.ts).collect();
    assert_eq!(ts, vec![2, 3, 4]);
    assert_eq!(tail[0].seq, seqs[2]);
    assert_eq!(tail[2].event, message("s1", 4, "m4"));
    store.close().await;
}

// S4.2
#[tokio::test]
async fn tail_filters_by_session() {
    let (_d, path) = db();
    let store = Store::open(&path).unwrap();
    store.append(message("a", 1, "a1")).await.unwrap();
    store.append(message("b", 2, "b1")).await.unwrap();
    store.append(message("a", 3, "a2")).await.unwrap();
    let a = store.tail(Some("a"), 10).unwrap();
    assert_eq!(a.iter().map(|e| e.event.ts).collect::<Vec<_>>(), vec![1, 3]);
    assert!(store.tail(Some("zzz"), 10).unwrap().is_empty());
    store.close().await;
}

#[tokio::test]
async fn started_and_state_events_maintain_the_session_row() {
    let (_d, path) = db();
    let store = Store::open(&path).unwrap();
    store.append(started("s1", 10)).await.unwrap();
    store
        .append(state("s1", 20, SessionState::NeedsApproval))
        .await
        .unwrap();
    store.append(message("s2", 30, "orphan")).await.unwrap();

    let rows = store.sessions().unwrap();
    assert_eq!(rows.len(), 2);
    let s1 = &rows[0];
    assert_eq!(
        (s1.id.as_str(), s1.agent.as_str(), s1.state.as_str()),
        ("s1", "codex", "needs_approval")
    );
    assert_eq!(
        (s1.cwd.as_str(), s1.model.as_deref(), s1.task.as_deref()),
        ("/work", Some("m1"), Some("t"))
    );
    assert_eq!((s1.created_at, s1.updated_at), (10, 20));
    assert_eq!(
        (rows[1].id.as_str(), rows[1].agent.as_str()),
        ("s2", "claude")
    );
    store.close().await;
}

#[tokio::test]
async fn append_after_close_fails_cleanly() {
    let (_d, path) = db();
    let store = Store::open(&path).unwrap();
    store.close().await;
    store.close().await; // idempotent
    assert!(matches!(
        store.append(message("s", 1, "x")).await,
        Err(StoreError::Closed)
    ));
}
