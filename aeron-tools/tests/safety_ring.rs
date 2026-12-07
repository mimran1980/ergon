//! The message ring is bounded in bytes, not only in messages: a message may
//! be 2 MiB, and the tool must never run its host or pod out of memory.

mod common;

use std::sync::Arc;

use common::TestResult;
use ergo_aeron_tools::messages::Messages;
use ergo_aeron_tools::tap::{Batch, Captured};
use ergo_sbe_inspect::Catalogue;

fn batch(payloads: impl IntoIterator<Item = Vec<u8>>) -> Batch {
    Batch {
        messages: (0_i64..)
            .zip(payloads)
            .map(|(i, bytes)| Captured {
                position: i * 160,
                session_id: 7,
                stream_id: 1001,
                bytes,
            })
            .collect(),
        ..Batch::default()
    }
}

fn kept(m: &Messages) -> usize {
    m.ring
        .iter()
        .map(|d| d.bytes.capacity() + d.line.capacity())
        .sum()
}

#[test]
fn the_ring_is_bounded_in_bytes_and_keeps_the_newest() {
    let mut m = Messages::new(None);
    m.take(batch((0..100).map(|i| vec![i; 1 << 20])), 1);
    let most = ergo_aeron_tools::budget::LIST + ergo_aeron_tools::budget::MESSAGE;
    assert!(kept(&m) <= most, "{} bytes kept", kept(&m));
    assert_eq!(m.total, 100);
    assert_eq!(
        m.dropped + u64::try_from(m.ring.len()).unwrap_or(0),
        100,
        "what is not listed is counted"
    );
    assert_eq!(m.ring.back().map(|d| d.bytes[0]), Some(99));
    // A message as large as the whole ring is still listed, alone (the tap
    // reassembles none over `budget::MESSAGE`, but the ring does not rely on it).
    m.take(batch([vec![1; ergo_aeron_tools::budget::LIST]]), 2);
    assert_eq!(m.ring.len(), 1);
}

/// `messages --counts` lists nothing, so it holds nothing.
#[test]
fn a_tally_counts_and_keeps_no_ring() {
    let mut m = Messages::new(None);
    m.tally(batch((0..10).map(|_| vec![0; 100])));
    assert_eq!((m.total, m.ring.len()), (10, 0));
    assert_eq!(m.types().rows[0][1], "10");
}

#[test]
fn the_text_kept_for_a_large_message_is_bounded() -> TestResult {
    let car = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../sbe/tests/fixtures/schemas/car.xml"
    );
    let catalogue = Arc::new(Catalogue::builder().path(car)?.build()?);
    let mut m = Messages::new(Some(catalogue));
    m.take(batch([vec![b'a'; 4 << 20]]), 1);
    let line = m.ring.back().map_or(0, |d| d.line.capacity());
    assert!(line <= 70 << 10, "{line} bytes of text kept");
    Ok(())
}
