//! `board.subscribe` end to end through the RPC layer (3A, R2): snapshot, coalesced deltas,
//! usage and resources on the cards, one feed per connection, and reset after a lag.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{started, state};
use rook_protocol::{AgentEvent, AgentKind, EventKind, SessionState, UsageEvent, UsageSource};
use rookd::rpc::{ConnState, Ctx, INVALID_PARAMS, dispatch};
use rookd::sessions::{Manager, StartRequest};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

struct Harness {
    _dir: tempfile::TempDir,
    ctx: Ctx,
    conn: ConnState,
    rx: mpsc::Receiver<String>,
}

fn harness(bus_capacity: usize, outbox: usize) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let store = rookd::store::Store::open(dir.path().join("board.db")).unwrap();
    let bus = rookd::bus::Bus::new(store, bus_capacity);
    let parent = vec![
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("HOME".to_string(), dir.path().display().to_string()),
    ];
    let sessions = Manager::new(
        bus.clone(),
        common::mgr::policy(),
        common::mgr::noop_awake(),
        common::mgr::grace(),
        rookd::profiles::Profiles::default(),
    )
    .with_parent_env(parent);
    let (tx, rx) = mpsc::channel(outbox);
    let (shutdown, _) = watch::channel(false);
    Harness {
        _dir: dir,
        ctx: {
            let sessions = Arc::new(sessions);
            Ctx {
                teams: Arc::new(rookd::teams::Teams::new(
                    sessions.clone(),
                    bus.clone(),
                    rookd::teams::RolesSource::File(None),
                )),
                bus,
                started: Instant::now(),
                shutdown,
                sessions,
                sync: None,
            }
        },
        conn: ConnState::with_outbox(tx),
        rx,
    }
}

impl Harness {
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let reply = dispatch(&self.ctx, &mut self.conn, req.to_string().as_bytes())
            .await
            .expect("a reply");
        self.conn.reply_sent();
        serde_json::from_str(&reply).unwrap()
    }

    async fn subscribe(&mut self) -> Value {
        let hello = self
            .call("rook.hello", json!({ "protocolVersion": 1 }))
            .await;
        assert!(hello["result"].is_object(), "{hello}");
        let r = self.call("board.subscribe", json!({})).await;
        assert!(r["result"].is_object(), "{r}");
        r["result"].clone()
    }

    /// The next notification named `method` within `secs`, skipping others.
    async fn next(&mut self, method: &str, secs: u64) -> Option<Value> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            let line = tokio::time::timeout(left, self.rx.recv()).await.ok()??;
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["method"] == method {
                return Some(v["params"].clone());
            }
        }
    }

    async fn publish(&self, e: AgentEvent) {
        self.ctx.bus.publish(e).await.unwrap();
    }
}

fn ev(session: &str, parent: Option<&str>, ts: u64, kind: EventKind) -> AgentEvent {
    AgentEvent {
        session_id: session.into(),
        parent_id: parent.map(String::from),
        agent: AgentKind::Claude,
        ts,
        kind,
    }
}

fn card<'a>(cards: &'a Value, id: &str) -> &'a Value {
    cards
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no card {id} in {cards}"))
}

// S2.1
#[tokio::test(flavor = "multi_thread")]
async fn the_snapshot_reflects_stored_sessions_with_subagents_and_usage() {
    let mut h = harness(64, 64);
    h.publish(started("s1", 1)).await;
    h.publish(state("s1", 2, SessionState::Running)).await;
    h.publish(ev(
        "s1",
        None,
        3,
        EventKind::SubagentSpawned {
            child_id: "s1:a".into(),
            task: "explore".into(),
        },
    ))
    .await;
    h.publish(ev(
        "s1:a",
        Some("s1"),
        4,
        EventKind::State {
            state: SessionState::Running,
        },
    ))
    .await;
    let snap = h.subscribe().await;
    assert!(snap["seq"].as_i64().unwrap() > 0);
    let root = card(&snap["cards"], "s1");
    assert_eq!(root["state"], "running");
    assert_eq!(root["children"], json!(["s1:a"]));
    assert_eq!(card(&snap["cards"], "s1:a")["rootId"], "s1");
    h.ctx.bus.store().close().await;
}

// S2.2 + S2.3
#[tokio::test(flavor = "multi_thread")]
async fn events_arrive_as_coalesced_deltas_and_usage_updates_cost() {
    let mut h = harness(256, 64);
    h.subscribe().await;
    h.publish(started("s2", 10)).await;
    for i in 0..20 {
        h.publish(ev(
            "s2",
            None,
            11 + i,
            EventKind::ToolCall {
                id: format!("c{i}"),
                name: "Bash".into(),
                summary: format!("step {i}"),
            },
        ))
        .await;
    }
    let mut deltas = Vec::new();
    while let Some(d) = h.next("board.delta", 1).await {
        deltas.push(d);
    }
    assert!(
        (1..=4).contains(&deltas.len()),
        "20 quick events coalesce: got {} deltas",
        deltas.len()
    );
    let last = deltas.last().unwrap();
    assert_eq!(card(&last["cards"], "s2")["step"], "Bash: step 19");

    h.publish(ev(
        "s2",
        None,
        40,
        EventKind::Usage(UsageEvent {
            model: Some("claude-sonnet-5-5".into()),
            input_tokens: 1000,
            output_tokens: 100,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_usd: Some(0.25),
            cost_source: Some(UsageSource::Reported),
        }),
    ))
    .await;
    let d = h.next("board.delta", 3).await.expect("a usage delta");
    let c = card(&d["cards"], "s2");
    assert_eq!(c["tokens"]["input"], 1000);
    assert_eq!(c["costUsd"], 0.25);
    h.ctx.bus.store().close().await;
}

// S2.4
#[tokio::test(flavor = "multi_thread")]
async fn one_feed_per_connection_and_unsubscribe_stops_it() {
    let mut h = harness(64, 64);
    h.subscribe().await;
    let again = h.call("board.subscribe", json!({})).await;
    assert_eq!(again["error"]["code"], INVALID_PARAMS);
    for bad in [
        json!({ "limit": 0 }),
        json!({ "limit": 1001 }),
        json!({ "x": 1 }),
    ] {
        let r = h.call("board.subscribe", bad).await;
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
    }
    let ok = h.call("board.unsubscribe", json!({})).await;
    assert_eq!(ok["result"]["ok"], true);
    let none = h.call("board.unsubscribe", json!({})).await;
    assert_eq!(none["error"]["code"], INVALID_PARAMS);
    h.publish(started("s3", 1)).await;
    assert!(
        h.next("board.delta", 1).await.is_none(),
        "no deltas after unsubscribe"
    );
    h.ctx.bus.store().close().await;
}

// S2.5
#[tokio::test(flavor = "multi_thread")]
async fn running_sessions_get_resource_samples() {
    let mut h = harness(64, 64);
    let cwd = h._dir.path().to_path_buf();
    let live = h
        .ctx
        .sessions
        .start(StartRequest {
            agent: AgentKind::Generic,
            argv: vec!["sh".into(), "-c".into(), "sleep 10".into()],
            cwd,
            worktree: None,
            env: BTreeMap::new(),
            task: Some("sleep".into()),
            rows: 24,
            cols: 80,
            isolate: false,
            adapter: None,
            prompt: None,
            assisted: false,
        })
        .await
        .unwrap();
    // Not sampled yet: the card is there, with no memory figure.
    let snap = h.subscribe().await;
    let first = card(&snap["cards"], &live.id);
    assert_eq!(first["isolated"], false);
    assert!(first.get("rssBytes").is_none(), "{first}");
    let deadline = Instant::now() + Duration::from_secs(8);
    // A process caught right after it spawned can sample at 0 bytes: keep sampling until the
    // card shows real memory (each change is a new delta).
    let mut rss = None;
    while !rss.is_some_and(|r: u64| r > 0) && Instant::now() < deadline {
        h.ctx.sessions.sample();
        if let Some(d) = h.next("board.delta", 3).await
            && let Some(c) = d["cards"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == live.id.as_str())
        {
            rss = c["rssBytes"].as_u64();
        }
    }
    assert!(
        rss.is_some_and(|r| r > 0),
        "the card shows the tree's memory"
    );
    h.ctx.sessions.stop(&live.id).await.unwrap();
    h.ctx.bus.store().close().await;
}

// A viewer that falls behind the bus gets a full reset instead of a gap.
#[tokio::test(flavor = "multi_thread")]
async fn a_lagging_viewer_gets_a_reset() {
    let mut h = harness(4, 1);
    h.subscribe().await;
    h.publish(started("s4", 1)).await;
    tokio::time::sleep(Duration::from_millis(300)).await; // delta 1 fills the outbox
    h.publish(state("s4", 2, SessionState::Running)).await;
    tokio::time::sleep(Duration::from_millis(300)).await; // the feed now waits on the outbox
    for i in 0..40 {
        h.publish(state("s4", 3 + i, SessionState::Running)).await;
    }
    let reset = h
        .next("board.reset", 5)
        .await
        .expect("a reset after the lag");
    assert_eq!(card(&reset["cards"], "s4")["state"], "running");
    h.ctx.bus.store().close().await;
}
