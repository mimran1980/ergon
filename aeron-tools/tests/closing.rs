//! A client that is detached while its reader is still connecting: the reader
//! makes no session after the stop, and the screen never waits for it.

#![cfg(feature = "archive")]

mod common;

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use common::TestResult;
use ergo_aeron_tools::archive::{ArchiveFeed, Control, Online, hold_readers_for};

fn ipc() -> Control {
    Control {
        channel: "aeron:ipc".into(),
        stream_id: 10,
        response: None,
    }
}

#[test]
fn a_connect_told_to_stop_makes_no_client() -> TestResult {
    // Set before the connect starts: it looks first, so no client is made on
    // the directory (which holds no driver to make one on).
    let stop = AtomicBool::new(true);
    let dir = std::env::temp_dir().join(format!("ergo-closing-{}", std::process::id()));
    let began = Instant::now();
    let why = Online::connect_until(&dir, &ipc(), Duration::from_secs(10), &stop)
        .err()
        .ok_or("connected")?
        .to_string();
    assert!(why.contains("closed before it connected"), "{why}");
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "{:?}",
        began.elapsed()
    );
    Ok(())
}

#[test]
fn closing_a_feed_does_not_wait_for_a_reader_that_is_slow_to_end() -> TestResult {
    let dir = std::env::temp_dir().join(format!("ergo-closing-feed-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    // The reader takes 600 ms to end, as one still connecting does.
    hold_readers_for(600);
    // A channel the reader refuses at once, so it makes no client and ends as
    // soon as it is told to, but for the held 600 ms.
    let refused = Control {
        channel: "refused".into(),
        ..ipc()
    };
    let feed = ArchiveFeed::start(&dir, Some(refused), None, Duration::from_millis(50));
    let began = Instant::now();
    let mut closing = feed.close();
    let took = began.elapsed();
    assert!(took < Duration::from_millis(300), "waited {took:?}");
    // Not gone yet: the front end keeps saying CLIENT until it is.
    assert!(!closing.done());
    let until = Instant::now() + Duration::from_secs(30);
    while !closing.done() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    hold_readers_for(0);
    assert!(closing.done(), "the reader never ended");
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}
