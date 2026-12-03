//! The attached reader against a real embedded C driver: what it reads, the
//! version guard (C7) and health (C1) on a live driver, and the slow-consumer
//! view (C3) on a back-pressured IPC stream.

mod common;

use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::{Fixture, now_ms};
use ergo_aeron_tools::{Built, Error, Verdict, judge, read, streams, version_guard};

/// On Linux a test driver's directory is in memory, as a real driver's is;
/// elsewhere it is under the test scratch.
#[test]
fn a_test_driver_lives_in_memory_on_linux() -> TestResult {
    let fx = Fixture::start("in-memory")?;
    let shm = std::path::Path::new("/dev/shm");
    if cfg!(target_os = "linux") && shm.is_dir() {
        assert!(fx.dir.starts_with(shm), "{}", fx.dir.display());
    } else {
        assert!(
            fx.dir.starts_with(env!("CARGO_TARGET_TMPDIR")),
            "{}",
            fx.dir.display()
        );
    }
    Ok(())
}

#[test]
fn a_live_driver_reads_whole_and_matches_the_linked_aeron() -> TestResult {
    let fx = Fixture::start("live")?;
    let s = read(&fx.dir, now_ms())?;
    assert_eq!(s.driver.pid, i64::from(std::process::id()));
    assert_eq!(s.driver.dir, fx.dir.display().to_string());
    // The driver stamps its heartbeat once per timer interval (1 s by
    // default), so only the liveness timeout bounds the age.
    let liveness_ms = s.driver.client_liveness_timeout_ns / 1_000_000;
    assert!(
        (0..liveness_ms).contains(&s.heartbeat_age_ms()),
        "{} of {liveness_ms}",
        s.heartbeat_age_ms()
    );
    assert!(s.driver.to_driver_buffer > 0 && s.driver.counter_values_buffer > 0);
    assert!(s.notes.is_empty(), "{:?}", s.notes);
    assert_eq!(
        version_guard(&s, Built::linked()),
        Vec::<String>::new(),
        "the CnC version, Aeron version and system counter count of the linked Aeron"
    );
    let ids: Vec<i32> = s
        .counters
        .iter()
        .filter(|c| c.type_id == 0)
        .map(|c| c.id)
        .collect();
    assert_eq!(ids, (0..46).collect::<Vec<_>>());
    // A second read after the first, so a counter that rises shows.
    std::thread::sleep(std::time::Duration::from_millis(100));
    let after = read(&fx.dir, now_ms())?;
    let h = judge(
        Some(&s),
        &after,
        None::<&std::collections::HashMap<i32, i64>>,
        Built::linked(),
    );
    assert_ne!(h.verdict, Verdict::Alarm, "{:?}", h.reasons);
    Ok(())
}

#[test]
fn a_stale_heartbeat_reads_as_driver_gone() -> TestResult {
    let fx = Fixture::start("stale")?;
    let s = fx.wait_for(|_| true)?;
    let later = read(
        &fx.dir,
        now_ms() + s.driver.client_liveness_timeout_ns / 1_000_000 + 1_000,
    )?;
    let h = judge(
        None,
        &later,
        None::<&std::collections::HashMap<i32, i64>>,
        Built::linked(),
    );
    assert_eq!(h.verdict, Verdict::Alarm);
    assert!(h.reasons[0].contains("driver gone"), "{:?}", h.reasons);
    Ok(())
}

#[test]
fn no_driver_is_a_typed_error_and_returns_at_once() -> TestResult {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-none");
    std::fs::create_dir_all(&dir)?;
    let started = Instant::now();
    let e = read(&dir, now_ms());
    assert!(matches!(e, Err(Error::Open { .. })), "{e:?}");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
    Ok(())
}

#[test]
fn c3_an_unpolled_subscriber_shows_as_the_one_holding_the_publisher() -> TestResult {
    let fx = Fixture::start("ipc")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    // The subscriber writes the channel without the publisher's parameter:
    // still one stream.
    let _sub = aeron.add_subscription(
        c"aeron:ipc",
        1001,
        rusteron_client::Handlers::NONE,
        rusteron_client::Handlers::NONE,
        Duration::from_secs(3),
    )?;
    let publication = aeron.add_publication(uri, 1001, Duration::from_secs(3))?;
    let msg = [7u8; 1000];
    let until = Instant::now() + Duration::from_secs(5);
    // Offer until back-pressured: the subscriber never polls.
    let mut refused = 0;
    while refused < 50 && Instant::now() < until {
        if publication.offer_raw(&msg, rusteron_client::Handlers::NONE) < 0 {
            refused += 1;
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    assert!(refused >= 50, "never back-pressured");
    let s = fx.wait_for(|s| {
        streams(s)
            .iter()
            .any(|st| st.stream_id == 1001 && st.headroom_pct.is_some_and(|h| h < 5.0))
    })?;
    let all = streams(&s);
    let st = all
        .iter()
        .find(|st| st.stream_id == 1001)
        .ok_or("no stream 1001")?;
    assert_eq!(st.channel, "aeron:ipc?term-length=65536");
    assert_eq!(st.subscribers.len(), 1);
    assert_eq!(st.slowest, Some(st.subscribers[0].registration_id));
    let publisher = st.publisher.ok_or("no publisher")?;
    let (pos, limit) = (
        publisher.position.ok_or("no position")?,
        publisher.limit.ok_or("no limit")?,
    );
    // The IPC window is half a term ahead of the slowest subscriber.
    assert_eq!(limit - st.subscribers[0].position, 32 * 1024);
    assert!(st.slowest_backlog >= Some(pos - st.subscribers[0].position - 1));
    assert!(st.sender.is_none() && st.receiver.is_none());
    Ok(())
}

/// A real driver's counter records carry the keys and ids the links need:
/// the driver's own counters have no owner, a client's stream counters are
/// owned by it, and its heartbeat counter names the same client.
#[test]
fn a_live_read_carries_keys_registration_ids_and_owners_for_the_links() -> TestResult {
    use ergo_aeron_tools::links::{Target, ids_of, related};
    let fx = Fixture::start("details")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = aeron.add_subscription(
        c"aeron:ipc",
        1001,
        rusteron_client::Handlers::NONE,
        rusteron_client::Handlers::NONE,
        Duration::from_secs(3),
    )?;
    let _publication = aeron.add_publication(c"aeron:ipc", 1001, Duration::from_secs(3))?;
    let s = fx.wait_for(|s| {
        s.counters.iter().any(|c| c.type_id == 12) && s.counters.iter().any(|c| c.type_id == 11)
    })?;
    assert_eq!(
        s.details.len(),
        s.counters.len(),
        "a record for every counter"
    );
    for c in s.counters.iter().filter(|c| c.type_id == 0) {
        assert_eq!(s.details[&c.id].owner_id, -1, "system counter {}", c.id);
    }
    let pub_pos = s
        .counters
        .iter()
        .find(|c| c.type_id == 12 && c.stream.as_ref().is_some_and(|k| k.stream_id == 1001))
        .ok_or("no pub-pos")?;
    let ids = ids_of(&s, pub_pos.id);
    let client = ids
        .owner_id
        .ok_or("the publication's counter has no owner")?;
    assert_eq!(ids.stream_id, Some(1001));
    assert_eq!(
        ids.registration_id,
        pub_pos.stream.as_ref().map(|k| k.registration_id)
    );
    let beat = s
        .counters
        .iter()
        .find(|c| c.type_id == 11 && ids_of(&s, c.id).client_id == Some(client))
        .ok_or("no heartbeat counter for the owning client")?;
    let links = related(&s, pub_pos.id);
    assert!(
        links
            .iter()
            .any(|l| l.label == "owner" && l.target == Some(Target::Counter(beat.id))),
        "{links:?}"
    );
    assert!(
        links
            .iter()
            .any(|l| l.label == "sibling" && l.text.contains("sub-pos")),
        "{links:?}"
    );
    Ok(())
}

#[test]
fn a_driver_error_reaches_the_error_tab() -> TestResult {
    let fx = Fixture::start("errors")?;
    let (_ctx, aeron) = fx.client()?;
    // The driver refuses an endpoint it cannot resolve and logs why.
    let refused = aeron.add_publication(
        c"aeron:udp?endpoint=no-such-host.invalid:40123",
        5,
        Duration::from_secs(3),
    );
    assert!(refused.is_err());
    let s = fx.wait_for(|s| !s.errors.is_empty())?;
    let e = &s.errors[0];
    assert!(
        e.count >= 1 && e.first_ms > 0 && e.last_ms >= e.first_ms,
        "{e:?}"
    );
    assert_ne!(e.message, "");
    Ok(())
}
