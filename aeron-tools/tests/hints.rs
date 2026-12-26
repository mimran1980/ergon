//! The hint line: every tab shows the keys it takes now, and every key it
//! shows does something there.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy, position};
use ergo_aeron_tools::snapshot::{CounterDetail, ErrorEntry, LossEntry};
use ergo_aeron_tools::tables::Table;
use ergo_aeron_tools::tap::{Batch, Captured};
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::writer::Writes;
use ergo_aeron_tools::{Action, Counter, Key, Monitor, Snapshot, TABS, Tab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

/// The hint line (the fourth) of an 80-column terminal.
fn line(m: &Monitor) -> Result<String, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    Ok((0..80).map(|x| buffer[(x, 3)].symbol()).collect())
}

/// The key a hint names.
fn named(name: &str) -> Option<Key> {
    match name {
        "Space" => Some(Key::Char(' ')),
        "Enter" => Some(Key::Enter),
        "Esc" => Some(Key::Esc),
        "Tab" => Some(Key::Tab),
        _ => {
            let mut chars = name.chars();
            let c = chars.next()?;
            chars.next().is_none().then_some(Key::Char(c))
        }
    }
}

/// The keys the hint line shows: hints are two or more spaces apart, each a
/// key name and what it does. A kept filter's text starts with `/` and a
/// word, which names no key.
fn shown(m: &Monitor) -> Result<Vec<(String, Key)>, Box<dyn std::error::Error>> {
    Ok(line(m)?
        .split("  ")
        .filter_map(|part| {
            let name = part.split_whitespace().next()?;
            Some((name.to_owned(), named(name)?))
        })
        .collect())
}

/// Press `key` on a copy of `m`: whether anything came of it.
fn does_something(m: &Monitor, key: Key) -> Result<(), String> {
    let mut after = m.clone();
    after.key(key);
    let screen = after.screen();
    for refusal in [
        "read-only:",
        "connect first",
        "open a message's preview first",
        "no write actions",
    ] {
        if screen.status.contains(refusal) {
            return Err(format!("refused: {}", screen.status));
        }
    }
    let asked = after.take_tap_request().is_some()
        || after.take_replay_request().is_some()
        || after.take_connect_request().is_some()
        || after.take_copy().is_some();
    if asked || after.quit() || screen != m.screen() {
        Ok(())
    } else {
        Err("nothing changed".into())
    }
}

/// The line shows `want` and none of `not`, and every key it shows works.
fn check(state: &str, m: &Monitor, want: &[&str], not: &[&str]) -> TestResult {
    let text = line(m)?;
    let keys = shown(m)?;
    let names: Vec<&str> = keys.iter().map(|(n, _)| n.as_str()).collect();
    for w in want {
        assert!(names.contains(w), "{state}: no `{w}` in {text:?}");
    }
    for n in not {
        assert!(!names.contains(n), "{state}: `{n}` shown in {text:?}");
    }
    for (name, key) in &keys {
        if let Err(why) = does_something(m, *key) {
            return Err(format!("{state}: `{name}` in {text:?}: {why}").into());
        }
    }
    Ok(())
}

fn on(m: &mut Monitor, tab: Tab) {
    if let Some(at) = TABS.iter().position(|t| t.tab == tab) {
        m.apply(Action::SelectTab(at));
    }
    assert_eq!(m.tab(), tab);
}

fn detail(s: &mut Snapshot, id: i32, key: Vec<u8>, registration_id: i64, owner_id: i64) {
    s.details.insert(
        id,
        CounterDetail {
            key,
            registration_id,
            owner_id,
        },
    );
}

/// One IPC stream of client 4711 with a subscriber of client 4712, and the
/// two heartbeats, on a driver with only these counters.
fn stream() -> Snapshot {
    let mut s = healthy(10_000);
    s.counters.clear();
    let ipc = (77, 1001);
    s.counters.extend([
        position(50, 12, 5, ipc, "aeron:ipc", 4096),
        position(51, 1, 5, ipc, "aeron:ipc", 36_864),
        position(52, 4, 7, ipc, "aeron:ipc", 2048),
    ]);
    for (id, owner) in [(50, 4711), (51, 4711), (52, 4712)] {
        detail(&mut s, id, Vec::new(), 0, owner);
    }
    for (id, client) in [(60, 4711_i64), (61, 4712)] {
        s.counters.push(Counter {
            id,
            type_id: 11,
            value: 9_990,
            label: format!("client-heartbeat: id={client}"),
            stream: None,
        });
        detail(&mut s, id, client.to_le_bytes().to_vec(), client, -1);
    }
    s
}

fn monitor(s: Snapshot) -> Monitor {
    let mut m = Monitor::new(BUILT);
    m.update(s);
    m
}

const COMMON: [&str; 2] = ["?", "q"];

#[test]
fn the_counters_tab_hints() -> TestResult {
    let mut m = monitor(stream());
    check(
        "counters",
        &m,
        &["Enter", "m", "/", "s", "Space", "?", "q"],
        &["w", "f", "a"],
    )?;
    m.apply(Action::Open);
    check(
        "counter detail",
        &m,
        &["f", "r", "]", "Esc", "?"],
        &["q", "w", "["],
    )?;
    m.key(Key::Char(']'));
    check("counter detail, scrolled", &m, &["[", "]"], &[])
}

#[test]
fn the_streams_tab_hints() -> TestResult {
    let mut m = monitor(stream());
    on(&mut m, Tab::Streams);
    check("streams", &m, &["w", "Enter", "/", "?", "q"], &["m", "f"])?;
    assert!(line(&m)?.contains("w messages"), "{}", line(&m)?);
    m.apply(Action::Open);
    check("stream detail", &m, &["w", "]", "Esc", "?"], &["q"])?;
    m.apply(Action::Back);
    m.key(Key::Char('/'));
    m.key(Key::Char('1'));
    m.key(Key::Enter);
    check("streams, filtered", &m, &["w", "Esc"], &["q"])?;
    assert!(line(&m)?.starts_with("/1"), "{}", line(&m)?);
    Ok(())
}

#[test]
fn the_errors_and_loss_tabs_hints() -> TestResult {
    let mut s = healthy(10_000);
    s.errors.push(ErrorEntry {
        count: 1,
        first_ms: 1,
        last_ms: 2,
        message: "boom".into(),
    });
    s.losses.push(LossEntry {
        count: 1,
        bytes: 32,
        first_ms: 1,
        last_ms: 2,
        session_id: 1,
        stream_id: 2,
        channel: "aeron:udp?endpoint=localhost:1".into(),
        source: "localhost:2".into(),
    });
    let mut m = monitor(s);
    for tab in [Tab::Errors, Tab::Loss] {
        on(&mut m, tab);
        check(
            "errors or loss",
            &m,
            &["Enter", "/", "s", "?", "q"],
            &["w", "m"],
        )?;
    }
    // With nothing listed there is nothing to open or sort.
    let mut empty = monitor(healthy(10_000));
    on(&mut empty, Tab::Errors);
    check("no errors", &empty, &COMMON, &["Enter", "s"])
}

#[test]
fn the_driver_tab_hints() -> TestResult {
    let mut m = monitor(healthy(10_000));
    on(&mut m, Tab::Driver);
    check("driver", &m, &["Enter", "?", "q"], &["a", "w"])?;
    let mut writing = Monitor::new(BUILT).with_writes(Writes {
        dir: "/nowhere".into(),
        log: None,
        wait: std::time::Duration::ZERO,
    });
    writing.update(healthy(10_000));
    on(&mut writing, Tab::Driver);
    check("driver --write", &writing, &["a", "Enter"], &[])
}

fn batch() -> Batch {
    Batch {
        messages: (0..2_u8)
            .map(|i| Captured {
                position: i64::from(i) * 64,
                session_id: 77,
                stream_id: 1001,
                bytes: vec![0xab; 8],
            })
            .collect(),
        ..Batch::default()
    }
}

#[test]
fn the_messages_tab_hints() -> TestResult {
    let mut m = monitor(stream());
    on(&mut m, Tab::Messages);
    check(
        "messages, nothing tapped",
        &m,
        &["w", "?", "q"],
        &["i", "Enter", "z", "y"],
    )?;
    assert!(line(&m)?.contains("w pick"), "{}", line(&m)?);
    m.tapped("stream 1001 session 77".into());
    m.take(batch(), 1);
    check(
        "messages",
        &m,
        &["w", "Enter", "i", "/", "?", "q"],
        &["z", "y"],
    )?;
    m.apply(Action::Open);
    check(
        "message preview",
        &m,
        &["/", "z", "y", "Esc", "?"],
        &["w", "q", "n"],
    )?;
    m.key(Key::Char('/'));
    m.key(Key::Char('a'));
    m.key(Key::Enter);
    check("preview searched", &m, &["n", "N", "z", "Esc"], &[])?;
    m.apply(Action::Zoom);
    check("preview full screen", &m, &["z", "y", "Esc"], &[])
}

fn rows() -> Table {
    Table {
        columns: vec!["id"],
        numeric: vec![true],
        rows: vec![vec!["0".into()], vec!["1".into()]],
    }
}

#[test]
fn the_recordings_tab_hints() -> TestResult {
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::Recordings]);
    m.update(healthy(10_000));
    let answered = ergo_aeron_tools::archive::Status::connected(42, "archive 42");
    m.take_archive(Tab::Recordings, rows(), answered);
    on(&mut m, Tab::Recordings);
    // A run given `--control` has a client: `c` detaches it, and says so.
    // Without the archive feature there is no reader, so no client to detach.
    if cfg!(feature = "archive") {
        check("recordings", &m, &["w", "Enter", "?", "q", "c"], &[])?;
        assert!(line(&m)?.contains("c detach"), "{}", line(&m)?);
    } else {
        check("recordings", &m, &["w", "Enter", "?", "q"], &["c"])?;
    }
    assert!(line(&m)?.contains("w replay"), "{}", line(&m)?);

    // The archive seen only in the counters: connect first.
    let mut seen = monitor(archive_in_counters());
    on(&mut seen, Tab::Recordings);
    check("recordings from counters", &seen, &["c", "?", "q"], &["w"])
}

/// A read whose counters show an archive.
fn archive_in_counters() -> Snapshot {
    let mut s = healthy(10_000);
    for (id, type_id, label) in [
        (200, 101, "Archive Errors - archiveId=42"),
        (202, 100, "rec-pos: 4 55 1001 aeron:ipc - archiveId=42"),
    ] {
        s.counters.push(Counter {
            id,
            type_id,
            value: 0,
            label: label.into(),
            stream: None,
        });
    }
    s
}

/// `c` is refused in safe mode, so the key line does not offer it.
#[test]
fn safe_mode_does_not_offer_connect() -> TestResult {
    let mut m = Monitor::new(BUILT).with_safe(Some(ergo_aeron_tools::safe::Safe::forced()));
    m.update(archive_in_counters());
    on(&mut m, Tab::Recordings);
    check(
        "recordings from counters, safe",
        &m,
        &["?", "q"],
        &["c", "w"],
    )
}

#[test]
fn the_replay_tab_hints() -> TestResult {
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::Recordings]);
    m.update(healthy(10_000));
    on(&mut m, Tab::Payload);
    check("nothing replayed", &m, &COMMON, &["w", "i", "Enter"])?;
    m.replaying("recording 0".into());
    m.take_replay(batch(), 1);
    check("replay", &m, &["Enter", "i", "/", "?", "q"], &["w"])?;
    m.apply(Action::Open);
    check("replayed preview", &m, &["z", "y", "Esc"], &[])
}

#[test]
fn the_archive_dir_tab_hints() -> TestResult {
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::ArchiveDir]);
    m.update(healthy(10_000));
    m.take_archive(Tab::ArchiveDir, rows(), "archive dir".into());
    on(&mut m, Tab::ArchiveDir);
    check("archive dir", &m, &["Enter", "/", "s", "?", "q"], &["w"])
}

#[test]
fn help_and_pause_say_how_to_leave() -> TestResult {
    let mut m = monitor(stream());
    m.apply(Action::Pause);
    check("paused", &m, &["Space"], &[])?;
    assert!(line(&m)?.contains("Space resume"), "{}", line(&m)?);
    m.apply(Action::Pause);
    m.apply(Action::Help);
    // The help covers the hint line, so it says its own way out.
    let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    let all: String = (0..24)
        .flat_map(|y| (0..80).map(move |x| (x, y)))
        .map(|at| buffer[at].symbol())
        .collect();
    assert!(all.contains("Esc closes"), "{all}");
    m.key(Key::Esc);
    assert!(!m.screen().help);
    Ok(())
}
