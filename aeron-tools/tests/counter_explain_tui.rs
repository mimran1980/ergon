//! The Counters tab's detail pane explains the selected counter (what it
//! counts, what the value means, normal and worrying values, what to check
//! next, the ids it carries and what it links to), and two keys step through
//! the links and jump to one.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy, position};
use ergo_aeron_tools::archive_dir::RECORDING_COLUMNS;
use ergo_aeron_tools::snapshot::CounterDetail;
use ergo_aeron_tools::tables::Table;
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, Counter, Key, Monitor, Snapshot, Tab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn render(m: &Monitor, width: u16, height: u16) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    let mut list_end = 0;
    terminal.draw(|f| list_end = draw(f, &m.screen()).list.1)?;
    let buffer = terminal.backend().buffer();
    // Only the pane to the right of the list.
    Ok((0..height)
        .map(|y| {
            (list_end..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
        })
        .collect())
}

fn pane(m: &Monitor) -> Result<String, Box<dyn std::error::Error>> {
    Ok(render(m, 160, 60)?.join("\n"))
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

/// An IPC stream with two subscribers of two clients, and the clients'
/// heartbeats, on a driver that has only these counters.
fn two_clients() -> Snapshot {
    let mut s = healthy(10_000);
    s.counters.clear();
    let ipc = (77, 1001);
    s.counters.extend([
        position(50, 1, 5, ipc, "aeron:ipc", 98_304),
        position(51, 12, 5, ipc, "aeron:ipc", 97_920),
        position(52, 4, 7, ipc, "aeron:ipc", 65_536),
        position(53, 4, 9, ipc, "aeron:ipc", 97_920),
    ]);
    for (id, owner) in [(50, 4711), (51, 4711), (52, 4711), (53, 4712)] {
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

/// A monitor on the Counters tab with counter `id` selected and its detail open.
fn open_on(s: Snapshot, id: i32) -> Result<Monitor, Box<dyn std::error::Error>> {
    let rows = s
        .counters
        .iter()
        .position(|c| c.id == id)
        .ok_or("no such counter")?;
    let mut m = Monitor::new(BUILT);
    m.update(s);
    for _ in 0..rows {
        m.apply(Action::Down);
    }
    m.apply(Action::Open);
    Ok(m)
}

#[test]
fn a_position_counter_is_explained_with_its_owner_siblings_and_lags() -> TestResult {
    let m = open_on(two_clients(), 52)?;
    let text = pane(&m)?;
    for want in [
        "sub-pos (documented)",
        "what",
        "meaning",
        "normal",
        "worrying",
        "support",
        "owner id (client)",
        "4711",
        "registration id",
        "stream id",
        "1001",
        "owner",
        "heartbeat",
        "stream 1001 session 77",
        "sibling",
        "client 4712",
        "pub-pos - sub-pos",
        "32384 bytes",
    ] {
        assert!(
            text.contains(want),
            "{want:?} missing from the pane:\n{text}"
        );
    }
    Ok(())
}

#[test]
fn a_short_terminal_scrolls_the_explanation_with_two_keys() -> TestResult {
    let mut m = open_on(two_clients(), 52)?;
    let small = |m: &Monitor| render(m, 100, 18).map(|l| l.join("\n"));
    let top = small(&m)?;
    assert!(top.contains("counter: sub-pos"), "{top}");
    assert!(
        !top.contains("support:"),
        "support is below the fold:\n{top}"
    );
    let mut presses = 0;
    while !small(&m)?.contains("support:") && presses < 40 {
        m.key(Key::Char(']'));
        presses += 1;
    }
    let down = small(&m)?;
    assert!(
        down.contains("support:"),
        "after {presses} presses:\n{down}"
    );
    assert!(
        !down.contains("counter: sub-pos"),
        "the top has scrolled off"
    );
    // And back to the top; scrolling past the top stays at the top.
    for _ in 0..40 {
        m.key(Key::Char('['));
    }
    assert_eq!(small(&m)?, top);
    // Moving to another counter starts at the top again.
    m.key(Key::Char(']'));
    m.apply(Action::Down);
    m.apply(Action::Open);
    assert!(small(&m)?.contains("id: 53"));
    Ok(())
}

#[test]
fn a_system_counter_is_explained_by_its_id() -> TestResult {
    let mut s = healthy(10_000);
    s.counters
        .iter_mut()
        .filter(|c| c.id == 14)
        .for_each(|c| c.value = 3);
    let m = open_on(s, 14)?;
    let text = pane(&m)?;
    for want in [
        "invalid packets (documented)",
        "Invalid packets received.",
        "worrying",
        "support",
    ] {
        assert!(
            text.contains(want),
            "{want:?} missing from the pane:\n{text}"
        );
    }
    assert!(
        !text.contains("owner id"),
        "a system counter has no owner:\n{text}"
    );
    Ok(())
}

#[test]
fn an_unknown_counter_is_said_to_be_unknown() -> TestResult {
    let mut s = healthy(10_000);
    s.counters.push(Counter {
        id: 90,
        type_id: 9999,
        value: 1,
        label: "something newer".into(),
        stream: None,
    });
    let m = open_on(s, 90)?;
    let text = pane(&m)?;
    assert!(text.contains("unknown"), "{text}");
    assert!(
        text.contains("not documented for this Aeron version: type id 9999"),
        "{text}"
    );
    Ok(())
}

#[test]
fn the_keys_step_through_the_links_and_jump_to_a_counter_or_a_stream() -> TestResult {
    let mut m = open_on(two_clients(), 52)?;
    // The first jump is the owner: its heartbeat counter (60).
    assert!(pane(&m)?.contains("> owner"), "{}", pane(&m)?);
    m.key(Key::Char('f'));
    assert_eq!(m.tab(), Tab::Counters);
    let s = m.screen();
    let row = s
        .selected
        .and_then(|i| s.table.rows.get(i))
        .ok_or("no row")?;
    assert_eq!(row.first().map(String::as_str), Some("60"));

    // Back on the sub-pos, step to the stream link and follow it.
    let mut m = open_on(two_clients(), 52)?;
    m.key(Key::Char('r'));
    assert!(pane(&m)?.contains("> stream"), "{}", pane(&m)?);
    m.key(Key::Char('f'));
    assert_eq!(m.tab(), Tab::Streams);
    let s = m.screen();
    let row = s
        .selected
        .and_then(|i| s.table.rows.get(i))
        .ok_or("no row")?;
    assert_eq!((row[0].as_str(), row[1].as_str()), ("1001", "77"));
    Ok(())
}

#[test]
fn a_jump_clears_a_filter_that_hides_its_target() -> TestResult {
    let mut m = open_on(two_clients(), 52)?;
    m.apply(Action::Search);
    // The test snapshots label a counter `type N: ...`: only type 4 rows (the
    // subscribers' positions) are left.
    for c in "type 4:".chars() {
        m.apply(Action::Input(c));
    }
    m.apply(Action::InputDone);
    assert_eq!(m.screen().table.rows.len(), 2);
    m.apply(Action::Open);
    // The owner's heartbeat is not a type 4 row.
    m.key(Key::Char('f'));
    let s = m.screen();
    let row = s
        .selected
        .and_then(|i| s.table.rows.get(i))
        .ok_or("no row")?;
    assert_eq!(row.first().map(String::as_str), Some("60"));
    Ok(())
}

fn rec_pos_snapshot() -> Snapshot {
    let mut s = healthy(10_000);
    s.counters.clear();
    s.counters.push(Counter {
        id: 101,
        type_id: 100,
        value: 6144,
        label: "rec-pos: 3 55 1001 aeron:ipc - archiveId=42".into(),
        stream: None,
    });
    let mut key = 3_i64.to_le_bytes().to_vec();
    key.extend(55_i32.to_le_bytes());
    key.extend(3_i32.to_le_bytes());
    key.extend(b"ipc");
    key.extend(42_i64.to_le_bytes());
    detail(&mut s, 101, key, 0, -1);
    s
}

#[test]
fn a_recording_link_jumps_to_the_recordings_tab_when_there_is_one() -> TestResult {
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::Recordings]);
    m.update(rec_pos_snapshot());
    let columns = RECORDING_COLUMNS.iter().map(|c| c.0).collect::<Vec<_>>();
    let numeric = RECORDING_COLUMNS.iter().map(|c| c.2).collect::<Vec<_>>();
    let width = columns.len();
    let row = |id: &str| {
        let mut r = vec![id.to_owned()];
        r.extend((1..width).map(|_| "-".to_owned()));
        r
    };
    m.take_archive(
        Tab::Recordings,
        Table {
            columns,
            numeric,
            rows: vec![row("1"), row("3"), row("4")],
        },
        ergo_aeron_tools::archive::Status::connected(42, "archive 42"),
    );
    m.apply(Action::Open);
    // Links: the recording first.
    assert!(pane(&m)?.contains("> recording"), "{}", pane(&m)?);
    m.key(Key::Char('f'));
    assert_eq!(m.tab(), Tab::Recordings);
    let s = m.screen();
    let selected = s
        .selected
        .and_then(|i| s.table.rows.get(i))
        .ok_or("no row")?;
    assert_eq!(selected.first().map(String::as_str), Some("3"));
    Ok(())
}

/// A cluster's recovery state, which names a snapshot recording but is no
/// archive's counter, so no Recordings tab comes from it.
fn recovery_snapshot() -> Snapshot {
    let mut s = healthy(10_000);
    s.counters.clear();
    s.counters.push(Counter {
        id: 46,
        type_id: 204,
        value: 0,
        label: "Cluster recovery: leadershipTermId=3".into(),
        stream: None,
    });
    let mut key = 3_i64.to_le_bytes().to_vec();
    key.extend(4096_i64.to_le_bytes());
    key.extend(1_000_i64.to_le_bytes());
    key.extend(7_i32.to_le_bytes());
    key.extend(1_i32.to_le_bytes());
    key.extend(21_i64.to_le_bytes());
    detail(&mut s, 46, key, 0, -1);
    s
}

/// The recording position counter itself shows the archive, so its link lands
/// on the counters-only Recordings tab.
#[test]
fn a_recording_link_without_control_lands_on_the_counters_only_recordings_tab() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(rec_pos_snapshot());
    m.apply(Action::Open);
    m.key(Key::Char('f'));
    assert_eq!(m.tab(), Tab::Recordings);
    let s = m.screen();
    let selected = s
        .selected
        .and_then(|i| s.table.rows.get(i))
        .ok_or("no row")?;
    assert_eq!(selected.first().map(String::as_str), Some("3"));
    Ok(())
}

#[test]
fn a_recording_link_without_a_recordings_tab_says_so_and_stays_put() {
    let mut m = Monitor::new(BUILT);
    m.update(recovery_snapshot());
    m.apply(Action::Open);
    m.key(Key::Char('f'));
    assert_eq!(m.tab(), Tab::Counters);
    let status = m.screen().status;
    assert!(status.contains("no Recordings tab"), "{status}");
}

#[test]
fn the_jump_keys_do_nothing_outside_the_counters_tab() {
    let mut m = Monitor::new(BUILT);
    m.update(two_clients());
    m.apply(Action::NextTab);
    assert_eq!(m.tab(), Tab::Streams);
    m.key(Key::Char('f'));
    m.key(Key::Char('r'));
    assert_eq!(m.tab(), Tab::Streams);
}
