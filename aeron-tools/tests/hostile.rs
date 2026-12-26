//! A `cnc.dat` or loss report that lies about its own lengths must never
//! reach Aeron's C readers, which pass the lengths on unchecked (a negative
//! one aborts, a long one reads past the mapping). Each case is a copy of a
//! live driver's file with bytes changed, read by the binary so that a crash
//! shows as a status, not as a dead test run.

#![cfg(feature = "cli")]

mod common;

use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::FileExt as _;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::driver::Fixture;
use common::{TestResult, loss_entry};
use ergo_aeron_tools::{Verdict, judge, read};

/// `AERON_CNC_VERSION_AND_META_DATA_LENGTH`: two cache lines.
const HEADER: usize = 128;
/// One counter record (`aeron_counter_metadata_descriptor_t`).
const RECORD: usize = 512;
/// Where a record keeps its label length, and its label.
const LABEL_LENGTH: usize = 128;
const LABEL: usize = 132;

/// A driver's `cnc.dat` bytes and where its sections start.
struct Cnc {
    bytes: Vec<u8>,
}

impl Cnc {
    fn of(fx: &Fixture) -> Result<Self, std::io::Error> {
        Ok(Self {
            bytes: std::fs::read(fx.dir.join("cnc.dat"))?,
        })
    }

    fn length(&self, field: usize) -> usize {
        usize::try_from(self.i32_at(4 + 4 * field)).unwrap_or(0)
    }

    fn i32_at(&self, at: usize) -> i32 {
        let mut b = [0; 4];
        b.copy_from_slice(&self.bytes[at..at + 4]);
        i32::from_le_bytes(b)
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn metadata(&self) -> usize {
        HEADER + self.length(0) + self.length(1)
    }

    fn errors(&self) -> usize {
        self.metadata() + self.length(2) + self.length(3)
    }

    /// The `index`th counter record.
    fn record(&self, index: usize) -> usize {
        self.metadata() + index * RECORD
    }

    /// Where counter `id` keeps its value: the values buffer follows the
    /// metadata, one 128-byte slot per counter.
    fn value(&self, id: usize) -> usize {
        self.metadata() + self.length(2) + id * 128
    }

    /// The driver's heartbeat: 640 bytes into the 768-byte trailer that ends
    /// the to-driver ring buffer. A killed driver leaves its last one there.
    fn heartbeat(&self) -> usize {
        HEADER + self.length(0) - 128
    }

    /// Write the first error log entry as the driver lays it out: the length
    /// last, as it makes the entry real.
    fn error_entry(
        &mut self,
        count: i32,
        (first_ms, last_ms): (i64, i64),
        text: &[u8],
    ) -> Result<(), std::num::TryFromIntError> {
        let at = self.errors();
        self.put(at + 4, &count.to_le_bytes());
        self.put(at + 8, &last_ms.to_le_bytes());
        self.put(at + 16, &first_ms.to_le_bytes());
        self.put(at + 24, text);
        self.put(at, &i32::try_from(24 + text.len())?.to_le_bytes());
        Ok(())
    }

    /// Write the file into a directory of its own and return it.
    fn save(&self, fx: &Fixture, name: &str) -> Result<String, Box<dyn std::error::Error>> {
        let dir = fx.frozen(name)?;
        std::fs::write(dir.join("cnc.dat"), &self.bytes)?;
        Ok(dir.display().to_string())
    }

    /// Rebuild this file as `records` allocated counters with empty labels, a
    /// values buffer of `value_bytes` bytes and no error log, truncated to
    /// exactly the declared sum. The header and both ring buffers keep their
    /// real bytes, so the cnc version and the heartbeat stay valid.
    fn counters_only(&mut self, records: usize, value_bytes: usize) {
        let driver = self.length(0);
        let clients = self.length(1);
        let mut bytes = self.bytes[..HEADER + driver + clients].to_vec();
        let metadata_len = records * RECORD;
        bytes[12..16].copy_from_slice(&i32::try_from(metadata_len).unwrap_or(0).to_le_bytes());
        bytes[16..20].copy_from_slice(&i32::try_from(value_bytes).unwrap_or(0).to_le_bytes());
        bytes[20..24].copy_from_slice(&0_i32.to_le_bytes());
        let metadata_at = bytes.len();
        bytes.resize(metadata_at + metadata_len + value_bytes, 0);
        for i in 0..records {
            let at = metadata_at + i * RECORD;
            bytes[at..at + 4].copy_from_slice(&1_i32.to_le_bytes());
        }
        self.bytes = bytes;
    }
}

fn run(args: &[&str]) -> Result<std::process::Output, std::io::Error> {
    common::ergo_aeron_tools().args(args).output()
}

/// The binary refused the directory: status 2, nothing on stdout, one line
/// on stderr that names `why`.
fn refused(args: &[&str], why: &str) -> TestResult {
    let out = run(args)?;
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
    assert_eq!(out.stdout, b"", "{args:?}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains(why), "{why:?} not in {err}");
    Ok(())
}

#[test]
fn a_label_length_outside_its_record_is_refused_not_read() -> TestResult {
    let fx = Fixture::start("hostile-label")?;
    for (name, length) in [("minus", -1), ("past", 381), ("huge", i32::MAX)] {
        let mut cnc = Cnc::of(&fx)?;
        cnc.put(cnc.record(3) + LABEL_LENGTH, &length.to_le_bytes());
        let dir = cnc.save(&fx, &format!("hostile-label-{name}"))?;
        refused(&["counters", "--aeron-dir", &dir], "label length")?;
    }
    Ok(())
}

#[test]
fn a_label_length_in_an_unused_record_is_not_read() -> TestResult {
    let fx = Fixture::start("hostile-unused")?;
    let mut cnc = Cnc::of(&fx)?;
    let first_unused = cnc.i32_at(cnc.metadata());
    assert_eq!(first_unused, 1, "record 0 is allocated");
    cnc.put(cnc.record(46) + LABEL_LENGTH, &i32::MAX.to_le_bytes());
    let dir = cnc.save(&fx, "hostile-unused")?;
    let out = run(&["counters", "--aeron-dir", &dir, "--type", "0"])?;
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stdout)?.lines().count(), 46);
    Ok(())
}

#[test]
fn a_label_that_is_not_utf8_is_shown_marked_and_warns() -> TestResult {
    let fx = Fixture::start("hostile-utf8")?;
    let mut cnc = Cnc::of(&fx)?;
    let at = cnc.record(0);
    cnc.put(at + LABEL_LENGTH, &3_i32.to_le_bytes());
    cnc.put(at + LABEL, &[0xff, 0xfe, b'x']);
    let dir = cnc.save(&fx, "hostile-utf8")?;
    let s = read(Path::new(&dir), common::driver::now_ms())?;
    let label = &s.counters[0].label;
    assert!(
        label.contains('\u{fffd}') && label.ends_with('x'),
        "{label:?}"
    );
    assert!(
        s.notes
            .iter()
            .any(|n| n.contains("counter 0") && n.contains("UTF-8")),
        "{:?}",
        s.notes
    );
    // A heartbeat this old is not the subject: judge it as if just read.
    let mut now = s;
    now.taken_ms = now.driver.heartbeat_ms;
    let h = judge(
        None,
        &now,
        None::<&std::collections::HashMap<i32, i64>>,
        common::BUILT,
    );
    assert_eq!(h.verdict, Verdict::Warn, "{:?}", h.reasons);
    assert!(
        h.reasons.iter().any(|r| r.contains("UTF-8")),
        "{:?}",
        h.reasons
    );
    Ok(())
}

#[test]
fn a_driver_heartbeat_that_cannot_be_read_is_not_a_gone_driver() -> TestResult {
    let fx = Fixture::start("hostile-heartbeat")?;
    let mut cnc = Cnc::of(&fx)?;
    // The to-driver ring buffer's capacity (length less its trailer) must be
    // a power of two; 8 bytes less is not. The to-clients buffer takes the 8
    // bytes, so every later section stays where it was.
    let (driver, clients) = (cnc.length(0), cnc.length(1));
    let shift = |n: usize, by: i64| i32::try_from(i64::try_from(n).unwrap_or(0) + by).unwrap_or(0);
    cnc.put(4, &shift(driver, -8).to_le_bytes());
    cnc.put(8, &shift(clients, 8).to_le_bytes());
    let dir = cnc.save(&fx, "hostile-heartbeat")?;
    for sub in ["driver", "snapshot"] {
        refused(
            &[sub, "--aeron-dir", &dir],
            "cannot read the driver heartbeat",
        )?;
    }
    refused(
        &["health", "--aeron-dir", &dir, "--between", "0"],
        "cannot read the driver heartbeat",
    )
}

const STREAM: i32 = 3101;
const STREAM_CHANNEL: &str = "aeron:ipc?term-length=65536";
const ERROR_TEXT: &str = "java.lang.IllegalStateException: boom";
const LOSS_CHANNEL: &str = "aeron:udp?endpoint=h:1";
const LOSS_SOURCE: &str = "10.0.0.1:2";

/// The `names` fields of `row`: the part of a row a test knows in advance.
fn fields(row: &serde_json::Value, names: &[&str]) -> serde_json::Value {
    names
        .iter()
        .map(|n| ((*n).to_owned(), row[*n].clone()))
        .collect()
}

/// Copy a driver's files as a dead driver leaves them: `heartbeat` (ms since
/// the epoch, or -1 once cleared) in the ring trailer, the error entry the
/// test wrote into `cnc`, and one loss entry (see [`loss_entry`]).
fn dead_copy(
    fx: &Fixture,
    cnc: &mut Cnc,
    heartbeat: i64,
    name: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    cnc.put(cnc.heartbeat(), &heartbeat.to_le_bytes());
    let dir = cnc.save(fx, name)?;
    let loss = std::fs::OpenOptions::new()
        .write(true)
        .open(Path::new(&dir).join("loss-report.dat"))?;
    let entry = loss_entry(LOSS_CHANNEL.as_bytes(), LOSS_SOURCE.as_bytes())?;
    // The count is written last, as the driver does: it makes the entry real.
    loss.write_all_at(&entry[8..], 8)?;
    loss.write_all_at(&entry[..8], 0)?;
    Ok(dir)
}

/// The rows a passive command prints for [`dead_copy`]'s directory, in JSON:
/// the known fields of every row (`counters` is the number the files hold).
fn check_json_rows(sub: &str, rows: &[serde_json::Value], counters: usize) -> TestResult {
    use serde_json::json;
    let (count, want) = match sub {
        "streams" => (1, json!({"stream_id": STREAM, "channel": STREAM_CHANNEL})),
        "counters" => (
            counters,
            json!({"id": 0, "type_id": 0, "label": "Bytes sent", "value": 0}),
        ),
        "errors" => (
            1,
            json!({"count": 3, "first_ms": 1_000, "last_ms": 2_000, "message": ERROR_TEXT}),
        ),
        "loss" => (
            1,
            json!({
                "count": 5, "bytes": 640, "first_ms": 10, "last_ms": 20, "session_id": 7,
                "stream_id": 9, "channel": LOSS_CHANNEL, "source": LOSS_SOURCE,
            }),
        ),
        _ => return Err(format!("no rows known for {sub}").into()),
    };
    assert_eq!(rows.len(), count, "{sub}: {rows:?}");
    let names: Vec<&str> = want
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    assert_eq!(fields(&rows[0], &names), want, "{sub} first row");
    Ok(())
}

/// The same rows as a table: its header, then one line per row with the
/// known text in it.
fn check_table_rows(sub: &str, text: &str, counters: usize) -> TestResult {
    let (count, needle) = match sub {
        "streams" => (1, STREAM.to_string()),
        "counters" => (counters, "Bytes sent".to_owned()),
        "errors" => (1, "boom".to_owned()),
        "loss" => (1, LOSS_SOURCE.to_owned()),
        _ => return Err(format!("no rows known for {sub}").into()),
    };
    assert_eq!(text.lines().count(), 1 + count, "{sub}:\n{text}");
    assert!(
        text.lines().skip(1).any(|l| l.contains(&needle)),
        "{sub}: {needle:?} not in\n{text}"
    );
    Ok(())
}

#[test]
fn passive_commands_report_a_gone_driver_and_still_print_its_last_rows() -> TestResult {
    let fx = Fixture::start("expired")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = std::ffi::CString::new(STREAM_CHANNEL)?;
    let wait = Duration::from_secs(5);
    let _subscriber = aeron.add_subscription(&uri, STREAM, wait)?;
    let _publication = aeron.add_publication(&uri, STREAM, wait)?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let mut cnc = Cnc::of(&fx)?;
    cnc.error_entry(3, (1_000, 2_000), ERROR_TEXT.as_bytes())?;
    // A killed driver's last positive heartbeat stays in the ring trailer; a
    // driver that closed cleanly clears it.
    for heartbeat in [common::driver::now_ms() - 13_000, -1] {
        let dir = dead_copy(&fx, &mut cnc, heartbeat, "expired-copy")?;
        let counters = read(Path::new(&dir), common::driver::now_ms())?
            .counters
            .len();
        assert!(counters > 30, "only {counters} counters");
        for sub in ["driver", "streams", "counters", "errors", "loss"] {
            for format in ["json", "table"] {
                let out = run(&[sub, "--aeron-dir", &dir, "--format", format])?;
                let err = String::from_utf8(out.stderr)?;
                assert_eq!(out.status.code(), Some(1), "{sub} {format}: {err}");
                assert!(err.contains("driver gone"), "{sub}: {err}");
                // The last rows a dead driver left are the post-mortem:
                // printed as read, with the exit status saying not live.
                match (sub, format) {
                    ("driver", "json") => {
                        let row: serde_json::Value = serde_json::from_slice(&out.stdout)?;
                        assert_eq!(row["alive"], false);
                    }
                    ("driver", _) => {
                        let table = String::from_utf8(out.stdout)?;
                        assert!(
                            table
                                .lines()
                                .any(|l| l.starts_with("alive") && l.ends_with("false"))
                        );
                    }
                    (_, "json") => {
                        let rows = String::from_utf8(out.stdout)?
                            .lines()
                            .map(serde_json::from_str::<serde_json::Value>)
                            .collect::<Result<Vec<_>, _>>()?;
                        check_json_rows(sub, &rows, counters)?;
                    }
                    _ => check_table_rows(sub, &String::from_utf8(out.stdout)?, counters)?,
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_watch_that_sees_the_driver_go_prints_that_sample_and_ends_with_exit_1() -> TestResult {
    let fx = Fixture::start("expired-watch")?;
    let mut cnc = Cnc::of(&fx)?;
    cnc.put(cnc.heartbeat(), &common::driver::now_ms().to_le_bytes());
    let dir = cnc.save(&fx, "expired-watch-copy")?;
    let counters = read(Path::new(&dir), common::driver::now_ms())?
        .counters
        .len();
    let mut child = common::ergo_aeron_tools()
        .args([
            "counters",
            "--aeron-dir",
            &dir,
            "--watch",
            "0.2",
            "--format",
            "json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let said = common::drain(child.stderr.take().ok_or("no stderr")?);
    let mut stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    let mut first = String::new();
    stdout.read_line(&mut first)?;
    // The first sample is of a live driver: counter 0 reads 0.
    let first: serde_json::Value = serde_json::from_str(&first)?;
    assert_eq!(
        fields(&first, &["id", "value"]),
        serde_json::json!({"id": 0, "value": 0})
    );
    let rest = common::drain(stdout);
    // The driver goes, in the copy the child reads: counter 0 moves on, then
    // the heartbeat is cleared.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(Path::new(&dir).join("cnc.dat"))?;
    file.write_all_at(&42_i64.to_le_bytes(), u64::try_from(cnc.value(0))?)?;
    file.write_all_at(&(-1_i64).to_le_bytes(), u64::try_from(cnc.heartbeat())?)?;
    let until = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > until {
            child.kill()?;
            child.wait()?;
            return Err("still watching 5 s after the driver went".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let said = String::from_utf8(said.join().map_err(|_| "stderr thread")??)?;
    let rest = String::from_utf8(rest.join().map_err(|_| "stdout thread")??)?;
    assert_eq!(status.code(), Some(1), "{said}");
    // One sample saw the driver gone, said so once, and was the last.
    assert_eq!(said.matches("driver gone").count(), 1, "{said}");
    let rows = rest
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    // The row read above, then whole samples: at least the one that was gone.
    assert!(rows.len() >= 2 * counters - 1, "{} rows", rows.len());
    assert_eq!((rows.len() + 1) % counters, 0, "{} rows", rows.len());
    let last = &rows[rows.len() - counters..];
    assert_eq!(
        fields(&last[0], &["id", "value"]),
        serde_json::json!({"id": 0, "value": 42}),
        "the gone driver's own sample was not printed"
    );
    Ok(())
}

/// A copy of a driver that carries [`STREAM`] with two messages, its log
/// file included, and the copy's `cnc.dat` bytes.
fn stream_copy(name: &str, heartbeat: i64) -> Result<(String, Cnc), Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (_ctx, aeron) = fx.client()?;
    let uri = std::ffi::CString::new(STREAM_CHANNEL)?;
    let wait = Duration::from_secs(5);
    let _subscriber = aeron.add_subscription(&uri, STREAM, wait)?;
    let publication = aeron.add_publication(&uri, STREAM, wait)?;
    let until = Instant::now() + wait;
    for text in [b"first ", b"second"] {
        while publication.offer(text).is_err() {
            assert!(Instant::now() < until, "offer");
        }
    }
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value >= 128))?;
    let mut cnc = Cnc::of(&fx)?;
    let dir = dead_copy(&fx, &mut cnc, heartbeat, &format!("{name}-copy"))?;
    let logs = Path::new(&dir).join("publications");
    std::fs::create_dir_all(&logs)?;
    for log in std::fs::read_dir(fx.dir.join("publications"))? {
        let log = log?;
        std::fs::copy(log.path(), logs.join(log.file_name()))?;
    }
    Ok((dir, cnc))
}

/// The status `child` ends with within five seconds; killed and an error if
/// it runs on.
fn ends_within_5s(
    child: &mut std::process::Child,
) -> Result<std::process::ExitStatus, Box<dyn std::error::Error>> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() > until {
            child.kill()?;
            child.wait()?;
            return Err("still running after 5 s".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn stream_commands_say_a_gone_driver_and_still_print_what_it_left() -> TestResult {
    let stream = STREAM.to_string();
    for heartbeat in [common::driver::now_ms() - 13_000, -1] {
        let (dir, _) = stream_copy("gone-stream", heartbeat)?;
        for (args, printed) in [
            (vec!["messages", "--stream", &stream], 2),
            (vec!["messages", "--stream", &stream, "--follow"], 2),
            // The metadata, the two frames and the end marker of each term.
            (vec!["log", "--stream", &stream], 6),
            (vec!["recording-lag"], 0),
        ] {
            let mut run = common::spawn_drained(
                common::ergo_aeron_tools()
                    .args(["--no-history", "--format", "json", "--aeron-dir", &dir])
                    .args(&args),
            )?;
            let status = ends_within_5s(&mut run.child).map_err(|e| format!("{args:?}: {e}"))?;
            let out = run.output(status)?;
            let err = String::from_utf8(out.stderr)?;
            assert_eq!(status.code(), Some(1), "{args:?}: {err}");
            assert_eq!(err.matches("driver gone").count(), 1, "{args:?}: {err}");
            let rows = String::from_utf8(out.stdout)?;
            assert_eq!(rows.lines().count(), printed, "{args:?}: {rows}");
        }
    }
    Ok(())
}

/// A Java driver logs whole stack traces. The row is there, so nothing says
/// that data is missing.
#[test]
fn an_error_with_a_long_text_is_a_whole_row_not_partial_data() -> TestResult {
    let fx = Fixture::start("long-error")?;
    let mut cnc = Cnc::of(&fx)?;
    let text = format!("{ERROR_TEXT}{}", "\n\tat io.aeron.Some.method".repeat(200));
    cnc.error_entry(3, (1_000, 2_000), text.as_bytes())?;
    cnc.put(cnc.heartbeat(), &common::driver::now_ms().to_le_bytes());
    let dir = cnc.save(&fx, "long-error-copy")?;
    for (format, lines) in [("table", 2), ("json", 1)] {
        let out = run(&["errors", "--aeron-dir", &dir, "--format", format])?;
        let err = String::from_utf8(out.stderr)?;
        assert_eq!(out.status.code(), Some(0), "{err}");
        assert!(!err.contains("partial data"), "{format}: {err}");
        let rows = String::from_utf8(out.stdout)?;
        assert_eq!(rows.lines().count(), lines, "{format}: {rows}");
        assert!(rows.contains(ERROR_TEXT), "{format}: {rows}");
    }
    Ok(())
}

#[test]
fn messages_follow_ends_with_exit_1_when_the_driver_goes() -> TestResult {
    let (dir, cnc) = stream_copy("gone-follow", common::driver::now_ms())?;
    let mut child = common::ergo_aeron_tools()
        .args(["--no-history", "--format", "json", "--aeron-dir", &dir])
        .args(["messages", "--stream", &STREAM.to_string(), "--follow"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let said = common::drain(child.stderr.take().ok_or("no stderr")?);
    let mut stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    let mut first = String::new();
    stdout.read_line(&mut first)?;
    let first: serde_json::Value = serde_json::from_str(&first)?;
    assert_eq!(first["stream_id"], STREAM);
    let rest = common::drain(stdout);
    // The driver closes, in the copy the child reads; its files stay.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(Path::new(&dir).join("cnc.dat"))?;
    file.write_all_at(&(-1_i64).to_le_bytes(), u64::try_from(cnc.heartbeat())?)?;
    let status = ends_within_5s(&mut child)?;
    let said = String::from_utf8(said.join().map_err(|_| "stderr thread")??)?;
    let rest = String::from_utf8(rest.join().map_err(|_| "stdout thread")??)?;
    assert_eq!(status.code(), Some(1), "{said}");
    assert_eq!(said.matches("driver gone").count(), 1, "{said}");
    assert_eq!(rest.lines().count(), 1, "{rest}");
    Ok(())
}

/// A driver that restarts while the follow is not looking, held up by a slow pipe
/// say, leaves a live heartbeat in the directory: another driver's.
#[test]
fn messages_follow_ends_with_exit_1_when_another_driver_has_started() -> TestResult {
    let (dir, _) = stream_copy("follow-restarted", common::driver::now_ms())?;
    let mut child = common::ergo_aeron_tools()
        .args(["--no-history", "--format", "json", "--aeron-dir", &dir])
        .args(["messages", "--stream", &STREAM.to_string(), "--follow"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let said = common::drain(child.stderr.take().ok_or("no stderr")?);
    let mut stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    stdout.read_line(&mut String::new())?;
    let _rest = common::drain(stdout);
    // The start time, in the copy the child reads; the heartbeat stays fresh.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(Path::new(&dir).join("cnc.dat"))?;
    file.write_all_at(&common::driver::now_ms().to_le_bytes(), 32)?;
    let status = ends_within_5s(&mut child)?;
    let said = String::from_utf8(said.join().map_err(|_| "stderr thread")??)?;
    assert_eq!(status.code(), Some(1), "{said}");
    assert_eq!(said.matches("driver gone").count(), 1, "{said}");
    Ok(())
}

/// A driver that shuts down frees the stream before it clears its heartbeat, and
/// may then delete its files.
#[test]
fn messages_follow_ends_with_exit_1_when_the_driver_shuts_down() -> TestResult {
    for (name, deletes_files) in [("follow-kept", false), ("follow-deleted", true)] {
        let fx = Fixture::start_with(name, |ctx| {
            ctx.set_dir_delete_on_shutdown(deletes_files)?;
            Ok(())
        })?;
        let dir = fx.dir.clone();
        let (_ctx, aeron) = fx.client()?;
        let uri = std::ffi::CString::new(STREAM_CHANNEL)?;
        let wait = Duration::from_secs(5);
        let _subscriber = aeron.add_subscription(&uri, STREAM, wait)?;
        let publication = aeron.add_publication(&uri, STREAM, wait)?;
        let until = Instant::now() + wait;
        while publication.offer(b"first").is_err() {
            assert!(Instant::now() < until, "offer");
        }
        let mut child = common::ergo_aeron_tools()
            .args(["--no-history", "--format", "json", "--aeron-dir"])
            .arg(&dir)
            .args(["messages", "--stream", &STREAM.to_string(), "--follow"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let said = common::drain(child.stderr.take().ok_or("no stderr")?);
        let mut stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        stdout.read_line(&mut String::new())?;
        drop(fx);
        let status = ends_within_5s(&mut child)?;
        let said = String::from_utf8(said.join().map_err(|_| "stderr thread")??)?;
        assert_eq!(status.code(), Some(1), "{name}: {said}");
        assert_eq!(said.matches("driver gone").count(), 1, "{name}: {said}");
        assert_eq!(dir.exists(), !deletes_files, "{name}");
        if !deletes_files {
            std::fs::remove_dir_all(&dir)?;
        }
    }
    Ok(())
}

#[test]
fn a_driver_that_closed_cleanly_is_a_gone_driver_not_an_unreadable_one() -> TestResult {
    let fx = Fixture::start("hostile-closed")?;
    let mut cnc = Cnc::of(&fx)?;
    // The conductor writes -1 into the ring buffer's heartbeat when it
    // closes; that field is 640 bytes into the 768-byte trailer that ends the
    // to-driver buffer.
    cnc.put(HEADER + cnc.length(0) - 128, &(-1_i64).to_le_bytes());
    let dir = cnc.save(&fx, "hostile-closed")?;
    let out = run(&[
        "health",
        "--aeron-dir",
        &dir,
        "--between",
        "0",
        "--format",
        "table",
    ])?;
    let text = String::from_utf8(out.stdout)?;
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.starts_with("ALARM\n"), "{text}");
    assert!(text.contains("driver gone"), "{text}");
    Ok(())
}

#[test]
fn an_error_log_entry_longer_than_the_log_is_noted_not_read() -> TestResult {
    let fx = Fixture::start("hostile-errors")?;
    for (name, length) in [("minus", -5), ("short", 3), ("past", i32::MAX)] {
        let mut cnc = Cnc::of(&fx)?;
        let at = cnc.errors();
        cnc.put(at, &length.to_le_bytes());
        cnc.put(at + 4, &1_i32.to_le_bytes());
        let dir = cnc.save(&fx, &format!("hostile-errors-{name}"))?;
        let out = run(&["snapshot", "--aeron-dir", &dir])?;
        assert_eq!(out.status.code(), Some(0), "{name}");
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(v["errors"], serde_json::json!([]), "{name}");
        assert!(
            v["notes"].to_string().contains("error log"),
            "{name}: {}",
            v["notes"]
        );
    }
    Ok(())
}

#[test]
fn a_short_error_log_length_field_is_reported() -> TestResult {
    let fx = Fixture::start("error-log-length-field")?;
    let mut cnc = Cnc::of(&fx)?;
    cnc.counters_only(0, 0);
    cnc.put(20, &3_i32.to_le_bytes());
    cnc.bytes.extend([0; 3]);
    let dir = cnc.save(&fx, "error-log-length-field")?;
    let snapshot = read(Path::new(&dir), 0)?;
    assert_eq!(snapshot.errors, []);
    assert!(
        snapshot
            .notes
            .iter()
            .any(|note| note.contains("error log") && note.contains("length field")),
        "{:?}",
        snapshot.notes
    );
    Ok(())
}

#[test]
fn a_counter_value_past_the_values_buffer_is_refused_not_read() -> TestResult {
    let fx = Fixture::start("hostile-values")?;
    let mut cnc = Cnc::of(&fx)?;
    // 4000 allocated records (512 bytes each) whose value slots the reader
    // visits, but no values buffer to hold them.
    cnc.counters_only(4000, 0);
    let dir = cnc.save(&fx, "hostile-values")?;
    refused(&["counters", "--aeron-dir", &dir], "counter values buffer")
}

#[test]
fn incomplete_counter_metadata_records_are_refused() -> TestResult {
    let fx = Fixture::start("counter-metadata-length")?;
    let mut cnc = Cnc::of(&fx)?;
    cnc.counters_only(1, 128);
    let at = cnc.record(1);
    cnc.bytes.insert(at, 0);
    cnc.put(12, &513_i32.to_le_bytes());
    let dir = cnc.save(&fx, "counter-metadata-length")?;
    refused(
        &["counters", "--aeron-dir", &dir],
        "whole number of records",
    )
}

#[test]
fn passive_counters_bound_validation_and_retention() -> TestResult {
    const LIMIT: usize = 8192;
    let fx = Fixture::start("counter-budget")?;
    let mut cnc = Cnc::of(&fx)?;
    cnc.counters_only(LIMIT + 1, (LIMIT + 1) * 128);
    let last = cnc.record(LIMIT);
    cnc.put(last + LABEL_LENGTH, &381_i32.to_le_bytes());
    let dir = cnc.save(&fx, "counter-budget")?;
    let snapshot = read(Path::new(&dir), 0)?;
    assert_eq!(snapshot.counters.len(), LIMIT);
    assert_eq!(snapshot.details.len(), LIMIT);
    assert!(
        snapshot
            .notes
            .iter()
            .any(|note| note.contains("partial counters"))
    );
    Ok(())
}

#[test]
fn a_values_buffer_one_byte_short_of_the_last_slot_is_refused() -> TestResult {
    let fx = Fixture::start("hostile-values-short")?;
    let mut cnc = Cnc::of(&fx)?;
    // The same 4000 records, but the values buffer is one byte short of the
    // last slot (`(id + 1) * 128 - 1`): the last record's value no longer
    // fits, so the read must be refused, not read past the buffer.
    cnc.counters_only(4000, 4000 * 128 - 1);
    let dir = cnc.save(&fx, "hostile-values-short")?;
    refused(&["counters", "--aeron-dir", &dir], "counter values buffer")
}

#[test]
fn a_counter_value_inside_a_sized_values_buffer_is_read() -> TestResult {
    let fx = Fixture::start("hostile-values-ok")?;
    let mut cnc = Cnc::of(&fx)?;
    // The same 4000 records, with a values buffer exactly wide enough for
    // the last one (`(id + 1) * 128`): the read must still work.
    cnc.counters_only(4000, 4000 * 128);
    let dir = cnc.save(&fx, "hostile-values-ok")?;
    let out = run(&["counters", "--aeron-dir", &dir])?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Every allocated record is one counter line on stdout (json in a pipe).
    let stdout = String::from_utf8(out.stdout)?;
    assert_eq!(
        stdout.lines().count(),
        4000,
        "expected one counter line per allocated record:\n{stdout}"
    );
    Ok(())
}

/// The passive read keeps every counter it walks, so the walk is bounded like
/// the error log's: a file that claims more counters than the limit (a
/// sample's allowance over the charge for a full label) is read to the limit
/// and says so, never held whole (a full 500 MiB values buffer would
/// otherwise outgrow the shipped pod's 256 MiB).
#[test]
fn a_counter_table_longer_than_the_walk_limit_is_cut_and_noted() -> TestResult {
    const LABEL_BYTES: usize = RECORD - LABEL;
    const COST: usize = ergo_aeron_tools::budget::COUNTER + 12 * LABEL_BYTES;
    const LIMIT: usize = ergo_aeron_tools::budget::SAMPLE / COST;
    let fx = Fixture::start("hostile-counter-walk")?;
    let mut cnc = Cnc::of(&fx)?;
    let fill = |cnc: &mut Cnc, records: usize| {
        cnc.counters_only(records, records * 128);
        for id in 0..records {
            let at = cnc.record(id);
            cnc.put(at + LABEL_LENGTH, &380_i32.to_le_bytes());
            cnc.put(at + LABEL, &[b'x'; LABEL_BYTES]);
        }
    };
    fill(&mut cnc, LIMIT + 1_000);
    let dir = cnc.save(&fx, "hostile-counter-walk")?;
    let snapshot = read(Path::new(&dir), common::driver::now_ms())?;
    assert_eq!(snapshot.counters.len(), LIMIT);
    assert_eq!(snapshot.details.len(), LIMIT);
    assert!(
        snapshot
            .notes
            .iter()
            .any(|n| n.contains("counter metadata")),
        "{:?}",
        snapshot.notes
    );
    // Exactly the limit is a whole table: nothing is cut, nothing noted.
    fill(&mut cnc, LIMIT);
    let dir = cnc.save(&fx, "hostile-counter-walk-whole")?;
    let snapshot = read(Path::new(&dir), common::driver::now_ms())?;
    assert_eq!(snapshot.counters.len(), LIMIT);
    assert!(snapshot.notes.is_empty(), "{:?}", snapshot.notes);
    Ok(())
}

#[test]
fn counter_blocks_keep_record_identity_and_allow_an_unused_boundary() -> TestResult {
    use ergo_aeron_tools::budget::{COUNTER, SAMPLE};

    const LABEL_BYTES: usize = RECORD - LABEL;
    const LIMIT: usize = SAMPLE / (COUNTER + 12 * LABEL_BYTES) + 1;
    let fx = Fixture::start("counter-block-identity")?;
    let mut cnc = Cnc::of(&fx)?;
    cnc.counters_only(LIMIT + 1, LIMIT * 128);
    // Use all but a few bytes of the sample allowance before the slot cap.
    // The next slot has no value, so its unused state must end the read.
    let mut label_room = SAMPLE - LIMIT * COUNTER;
    let label = [b'x'; LABEL_BYTES];
    for i in 0..LIMIT {
        let at = cnc.record(i);
        let bytes = (label_room / 12).min(label.len());
        label_room -= 12 * bytes;
        cnc.put(at + LABEL_LENGTH, &i32::try_from(bytes)?.to_le_bytes());
        cnc.put(at + LABEL, &label[..bytes]);
        cnc.put(at + 16, &u64::try_from(i)?.to_le_bytes());
    }
    assert!(label_room < COUNTER, "{label_room} bytes left");
    cnc.put(cnc.record(LIMIT), &0_i32.to_le_bytes());
    cnc.put(cnc.record(LIMIT) + LABEL_LENGTH, &i32::MAX.to_le_bytes());
    let dir = cnc.save(&fx, "counter-block-identity")?;
    let snapshot = read(Path::new(&dir), common::driver::now_ms())?;
    assert!(snapshot.notes.is_empty(), "{:?}", snapshot.notes);
    assert_eq!(snapshot.counters.len(), LIMIT);
    for (id, detail) in snapshot.details {
        assert_eq!(detail.key[..8], i64::from(id).to_le_bytes(), "counter {id}");
    }
    Ok(())
}

#[test]
fn a_loss_report_entry_longer_than_the_report_is_noted_not_read() -> TestResult {
    let fx = Fixture::start("hostile-loss")?;
    let cnc = Cnc::of(&fx)?;
    for (name, length) in [("minus", -5), ("past", i32::MAX)] {
        let dir = cnc.save(&fx, &format!("hostile-loss-{name}"))?;
        // One entry (observation count 1), then a channel length that lies.
        let mut report = vec![0_u8; 256];
        report[..8].copy_from_slice(&1_i64.to_le_bytes());
        report[40..44].copy_from_slice(&length.to_le_bytes());
        std::fs::write(Path::new(&dir).join("loss-report.dat"), report)?;
        let out = run(&["snapshot", "--aeron-dir", &dir])?;
        assert_eq!(out.status.code(), Some(0), "{name}");
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(v["losses"], serde_json::json!([]), "{name}");
        assert!(
            v["notes"].to_string().contains("loss report"),
            "{name}: {}",
            v["notes"]
        );
    }
    Ok(())
}
