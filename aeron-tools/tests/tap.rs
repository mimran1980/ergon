//! The passive tap against a real embedded C driver: the log layout, reading
//! retained and live messages, reassembly, skipping what the driver has
//! cleaned, and T14 (the tap never holds a publisher).

mod common;

use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::{Fixture, now_ms};
use ergo_aeron::{AeronOfferError, AeronPublication, AeronSubscription};
use ergo_aeron_tools::read;
use ergo_aeron_tools::tap::{Batch, Kind, Start, Tap, TapError};

const IPC: &std::ffi::CStr = c"aeron:ipc?term-length=65536";
const TERM: i64 = 64 * 1024;

/// A message whose bytes say which one it is: `seq` then `seq` as bytes.
fn message(seq: u64, len: usize) -> Vec<u8> {
    let mut m = seq.to_le_bytes().to_vec();
    #[allow(clippy::cast_possible_truncation)]
    m.extend((8..len).map(|i| (seq as u8).wrapping_add(i as u8)));
    m
}

/// The sequence number of an intact [`message`], or `None` if any byte is wrong.
fn intact(bytes: &[u8]) -> Option<u64> {
    let seq = u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
    (message(seq, bytes.len()) == bytes).then_some(seq)
}

fn subscribe(
    aeron: &ergo_aeron::Aeron,
    uri: &std::ffi::CStr,
    stream: i32,
) -> Result<AeronSubscription, Box<dyn std::error::Error>> {
    Ok(aeron.add_subscription(uri, stream, Duration::from_secs(5))?)
}

/// Offer until accepted or `within` passes; polls `consumer` between tries.
fn offer(
    p: &AeronPublication,
    bytes: &[u8],
    consumer: Option<&AeronSubscription>,
    within: Duration,
) -> Result<bool, Box<dyn std::error::Error>> {
    let until = Instant::now() + within;
    loop {
        match p.offer(bytes) {
            Ok(_) => return Ok(true),
            Err(e) if Instant::now() < until && e.is_retryable() => {
                if let Some(c) = consumer {
                    c.poll_fragments(|_, _| {}, 100)?;
                }
            }
            Err(AeronOfferError::BackPressured) => return Ok(false),
            Err(e) => return Err(format!("offer: {e:?}").into()),
        }
    }
}

/// Poll the tap until `n` messages arrived or two seconds pass.
fn collect(tap: &mut Tap, n: usize) -> Result<Batch, Box<dyn std::error::Error>> {
    let mut all = Batch::default();
    let until = Instant::now() + Duration::from_secs(2);
    while all.messages.len() < n && Instant::now() < until {
        let b = tap.poll(1 << 20)?;
        all.messages.extend(b.messages);
        all.skipped += b.skipped;
        all.broken += b.broken;
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(all)
}

#[test]
fn the_log_metadata_names_the_file_and_the_term() -> TestResult {
    let fx = Fixture::start("tap-layout")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = subscribe(&aeron, IPC, 2001)?;
    let p = aeron.add_publication(IPC, 2001, Duration::from_secs(5))?;
    let s = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let tap = Tap::open(&fx.dir, &s, 2001, None, Start::Retained)?;
    let layout = tap.layout();
    assert_eq!(tap.kind(), Kind::Ipc);
    assert_eq!(layout.term_length, TERM, "the URI's term length");
    assert_eq!(layout.correlation_id, p.registration_id()?);
    assert_eq!(
        tap.log_path(),
        fx.dir
            .join("publications")
            .join(format!("{}.logbuffer", p.registration_id()?))
    );
    assert!(layout.window > 0 && layout.window <= TERM, "{layout:?}");
    assert!(tap.label().contains("stream 2001"), "{}", tap.label());
    Ok(())
}

#[test]
fn retained_then_live_messages_are_read_whole_and_in_order() -> TestResult {
    let fx = Fixture::start("tap-retained")?;
    let (_ctx, aeron) = fx.client()?;
    // A subscriber that never polls keeps everything published retained.
    let _sub = subscribe(&aeron, IPC, 2002)?;
    let p = aeron.add_publication(IPC, 2002, Duration::from_secs(5))?;
    for seq in 0..10 {
        assert!(offer(&p, &message(seq, 100), None, Duration::from_secs(2))?);
    }
    let s = fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= 10 * 160)
    })?;
    let mut tap = Tap::open(&fx.dir, &s, 2002, None, Start::Retained)?;
    let got = collect(&mut tap, 10)?;
    let seqs: Vec<_> = got
        .messages
        .iter()
        .filter_map(|m| intact(&m.bytes))
        .collect();
    assert_eq!(seqs, (0..10).collect::<Vec<_>>());
    assert!(
        got.messages
            .windows(2)
            .all(|w| w[0].position < w[1].position)
    );
    assert_eq!((got.skipped, got.broken), (0, 0));

    let mut live = Tap::open(&fx.dir, &s, 2002, None, Start::Live)?;
    for seq in 10..15 {
        assert!(offer(&p, &message(seq, 100), None, Duration::from_secs(2))?);
    }
    let got = collect(&mut live, 5)?;
    let seqs: Vec<_> = got
        .messages
        .iter()
        .filter_map(|m| intact(&m.bytes))
        .collect();
    assert_eq!(
        seqs,
        (10..15).collect::<Vec<_>>(),
        "live starts at the head"
    );
    Ok(())
}

/// Row 8 of the safety spec: the tap reads a log in chunks, not three reads
/// (six system calls, before) for every frame.
#[test]
fn a_poll_reads_the_log_in_chunks_not_per_frame() -> TestResult {
    let fx = Fixture::start("tap-chunks")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = subscribe(&aeron, IPC, 2010)?;
    let p = aeron.add_publication(IPC, 2010, Duration::from_secs(5))?;
    // 400 messages of 32 bytes: 64-byte frames, 25.6 KB.
    for seq in 0..400 {
        assert!(offer(&p, &message(seq, 32), None, Duration::from_secs(2))?);
    }
    let s = fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= 400 * 64)
    })?;
    let mut tap = Tap::open(&fx.dir, &s, 2010, None, Start::Retained)?;
    let before = tap.file_reads();
    let batch = tap.poll(1 << 20)?;
    let used = tap.file_reads() - before;
    let seqs: Vec<_> = batch
        .messages
        .iter()
        .filter_map(|m| intact(&m.bytes))
        .collect();
    assert_eq!(seqs, (0..400).collect::<Vec<_>>());
    assert_eq!((batch.skipped, batch.broken), (0, 0));
    assert!(used <= 40, "{used} reads for 400 frames");
    // An idle poll costs a few reads, and none of the log's frames.
    let before = tap.file_reads();
    let polled = tap.poll(1 << 20)?;
    assert_eq!(polled.messages.len(), 0);
    let idle = tap.file_reads() - before;
    assert!(idle <= 20, "{idle} reads for an idle poll");
    Ok(())
}

#[test]
fn a_fragmented_message_is_reassembled() -> TestResult {
    let fx = Fixture::start("tap-fragments")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = subscribe(&aeron, IPC, 2003)?;
    let p = aeron.add_publication(IPC, 2003, Duration::from_secs(5))?;
    let big = message(7, 5000);
    assert!(
        p.max_payload_length()? < big.len(),
        "the message must fragment"
    );
    let s = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let mut tap = Tap::open(&fx.dir, &s, 2003, None, Start::Live)?;
    assert!(offer(&p, &big, None, Duration::from_secs(2))?);
    let got = collect(&mut tap, 1)?;
    assert_eq!(got.messages.len(), 1);
    assert_eq!(got.messages[0].bytes, big);
    Ok(())
}

#[test]
fn a_tap_left_behind_skips_what_was_cleaned_and_reads_only_intact_messages() -> TestResult {
    let fx = Fixture::start("tap-behind")?;
    let (_ctx, aeron) = fx.client()?;
    let consumer = subscribe(&aeron, IPC, 2004)?;
    let p = aeron.add_publication(IPC, 2004, Duration::from_secs(5))?;
    let s = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let mut tap = Tap::open(&fx.dir, &s, 2004, None, Start::Live)?;
    // Ten terms go by while the tap is not read; the consumer keeps up.
    let mut seq = 0;
    while seq < 10 * 64 * 1024 / 256 {
        assert!(offer(
            &p,
            &message(seq, 200),
            Some(&consumer),
            Duration::from_secs(2)
        )?);
        consumer.poll_fragments(|_, _| {}, 100)?;
        seq += 1;
    }
    let got = tap.poll(1 << 20)?;
    assert!(
        got.skipped > 0,
        "the tap fell more than a term behind: {got:?}"
    );
    for m in &got.messages {
        assert!(
            intact(&m.bytes).is_some(),
            "a torn message at {}",
            m.position
        );
    }
    // After the skip it follows again.
    for _ in 0..5 {
        assert!(offer(
            &p,
            &message(seq, 200),
            Some(&consumer),
            Duration::from_secs(2)
        )?);
        seq += 1;
    }
    let after = collect(&mut tap, 1)?;
    assert_ne!(after.messages.len(), 0);
    Ok(())
}

#[test]
fn messages_read_while_the_driver_cleans_behind_a_fast_consumer_are_intact() -> TestResult {
    let fx = Fixture::start("tap-race")?;
    let (_ctx, aeron) = fx.client()?;
    let consumer = subscribe(&aeron, IPC, 2005)?;
    let p = aeron.add_publication(IPC, 2005, Duration::from_secs(5))?;
    let s = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let mut tap = Tap::open(&fx.dir, &s, 2005, None, Start::Live)?;
    let (mut seen, mut last) = (0, None);
    let until = Instant::now() + Duration::from_millis(700);
    let mut seq = 0;
    while Instant::now() < until {
        for _ in 0..20 {
            if offer(
                &p,
                &message(seq, 96 + (seq % 300) as usize),
                Some(&consumer),
                Duration::from_secs(1),
            )? {
                seq += 1;
            }
            consumer.poll_fragments(|_, _| {}, 100)?;
        }
        for m in tap.poll(1 << 20)?.messages {
            let got = intact(&m.bytes).ok_or("a torn message")?;
            assert!(
                last.is_none_or(|l| got > l),
                "out of order: {got} after {last:?}"
            );
            last = Some(got);
            seen += 1;
        }
    }
    assert!(seen > 0 && seq > 1000, "published {seq}, read {seen}");
    Ok(())
}

/// T14: publish four term windows' worth with `extra` attached to the
/// stream beside a consumer that keeps up; true when every offer went in.
fn publishes_freely(name: &str, extra: Extra) -> Result<bool, Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (_ctx, aeron) = fx.client()?;
    let consumer = subscribe(&aeron, IPC, 2006)?;
    let p = aeron.add_publication(IPC, 2006, Duration::from_secs(5))?;
    let before = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let _held = match extra {
        // A paused viewer: opened, never read again.
        Extra::Tap => {
            let tap = Tap::open(&fx.dir, &before, 2006, None, Start::Live)?;
            let after = read(&fx.dir, now_ms())?;
            let ids = |s: &ergo_aeron_tools::Snapshot| {
                s.counters
                    .iter()
                    .map(|c| (c.id, c.type_id))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                ids(&before),
                ids(&after),
                "the tap added no counter: no subscriber, no client"
            );
            (Some(tap), None)
        }
        // What a subscribing viewer that stops polling would be.
        Extra::Subscription => (None, Some(subscribe(&aeron, IPC, 2006)?)),
    };
    for seq in 0..4 * TERM as u64 / 256 {
        if !offer(
            &p,
            &message(seq, 200),
            Some(&consumer),
            Duration::from_millis(500),
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Copy)]
enum Extra {
    Tap,
    Subscription,
}

#[test]
fn t14_a_paused_tap_never_holds_the_publisher() -> TestResult {
    assert!(publishes_freely("tap-t14", Extra::Tap)?);
    Ok(())
}

#[test]
fn t14_control_a_subscription_that_stops_polling_does_hold_it() -> TestResult {
    assert!(
        !publishes_freely("tap-t14-control", Extra::Subscription)?,
        "the measure must be able to see back pressure"
    );
    Ok(())
}

#[test]
fn an_image_on_a_receiving_driver_is_read_up_to_its_receiver_position() -> TestResult {
    let sender = Fixture::start("tap-image-send")?;
    let receiver = Fixture::start("tap-image-recv")?;
    let uri = c"aeron:udp?endpoint=localhost:40517|term-length=65536";
    let (_c1, a1) = sender.client()?;
    let (_c2, a2) = receiver.client()?;
    let consumer = subscribe(&a2, uri, 2008)?;
    let p = a1.add_publication(uri, 2008, Duration::from_secs(5))?;
    let s = receiver.wait_for(|s| s.counters.iter().any(|c| c.type_id == 5))?;
    let mut tap = Tap::open(&receiver.dir, &s, 2008, None, Start::Live)?;
    assert_eq!(tap.kind(), Kind::Image);
    assert!(tap.log_path().starts_with(receiver.dir.join("images")));
    for seq in 0..20 {
        assert!(offer(
            &p,
            &message(seq, 300),
            Some(&consumer),
            Duration::from_secs(2)
        )?);
    }
    let got = collect(&mut tap, 20)?;
    let seqs: Vec<_> = got
        .messages
        .iter()
        .filter_map(|m| intact(&m.bytes))
        .collect();
    assert_eq!(seqs, (0..20).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn a_log_whose_metadata_lies_is_refused_with_the_reason() -> TestResult {
    let fx = Fixture::start("tap-hostile")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = subscribe(&aeron, IPC, 2009)?;
    let p = aeron.add_publication(IPC, 2009, Duration::from_secs(5))?;
    let s = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let copy = fx.frozen("tap-hostile-copy")?;
    let name = format!("{}.logbuffer", p.registration_id()?);
    std::fs::create_dir_all(copy.join("publications"))?;
    let log = copy.join("publications").join(&name);
    std::fs::copy(fx.dir.join("publications").join(&name), &log)?;
    let frozen = read(&copy, now_ms())?;
    assert!(Tap::open(&copy, &frozen, 2009, None, Start::Retained).is_ok());
    // Term length (metadata offset 276) to one that is not a power of two.
    let mut bytes = std::fs::read(&log)?;
    let meta = bytes.len() - 4096;
    bytes[meta + 276..meta + 280].copy_from_slice(&70_000_i32.to_le_bytes());
    std::fs::write(&log, &bytes)?;
    let err = Tap::open(&copy, &frozen, 2009, None, Start::Retained)
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(err.contains("term length 70000"), "{err}");
    // A frame length past its term, at the position the tap reads first.
    bytes[meta + 276..meta + 280].copy_from_slice(&65_536_i32.to_le_bytes());
    bytes[0..4].copy_from_slice(&i32::MAX.to_le_bytes());
    std::fs::write(&log, &bytes)?;
    let mut tap = Tap::open(&copy, &frozen, 2009, None, Start::Retained)?;
    let b = tap.poll(1 << 20)?;
    assert!(b.messages.is_empty(), "{b:?}");
    // A whole, valid data frame header (unfragmented, right term offset and
    // term id) whose length is inside its term but past the log's MTU.
    let initial_term_id = i32::from_le_bytes(bytes[meta + 264..meta + 268].try_into()?);
    let mut header = [0_u8; 32];
    header[0..4].copy_from_slice(&60_000_i32.to_le_bytes());
    header[5] = 0xc0;
    header[6..8].copy_from_slice(&1_u16.to_le_bytes());
    header[20..24].copy_from_slice(&initial_term_id.to_le_bytes());
    bytes[0..32].copy_from_slice(&header);
    std::fs::write(&log, &bytes)?;
    let mut tap = Tap::open(&copy, &frozen, 2009, None, Start::Retained)?;
    let b = tap.poll(1 << 20)?;
    assert!(
        b.messages.is_empty(),
        "a frame longer than the MTU is not read: {b:?}"
    );
    drop(s);
    Ok(())
}

/// A frozen copy of `fx`'s `cnc.dat` and the log of registration id `reg`
/// (under `publications`), to damage without touching the driver.
fn frozen_log(
    fx: &Fixture,
    name: &str,
    reg: i64,
) -> Result<(std::path::PathBuf, std::path::PathBuf), Box<dyn std::error::Error>> {
    let copy = fx.frozen(name)?;
    let file = format!("{reg}.logbuffer");
    std::fs::create_dir_all(copy.join("publications"))?;
    let log = copy.join("publications").join(&file);
    std::fs::copy(fx.dir.join("publications").join(&file), &log)?;
    Ok((copy, log))
}

/// Write counter `id`'s value into the `cnc.dat` copy in `dir`.
fn set_counter(
    dir: &std::path::Path,
    s: &ergo_aeron_tools::Snapshot,
    id: i32,
    value: i64,
) -> TestResult {
    let d = &s.driver;
    let at = 128
        + usize::try_from(d.to_driver_buffer)?
        + usize::try_from(d.to_clients_buffer)?
        + usize::try_from(d.counter_metadata_buffer)?
        + usize::try_from(id)? * 128;
    let path = dir.join("cnc.dat");
    let mut bytes = std::fs::read(&path)?;
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    std::fs::write(&path, &bytes)?;
    Ok(())
}

#[test]
fn an_ipc_frame_below_the_slowest_subscriber_is_never_shown() -> TestResult {
    let fx = Fixture::start("tap-ipc-floor")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = subscribe(&aeron, IPC, 2010)?;
    let p = aeron.add_publication(IPC, 2010, Duration::from_secs(5))?;
    let n = 60;
    for seq in 0..n {
        assert!(offer(&p, &message(seq, 100), None, Duration::from_secs(2))?);
    }
    let s = fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= 60 * 160)
    })?;
    // The subscriber (never polled, at 0) set the limit: limit - window = 0.
    let gain = Tap::open(&fx.dir, &s, 2010, None, Start::Retained)?
        .layout()
        .window
        / 8;
    let (copy, log) = frozen_log(&fx, "tap-ipc-floor-copy", p.registration_id()?)?;
    let frozen = read(&copy, now_ms())?;
    // The subscriber has read past the trip gain, so the driver has begun
    // cleaning up to it (body first, header last) and has not yet raised the
    // limit. The first frame's header is still there, its body is not.
    let first = gain / 160 + 2;
    assert!(first < 60, "the stream holds frames past the gain");
    let sub = frozen
        .counters
        .iter()
        .find(|c| c.type_id == 4 && c.stream.as_ref().is_some_and(|k| k.stream_id == 2010))
        .ok_or("no subscriber position")?;
    set_counter(&copy, &frozen, sub.id, first * 160)?;
    let mut bytes = std::fs::read(&log)?;
    bytes[32..132].fill(0);
    std::fs::write(&log, &bytes)?;
    let mut tap = Tap::open(&copy, &read(&copy, now_ms())?, 2010, None, Start::Retained)?;
    let got = tap.poll(1 << 20)?;
    let seqs: Vec<_> = got.messages.iter().map(|m| intact(&m.bytes)).collect();
    let want: Vec<_> = (u64::try_from(first)?..n).map(Some).collect();
    assert_eq!(seqs, want, "{got:?}");
    Ok(())
}

#[test]
fn an_ipc_tap_reads_behind_its_subscriber_within_the_trip_gain() -> TestResult {
    let fx = Fixture::start("tap-ipc-gain")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = subscribe(&aeron, IPC, 2015)?;
    let p = aeron.add_publication(IPC, 2015, Duration::from_secs(5))?;
    for seq in 0..10 {
        assert!(offer(&p, &message(seq, 100), None, Duration::from_secs(2))?);
    }
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= 1600)
    })?;
    let (copy, _log) = frozen_log(&fx, "tap-ipc-gain-copy", p.registration_id()?)?;
    let frozen = read(&copy, now_ms())?;
    // The subscriber has read five messages, less than the trip gain: the
    // driver has cleaned nothing, so the tap still shows them.
    let sub = frozen
        .counters
        .iter()
        .find(|c| c.type_id == 4 && c.stream.as_ref().is_some_and(|k| k.stream_id == 2015))
        .ok_or("no subscriber position")?;
    set_counter(&copy, &frozen, sub.id, 5 * 160)?;
    let mut tap = Tap::open(&copy, &read(&copy, now_ms())?, 2015, None, Start::Retained)?;
    let got = tap.poll(1 << 20)?;
    let seqs: Vec<_> = got
        .messages
        .iter()
        .filter_map(|m| intact(&m.bytes))
        .collect();
    assert_eq!(seqs, (0..10).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn an_ipc_tap_ignores_a_reused_subscriber_slot_between_scans() -> TestResult {
    use std::os::unix::fs::FileExt;

    let fx = Fixture::start("tap-ipc-reuse")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = subscribe(&aeron, IPC, 2016)?;
    let p = aeron.add_publication(IPC, 2016, Duration::from_secs(5))?;
    assert!(offer(&p, &message(0, 100), None, Duration::from_secs(2))?);
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value >= 160))?;
    let (copy, _) = frozen_log(&fx, "tap-ipc-reuse-copy", p.registration_id()?)?;
    let frozen = read(&copy, now_ms())?;
    let subscriber = frozen
        .counters
        .iter()
        .find(|c| c.type_id == 4)
        .ok_or("no subscriber position")?;
    // An unrelated counter is allowed to have a negative value.
    let values = std::fs::File::options()
        .write(true)
        .open(copy.join("cnc.dat"))?;
    let records = 128
        + u64::try_from(frozen.driver.to_driver_buffer)?
        + u64::try_from(frozen.driver.to_clients_buffer)?;
    let slot = u64::try_from(subscriber.id)?;
    let value_at = records + u64::try_from(frozen.driver.counter_metadata_buffer)? + slot * 128;
    let mut tap = Tap::open(&copy, &frozen, 2016, None, Start::Retained)?;
    values.write_all_at(&0_i32.to_le_bytes(), records + slot * 512 + 4)?;
    // Aeron's reuse resets the registration, owner and reference ids.
    values.write_all_at(&[0; 24], value_at + 8)?;
    values.write_all_at(&(-1_i64).to_le_bytes(), value_at)?;

    let batch = tap.poll(1 << 20)?;
    assert!(
        batch.messages.is_empty(),
        "the IPC publication has no subscriber"
    );
    assert!(
        batch.skipped >= 160,
        "the tap did not advance to the publisher limit"
    );
    Ok(())
}

#[test]
fn a_stream_joined_mid_term_is_read_from_its_first_frame_with_nothing_skipped() -> TestResult {
    let fx = Fixture::start("tap-join")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:udp?endpoint=localhost:40519|term-length=65536";
    let consumer = subscribe(&aeron, uri, 2011)?;
    let p = aeron.add_publication(uri, 2011, Duration::from_secs(5))?;
    for seq in 0..6 {
        assert!(offer(
            &p,
            &message(seq, 300),
            Some(&consumer),
            Duration::from_secs(2)
        )?);
    }
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= 6 * 352)
    })?;
    let (copy, log) = frozen_log(&fx, "tap-join-copy", p.registration_id()?)?;
    // What a log joined at the third frame looks like: zeros before it.
    let mut bytes = std::fs::read(&log)?;
    bytes[..2 * 352].fill(0);
    std::fs::write(&log, &bytes)?;
    let frozen = read(&copy, now_ms())?;
    let mut tap = Tap::open(&copy, &frozen, 2011, None, Start::Retained)?;
    assert_eq!(tap.kind(), Kind::Network);
    let mut got = Batch::default();
    for _ in 0..3 {
        let b = tap.poll(1 << 20)?;
        got.messages.extend(b.messages);
        got.skipped += b.skipped;
        std::thread::sleep(Duration::from_millis(20));
    }
    let seqs: Vec<_> = got
        .messages
        .iter()
        .filter_map(|m| intact(&m.bytes))
        .collect();
    assert_eq!(seqs, (2..6).collect::<Vec<_>>());
    assert_eq!(
        got.skipped, 0,
        "nothing was cleaned, so nothing is reported skipped"
    );
    Ok(())
}

/// The join scan reads a megabyte at a time, so a first frame in the second
/// chunk, on a chunk's edge, or with its header cut by the edge is found.
#[test]
fn a_first_frame_beyond_the_first_scan_chunk_is_still_found() -> TestResult {
    const TERM_LEN: usize = 4 << 20;
    const FRAME: usize = 352;
    const CHUNK: usize = 1 << 20;
    let fx = Fixture::start("tap-join-far")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:udp?endpoint=localhost:40523|term-length=4194304";
    let consumer = subscribe(&aeron, uri, 2012)?;
    let p = aeron.add_publication(uri, 2012, Duration::from_secs(5))?;
    for seq in 0..4 {
        assert!(offer(
            &p,
            &message(seq, 300),
            Some(&consumer),
            Duration::from_secs(2)
        )?);
    }
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= 4 * 352)
    })?;
    let (copy, log) = frozen_log(&fx, "tap-join-far-copy", p.registration_id()?)?;
    let original = std::fs::read(&log)?;
    let head = read(&copy, now_ms())?;
    let counter = head
        .counters
        .iter()
        .find(|c| c.type_id == 12 && c.stream.as_ref().is_some_and(|k| k.stream_id == 2012))
        .ok_or("no publisher position")?;
    for base in [CHUNK - 32, CHUNK, CHUNK + 4096, 2 * CHUNK + FRAME] {
        // The four frames, moved to `base` with their term offsets made right,
        // and nothing before them: what a log joined that far in looks like.
        let mut bytes = vec![0_u8; original.len()];
        for k in 0..4 {
            let at = base + k * FRAME;
            bytes[at..at + FRAME].copy_from_slice(&original[k * FRAME..(k + 1) * FRAME]);
            bytes[at + 8..at + 12].copy_from_slice(&i32::try_from(at)?.to_le_bytes());
        }
        let meta = 3 * TERM_LEN;
        bytes[meta..].copy_from_slice(&original[meta..]);
        let end = base + 4 * FRAME;
        let tail = i64::from_le_bytes(bytes[meta..meta + 8].try_into()?);
        let tail = (tail & !0xFFFF_FFFF) | i64::try_from(end)?;
        bytes[meta..meta + 8].copy_from_slice(&tail.to_le_bytes());
        std::fs::write(&log, &bytes)?;
        set_counter(&copy, &head, counter.id, i64::try_from(end)?)?;
        let frozen = read(&copy, now_ms())?;
        let mut tap = Tap::open(&copy, &frozen, 2012, None, Start::Retained)?;
        let got = collect(&mut tap, 4)?;
        let seqs: Vec<_> = got
            .messages
            .iter()
            .filter_map(|m| intact(&m.bytes))
            .collect();
        assert_eq!(seqs, (0..4).collect::<Vec<_>>(), "first frame at {base}");
        assert_eq!(got.skipped, 0, "first frame at {base}");
    }
    Ok(())
}

#[test]
fn a_network_and_an_exclusive_publication_are_tapped() -> TestResult {
    let fx = Fixture::start("tap-network")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:udp?endpoint=localhost:40521|term-length=65536";
    let consumer = subscribe(&aeron, uri, 2012)?;
    let p = aeron.add_publication(uri, 2012, Duration::from_secs(5))?;
    let s = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let mut tap = Tap::open(&fx.dir, &s, 2012, None, Start::Live)?;
    assert_eq!(tap.kind(), Kind::Network, "the publication, not its image");
    // Left behind by ten terms, it skips and then follows.
    let mut seq = 0;
    while seq < 10 * 64 * 1024 / 256 {
        assert!(offer(
            &p,
            &message(seq, 200),
            Some(&consumer),
            Duration::from_secs(2)
        )?);
        consumer.poll_fragments(|_, _| {}, 100)?;
        seq += 1;
    }
    let got = tap.poll(1 << 20)?;
    assert!(got.skipped > 0, "{got:?}");
    assert!(got.messages.iter().all(|m| intact(&m.bytes).is_some()));

    let ex = aeron.add_exclusive_publication(IPC, 2013, Duration::from_secs(5))?;
    let _keep = subscribe(&aeron, IPC, 2013)?;
    let s = fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.stream.as_ref().is_some_and(|k| k.stream_id == 2013))
    })?;
    let mut tap = Tap::open(&fx.dir, &s, 2013, None, Start::Live)?;
    for seq in 0..4 {
        let until = Instant::now() + Duration::from_secs(2);
        while ex.offer(&message(seq, 100)).is_err() {
            assert!(Instant::now() < until, "offer");
        }
    }
    let got = collect(&mut tap, 4)?;
    let seqs: Vec<_> = got
        .messages
        .iter()
        .filter_map(|m| intact(&m.bytes))
        .collect();
    assert_eq!(seqs, (0..4).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn a_driver_restarted_after_a_crash_ends_the_tap() -> TestResult {
    let fx = Fixture::start("tap-restart")?;
    let (_ctx, aeron) = fx.client()?;
    let _sub = subscribe(&aeron, IPC, 2016)?;
    let p = aeron.add_publication(IPC, 2016, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    // A crashed driver's files, as it left them: its counters still allocated.
    let (copy, _log) = frozen_log(&fx, "tap-restart-copy", p.registration_id()?)?;
    let mut tap = Tap::open(&copy, &read(&copy, now_ms())?, 2016, None, Start::Live)?;
    assert!(tap.poll(1 << 20).is_ok());
    // A new driver in the same directory: a new cnc.dat, a new start time.
    let path = copy.join("cnc.dat");
    let mut bytes = std::fs::read(&path)?;
    let started = i64::from_le_bytes(bytes[32..40].try_into()?);
    bytes[32..40].copy_from_slice(&(started + 1).to_le_bytes());
    let fresh = copy.join("cnc.dat.new");
    std::fs::write(&fresh, &bytes)?;
    std::fs::rename(&fresh, &path)?;
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match tap.poll(1 << 20) {
            Err(TapError::Gone) => return Ok(()),
            Ok(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            other => return Err(format!("expected Gone, got {other:?}").into()),
        }
    }
}

#[test]
fn a_driver_that_stops_ends_the_tap() -> TestResult {
    let fx = Fixture::start("tap-driver-stops")?;
    let (ctx, aeron) = fx.client()?;
    let sub = subscribe(&aeron, IPC, 2014)?;
    let p = aeron.add_publication(IPC, 2014, Duration::from_secs(5))?;
    let s = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let mut tap = Tap::open(&fx.dir, &s, 2014, None, Start::Live)?;
    drop((p, sub, aeron, ctx));
    drop(fx);
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match tap.poll(1 << 20) {
            Err(TapError::Gone) => return Ok(()),
            Ok(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            other => return Err(format!("expected Gone, got {other:?}").into()),
        }
    }
}

#[test]
fn a_missing_stream_and_a_closed_one_are_errors_not_hangs() -> TestResult {
    let fx = Fixture::start("tap-missing")?;
    let (_ctx, aeron) = fx.client()?;
    let sub = subscribe(&aeron, IPC, 2007)?;
    let p = aeron.add_publication(IPC, 2007, Duration::from_secs(5))?;
    let s = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let none = Tap::open(&fx.dir, &s, 9999, None, Start::Live);
    let text = none
        .as_ref()
        .err()
        .map(ToString::to_string)
        .unwrap_or_default();
    assert!(matches!(none, Err(TapError::NoStream { .. })), "{text}");
    assert!(text.contains("2007/"), "lists what can be tapped: {text}");
    let mut tap = Tap::open(&fx.dir, &s, 2007, None, Start::Live)?;
    drop(p);
    drop(sub);
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        match tap.poll(1 << 20) {
            Err(TapError::Gone) => break,
            Ok(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            other => return Err(format!("expected Gone, got {other:?}").into()),
        }
    }
    Ok(())
}
