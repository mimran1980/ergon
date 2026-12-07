//! `messages --counts` and the messages a list has no room for are named from
//! the start of the message only, as a row is, so the 64 MiB budget holds on
//! those paths too. The peak is measured with a counting allocator, so this
//! file holds this one test.

// A counting allocator is the only way to see a peak; the crate denies `unsafe`
// everywhere else.
#![allow(unsafe_code)]

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::TestResult;
use ergo_aeron_tools::budget;
use ergo_aeron_tools::messages::Messages;
use ergo_aeron_tools::tap::{Batch, Captured};
use ergo_sbe_inspect::Catalogue;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Peak;

// SAFETY: every call is passed to `System` unchanged; only counters are added.
unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract is `System`'s.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` came from `alloc` with this `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        // SAFETY: the caller's contract is `System`'s.
        let p = unsafe { System.realloc(ptr, layout, new) };
        if !p.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            let live = LIVE.fetch_add(new, Ordering::Relaxed) + new;
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        p
    }
}

#[global_allocator]
static GLOBAL: Peak = Peak;

fn batch(bytes: Vec<u8>) -> Batch {
    Batch {
        messages: vec![Captured {
            position: 0,
            session_id: 7,
            stream_id: 1001,
            bytes,
        }],
        ..Batch::default()
    }
}

/// A 2 MiB message that is car after car (a message with a great deal to
/// say), counted by `tally` and as one of the oldest messages of a batch that
/// overflows the list: reading it must not make more than a row's share.
#[test]
fn counting_a_large_message_reads_its_start_only() -> TestResult {
    let root = env!("CARGO_MANIFEST_DIR");
    let schemas = Arc::new(
        Catalogue::builder()
            .path(format!("{root}/../sbe/tests/fixtures/schemas/car.xml"))?
            .build()?,
    );
    let car = std::fs::read(format!("{root}/../sbe/inspect/tests/book/car.bin"))?;
    let many: Vec<u8> = car.iter().copied().cycle().take(budget::MESSAGE).collect();
    let mut m = Messages::new(Some(schemas));
    // Warm up what is made once.
    m.tally(batch(car));

    let big = batch(many);
    let held = LIVE.load(Ordering::Relaxed);
    PEAK.store(held, Ordering::Relaxed);
    m.tally(big);
    let used = PEAK.load(Ordering::Relaxed).saturating_sub(held);
    assert!(
        used <= budget::DECODE,
        "{used} bytes made while counting one message of {}, over {}",
        budget::MESSAGE,
        budget::DECODE
    );
    Ok(())
}
