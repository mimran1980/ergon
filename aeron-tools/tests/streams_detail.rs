//! The stream picker, and the Streams detail's clients and last message.

#![cfg(feature = "tui")]

mod common;

use std::ffi::OsString;
use std::fs::File;
use std::os::unix::fs::{FileExt as _, MetadataExt as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::driver::Fixture;
use common::{BUILT, TestResult, healthy, position};
use ergo_aeron_tools::safe::{self, Safe};
use ergo_aeron_tools::snapshot::CounterDetail;
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, Counter, Key, Monitor, Snapshot, TABS, Tab, budget, read};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use rusteron_client::{Aeron, AeronContext, Handlers};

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
        &format!(" name={publisher} version=1.54.3 commit=0"),
        200,
    );
    heartbeat(
        &mut s,
        201,
        9,
        " name=recorder version=1.54.2 commit=0",
        100,
    );
    heartbeat(&mut s, 202, 3, " name= version=1.54.3 commit=0", 300);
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
        "publisher: reg 14  client 7 (md-writer 1.54.3)\n: pos 29280  heartbeat 0.2 s\n",
        "subscriber: reg 5  client 9 (recorder 1.54.2)\n: pos 29280  behind 0  heartbeat 0.1 s\n",
        "subscriber: reg 2  client 3 (no name, 1.54.3)\n: pos 0  behind 29280  heartbeat 0.3 s  SLOWEST\n",
    ] {
        assert!(text.contains(want), "{want:?} not in:\n{text}");
    }
    // Drawn above the fold of an ordinary terminal.
    let screen = render(&m, 120, 30)?;
    for want in [
        "reg 14  client 7 (md-writer 1.54.3)",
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
        text.contains("(other 1.54.3)") && !text.contains("md-writer"),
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
    let none = Handlers::NONE;
    let timeout = Duration::from_secs(5);
    let _a = recorder.add_subscription(uri, 3201, none, none, timeout)?;
    let _b = anonymous.add_subscription(uri, 3201, none, none, timeout)?;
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
    assert!(text.contains("(md-writer 1.54.3)"), "{text}");
    assert!(text.contains("(recorder 1.54.3)"), "{text}");
    assert!(text.contains("(no name, 1.54.3)"), "{text}");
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
