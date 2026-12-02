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

fn ev(
    session: &str,
    parent: Option<&str>,
    ts: u64,
    kind: rook_protocol::EventKind,
) -> rook_protocol::AgentEvent {
    rook_protocol::AgentEvent {
        session_id: session.into(),
        parent_id: parent.map(String::from),
        agent: rook_protocol::AgentKind::Claude,
        ts,
        kind,
    }
}

// 3A S2.1: the board is built from stored sessions, their subagents, usage, steps and errors.
#[tokio::test]
async fn board_has_the_newest_roots_with_subagents_usage_steps_and_errors() {
    use rook_protocol::{EventKind, UsageEvent, UsageSource};
    let (_d, path) = db();
    let store = Store::open(&path).unwrap();
    store.append(started("old", 1)).await.unwrap();
    store
        .append(state("old", 2, SessionState::Done))
        .await
        .unwrap();
    store.append(started("s1", 10)).await.unwrap();
    store
        .append(state("s1", 11, SessionState::Running))
        .await
        .unwrap();
    store
        .append(ev(
            "s1:a",
            Some("s1"),
            12,
            EventKind::State {
                state: SessionState::Running,
            },
        ))
        .await
        .unwrap();
    store
        .append(ev(
            "s1",
            None,
            13,
            EventKind::ToolCall {
                id: "c1".into(),
                name: "Bash".into(),
                summary: "ls".into(),
            },
        ))
        .await
        .unwrap();
    store
        .append(ev(
            "s1:a",
            Some("s1"),
            14,
            EventKind::Error {
                message: "boom".into(),
            },
        ))
        .await
        .unwrap();
    let usage = |input, cost| {
        EventKind::Usage(UsageEvent {
            model: Some("claude-sonnet-5-5".into()),
            input_tokens: input,
            output_tokens: 10,
            cache_read_tokens: Some(5),
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_usd: cost,
            cost_source: cost.map(|_| UsageSource::Reported),
        })
    };
    store
        .append(ev("s1", None, 15, usage(100, Some(0.5))))
        .await
        .unwrap();
    store
        .append(ev("s1", None, 16, usage(50, None)))
        .await
        .unwrap();
    let last = store.append(message("s1", 17, "hi")).await.unwrap();

    let (cards, seq) = store.board(1).unwrap();
    assert_eq!(seq, last);
    let ids: Vec<_> = cards.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["s1", "s1:a"], "only the newest root and its subagent");
    let root = &cards[0];
    assert_eq!(root.children, ["s1:a"]);
    assert_eq!(root.state, SessionState::Running);
    assert_eq!(root.cwd, "/work");
    assert_eq!(root.step.as_deref(), Some("Bash: ls"));
    assert_eq!(root.tokens.input, 150);
    assert_eq!(root.tokens.output, 20);
    assert_eq!(root.tokens.cache_read, 10);
    assert_eq!(root.cost_usd, 0.5);
    assert!(
        root.cost_estimated_usd > 0.0,
        "the unreported turn is estimated"
    );
    assert_eq!(cards[1].root_id, "s1");
    assert_eq!(cards[1].last_error.as_deref(), Some("boom"));

    let (all, _) = store.board(10).unwrap();
    let old = all.iter().find(|c| c.id == "old").unwrap();
    assert_eq!(old.state, SessionState::Done);
    assert_eq!(old.step, None);
    store.close().await;
}

// 3A R3: events.page pages backwards from the newest event.
#[tokio::test]
async fn event_pages_go_backwards_oldest_first() {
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
        store.append(message("s2", i, "other")).await.unwrap();
    }
    let p1 = store.events_page("s1", None, 2).unwrap();
    assert_eq!(
        p1.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        seqs[3..]
    );
    assert_eq!(p1.next_before, Some(seqs[3]));
    let p2 = store.events_page("s1", p1.next_before, 2).unwrap();
    assert_eq!(
        p2.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        seqs[1..3]
    );
    let p3 = store.events_page("s1", p2.next_before, 2).unwrap();
    assert_eq!(
        p3.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        seqs[..1]
    );
    assert_eq!(p3.next_before, None);
    let exact = store.events_page("s1", None, 5).unwrap();
    assert_eq!((exact.events.len(), exact.next_before), (5, None));
    assert!(
        store
            .events_page("nope", None, 5)
            .unwrap()
            .events
            .is_empty()
    );
    store.close().await;
}

fn audit(n: u64, kind: &str, ok: bool) -> rookd::store::AuditEntry {
    rookd::store::AuditEntry {
        id: 0,
        ts: 1000 + n,
        user_id: "user-a".into(),
        command_id: format!("c{n}"),
        kind: kind.into(),
        target: Some(format!("s{n}")),
        ok,
        reason: (!ok).then(|| "refused".to_string()),
    }
}

// 5C R10: the audit log keeps every remote command, newest first, and pages backwards.
#[tokio::test]
async fn the_audit_log_is_newest_first_pages_and_survives_a_reopen() {
    let (_d, path) = db();
    let store = Store::open(&path).unwrap();
    for n in 1..=5 {
        store
            .append_audit(audit(
                n,
                if n % 2 == 0 { "stop" } else { "approve" },
                n != 3,
            ))
            .await
            .unwrap();
    }
    let page = store.audit_async(None, 2).await.unwrap();
    assert_eq!(
        page.iter()
            .map(|e| e.command_id.as_str())
            .collect::<Vec<_>>(),
        ["c5", "c4"]
    );
    let older = store.audit_async(Some(page[1].id), 10).await.unwrap();
    assert_eq!(
        older
            .iter()
            .map(|e| e.command_id.as_str())
            .collect::<Vec<_>>(),
        ["c3", "c2", "c1"]
    );
    let refused = &older[0];
    assert!(!refused.ok);
    assert_eq!(refused.reason.as_deref(), Some("refused"));
    assert_eq!(refused.user_id, "user-a");
    store.close().await;
    let again = Store::open(&path).unwrap();
    assert_eq!(again.audit(None, 100).unwrap().len(), 5);
    again.close().await;
}

// The log is bounded: old rows are dropped as new ones arrive.
#[tokio::test]
async fn the_audit_log_keeps_only_the_newest_rows() {
    let (_d, path) = db();
    let store = Store::open(&path).unwrap();
    let keep = rookd::store::AUDIT_KEEP as u64;
    // Fill past the limit with a direct connection (fast), then add one through the store.
    {
        let conn = Connection::open(&path).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for n in 0..keep + 20 {
            tx.execute(
                "INSERT INTO remote_audit (ts, user_id, command_id, kind, ok) VALUES (?1, 'u', ?2, 'stop', 1)",
                rusqlite::params![n as i64, format!("c{n}")],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    store.append_audit(audit(1, "kill", true)).await.unwrap();
    let all = store.audit(None, u32::MAX).unwrap();
    assert_eq!(all.len() as u64, keep);
    assert_eq!(all[0].kind, "kill", "the newest is kept");
    assert!(
        all.iter().all(|e| e.command_id != "c0"),
        "the oldest are gone"
    );
    store.close().await;
}
