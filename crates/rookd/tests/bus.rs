mod common;

use common::message;
use rookd::bus::{Bus, BusError, BusItem};
use rookd::store::Store;

fn bus(capacity: usize) -> (tempfile::TempDir, Bus) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("rook.db")).unwrap();
    (dir, Bus::new(store, capacity))
}

fn ts(item: Option<BusItem>) -> u64 {
    match item {
        Some(BusItem::Event(e)) => e.event.ts,
        other => panic!("expected an event, got {other:?}"),
    }
}

// S5.1
#[tokio::test]
async fn subscribe_gets_snapshot_then_live_without_gap_or_duplicate() {
    let (_d, bus) = bus(64);
    for i in 1..=3 {
        bus.publish(message("s", i, "old")).await.unwrap();
    }
    let mut sub = bus.subscribe(2).await.unwrap();
    assert_eq!(
        sub.snapshot.iter().map(|e| e.event.ts).collect::<Vec<_>>(),
        vec![2, 3]
    );

    bus.publish(message("s", 4, "live")).await.unwrap();
    bus.publish(message("s", 5, "live")).await.unwrap();
    assert_eq!(ts(sub.next().await), 4);
    assert_eq!(ts(sub.next().await), 5);
    bus.store().close().await;
}

// S5.1: an event committed between subscribe and snapshot shows up once, not twice.
#[tokio::test]
async fn events_already_in_the_snapshot_are_not_repeated_live() {
    let (_d, bus) = bus(64);
    let mut sub = bus.subscribe(10).await.unwrap();
    let first = bus.publish(message("s", 1, "x")).await.unwrap();
    // Simulate the race: the live copy of `first` arrives, but the snapshot already covered it.
    let mut late = bus.subscribe(10).await.unwrap();
    assert_eq!(late.snapshot.last().map(|e| e.seq), Some(first.seq));
    bus.publish(message("s", 2, "y")).await.unwrap();
    assert_eq!(ts(late.next().await), 2);
    assert_eq!(ts(sub.next().await), 1);
    assert_eq!(ts(sub.next().await), 2);
    bus.store().close().await;
}

// S5.2
#[tokio::test]
async fn a_lagging_subscriber_is_told_to_resync_and_never_blocks_the_publisher() {
    let (_d, bus) = bus(2);
    let mut sub = bus.subscribe(0).await.unwrap();
    for i in 1..=10 {
        bus.publish(message("s", i, "flood")).await.unwrap(); // must not block
    }
    assert_eq!(sub.next().await, Some(BusItem::Resync));
    bus.store().close().await;
}

// S5.3
#[tokio::test]
async fn invalid_events_are_rejected_and_not_stored() {
    let (_d, bus) = bus(8);
    let err = bus
        .publish(message("", 1, "no session id"))
        .await
        .unwrap_err();
    assert!(matches!(err, BusError::Invalid(_)), "{err:?}");
    assert!(bus.store().tail(None, 10).unwrap().is_empty());
    bus.store().close().await;
}
