mod common;
use common::*;

#[test]
fn event_wire_format_is_stable() {
    let events: Vec<_> = all_kinds().into_iter().map(event).collect();
    insta::assert_json_snapshot!("agent_events", events);
}

#[test]
fn plan_snapshot_wire_format_is_stable() {
    insta::assert_json_snapshot!("plan_usage_snapshot", plan_snapshot());
}

#[test]
fn board_wire_format_is_stable() {
    use rook_protocol::{
        AgentKind, BoardDelta, BoardSnapshot, CardTokens, SessionCard, SessionState,
    };
    let mut root = SessionCard::new("s1", None, AgentKind::Claude, 1_795_824_000_000);
    root.state = SessionState::Running;
    root.task = Some("fix the build".into());
    root.cwd = "/work".into();
    root.model = Some("claude-sonnet-5-5".into());
    root.step = Some("Bash: cargo test".into());
    root.updated_at = 1_795_824_005_000;
    root.tokens = CardTokens {
        input: 1200,
        output: 300,
        cache_read: 5000,
        cache_write: 100,
        reasoning: 0,
    };
    root.cost_usd = 0.0125;
    root.pending_approvals = 1;
    root.rss_bytes = Some(52_428_800);
    root.cpu_pct = Some(3.5);
    root.isolated = Some(true);
    root.children = vec!["s1:t1".into()];
    let mut child = SessionCard::new(
        "s1:t1",
        Some("s1".into()),
        AgentKind::Claude,
        1_795_824_001_000,
    );
    child.root_id = "s1".into();
    child.state = SessionState::Done;
    child.cwd = "/work".into();
    child.last_error = Some("tool failed".into());
    insta::assert_json_snapshot!(
        "board_snapshot",
        BoardSnapshot {
            cards: vec![root, child],
            seq: 42
        }
    );
    insta::assert_json_snapshot!(
        "board_delta",
        BoardDelta {
            cards: vec![],
            removed: vec!["s0".into()]
        }
    );
}
