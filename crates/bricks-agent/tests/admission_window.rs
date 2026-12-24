//! The activity slots of sub-agents, with short admission windows: a queued
//! child gets its slot when one is released in time, expires explicitly
//! when not, gives its place back when cancelled, and a child that waits for
//! its own children never keeps the slot it gave up.

use bricks_agent::agents::runtime::{AdmissionError, Limits, Scheduler};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn limits(max_concurrent: usize, max_queued: usize, window: Duration) -> Limits {
    Limits {
        max_concurrent,
        max_queued,
        admission_timeout: Some(window),
    }
}

#[tokio::test]
async fn a_queued_child_gets_the_slot_released_inside_its_window() {
    let s = Scheduler::new(limits(1, 4, Duration::from_millis(500)));
    let never = CancellationToken::new();
    let holder = s.acquire(&never, || {}).await.unwrap();
    let s2 = Arc::clone(&s);
    let waiter = tokio::spawn(async move {
        let mut queued = false;
        let p = s2
            .acquire(&CancellationToken::new(), || queued = true)
            .await;
        (p, queued)
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(s.stats().queued, 1, "one child waits for the slot");
    drop(holder);
    let (got, queued) = waiter.await.unwrap();
    assert!(queued && got.is_ok(), "{got:?}");
    assert_eq!(s.stats().queued, 0, "the place in the queue is given back");
    assert_eq!(s.stats().active, 1, "the waiter holds the slot it got");
    drop(got);
    assert_eq!(s.stats().active, 0);
}

#[tokio::test]
async fn an_expired_window_leaves_nothing_reserved() {
    let s = Scheduler::new(limits(1, 4, Duration::from_millis(60)));
    let never = CancellationToken::new();
    let holder = s.acquire(&never, || {}).await.unwrap();
    let started = std::time::Instant::now();
    let r = s.acquire(&never, || {}).await;
    assert_eq!(r.err(), Some(AdmissionError::Timeout { secs: 1 }));
    assert!(started.elapsed() >= Duration::from_millis(55));
    assert_eq!(s.stats().queued, 0);
    assert_eq!(s.stats().active, 1, "only the holder");
    drop(holder);
    assert_eq!(s.stats().active, 0);
    assert!(
        s.acquire(&never, || {}).await.is_ok(),
        "the slot is usable again"
    );
}

#[tokio::test]
async fn a_cancelled_queued_child_gives_its_place_back() {
    let s = Scheduler::new(limits(1, 4, Duration::from_secs(30)));
    let never = CancellationToken::new();
    let holder = s.acquire(&never, || {}).await.unwrap();
    let cancel = CancellationToken::new();
    let s2 = Arc::clone(&s);
    let c2 = cancel.clone();
    let waiter = tokio::spawn(async move { s2.acquire(&c2, || {}).await.err() });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(s.stats().queued, 1);
    cancel.cancel();
    assert_eq!(waiter.await.unwrap(), Some(AdmissionError::Cancelled));
    assert_eq!(s.stats().queued, 0);
    drop(holder);
    assert_eq!(
        s.stats().active,
        0,
        "nothing was taken for the cancelled child"
    );
}

/// The defaults as configured: 3600 s admission (1h loop-guard),
/// 16 slots, 64 queued, 30 000 summary chars. Removed settings are rejected
/// and reported as unknown keys.
#[test]
fn the_defaults_are_16_slots_and_3600_seconds_of_admission() {
    let d = bricks_agent::BricksConfig::from_texts(None, &[]);
    assert_eq!(d.agents.admission_timeout_secs, 3600);
    assert_eq!(d.agents.max_concurrent, 16);
    assert_eq!(d.agents.max_queued, 64);
    assert_eq!(d.agents.summary_chars, 30_000);
    let explicit = bricks_agent::BricksConfig::from_texts(
        Some(r#"{"agents":{"admission_timeout_secs":15}}"#),
        &[],
    );
    assert!(
        explicit.diagnostics.is_empty(),
        "{:?}",
        explicit.diagnostics
    );
    assert_eq!(explicit.agents.admission_timeout_secs, 15);
    let removed = bricks_agent::BricksConfig::from_texts(
        Some(
            r#"{"agents":{"admission_timeout_ms":1500,"background_drain_ms":600000,"max_depth":2}}"#,
        ),
        &[],
    );
    for key in [
        "agents.admission_timeout_ms",
        "agents.background_drain_ms",
        "agents.max_depth",
    ] {
        assert!(
            removed.diagnostics.iter().any(|d| d.contains(key)),
            "expected diagnostic for {key}: {:?}",
            removed.diagnostics
        );
    }
}
