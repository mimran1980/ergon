//! A recording's payload (spec 9.1): what a replay asks the archive for, and
//! the Payload tab, with no archive. The replay itself runs against a real
//! archive in the java lane.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy};
use ergo_aeron_tools::archive::recordings_table;
use ergo_aeron_tools::archive::replay::{Range, ReplayFrom, Wanted, range};
use ergo_aeron_tools::archive_dir::Descriptor;
use ergo_aeron_tools::tap::{Batch, Captured};
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, Counter, Key, Monitor, TABS, Tab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const TERM: i64 = 65_536;

fn recording(start: i64, stop: i64) -> Descriptor {
    Descriptor {
        recording_id: 3,
        start_position: start,
        stop_position: stop,
        term_buffer_length: 65_536,
        stream_id: 1001,
        session_id: 55,
        ..Descriptor::default()
    }
}

const fn wanted(from: ReplayFrom, length: Option<i64>, follow: bool) -> Wanted {
    Wanted {
        from,
        length,
        follow,
    }
}

fn asked(d: &Descriptor, recorded: i64, w: Wanted) -> Result<(i64, i64), String> {
    range(d, recorded, w).map(|Range { position, length }| (position, length))
}

#[test]
fn history_is_the_recording_up_to_where_it_has_got() {
    let all = Wanted::default();
    // Stopped: to the stop position. Active (stop -1): to what is recorded.
    assert_eq!(asked(&recording(64, 4096), 0, all), Ok((64, 4032)));
    assert_eq!(asked(&recording(0, -1), 2048, all), Ok((0, 2048)));
    let from = wanted(ReplayFrom::Position(1024), Some(512), false);
    assert_eq!(asked(&recording(0, 4096), 0, from), Ok((1024, 512)));
    // A length past the end is cut to it, and the end itself holds nothing.
    let from = wanted(ReplayFrom::Position(1024), Some(1 << 40), false);
    assert_eq!(asked(&recording(0, 4096), 0, from), Ok((1024, 3072)));
    let end = wanted(ReplayFrom::Position(4096), None, false);
    assert_eq!(asked(&recording(0, 4096), 0, end), Ok((4096, 0)));
}

#[test]
fn live_follows_an_active_recording_and_stops_at_a_stopped_ones_end() {
    let follow = wanted(ReplayFrom::Start, None, true);
    assert_eq!(asked(&recording(0, -1), 2048, follow), Ok((0, i64::MAX)));
    assert_eq!(asked(&recording(0, 4096), 0, follow), Ok((0, 4096)));
}

#[test]
fn a_position_outside_the_recording_is_refused_with_its_range() {
    for position in [-64, 32, 8192] {
        let w = wanted(ReplayFrom::Position(position), None, false);
        let why = asked(&recording(64, 4096), 0, w).err().unwrap_or_default();
        assert!(
            why.contains("64") && why.contains("4096"),
            "{why:?} {position}"
        );
    }
    let w = wanted(ReplayFrom::Start, Some(0), false);
    assert!(asked(&recording(0, 4096), 0, w).is_err());
}

/// The terminal UI's start: the term that holds the byte `n` before the end,
/// since only a term's start is known to be a frame.
#[test]
fn the_tail_starts_at_a_term_boundary_not_before_the_recording() {
    let tail = |start, end, n| {
        asked(
            &recording(start, end),
            0,
            wanted(ReplayFrom::Tail(n), None, true),
        )
        .map(|(position, _)| position)
    };
    assert_eq!(tail(0, 5 * TERM + 100, 1000), Ok(4 * TERM));
    assert_eq!(tail(0, 5 * TERM + 2000, 1000), Ok(5 * TERM));
    assert_eq!(tail(0, 4096, 1 << 20), Ok(0));
    // A recording that starts inside a term starts there.
    assert_eq!(tail(TERM + 640, TERM + 4096, 100), Ok(TERM + 640));
}

/// Row 6: a recording with big terms must not make the screen replay a whole
/// term. When the term holding the tail is over the cap, the replay starts at
/// the end (always where a frame starts) and goes on live.
#[test]
fn a_tail_in_a_big_term_starts_at_the_end_not_at_the_start_of_the_term() {
    let big = |start, end| Descriptor {
        term_buffer_length: 1 << 30,
        ..recording(start, end)
    };
    let end = (3 << 30) + 4096;
    let w = wanted(ReplayFrom::Tail(1 << 20), None, true);
    // An active recording (stop position -1) recorded up to `end`.
    assert_eq!(asked(&big(0, -1), end, w), Ok((end, i64::MAX)));
}

/// A stopped recording with big terms still shows something: the replay starts
/// at the term's start (where a frame starts) and is cut to the cap, so a
/// reader sees the first bytes of the tail's term, never nothing.
#[test]
fn a_stopped_recording_in_a_big_term_replays_a_capped_piece_not_nothing() {
    let end = (5_i64 << 30) + (100 << 20);
    let w = wanted(ReplayFrom::Tail(1 << 20), None, true);
    for term in [1_i32 << 16, 1 << 20, 1 << 24, 1 << 30] {
        let d = Descriptor {
            term_buffer_length: term,
            ..recording(0, end)
        };
        let got = asked(&d, 0, w);
        assert!(
            got.clone().is_ok_and(|(position, length)| {
                (1..=4 << 20).contains(&length)
                    && position % i64::from(term) == 0
                    && position + length <= end
            }),
            "term {term}: {got:?}"
        );
    }
}

fn at(tab: Tab) -> usize {
    TABS.iter().position(|t| t.tab == tab).unwrap_or(0)
}

/// A monitor whose session has listed recording 3.
fn listed() -> Monitor {
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::Recordings]);
    m.update(healthy(10_000));
    m.take_archive(
        Tab::Recordings,
        recordings_table([&recording(0, 4096)]),
        ergo_aeron_tools::archive::Status::connected(
            42,
            "archive 42 on aeron:ipc stream 10: 1 recordings",
        ),
    );
    m.apply(Action::SelectTab(at(Tab::Recordings)));
    m
}

fn batch(messages: &[(i64, &str)]) -> Batch {
    Batch {
        messages: messages
            .iter()
            .map(|&(position, text)| Captured {
                position,
                session_id: 55,
                stream_id: 1001,
                bytes: text.as_bytes().to_vec(),
            })
            .collect(),
        ..Batch::default()
    }
}

fn type_text(m: &mut Monitor, text: &str) {
    for c in text.chars() {
        m.key(Key::Char(c));
    }
}

#[test]
fn the_payload_tab_comes_with_the_control_session_only() {
    assert!(!Monitor::new(BUILT).screen().tabs.contains(&Tab::Payload));
    let offline = Monitor::new(BUILT).with_archive_tabs(&[Tab::ArchiveDir]);
    assert!(!offline.screen().tabs.contains(&Tab::Payload));
    assert!(listed().screen().tabs.contains(&Tab::Payload));
}

#[test]
fn watch_on_a_recording_asks_for_its_replay_once() {
    for key in [Key::Char('w'), Key::F(4)] {
        let mut m = listed();
        assert_eq!(m.take_replay_request(), None);
        m.key(key);
        assert_eq!(m.take_replay_request(), Some(3));
        assert_eq!(m.take_replay_request(), None);
        assert_eq!(m.tab(), Tab::Payload);
    }
}

#[test]
fn counters_alone_replay_nothing_and_say_how_to_connect() {
    let mut s = healthy(10_000);
    s.counters.push(Counter {
        id: 202,
        type_id: 100,
        value: 4096,
        label: "rec-pos: 4 55 1001 aeron:ipc - archiveId=42".into(),
        stream: None,
    });
    let mut m = Monitor::new(BUILT);
    m.update(s);
    m.apply(Action::SelectTab(at(Tab::Recordings)));
    m.key(Key::Char('w'));
    assert_eq!(m.take_replay_request(), None);
    assert_eq!(m.tab(), Tab::Recordings);
    let status = m.screen().status;
    assert!(status.contains("connect first (c)"), "{status}");
    // The key that connects also brings the Payload tab.
    assert!(!m.screen().tabs.contains(&Tab::Payload));
    m.key(Key::Char('c'));
    assert!(!m.screen().tabs.contains(&Tab::Payload), "asks first");
    m.key(Key::Enter);
    assert!(m.screen().tabs.contains(&Tab::Payload));
}

#[test]
fn the_replayed_messages_have_the_list_filter_and_the_preview() {
    let mut m = listed();
    m.key(Key::Char('w'));
    let status = m.screen().messages;
    assert!(status.contains("Recordings tab"), "{status}");
    m.replaying("recording 3 replay".into());
    m.take_replay(batch(&[(0, "alpha"), (64, "bravo"), (128, "carol")]), 0);
    let s = m.screen();
    assert_eq!(s.table.rows.len(), 3);
    assert!(
        s.messages.starts_with("recording 3 replay  3 read"),
        "{}",
        s.messages
    );
    assert_eq!(s.types.rows.len(), 1, "counts per message type");
    // The Messages tab holds none of them.
    assert_eq!(m.messages().ring.len(), 0);
    // A regular expression: the hex of "bravo" starts 62 72.
    m.key(Key::Char('/'));
    type_text(&mut m, "62 7\\d");
    m.key(Key::Enter);
    let s = m.screen();
    assert_eq!(s.table.rows.len(), 1, "{:?}", s.table.rows);
    assert_eq!(s.table.rows[0][0], "64");
    // The preview of the selected message, searched.
    m.key(Key::Enter);
    m.key(Key::Char('/'));
    type_text(&mut m, "position 64");
    let preview = m.screen().preview;
    assert!(preview.is_some_and(|p| p.matches.len() == 1));
}

#[test]
fn pause_holds_the_replayed_list_and_a_new_replay_starts_again() {
    let mut m = listed();
    m.key(Key::Char('w'));
    m.replaying("recording 3 replay".into());
    m.take_replay(batch(&[(0, "alpha")]), 0);
    m.key(Key::Char(' '));
    m.take_replay(batch(&[(64, "bravo")]), 0);
    assert_eq!(m.screen().table.rows.len(), 1);
    m.key(Key::Char(' '));
    assert_eq!(m.screen().table.rows.len(), 2);
    m.replay_failed("replayed to position 128".into());
    let status = m.screen().messages;
    assert!(
        status.contains("stopped: replayed to position 128"),
        "{status}"
    );
    m.replaying("recording 4 replay".into());
    assert_eq!(m.screen().table.rows.len(), 0);
}

#[test]
fn the_terminal_draws_the_payload_tab() -> TestResult {
    let mut m = listed();
    m.key(Key::Char('w'));
    m.replaying("recording 3 replay".into());
    m.take_replay(batch(&[(64, "bravo")]), 0);
    let mut terminal = Terminal::new(TestBackend::new(140, 14))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    let text: String = (0..14)
        .map(|y| {
            (0..140)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
                + "\n"
        })
        .collect();
    assert!(text.contains(" Payload "), "{text}");
    assert!(text.contains("recording 3 replay  1 read"), "{text}");
    assert!(text.contains("62 72 61 76 6f"), "{text}");
    Ok(())
}

#[test]
fn replay_on_the_command_line_needs_control_and_a_range_that_makes_sense() -> TestResult {
    let run = |args: &[&str]| common::ergo_aeron_tools().args(args).output();
    let o = run(&["--aeron-dir", "/nonexistent", "replay", "0"])?;
    let err = String::from_utf8(o.stderr)?;
    assert_eq!(o.status.code(), Some(2), "{err}");
    let want = if cfg!(feature = "archive") {
        "--control"
    } else {
        "built without the archive control reader"
    };
    assert!(err.contains(want), "{err}");
    let o = run(&["replay", "0", "--follow", "--length", "64"])?;
    let err = String::from_utf8(o.stderr)?;
    assert_eq!(o.status.code(), Some(2), "{err}");
    assert!(err.contains("cannot be used with"), "{err}");
    Ok(())
}
