//! The java lane of the archive tabs: a real Java Aeron Archive.
//!
//! * T16's reference: `ERGO_AERON_BLESS=1` makes the fixture archive under
//!   `tests/archive/fixture/` with a throwaway archive and stores
//!   `ArchiveTool`'s output for it under `tests/archive/java/`; without it,
//!   `ArchiveTool` is run again on a copy of the stored fixture and must
//!   print what is stored (the regeneration `--check`). The pr lane then
//!   compares the tool's reading of the fixture with those outputs, no Java
//!   needed (`tests/archive_dir.rs`).
//! * The online reader against a live archive: the same recordings as the
//!   catalogue, positions and lag right, and only read requests sent (a
//!   subscription on the archive's control stream sees every request) with
//!   the archive's files unchanged.

#![allow(missing_docs)]

#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/common/java.rs"]
mod java;

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use common::TestResult;
use ergo_aeron_tools::archive::Online;
use ergo_aeron_tools::archive::replay::{ReplayFrom, Wanted};
use ergo_aeron_tools::tap::TapError;
use java::{JavaArchive, Recorder, archive_tool};

fn scratch(name: &str) -> PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("java-{name}-{}-{n}", std::process::id()))
}

fn manifest(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// The commands whose output is stored, each `(file stem, ArchiveTool arguments)`.
const JAVA_COMMANDS: [(&str, &[&str]); 8] = [
    ("describe", &["describe"]),
    ("describe-all", &["describe-all"]),
    ("describe-0", &["describe", "0"]),
    ("count-entries", &["count-entries"]),
    ("pid", &["pid"]),
    ("dump", &["dump"]),
    ("verify", &["verify"]),
    ("errors", &["errors"]),
];

/// `ArchiveTool`'s describe and dump print the wall clock and two times in
/// the local time zone on one line: it is stored as `<clock>`.
fn masked(stdout: &str) -> String {
    let lines: Vec<&str> = stdout
        .lines()
        .map(|l| {
            if l.contains(" (start: ") && l.contains(", activity: ") {
                "<clock>"
            } else {
                l
            }
        })
        .collect();
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Copy the files of `from` (no directories) into the new directory `to`.
fn copy_files(from: &Path, to: &Path) -> Result<(), Box<dyn Error>> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if e.file_type()?.is_file() {
            std::fs::copy(e.path(), to.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// Run every stored command on a copy of `fixture` and return each output, masked.
fn java_outputs(fixture: &Path, name: &str) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let mut out = BTreeMap::new();
    for (stem, args) in JAVA_COMMANDS {
        // Each on its own copy: `verify` writes, the others must not see that.
        let root = scratch(&format!("{name}-{stem}"));
        copy_files(fixture, &root.join("archive"))?;
        let o = archive_tool(&root, "archive", args)?;
        let stdout = String::from_utf8(o.stdout)?;
        // `errors` reads the driver's CnC after the archive's log and fails
        // there (the fixture's driver is gone): its stdout up to then is kept.
        if !o.status.success() && stem != "errors" {
            return Err(format!(
                "ArchiveTool {args:?} failed: {}",
                String::from_utf8_lossy(&o.stderr)
            )
            .into());
        }
        out.insert(stem.to_owned(), masked(&stdout));
    }
    Ok(out)
}

/// T16's reference: made with `ERGO_AERON_BLESS=1`, else checked.
#[test]
fn t16_the_stored_fixture_and_archive_tool_outputs_are_current() -> TestResult {
    let fixture = manifest("tests/archive/fixture");
    let stored = manifest("tests/archive/java");
    if std::env::var_os("ERGO_AERON_BLESS").is_some() {
        let root = scratch("fixture");
        let mut archive = JavaArchive::start(&root)?;
        {
            let rec = Recorder::connect(&archive)?;
            let messages: Vec<Vec<u8>> = (0..5)
                .map(|i| format!("message {i}: {}", "x".repeat(i * 7)).into_bytes())
                .collect();
            rec.record(1001, &messages, true)?;
            // One message longer than the MTU: three fragments.
            let long: Vec<u8> = (0..3000_u32)
                .map(|i| u8::try_from(i % 251).unwrap_or(0))
                .collect();
            rec.record(1002, &[long], true)?;
            rec.record(1003, &[], true)?;
        }
        archive.stop()?;
        let made = root.join("archive");
        // Entry 1 INVALID, as an operator marks one: `ArchiveTool mark-invalid`.
        let o = archive_tool(&root, "archive", &["mark-invalid", "1"])?;
        assert!(
            o.status.success(),
            "mark-invalid: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        if fixture.exists() {
            std::fs::remove_dir_all(&fixture)?;
        }
        copy_files(&made, &fixture)?;
        std::fs::create_dir_all(&stored)?;
        for (stem, text) in java_outputs(&fixture, "bless")? {
            std::fs::write(stored.join(format!("{stem}.txt")), text)?;
        }
        return Ok(());
    }
    for (stem, text) in java_outputs(&fixture, "check")? {
        let want = std::fs::read_to_string(stored.join(format!("{stem}.txt")))?;
        assert_eq!(
            text, want,
            "ArchiveTool {stem} on the stored fixture differs from tests/archive/java/{stem}.txt (rebless with ERGO_AERON_BLESS=1)"
        );
    }
    Ok(())
}

/// Each file's bytes and modification time, by name.
type Files = BTreeMap<String, (Vec<u8>, SystemTime)>;

/// Every file's bytes and modification time, by name.
fn files(dir: &Path, skip: &[&str]) -> Result<Files, Box<dyn Error>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if skip.contains(&name.as_str()) {
            continue;
        }
        out.insert(name, (std::fs::read(e.path())?, e.metadata()?.modified()?));
    }
    Ok(out)
}

/// The control requests a subscription on the archive's control stream saw,
/// by template id.
fn drain(sub: &ergo_aeron::AeronSubscription, into: &mut Vec<u16>) -> TestResult {
    for _ in 0..50 {
        let n = sub.poll_fragments(
            |bytes: &[u8], _header| {
                if let Some(t) = bytes.get(2..4) {
                    into.push(u16::from_le_bytes([t[0], t[1]]));
                }
            },
            100,
        )?;
        if n == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}

/// The requests a read-only session may send: connect, auth connect and its
/// challenge response, close, keep-alive, ping, archive id, and the reads.
const READ_TEMPLATES: [u16; 14] = [2, 3, 8, 9, 10, 12, 15, 52, 58, 60, 61, 67, 68, 106];

/// Only read requests were sent, the spy saw each kind the tool sends, and
/// not one byte or modification time of the catalogue or a segment changed.
fn only_reads_and_nothing_changed(seen: &[u16], before: &Files, after: &Files) {
    assert!(
        seen.iter().all(|t| READ_TEMPLATES.contains(t)),
        "a request outside the read list: {seen:?}"
    );
    for read in [8_u16, 9, 10, 12, 15, 52, 67] {
        assert!(
            seen.contains(&read),
            "the spy saw no template {read}: {seen:?}"
        );
    }
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    for (name, (bytes, mtime)) in before {
        let (b, m) = &after[name];
        assert!(bytes == b && mtime == m, "{name} changed");
    }
}

/// JSON lines of descriptors without what a listing and the catalogue keep
/// differently: a listing's descriptors carry the listing session's ids (the
/// catalogue keeps 0), the catalogue its entry's offset, length, state and checksum.
fn strip(text: &str) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
    text.lines()
        .map(|l| {
            let mut v: serde_json::Value = serde_json::from_str(l)?;
            for k in [
                "offset",
                "length",
                "state",
                "checksum",
                "control_session_id",
                "correlation_id",
            ] {
                v.as_object_mut().ok_or("not an object")?.remove(k);
            }
            Ok(v)
        })
        .collect()
}

#[test]
fn the_online_reader_matches_the_catalogue_and_sends_only_read_requests() -> TestResult {
    let root = scratch("online");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let messages: Vec<Vec<u8>> = (0..20)
        .map(|i| vec![u8::try_from(i).unwrap_or(0); 100])
        .collect();
    let (stopped, _p0) = rec.record(2001, &messages, true)?;
    let (active, live) = rec.record(2002, &messages, false)?;
    // Everything the test's own client sends goes before this spy drains.
    let spy = rec
        .aeron
        .add_subscription(c"aeron:ipc", 10, Duration::from_secs(10))?;
    let mut seen = Vec::new();
    drain(&spy, &mut seen)?;
    seen.clear();
    // The archive rewrites its mark file's activity time by itself.
    let before = files(&archive.archive_dir(), &["archive-mark.dat"])?;

    let dir = archive.aeron_dir();
    let run = |args: &[&str]| -> Result<String, Box<dyn Error>> {
        let o = common::ergo_aeron_tools()
            .arg("--aeron-dir")
            .arg(&dir)
            .arg("--archive-dir")
            .arg(archive.archive_dir())
            .args(["--control", "aeron:ipc", "--format", "json"])
            .args(args)
            .output()?;
        assert!(
            o.status.success(),
            "ergo-aeron-tools {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        Ok(String::from_utf8(o.stdout)?)
    };
    let listed = run(&["recordings"])?;
    let filtered = run(&["recordings", "--channel", "aeron:ipc", "--stream", "2001"])?;
    let one = run(&["recording", &active.to_string()])?;
    let lag = run(&["recording-lag"])?;
    let catalogue = run(&["archive-dir", "describe-all"])?;
    for offline in [
        &["archive-dir"][..],
        &["archive-dir", "dump"],
        &["archive-dir", "verify"],
        &["archive-dir", "segments"],
        &["archive-dir", "errors"],
        &["archive-dir", "pid"],
        &["archive-dir", "count-entries"],
        &["archive-dir", "disk", "--between", "10"],
    ] {
        run(offline)?;
    }
    drain(&spy, &mut seen)?;
    let after = files(&archive.archive_dir(), &["archive-mark.dat"])?;

    only_reads_and_nothing_changed(&seen, &before, &after);
    let listed = strip(&listed)?;
    assert_eq!(listed.len(), 2);
    assert_eq!(listed, strip(&catalogue)?);
    let filtered = strip(&filtered)?;
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0]["recording_id"], stopped);

    // The active recording: no stop, recording position at the publisher's, lag 0.
    let one: serde_json::Value = serde_json::from_str(one.trim())?;
    assert_eq!(one["positions"]["stop"], -1);
    assert_eq!(one["positions"]["recording"], live.position());
    assert_eq!(one["lag"]["lag"], 0);
    let lags: Vec<serde_json::Value> = lag
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(lags.len(), 1, "one active recording: {lags:?}");
    assert_eq!(lags[0]["recording_id"], active);
    assert_eq!(lags[0]["source"], live.position());
    assert_eq!(lags[0]["recorded"], live.position());
    drop(spy);
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// `--count` cutting the list says there are more and where the next page
/// starts, on standard error so the rows stay clean.
#[test]
fn a_count_that_cuts_the_list_says_how_many_more_there_are() -> TestResult {
    let root = scratch("count-note");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let messages = vec![vec![1_u8; 100]; 3];
    let mut ids = Vec::new();
    for stream in [4001, 4002, 4003] {
        ids.push(rec.record(stream, &messages, true)?.0);
    }
    let run = |count: &str| -> Result<(String, String), Box<dyn Error>> {
        let o = common::ergo_aeron_tools()
            .arg("--aeron-dir")
            .arg(archive.aeron_dir())
            .args(["--control", "aeron:ipc", "--format", "json"])
            .args(["recordings", "--count", count])
            .output()?;
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        Ok((String::from_utf8(o.stdout)?, String::from_utf8(o.stderr)?))
    };
    // Standard error opens with the one line saying a client attaches to this directory.
    let notice = client_notice(&archive.aeron_dir());
    let (rows, note) = run("2")?;
    assert_eq!(rows.lines().count(), 2, "{rows}");
    assert!(note.contains(&notice), "{note}");
    assert!(note.contains("at least 1 more not shown"), "{note}");
    assert!(note.contains(&format!("--from {}", ids[2])), "{note}");
    let (rows, note) = run("3")?;
    assert_eq!(rows.lines().count(), 3, "{rows}");
    assert!(note.contains(&notice), "{note}");
    assert_eq!(
        note.trim_end().lines().count(),
        1,
        "only the notice: {note}"
    );
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// An active recording whose last frame ends exactly where a segment file
/// ends has no next segment file yet (the archive makes it with the next
/// write): `dump` reads to the end of the recorded data, not to a missing file.
#[test]
fn dump_of_an_active_recording_ending_on_a_segment_boundary_reads_to_its_end() -> TestResult {
    let root = scratch("boundary");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    // 64 frames of 1024 bytes fill the 65536-byte segment and term exactly.
    let messages = vec![vec![5_u8; 992]; 64];
    let (id, live) = rec.record(5001, &messages, false)?;
    assert_eq!(live.position(), 65536);
    let o = common::ergo_aeron_tools()
        .arg("--archive-dir")
        .arg(archive.archive_dir())
        .args(["--format", "json", "archive-dir", "dump"])
        .output()?;
    let err = String::from_utf8_lossy(&o.stderr);
    let next = archive.archive_dir().join(format!("{id}-65536.rec"));
    assert!(
        o.status.success(),
        "{err} (next segment present: {})",
        next.exists()
    );
    assert!(err.is_empty(), "{err}");
    let frames = String::from_utf8(o.stdout)?
        .lines()
        .filter(|l| l.starts_with("{\"frame\""))
        .count();
    assert_eq!(frames, 64);
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

#[test]
fn a_recording_that_falls_behind_shows_its_lag() -> TestResult {
    let root = scratch("lag");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(3001, &[vec![1; 64]], false)?;
    let deadline = Instant::now() + Duration::from_secs(20);
    // A burst, read at once: the archive, sleeping 1 ms between duty
    // cycles, has not recorded all of it yet.
    let mut seen_lag = 0_i64;
    while seen_lag == 0 && Instant::now() < deadline {
        for _ in 0..20 {
            let _ = live.offer(&[7; 1000]);
        }
        let s = ergo_aeron_tools::read(&archive.aeron_dir(), ergo_aeron_tools::now_ms())?;
        for l in ergo_aeron_tools::archive::lags(&s) {
            if l.recording_id == id {
                let src = l.source.ok_or("no source position")?;
                assert_eq!(l.lag, Some((src - l.recorded).max(0)));
                seen_lag = seen_lag.max(src - l.recorded);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(seen_lag > 0, "the recording never showed a lag in 20 s");
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// The client heartbeat counters (type 11) on the driver in `dir`: one per
/// client that has reported itself.
fn clients(dir: &Path) -> Result<usize, Box<dyn Error>> {
    let s = ergo_aeron_tools::read(dir, ergo_aeron_tools::now_ms())?;
    Ok(s.counters.iter().filter(|c| c.type_id == 11).count())
}

/// A real archive's own counters are enough to see it; the tool adds a client
/// to its driver only after the key.
#[test]
fn the_archive_is_seen_in_a_real_drivers_counters_and_connected_only_on_the_key() -> TestResult {
    use ergo_aeron_tools::archive::ArchiveFeed;
    use ergo_aeron_tools::{Built, Key, Monitor, TABS, Tab};

    let root = scratch("auto");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(6001, &[vec![1; 64]], false)?;
    let dir = archive.aeron_dir();
    std::thread::sleep(Duration::from_secs(1));
    let before = clients(&dir)?;
    let mut monitor = Monitor::new(Built::linked());
    for _ in 0..5 {
        monitor.poll(&dir);
        assert_eq!(monitor.take_connect_request(), None, "connected by itself");
        std::thread::sleep(Duration::from_millis(200));
    }
    let status = monitor.screen().status;
    assert!(status.contains("archive 42 detected"), "{status}");
    assert_eq!(clients(&dir)?, before, "a client before the key");
    // The key only asks first: no request until Enter.
    monitor.key(Key::Char('c'));
    assert!(monitor.screen().prompt.is_some(), "no prompt after the key");
    assert_eq!(monitor.take_connect_request(), None, "attached unasked");
    assert_eq!(clients(&dir)?, before, "a client before the confirmation");
    monitor.key(Key::Enter);
    let rows = monitor.screen().table.rows;
    assert_eq!(rows.len(), 1, "the counters' one recording: {rows:?}");
    assert_eq!(rows[0][0], id.to_string());
    let control = monitor.take_connect_request().ok_or("no request")?;
    let feed = ArchiveFeed::start(&dir, Some(control), None, Duration::from_millis(200));
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut status = String::new();
    while !status.starts_with("archive 42 on aeron:ipc") && Instant::now() < deadline {
        for (tab, table, s) in feed.drain() {
            status.clone_from(&s.text);
            monitor.take_archive(tab, table, s);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(status.starts_with("archive 42 on aeron:ipc"), "{status}");
    // The session's client reports itself within a keepalive interval.
    let deadline = Instant::now() + Duration::from_secs(10);
    while clients(&dir)? == before && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(clients(&dir)?, before + 1, "one client for the session");
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Recordings)
        .ok_or("no Recordings tab")?;
    monitor.apply(ergo_aeron_tools::Action::SelectTab(at));
    let screen = monitor.screen();
    assert_eq!(screen.table.columns[0], "recording");
    assert!(
        screen.table.columns.contains(&"state"),
        "the session's listing"
    );
    assert_eq!(screen.table.rows[0][0], id.to_string());
    drop(feed);
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// The archive's count of replay sessions (type 112) on its driver.
fn replays(dir: &Path) -> Result<i64, Box<dyn Error>> {
    let s = ergo_aeron_tools::read(dir, ergo_aeron_tools::now_ms())?;
    Ok(s.counters
        .iter()
        .find(|c| c.type_id == 112)
        .ok_or("no replay session counter")?
        .value)
}

/// The line a command prints on standard error before it attaches a client to
/// the live driver and archive in `dir`.
fn client_notice(dir: &Path) -> String {
    format!(
        "attaching a client to the live driver and archive in {}",
        dir.display()
    )
}

/// Wait for `done`, at most 30 s.
fn until(what: &str, mut done: impl FnMut() -> Result<bool, Box<dyn Error>>) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done()? {
        if Instant::now() > deadline {
            return Err(format!("not within 30 s: {what}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// `--format raw` back into messages: each a 4-byte length and its bytes.
fn unframe(mut raw: &[u8]) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let mut out = Vec::new();
    while let Some((length, rest)) = raw.split_at_checked(4) {
        let n = usize::try_from(u32::from_le_bytes(length.try_into()?))?;
        let (message, rest) = rest.split_at_checked(n).ok_or("cut short")?;
        out.push(message.to_vec());
        raw = rest;
    }
    Ok(out)
}

fn positions(json_lines: &str) -> Result<Vec<i64>, Box<dyn Error>> {
    json_lines
        .lines()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l)?;
            Ok(v["position"].as_i64().ok_or("no position")?)
        })
        .collect()
}

/// Where each message starts in `archive-dir dump`'s JSON: the position of
/// its first fragment (flag 0x80).
fn message_positions(dump: &str) -> Result<Vec<i64>, Box<dyn Error>> {
    let mut out = Vec::new();
    for line in dump.lines() {
        let v: serde_json::Value = serde_json::from_str(line)?;
        let frame = &v["frame"];
        if frame["flags"].as_u64().is_some_and(|f| f & 0x80 != 0) {
            out.push(frame["position"].as_i64().ok_or("no position")?);
        }
    }
    Ok(out)
}

/// A replay's history: the recorded messages, fragments joined, at the
/// positions `archive-dir dump` reads from the files; the archive is sent a
/// replay request and no stop, changes no file and keeps no replay session.
#[test]
fn a_replay_reads_the_recording_as_dump_does_and_changes_nothing() -> TestResult {
    let root = scratch("replay");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    // Twenty short messages, then one of three fragments.
    let mut messages: Vec<Vec<u8>> = (0..20_u8).map(|i| vec![i; 100]).collect();
    messages.push(
        (0..3000_u32)
            .map(|i| u8::try_from(i % 251).unwrap_or(0))
            .collect(),
    );
    let (id, live) = rec.record(7001, &messages, true)?;
    let dir = archive.aeron_dir();
    let spy = rec
        .aeron
        .add_subscription(c"aeron:ipc", 10, Duration::from_secs(10))?;
    let mut seen = Vec::new();
    drain(&spy, &mut seen)?;
    seen.clear();
    let before = files(&archive.archive_dir(), &["archive-mark.dat"])?;

    let run = |args: &[&str]| -> Result<std::process::Output, Box<dyn Error>> {
        Ok(common::ergo_aeron_tools()
            .arg("--aeron-dir")
            .arg(&dir)
            .arg("--archive-dir")
            .arg(archive.archive_dir())
            .args(["--control", "aeron:ipc"])
            .args(args)
            .output()?)
    };
    let ok = |args: &[&str]| -> Result<Vec<u8>, Box<dyn Error>> {
        let o = run(args)?;
        assert!(
            o.status.success(),
            "ergo-aeron-tools {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        Ok(o.stdout)
    };
    let id_arg = id.to_string();
    let replay = ["replay", id_arg.as_str()];
    let raw = ok(&[&replay[..], &["--format", "raw"]].concat())?;
    assert_eq!(unframe(&raw)?, messages);
    let json = String::from_utf8(ok(&[&replay[..], &["--format", "json"]].concat())?)?;
    let got = positions(&json)?;
    // The recording's stream and session, not those the replay is sent on.
    for line in json.lines() {
        let v: serde_json::Value = serde_json::from_str(line)?;
        assert_eq!(
            (v["stream_id"].as_i64(), v["session_id"].as_i64()),
            (Some(7001), Some(i64::from(live.session_id())))
        );
    }
    let dump = String::from_utf8(ok(&["archive-dir", "dump", "--format", "json"])?)?;
    assert_eq!(got, message_positions(&dump)?);

    // From the second message, and only the bytes of one frame.
    let second = got[1].to_string();
    let from = String::from_utf8(ok(&[
        &replay[..],
        &["--format", "json", "--from", &second],
    ]
    .concat())?)?;
    assert_eq!(positions(&from)?, got[1..]);
    let one = (got[1] - got[0]).to_string();
    let short = String::from_utf8(ok(
        &[&replay[..], &["--format", "json", "--length", &one]].concat()
    )?)?;
    assert_eq!(positions(&short)?, got[..1]);
    // The end of the recording holds nothing.
    let end = live.position().to_string();
    assert_eq!(ok(&[&replay[..], &["--from", &end]].concat())?.len(), 0);

    // Inside a frame, outside the recording, and no such recording.
    let inside = (got[1] + 32).to_string();
    for args in [
        &["replay", &id_arg, "--from", &inside][..],
        &["replay", &id_arg, "--from", "1048576"],
        &["replay", "99"],
    ] {
        let o = run(args)?;
        let err = String::from_utf8(o.stderr)?;
        assert_eq!(o.status.code(), Some(2), "{args:?}: {err}");
        // The client notice, then exactly one error line.
        let lines: Vec<&str> = err.trim_end().lines().collect();
        assert_eq!(lines.len(), 2, "{args:?}: {err}");
        assert!(lines[0].contains(&client_notice(&dir)), "{args:?}: {err}");
        assert!(o.stdout.is_empty(), "{args:?}");
    }

    until("no replay session left", || Ok(replays(&dir)? == 0))?;
    drain(&spy, &mut seen)?;
    // 6 is the replay request; 7 and 19 (stop one, stop all) are never sent.
    assert!(seen.contains(&6), "{seen:?}");
    assert!(
        seen.iter().all(|t| *t == 6 || READ_TEMPLATES.contains(t)),
        "a request outside the read list: {seen:?}"
    );
    let after = files(&archive.archive_dir(), &["archive-mark.dat"])?;
    assert!(before == after, "a file of the archive changed");
    drop(spy);
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// A following replay: what is recorded after it started arrives, it ends
/// when the recording stops, and it joins only its own replay session, never
/// a live publisher that shares its channel and stream.
#[test]
fn a_following_replay_sees_later_messages_and_holds_no_other_publisher() -> TestResult {
    use std::io::BufRead as _;

    let root = scratch("follow");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(7101, &[vec![1; 64]], false)?;
    let dir = archive.aeron_dir();
    // Someone's live stream on the very channel and stream replays use.
    let neighbour = rec
        .aeron
        .async_add_publication(
            c"aeron:ipc",
            ergo_aeron_tools::archive::replay::REPLAY_STREAM,
        )?
        .poll_blocking(Duration::from_secs(10))?;
    let mut child = common::ergo_aeron_tools()
        .arg("--aeron-dir")
        .arg(&dir)
        .args(["--control", "aeron:ipc", "--format", "json", "replay"])
        .arg(id.to_string())
        .arg("--follow")
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let out = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    let next = || rx.recv_timeout(Duration::from_secs(30));
    next()?;
    assert_eq!(replays(&dir)?, 1);
    assert!(
        !neighbour.is_connected(),
        "joined a stream it did not ask for"
    );
    for _ in 0..3 {
        while live.offer(&[2; 64]).is_err() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    for _ in 0..3 {
        next()?;
    }
    rec.archive
        .stop_recording_channel_and_stream(c"aeron:ipc", 7101)?;
    let mut status = None;
    until("the replay ends with its recording", || {
        status = child.try_wait()?;
        Ok(status.is_some())
    })?;
    assert!(status.is_some_and(|s| s.success()), "{status:?}");

    // The terminal UI's feed: the tail, followed; dropping it ends the replay.
    let (id, live2) = rec.record(7102, &[vec![3; 64], vec![4; 64]], false)?;
    let control = ergo_aeron_tools::archive::Control {
        channel: "aeron:ipc".into(),
        stream_id: 10,
        response: None,
    };
    let feed = ergo_aeron_tools::tap::Feed::replay(
        &dir,
        control,
        id,
        ergo_aeron_tools::archive::replay::Wanted {
            from: ergo_aeron_tools::archive::replay::ReplayFrom::Tail(1 << 20),
            length: None,
            follow: true,
        },
    );
    let mut got = Vec::new();
    until("the feed reads the recording", || {
        for batch in feed.drain() {
            got.extend(batch?.messages);
        }
        Ok(got.len() >= 2)
    })?;
    assert_eq!(got[1].bytes, [4; 64]);
    assert_eq!(replays(&dir)?, 1);
    drop(feed);
    until("no replay session left", || Ok(replays(&dir)? == 0))?;
    drop(neighbour);
    drop(live2);
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// A UDP control channel through the tool's own driver: the replay comes back
/// on a port the tool's driver picked.
#[test]
fn a_replay_over_udp_uses_a_port_of_the_tools_own() -> TestResult {
    let port = std::net::UdpSocket::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let control = format!("aeron:udp?endpoint=localhost:{port}");
    let root = scratch("udp");
    let mut archive = JavaArchive::start_with(
        &root,
        &[
            "-Daeron.archive.control.channel.enabled=true".into(),
            format!("-Daeron.archive.control.channel={control}"),
        ],
    )?;
    let rec = Recorder::connect(&archive)?;
    let messages: Vec<Vec<u8>> = (0..200_u8).map(|i| vec![i; 500]).collect();
    // More than one 64 KiB term and segment.
    let (id, live) = rec.record(7201, &messages, true)?;
    let ipc = common::ergo_aeron_tools()
        .arg("--aeron-dir")
        .arg(archive.aeron_dir())
        .args(["--control", "aeron:ipc", "--format", "raw", "replay"])
        .arg(id.to_string())
        .output()?;
    assert_eq!(unframe(&ipc.stdout)?, messages, "over IPC");
    // Through the tool's own driver, whose subscriptions default to filling a
    // lost packet with padding: the replay must say otherwise.
    let o = common::ergo_aeron_tools()
        .args([
            "--embedded",
            "--control",
            &control,
            "--format",
            "raw",
            "replay",
        ])
        .arg(id.to_string())
        .output()?;
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{err}");
    let got = unframe(&o.stdout)?;
    assert_eq!(
        (
            got.len(),
            got.iter().zip(&messages).position(|(a, b)| a != b)
        ),
        (messages.len(), None),
        "over UDP: {err}"
    );
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// `ergo-aeron-tools replay ID --follow` against `dir`, once its first line is out.
fn following(
    dir: &Path,
    extra: &[&str],
    control: &str,
    id: i64,
) -> Result<std::process::Child, Box<dyn Error>> {
    use std::io::BufRead as _;

    let mut cmd = common::ergo_aeron_tools();
    cmd.arg("--aeron-dir")
        .arg(dir)
        .args(extra)
        .args(["--control", control, "--format", "json", "replay"])
        .arg(id.to_string())
        .arg("--follow")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    let out = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            // The receiver goes after the first line: keep draining.
            let _ = tx.send(line);
        }
    });
    rx.recv_timeout(Duration::from_secs(30))?;
    Ok(child)
}

/// The exit code and standard error of `child`, which ends within 30 s.
fn ended(mut child: std::process::Child) -> Result<(Option<i32>, String), Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait()?.is_none() {
        if Instant::now() > deadline {
            child.kill()?;
            return Err("still running after 30 s".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let o = child.wait_with_output()?;
    Ok((
        o.status.code(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    ))
}

fn ipc_control() -> ergo_aeron_tools::archive::Control {
    ergo_aeron_tools::archive::Control {
        channel: "aeron:ipc".into(),
        stream_id: 10,
        response: None,
    }
}

#[test]
fn f09_dropping_an_empty_following_replay_sends_a_stop_request() -> TestResult {
    let root = scratch("stop-empty-replay");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, publication) = rec.record(7305, &[], false)?;
    let dir = archive.aeron_dir();
    let observer = rec
        .aeron
        .add_subscription(c"aeron:ipc", 10, Duration::from_secs(10))?;
    let online = Online::connect(&dir, &ipc_control(), Duration::from_secs(10))?;
    let replay = online.replay(
        id,
        Wanted {
            follow: true,
            ..Wanted::default()
        },
    )?;
    drop(replay);
    let mut seen = Vec::new();
    drain(&observer, &mut seen)?;
    drop(observer);
    drop(publication);
    drop(rec);
    archive.stop()?;
    assert!(seen.contains(&6), "no start replay request: {seen:?}");
    assert!(seen.contains(&7), "no stop replay request: {seen:?}");
    Ok(())
}

/// A replay whose subscription fails asks the archive for nothing, so no
/// replay session is left on it.
#[test]
fn a_replay_that_cannot_subscribe_asks_the_archive_for_no_replay() -> TestResult {
    let root = scratch("refused");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(7301, &[vec![1; 64]], true)?;
    let dir = archive.aeron_dir();
    let spy = rec
        .aeron
        .add_subscription(c"aeron:ipc", 10, Duration::from_secs(10))?;
    let session = Online::connect(&dir, &ipc_control(), Duration::from_secs(10))?;
    session.refuse_replay_subscription();
    assert!(session.replay(id, Wanted::default()).is_err());
    std::thread::sleep(Duration::from_millis(500));
    let mut seen = Vec::new();
    drain(&spy, &mut seen)?;
    assert!(!seen.contains(&6), "a replay was asked for: {seen:?}");
    drop(spy);
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// SIGTERM ends an attached `replay --follow` cleanly: the subscription is
/// closed, so the replay session goes at once, not at the client timeout.
#[test]
fn an_interrupted_following_replay_closes_its_subscription() -> TestResult {
    let root = scratch("sigterm");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(7302, &[vec![1; 64]], false)?;
    let dir = archive.aeron_dir();
    let child = following(&dir, &[], "aeron:ipc", id)?;
    assert_eq!(replays(&dir)?, 1);
    std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()?;
    let (code, err) = ended(child)?;
    assert_eq!(code, Some(0), "{err}");
    let asked = Instant::now();
    until("no replay session left", || Ok(replays(&dir)? == 0))?;
    assert!(
        asked.elapsed() < Duration::from_secs(3),
        "{:?}",
        asked.elapsed()
    );
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// A finite replay that ends on the padding at a term's end is complete, even
/// when its image has gone before the tool looks at it again.
#[test]
fn a_replay_ending_on_term_padding_is_complete() -> TestResult {
    let root = scratch("padding");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    // 62 frames of 1056 bytes leave 64 bytes of a 64 KiB term to padding.
    let messages: Vec<Vec<u8>> = (0..70_u8).map(|i| vec![i; 1000]).collect();
    let (id, live) = rec.record(7303, &messages, true)?;
    let dir = archive.aeron_dir();
    for (from, length, count) in [
        (ReplayFrom::Start, 65_536, 62),
        (ReplayFrom::Position(65_472), 64, 0),
    ] {
        let mut replay = Online::connect(&dir, &ipc_control(), Duration::from_secs(10))?.replay(
            id,
            Wanted {
                from,
                length: Some(length),
                follow: false,
            },
        )?;
        replay.wait_for_the_image_to_leave();
        let mut got = 0;
        let deadline = Instant::now() + Duration::from_secs(60);
        let end = loop {
            match replay.poll(1 << 20) {
                Ok(b) => got += b.messages.len(),
                Err(e) => break e,
            }
            assert!(Instant::now() < deadline, "no end");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(matches!(end, TapError::Replayed(65_536)), "{from:?}: {end}");
        assert_eq!(got, count, "{from:?}");
    }
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// The driver (and archive) dying under a following replay is an error, never
/// the end of the recording.
#[test]
fn a_driver_that_dies_under_a_following_replay_is_an_error() -> TestResult {
    let root = scratch("killed");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(7304, &[vec![1; 64]], false)?;
    let dir = archive.aeron_dir();
    let child = following(&dir, &[], "aeron:ipc", id)?;
    // The recorder's client must not meet the dead driver.
    drop(live);
    drop(rec);
    archive.kill()?;
    let (code, err) = ended(child)?;
    assert_eq!(code, Some(2), "{err}");
    assert!(err.to_lowercase().contains("driver"), "{err}");
    Ok(())
}

/// A replay the archive drops while its recording goes on is not the end of
/// the recording.
#[test]
fn a_following_replay_cut_off_while_recording_is_an_error() -> TestResult {
    let root = scratch("cut-off");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(7308, &[vec![1; 64]], false)?;
    let child = following(&archive.aeron_dir(), &[], "aeron:ipc", id)?;
    rec.archive.stop_all_replays(id)?;
    let (code, err) = ended(child)?;
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("still recording"), "{err}");
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// A driver and archive that shut down cleanly take the replay's image away
/// before the recording has ended: an error as well.
#[test]
fn an_archive_shut_down_under_a_following_replay_is_an_error() -> TestResult {
    let root = scratch("shutdown");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(7307, &[vec![1; 64]], false)?;
    let child = following(&archive.aeron_dir(), &[], "aeron:ipc", id)?;
    drop(live);
    drop(rec);
    archive.stop()?;
    let (code, err) = ended(child)?;
    assert_eq!(code, Some(2), "{err}");
    Ok(())
}

/// The archive dying while the tool's own driver lives takes the replay's
/// image with it: an error too.
#[test]
fn an_archive_that_dies_under_a_following_replay_is_an_error() -> TestResult {
    let port = std::net::UdpSocket::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let control = format!("aeron:udp?endpoint=localhost:{port}");
    let root = scratch("gone");
    let mut archive = JavaArchive::start_with(
        &root,
        &[
            "-Daeron.archive.control.channel.enabled=true".into(),
            format!("-Daeron.archive.control.channel={control}"),
        ],
    )?;
    let rec = Recorder::connect(&archive)?;
    let (id, live) = rec.record(7305, &[vec![1; 64]], false)?;
    // The dir is unused with --embedded for the session.
    let dir = archive.aeron_dir();
    let child = following(&dir, &["--embedded"], &control, id)?;
    drop(live);
    drop(rec);
    archive.kill()?;
    let (code, err) = ended(child)?;
    assert_eq!(code, Some(2), "{err}");
    Ok(())
}

/// Empty messages count against a poll's budget by their frames.
#[test]
fn a_poll_of_empty_messages_is_bounded() -> TestResult {
    let root = scratch("empty");
    let mut archive = JavaArchive::start(&root)?;
    let rec = Recorder::connect(&archive)?;
    let messages = vec![Vec::new(); 600];
    let (id, live) = rec.record(7306, &messages, true)?;
    let mut replay = Online::connect(
        &archive.aeron_dir(),
        &ipc_control(),
        Duration::from_secs(10),
    )?
    .replay(id, Wanted::default())?;
    std::thread::sleep(Duration::from_secs(2));
    let first = replay.poll(1)?.messages.len();
    assert!((1..=256).contains(&first), "{first} messages in one poll");
    drop(replay);
    drop(live);
    drop(rec);
    archive.stop()?;
    Ok(())
}

/// Dropping the archive tabs' feed ends its session without waiting out the
/// refresh interval.
#[test]
fn f08_a_feed_releases_a_lost_driver_during_the_refresh_wait() -> TestResult {
    use ergo_aeron_tools::archive::ArchiveFeed;

    let root = scratch("feed-driver-loss");
    let mut archive = JavaArchive::start(&root)?;
    let dir = archive.aeron_dir();
    let before = clients(&dir)?;
    let feed = ArchiveFeed::start(&dir, Some(ipc_control()), None, Duration::from_secs(600));
    until("the feed has an active archive session", || {
        Ok(feed
            .drain()
            .iter()
            .any(|(_, _, status)| status.text.contains("archive 42")))
    })?;
    assert!(clients(&dir)? > before);
    let moved = root.join("previous-aeron");
    std::fs::rename(&dir, &moved)?;
    let gone = (|| -> Result<bool, Box<dyn Error>> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if clients(&moved)? == before {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(false)
    })();
    std::fs::rename(&moved, &dir)?;
    drop(feed);
    archive.stop()?;
    assert!(
        gone?,
        "the feed retained its session throughout the refresh wait"
    );
    Ok(())
}

#[test]
fn a_dropped_archive_feed_closes_its_session_at_once() -> TestResult {
    let root = scratch("dropped-feed");
    let mut archive = JavaArchive::start(&root)?;
    let dir = archive.aeron_dir();
    let before = clients(&dir)?;
    let feed = ergo_aeron_tools::archive::ArchiveFeed::start(
        &dir,
        Some(ipc_control()),
        None,
        Duration::from_secs(600),
    );
    until("the feed lists", || Ok(!feed.drain().is_empty()))?;
    until("the feed's client is seen", || Ok(clients(&dir)? > before))?;
    drop(feed);
    until("the feed's client is gone", || Ok(clients(&dir)? == before))?;
    archive.stop()?;
    Ok(())
}

/// The id constants of Aeron's `AeronCounters.java` as `namespace id NAME`
/// lines, sorted: `SYSTEM_COUNTER_ID_*` are `system`, the `*_TYPE_ID` are
/// `type`. A commented-out constant is not one.
fn counter_constants(java: &str) -> Vec<String> {
    let mut lines: Vec<String> = java
        .lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("public static final int ")?;
            let (name, id) = rest.strip_suffix(';')?.split_once(" = ")?;
            let id: i32 = id.trim().parse().ok()?;
            name.strip_prefix("SYSTEM_COUNTER_ID_").map_or_else(
                || {
                    name.strip_suffix("_TYPE_ID")
                        .map(|n| format!("type {id} {n}"))
                },
                |n| Some(format!("system {id} {n}")),
            )
        })
        .collect();
    lines.sort();
    lines
}

/// The counter catalogue's id fixture is exactly the constants of the pinned
/// Aeron release's source: an Aeron bump that adds, removes or renumbers a
/// counter fails here until the fixture and the catalogue are re-read. Fails
/// (never skips) when the source is not there: the release's sources jar is
/// fetched (`just fetch-aeron-jars`), or `AERON_COUNTERS_JAVA` names the file.
#[test]
fn the_counter_id_fixture_is_the_aeron_source_constants() -> TestResult {
    let java = if let Some(path) = std::env::var_os("AERON_COUNTERS_JAVA") {
        let path = PathBuf::from(path);
        std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?
    } else {
        let jar = java::pinned_jar("-sources")?;
        let output = std::process::Command::new("unzip")
            .arg("-p")
            .arg(&jar)
            .arg("io/aeron/AeronCounters.java")
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "unzip -p {} failed ({}): {}",
                jar.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        String::from_utf8(output.stdout)?
    };
    let mut fixture: Vec<String> = include_str!("../tests/counter-ids-aeron-1.54.4.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(str::to_owned)
        .collect();
    fixture.sort();
    assert_eq!(counter_constants(&java), fixture);
    Ok(())
}
