//! The stream picker, and the Streams detail's clients and last message.

#![cfg(feature = "tui")]

mod common;

use std::ffi::OsString;
use std::fs::File;
use std::os::unix::fs::{FileExt as _, MetadataExt as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser as _;
use common::driver::Fixture;
use common::{BUILT, TestResult, healthy, position};
use ergo_aeron::{Aeron, AeronContext};
use ergo_aeron_tools::cli::{Args, run_with};
use ergo_aeron_tools::safe::{self, Safe};
use ergo_aeron_tools::snapshot::CounterDetail;
use ergo_aeron_tools::streams::ArchiveStreams;
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, Counter, Key, Monitor, Snapshot, TABS, Tab, budget, read};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const SESSION: i32 = 5;
const STREAM: i32 = 1002;

fn render(m: &Monitor, width: u16, height: u16) -> Result<String, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    Ok((0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
                + "\n"
        })
        .collect())
}

fn on(m: &mut Monitor, tab: Tab) {
    if let Some(at) = TABS.iter().position(|t| t.tab == tab) {
        m.apply(Action::SelectTab(at));
    }
}

fn owner(s: &mut Snapshot, id: i32, owner_id: i64) {
    s.details.insert(
        id,
        CounterDetail {
            key: Vec::new(),
            registration_id: 0,
            owner_id,
        },
    );
}

/// A client's heartbeat counter, its label as the driver and client write it.
fn heartbeat(s: &mut Snapshot, id: i32, client: i64, named: &str, age_ms: i64) {
    s.counters.push(Counter {
        id,
        type_id: 11,
        value: s.taken_ms - age_ms,
        label: format!("client-heartbeat: id={client}{named}"),
        stream: None,
    });
    s.details.insert(
        id,
        CounterDetail {
            key: client.to_le_bytes().to_vec(),
            registration_id: client,
            owner_id: -1,
        },
    );
}

/// Stream 1002: client 7 (`md-writer`) publishes, client 9 (`recorder`) has
/// caught up and client 3, which gave no name, has read nothing.
fn clients(publisher: &str, position_now: i64) -> Snapshot {
    let mut s = healthy(1_764_417_871_220);
    let id = (SESSION, STREAM);
    s.counters.extend([
        position(100, 12, 14, id, "aeron:ipc", position_now),
        position(101, 1, 14, id, "aeron:ipc", 65_536),
        position(102, 4, 5, id, "aeron:ipc", position_now),
        position(103, 4, 2, id, "aeron:ipc", 0),
    ]);
    for (counter, client) in [(100, 7), (101, 7), (102, 9), (103, 3)] {
        owner(&mut s, counter, client);
    }
    heartbeat(
        &mut s,
        200,
        7,
        &format!(" name={publisher} version=1.54.4 commit=0"),
        200,
    );
    heartbeat(
        &mut s,
        201,
        9,
        " name=recorder version=1.54.2 commit=0",
        100,
    );
    heartbeat(&mut s, 202, 3, " name= version=1.54.4 commit=0", 300);
    s
}

fn monitor(s: Snapshot) -> Monitor {
    let mut m = Monitor::new(BUILT);
    m.update(s);
    m
}

/// The Streams detail's lines, as `label: value`.
fn detail(m: &Monitor) -> String {
    m.screen()
        .detail
        .unwrap_or_default()
        .iter()
        .map(|(k, v)| [k.as_str(), ": ", v, "\n"].concat())
        .collect()
}

fn open_detail(m: &mut Monitor) {
    on(m, Tab::Streams);
    m.apply(Action::Open);
}

#[test]
fn the_detail_names_each_client_with_its_position_and_marks_the_slowest() -> TestResult {
    let mut m = monitor(clients("md-writer", 29_280));
    open_detail(&mut m);
    let text = detail(&m);
    for want in [
        "publisher: reg 14  client 7 (md-writer 1.54.4)\n: pos 29280  heartbeat 0.2 s\n",
        "subscriber: reg 5  client 9 (recorder 1.54.2)\n: pos 29280  behind 0  heartbeat 0.1 s\n",
        "subscriber: reg 2  client 3 (no name, 1.54.4)\n: pos 0  behind 29280  heartbeat 0.3 s  SLOWEST\n",
    ] {
        assert!(text.contains(want), "{want:?} not in:\n{text}");
    }
    // Drawn above the fold of an ordinary terminal.
    let screen = render(&m, 120, 30)?;
    for want in [
        "reg 14  client 7 (md-writer 1.54.4)",
        "client 9 (recorder 1.54.2)",
        "SLOWEST",
        "last message",
    ] {
        assert!(screen.contains(want), "{want:?} not on screen:\n{screen}");
    }
    Ok(())
}

#[test]
fn what_the_driver_does_not_say_is_said_to_be_unknown() {
    let mut s = clients("md-writer", 64);
    // The publisher's counters name no owner; subscriber 3's heartbeat is gone.
    for id in [100, 101] {
        s.details.remove(&id);
    }
    s.counters.retain(|c| c.id != 202);
    let mut m = monitor(s);
    open_detail(&mut m);
    let text = detail(&m);
    assert!(
        text.contains("publisher: reg 14  client unknown\n: pos 64  heartbeat unknown\n"),
        "{text}"
    );
    assert!(
        text.contains("reg 2  client 3 (name and version unknown)\n"),
        "{text}"
    );
    assert!(text.contains("heartbeat unknown  SLOWEST"), "{text}");
}

#[test]
fn the_picker_lists_the_streams_with_their_clients_and_taps_the_chosen_one() -> TestResult {
    let mut s = clients("md-writer", 29_280);
    s.counters.extend([
        position(110, 12, 20, (6, 1001), "aeron:ipc", 64),
        position(111, 1, 20, (6, 1001), "aeron:ipc", 65_536),
    ]);
    let mut m = monitor(s);
    on(&mut m, Tab::Messages);
    // Nothing tapped yet: the picker still opens.
    m.key(Key::Char('w'));
    let picker = m.screen().picker.ok_or("no picker")?;
    assert_eq!(
        picker.table.columns,
        [
            "stream",
            "session",
            "alias",
            "publisher",
            "subscribers",
            "channel"
        ]
    );
    assert_eq!(
        picker.table.rows,
        [
            ["1001", "6", "-", "unknown", "none", "aeron:ipc"],
            [
                "1002",
                "5",
                "-",
                "7 md-writer",
                "3, 9 recorder",
                "aeron:ipc"
            ],
        ]
    );
    let screen = render(&m, 100, 20)?;
    assert!(screen.contains("7 md-writer"), "{screen}");
    assert!(screen.contains("3, 9 recorder"), "{screen}");
    assert!(screen.contains("Enter taps"), "{screen}");
    // Typing filters; Esc closes and taps nothing.
    for c in "record".chars() {
        m.key(Key::Char(c));
    }
    let picker = m.screen().picker.ok_or("closed")?;
    assert_eq!(picker.table.rows.len(), 1);
    m.key(Key::Esc);
    assert!(m.screen().picker.is_none());
    assert_eq!(m.take_tap_request(), None);
    // Arrows move, Enter taps.
    m.key(Key::Char('w'));
    m.key(Key::Down);
    m.key(Key::Enter);
    assert_eq!(m.take_tap_request(), Some((STREAM, SESSION)));
    assert!(m.screen().picker.is_none());
    assert_eq!(m.tab(), Tab::Messages);
    Ok(())
}

fn picker_rows(m: &mut Monitor) -> Result<Vec<Vec<String>>, Box<dyn std::error::Error>> {
    on(m, Tab::Messages);
    m.key(Key::Char('w'));
    Ok(m.screen().picker.ok_or("no picker")?.table.rows)
}

#[test]
fn a_received_image_is_not_said_to_have_an_unknown_publisher() -> TestResult {
    let mut s = healthy(10_000);
    let id = (SESSION, STREAM);
    let channel = "aeron:udp?endpoint=localhost:40123";
    s.counters.extend([
        position(110, 3, 20, id, channel, 128),
        position(111, 5, 20, id, channel, 64),
    ]);
    let rows = picker_rows(&mut monitor(s))?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0][3], "not on this driver", "{rows:?}");
    Ok(())
}

#[test]
fn a_stream_that_cannot_be_tapped_is_not_offered() -> TestResult {
    // Only a subscription of this driver: no publication or image to read.
    let mut s = clients("md-writer", 64);
    s.counters.extend([
        position(120, 4, 30, (9, 2002), "aeron:ipc", 0),
        // A publisher limit with no position, and a receiver high-water mark
        // with no position: neither has a head to tap.
        position(121, 1, 31, (9, 2003), "aeron:ipc", 65_536),
        position(
            122,
            3,
            32,
            (9, 2004),
            "aeron:udp?endpoint=localhost:40123",
            8,
        ),
        // An IPC publisher with a position but no limit: `Tap::open` says it
        // has gone.
        position(123, 12, 33, (9, 2005), "aeron:ipc", 64),
    ]);
    let rows = picker_rows(&mut monitor(s))?;
    assert!(rows.iter().all(|r| r[0] == "1002"), "{rows:?}");
    assert_eq!(rows.len(), 1, "{rows:?}");
    Ok(())
}

#[test]
fn the_pickers_selection_follows_its_stream_when_a_read_adds_one() {
    let mut m = monitor(clients("md-writer", 64));
    on(&mut m, Tab::Messages);
    m.key(Key::Char('w'));
    let mut later = clients("md-writer", 64);
    later.counters.extend([
        position(110, 12, 20, (6, 1001), "aeron:ipc", 64),
        position(111, 1, 20, (6, 1001), "aeron:ipc", 65_536),
    ]);
    m.update(later);
    m.key(Key::Enter);
    assert_eq!(m.take_tap_request(), Some((STREAM, SESSION)));
}

#[test]
fn the_pickers_columns_line_up_whatever_the_width_of_the_names() -> TestResult {
    use unicode_width::UnicodeWidthStr as _;
    let mut s = clients("日本語", 64);
    s.counters.extend([
        position(110, 12, 20, (6, 1001), "aeron:ipc", 64),
        position(111, 1, 20, (6, 1001), "aeron:ipc", 65_536),
    ]);
    owner(&mut s, 110, 21);
    owner(&mut s, 111, 21);
    heartbeat(&mut s, 203, 21, " name=abcdefgh version=1 commit=0", 100);
    let mut m = monitor(s);
    on(&mut m, Tab::Messages);
    m.key(Key::Char('w'));
    let mut terminal = Terminal::new(TestBackend::new(110, 20))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    // The terminal cell where the channel starts, on each stream's row.
    let starts: Vec<u16> = (0..20_u16)
        .filter_map(|y| {
            (0..101_u16).find(|&x| {
                let text: String = (x..x + 9).map(|i| buffer[(i, y)].symbol()).collect();
                text == "aeron:ipc" && buffer[(x.saturating_sub(1), y)].symbol() == " "
            })
        })
        .collect();
    // Two streams, one row each (the header's text has no such channel).
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert_eq!(starts[0], starts[1], "{starts:?}");
    assert_eq!("日本語".width(), 6);
    Ok(())
}

#[test]
fn the_picker_moves_past_streams_sharing_ids_on_different_channels() {
    let mut s = healthy(10_000);
    s.counters.extend([
        position(100, 12, 14, (5, 1002), "aeron:ipc", 64),
        position(101, 1, 14, (5, 1002), "aeron:ipc", 65_536),
        position(
            102,
            12,
            15,
            (5, 1002),
            "aeron:udp?endpoint=localhost:40123",
            64,
        ),
        position(103, 12, 16, (6, 1003), "aeron:ipc", 64),
        position(104, 1, 16, (6, 1003), "aeron:ipc", 65_536),
    ]);
    let mut m = monitor(s);
    on(&mut m, Tab::Messages);
    m.key(Key::Char('w'));
    let selected = |m: &Monitor| m.screen().picker.map(|p| p.selected);
    m.key(Key::Down);
    assert_eq!(selected(&m), Some(1));
    m.key(Key::Down);
    assert_eq!(selected(&m), Some(2));
    m.key(Key::Enter);
    assert_eq!(m.take_tap_request(), Some((1003, 6)));
}

#[test]
fn unpausing_shows_the_streams_detail_of_the_latest_read() {
    let mut m = monitor(clients("md-writer", 64));
    open_detail(&mut m);
    m.apply(Action::Pause);
    m.update(clients("other", 64));
    assert!(detail(&m).contains("md-writer"), "{}", detail(&m));
    m.apply(Action::Pause);
    let text = detail(&m);
    assert!(
        text.contains("(other 1.54.4)") && !text.contains("md-writer"),
        "{text}"
    );
}

#[test]
fn walking_a_term_counts_the_bytes_read() -> TestResult {
    let log = Sparse::new("frames-count", 64 * 1024)?;
    log.message(0, b"hello")?;
    let mut open = ergo_aeron_tools::log::Log::open(&log.path)?;
    let before = open.bytes_read();
    let walked = open
        .frames(0, ergo_aeron_tools::log::Options::default())
        .count();
    assert!(walked >= 1);
    assert!(open.bytes_read() > before, "{} bytes", open.bytes_read());
    Ok(())
}

#[test]
fn a_paused_view_shows_the_paused_clients_and_streams() -> TestResult {
    let mut m = monitor(clients("md-writer", 29_280));
    open_detail(&mut m);
    m.apply(Action::Pause);
    let mut later = clients("other", 40_000);
    later
        .counters
        .push(position(110, 12, 20, (6, 1001), "aeron:ipc", 64));
    m.update(later);
    let text = detail(&m);
    assert!(text.contains("md-writer"), "{text}");
    assert!(text.contains("pos 29280"), "{text}");
    on(&mut m, Tab::Messages);
    m.key(Key::Char('w'));
    let rows = m.screen().picker.ok_or("no picker")?.table.rows;
    assert_eq!(rows.len(), 1, "{rows:?}");
    Ok(())
}

#[test]
fn client_names_are_cleaned_wherever_they_are_shown() -> TestResult {
    let mut m = monitor(clients("a\u{1b}]0;evil\u{7}\nb", 64));
    open_detail(&mut m);
    let text = detail(&m);
    assert!(text.contains("a?]0;evil??b"), "{text}");
    on(&mut m, Tab::Messages);
    m.key(Key::Char('w'));
    let rows = m.screen().picker.ok_or("no picker")?.table.rows;
    let names = rows.concat().join(" ");
    assert!(names.contains("a?]0;evil??b"), "{names}");
    assert!(!names.chars().any(char::is_control), "{names:?}");
    Ok(())
}

#[test]
fn a_channel_with_a_control_character_still_shows_its_clients() {
    // The table cell is cleaned, so the detail must find the stream by it.
    let mut s = clients("md-writer", 64);
    let odd = "aeron:ipc?alias=a\tb";
    for c in &mut s.counters {
        if matches!(c.type_id, 1 | 4 | 12)
            && let Some(k) = &mut c.stream
        {
            k.channel = odd.to_owned();
        }
    }
    let mut m = monitor(s);
    open_detail(&mut m);
    let text = detail(&m);
    for want in ["publisher: reg 14", "subscriber: reg 5", "last message"] {
        assert!(text.contains(want), "{want:?} not in:\n{text}");
    }
}

// ── the last message, on hand-built logs ────────────────────────────────

const TERM: usize = 65_536;
const INITIAL: i32 = 100;
const BEGIN: u8 = 0x80;
const END: u8 = 0x40;

/// A log of three 64 KiB terms and its metadata, in an aeron directory of
/// its own as publication 14.
struct Log {
    bytes: Vec<u8>,
    dir: PathBuf,
}

impl Log {
    fn new(name: &str) -> Result<Self, std::io::Error> {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aeron-tools-{name}"));
        std::fs::create_dir_all(dir.join("publications"))?;
        let mut log = Self {
            bytes: vec![0; 3 * TERM + 4096],
            dir,
        };
        let m = 3 * TERM;
        log.put(m + 256, &14_i64.to_le_bytes()); // correlation id
        log.put(m + 264, &INITIAL.to_le_bytes());
        log.put(m + 272, &1408_i32.to_le_bytes()); // MTU
        log.put(m + 276, &65_536_i32.to_le_bytes()); // term length
        log.put(m + 280, &4096_i32.to_le_bytes()); // page size
        log.put(m + 284, &32_768_i32.to_le_bytes()); // window
        Ok(log)
    }

    fn put(&mut self, at: usize, b: &[u8]) {
        self.bytes[at..at + b.len()].copy_from_slice(b);
    }

    /// A frame at stream position `at`: its `length` field, flags, type (0
    /// padding, 1 data) and payload.
    fn frame(&mut self, at: usize, length: i32, flags: u8, kind: u16, payload: &[u8]) {
        let (count, offset) = (at / TERM, at % TERM);
        let here = (count % 3) * TERM + offset;
        self.put(here, &length.to_le_bytes());
        self.put(here + 5, &[flags]);
        self.put(here + 6, &kind.to_le_bytes());
        self.put(here + 8, &i32::try_from(offset).unwrap_or(0).to_le_bytes());
        let term_id = INITIAL + i32::try_from(count).unwrap_or(0);
        self.put(here + 20, &term_id.to_le_bytes());
        self.put(here + 32, payload);
    }

    fn data(&mut self, at: usize, flags: u8, payload: &[u8]) {
        let length = i32::try_from(32 + payload.len()).unwrap_or(0);
        self.frame(at, length, flags, 1, payload);
    }

    /// The detail of the stream whose publisher position is `end`.
    fn detail(&self, end: i64) -> Result<(Monitor, String), std::io::Error> {
        self.detail_in(end, None)
    }

    /// As [`Self::detail`], in the safe mode `safe` says (if any).
    fn detail_in(&self, end: i64, safe: Option<Safe>) -> Result<(Monitor, String), std::io::Error> {
        std::fs::write(self.dir.join("publications/14.logbuffer"), &self.bytes)?;
        let mut s = clients("md-writer", end);
        s.driver.dir = self.dir.display().to_string();
        let mut m = Monitor::new(BUILT).with_safe(safe);
        m.update(s);
        open_detail(&mut m);
        let text = detail(&m);
        Ok((m, text))
    }
}

/// Safe mode as a production host makes it (`production` true), or as
/// `--safe` alone does.
fn safe_mode(production: bool) -> Option<Safe> {
    safe::detect(
        !production,
        |name| (production && name == "ERGO_AERON_PROD").then(|| OsString::from("eu-1")),
        "box-1",
    )
}

#[test]
fn production_safe_mode_shows_the_header_and_no_message() -> TestResult {
    let mut log = Log::new("last-prod")?;
    log.data(0, BEGIN | END, b"first");
    log.data(64, BEGIN | END, b"SECRET-PAYLOAD");
    let (mut m, text) = log.detail_in(128, safe_mode(true))?;
    // The hex of the bytes is how an undecoded message is shown.
    let hex = "53 45 43 52 45 54";
    assert!(
        !text.contains("SECRET") && !text.contains(hex),
        "message content in:\n{text}"
    );
    assert!(
        text.contains("last message: not read in production (w reads it after asking)"),
        "{text}"
    );
    // Clients and the log's header fields are still shown.
    for want in [
        "publisher: reg 14",
        "subscriber: reg 5",
        "term length: 65536",
    ] {
        assert!(text.contains(want), "{want:?} not in:\n{text}");
    }
    // Every refresh and selection move goes the same way.
    let mut later = clients("md-writer", 128);
    later.driver.dir = log.dir.display().to_string();
    m.update(later);
    m.key(Key::Down);
    m.key(Key::Up);
    let again = detail(&m);
    assert!(
        !again.contains("SECRET")
            && !again.contains(hex)
            && again.contains("not read in production"),
        "{again}"
    );
    Ok(())
}

#[test]
fn outside_production_the_detail_still_reads_the_last_message() -> TestResult {
    let mut log = Log::new("last-not-prod")?;
    log.data(0, BEGIN | END, b"SECRET-PAYLOAD");
    for safe in [None, safe_mode(false)] {
        let (_, text) = log.detail_in(64, safe)?;
        assert!(
            text.contains("last message: pos 0  ") && text.contains("53 45 43 52 45 54"),
            "{text}"
        );
        assert!(!text.contains("not read in production"), "{text}");
    }
    Ok(())
}

#[test]
fn the_stream_log_detail_toggles_json_and_raw() -> TestResult {
    let mut log = Log::new("last-json")?;
    log.data(0, BEGIN | END, br#"{"event":1}"#);
    let (mut m, decoded) = log.detail(64)?;
    assert!(decoded.contains(":   \"event\": 1\n"), "{decoded}");
    m.key(Key::Char('x'));
    let raw = detail(&m);
    assert!(
        raw.contains("7b 22 65 76") && raw.contains(r#"|{"event":1}|"#),
        "{raw}"
    );
    assert!(!raw.contains(":   \"event\": 1\n"), "{raw}");
    m.key(Key::Char('x'));
    assert_eq!(detail(&m), decoded);
    Ok(())
}

#[test]
fn the_last_message_is_the_newest_frame_below_the_publisher_position() -> TestResult {
    let mut log = Log::new("last-plain")?;
    log.data(0, BEGIN | END, b"first");
    log.data(64, BEGIN | END, b"hello");
    let (m, text) = log.detail(128)?;
    assert!(
        text.contains(
            "last message: pos 64  12:04:31.220 UTC  5 B\n: 5 bytes  68 65 6c 6c 6f\n: (w: all messages)\n"
        ),
        "{text}"
    );
    let screen = render(&m, 120, 30)?;
    assert!(screen.contains("pos 64  12:04:31.220 UTC  5 B"), "{screen}");
    Ok(())
}

#[test]
fn the_last_message_is_found_past_padding_a_claim_and_a_term_rotation() -> TestResult {
    let mut log = Log::new("last-pad")?;
    log.data(0, BEGIN | END, b"early");
    // Padding to the end of the term, longer than an MTU.
    log.frame(64, i32::try_from(TERM - 64)?, BEGIN | END, 0, &[]);
    let (_, text) = log.detail(i64::try_from(TERM)?)?;
    assert!(text.contains("last message: pos 0  "), "{text}");
    // In the next term, then a frame claimed and not yet committed.
    log.data(TERM, BEGIN | END, b"next term");
    log.frame(TERM + 64, -40, BEGIN | END, 1, &[]);
    let (_, text) = log.detail(i64::try_from(TERM)? + 128)?;
    assert!(
        text.contains("last message: pos 65536  ") && text.contains("9 B"),
        "{text}"
    );
    Ok(())
}

#[test]
fn a_fragmented_last_message_is_joined() -> TestResult {
    let mut log = Log::new("last-frag")?;
    log.data(0, BEGIN, b"he");
    log.data(64, 0, b"l");
    log.data(128, END, b"lo");
    let (_, text) = log.detail(192)?;
    assert!(
        text.contains("last message: pos 0  ") && text.contains(": 5 bytes  68 65 6c 6c 6f\n"),
        "{text}"
    );
    Ok(())
}

#[test]
fn a_last_message_that_cannot_be_read_says_why() -> TestResult {
    let log = Log::new("last-none")?;
    let (_, text) = log.detail(0)?;
    assert!(text.contains("last message: none yet\n"), "{text}");
    // Zeros below the position: the driver cleaned what every subscriber read.
    let (_, text) = log.detail(128)?;
    assert!(text.contains("last message: not in the log"), "{text}");
    // A position that is not a frame boundary, from a file we do not trust.
    let (_, text) = log.detail(i64::MAX)?;
    assert!(text.contains("last message: not in the log"), "{text}");
    Ok(())
}

#[test]
fn the_last_message_follows_each_read_and_stays_while_paused() -> TestResult {
    let mut log = Log::new("last-paused")?;
    log.data(0, BEGIN | END, b"one");
    let (mut m, text) = log.detail(64)?;
    assert!(text.contains("last message: pos 0  "), "{text}");
    log.data(64, BEGIN | END, b"two");
    std::fs::write(log.dir.join("publications/14.logbuffer"), &log.bytes)?;
    let dir = log.dir.display().to_string();
    let read_at = |end| {
        let mut s = clients("md-writer", end);
        s.driver.dir.clone_from(&dir);
        s
    };
    m.update(read_at(128));
    assert!(detail(&m).contains("last message: pos 64  "), "refreshed");
    m.apply(Action::Pause);
    log.data(128, BEGIN | END, b"three");
    std::fs::write(log.dir.join("publications/14.logbuffer"), &log.bytes)?;
    m.update(read_at(192));
    assert!(detail(&m).contains("last message: pos 64  "), "paused");
    // Closed and opened again while paused: still the paused position's.
    m.apply(Action::Back);
    m.apply(Action::Open);
    assert!(detail(&m).contains("last message: pos 64  "), "reopened");
    m.apply(Action::Pause);
    m.update(read_at(192));
    assert!(detail(&m).contains("last message: pos 128  "), "resumed");
    Ok(())
}

// ── bounds: the viewer runs beside a live driver ────────────────────────

/// A log of three `term`-byte terms that takes disk only where written, as
/// publication 14; frames go in the first term.
struct Sparse {
    file: File,
    path: PathBuf,
    dir: PathBuf,
    term: u64,
}

impl Sparse {
    fn new(name: &str, term: u64) -> Result<Self, Box<dyn std::error::Error>> {
        Self::registered(name, term, 14)
    }

    /// As [`Self::new`], for publication `registration` in the directory of
    /// `name`; its metadata names `registration`.
    fn registered(
        name: &str,
        term: u64,
        registration: i64,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aeron-tools-{name}"));
        std::fs::create_dir_all(dir.join("publications"))?;
        let path = dir.join(format!("publications/{registration}.logbuffer"));
        let file = File::create(&path)?;
        file.set_len(3 * term + 4096)?;
        let m = 3 * term;
        file.write_all_at(&registration.to_le_bytes(), m + 256)?;
        for (at, value) in [
            (264, INITIAL),
            (272, 1408),
            (276, i32::try_from(term)?),
            (280, 4096),
            (284, 32_768),
        ] {
            file.write_all_at(&value.to_le_bytes(), m + at)?;
        }
        Ok(Self {
            file,
            path,
            dir,
            term,
        })
    }

    /// A whole message at `at`.
    fn message(&self, at: u64, payload: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
        self.fragment(at, BEGIN | END, payload)
    }

    /// A data frame with `flags` at `at`.
    fn fragment(
        &self,
        at: u64,
        flags: u8,
        payload: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(at < self.term);
        let length = i32::try_from(32 + payload.len())?;
        self.file.write_all_at(&length.to_le_bytes(), at)?;
        self.file.write_all_at(&[flags], at + 5)?;
        self.file.write_all_at(&1_u16.to_le_bytes(), at + 6)?;
        self.file
            .write_all_at(&i32::try_from(at)?.to_le_bytes(), at + 8)?;
        self.file.write_all_at(&INITIAL.to_le_bytes(), at + 20)?;
        self.file.write_all_at(payload, at + 32)?;
        Ok(())
    }

    /// A padding frame from `at` to `end`: only its header is written.
    fn padding(&self, at: u64, end: u64) -> Result<(), Box<dyn std::error::Error>> {
        let length = i32::try_from(end - at)?;
        self.file.write_all_at(&length.to_le_bytes(), at)?;
        self.file.write_all_at(&[BEGIN | END, 0, 0], at + 5)?;
        self.file
            .write_all_at(&i32::try_from(at)?.to_le_bytes(), at + 8)?;
        self.file.write_all_at(&INITIAL.to_le_bytes(), at + 20)?;
        Ok(())
    }

    /// Bytes that are no frame and not zero, from `from` to `to`.
    fn filler(&self, from: u64, to: u64) -> Result<(), Box<dyn std::error::Error>> {
        self.file
            .write_all_at(&vec![0xee; usize::try_from(to - from)?], from)?;
        Ok(())
    }

    /// A read of the driver whose stream's publisher is at `end`.
    fn read_at(&self, end: u64) -> Result<Snapshot, Box<dyn std::error::Error>> {
        let mut s = clients("md-writer", i64::try_from(end)?);
        s.driver.dir = self.dir.display().to_string();
        Ok(s)
    }

    fn detail(&self, end: u64) -> Result<String, Box<dyn std::error::Error>> {
        let mut m = monitor(self.read_at(end)?);
        open_detail(&mut m);
        Ok(detail(&m))
    }
}

/// Whether this process holds the file of inode `ino` open.
fn held(ino: u64) -> std::io::Result<bool> {
    Ok(std::fs::read_dir("/dev/fd")?
        .flatten()
        .any(|e| std::fs::metadata(e.path()).is_ok_and(|m| m.ino() == ino)))
}

/// A frame lies in one term, so a look back that starts in term 1 reads
/// term 1's bytes only, however full term 0 is.
#[test]
fn the_look_back_stops_at_the_start_of_the_term_it_began_in() -> TestResult {
    const TERM: u64 = 64 * 1024;
    let log = Sparse::new("bound-term", TERM)?;
    // Term 0 is full of bytes that are no frame; term 1 has nothing yet.
    log.filler(0, TERM)?;
    let mut open = ergo_aeron_tools::log::Log::open(&log.path)?;
    let read = open.last_message(i64::try_from(TERM + 32 * 1024)?);
    assert_eq!(read?, None);
    assert!(
        open.bytes_read() <= 32 * 1024 + 4096,
        "{} bytes read",
        open.bytes_read()
    );
    Ok(())
}

/// A message joined from fragments is at most what the look back reads (a
/// mebibyte), so the last message never outgrows the 2 MiB a message may be
/// or the row window's budget: a longer one is not found, and costs no more.
#[test]
fn a_joined_last_message_stays_inside_the_look_back() -> TestResult {
    const TERM: u64 = 4 << 20;
    // Frames of 1408 bytes (the log's MTU): 1376 of payload.
    const FRAME: u64 = 1408;
    let piece = [b'x'; 1376];
    let write = |name: &str, n: u64| -> Result<Sparse, Box<dyn std::error::Error>> {
        let log = Sparse::new(name, TERM)?;
        for i in 0..n {
            let flags = match i {
                0 => BEGIN,
                i if i + 1 == n => END,
                _ => 0,
            };
            log.fragment(i * FRAME, flags, &piece)?;
        }
        Ok(log)
    };
    // 700 fragments, 963 KB: whole, and inside a message's cap.
    let fits = write("joined-fits", 700)?;
    let mut open = ergo_aeron_tools::log::Log::open(&fits.path)?;
    let found = open.last_message(i64::try_from(700 * FRAME)?)?;
    let (at, bytes) = found.ok_or("a message inside the look back was not found")?;
    assert_eq!((at, bytes.len()), (0, 700 * 1376));
    assert!(bytes.len() <= budget::MESSAGE);
    // 1000 fragments, 1.3 MB: its start is further back than the look back.
    let long = write("joined-long", 1000)?;
    let mut open = ergo_aeron_tools::log::Log::open(&long.path)?;
    assert_eq!(open.last_message(i64::try_from(1000 * FRAME)?)?, None);
    assert!(
        open.bytes_read() <= 3 << 20,
        "{} bytes read",
        open.bytes_read()
    );
    Ok(())
}

/// A message of 300 fragments takes 900 reads; they share one open, and the
/// file is closed again when the look back returns.
#[test]
fn a_look_back_opens_the_file_once_and_holds_it_no_longer() -> TestResult {
    const FRAME: u64 = 1408;
    let piece = [b'x'; 1376];
    let log = Sparse::new("opens-once", 1 << 20)?;
    let n = 300;
    for i in 0..n {
        let flags = match i {
            0 => BEGIN,
            i if i + 1 == n => END,
            _ => 0,
        };
        log.fragment(i * FRAME, flags, &piece)?;
    }
    let ino = log.file.metadata()?.ino();
    let mut open = ergo_aeron_tools::log::Log::open(&log.path)?;
    assert_eq!(open.opens(), 0);
    let found = open.last_message(i64::try_from(n * FRAME)?)?;
    assert_eq!(found.map(|(at, b)| (at, b.len())), Some((0, 300 * 1376)));
    assert_eq!(open.opens(), 1, "one open for the whole look back");
    let Sparse { file, .. } = log;
    drop(file);
    assert!(!held(ino)?, "the log is still held after the look back");
    Ok(())
}

#[test]
fn a_log_deleted_during_the_look_back_says_so_for_the_last_message() -> TestResult {
    let log = Sparse::new("gone-last", 64 * 1024)?;
    log.message(0, b"hello")?;
    let mut open = ergo_aeron_tools::log::Log::open(&log.path)?;
    std::fs::remove_file(&log.path)?;
    let why = open
        .last_message(64)
        .err()
        .ok_or("a deleted log was read")?
        .to_string();
    assert!(
        why.contains("deleted or replaced while its last message was being read"),
        "{why}"
    );
    assert!(!why.contains("what was read stands"), "{why}");
    Ok(())
}

/// A `cnc.dat` of just its header that says the driver started at `start_ms`.
fn write_cnc(dir: &std::path::Path, start_ms: i64) -> std::io::Result<()> {
    let mut cnc = vec![0_u8; 256];
    cnc[32..40].copy_from_slice(&start_ms.to_le_bytes());
    std::fs::write(dir.join("cnc.dat"), cnc)
}

#[test]
fn a_snapshot_of_another_driver_start_is_not_read_for_its_last_message() -> TestResult {
    let mut log = Log::new("last-restart")?;
    log.data(0, BEGIN | END, b"first");
    let was = clients("md-writer", 64).driver.start_ms;
    // The driver in the directory started again since the snapshot: a log
    // of the same name may be another publication's.
    write_cnc(&log.dir, was + 5_000)?;
    let (_, text) = log.detail(64)?;
    assert!(
        text.contains("last message: the driver restarted since this read"),
        "{text}"
    );
    assert!(!text.contains("last message: pos "), "{text}");
    // The same start time reads the message as before.
    write_cnc(&log.dir, was)?;
    let (_, text) = log.detail(64)?;
    assert!(text.contains("last message: pos 0  "), "{text}");
    Ok(())
}

#[test]
fn the_look_back_in_a_large_term_stops_after_a_mebibyte() -> TestResult {
    const KIB: u64 = 1024;
    let log = Sparse::new("bound-large", 1024 * KIB * KIB)?;
    let at = 512 * KIB * KIB;
    log.message(at, b"hello")?;
    // Found just before the position, and behind half a mebibyte of
    // padding.
    let text = log.detail(at + 64)?;
    assert!(text.contains(&format!("pos {at}  ")), "{text}");
    log.filler(at + 64, at + 2048 * KIB)?;
    log.padding(at + 64, at + 512 * KIB)?;
    let text = log.detail(at + 512 * KIB)?;
    assert!(text.contains(&format!("pos {at}  ")), "{text}");
    // Two mebibytes back is not looked for, in a term of a gibibyte.
    log.padding(at + 64, at + 2048 * KIB)?;
    let text = log.detail(at + 2048 * KIB)?;
    assert!(text.contains("last message: not in the log"), "{text}");
    Ok(())
}

#[test]
fn the_logs_are_read_never_mapped() -> TestResult {
    // A read of a hole in a sparse file allocates no disk block even through a
    // mapping, so no behaviour test can tell the two apart: scan the source
    // and the dependencies for any mapping call or crate instead.
    fn sources(dir: &std::path::Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                sources(&path, out)?;
            } else {
                out.push(path);
            }
        }
        Ok(())
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("Cargo.toml")];
    sources(&root.join("src"), &mut files)?;
    for file in files {
        let text = std::fs::read_to_string(&file)?.to_lowercase();
        for banned in ["mmap", "memmap", "rustix::mm", "map_anon"] {
            assert!(!text.contains(banned), "{} says {banned}", file.display());
        }
    }
    Ok(())
}

#[test]
fn what_was_never_written_is_not_walked() -> TestResult {
    const KIB: u64 = 1024;
    let log = Sparse::new("bound-sparse", 16 * KIB * KIB)?;
    let end = 8 * KIB * KIB;
    let at = end - 256 * KIB;
    log.message(at, b"far")?;
    log.padding(at + 64, end)?;
    log.file.sync_all()?;
    let blocks = log.file.metadata()?.blocks();
    // A quarter of a mebibyte of never-written file below the position: the
    // walk stops there, and does not go on through it to the frames behind.
    let text = log.detail(end)?;
    assert!(text.contains("last message: not in the log"), "{text}");
    log.file.sync_all()?;
    assert_eq!(log.file.metadata()?.blocks(), blocks, "pages were written");
    Ok(())
}

#[test]
fn a_long_last_message_is_read_from_its_first_bytes_only() -> TestResult {
    let log = Sparse::new("bound-long", 1024 * 1024)?;
    // One frame's payload is at most the MTU, so a long message is fragments.
    let part = vec![0x5a; 1376];
    let (mut at, parts) = (0, 64);
    for n in 0..parts {
        log.message(at, &part)?;
        let flags = match n {
            0 => BEGIN,
            n if n == parts - 1 => END,
            _ => 0,
        };
        log.file.write_all_at(&[flags], at + 5)?;
        at += 1408;
    }
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .path(format!(
            "{}/../sbe/tests/fixtures/schemas/car.xml",
            env!("CARGO_MANIFEST_DIR")
        ))?
        .build()?;
    let mut m = Monitor::new(BUILT).with_schemas(std::sync::Arc::new(catalogue));
    m.update(log.read_at(at)?);
    open_detail(&mut m);
    let text = detail(&m);
    assert!(
        text.contains("pos 0  ") && text.contains("88064 B"),
        "{text}"
    );
    // As on the Messages tab, the row is read from a message's first
    // `DECODE_INPUT` bytes (not shown as raw bytes whatever its length), and
    // the detail says so beside the length, as its line is cut shorter.
    let window = budget::DECODE_INPUT;
    assert!(
        text.contains(&format!("88064 B (read from its first {window} B)")),
        "{text}"
    );
    assert!(text.contains(": Text \"ZZZZ"), "{text}");
    Ok(())
}

#[test]
fn no_log_is_held_after_it_is_read_or_after_its_stream_closes() -> TestResult {
    let log = Sparse::new("bound-closed", 64 * 1024)?;
    log.message(0, b"hello")?;
    let ino = log.file.metadata()?.ino();
    assert!(held(ino)?, "the check sees an open file");
    let read = log.read_at(64)?;
    let Sparse { file, path, .. } = log;
    drop(file);
    assert!(!held(ino)?, "and a closed one");
    let mut m = monitor(read.clone());
    open_detail(&mut m);
    m.update(read.clone());
    assert!(detail(&m).contains("5 B"), "{}", detail(&m));
    assert!(!held(ino)?, "held while the detail is open");
    // The driver removes the log, then the stream's counters.
    std::fs::remove_file(&path)?;
    m.update(read);
    assert!(detail(&m).contains("cannot read"), "{}", detail(&m));
    m.update(healthy(2_000));
    assert!(m.screen().detail.is_none_or(|d| d.is_empty()));
    Ok(())
}

#[test]
fn after_a_driver_restart_only_the_new_log_is_read() -> TestResult {
    let old = Sparse::new("bound-restart", 64 * 1024)?;
    old.message(0, b"old")?;
    let ino = old.file.metadata()?.ino();
    let mut m = monitor(old.read_at(64)?);
    open_detail(&mut m);
    assert!(detail(&m).contains("3 B"), "{}", detail(&m));
    // The restarted driver: a new file put over the old one's path, another
    // start time. It is made while the old file exists, so the two never
    // share an inode, whatever the file system reuses.
    let new = Sparse::new("bound-restart-new", 64 * 1024)?;
    new.message(0, b"fresh")?;
    std::fs::rename(&new.path, &old.path)?;
    let mut s = old.read_at(64)?;
    drop(old);
    s.driver.pid += 1;
    s.driver.start_ms += 1_000;
    m.update(s);
    assert!(detail(&m).contains("5 B"), "{}", detail(&m));
    assert!(!held(ino)?, "the old log is still open");
    Ok(())
}

#[test]
fn a_lone_last_fragment_is_not_joined_to_the_message_before_it() -> TestResult {
    let log = Sparse::new("bound-orphan", 64 * 1024)?;
    log.message(0, b"good")?;
    // The first fragments of the next message are gone: only its END is left.
    log.message(64, b"tail")?;
    log.file.write_all_at(&[END], 64 + 5)?;
    let text = log.detail(128)?;
    assert!(
        text.contains("last message: pos 0  ") && text.contains("UTC  4 B"),
        "{text}"
    );
    Ok(())
}

#[test]
fn a_log_that_names_another_registration_is_not_read() -> TestResult {
    let log = Sparse::new("bound-registration", 64 * 1024)?;
    log.message(0, b"hello")?;
    // A driver that restarted in the directory and reused the file name.
    log.file
        .write_all_at(&99_i64.to_le_bytes(), 3 * 64 * 1024 + 256)?;
    let text = log.detail(64)?;
    assert!(text.contains("registration id 99"), "{text}");
    assert!(
        !text.contains("5 B") && !text.contains("term length"),
        "{text}"
    );
    Ok(())
}

#[test]
fn two_channels_of_one_stream_and_session_each_show_their_own_log() -> TestResult {
    let ipc = Sparse::new("bound-channels", 64 * 1024)?;
    let udp = Sparse::registered("bound-channels", 128 * 1024, 15)?;
    ipc.message(0, b"ipc")?;
    udp.message(0, b"udp-msg")?;
    let mut s = ipc.read_at(64)?;
    s.counters.push(position(
        110,
        12,
        15,
        (SESSION, STREAM),
        "aeron:udp?endpoint=h:1",
        64,
    ));
    let mut m = monitor(s);
    on(&mut m, Tab::Streams);
    let mut seen = Vec::new();
    for _ in 0..2 {
        m.apply(Action::Open);
        let text = detail(&m);
        let (term, size) = if text.contains("channel: aeron:udp") {
            ("131072", "UTC  7 B")
        } else {
            ("65536", "UTC  3 B")
        };
        assert!(text.contains(&format!("term length: {term}")), "{text}");
        assert!(text.contains(size), "{text}");
        seen.push(term);
        m.apply(Action::Back);
        m.apply(Action::Down);
    }
    assert_eq!(seen.len(), 2);
    assert_ne!(seen[0], seen[1], "both rows read the same log");
    Ok(())
}

// ── on a live driver ────────────────────────────────────────────────────

fn named(
    fx: &Fixture,
    name: Option<&std::ffi::CStr>,
) -> Result<(AeronContext, Aeron), Box<dyn std::error::Error>> {
    let ctx = AeronContext::new()?;
    ctx.set_dir(&fx.cdir)?;
    if let Some(name) = name {
        ctx.set_client_name(name)?;
    }
    let aeron = Aeron::new(&ctx)?;
    aeron.start()?;
    Ok((ctx, aeron))
}

/// The driver's own counters name the clients, and the log it wrote holds the
/// last message: which counters carry the owner id is Aeron's choice.
#[test]
fn a_live_streams_clients_and_last_message_are_read() -> TestResult {
    let root = env!("CARGO_MANIFEST_DIR");
    let fx = Fixture::start("streams-detail")?;
    let (_pub_ctx, publisher) = named(&fx, Some(c"md-writer"))?;
    let (_rec_ctx, recorder) = named(&fx, Some(c"recorder"))?;
    let (_anon_ctx, anonymous) = named(&fx, None)?;
    let uri = c"aeron:ipc?term-length=65536";
    let timeout = Duration::from_secs(5);
    let _a = recorder.add_subscription(uri, 3201, timeout)?;
    let _b = anonymous.add_subscription(uri, 3201, timeout)?;
    let p = publisher.add_publication(uri, 3201, timeout)?;
    let car = std::fs::read(format!("{root}/../sbe/inspect/tests/book/car.bin"))?;
    let until = Instant::now() + timeout;
    let mut sent = 0;
    while sent < 3 && Instant::now() < until {
        if p.offer(&car).is_ok() {
            sent += 1;
        }
    }
    let snapshot = fx.wait_for(|s| {
        s.counters.iter().any(|c| c.type_id == 12 && c.value >= 480)
            && ["name=md-writer", "name=recorder"]
                .iter()
                .all(|n| s.counters.iter().any(|c| c.label.contains(n)))
            // The nameless client's heartbeat label is filled in last.
            && s
                .counters
                .iter()
                .filter(|c| c.type_id == 11 && c.label.contains("version="))
                .count()
                >= 3
    })?;
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .path(format!("{root}/../sbe/tests/fixtures/schemas/car.xml"))?
        .build()?;
    let mut m = Monitor::new(BUILT).with_schemas(std::sync::Arc::new(catalogue));
    m.update(snapshot);
    open_detail(&mut m);
    let text = detail(&m);
    assert!(text.contains("(md-writer 1.54.4)"), "{text}");
    assert!(text.contains("(recorder 1.54.4)"), "{text}");
    assert!(text.contains("(no name, 1.54.4)"), "{text}");
    assert!(text.contains("behind 480"), "{text}");
    assert!(
        text.contains("last message: pos 320  ") && text.contains("108 B"),
        "{text}"
    );
    assert!(text.contains(": Exact Car {"), "{text}");
    assert!(text.contains("serialNumber"), "{text}");
    // On a small terminal the clients lead and the log's summary stays put.
    let screen = render(&m, 80, 24)?;
    for want in ["publisher:", "log summary", "term length: 65536", "tail 2:"] {
        assert!(screen.contains(want), "{want:?} not on screen:\n{screen}");
    }
    // A tall one shows every field in its place, with nothing pinned.
    let screen = render(&m, 200, 60)?;
    assert!(!screen.contains("log summary"), "{screen}");
    assert!(screen.contains("term length: 65536"), "{screen}");
    // The next read shows the next message.
    while p.offer(b"later").is_err() && Instant::now() < until {}
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value >= 544))?;
    m.update(read(&fx.dir, 0)?);
    let text = detail(&m);
    assert!(text.contains("last message: pos 480  "), "{text}");
    Ok(())
}

/// Archive traffic beside data, by stream id: 10 is a control request from an
/// `archive-client`, 20 is published by an archive, 30 by a client with no
/// name, 1001 is data the archive only records, 1002 data an `archive-client`
/// publishes.
fn archive_mix() -> Snapshot {
    let mut s = healthy(1_764_417_871_220);
    for (counter, stream, client) in [
        (100, 10, 4),
        (110, 20, 3),
        (120, 30, 6),
        (130, 1001, 7),
        (140, 1002, 4),
    ] {
        let reg = i64::from(counter);
        s.counters.extend([
            position(counter, 12, reg, (1, stream), "aeron:ipc", 64),
            position(counter + 1, 1, reg, (1, stream), "aeron:ipc", 65_536),
        ]);
        owner(&mut s, counter, client);
        owner(&mut s, counter + 1, client);
    }
    s.counters.extend([
        position(102, 4, 50, (1, 10), "aeron:ipc", 64),
        position(112, 4, 51, (1, 20), "aeron:ipc", 64),
        position(135, 4, 52, (1, 1001), "aeron:ipc", 64),
        Counter {
            id: 204,
            type_id: 101,
            value: 0,
            label: "Archive Errors - archiveId=9 version=1.54.4 commit=0".into(),
            stream: None,
        },
    ]);
    owner(&mut s, 102, 3);
    owner(&mut s, 112, 4);
    owner(&mut s, 135, 3);
    s.details.insert(
        204,
        CounterDetail {
            key: 9_i64.to_le_bytes().to_vec(),
            registration_id: 53,
            owner_id: 3,
        },
    );
    for (counter, client, name) in [
        (200, 3, "archive archiveId=9"),
        (201, 4, "archive-client"),
        (202, 6, ""),
        (203, 7, "md-writer"),
    ] {
        heartbeat(
            &mut s,
            counter,
            client,
            &format!(" name={name} version=1.54.4 commit=0"),
            100,
        );
    }
    s
}

fn column(table: &ergo_aeron_tools::Table) -> Vec<&str> {
    table
        .rows
        .iter()
        .filter_map(|r| r.first().map(String::as_str))
        .collect()
}

const ALL: [&str; 5] = ["10", "20", "30", "1001", "1002"];
const DATA_FIRST: [&str; 5] = ["30", "1001", "1002", "10", "20"];
const DATA: [&str; 3] = ["30", "1001", "1002"];

#[test]
fn archive_streams_are_shown_sorted_last_or_hidden_and_counted() -> TestResult {
    for (mode, want, says) in [
        (ArchiveStreams::Show, &ALL[..], "archive streams: 2 shown"),
        (
            ArchiveStreams::Bottom,
            &DATA_FIRST[..],
            "archive streams: 2 sorted last",
        ),
        (ArchiveStreams::Hide, &DATA[..], "archive streams: 2 hidden"),
    ] {
        let mut m = Monitor::new(BUILT).with_archive_controls(mode, Vec::new());
        m.update(archive_mix());
        on(&mut m, Tab::Streams);
        assert_eq!(column(&m.screen().table), want, "{mode:?}");
        let drawn = render(&m, 120, 30)?;
        assert!(drawn.contains(says), "{says:?} not on screen:\n{drawn}");
    }
    Ok(())
}

#[test]
fn the_key_cycles_the_modes_and_the_selection_follows_its_stream() {
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Show, Vec::new());
    m.update(archive_mix());
    on(&mut m, Tab::Streams);
    m.apply(Action::Bottom);
    for want in [&DATA_FIRST[..], &DATA[..], &ALL[..]] {
        m.key(Key::Char('A'));
        let screen = m.screen();
        assert_eq!(column(&screen.table), want);
        let selected = screen.selected.and_then(|i| screen.table.rows.get(i));
        assert_eq!(
            selected.and_then(|r| r.first()).map(String::as_str),
            Some("1002")
        );
    }
}

#[test]
fn a_column_sort_keeps_archive_streams_last() {
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Bottom, Vec::new());
    m.update(archive_mix());
    on(&mut m, Tab::Streams);
    // Ascending by stream id: unaided, 10 and 20 would come first.
    m.apply(Action::SortBy(0));
    assert_eq!(column(&m.screen().table), DATA_FIRST);
    // Descending changes both groups' order while leaving Archive traffic last.
    m.apply(Action::SortBy(0));
    assert_eq!(
        column(&m.screen().table),
        ["1002", "1001", "30", "20", "10"]
    );
}

#[test]
fn hide_needs_a_live_archive_heartbeat_and_corroborating_counter() -> TestResult {
    let mut visible = Vec::new();
    for (case, name, age, counter_owner, archive_id) in [
        ("confirmed", "9", 100, 3, 9_i64),
        ("malformed name", "debug", 100, 3, 9),
        ("different owner", "9", 100, 7, 9),
        ("different Archive ID", "9", 100, 3, 8),
        ("stale heartbeat", "9", 20_000, 3, 9),
    ] {
        let mut s = archive_mix();
        s.counters.retain(|c| c.id != 200);
        heartbeat(
            &mut s,
            200,
            3,
            &format!(" name=archive archiveId={name} version=1.54.4 commit=0"),
            age,
        );
        let error = s
            .counters
            .iter_mut()
            .find(|c| c.id == 204)
            .ok_or("no Archive counter")?;
        error.label = format!("Archive Errors - archiveId={archive_id} version=1.54.4 commit=0");
        let evidence = s.details.get_mut(&204).ok_or("no Archive metadata")?;
        evidence.owner_id = counter_owner;
        evidence.key = archive_id.to_le_bytes().to_vec();
        let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
        m.update(s);
        on(&mut m, Tab::Streams);
        if column(&m.screen().table).contains(&"20") {
            visible.push(case);
        }
    }
    assert_eq!(
        visible,
        [
            "malformed name",
            "different owner",
            "different Archive ID",
            "stale heartbeat"
        ]
    );
    Ok(())
}

#[test]
fn an_archive_subscriber_does_not_make_an_application_publication_a_control_request() {
    let mut s = archive_mix();
    // The application publisher and the Archive subscriber share IPC stream 10.
    owner(&mut s, 100, 7);
    owner(&mut s, 101, 7);
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
    m.update(s);
    on(&mut m, Tab::Streams);
    assert_eq!(column(&m.screen().table), ["10", "30", "1001", "1002"]);
}

/// A read that did not reach every counter identifies no Archive stream,
/// however its note is worded.
#[test]
fn a_cut_counter_read_hides_no_archive_stream() {
    let mut s = archive_mix();
    s.counters_cut = true;
    s.notes.push("the scan stopped early".into());
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
    m.update(s);
    on(&mut m, Tab::Streams);
    assert_eq!(column(&m.screen().table), ALL);
}

#[test]
fn a_heartbeat_written_during_the_read_still_identifies_archive_streams() -> TestResult {
    let mut s = archive_mix();
    let during_read = s.taken_ms + 1;
    for id in [200, 201] {
        s.counters
            .iter_mut()
            .find(|c| c.id == id && c.type_id == 11)
            .ok_or("missing Archive or request client heartbeat")?
            .value = during_read;
    }
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
    m.update(s);
    on(&mut m, Tab::Streams);
    assert_eq!(column(&m.screen().table), DATA);
    Ok(())
}

#[test]
fn hide_preserves_lagging_and_stopped_archive_streams() -> TestResult {
    use ergo_aeron_tools::Verdict;
    use ergo_aeron_tools::style::{Role, row_look};

    for (reason, pub_pos, connected, role, verdict) in [
        ("low headroom", 65_000, true, Role::Warn, Verdict::Ok),
        ("zero headroom", 65_536, true, Role::Error, Verdict::Warn),
        ("no IPC subscriber", 64, false, Role::Error, Verdict::Ok),
    ] {
        let mut s = archive_mix();
        common::set(&mut s, 110, pub_pos);
        if !connected {
            s.counters.retain(|c| c.id != 112);
        }
        let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
        m.update(s.clone());
        on(&mut m, Tab::Streams);
        let screen = m.screen();
        assert_eq!(screen.health.verdict, verdict, "{reason}");
        if verdict == Verdict::Warn {
            assert_eq!(
                screen.health.reasons,
                [
                    "IPC stream 20 session 1: publisher at its limit, slowest subscriber 65472 bytes behind"
                ]
            );
        } else {
            assert!(screen.health.reasons.is_empty(), "{reason}");
        }
        let t = screen.table;
        assert_eq!(column(&t), ["20", "30", "1001", "1002"], "{reason}");
        assert!(
            screen
                .messages
                .contains("archive streams: 1 hidden in sample (2 identified)"),
            "{reason}: {}",
            screen.messages
        );
        let row = t.rows.first().ok_or("missing warned Archive row")?;
        assert_eq!(
            row_look(Tab::Streams, &t.columns, row).map(|look| look.role),
            Some(role),
            "{reason}"
        );
        assert_eq!(
            cli_streams(&["--archive-streams", "hide"], &s)?,
            [20, 30, 1001, 1002],
            "{reason}"
        );
        let rows = picker_rows(&mut m)?;
        assert_eq!(
            rows.first().and_then(|row| row.first()).map(String::as_str),
            Some("20"),
            "{reason}"
        );
        assert!(
            m.screen()
                .messages
                .contains("1 archive stream hidden from the picker"),
            "{reason}"
        );
    }
    Ok(())
}

#[test]
fn hiding_the_selected_archive_row_closes_and_resets_its_detail() {
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Bottom, Vec::new());
    m.update(archive_mix());
    on(&mut m, Tab::Streams);
    m.apply(Action::Bottom);
    m.apply(Action::Open);
    m.apply(Action::DetailDown);
    assert!(detail(&m).contains("archive archiveId=9"));
    assert!(m.screen().detail_scroll > 0);

    m.key(Key::Char('A'));
    let screen = m.screen();
    assert_eq!(column(&screen.table), DATA);
    assert!(screen.detail.is_none(), "{:?}", screen.detail);
    m.apply(Action::Open);
    assert!(m.screen().detail.is_some());
    assert_eq!(m.screen().detail_scroll, 0);
}

#[test]
fn a_refresh_that_hides_the_recovered_archive_row_closes_and_resets_its_detail() -> TestResult {
    let mut lagging = archive_mix();
    common::set(&mut lagging, 110, 65_000);
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
    m.update(lagging);
    open_detail(&mut m);
    assert_eq!(column(&m.screen().table), ["20", "30", "1001", "1002"]);
    let opened = m.screen().detail.ok_or("Archive detail did not open")?;
    assert!(
        opened
            .iter()
            .any(|(_, text)| text.contains("archive archiveId=9"))
    );
    m.apply(Action::DetailDown);
    assert!(m.screen().detail_scroll > 0);

    let mut recovered = archive_mix();
    recovered.taken_ms += 1;
    m.update(recovered);
    let screen = m.screen();
    assert_eq!(column(&screen.table), DATA);
    assert!(screen.detail.is_none(), "{:?}", screen.detail);
    m.apply(Action::Open);
    assert!(m.screen().detail.is_some());
    assert_eq!(m.screen().detail_scroll, 0);
    Ok(())
}

#[test]
fn streams_status_distinguishes_visible_rows_from_the_sample_total() -> TestResult {
    for (mode, verb) in [
        (ArchiveStreams::Show, "shown"),
        (ArchiveStreams::Bottom, "sorted last"),
    ] {
        let mut m = Monitor::new(BUILT).with_archive_controls(mode, Vec::new());
        m.update(archive_mix());
        on(&mut m, Tab::Streams);
        m.apply(Action::Search);
        for c in "md-writer".chars() {
            m.apply(Action::Input(c));
        }
        m.apply(Action::InputDone);
        assert_eq!(column(&m.screen().table), ["1001"]);
        let drawn = render(&m, 120, 30)?;
        assert!(
            drawn.contains(&format!(
                "archive streams: 0 {verb} of 2 identified in sample"
            )),
            "{drawn}"
        );
    }
    Ok(())
}

#[test]
fn the_picker_leaves_hidden_archive_streams_out_and_says_how_many() -> TestResult {
    for (mode, want) in [
        (ArchiveStreams::Bottom, &DATA_FIRST[..]),
        (ArchiveStreams::Hide, &DATA[..]),
    ] {
        let mut m = Monitor::new(BUILT).with_archive_controls(mode, vec!["10@aeron:ipc".parse()?]);
        m.update(archive_mix());
        on(&mut m, Tab::Messages);
        m.key(Key::Char('w'));
        let drawn = render(&m, 120, 30)?;
        assert_eq!(
            drawn.contains("2 archive streams hidden"),
            mode == ArchiveStreams::Hide,
            "{drawn}"
        );
        let screen = m.screen();
        let picker = screen.picker.ok_or("no picker")?;
        assert_eq!(column(&picker.table), want, "{mode:?}");
        assert_eq!(
            screen.messages.contains("2 archive streams hidden"),
            mode == ArchiveStreams::Hide,
            "{}",
            screen.messages
        );
    }
    Ok(())
}

#[test]
fn a_full_stream_picker_shows_its_hidden_archive_count_inside_the_popup() -> TestResult {
    let mut s = archive_mix();
    s.counters.retain(|c| !(100..=102).contains(&c.id));
    for n in 0..22 {
        s.counters.push(position(
            300 + n,
            12,
            300 + i64::from(n),
            (1, 2000 + n),
            "aeron:udp?endpoint=127.0.0.1:40123",
            64,
        ));
    }
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
    m.update(s);
    on(&mut m, Tab::Messages);
    m.key(Key::Char('w'));
    let picker = m.screen().picker.ok_or("no stream picker")?;
    assert_eq!(picker.table.rows.len(), 25);
    for _ in 0..24 {
        m.key(Key::Down);
    }
    let drawn = render(&m, 80, 30)?;
    assert!(
        drawn.contains("2021"),
        "last candidate is offscreen:\n{drawn}"
    );
    assert!(
        drawn.lines().any(|line| {
            line.contains("1 archive stream hidden from the picker")
                && line.contains(['│', '┌', '└'])
        }),
        "no notice inside the picker:\n{drawn}"
    );
    Ok(())
}

const MDC_PUBLICATION: &str = "aeron:udp?control=127.0.0.1:40123|control-mode=dynamic";
const MDC_IMAGE: &str = "aeron:udp?endpoint=127.0.0.1:40124|control=127.0.0.1:40123";
const PUBLICATION_BODY: &str = "from-publisher-log";
const IMAGE_BODY: &str = "from-local-image-log";

/// Write the `CnC` metadata and values a tap reads. Unallocated gaps are reclaimed
/// records; the final slot is unused, so a shorter scan can report a partial read.
fn write_tap_sample(dir: &std::path::Path, s: &Snapshot, slots: usize) -> TestResult {
    use std::io::Write as _;
    const RING: usize = 776;
    const RECORD: usize = 512;
    const VALUE: usize = 128;
    let mut header = [0_u8; 128 + RING];
    for (i, field) in [
        BUILT.cnc_version,
        i32::try_from(RING)?,
        0,
        i32::try_from(slots * RECORD)?,
        i32::try_from(slots * VALUE)?,
    ]
    .into_iter()
    .enumerate()
    {
        header[i * 4..i * 4 + 4].copy_from_slice(&field.to_le_bytes());
    }
    header[24..32].copy_from_slice(&s.driver.client_liveness_timeout_ns.to_le_bytes());
    header[32..40].copy_from_slice(&s.driver.start_ms.to_le_bytes());
    header[40..48].copy_from_slice(&s.driver.pid.to_le_bytes());
    header[776..784].copy_from_slice(&s.driver.heartbeat_ms.to_le_bytes());
    let mut metadata = vec![[0_u8; RECORD]; slots];
    let mut values = vec![[0_u8; VALUE]; slots];
    for record in &mut metadata[..slots - 1] {
        record[..4].copy_from_slice(&(-1_i32).to_le_bytes());
    }
    for c in &s.counters {
        let id = usize::try_from(c.id)?;
        let record = &mut metadata[id];
        record[..4].copy_from_slice(&1_i32.to_le_bytes());
        record[4..8].copy_from_slice(&c.type_id.to_le_bytes());
        record[128..132].copy_from_slice(&i32::try_from(c.label.len())?.to_le_bytes());
        record[132..132 + c.label.len()].copy_from_slice(c.label.as_bytes());
        let detail = s.details.get(&c.id);
        let value = &mut values[id];
        value[..8].copy_from_slice(&c.value.to_le_bytes());
        value[16..24].copy_from_slice(&detail.map_or(-1, |d| d.owner_id).to_le_bytes());
        if let Some(k) = &c.stream {
            record[16..24].copy_from_slice(&k.registration_id.to_le_bytes());
            record[24..28].copy_from_slice(&k.session_id.to_le_bytes());
            record[28..32].copy_from_slice(&k.stream_id.to_le_bytes());
            record[32..36].copy_from_slice(&i32::try_from(k.channel.len())?.to_le_bytes());
            record[36..36 + k.channel.len()].copy_from_slice(k.channel.as_bytes());
            value[8..16].copy_from_slice(&k.registration_id.to_le_bytes());
        } else if let Some(d) = detail {
            record[16..16 + d.key.len()].copy_from_slice(&d.key);
            value[8..16].copy_from_slice(&d.registration_id.to_le_bytes());
        }
    }
    let mut file = std::io::BufWriter::new(File::create(dir.join("cnc.dat"))?);
    file.write_all(&header)?;
    for record in &metadata {
        file.write_all(record)?;
    }
    for value in &values {
        file.write_all(value)?;
    }
    file.flush()?;
    Ok(())
}

/// One driver's `CnC` and separate retained logs for an MDC publication and the
/// image of its local subscription. The image key carries the subscription URI.
fn mdc_tap_sample(case: &str, archived: bool) -> Result<Snapshot, Box<dyn std::error::Error>> {
    let name = format!("{case}-{}", std::process::id());
    let publication = Sparse::registered(&name, 65_536, 110)?;
    let image = Sparse::registered(&name, 65_536, 60)?;
    std::fs::create_dir_all(image.dir.join("images"))?;
    std::fs::rename(&image.path, image.dir.join("images/60.logbuffer"))?;
    for (log, body) in [(&publication, PUBLICATION_BODY), (&image, IMAGE_BODY)] {
        log.message(0, serde_json::json!({ "tap": body }).to_string().as_bytes())?;
        log.file.write_all_at(&1_i32.to_le_bytes(), 12)?;
        log.file.write_all_at(&20_i32.to_le_bytes(), 16)?;
    }
    let now = ergo_aeron_tools::now_ms();
    let mut s = healthy(now);
    if archived {
        s = archive_mix();
        s.counters
            .retain(|c| c.type_id == 0 || matches!(c.id, 200 | 204));
        s.taken_ms = now;
        s.driver.heartbeat_ms = now - 1;
        s.driver.start_ms = now - 60_000;
        common::set(&mut s, 200, now - 100);
        owner(&mut s, 110, 3);
        owner(&mut s, 111, 3);
    }
    s.counters.extend([
        position(110, 12, 110, (1, 20), MDC_PUBLICATION, 64),
        position(111, 1, 110, (1, 20), MDC_PUBLICATION, 65_536),
        position(112, 2, 110, (1, 20), MDC_PUBLICATION, 64),
        position(150, 5, 60, (1, 20), MDC_IMAGE, 64),
        position(151, 3, 60, (1, 20), MDC_IMAGE, 64),
    ]);
    write_tap_sample(&publication.dir, &s, 256)?;
    Ok(read(&publication.dir, now)?)
}

struct TapTerminal(std::process::Child);

impl Drop for TapTerminal {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Reassemble the Messages status line from Ratatui's cursor updates. On a
/// redraw, matching characters stay in place, even within a URI.
fn tapped_status(output: &str) -> Result<String, Box<dyn std::error::Error>> {
    let tokens = regex::Regex::new(r"\x1b\[([0-9]+);([0-9]+)H|\x1b\[[0-?]*[ -/]*[@-~]|[^\x1b]+")?;
    let (mut row, mut col) = (0, 0);
    let mut status = [' '; 200];
    for token in tokens.captures_iter(output) {
        if let (Some(y), Some(x)) = (token.get(1), token.get(2)) {
            row = y.as_str().parse::<usize>()?;
            col = x.as_str().parse::<usize>()?.saturating_sub(1);
        } else if row == 5 && !token[0].starts_with('\x1b') {
            for ch in token[0].chars() {
                if let Some(cell) = status.get_mut(col) {
                    *cell = ch;
                }
                col += 1;
            }
        }
    }
    Ok(status.into_iter().collect::<String>().trim_end().to_owned())
}

fn terminal_pick(
    s: &Snapshot,
    mode: &str,
    filter: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    use std::io::{Read as _, Write as _};
    use std::process::{Command, Stdio};

    let dyld = ["DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"]
        .map(|name| std::env::var(name).unwrap_or_default());
    let tool = common::ergo_aeron_tools();
    let bin = tool.get_program().to_string_lossy();
    let line = [
        "sh",
        "-c",
        "stty rows 30 cols 200; [ -z \"$1\" ] || export DYLD_LIBRARY_PATH=\"$1\"; \
         [ -z \"$2\" ] || export DYLD_FALLBACK_LIBRARY_PATH=\"$2\"; shift 2; exec \"$@\"",
        "sh",
        &dyld[0],
        &dyld[1],
        &bin,
        "--no-history",
        "--aeron-dir",
        &s.driver.dir,
        "--tab",
        "messages",
        "--color",
        "never",
        "--archive-streams",
        mode,
    ];
    let mut script = Command::new("script");
    if cfg!(target_os = "macos") {
        script.args(["-q", "/dev/null"]).args(line);
    } else {
        let quoted: Vec<String> = line
            .iter()
            .map(|a| format!("'{}'", a.replace('\'', "'\\''")))
            .collect();
        script.args(["-qfec", &quoted.join(" "), "/dev/null"]);
    }
    for (name, value) in tool.get_envs() {
        if let Some(value) = value {
            script.env(name, value);
        } else {
            script.env_remove(name);
        }
    }
    let mut terminal = TapTerminal(
        script
            .env("TERM", "xterm-256color")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut out = terminal.0.stdout.take().ok_or("no terminal output")?;
    let input = terminal.0.stdin.as_mut().ok_or("no terminal input")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let mut bytes = [0; 4096];
        while let Ok(n) = out.read(&mut bytes) {
            if n == 0 || tx.send(bytes[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut seen = Vec::new();
    let mut capture = |until: &[&str]| -> TestResult {
        let from = seen.len();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && seen.len() < 256 * 1024 {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => seen.extend(chunk),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            let screen = String::from_utf8_lossy(&seen[from..]);
            if until.iter().any(|word| screen.contains(word)) {
                return Ok(());
            }
        }
        Err(format!(
            "waiting for {until:?}, terminal drew {:?}",
            String::from_utf8_lossy(&seen)
        )
        .into())
    };
    capture(&["w pick stream"])?;
    input.write_all(b"w")?;
    capture(&["Enter"])?;
    write!(input, "{filter}\r")?;
    capture(&[PUBLICATION_BODY, IMAGE_BODY, "ambiguous"])?;
    let _ = input.write_all(b"q");
    Ok(String::from_utf8_lossy(&seen).into_owned())
}

#[test]
fn an_mdc_publication_with_its_local_image_still_taps_by_ids() -> TestResult {
    use ergo_aeron_tools::tap::{Start, Tap, log_path};

    let s = mdc_tap_sample("mdc-by-ids", false)?;
    let dir = std::path::Path::new(&s.driver.dir);
    for (other_head, expected, message) in [
        (Some(12), "images/60.logbuffer", IMAGE_BODY),
        (Some(5), "publications/110.logbuffer", PUBLICATION_BODY),
        (None, "publications/110.logbuffer", PUBLICATION_BODY),
    ] {
        let mut read = s.clone();
        read.counters.retain(|c| Some(c.type_id) != other_head);
        let mut tap = Tap::open(dir, &read, 20, Some(1), Start::Retained)?;
        assert_eq!(tap.log_path(), dir.join(expected));
        assert_eq!(log_path(dir, &read, 20, None)?, dir.join(expected));
        let batch = tap.poll(4096)?;
        assert_eq!(batch.messages.len(), 1);
        assert_eq!(
            batch.messages[0].bytes,
            serde_json::json!({ "tap": message }).to_string().as_bytes()
        );
    }
    let output = common::ergo_aeron_tools()
        .arg("--aeron-dir")
        .arg(dir)
        .args([
            "messages",
            "--stream",
            "20",
            "--session",
            "1",
            "--format",
            "json",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = String::from_utf8(output.stdout)?;
    assert!(
        rows.contains(PUBLICATION_BODY) && !rows.contains(IMAGE_BODY),
        "{rows}"
    );
    Ok(())
}

#[test]
fn picking_either_mdc_row_opens_its_own_log() -> TestResult {
    let s = mdc_tap_sample("mdc-by-row", false)?;
    let dir = std::path::Path::new(&s.driver.dir);
    // Prove the UI can display each fixture log before offering both at once.
    for (other_head, filter, channel, kind, body) in [
        (
            5,
            "control-mode",
            MDC_PUBLICATION,
            "publication",
            PUBLICATION_BODY,
        ),
        (12, "endpoint", MDC_IMAGE, "image", IMAGE_BODY),
    ] {
        let mut single = s.clone();
        single.counters.retain(|c| c.type_id != other_head);
        write_tap_sample(dir, &single, 256)?;
        let drawn = terminal_pick(&s, "show", filter)?;
        let status = tapped_status(&drawn)?;
        assert!(
            status.contains(&format!("{channel} ({kind})")) && drawn.contains(body),
            "single-log fixture: {status:?}, {drawn:?}"
        );
    }
    write_tap_sample(dir, &s, 256)?;
    let publication = terminal_pick(&s, "show", "control-mode")?;
    let image = terminal_pick(&s, "show", "endpoint")?;
    let publication_status = tapped_status(&publication)?;
    let image_status = tapped_status(&image)?;
    assert!(
        publication_status.contains(&format!("{MDC_PUBLICATION} (publication)"))
            && publication.contains(PUBLICATION_BODY)
            && !publication.contains(IMAGE_BODY)
            && image_status.contains(&format!("{MDC_IMAGE} (image)"))
            && image.contains(IMAGE_BODY)
            && !image.contains(PUBLICATION_BODY),
        "publication pick: {publication:?}\nimage pick: {image:?}"
    );
    Ok(())
}

#[test]
fn picking_the_image_opens_its_log_instead_of_the_hidden_archive_publication() -> TestResult {
    let s = mdc_tap_sample("mdc-hidden-publication", true)?;
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
    m.update(s.clone());
    on(&mut m, Tab::Messages);
    m.key(Key::Char('w'));
    let screen = m.screen();
    let picker = screen.picker.ok_or("no stream picker")?;
    assert_eq!(column(&picker.table), ["20"]);
    assert!(
        picker
            .table
            .rows
            .iter()
            .flatten()
            .any(|cell| cell == MDC_IMAGE)
    );
    assert!(
        screen
            .messages
            .contains("1 archive stream hidden from the picker")
    );
    let drawn = terminal_pick(&s, "hide", "endpoint")?;
    let status = tapped_status(&drawn)?;
    assert!(
        status.contains(&format!("{MDC_IMAGE} (image)"))
            && drawn.contains(IMAGE_BODY)
            && !drawn.contains(PUBLICATION_BODY)
            && !status.contains("(publication)"),
        "{drawn:?}"
    );
    Ok(())
}

/// The `stream` column of `streams --format json` with `flags`.
fn cli_streams(
    flags: &[&str],
    snapshot: &Snapshot,
) -> Result<Vec<i64>, Box<dyn std::error::Error>> {
    let words = ["ergo-aeron-tools", "streams", "--format", "json"];
    let args = Args::try_parse_from(words.iter().chain(flags))?;
    let command = args.command.as_ref().ok_or("no subcommand")?;
    let mut out = Vec::new();
    assert_eq!(
        run_with(&args, command, &mut out, false, || Ok(snapshot.clone()))?,
        0
    );
    String::from_utf8(out)?
        .lines()
        .map(|line| {
            let row: serde_json::Value = serde_json::from_str(line)?;
            row["stream_id"].as_i64().ok_or_else(|| line.into())
        })
        .collect()
}

#[test]
fn the_streams_command_honours_archive_streams() -> TestResult {
    let s = archive_mix();
    assert_eq!(cli_streams(&[], &s)?, [10, 20, 30, 1001, 1002]);
    let bottom = ["--archive-streams", "bottom"];
    assert_eq!(cli_streams(&bottom, &s)?, [30, 1001, 1002, 10, 20]);
    let hide = ["--archive-streams", "hide"];
    assert_eq!(cli_streams(&hide, &s)?, [30, 1001, 1002]);
    // The active control client's stream id cannot hide an application stream.
    let moved = ["--archive-streams", "hide", "--control-stream", "1001"];
    assert_eq!(cli_streams(&moved, &s)?, [30, 1001, 1002]);

    // Each exclusion protects stream 20 even though its publisher is Archive-owned.
    let mut recorded = s.clone();
    recorded.counters.push(Counter {
        id: 205,
        type_id: ergo_aeron_tools::archive::RECORDING_POSITION_TYPE,
        value: 64,
        label: "rec-pos: 8 1 20 aeron:ipc - archiveId=9".into(),
        stream: None,
    });
    let mut conflicting_owner = s.clone();
    owner(&mut conflicting_owner, 111, 7);
    let mut grouped_logs = s.clone();
    grouped_logs
        .counters
        .push(position(150, 12, 60, (1, 20), "aeron:ipc", 64));
    owner(&mut grouped_logs, 150, 7);
    for (guard, sample) in [
        ("active recording", recorded),
        ("conflicting publisher owners", conflicting_owner),
        ("two publications grouped into one row", grouped_logs),
    ] {
        assert_eq!(
            cli_streams(&hide, &sample)?,
            [20, 30, 1001, 1002],
            "{guard}"
        );
    }

    // Let the reader generate its own partial-scan note with the Archive
    // evidence and streams already read before it reaches the scan limit.
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "aeron-tools-archive-partial-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)?;
    write_tap_sample(&dir, &s, 8193)?;
    let partial = read(&dir, s.taken_ms)?;
    assert!(
        partial
            .notes
            .iter()
            .any(|note| note.starts_with("partial data: counter")),
        "{:?}",
        partial.notes
    );
    let mut m = Monitor::new(BUILT).with_archive_controls(ArchiveStreams::Hide, Vec::new());
    m.update(partial);
    on(&mut m, Tab::Streams);
    assert_eq!(column(&m.screen().table), ALL);
    Ok(())
}

/// The driver reports the heartbeat and Archive counter's owner. The two
/// subscribed publications can flow, so health alone keeps neither visible.
#[test]
fn a_live_archive_named_clients_stream_is_hidden_and_counted() -> TestResult {
    let fx = Fixture::start("archive-streams")?;
    let (_archive_ctx, archive) = named(&fx, Some(c"archive archiveId=7"))?;
    let (_app_ctx, app) = named(&fx, Some(c"md-writer"))?;
    let timeout = Duration::from_secs(5);
    let ipc = c"aeron:ipc";
    let _a = archive.add_publication(ipc, 3201, timeout)?;
    let _b = app.add_publication(ipc, 3202, timeout)?;
    let _a_sub = app.add_subscription(ipc, 3201, timeout)?;
    let _b_sub = app.add_subscription(ipc, 3202, timeout)?;
    let _archive_errors = archive.add_counter(
        101,
        &7_i64.to_le_bytes(),
        "Archive Errors - archiveId=7 version=1.54.4 commit=0",
        timeout,
    )?;
    let archive_client = archive.client_id();
    fx.wait_for(|s| {
        ["name=archive archiveId=7", "name=md-writer"]
            .iter()
            .all(|n| s.counters.iter().any(|c| c.label.contains(n)))
            && s.counters.iter().any(|c| {
                c.type_id == 101
                    && s.details
                        .get(&c.id)
                        .is_some_and(|d| d.owner_id == archive_client)
            })
            && ergo_aeron_tools::streams::streams(s)
                .iter()
                .filter(|st| matches!(st.stream_id, 3201 | 3202) && st.headroom_pct == Some(100.0))
                .count()
                == 2
    })?;
    let out = common::ergo_aeron_tools()
        .arg("--aeron-dir")
        .arg(&fx.dir)
        .args(["streams", "--format", "json", "--archive-streams", "hide"])
        .output()?;
    let (rows, notes) = (
        String::from_utf8(out.stdout)?,
        String::from_utf8(out.stderr)?,
    );
    assert!(out.status.success(), "{notes}");
    assert!(
        rows.contains("\"stream_id\":3202") && !rows.contains("\"stream_id\":3201"),
        "{rows}"
    );
    assert!(notes.contains("1 archive stream hidden"), "{notes}");
    Ok(())
}
