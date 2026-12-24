//! The terminal's parts of phase 3d on the core alone (T21) and on ratatui's
//! test backend (T13): the history picker (spec 8.8) with its filter,
//! and embedded mode's standing `EMBEDDED` mark (spec 8.7, D17).

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy};
use ergo_aeron_tools::history::{Entry, Kind};
use ergo_aeron_tools::monitor::Mode;
use ergo_aeron_tools::tap::Batch;
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, Key, Monitor};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn entry(kind: Kind, value: &str, stream: Option<i32>, schemas: &[&str]) -> Entry {
    Entry {
        kind,
        value: value.into(),
        stream,
        schemas: schemas.iter().map(|s| (*s).to_owned()).collect(),
        at_ms: 1,
    }
}

fn entries() -> Vec<Entry> {
    vec![
        entry(
            Kind::Stream,
            "/dev/shm/aeron-test",
            Some(1001),
            &["/s/car.xml"],
        ),
        entry(
            Kind::Channel,
            "aeron:udp?endpoint=localhost:4000",
            Some(7),
            &["/s/md.xml"],
        ),
        entry(Kind::Schema, "/s/car.xml", None, &[]),
        entry(Kind::AeronDir, "/dev/shm/aeron-test", None, &[]),
        // Another driver's stream: not offered here.
        entry(Kind::Stream, "/dev/shm/other", Some(9), &[]),
    ]
}

fn monitor(embedded: bool) -> Monitor {
    let mode = if embedded {
        Mode::Embedded
    } else {
        Mode::Attached
    };
    let mut m = Monitor::new(BUILT).with_history(entries()).with_mode(mode);
    m.update(healthy(10_000));
    m
}

fn values(m: &Monitor) -> Vec<String> {
    m.screen()
        .picker
        .map(|p| p.table.rows.iter().map(|r| r[1].clone()).collect())
        .unwrap_or_default()
}

#[test]
fn the_picker_offers_this_drivers_streams_channels_when_embedded_and_schemas() {
    let mut attached = monitor(false);
    attached.apply(Action::History);
    assert_eq!(
        values(&attached),
        ["/dev/shm/aeron-test", "/s/car.xml"],
        "attached: its own streams and the schemas"
    );
    let mut embedded = monitor(true);
    embedded.apply(Action::History);
    assert_eq!(
        values(&embedded),
        [
            "/dev/shm/aeron-test",
            "aeron:udp?endpoint=localhost:4000",
            "/s/car.xml"
        ]
    );
}

#[test]
fn typing_filters_the_picker_and_enter_picks_once() {
    let mut m = monitor(true);
    m.apply(Action::History);
    assert!(m.screen().editing, "typing goes to the picker");
    // `q` is text here, not quit.
    for c in "udpq".chars() {
        m.key(Key::Char(c));
    }
    assert!(!m.quit());
    assert!(values(&m).is_empty(), "{:?}", values(&m));
    m.key(Key::Backspace);
    assert_eq!(values(&m), ["aeron:udp?endpoint=localhost:4000"]);
    let hits = m.screen().picker.map(|p| p.hits).unwrap_or_default();
    assert!(
        !hits.is_empty() && hits[0].iter().any(|h| !h.is_empty()),
        "{hits:?}"
    );
    m.key(Key::Enter);
    assert!(m.screen().picker.is_none());
    assert!(!m.screen().editing);
    let picked = m.take_pick();
    assert_eq!(picked.map(|e| e.kind), Some(Kind::Channel));
    assert!(m.take_pick().is_none(), "picked twice");
}

#[test]
fn arrows_move_in_the_picker_and_esc_closes_it_without_a_pick() {
    let mut m = monitor(true);
    m.apply(Action::History);
    assert_eq!(m.screen().picker.map(|p| p.selected), Some(0));
    m.key(Key::Down);
    m.key(Key::Down);
    m.key(Key::Down);
    assert_eq!(
        m.screen().picker.map(|p| p.selected),
        Some(2),
        "stops at the last"
    );
    m.key(Key::Up);
    assert_eq!(m.screen().picker.map(|p| p.selected), Some(1));
    m.key(Key::Esc);
    assert!(m.screen().picker.is_none());
    assert!(m.take_pick().is_none());
    assert!(!m.quit(), "Esc closed the picker, not the screen");
    // Enter on an empty picker picks nothing.
    let mut empty = Monitor::new(BUILT);
    empty.update(healthy(10_000));
    empty.apply(Action::History);
    empty.key(Key::Enter);
    assert!(empty.take_pick().is_none());
}

fn render(m: &Monitor, width: u16, height: u16) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    Ok((0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect()
        })
        .collect())
}

#[test]
fn embedded_mode_shows_the_embedded_mark_and_its_own_driver_at_80_columns() -> TestResult {
    let m = monitor(true);
    // Narrow, the mark is the one word and the driver's own line follows.
    let lines = render(&m, 80, 24)?;
    assert!(
        lines[0].starts_with("ergo-aeron-tools  [READ ONLY]  EMBEDDED  own driver"),
        "{}",
        lines[0]
    );
    // Wide enough, it says what it means.
    let wide = render(&m, 160, 24)?;
    assert!(
        wide[0].starts_with(
            "ergo-aeron-tools  [READ ONLY]  EMBEDDED: own driver, can slow a publisher  own driver"
        ),
        "{}",
        wide[0]
    );
    let attached = render(&monitor(false), 80, 24)?;
    assert!(!attached[0].contains("EMBEDDED"), "{}", attached[0]);
    // Both at once: the stats are the attached driver's, never called "own".
    let mut both = Monitor::new(BUILT)
        .with_history(entries())
        .with_mode(Mode::Both);
    both.update(healthy(10_000));
    let lines = render(&both, 80, 24)?;
    assert!(
        lines[0].starts_with("ergo-aeron-tools  [READ ONLY]  EMBEDDED  dir=/dev/shm/aeron-test"),
        "{}",
        lines[0]
    );
    let wide = render(&both, 140, 24)?;
    assert!(
        wide[0].starts_with(
            "ergo-aeron-tools  [READ ONLY]  EMBEDDED: own driver, can slow a publisher  dir=/dev/shm/aeron-test"
        ),
        "{}",
        wide[0]
    );
    both.apply(Action::History);
    assert!(
        values(&both).iter().any(|v| v.starts_with("aeron:udp")),
        "channels offered"
    );
    Ok(())
}

#[test]
fn a_viewer_that_left_says_why_on_the_messages_status_line() {
    let mut m = monitor(true);
    m.tapped("stream 7 (embedded receiver)".into());
    m.take(
        Batch {
            left: vec![
                "behind by 32768 bytes (more than 16384, half the receiver window of 32768)".into(),
            ],
            ..Batch::default()
        },
        1,
    );
    let status = m.messages().status();
    assert!(
        status.contains("left 1x: behind by 32768 bytes"),
        "{status}"
    );
}

#[test]
fn the_picker_is_drawn_with_its_filter() -> TestResult {
    let mut m = monitor(true);
    m.apply(Action::History);
    for c in "/s/car".chars() {
        m.key(Key::Char(c));
    }
    let lines = render(&m, 100, 24)?;
    let all = lines.join("\n");
    assert!(all.contains("history"), "{all}");
    assert!(all.contains("/s/car_"), "{all}");
    assert!(all.contains("/s/car.xml"), "{all}");
    assert!(!all.contains("localhost:4000"), "{all}");
    Ok(())
}
