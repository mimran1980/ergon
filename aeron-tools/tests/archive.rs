//! The Recordings tab's parts that need no Java archive: recording lag
//! (C4) from a driver's counters, the online reader's refusals and its one
//! line when no archive answers, and T23's archive cases (directories and
//! control channels in the history; a credential typed into a control
//! channel never kept and never echoed). The live archive is the java lane's
//! (`java-tests/archive.rs`).

#![allow(missing_docs)]

mod common;

use common::TestResult;
use common::driver::Fixture;
#[cfg(feature = "archive")]
use ergo_aeron_tools::archive::Online;
use ergo_aeron_tools::archive::{
    ArchiveError, Control, Listing, MAX_LIST, READ_REQUESTS, RecordingSource, find_lag, lags,
};
use ergo_aeron_tools::archive_dir::Descriptor;
use ergo_aeron_tools::history::{Entry, History, Kind, aeron_uri_keys_only, redact};
use ergo_aeron_tools::{Counter, Snapshot};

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

/// A recording position counter whose label the counter's label buffer cut
/// short: the channel is only the start of it and the archive id is gone.
fn cut_rec_pos(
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
        label: format!("rec-pos: {recording} {session} {stream} {channel}"),
        stream: None,
    }
}

#[test]
fn c4_lag_is_the_streams_position_minus_the_recordings() {
    let mut s: Snapshot = common::healthy(1000);
    // An IPC publication at 8192, recorded to 6144: lag 2048.
    s.counters
        .push(common::position(100, 12, 7, (55, 1001), "aeron:ipc", 8192));
    s.counters
        .push(rec_pos(101, 3, 55, 1001, "aeron:ipc", 6144));
    // A network image at receiver high-water mark 4096, recorded to 4096: lag 0.
    s.counters.push(common::position(
        102,
        3,
        9,
        (66, 1002),
        "aeron:udp?endpoint=localhost:20121",
        4096,
    ));
    s.counters.push(rec_pos(
        103,
        4,
        66,
        1002,
        "aeron:udp?endpoint=localhost:20121",
        4096,
    ));
    // A recording whose stream this driver does not carry: no source, no lag.
    s.counters.push(rec_pos(104, 5, 77, 1003, "aeron:ipc", 512));
    // A label in another form: not a recording position.
    s.counters.push(Counter {
        id: 105,
        type_id: 100,
        value: 1,
        label: "rec-pos: x".into(),
        stream: None,
    });
    let l = lags(&s);
    let got: Vec<(i64, Option<i64>, Option<i64>)> = l
        .iter()
        .map(|l| (l.recording_id, l.source, l.lag))
        .collect();
    assert_eq!(
        got,
        [
            (3, Some(8192), Some(2048)),
            (4, Some(4096), Some(0)),
            (5, None, None)
        ]
    );
    // A recording ahead of a stale publisher read is never a negative lag.
    s.counters
        .push(rec_pos(106, 6, 55, 1001, "aeron:ipc", 9000));
    assert_eq!(
        lags(&s)
            .iter()
            .find(|l| l.recording_id == 6)
            .and_then(|l| l.lag),
        Some(0)
    );
}

#[test]
fn c4_lag_is_matched_to_the_stream_on_the_recording_own_channel() {
    // Two publications share a session id and a stream id on different
    // channels: the IPC one at 100000 and the UDP one at 10000. Each
    // recording is matched to the stream its own label names, not to the
    // larger of the two positions.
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
    let l = lags(&s);
    let got: Vec<(i64, Option<i64>, Option<i64>)> = l
        .iter()
        .map(|l| (l.recording_id, l.source, l.lag))
        .collect();
    assert_eq!(
        got,
        [
            (3, Some(100_000), Some(10_000)),
            (4, Some(10_000), Some(1_000))
        ]
    );
    // Each recording keeps the channel of its own stream.
    assert_eq!(
        l.iter().map(|l| l.channel.as_deref()).collect::<Vec<_>>(),
        [
            Some("aeron:ipc"),
            Some("aeron:udp?endpoint=localhost:20121")
        ]
    );
}

#[test]
fn c4_lag_of_a_stopped_recording_and_of_the_live_one_are_each_their_own() {
    // The same stream recorded twice: recording 3 stopped at 5000, recording
    // 4 is live at 9000, and the stream is at 10000. Each lag is measured
    // from where its own recording is.
    let mut s: Snapshot = common::healthy(1000);
    s.counters.push(common::position(
        100,
        12,
        7,
        (55, 1001),
        "aeron:ipc",
        10_000,
    ));
    s.counters
        .push(rec_pos(101, 3, 55, 1001, "aeron:ipc", 5_000));
    s.counters
        .push(rec_pos(102, 4, 55, 1001, "aeron:ipc", 9_000));
    let l = lags(&s);
    assert_eq!(
        l.iter()
            .map(|l| (l.recording_id, l.source, l.lag))
            .collect::<Vec<_>>(),
        [
            (3, Some(10_000), Some(5_000)),
            (4, Some(10_000), Some(1_000))
        ]
    );
    // The stopped one is found on its own recording id.
    assert_eq!(find_lag(&l, Some(42), 3).and_then(|l| l.lag), Some(5_000));
    assert_eq!(find_lag(&l, Some(42), 4).and_then(|l| l.lag), Some(1_000));
}

#[test]
fn c4_lag_of_a_label_with_a_cut_channel_is_the_stream_it_names() {
    // The counter's label buffer cuts a long channel short: the label names
    // the start of the channel, and that is enough to find the stream.
    let mut s: Snapshot = common::healthy(1000);
    s.counters.push(common::position(
        100,
        12,
        7,
        (55, 1001),
        "aeron:udp?endpoint=localhost:20121",
        10_000,
    ));
    s.counters.push(cut_rec_pos(
        101,
        3,
        55,
        1001,
        "aeron:udp?endpoint=localhost:2012",
        9_000,
    ));
    let l = lags(&s);
    assert_eq!(l[0].source, Some(10_000));
    assert_eq!(l[0].lag, Some(1_000));
}

#[test]
fn c4_lag_that_two_streams_could_be_is_unknown_and_says_why() {
    // Two endpoints, one the start of the other: the label's cut channel
    // names both. The lag is unknown rather than guessed.
    let mut s: Snapshot = common::healthy(1000);
    s.counters.push(common::position(
        100,
        12,
        7,
        (55, 1001),
        "aeron:udp?endpoint=localhost:20121",
        10_000,
    ));
    s.counters.push(common::position(
        101,
        12,
        8,
        (55, 1001),
        "aeron:udp?endpoint=localhost:20122",
        20_000,
    ));
    s.counters.push(cut_rec_pos(
        102,
        3,
        55,
        1001,
        "aeron:udp?endpoint=localhost:2012",
        9_000,
    ));
    let l = lags(&s);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].source, None);
    assert_eq!(l[0].lag, None);
    assert_eq!(l[0].channel, None);
    let note = l[0].note.as_deref().unwrap_or_default();
    assert!(note.contains("more than one stream"), "{note}");
}

#[test]
fn c4_lag_is_matched_on_the_archive_and_the_recording() {
    // Two archives recording through one driver, each with a recording 3.
    let mut s: Snapshot = common::healthy(1000);
    s.counters
        .push(common::position(100, 12, 7, (55, 1001), "aeron:ipc", 8192));
    s.counters
        .push(common::position(101, 12, 8, (66, 1002), "aeron:ipc", 9000));
    let label = |archive: i64, session: i32, stream: i32| Counter {
        id: 200 + i32::try_from(archive).unwrap_or(0),
        type_id: 100,
        value: 4096,
        label: format!("rec-pos: 3 {session} {stream} aeron:ipc - archiveId={archive}"),
        stream: None,
    };
    s.counters.push(label(42, 55, 1001));
    s.counters.push(label(7, 66, 1002));
    s.counters.push(Counter {
        id: 300,
        type_id: 100,
        value: 100,
        label: "rec-pos: 9 55 1001 aeron:ipc".into(),
        stream: None,
    });
    let l = lags(&s);
    assert_eq!(
        l.iter()
            .map(|l| (l.archive_id, l.recording_id))
            .collect::<Vec<_>>(),
        [(Some(7), 3), (Some(42), 3), (None, 9)]
    );
    let lag = |archive, recording| find_lag(&l, archive, recording).and_then(|l| l.lag);
    assert_eq!(lag(Some(42), 3), Some(4096));
    assert_eq!(lag(Some(7), 3), Some(4904));
    assert_eq!(lag(Some(99), 3), None, "another archive's recording");
    // A counter whose label names no archive, or an archive not yet known:
    // matched on the recording alone.
    assert_eq!(lag(Some(42), 9), Some(8092));
    assert_eq!(lag(None, 9), Some(8092));
}

#[test]
fn the_online_reader_names_only_read_requests() -> TestResult {
    // The modules that hold the archive client call
    // only what is on a list of known reads, so a new call (a `try_` variant
    // of a write, `update_channel`, anything ergo-aeron adds) fails here until
    // someone has checked it sends no write and put it on the list.
    let mut source = String::new();
    for file in ["/src/archive.rs", "/src/archive/replay.rs"] {
        source += &std::fs::read_to_string([env!("CARGO_MANIFEST_DIR"), file].concat())?;
    }
    // `get_archive_id` is cached by the client: it sends nothing. Polling for
    // an error reads the control response stream: it sends nothing either.
    let known = READ_REQUESTS
        .iter()
        .copied()
        .chain(["get_archive_id", "poll_for_error_response_as_string"])
        .collect::<Vec<_>>();
    // rustfmt may break the line anywhere around the dots.
    let squeezed: String = source.split_whitespace().collect();
    // Nothing reaches the client through another handle on it.
    assert!(!squeezed.contains(".online.archive"));
    let mut calls = 0;
    for (at, _) in squeezed.match_indices("self.archive") {
        let call = squeezed[at + "self.archive".len()..]
            .strip_prefix('.')
            .ok_or("self.archive is used other than to call a method on it")?;
        // Replay cancellation is a control request on the replay created by
        // this client. Only this one proxy operation is permitted.
        if call.starts_with("proxy().stop_replay(correlation,id)") {
            continue;
        }
        let name: String = call
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let base = name.strip_suffix("_fn").unwrap_or(&name);
        assert!(
            known.contains(&base),
            "src/archive.rs calls {name} on the archive client, which is not a known read"
        );
        calls += 1;
    }
    assert!(calls >= READ_REQUESTS.len(), "{calls} calls found");
    for r in READ_REQUESTS {
        let called = source.contains(&format!(".{r}(")) || source.contains(&format!(".{r}_fn("));
        assert!(
            called,
            "READ_REQUESTS lists {r}, which src/archive.rs does not call"
        );
    }
    Ok(())
}

/// An archive that counts the requests it is asked: recordings `0..n`, each
/// stopped except those in `active`.
struct Counting {
    n: std::cell::Cell<i64>,
    active: Vec<i64>,
    lists: std::cell::RefCell<Vec<(i64, i32)>>,
    singles: std::cell::RefCell<Vec<i64>>,
}

impl Counting {
    fn new(n: i64, active: &[i64]) -> Self {
        Self {
            n: n.into(),
            active: active.to_vec(),
            lists: Vec::new().into(),
            singles: Vec::new().into(),
        }
    }

    fn descriptor(&self, id: i64) -> Descriptor {
        Descriptor {
            recording_id: id,
            stop_position: if self.active.contains(&id) { -1 } else { 4096 },
            ..Descriptor::default()
        }
    }
}

impl RecordingSource for Counting {
    fn list(&self, from: i64, count: i32) -> Result<Vec<Descriptor>, ArchiveError> {
        self.lists.borrow_mut().push((from, count));
        let end = self.n.get().min(from.saturating_add(i64::from(count)));
        Ok((from..end).map(|id| self.descriptor(id)).collect())
    }

    fn recording(&self, id: i64) -> Result<Option<Descriptor>, ArchiveError> {
        self.singles.borrow_mut().push(id);
        Ok((id < self.n.get()).then(|| self.descriptor(id)))
    }
}

#[test]
fn the_recordings_tab_lists_once_then_asks_only_for_what_is_new_or_not_stopped() -> TestResult {
    let at = std::time::Instant::now();
    let sec = std::time::Duration::from_secs;
    let archive = Counting::new(10, &[8, 9]);
    let mut listing = Listing::default();
    // Open: one full listing.
    listing.refresh(&archive, at)?;
    assert_eq!(*archive.lists.borrow(), [(0, MAX_LIST)]);
    assert!(archive.singles.borrow().is_empty());
    assert_eq!(listing.table().rows.len(), 10);
    // Fifty refreshes in the next five seconds (an `--interval` of 100 ms):
    // never another full listing, and a status request for each recording
    // not stopped, but no more often than the rate limit allows (the test
    // below holds the rate).
    archive.lists.borrow_mut().clear();
    for i in 1..=50 {
        listing.refresh(&archive, at + std::time::Duration::from_millis(100 * i))?;
    }
    assert!(
        archive.lists.borrow().iter().all(|&(from, _)| from == 10),
        "a refresh asked for a full listing: {:?}",
        archive.lists.borrow()
    );
    assert!(
        archive.singles.borrow().len() == 2,
        "{:?}",
        archive.singles.borrow()
    );
    assert!(
        archive
            .singles
            .borrow()
            .iter()
            .all(|id| [8, 9].contains(id))
    );
    // A new recording is picked up by the incremental request.
    archive.n.set(12);
    listing.refresh(&archive, at + sec(6))?;
    assert_eq!(listing.table().rows.len(), 12);
    // And the full listing comes back once a minute.
    archive.lists.borrow_mut().clear();
    listing.refresh(&archive, at + sec(70))?;
    assert_eq!(*archive.lists.borrow(), [(0, MAX_LIST)]);
    Ok(())
}

/// Row 6 of the safety spec: many open recordings must not become many
/// requests a second on the archive's conductor.
#[test]
fn open_recordings_are_asked_about_at_a_bounded_rate() -> TestResult {
    let at = std::time::Instant::now();
    let open: Vec<i64> = (0..500).collect();
    let archive = Counting::new(500, &open);
    let mut listing = Listing::default();
    listing.refresh(&archive, at)?;
    let mut asked: Vec<(u64, i64)> = Vec::new();
    // Refreshes every 100 ms for 30 s, however fast the screen asks.
    for tick in 1..=300_u64 {
        let before = archive.singles.borrow().len();
        listing.refresh(&archive, at + std::time::Duration::from_millis(100 * tick))?;
        asked.extend(
            archive.singles.borrow()[before..]
                .iter()
                .map(|&id| (tick, id)),
        );
    }
    // At most 16 requests in any second (ten refreshes).
    for first in 1..=291_u64 {
        let n = asked
            .iter()
            .filter(|(t, _)| (first..first + 10).contains(t))
            .count();
        assert!(n <= 16, "{n} requests in the second from tick {first}");
    }
    // No recording is asked about twice within five seconds.
    let mut last: std::collections::BTreeMap<i64, u64> = std::collections::BTreeMap::new();
    for &(t, id) in &asked {
        if let Some(&before) = last.get(&id) {
            assert!(
                t - before >= 50,
                "recording {id} asked at ticks {before} and {t}"
            );
        }
        last.insert(id, t);
    }
    // And the open recordings do come round: none is starved.
    assert!(last.len() >= 400, "{} recordings asked in 30 s", last.len());
    Ok(())
}

#[test]
fn a_recording_that_stops_or_is_deleted_between_full_listings_is_followed() -> TestResult {
    let at = std::time::Instant::now();
    let mut archive = Counting::new(3, &[1, 2]);
    let mut listing = Listing::default();
    listing.refresh(&archive, at)?;
    // Recording 1 stops, recording 2 is gone (the archive now holds only 0..2).
    archive.active = vec![2];
    archive.n.set(2);
    listing.refresh(&archive, at + std::time::Duration::from_secs(1))?;
    let got: Vec<(i64, i64)> = listing
        .recordings()
        .map(|d| (d.recording_id, d.stop_position))
        .collect();
    assert_eq!(got, [(0, 4096), (1, 4096)]);
    Ok(())
}

#[test]
fn f04_incremental_listing_respects_the_same_cap_as_the_initial_listing() -> TestResult {
    let at = std::time::Instant::now();
    let archive = Counting::new(2, &[]);
    let mut listing = Listing::default();
    listing.refresh(&archive, at)?;
    archive.n.set(i64::from(MAX_LIST) + 2);
    listing.refresh(&archive, at + std::time::Duration::from_secs(1))?;
    assert_eq!(listing.len(), usize::try_from(MAX_LIST)?);
    assert!(listing.note().is_some());
    assert_eq!(archive.lists.borrow().last(), Some(&(2, MAX_LIST - 2)));
    Ok(())
}

#[test]
fn a_listing_cut_at_the_limit_says_so() -> TestResult {
    let at = std::time::Instant::now();
    let archive = Counting::new(i64::from(MAX_LIST) + 5, &[]);
    let mut listing = Listing::default();
    listing.refresh(&archive, at)?;
    assert_eq!(listing.len(), usize::try_from(MAX_LIST)?);
    assert!(
        listing
            .note()
            .is_some_and(|n| n.contains("the first 10000") && n.contains("recordings --from")),
        "{:?}",
        listing.note()
    );
    // Nothing past the limit is fetched behind the note's back.
    archive.lists.borrow_mut().clear();
    listing.refresh(&archive, at + std::time::Duration::from_secs(1))?;
    assert!(archive.lists.borrow().is_empty());
    let small = Counting::new(3, &[]);
    let mut listing = Listing::default();
    listing.refresh(&small, at)?;
    assert_eq!(listing.note(), None);
    Ok(())
}

#[test]
fn a_control_channel_that_is_not_aeron_is_refused_before_anything_is_sent() {
    for bad in ["udp://host:1", "aeron:udp?endpoint=x\u{1b}[2J"] {
        let c = Control {
            channel: bad.into(),
            stream_id: 10,
            response: None,
        };
        assert!(c.check().is_err(), "{bad:?}");
    }
    let c = Control {
        channel: "aeron:ipc".into(),
        stream_id: 10,
        response: None,
    };
    assert_eq!(c.response_channel(), "aeron:ipc");
    let c = Control {
        channel: "aeron:udp?endpoint=h:8010".into(),
        stream_id: 10,
        response: None,
    };
    assert_eq!(c.response_channel(), "aeron:udp?endpoint=localhost:0");
}

/// A build without the `archive` feature has no control reader: a command
/// that needs it says so on one line and exits 2, it never tries a driver, and
/// the Recordings tab's feed says the same as its status line.
#[cfg(not(feature = "archive"))]
#[test]
fn without_the_archive_feature_a_control_command_says_so() -> TestResult {
    let f = Fixture::start("no-reader")?;
    for command in [&["recordings"][..], &["recording", "1"]] {
        let start = std::time::Instant::now();
        let o = common::ergo_aeron_tools()
            .arg("--aeron-dir")
            .arg(&f.dir)
            .args(["--control", "aeron:ipc"])
            .args(command)
            .output()?;
        let err = String::from_utf8(o.stderr)?;
        assert_eq!(o.status.code(), Some(2), "{err}");
        assert_eq!(err.trim_end().lines().count(), 1, "{err}");
        assert!(
            err.contains("built without the archive control reader"),
            "{err}"
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }
    let control = Control {
        channel: "aeron:ipc".into(),
        stream_id: 10,
        response: None,
    };
    let feed = ergo_aeron_tools::archive::ArchiveFeed::start(
        &f.dir,
        Some(control),
        None,
        std::time::Duration::from_millis(50),
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut status = String::new();
    while status.is_empty() && std::time::Instant::now() < until {
        status = feed
            .drain()
            .into_iter()
            .map(|(_, _, s)| s.text)
            .collect::<String>();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        status.contains("built without the archive control reader"),
        "{status}"
    );
    Ok(())
}

#[cfg(feature = "archive")]
#[test]
fn no_archive_on_the_control_channel_is_exit_two_with_one_line_and_no_secret() -> TestResult {
    let f = Fixture::start("no-archive")?;
    let secret = "hunter2-not-a-real-one";
    let channel = format!("aeron:ipc?term-length=64k|password={secret}");
    let start = std::time::Instant::now();
    let o = common::ergo_aeron_tools()
        .arg("--aeron-dir")
        .arg(&f.dir)
        .args([
            "--control",
            &channel,
            "--control-stream",
            "4242",
            "recordings",
        ])
        .output()?;
    let err = String::from_utf8(o.stderr)?;
    assert_eq!(o.status.code(), Some(2), "{err}");
    // The one line of the failure, after the notice that a client attaches.
    let lines: Vec<_> = err.trim_end().lines().collect();
    assert_eq!(lines.len(), 2, "{err}");
    assert!(lines[0].contains("attaching a client"), "{err}");
    assert!(err.contains("password=***"), "{err}");
    assert!(!err.contains(secret), "the credential was echoed: {err}");
    assert!(start.elapsed() < std::time::Duration::from_secs(30));
    // The library: the same, and no archive id from nowhere.
    let control = Control {
        channel,
        stream_id: 4242,
        response: None,
    };
    let e = Online::connect(&f.dir, &control, std::time::Duration::from_millis(500))
        .map(|_| ())
        .err()
        .ok_or("connected to nothing")?;
    assert!(!e.to_string().contains(secret));
    Ok(())
}

#[test]
fn t23_a_control_channel_is_kept_only_when_every_key_is_aerons() -> TestResult {
    assert!(aeron_uri_keys_only("aeron:ipc"));
    assert!(aeron_uri_keys_only(
        "aeron:udp?endpoint=archive-host:8010|term-length=64k"
    ));
    assert!(!aeron_uri_keys_only("aeron:udp?endpoint=h:1|token=abc"));
    assert!(!aeron_uri_keys_only("aeron:udp?endpoint=h:1|abc"));
    assert!(!aeron_uri_keys_only("udp://h:1"));
    assert_eq!(
        redact("aeron:udp?endpoint=h:1|token=abc|mtu=1408"),
        (
            "aeron:udp?endpoint=h:1|token=***|mtu=1408".to_owned(),
            vec!["abc".to_owned()]
        )
    );
    let state = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("t23-archive-{}", std::process::id()));
    let file = state.join("history.json");
    let mut h = History::load(&file);
    let at = |kind, value: &str, stream| Entry {
        kind,
        value: value.into(),
        stream,
        schemas: Vec::new(),
        at_ms: 1,
    };
    h.remember(at(
        Kind::Control,
        "aeron:udp?endpoint=h:8010|secret-key=s3cr3t-value",
        Some(10),
    ));
    h.remember(at(Kind::Control, "aeron:udp?endpoint=h:8010", Some(10)));
    h.remember(at(Kind::ArchiveDir, "/data/archive", None));
    h.save();
    let text = std::fs::read_to_string(&file)?;
    assert!(!text.contains("s3cr3t-value"), "{text}");
    let kinds: Vec<(Kind, &str)> = h
        .entries()
        .iter()
        .map(|e| (e.kind, e.value.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            (Kind::ArchiveDir, "/data/archive"),
            (Kind::Control, "aeron:udp?endpoint=h:8010")
        ]
    );
    Ok(())
}

#[test]
fn t23_an_archive_dir_read_is_remembered() -> TestResult {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/archive/fixture");
    let state = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("t23-dir-{}", std::process::id()));
    let o = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .arg("--archive-dir")
        .arg(&dir)
        .args(["archive-dir", "count-entries"])
        .output()?;
    assert!(o.status.success());
    let o = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .args(["history", "--format", "json"])
        .output()?;
    let text = String::from_utf8(o.stdout)?;
    assert!(text.contains("\"kind\":\"archive-dir\""), "{text}");
    assert!(text.contains("tests/archive/fixture"), "{text}");
    Ok(())
}

/// A command that attaches a client to the live driver says so on standard
/// error before it connects, as the screen does (nothing answers at the
/// address, so each ends after its connect timeout).
#[cfg(feature = "archive")]
#[test]
fn recordings_recording_and_replay_say_that_they_attach_a_client() -> TestResult {
    let fx = Fixture::start("archive-says")?;
    let dir = fx.dir.display().to_string();
    for command in [&["recordings"][..], &["recording", "1"], &["replay", "1"]] {
        let o = common::ergo_aeron_tools()
            .args([
                "--aeron-dir",
                &dir,
                "--control",
                "aeron:udp?endpoint=localhost:1",
            ])
            .args(command)
            .output()?;
        let said = String::from_utf8_lossy(&o.stderr);
        assert!(
            said.contains("attaching a client to the live driver and archive"),
            "{command:?}: {said}"
        );
    }
    Ok(())
}
