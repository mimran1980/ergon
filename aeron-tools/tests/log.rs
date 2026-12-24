//! The log inspector (`LogInspector` parity, spec 8.1 and 8.5): `ergo-aeron-tools
//! log` prints a stream's log metadata and frames, read from its log file
//! with no client. Checked on a live driver's log (which pins the metadata
//! offsets), on hand-built log files, and on files that lie about their own
//! lengths, run through the binary so a crash shows as a status.

#![cfg(feature = "cli")]

mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::{Action, Built, Monitor, TABS, Tab, read};
use serde_json::Value;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
fn run(args: &[&str]) -> Result<std::process::Output, std::io::Error> {
    common::ergo_aeron_tools().args(args).output()
}

fn car() -> Result<Vec<u8>, std::io::Error> {
    std::fs::read(format!("{ROOT}/../sbe/inspect/tests/book/car.bin"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02X}");
        s
    })
}

/// The JSON lines `log` printed: the metadata object, then the frames.
fn lines(out: &std::process::Output) -> Result<(Value, Vec<Value>), Box<dyn std::error::Error>> {
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout.clone())?;
    let mut values = text
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter();
    let meta = values.next().ok_or("no output")?;
    let meta = meta
        .get("metadata")
        .cloned()
        .ok_or("first line is not the metadata")?;
    let frames = values
        .map(|v| v.get("frame").cloned().ok_or("a later line is not a frame"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((meta, frames))
}

/// A driver with an IPC stream of `n` car messages, held by a subscriber
/// that never polls. Fields drop in order.
struct CarStream {
    _p: ergo_aeron::AeronPublication,
    _sub: ergo_aeron::AeronSubscription,
    _aeron: ergo_aeron::Aeron,
    _ctx: ergo_aeron::AeronContext,
    fx: Fixture,
}

fn car_stream(name: &str, stream: i32, n: usize) -> Result<CarStream, Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let sub = aeron.add_subscription(uri, stream, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, stream, Duration::from_secs(5))?;
    let car = car()?;
    let until = Instant::now() + Duration::from_secs(5);
    let mut sent = 0;
    while sent < n && Instant::now() < until {
        if p.offer(&car).is_ok() {
            sent += 1;
        }
    }
    let want = 160 * i64::try_from(n)?;
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= want)
    })?;
    Ok(CarStream {
        _p: p,
        _sub: sub,
        _aeron: aeron,
        _ctx: ctx,
        fx,
    })
}

#[test]
fn t18_log_prints_a_live_streams_metadata_and_frames() -> TestResult {
    let stream = car_stream("log-live", 3101, 3)?;
    let dir = stream.fx.dir.display().to_string();
    let s = read(&stream.fx.dir, 0)?;
    let publisher = s
        .counters
        .iter()
        .find(|c| c.type_id == 12 && c.stream.as_ref().is_some_and(|k| k.stream_id == 3101))
        .ok_or("no publisher position")?;
    let key = publisher.stream.clone().ok_or("no key")?;
    let out = run(&[
        "log",
        "--aeron-dir",
        &dir,
        "--stream",
        "3101",
        "--format",
        "json",
    ])?;
    let (meta, frames) = lines(&out)?;
    let log = stream
        .fx
        .dir
        .join("publications")
        .join(format!("{}.logbuffer", key.registration_id));
    assert_eq!(meta["log"], log.display().to_string());
    assert_eq!(meta["term_length"], 65536);
    assert_eq!(meta["page_size"], 4096);
    assert_eq!(meta["correlation_id"], key.registration_id);
    assert_eq!(meta["term_count"], 0);
    assert_eq!(meta["active_index"], 0);
    assert_eq!(meta["eos_position"], i64::MAX);
    let mtu = meta["mtu"].as_i64().ok_or("mtu")?;
    assert!((32..=65_504).contains(&mtu), "{mtu}");
    let initial = meta["initial_term_id"].as_i64().ok_or("initial term id")?;
    let header = &meta["default_header"];
    assert_eq!(header["session_id"], key.session_id);
    assert_eq!(header["stream_id"], 3101);
    assert_eq!(header["type"], 1);
    let tails = meta["tails"].as_array().ok_or("tails")?;
    assert_eq!(tails.len(), 3);
    assert_eq!(tails[0]["term_id"], initial);
    assert_eq!(tails[0]["term_offset"], 480);
    assert_eq!(tails[0]["position"], publisher.value);
    // The three cars, then the first zero frame ends term 0; terms 1 and 2
    // have never been written.
    let car = car()?;
    let data: Vec<&Value> = frames.iter().filter(|f| f["index"] == 0).collect();
    assert_eq!(data.len(), 4, "{frames:?}");
    for (i, f) in data.iter().take(3).enumerate() {
        assert_eq!(f["offset"], 160 * i);
        assert_eq!(f["frame_length"], 140);
        assert_eq!(f["flags"], "11000000");
        assert_eq!(f["type"], 1);
        assert_eq!(f["term_offset"], 160 * i);
        assert_eq!(f["session_id"], key.session_id);
        assert_eq!(f["stream_id"], 3101);
        assert_eq!(f["term_id"], initial);
        assert_eq!(f["payload"], hex(&car));
        assert_eq!(f["note"], Value::Null);
    }
    assert_eq!(data[3]["offset"], 480);
    assert_eq!(data[3]["frame_length"], 0);
    assert!(
        data[3]["note"].as_str().is_some_and(|n| n.contains("end")),
        "{:?}",
        data[3]
    );
    for index in [1, 2] {
        let term: Vec<&Value> = frames.iter().filter(|f| f["index"] == index).collect();
        assert_eq!(term.len(), 1, "{term:?}");
        assert_eq!(term[0]["offset"], 0);
    }
    // The same file read with no driver gives the same frames.
    let copy = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-log-copy.logbuffer");
    std::fs::copy(&log, &copy)?;
    let path = copy.display().to_string();
    let (offline, offline_frames) = lines(&run(&["log", "--file", &path, "--format", "json"])?)?;
    assert_eq!(offline["log"], path);
    assert_eq!(offline["tails"], meta["tails"]);
    assert_eq!(offline_frames, frames);
    // The table form has the metadata, the tails and a frames table.
    let table = run(&["log", "--file", &path, "--format", "table"])?;
    assert_eq!(table.status.code(), Some(0));
    let text = String::from_utf8(table.stdout)?;
    assert!(text.contains("term length"), "{text}");
    assert!(text.contains(&hex(&car)), "{text}");
    assert!(text.contains("11000000"), "{text}");
    Ok(())
}

#[test]
fn the_streams_detail_shows_its_log_metadata() -> TestResult {
    let stream = car_stream("log-detail", 3102, 1)?;
    let mut monitor = Monitor::new(Built::linked());
    monitor.update(read(&stream.fx.dir, ergo_aeron_tools::now_ms())?);
    let streams = TABS
        .iter()
        .position(|t| t.tab == Tab::Streams)
        .ok_or("no tab")?;
    monitor.apply(Action::SelectTab(streams));
    monitor.apply(Action::Open);
    let detail = monitor.screen().detail.ok_or("no detail")?;
    let get = |k: &str| {
        detail
            .iter()
            .find(|(name, _)| name == k)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(get("term length").as_deref(), Some("65536"), "{detail:?}");
    assert!(
        get("log").is_some_and(|p| p.ends_with(".logbuffer")),
        "{detail:?}"
    );
    assert!(get("tail 0").is_some(), "{detail:?}");
    // Drawn, the log part fits the pane on a small terminal and a wide one.
    #[cfg(feature = "tui")]
    for (width, height) in [(80, 24), (200, 50)] {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))?;
        terminal.draw(|f| {
            ergo_aeron_tools::tui::draw(f, &monitor.screen());
        })?;
        let buffer = terminal.backend().buffer();
        let text: String = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        assert!(
            text.contains("term length: 65536"),
            "{width}x{height}:\n{text}"
        );
        assert!(text.contains("tail 2:"), "{width}x{height}:\n{text}");
    }
    Ok(())
}

/// Bytes of a log file of three `term`-byte terms with its metadata, as
/// `aeron_logbuffer_metadata_t` lays it out (packed to 4).
struct LogFile {
    bytes: Vec<u8>,
    term: usize,
}

const META: usize = 4096;

impl LogFile {
    fn new(term: usize, initial_term_id: i32) -> Self {
        let mut f = Self {
            bytes: vec![0; 3 * term + META],
            term,
        };
        let m = 3 * term;
        f.put(m + 256, &77_i64.to_le_bytes()); // correlation id
        f.put(m + 264, &initial_term_id.to_le_bytes());
        f.put(m + 268, &32_i32.to_le_bytes()); // default header length
        f.put(m + 272, &1408_i32.to_le_bytes()); // MTU
        f.put(m + 276, &i32::try_from(term).unwrap_or(0).to_le_bytes());
        f.put(m + 280, &4096_i32.to_le_bytes()); // page size
        f.put(
            m + 284,
            &(i32::try_from(term).unwrap_or(0) / 2).to_le_bytes(),
        );
        f.put(m + 128, &i64::MAX.to_le_bytes()); // end of stream
        f.put(m + 136, &1_i32.to_le_bytes()); // connected
        f.tail(0, initial_term_id, 0);
        f
    }

    fn put(&mut self, at: usize, b: &[u8]) {
        self.bytes[at..at + b.len()].copy_from_slice(b);
    }

    fn tail(&mut self, index: usize, term_id: i32, offset: u32) {
        let raw = (i64::from(term_id) << 32) | i64::from(offset);
        let at = 3 * self.term + 8 * index;
        self.put(at, &raw.to_le_bytes());
    }

    /// A frame header and payload at `offset` of term `index`.
    fn frame(&mut self, index: usize, offset: usize, length: i32, flags: u8, payload: &[u8]) {
        let at = index * self.term + offset;
        self.put(at, &length.to_le_bytes());
        self.put(at + 5, &[flags]);
        self.put(at + 6, &1_u16.to_le_bytes());
        self.put(at + 8, &i32::try_from(offset).unwrap_or(0).to_le_bytes());
        self.put(at + 12, &9_i32.to_le_bytes());
        self.put(at + 16, &1001_i32.to_le_bytes());
        self.put(at + 24, &5_i64.to_le_bytes());
        self.put(at + 32, payload);
    }

    fn write(&self, name: &str) -> Result<String, std::io::Error> {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("aeron-tools-{name}.logbuffer"));
        std::fs::write(&path, &self.bytes)?;
        Ok(path.display().to_string())
    }
}

fn log_json(path: &str, extra: &[&str]) -> Result<(Value, Vec<Value>), Box<dyn std::error::Error>> {
    let mut args = vec!["log", "--file", path, "--format", "json"];
    args.extend(extra);
    lines(&run(&args)?)
}

#[test]
fn log_budget_bounds_reads_and_finishes_buffered_frames() -> TestResult {
    use ergo_aeron_tools::log::{Log, Options};

    let mut fixture = LogFile::new(1 << 16, 1);
    fixture.frame(0, 0, 32, 0, &[]);
    fixture.frame(0, 32, 32, 0, &[]);
    fixture.frame(0, 64, 256, 0, &[7; 224]);
    let file = fixture.write("exact-read-budget")?;
    let mut log = Log::open(std::path::Path::new(&file))?;
    log.limit_scan(96);
    let options = Options {
        dump: usize::MAX,
        ..Options::default()
    };
    let frames = log.frames(0, options).collect::<Result<Vec<_>, _>>()?;
    assert_eq!(log.bytes_read(), 96);
    assert_eq!(frames.len(), 3);
    assert!(frames[..2].iter().all(|f| f.note.is_none()));
    assert_eq!((frames[2].index, frames[2].offset), (0, 64));
    assert!(frames[2].note.as_deref().unwrap_or("").contains("log scan"));
    assert!(log.scan_cut());
    Ok(())
}

#[test]
fn log_pretty_prints_only_complete_json_payloads() -> TestResult {
    let mut f = LogFile::new(65536, 100);
    let bytes = br#"{"event":1}"#;
    let length = 32 + i32::try_from(bytes.len())?;
    f.frame(0, 0, length, 0xC0, bytes);
    f.frame(0, 64, length, 0x80, bytes);
    let path = f.write("log-json-payload")?;
    let (_, frames) = log_json(&path, &[])?;
    assert_eq!(frames[0]["payload"], "{\n  \"event\": 1\n}");
    assert_eq!(frames[1]["payload"], hex(bytes));
    let (_, frames) = log_json(&path, &["--dump", "2"])?;
    assert_eq!(frames[0]["payload"], hex(&bytes[..2]));
    Ok(())
}

#[test]
fn log_raw_flag_shows_hex_ascii_and_truncation() -> TestResult {
    let mut f = LogFile::new(65536, 100);
    let bytes = br#"{"event":1}"#;
    f.frame(0, 0, 32 + i32::try_from(bytes.len())?, 0xC0, bytes);
    let path = f.write("log-raw-payload")?;
    let (_, frames) = log_json(&path, &["--raw", "--dump", "3"])?;
    assert_eq!(frames[0]["payload"], "7b 22 65  |{\"e| [truncated]");
    Ok(())
}

#[test]
fn a_hand_built_log_reads_as_written() -> TestResult {
    let mut f = LogFile::new(65536, 100);
    f.frame(0, 0, 40, 0xC0, b"12345678");
    f.frame(0, 64, 33, 0x80, b"A");
    f.tail(0, 100, 128);
    f.put(3 * f.term + 24, &0_i32.to_le_bytes());
    let path = f.write("log-hand")?;
    let (meta, frames) = log_json(&path, &[])?;
    assert_eq!(meta["initial_term_id"], 100);
    assert_eq!(meta["mtu"], 1408);
    assert_eq!(meta["is_connected"], 1);
    assert_eq!(meta["tails"][0]["position"], 128);
    let term0: Vec<&Value> = frames.iter().filter(|f| f["index"] == 0).collect();
    assert_eq!(term0.len(), 3, "{term0:?}");
    assert_eq!(term0[0]["payload"], hex(b"12345678"));
    assert_eq!(term0[0]["reserved_value"], 5);
    // A 33-byte frame is followed by the next at its aligned end, 64 + 64.
    assert_eq!(term0[1]["flags"], "10000000");
    assert_eq!(term0[1]["payload"], "41");
    assert_eq!(term0[2]["offset"], 128);
    // --dump limits the payload; --ascii prints text.
    let (_, short) = log_json(&path, &["--dump", "3"])?;
    assert_eq!(short[0]["payload"], hex(b"123"));
    let (_, text) = log_json(&path, &["--ascii"])?;
    assert_eq!(text[0]["payload"], "12345678");
    Ok(())
}

#[test]
fn the_payload_is_capped_at_64_kib_unless_all_of_it_is_asked_for() -> TestResult {
    // A hostile file may claim a frame as long as its term.
    let mut f = LogFile::new(1 << 20, 0);
    f.frame(0, 0, 200_000, 0xC0, &vec![0xAB; 199_968]);
    let path = f.write("log-cap")?;
    let shown = |extra: &[&str]| -> Result<usize, Box<dyn std::error::Error>> {
        let (_, frames) = log_json(&path, extra)?;
        let first = frames.first().ok_or("no frame")?;
        Ok(first["payload"].as_str().ok_or("no payload")?.len())
    };
    assert_eq!(shown(&[])?, 2 * 65_536, "the default");
    assert_eq!(shown(&["--dump-all"])?, 2 * 199_968);
    assert_eq!(shown(&["--dump", "10"])?, 20);
    assert_eq!(shown(&["--dump", "70000"])?, 2 * 70_000);
    let out = run(&["log", "--file", &path, "--dump", "10", "--dump-all"])?;
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be used with"));
    Ok(())
}

/// Row 9: `--dump-all` shows a whole payload however long, but never builds a
/// payload and its hex of a term's size (a hostile frame may claim a gigabyte).
#[test]
fn dump_all_is_bounded_by_what_a_frame_may_hold_and_says_when_it_cut() -> TestResult {
    let cap = 8 << 20;
    // A frame claiming 10 MiB in a 16 MiB term: over the bound.
    let mut f = LogFile::new(16 << 20, 0);
    let claimed = 10_i32 << 20;
    f.frame(0, 0, claimed, 0xC0, &vec![0xAB; (10 << 20) - 32]);
    let path = f.write("log-dump-all-cap")?;
    let (_, frames) = log_json(&path, &["--dump-all"])?;
    let first = frames.first().ok_or("no frame")?;
    assert_eq!(first["payload"].as_str().map(str::len), Some(2 * cap));
    let note = first["note"].as_str().unwrap_or_default();
    assert!(
        note.contains("cut") && note.contains(&claimed.to_string()),
        "{note:?}"
    );
    // Under the bound nothing is cut and nothing is said.
    let mut f = LogFile::new(1 << 20, 0);
    f.frame(0, 0, 200_000, 0xC0, &vec![0xAB; 199_968]);
    let path = f.write("log-dump-all-whole")?;
    let (_, frames) = log_json(&path, &["--dump-all"])?;
    assert_eq!(frames[0]["note"], Value::Null);
    Ok(())
}

#[test]
fn table_columns_line_up_at_the_widest_values() -> TestResult {
    // The table prints each row as it is read, with fixed widths: the
    // widest value every field can hold must still sit under its header.
    let mut f = LogFile::new(65536, 0);
    f.frame(0, 0, 40, 0xC0, b"12345678");
    f.put(4, &[255]); // version
    f.put(6, &u16::MAX.to_le_bytes()); // type
    f.put(8, &i32::MIN.to_le_bytes()); // term offset
    f.put(12, &i32::MIN.to_le_bytes()); // session
    f.put(16, &i32::MIN.to_le_bytes()); // stream
    f.put(20, &i32::MIN.to_le_bytes()); // term id
    f.put(24, &i64::MIN.to_le_bytes()); // reserved
    let path = f.write("log-widths")?;
    let out = run(&["log", "--file", &path, "--format", "table"])?;
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout)?;
    let header = text
        .lines()
        .find(|l| l.starts_with("index"))
        .ok_or("no frames header")?;
    let row = text
        .lines()
        .find(|l| l.contains(&hex(b"12345678")))
        .ok_or("no data row")?;
    assert!(row.contains("-9223372036854775808"), "{row}");
    assert_eq!(
        row.find(&hex(b"12345678")),
        header.find("payload"),
        "{header}\n{row}"
    );
    Ok(())
}

/// `log --file` on a FIFO must be refused at once: opening one for reading
/// waits for a writer that never comes.
#[cfg(unix)]
#[test]
fn a_fifo_is_refused_and_never_waited_for() -> TestResult {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-log-fifo");
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()?
            .success()
    );
    let mut child = common::ergo_aeron_tools()
        .args(["log", "--file"])
        .arg(&path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let said = common::drain(child.stderr.take().ok_or("no stderr")?);
    let until = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= until {
            child.kill()?;
            child.wait()?;
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    std::fs::remove_file(&path)?;
    let status = status.ok_or("log --file on a FIFO is still waiting after 5 s")?;
    assert_eq!(status.code(), Some(2));
    let err = String::from_utf8(said.join().map_err(|_| "stderr thread")??)?;
    assert!(err.contains("not a regular file"), "{err}");
    Ok(())
}

/// A driver's log is a regular file in its directory: a link there is not
/// followed, whatever it points at.
#[cfg(unix)]
#[test]
fn a_symbolic_link_is_refused_not_followed() -> TestResult {
    let real = LogFile::new(65536, 100).write("log-link-target")?;
    let link = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-log-link.logbuffer");
    if link.symlink_metadata().is_ok() {
        std::fs::remove_file(&link)?;
    }
    std::os::unix::fs::symlink(&real, &link)?;
    let out = run(&["log", "--file", &link.display().to_string()])?;
    std::fs::remove_file(&link)?;
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(out.stdout, b"");
    let err = String::from_utf8(out.stderr)?;
    assert!(err.contains("symbolic link"), "{err}");
    // The same file by its own name reads.
    assert!(run(&["log", "--file", &real])?.status.success());
    Ok(())
}

#[test]
fn scan_over_zeroes_finds_frames_after_a_gap() -> TestResult {
    let mut f = LogFile::new(65536, 1);
    f.frame(0, 0, 40, 0xC0, b"first---");
    f.frame(0, 4096, 40, 0xC0, b"after---");
    let path = f.write("log-gap")?;
    let (_, frames) = log_json(&path, &[])?;
    let term0: Vec<&Value> = frames.iter().filter(|f| f["index"] == 0).collect();
    assert_eq!(term0.len(), 2, "stops at the first zero frame: {term0:?}");
    let (_, frames) = log_json(&path, &["--scan-over-zeroes"])?;
    let term0: Vec<&Value> = frames.iter().filter(|f| f["index"] == 0).collect();
    assert_eq!(
        term0.len(),
        2,
        "zero slots are skipped, not printed: {term0:?}"
    );
    assert_eq!(term0[1]["offset"], 4096);
    assert_eq!(term0[1]["payload"], hex(b"after---"));
    Ok(())
}

/// Every hostile file: the binary exits 0 with a note or 2 with a reason,
/// never a crash, and its output is bounded.
fn survives(
    path: &str,
    extra: &[&str],
) -> Result<std::process::Output, Box<dyn std::error::Error>> {
    let mut args = vec!["log", "--file", path, "--format", "json"];
    args.extend(extra);
    let out = run(&args)?;
    let code = out.status.code();
    assert!(
        matches!(code, Some(0 | 2)),
        "status {:?}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.len() < 4 << 20, "{} bytes out", out.stdout.len());
    Ok(out)
}

#[test]
fn hostile_frame_lengths_stop_the_walk_with_a_note() -> TestResult {
    for (length, words) in [
        (-64, "being written"),
        (7, "below the 32-byte header"),
        (i32::MAX, "past the term end"),
        (65_536 - 32 + 1, "past the term end"),
    ] {
        let mut f = LogFile::new(65536, 1);
        f.frame(0, 0, 40, 0xC0, b"ok");
        f.frame(0, 64, length, 0xC0, b"");
        let path = f.write("log-hostile")?;
        let out = survives(&path, &[])?;
        assert_eq!(out.status.code(), Some(0));
        let (_, frames) = lines(&out)?;
        let term0: Vec<&Value> = frames.iter().filter(|f| f["index"] == 0).collect();
        assert_eq!(term0.len(), 2, "{length}: {term0:?}");
        assert!(
            term0[1]["note"].as_str().is_some_and(|n| n.contains(words)),
            "{length}: {:?}",
            term0[1]
        );
        assert_eq!(term0[1]["payload"], Value::Null, "{length}");
    }
    Ok(())
}

#[test]
fn hostile_metadata_is_refused_with_a_reason() -> TestResult {
    let mut cases: Vec<(LogFile, &str)> = Vec::new();
    let mut bad_term = LogFile::new(65536, 1);
    bad_term.put(3 * 65536 + 276, &65_000_i32.to_le_bytes());
    cases.push((bad_term, "term length"));
    let mut bad_page = LogFile::new(65536, 1);
    bad_page.put(3 * 65536 + 280, &0_i32.to_le_bytes());
    cases.push((bad_page, "page size"));
    let mut bad_mtu = LogFile::new(65536, 1);
    bad_mtu.put(3 * 65536 + 272, &(-1_i32).to_le_bytes());
    cases.push((bad_mtu, "MTU"));
    let mut short = LogFile::new(65536, 1);
    short.bytes.truncate(1000);
    cases.push((short, "shorter"));
    for (f, words) in cases {
        let path = f.write("log-bad-meta")?;
        let out = survives(&path, &[])?;
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{words}: {err}");
        assert!(err.contains(words), "{words}: {err}");
        assert!(out.stdout.is_empty(), "{words}");
    }
    let missing = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-no-such.logbuffer");
    let out = survives(&missing.display().to_string(), &[])?;
    assert_eq!(out.status.code(), Some(2));
    Ok(())
}

#[test]
fn hostile_tails_and_ids_never_overflow() -> TestResult {
    let mut f = LogFile::new(65536, i32::MAX);
    f.tail(0, i32::MIN, u32::MAX); // a term id past the wrap, an offset past the term
    f.tail(1, i32::MAX, 0);
    f.put(3 * 65536 + 24, &i32::MIN.to_le_bytes()); // term count
    f.frame(0, 0, 40, 0xC0, b"\x1b[2Jhi");
    let path = f.write("log-wrap")?;
    let out = survives(&path, &["--ascii"])?;
    assert_eq!(out.status.code(), Some(0));
    let (meta, frames) = lines(&out)?;
    // Java's arithmetic: the term id difference wraps, the offset is capped
    // at the term length.
    assert_eq!(meta["tails"][0]["position"], 65536 + 65536);
    assert_eq!(meta["tails"][0]["term_offset"], u32::MAX);
    assert!(
        meta["active_index"]
            .as_i64()
            .is_some_and(|i| (0..3).contains(&i)),
        "{meta}"
    );
    // The payload's escape sequence is made visible.
    let p = frames[0]["payload"].as_str().ok_or("payload")?;
    assert!(!p.contains('\u{1b}'), "{p:?}");
    let table = run(&["log", "--file", &path, "--format", "table", "--ascii"])?;
    assert!(
        !table.stdout.contains(&0x1b),
        "an escape reached the terminal"
    );
    Ok(())
}

#[test]
fn log_names_the_streams_when_it_cannot_choose() -> TestResult {
    let fx = Fixture::start("log-none")?;
    let dir = fx.dir.display().to_string();
    let out = run(&["log", "--aeron-dir", &dir])?;
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no stream"),
        "{out:?}"
    );
    let out = run(&["log", "--aeron-dir", &dir, "--stream", "9"])?;
    assert_eq!(out.status.code(), Some(2));
    let out = run(&["log", "--aeron-dir", &dir, "--file", "x", "--stream", "9"])?;
    assert_eq!(out.status.code(), Some(2), "--file and --stream together");
    Ok(())
}
