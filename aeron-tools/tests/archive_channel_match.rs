//! The report this lane fixed: two publications sharing a session id and a
//! stream id on different channels, each recording measured against the
//! other's stream.
//!
//! The lag, the jump links and the Streams tab's rows each name the
//! publication's own channel.

#![allow(missing_docs)]

mod common;

use ergo_aeron_tools::archive::lags;
use ergo_aeron_tools::links::{Target, related};
use ergo_aeron_tools::streams::streams;
use ergo_aeron_tools::{Counter, Snapshot};

/// A recording position counter: the label names the recording, the session
/// and stream of the recorded stream, and the channel it is on.
fn rec_pos(
    id: i32,
    recording: i64,
    session: i32,
    stream: i32,
    channel: &str,
    value: i64,
) -> Counter {
    Counter {
        id,
        type_id: 100,
        value,
        label: format!("rec-pos: {recording} {session} {stream} {channel} - archiveId=42"),
        stream: None,
    }
}

#[test]
fn two_publications_sharing_a_session_and_a_stream_id_keep_their_own_numbers() {
    // The four counters of the report: an IPC publication at 100000 with its
    // recording at 90000, and a UDP publication at 10000 with its recording
    // at 9000.
    let mut s: Snapshot = common::healthy(1000);
    s.counters.push(common::position(
        100,
        12,
        7,
        (55, 1001),
        "aeron:ipc",
        100_000,
    ));
    s.counters
        .push(rec_pos(101, 3, 55, 1001, "aeron:ipc", 90_000));
    s.counters.push(common::position(
        102,
        12,
        8,
        (55, 1001),
        "aeron:udp?endpoint=localhost:20121",
        10_000,
    ));
    s.counters.push(rec_pos(
        103,
        4,
        55,
        1001,
        "aeron:udp?endpoint=localhost:20121",
        9_000,
    ));

    // The lag of each recording is measured against its own stream.
    let l = lags(&s);
    assert_eq!(
        l.iter()
            .map(|l| (l.recording_id, l.source, l.lag))
            .collect::<Vec<_>>(),
        [
            (3, Some(100_000), Some(10_000)),
            (4, Some(10_000), Some(1_000))
        ]
    );

    // Each recording jumps to the stream on its own channel, and each stream
    // back to its own recording.
    let ipc = related(&s, 101);
    assert_eq!(
        ipc.iter()
            .find(|l| l.label == "recorded stream")
            .and_then(|l| l.target.clone()),
        Some(Target::Stream {
            stream_id: 1001,
            session_id: 55,
            ipc: true,
            channel: Some("aeron:ipc".into()),
        })
    );
    let udp = related(&s, 103);
    assert_eq!(
        udp.iter()
            .find(|l| l.label == "recorded stream")
            .and_then(|l| l.target.clone()),
        Some(Target::Stream {
            stream_id: 1001,
            session_id: 55,
            ipc: false,
            channel: Some("aeron:udp?endpoint=localhost:20121".into()),
        })
    );
    assert_eq!(
        related(&s, 100)
            .iter()
            .find(|l| l.label == "recorded by")
            .and_then(|l| l.target.clone()),
        Some(Target::Counter(101))
    );
    assert_eq!(
        related(&s, 102)
            .iter()
            .find(|l| l.label == "recorded by")
            .and_then(|l| l.target.clone()),
        Some(Target::Counter(103))
    );

    // The Streams tab has a row for each publication, not one for both.
    let rows = streams(&s);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        rows.iter()
            .map(|st| st.channel.as_str())
            .collect::<Vec<_>>(),
        ["aeron:udp?endpoint=localhost:20121", "aeron:ipc"]
    );
}
