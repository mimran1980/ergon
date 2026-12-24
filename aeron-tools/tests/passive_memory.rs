//! Measure the real passive CLI with populated and damaged driver files.
#![cfg(feature = "cli")]

mod common;

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::TestResult;

const CHANNEL: &[u8] = b"aeron:ipc";
const MIB: usize = 1 << 20;
const METADATA_AT: u64 = 128 + 776;

struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str) -> Result<Self, std::io::Error> {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("passive-memory-{case}-{}", std::process::id()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_nonpositive_cnc_liveness_timeout_is_a_read_error() -> TestResult {
    use ergo_aeron_tools::{Error, health::BUILT_CNC_VERSION, read};

    let scratch = Scratch::new("cnc-liveness")?;
    let dir = &scratch.0;
    let path = dir.join("cnc.dat");
    // A 128-byte header and an 8-byte ring with its 768-byte trailer.
    let mut bytes = [0; 128 + 776];
    bytes[..4].copy_from_slice(&BUILT_CNC_VERSION.to_le_bytes());
    bytes[4..8].copy_from_slice(&776_i32.to_le_bytes());
    bytes[24..32].copy_from_slice(&10_000_000_000_i64.to_le_bytes());
    bytes[776..784].copy_from_slice(&1_000_i64.to_le_bytes());
    std::fs::write(&path, bytes)?;
    assert_eq!(read(dir, 1_005)?.heartbeat_age_ms(), 5);

    for timeout_ns in [0_i64, -1] {
        bytes[24..32].copy_from_slice(&timeout_ns.to_le_bytes());
        std::fs::write(&path, bytes)?;
        let result = read(dir, 1_005);
        assert!(
            matches!(&result, Err(Error::Open { reason, .. }) if reason.contains("liveness timeout")),
            "expected a read error for {timeout_ns} ns, got {result:?}"
        );
    }
    Ok(())
}

/// The hostile text of a fixture's error log and loss report.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Text {
    /// Short entries only.
    Plain,
    /// Entries of 12 to 15 MiB of invalid UTF-8: far more than a sample may
    /// hold, so they are cut.
    Large,
    /// One entry of invalid UTF-8 in each report that fits the share the
    /// reports have (it grows to three times its bytes when decoded).
    Moderate,
}

/// Bytes of invalid UTF-8 in the [`Text::Moderate`] error and loss entry. An
/// entry is charged about ten times its bytes (decoded text, indexes), and
/// the loss report may use a quarter of the sample, so a 48th of the sample
/// fits with a margin whatever the ledger is.
const MODERATE: usize = ergo_aeron_tools::budget::SAMPLE / 48;

fn error_bytes(text: Text) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut errors = Vec::new();
    let mut error = |bytes: &[u8]| -> TestResult {
        let len = 24 + bytes.len();
        errors.extend(i32::try_from(len)?.to_le_bytes());
        errors.extend(1_i32.to_le_bytes());
        errors.extend([0; 16]);
        errors.extend(bytes);
        errors.resize(errors.len().next_multiple_of(8), 0);
        Ok(())
    };
    if text != Text::Moderate {
        error(&vec![b'x'; 8 << 10])?;
        for _ in 1..65_536 {
            error(b"clientId=1")?;
        }
    }
    match text {
        Text::Plain => {}
        Text::Large => {
            error(&vec![0xff; 12 * MIB])?;
            error(&vec![0xff; 15 * MIB])?;
        }
        Text::Moderate => error(&vec![0xff; MODERATE])?,
    }
    Ok(errors)
}

fn fixture(dir: &Path, counters: i32, text: Text) -> TestResult {
    let errors = error_bytes(text)?;
    let file = File::create(dir.join("cnc.dat"))?;
    let mut file = BufWriter::new(file);
    for n in [
        512_i32,
        776,
        0,
        counters * 512,
        counters * 128,
        i32::try_from(errors.len())?,
    ] {
        file.write_all(&n.to_le_bytes())?;
    }
    file.write_all(&10_000_000_000_i64.to_le_bytes())?;
    file.write_all(&[0; 96])?;
    // Keep this a live sample so the CLI renders the full report under test.
    let mut ring = [0; 776];
    ring[648..656].copy_from_slice(&ergo_aeron_tools::now_ms().to_le_bytes());
    file.write_all(&ring)?;
    for id in 0..counters {
        let mut record = [0; 512];
        record[..4].copy_from_slice(&1_i32.to_le_bytes());
        let (kind, label): (i32, &[u8]) = if id == 0 {
            (11, b"client-heartbeat: 1 name=fixture")
        } else {
            (4, b"subscriber position")
        };
        record[4..8].copy_from_slice(&kind.to_le_bytes());
        record[16..24].copy_from_slice(&i64::from(id.max(1)).to_le_bytes());
        record[24..28].copy_from_slice(&7_i32.to_le_bytes());
        record[28..32].copy_from_slice(&42_i32.to_le_bytes());
        record[32..36].copy_from_slice(&i32::try_from(CHANNEL.len())?.to_le_bytes());
        record[36..36 + CHANNEL.len()].copy_from_slice(CHANNEL);
        record[128..132].copy_from_slice(&i32::try_from(label.len())?.to_le_bytes());
        record[132..132 + label.len()].copy_from_slice(label);
        file.write_all(&record)?;
    }
    for id in 0..counters {
        let mut value = [0; 128];
        value[8..16].copy_from_slice(&i64::from(id.max(1)).to_le_bytes());
        value[16..24].copy_from_slice(&1_i64.to_le_bytes());
        file.write_all(&value)?;
    }
    file.write_all(&errors)?;
    file.flush()?;

    let mut loss = BufWriter::new(File::create(dir.join("loss-report.dat"))?);
    let mut entry = |source: &[u8]| -> TestResult {
        let mut header = [0; 60];
        header[..8].copy_from_slice(&1_i64.to_le_bytes());
        header[32..36].copy_from_slice(&7_i32.to_le_bytes());
        header[36..40].copy_from_slice(&42_i32.to_le_bytes());
        header[40..44].copy_from_slice(&i32::try_from(CHANNEL.len())?.to_le_bytes());
        header[44..44 + CHANNEL.len()].copy_from_slice(CHANNEL);
        header[56..].copy_from_slice(&i32::try_from(source.len())?.to_le_bytes());
        loss.write_all(&header)?;
        loss.write_all(source)?;
        let end = header.len() + source.len();
        loss.write_all(&[0; 64][..end.next_multiple_of(64) - end])?;
        Ok(())
    };
    match text {
        Text::Large => {
            // Two long rows measure decoded text independently of repeated
            // client enrichment.
            entry(&vec![0xff; 15 * MIB])?;
            entry(&vec![0xff; 15 * MIB])?;
        }
        Text::Moderate => entry(&vec![0xff; MODERATE])?,
        Text::Plain => {
            for _ in 0..1_100 {
                entry(b"source")?;
            }
        }
    }
    loss.flush()?;
    Ok(())
}

/// wait4 returns the child's getrusage high-water mark even for short peaks.
/// Darwin reports bytes and Linux reports KiB.
const MEASURE: &str = r"
import os, subprocess, sys
child = subprocess.Popen(sys.argv[1:], stdout=subprocess.DEVNULL)
_, status, usage = os.wait4(child.pid, 0)
child.returncode = os.waitstatus_to_exitcode(status)
print(usage.ru_maxrss * (1 if sys.platform == 'darwin' else 1024))
sys.exit(child.returncode)
";

#[test]
fn passive_cli_peak_rss_stays_within_budget() -> TestResult {
    const LIMIT: usize = ergo_aeron_tools::budget::PASSIVE;
    let scratch = Scratch::new("rss")?;
    let large = scratch.0.join("large");
    let dense = scratch.0.join("dense");
    let moderate = scratch.0.join("moderate");
    for (dir, counters, text) in [
        (&large, 34_000, Text::Large),
        (&dense, 1_024, Text::Plain),
        (&moderate, 100, Text::Moderate),
    ] {
        std::fs::create_dir(dir)?;
        fixture(dir, counters, text)?;
    }
    let mut peaks = Vec::new();
    for (tab, format, dir) in [
        ("snapshot", "json", &large),
        ("errors", "table", &dense),
        ("loss", "json", &dense),
        ("errors", "json", &moderate),
        ("loss", "table", &moderate),
    ] {
        let bin = common::ergo_aeron_tools();
        let mut measure = Command::new("python3");
        for (name, value) in bin.get_envs() {
            if let Some(value) = value {
                measure.env(name, value);
            } else {
                measure.env_remove(name);
            }
        }
        let output = measure
            .env("XDG_STATE_HOME", scratch.0.join("state"))
            .args(["-c", MEASURE])
            .arg(bin.get_program())
            .args(["--format", format, "--aeron-dir"])
            .arg(dir)
            .arg(tab)
            .output()?;
        assert!(
            output.status.success(),
            "{tab}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let peak: usize = std::str::from_utf8(&output.stdout)?.trim().parse()?;
        eprintln!("{tab}/{format}: {peak} bytes peak RSS");
        peaks.push((tab, format, peak));
    }
    assert!(
        peaks.iter().all(|(_, _, peak)| *peak < LIMIT),
        "RSS limit {LIMIT} bytes, measured {peaks:?}"
    );
    Ok(())
}

#[test]
fn damaged_report_lengths_preserve_the_prefix_and_report_partial_data() -> TestResult {
    let fixture_dir = Scratch::new("damage")?;
    let dir = &fixture_dir.0;
    fixture(dir, 1, Text::Plain)?;
    let cnc = OpenOptions::new().write(true).open(dir.join("cnc.dat"))?;
    let errors_at = METADATA_AT + 512 + 128;
    let first_error = 24_i32 + (8 << 10);
    let error_length = first_error + 24;
    cnc.set_len(errors_at + u64::try_from(error_length)?)?;
    cnc.write_all_at(&error_length.to_le_bytes(), 20)?;
    cnc.write_all_at(
        &i32::MAX.to_le_bytes(),
        errors_at + u64::try_from(first_error)?,
    )?;
    let loss = OpenOptions::new()
        .write(true)
        .open(dir.join("loss-report.dat"))?;
    loss.set_len(192)?;
    loss.write_all_at(&i32::MAX.to_le_bytes(), 128 + 40)?;
    drop((cnc, loss));

    let cli = |tab| {
        common::ergo_aeron_tools()
            .args(["--no-history", "--format", "json", "--aeron-dir"])
            .arg(dir)
            .arg(tab)
            .output()
    };
    let result = cli("snapshot")?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bundle: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    for key in ["errors", "losses"] {
        assert_eq!(bundle[key].as_array().map(Vec::len), Some(1), "{key}");
    }
    for name in ["error log", "loss report"] {
        let notes = bundle["notes"].to_string();
        assert!(
            notes.contains(&format!("partial data: cannot read the {name}")),
            "{notes}"
        );
    }
    let result = cli("errors")?;
    assert!(result.status.success());
    let lines: Vec<serde_json::Value> = std::str::from_utf8(&result.stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[1]["partial"], true);
    assert!(String::from_utf8_lossy(&result.stderr).contains("partial data"));
    Ok(())
}

#[test]
fn recording_lag_reports_a_partial_counter_sample() -> TestResult {
    use ergo_aeron_tools::archive::RECORDING_POSITION_TYPE;
    use ergo_aeron_tools::budget::{COUNTER, SAMPLE};

    let scratch = Scratch::new("recording-lag-cut")?;
    let dir = &scratch.0;
    let counters = i32::try_from(SAMPLE / COUNTER + 1)?;
    fixture(dir, counters, Text::Moderate)?;
    let cnc = OpenOptions::new().write(true).open(dir.join("cnc.dat"))?;
    // One recording position inside the sample, one beyond its upper bound.
    for (id, slot) in [0, u64::try_from(counters - 1)?].into_iter().enumerate() {
        let at = METADATA_AT + slot * 512;
        let label = format!("rec-pos: {id} 7 42 aeron:ipc - archiveId=1");
        cnc.write_all_at(&RECORDING_POSITION_TYPE.to_le_bytes(), at + 4)?;
        cnc.write_all_at(&i32::try_from(label.len())?.to_le_bytes(), at + 128)?;
        cnc.write_all_at(label.as_bytes(), at + 132)?;
    }
    drop(cnc);

    let output = common::ergo_aeron_tools()
        .args(["--no-history", "--format", "json", "--aeron-dir"])
        .arg(dir)
        .arg("recording-lag")
        .output()?;
    let row: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(row["recording_id"], 0);
    let stderr = std::str::from_utf8(&output.stderr)?;
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("partial data: counter metadata"),
        "{stderr}"
    );
    Ok(())
}

/// A driver directory of `counters` records, the second a publication limit
/// and the third the publication position of stream 42, the rest subscriber
/// positions of that stream (the first `subscribers` of them; the others are
/// system counters of type 0); the record at `stop` (when given) is unused.
/// Returns the scratch directory and the open `cnc.dat`.
fn ipc_fixture(
    case: &str,
    counters: i32,
    stop: Option<u64>,
    subscribers: u64,
) -> Result<(Scratch, File), Box<dyn std::error::Error>> {
    let fixture_dir = Scratch::new(case)?;
    let dir = &fixture_dir.0;
    fixture(dir, counters, Text::Plain)?;
    let cnc = OpenOptions::new().write(true).open(dir.join("cnc.dat"))?;
    cnc.write_all_at(&12_i32.to_le_bytes(), METADATA_AT + 512 + 4)?;
    cnc.write_all_at(&1_i32.to_le_bytes(), METADATA_AT + 2 * 512 + 4)?;
    cnc.write_all_at(&1_i64.to_le_bytes(), METADATA_AT + 2 * 512 + 16)?;
    for id in (3 + subscribers)..u64::try_from(counters)? {
        cnc.write_all_at(&0_i32.to_le_bytes(), METADATA_AT + id * 512 + 4)?;
    }
    let values = METADATA_AT + u64::try_from(counters)? * 512;
    for id in 3..(3 + subscribers).min(u64::try_from(counters)?) {
        cnc.write_all_at(&1_i64.to_le_bytes(), values + id * 128 + 24)?;
    }
    if let Some(stop) = stop {
        cnc.write_all_at(&0_i32.to_le_bytes(), METADATA_AT + stop * 512)?;
    }
    std::fs::create_dir(dir.join("publications"))?;
    ipc_log(&dir.join("publications/1.logbuffer"), 65_536)?;
    Ok((fixture_dir, cnc))
}

/// A log of three empty terms of `term` bytes (a sparse file) and its metadata.
fn ipc_log(path: &Path, term: i32) -> TestResult {
    let meta = 3 * u64::try_from(term)?;
    let log = File::create(path)?;
    log.set_len(meta + 4096)?;
    log.write_all_at(&1_i64.to_le_bytes(), meta + 256)?;
    log.write_all_at(&1408_i32.to_le_bytes(), meta + 272)?;
    log.write_all_at(&term.to_le_bytes(), meta + 276)?;
    log.write_all_at(&4096_i32.to_le_bytes(), meta + 280)?;
    // The publication window, half the term.
    log.write_all_at(&(term / 2).to_le_bytes(), meta + 284)?;
    Ok(())
}

#[test]
fn log_of_a_live_stream_stops_at_its_scan_budget_and_says_where() -> TestResult {
    const TERM: i32 = 64 << 20;
    let (fixture_dir, _cnc) = ipc_fixture("ipc-log", 4, None, 1)?;
    let dir = &fixture_dir.0;
    let log = dir.join("publications/1.logbuffer");
    ipc_log(&log, TERM)?;
    let live = common::ergo_aeron_tools()
        .args(["--no-history", "--format", "json", "--aeron-dir"])
        .arg(dir)
        .args(["log", "--stream", "42", "--scan-over-zeroes"])
        .output()?;
    assert!(
        live.status.success(),
        "{}",
        String::from_utf8_lossy(&live.stderr)
    );
    let stdout = std::str::from_utf8(&live.stdout)?;
    let last: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap_or(""))?;
    assert_eq!(last["partial"], true, "{stdout}");
    assert!(last["notes"].to_string().contains("log scan"), "{last}");
    assert!(stdout.contains("log scan reached"), "the frame says where");
    // A file named on the command line is not a live system: whole.
    let file = common::ergo_aeron_tools()
        .args(["--format", "json", "log", "--file"])
        .arg(&log)
        .arg("--scan-over-zeroes")
        .output()?;
    assert!(file.status.success());
    assert!(!String::from_utf8_lossy(&file.stdout).contains("partial"));
    Ok(())
}

/// Write messages of `sizes` bytes into term 0 of the log of [`ipc_fixture`]
/// (term `term`), fragmented at its 1,408-byte MTU, and move the publication
/// position and limit counters to match. `counters` is the fixture's.
fn ipc_messages(
    dir: &Path,
    cnc: &File,
    (counters, term): (i32, u64),
    sizes: &[usize],
) -> TestResult {
    const PAYLOAD: usize = 1408 - 32;
    let log = OpenOptions::new()
        .write(true)
        .open(dir.join("publications/1.logbuffer"))?;
    let mut at = 0_u64;
    for &size in sizes {
        let mut frames = Vec::new();
        let mut left = size;
        while left > 0 {
            let part = left.min(PAYLOAD);
            let flags = match (left == size, left == part) {
                (true, true) => 0xC0,
                (true, false) => 0x80,
                (false, true) => 0x40,
                (false, false) => 0,
            };
            let start = frames.len();
            frames.extend(i32::try_from(32 + part)?.to_le_bytes());
            frames.extend([0, flags]);
            frames.extend(1_u16.to_le_bytes());
            frames.extend(i32::try_from(at + u64::try_from(start)?)?.to_le_bytes());
            frames.extend(7_i32.to_le_bytes());
            frames.extend(42_i32.to_le_bytes());
            frames.extend([0; 12]);
            frames.resize(frames.len() + part, 0x5A);
            frames.resize(start + (32 + part).next_multiple_of(32), 0);
            left -= part;
        }
        log.write_all_at(&frames, at)?;
        at += u64::try_from(frames.len())?;
    }
    assert!(at < term / 2, "the messages fit the retained half term");
    log.write_all_at(&i64::try_from(at)?.to_le_bytes(), 3 * term)?;
    let values = METADATA_AT + u64::try_from(counters)? * 512;
    // Counter 1 is the publication position (type 12), counter 2 its limit:
    // the window past a subscriber that has read nothing (position 0).
    cnc.write_all_at(&i64::try_from(at)?.to_le_bytes(), values + 128)?;
    cnc.write_all_at(&i64::try_from(term / 2)?.to_le_bytes(), values + 2 * 128)?;
    Ok(())
}

/// Messages the tap holds (three of them close to the 2 MiB bound), then two
/// it must cut for being above it.
const TAP_MESSAGES: [usize; 6] = [1_900_000, 3 << 20, 1_900_000, 3 << 20, 1_900_000, 1_000];

/// The peak RSS of `command`, which runs under [`MEASURE`].
fn peak_rss(command: &Command, state: &Path) -> Result<usize, Box<dyn std::error::Error>> {
    let mut measure = Command::new("python3");
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => measure.env(name, value),
            None => measure.env_remove(name),
        };
    }
    let output = measure
        .env("XDG_STATE_HOME", state)
        .args(["-c", MEASURE])
        .arg(command.get_program())
        .args(command.get_args())
        .output()?;
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(std::str::from_utf8(&output.stdout)?.trim().parse()?)
}

/// The worst case the monitor holds, in this process: the largest sample live,
/// paused and incoming, and the tap's feed of near-limit and oversize messages
/// drawn on every tab. Run under [`peak_rss`] by the test below.
#[cfg(feature = "tui")]
fn tui_and_tap_worker(snapshots: &Path, tap_dir: &Path) -> TestResult {
    use ergo_aeron_tools::tap::{Feed, Start, Tap};
    use ergo_aeron_tools::tui::draw;
    use ergo_aeron_tools::{Action, Key, Monitor, TABS};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::time::{Duration, Instant};

    let mut screen = Terminal::new(TestBackend::new(240, 80))?;
    let mut m = Monitor::new(common::BUILT);
    let mut show = |m: &Monitor| -> TestResult {
        screen.draw(|f| {
            draw(f, &m.screen());
        })?;
        Ok(())
    };
    for taken in 0..3 {
        m.update(ergo_aeron_tools::read(snapshots, taken)?);
        show(&m)?;
    }
    let tap_snapshot = ergo_aeron_tools::read(tap_dir, 0)?;
    let tap = Tap::open(tap_dir, &tap_snapshot, 42, Some(7), Start::Retained)?;
    m.tapped(tap.label().to_owned());
    let feed = Feed::spawn(tap);
    // A message is held, cut for its size, or dropped by the feed when this
    // thread (a slow screen) lets its queue fill; a drop is reported with the
    // next batch, so the loop runs a little past the last cut message.
    let (mut held, mut oversize) = (0, 0);
    let mut settle = None;
    let until = Instant::now() + Duration::from_secs(10);
    while settle.is_none_or(|at| Instant::now() < at) && Instant::now() < until {
        for batch in feed.drain() {
            let batch = batch?;
            held += batch.messages.len();
            oversize += batch.oversize;
            m.take(batch, common::driver::now_ms());
        }
        if oversize == 2 && settle.is_none() {
            settle = Some(Instant::now() + Duration::from_millis(500));
        }
        show(&m)?;
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(oversize, 2, "both messages above the bound were cut");
    assert!(held > 0, "the feed handed over a message");
    m.apply(Action::Pause);
    for taken in 3..6 {
        m.update(ergo_aeron_tools::read(snapshots, taken)?);
        show(&m)?;
    }
    for _ in TABS {
        m.key(Key::Tab);
        show(&m)?;
    }
    m.apply(Action::Pause);
    show(&m)
}

/// An archive directory whose catalogue holds `entries` recordings of long
/// channels (the Archive dir tab shows at most 100,000).
fn archive_catalogue(dir: &Path, entries: u32) -> TestResult {
    let mut file = BufWriter::new(File::create(dir.join("archive.catalog"))?);
    let mut header = [0_u8; 32];
    header[0..4].copy_from_slice(&((3_i32 << 16) | (1 << 8)).to_le_bytes());
    header[4..8].copy_from_slice(&32_i32.to_le_bytes());
    header[16..20].copy_from_slice(&64_i32.to_le_bytes());
    file.write_all(&header)?;
    for id in 0..entries {
        let channel = format!(
            "aeron:udp?endpoint=host-{id}.example.internal:40123|alias=recording-{id}|term-length=16m"
        );
        let mut d = vec![0_u8; 80];
        d[16..24].copy_from_slice(&i64::from(id).to_le_bytes());
        d[48..56].copy_from_slice(&(-1_i64).to_le_bytes());
        d[60..64].copy_from_slice(&65536_i32.to_le_bytes());
        d[64..68].copy_from_slice(&65536_i32.to_le_bytes());
        d[76..80].copy_from_slice(&7_i32.to_le_bytes());
        for text in [channel.as_str(), channel.as_str(), "aeron:ipc"] {
            d.extend(u32::try_from(text.len())?.to_le_bytes());
            d.extend(text.as_bytes());
        }
        let mut entry = vec![0_u8; 32];
        entry[0..4].copy_from_slice(&i32::try_from(d.len())?.to_le_bytes());
        entry[4..8].copy_from_slice(&1_i32.to_le_bytes());
        entry.extend(d);
        entry.resize(entry.len().next_multiple_of(64), 0);
        file.write_all(&entry)?;
    }
    Ok(file.flush()?)
}

/// The Archive dir tab on a catalogue of 100,000 recordings, with a requested
/// interval of 50 ms: the tables the reader builds, queues and the monitor draws.
#[cfg(feature = "tui")]
fn archive_dir_worker(dir: &Path) -> TestResult {
    use ergo_aeron_tools::archive::ArchiveFeed;
    use ergo_aeron_tools::tui::draw;
    use ergo_aeron_tools::{Monitor, Tab};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::time::{Duration, Instant};

    let mut screen = Terminal::new(TestBackend::new(240, 80))?;
    let mut m = Monitor::new(common::BUILT).with_archive_tabs(&[Tab::ArchiveDir]);
    assert!(m.select_named("archive-dir"));
    let feed = ArchiveFeed::start(dir, None, Some(dir), Duration::from_millis(50));
    let (mut tables, until) = (0, Instant::now() + Duration::from_secs(8));
    while tables < 6 && Instant::now() < until {
        if let Some(update) = feed.take_update() {
            tables += 1;
            m.take_archive_with_notes(update);
            screen.draw(|f| {
                draw(f, &m.screen());
            })?;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(tables >= 2, "the reader sent {tables} tables");
    let partial = m.screen().partial;
    assert!(
        partial.iter().any(|p| p.contains("archive entries")),
        "the cut is shown: {partial:?}"
    );
    Ok(())
}

#[cfg(feature = "tui")]
#[test]
fn archive_dir_tab_peak_rss_stays_within_budget() -> TestResult {
    const LIMIT: usize = ergo_aeron_tools::budget::PASSIVE;
    let scratch = Scratch::new("rss-archive")?;
    archive_catalogue(&scratch.0, 100_000)?;
    let mut worker = Command::new(std::env::current_exe()?);
    worker
        .args(["rss_worker", "--exact", "--nocapture"])
        .env("ERGO_RSS_ARCHIVE", &scratch.0);
    let peak = peak_rss(&worker, &scratch.0.join("state"))?;
    eprintln!("archive-dir tab: {peak} bytes peak RSS");
    assert!(peak < LIMIT, "RSS limit {LIMIT} bytes, measured {peak}");
    Ok(())
}

/// Not a test of its own: [`tui_and_tap_peak_rss_stays_within_budget`] runs
/// this binary again on it, so the worst case has a process of its own to
/// measure.
#[test]
fn rss_worker() -> TestResult {
    #[cfg(feature = "tui")]
    if let Some(dir) = std::env::var_os("ERGO_RSS_ARCHIVE") {
        return archive_dir_worker(Path::new(&dir));
    }
    #[cfg(feature = "tui")]
    if let (Some(snapshots), Some(tap_dir)) = (
        std::env::var_os("ERGO_RSS_SNAPSHOTS"),
        std::env::var_os("ERGO_RSS_TAP"),
    ) {
        return tui_and_tap_worker(Path::new(&snapshots), Path::new(&tap_dir));
    }
    Ok(())
}

#[test]
fn tui_and_tap_peak_rss_stays_within_budget() -> TestResult {
    const LIMIT: usize = ergo_aeron_tools::budget::PASSIVE;
    const TERM: i32 = 64 << 20;
    let scratch = Scratch::new("rss-tui")?;
    let large = scratch.0.join("large");
    std::fs::create_dir(&large)?;
    fixture(&large, 34_000, Text::Large)?;
    let (tap_dir, cnc) = ipc_fixture("rss-tap", 4, None, 1)?;
    ipc_log(&tap_dir.0.join("publications/1.logbuffer"), TERM)?;
    ipc_messages(&tap_dir.0, &cnc, (4, u64::try_from(TERM)?), &TAP_MESSAGES)?;
    let mut peaks = Vec::new();
    let mut messages = common::ergo_aeron_tools();
    messages
        .args(["--no-history", "--format", "json", "--aeron-dir"])
        .arg(&tap_dir.0)
        .args(["messages", "--stream", "42"]);
    peaks.push(("messages", peak_rss(&messages, &scratch.0.join("state"))?));
    #[cfg(feature = "tui")]
    {
        let mut worker = Command::new(std::env::current_exe()?);
        worker
            .args(["rss_worker", "--exact", "--nocapture"])
            .env("ERGO_RSS_SNAPSHOTS", &large)
            .env("ERGO_RSS_TAP", &tap_dir.0);
        peaks.push(("tui", peak_rss(&worker, &scratch.0.join("state"))?));
    }
    for (name, peak) in &peaks {
        eprintln!("{name}: {peak} bytes peak RSS");
    }
    assert!(
        peaks.iter().all(|(_, peak)| *peak < LIMIT),
        "RSS limit {LIMIT} bytes, measured {peaks:?}"
    );
    Ok(())
}

#[test]
fn a_hostile_error_and_loss_entry_that_fits_is_read_whole_and_decoded() -> TestResult {
    let fixture_dir = Scratch::new("moderate")?;
    let dir = &fixture_dir.0;
    fixture(dir, 100, Text::Moderate)?;
    let snapshot = ergo_aeron_tools::read(dir, 0)?;
    assert!(snapshot.notes.is_empty(), "{:?}", snapshot.notes);
    assert_eq!(snapshot.errors.len(), 1);
    assert_eq!(snapshot.losses.len(), 1);
    let replacement = "\u{fffd}".repeat(MODERATE);
    assert_eq!(snapshot.errors[0].message, replacement);
    assert_eq!(snapshot.losses[0].source, replacement);
    Ok(())
}

#[test]
fn a_driver_with_many_counters_still_has_its_error_log_read() -> TestResult {
    let fixture_dir = Scratch::new("many-counters")?;
    let dir = &fixture_dir.0;
    // Past what a sample can hold of counters: they are cut, the error log is not.
    fixture(dir, 20_000, Text::Plain)?;
    let snapshot = ergo_aeron_tools::read(dir, 0)?;
    let notes = snapshot.notes.join("; ");
    assert!(notes.contains("counter metadata"), "{notes}");
    assert!(
        snapshot.errors.len() > 1_000,
        "{} errors, notes: {notes}",
        snapshot.errors.len()
    );
    Ok(())
}

#[test]
fn dense_errors_leave_room_for_loss_json() -> TestResult {
    let scratch = Scratch::new("dense-loss")?;
    fixture(&scratch.0, 1_024, Text::Plain)?;
    let out = common::ergo_aeron_tools()
        .args(["--no-history", "--format", "json", "--aeron-dir"])
        .arg(&scratch.0)
        .arg("loss")
        .output()?;
    assert!(out.status.success());
    let rows = std::str::from_utf8(&out.stdout)?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        rows.iter().filter(|r| r["source"] == "source").count(),
        1_100
    );
    Ok(())
}

#[test]
fn archive_tab_bounds_disk_catalogue_walk() -> TestResult {
    use ergo_aeron_tools::archive_dir::dir_tab;

    let scratch = Scratch::new("archive-walk")?;
    archive_catalogue(&scratch.0, 100_000)?;
    let mut file = OpenOptions::new()
        .append(true)
        .open(scratch.0.join("archive.catalog"))?;
    // The bounded refresh should never reach this invalid entry.
    file.write_all(&1_i32.to_le_bytes())?;
    file.write_all(&[0; 60])?;
    let (table, status, disk) = dir_tab(&scratch.0, None, 1);
    assert!(disk.is_some(), "{status}");
    assert_eq!(
        table
            .rows
            .first()
            .and_then(|row| row.first())
            .map(String::as_str),
        Some("0")
    );
    assert!(status.contains("partial data"), "{status}");
    Ok(())
}

#[test]
fn ipc_tap_scans_a_driver_file_of_ten_thousand_counters() -> TestResult {
    use ergo_aeron_tools::tap::{Start, Tap};

    let (fixture_dir, _cnc) = ipc_fixture("ipc-wide", 10_000, None, 3)?;
    let dir = &fixture_dir.0;
    let snapshot = ergo_aeron_tools::read(dir, 0)?;
    let mut tap = Tap::open(dir, &snapshot, 42, Some(7), Start::Live)?;
    // The scan reads the records a block at a time, not one by one: the
    // work of a scan is its length over the block, whatever the records hold.
    assert!(
        tap.file_reads() < 1_000,
        "{} reads to open on 10,000 records",
        tap.file_reads()
    );
    std::thread::sleep(std::time::Duration::from_secs(1));
    tap.poll(4096)?;
    assert!(
        tap.file_reads() < 1_500,
        "{} reads after a re-scan",
        tap.file_reads()
    );
    Ok(())
}

#[test]
fn ipc_tap_stops_when_a_stream_has_too_many_subscribers() -> TestResult {
    use ergo_aeron_tools::tap::{Start, Tap, TapError};

    // Each poll reads every subscriber position, so the tap keeps a few
    // hundred at most, however many fit the file.
    let (fixture_dir, _cnc) = ipc_fixture("ipc-many", 1_003, None, 1_000)?;
    let dir = &fixture_dir.0;
    let snapshot = ergo_aeron_tools::read(dir, 0)?;
    let opened = Tap::open(dir, &snapshot, 42, Some(7), Start::Live);
    assert!(matches!(opened.err(), Some(TapError::PartialIpcScan)));
    Ok(())
}

#[test]
fn an_idle_ipc_poll_costs_one_read_per_subscriber() -> TestResult {
    use ergo_aeron_tools::tap::{Start, Tap};

    // The most subscribers the tap keeps, less one. Each poll reads each
    // position with its ids in a single read. An idle poll has no frames to
    // check against a second read of the floor.
    let (fixture_dir, _cnc) = ipc_fixture("ipc-idle", 258, None, 255)?;
    let dir = &fixture_dir.0;
    let snapshot = ergo_aeron_tools::read(dir, 0)?;
    let mut tap = Tap::open(dir, &snapshot, 42, Some(7), Start::Live)?;
    tap.poll(4096)?;
    let before = tap.file_reads();
    tap.poll(4096)?;
    let idle = tap.file_reads() - before;
    assert!(
        idle <= 300,
        "{idle} reads for an idle poll with 255 subscribers"
    );
    Ok(())
}

#[test]
fn ipc_tap_stops_when_the_subscriber_scan_is_partial() -> TestResult {
    use ergo_aeron_tools::tap::{Start, Tap, TapError};

    // A scan stops at a fixed number of records: 70,000 hold more than that
    // once the unused record at 1,000 is filled.
    let (fixture_dir, cnc) = ipc_fixture("ipc", 70_000, Some(1_000), 3)?;
    let dir = &fixture_dir.0;
    let last = METADATA_AT + 1_000 * 512;

    let snapshot = ergo_aeron_tools::read(dir, 0)?;
    let mut tap = Tap::open(dir, &snapshot, 42, Some(7), Start::Live)?;
    cnc.write_all_at(&1_i32.to_le_bytes(), last)?;
    let result = common::ergo_aeron_tools()
        .args(["--no-history", "--format", "json", "--aeron-dir"])
        .arg(dir)
        .args(["messages", "--stream", "42"])
        .output()?;
    assert_eq!(
        result.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    // The file is also too large to snapshot, which is noted first.
    let stdout = std::str::from_utf8(&result.stdout)?;
    let note: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap_or(""))?;
    assert_eq!(note["partial"], true);
    assert!(note["notes"].to_string().contains("safe IPC read floor"));
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert!(matches!(tap.poll(4096), Err(TapError::PartialIpcScan)));
    cnc.write_all_at(&0_i32.to_le_bytes(), last)?;
    assert!(matches!(tap.poll(4096), Err(TapError::PartialIpcScan)));
    Ok(())
}
