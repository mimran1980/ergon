//! T21: every tab's behaviour on the core alone, with scripted actions and
//! hand-built snapshots (no driver, no terminal). Also C1 (health), C2
//! (rates, mark, history), C3 (slow consumer) and C7 (version guard).

mod common;

use std::collections::HashMap;

use common::{BUILT, TestResult, VERSION, healthy, position, set, three_streams};
use ergo_aeron_tools::archive::Status;
use ergo_aeron_tools::health::BUILT_CNC_VERSION;
use ergo_aeron_tools::{
    Action, Counter, ErrorEntry, Key, KeyMap, LossEntry, Monitor, Snapshot, Source, TABS, Tab,
    Verdict, json, judge, streams, table, version_guard,
};

const fn no_mark() -> Option<&'static HashMap<i32, i64>> {
    None
}

/// Four counters, enough to sort and filter by hand.
fn small(taken_ms: i64, bytes_sent: i64) -> Snapshot {
    let mut s = healthy(taken_ms);
    s.counters = vec![
        Counter {
            id: 0,
            type_id: 0,
            value: bytes_sent,
            label: "Bytes sent".into(),
            stream: None,
        },
        Counter {
            id: 1,
            type_id: 0,
            value: 900,
            label: "Bytes received".into(),
            stream: None,
        },
        Counter {
            id: 14,
            type_id: 0,
            value: 0,
            label: "Invalid packets".into(),
            stream: None,
        },
        Counter {
            id: 34,
            type_id: 0,
            value: VERSION,
            label: "Aeron software: version=1.54.4".into(),
            stream: None,
        },
    ];
    s
}

fn monitor_with(s: Snapshot) -> Monitor {
    let mut m = Monitor::new(BUILT);
    m.set_page(10);
    m.update(s);
    m
}

fn column(m: &Monitor, col: usize) -> Vec<String> {
    m.screen()
        .table
        .rows
        .iter()
        .map(|r| r.get(col).cloned().unwrap_or_default())
        .collect()
}

fn ids(m: &Monitor) -> Vec<String> {
    column(m, 0)
}

#[test]
fn selection_moves_and_stays_inside_the_list() {
    let mut m = monitor_with(small(10_000, 100));
    assert_eq!(m.screen().selected, Some(0));
    m.apply(Action::Up);
    assert_eq!(m.screen().selected, Some(0));
    m.apply(Action::Down);
    m.apply(Action::Down);
    assert_eq!(m.screen().selected, Some(2));
    m.apply(Action::Bottom);
    assert_eq!(m.screen().selected, Some(3));
    m.apply(Action::Down);
    assert_eq!(m.screen().selected, Some(3));
    m.apply(Action::Top);
    assert_eq!(m.screen().selected, Some(0));
    m.apply(Action::PageDown);
    assert_eq!(m.screen().selected, Some(3), "half of 10 rows, clamped");
    m.apply(Action::PageUp);
    assert_eq!(m.screen().selected, Some(0));
}

#[test]
fn a_click_on_a_scrolled_list_selects_the_row_under_it() {
    let mut m = monitor_with(healthy(10_000));
    m.set_page(5);
    m.apply(Action::Bottom);
    let s = m.screen();
    assert_eq!(s.selected, Some(45));
    assert_eq!(s.offset, 41, "the last row is on screen");
    m.apply(Action::Click(2));
    let s = m.screen();
    assert_eq!(s.selected, Some(43));
    assert_eq!(ids(&m)[43], "43");
    m.apply(Action::Click(40));
    assert_eq!(
        m.screen().selected,
        Some(43),
        "a click below the rows does nothing"
    );
}

#[test]
fn sort_cycles_through_columns_and_sorts_numbers_as_numbers() {
    let mut m = monitor_with(small(10_000, 100));
    m.apply(Action::SortBy(2));
    assert_eq!(m.screen().sort, Some((2, false)));
    assert_eq!(column(&m, 2), ["0", "100", "900", &VERSION.to_string()]);
    m.apply(Action::SortBy(2));
    assert_eq!(column(&m, 2), [&VERSION.to_string(), "900", "100", "0"]);
    m.apply(Action::SortBy(2));
    assert_eq!(m.screen().sort, None);
    assert_eq!(ids(&m), ["0", "1", "14", "34"]);
    m.apply(Action::Sort);
    assert_eq!(m.screen().sort, Some((0, false)));
    m.apply(Action::Sort);
    assert_eq!(m.screen().sort, Some((0, true)));
    assert_eq!(ids(&m), ["34", "14", "1", "0"]);
    m.apply(Action::Sort);
    assert_eq!(m.screen().sort, Some((1, false)));
    m.apply(Action::SortBy(5));
    assert_eq!(
        column(&m, 5),
        [
            "Aeron software: version=1.54.4",
            "Bytes received",
            "Bytes sent",
            "Invalid packets"
        ]
    );
}

#[test]
fn the_filter_keeps_matching_rows_and_reports_each_cells_matches() {
    let mut m = monitor_with(small(10_000, 100));
    m.key(Key::Char('/'));
    assert!(m.screen().editing);
    // A regular expression: the letters must stand together.
    for c in "bytes rec".chars() {
        m.key(Key::Char(c));
    }
    let s = m.screen();
    assert_eq!(s.filter, "bytes rec");
    assert_eq!(ids(&m), ["1"]);
    // Row "1 0 900 - - Bytes received": the matches lie in the label cell.
    assert_eq!(s.hits[0][5], [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(s.hits[0][..5].iter().all(Vec::is_empty));
    m.key(Key::Backspace);
    m.key(Key::Backspace);
    m.key(Key::Backspace);
    assert_eq!(ids(&m), ["0", "1"]);
    m.key(Key::Enter);
    assert!(!m.screen().editing);
    assert_eq!(m.screen().filter, "bytes ");
    // While typing, keys are text: `q` does not quit.
    m.key(Key::Char('/'));
    m.key(Key::Char('q'));
    assert!(!m.quit());
    assert!(ids(&m).is_empty(), "no row has `bytes q`");
    m.key(Key::Esc);
    assert!(
        m.screen().filter.is_empty(),
        "Esc while typing drops the filter"
    );
    assert_eq!(ids(&m).len(), 4);
}

#[test]
fn a_capital_in_the_filter_makes_case_count() {
    let mut m = monitor_with(small(10_000, 100));
    m.apply(Action::Search);
    for c in "Bytes".chars() {
        m.apply(Action::Input(c));
    }
    assert_eq!(ids(&m), ["0", "1"]);
    m.apply(Action::InputBack);
    m.apply(Action::InputBack);
    m.apply(Action::InputBack);
    m.apply(Action::InputBack);
    m.apply(Action::InputBack);
    for c in "BYTES".chars() {
        m.apply(Action::Input(c));
    }
    assert_eq!(ids(&m), Vec::<String>::new());
}

#[test]
fn left_and_h_close_what_is_open_but_never_quit() {
    let mut keys = KeyMap::default();
    for key in [Key::Left, Key::Char('h')] {
        let mut m = monitor_with(small(10_000, 100));
        m.apply(Action::Help);
        // Once to close the help, once more with nothing left to close.
        for _ in 0..2 {
            if let Some(action) = keys.feed(key) {
                m.apply(action);
            }
        }
        assert!(!m.screen().help, "{key:?} did not close the help");
        assert!(!m.quit(), "{key:?} quit");
    }
}

#[test]
fn back_closes_help_then_detail_then_the_filter_then_quits() -> TestResult {
    let mut m = monitor_with(small(10_000, 100));
    m.apply(Action::Search);
    m.apply(Action::Input('i'));
    m.apply(Action::InputDone);
    m.apply(Action::Open);
    m.apply(Action::Help);
    let s = m.screen();
    assert!(s.help);
    let detail = s.detail.ok_or("detail not open")?;
    // "Bytes sent" (id 0) has no `i`: the first match is id 1.
    assert_eq!(detail.first(), Some(&("id".to_owned(), "1".to_owned())));
    m.apply(Action::Back);
    assert!(!m.screen().help);
    assert!(m.screen().detail.is_some());
    m.apply(Action::Back);
    assert!(m.screen().detail.is_none());
    assert_eq!(m.screen().filter, "i");
    m.apply(Action::Back);
    assert_eq!(m.screen().filter, "");
    assert!(!m.quit());
    m.apply(Action::Back);
    assert!(m.quit());
    Ok(())
}

#[test]
fn tabs_cycle_and_each_keeps_its_own_view() {
    let mut m = monitor_with(small(10_000, 100));
    assert_eq!(m.tab(), Tab::Counters);
    m.apply(Action::Down);
    m.apply(Action::NextTab);
    assert_eq!(m.tab(), Tab::Streams);
    m.apply(Action::PrevTab);
    m.apply(Action::PrevTab);
    assert_eq!(
        m.tab(),
        Tab::Messages,
        "back past the first tab is the last"
    );
    m.apply(Action::PrevTab);
    assert_eq!(m.tab(), Tab::Driver);
    assert_eq!(m.screen().selected, Some(0));
    m.apply(Action::SelectTab(TABS.len()));
    assert_eq!(m.tab(), Tab::Driver, "a tab past the end is ignored");
    m.apply(Action::SelectTab(0));
    assert_eq!(m.screen().selected, Some(1), "Counters kept its selection");
    for (i, info) in TABS.iter().enumerate() {
        let before = m.tab();
        m.apply(Action::SelectTab(i));
        // An archive tab is there only with its source (spec 9).
        let want = if info.tab.is_archive() {
            before
        } else {
            info.tab
        };
        assert_eq!(m.screen().tab, Some(want));
    }
}

#[test]
fn the_archive_tabs_show_only_with_their_source() {
    let shown = |m: &Monitor| m.screen().tabs;
    let m = Monitor::new(BUILT);
    assert!(shown(&m).iter().all(|t| !t.is_archive()));
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::ArchiveDir]);
    assert_eq!(shown(&m).last(), Some(&Tab::ArchiveDir));
    assert!(!shown(&m).contains(&Tab::Recordings));
    // The cycle skips the hidden Recordings tab both ways.
    m.apply(Action::PrevTab);
    assert_eq!(m.tab(), Tab::ArchiveDir);
    m.apply(Action::PrevTab);
    assert_eq!(m.tab(), Tab::Messages);
    m.apply(Action::NextTab);
    m.apply(Action::NextTab);
    assert_eq!(m.tab(), Tab::Counters);
    let m =
        Monitor::new(BUILT).with_archive_tabs(&[Tab::Recordings, Tab::ArchiveDir, Tab::Streams]);
    let archive: Vec<Tab> = shown(&m).into_iter().filter(|t| t.is_archive()).collect();
    // The control session brings the Payload tab with the Recordings tab.
    assert_eq!(archive, [Tab::Recordings, Tab::Payload, Tab::ArchiveDir]);
}

#[test]
fn an_archive_tab_takes_its_rows_keeps_its_selection_and_adds_the_lag() {
    use ergo_aeron_tools::archive_dir::RECORDING_COLUMNS;
    let rows = |ids: &[&str]| ergo_aeron_tools::Table {
        columns: RECORDING_COLUMNS.iter().map(|c| c.0).collect(),
        numeric: RECORDING_COLUMNS.iter().map(|c| c.2).collect(),
        rows: ids
            .iter()
            .map(|id| {
                let mut r = vec![(*id).to_owned(), "VALID".into(), "1001".into(), "55".into()];
                r.resize(RECORDING_COLUMNS.len(), "-".into());
                r
            })
            .collect(),
    };
    let mut s = small(10_000, 100);
    s.counters
        .push(position(90, 12, 7, (55, 1001), "aeron:ipc", 8192));
    s.counters.push(Counter {
        id: 91,
        type_id: 100,
        value: 6144,
        label: "rec-pos: 4 55 1001 aeron:ipc".into(),
        stream: None,
    });
    let mut m = monitor_with(s).with_archive_tabs(&[Tab::Recordings]);
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Recordings)
        .unwrap_or(0);
    m.apply(Action::SelectTab(at));
    let answered = || Status::connected(42, "archive 42");
    m.take_archive(Tab::Recordings, rows(&["3", "4"]), answered());
    m.apply(Action::Down);
    let s = m.screen();
    assert_eq!(s.messages, "archive 42");
    let lag = s.table.columns.iter().position(|c| *c == "lag");
    let row = &s.table.rows[1];
    assert_eq!(row[0], "4");
    assert_eq!(
        lag.map(|i| row[i].as_str()),
        Some("2048"),
        "C4 from the counters"
    );
    assert_eq!(s.table.rows[0][lag.unwrap_or(0)], "-", "no counter: no lag");
    // A new read with a recording inserted before: the selection stays on 4.
    m.take_archive(Tab::Recordings, rows(&["1", "3", "4"]), answered());
    let s = m.screen();
    assert_eq!(
        s.selected.map(|i| s.table.rows[i][0].clone()),
        Some("4".into())
    );
    // Paused, the tab keeps what it showed.
    m.apply(Action::Pause);
    m.take_archive(Tab::Recordings, rows(&["9"]), "later".into());
    assert_eq!(m.screen().table.rows.len(), 3);
}

#[test]
fn the_recordings_tab_shows_the_lag_of_its_own_archive_not_another_with_the_same_recording_id() {
    use ergo_aeron_tools::archive_dir::RECORDING_COLUMNS;
    let mut row = vec!["3".to_owned(), "VALID".into(), "1001".into(), "55".into()];
    row.resize(RECORDING_COLUMNS.len(), "-".into());
    let rows = ergo_aeron_tools::Table {
        columns: RECORDING_COLUMNS.iter().map(|c| c.0).collect(),
        numeric: RECORDING_COLUMNS.iter().map(|c| c.2).collect(),
        rows: vec![row],
    };
    let mut s = small(10_000, 100);
    s.counters
        .push(position(90, 12, 7, (55, 1001), "aeron:ipc", 8192));
    for (id, archive, value) in [(91, 7, 8000), (92, 42, 6144)] {
        s.counters.push(Counter {
            id,
            type_id: 100,
            value,
            label: format!("rec-pos: 3 55 1001 aeron:ipc - archiveId={archive}"),
            stream: None,
        });
    }
    let mut m = monitor_with(s).with_archive_tabs(&[Tab::Recordings]);
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Recordings)
        .unwrap_or(0);
    m.apply(Action::SelectTab(at));
    m.take_archive(
        Tab::Recordings,
        rows,
        Status::connected(42, "archive 42 on aeron:ipc stream 10: 1 recordings"),
    );
    let s = m.screen();
    let lag = s.table.columns.iter().position(|c| *c == "lag");
    assert_eq!(lag.map(|i| s.table.rows[0][i].as_str()), Some("2048"));
}

#[test]
fn pause_freezes_the_tables_but_not_the_health_line() {
    let mut m = monitor_with(small(10_000, 100));
    m.apply(Action::Pause);
    let mut next = small(11_000, 300);
    set(&mut next, 14, 5);
    m.update(next);
    let s = m.screen();
    assert!(s.paused);
    assert_eq!(
        column(&m, 2)[0],
        "100",
        "the table still shows the paused read"
    );
    assert_eq!(s.health.verdict, Verdict::Alarm, "the health line is live");
    m.apply(Action::Pause);
    assert!(!m.screen().paused);
    assert_eq!(column(&m, 2)[0], "300");
}

#[test]
fn rates_mark_and_history_come_from_successive_reads() {
    let mut m = monitor_with(small(10_000, 100));
    assert_eq!(column(&m, 3)[0], "-", "no rate from one read");
    assert_eq!(column(&m, 4)[0], "-", "no mark yet");
    m.update(small(10_500, 600));
    assert_eq!(column(&m, 3)[0], "1000", "500 more in 500 ms");
    m.apply(Action::Mark);
    m.update(small(11_000, 650));
    assert_eq!(column(&m, 4)[0], "50");
    assert_eq!(column(&m, 4)[1], "0");
    assert_eq!(m.mark().and_then(|k| k.get(&0)).copied(), Some(600));
    assert_eq!(m.screen().history, [500, 50]);
    m.apply(Action::NextTab);
    assert!(
        m.screen().history.is_empty(),
        "only the Counters tab has a sparkline"
    );
}

#[test]
fn the_selection_follows_a_shrinking_list() {
    let mut m = monitor_with(healthy(10_000));
    m.apply(Action::Bottom);
    m.update(small(11_000, 1));
    assert_eq!(m.screen().selected, Some(3));
    let mut empty = small(12_000, 1);
    empty.counters.clear();
    m.update(empty);
    assert_eq!(m.screen().selected, None);
    m.apply(Action::Open);
    assert!(m.screen().detail.is_none());
}

#[test]
fn a_failed_read_keeps_the_last_one_and_says_why() {
    let mut m = monitor_with(small(10_000, 100));
    m.failed("no cnc.dat".into());
    let s = m.screen();
    assert_eq!(s.status, "read failed: no cnc.dat");
    assert_eq!(s.table.rows.len(), 4);
    let fresh = Monitor::new(BUILT);
    assert_eq!(fresh.screen().health.verdict, Verdict::Alarm);
    assert_eq!(fresh.screen().table.rows, Vec::<Vec<String>>::new());
}

#[test]
fn c1_a_healthy_driver_is_ok() {
    let now = healthy(10_000);
    let h = judge(Some(&healthy(9_000)), &now, no_mark(), BUILT);
    assert_eq!(h.verdict, Verdict::Ok, "{:?}", h.reasons);
    assert_eq!(h.reasons, Vec::<String>::new());
}

#[test]
fn health_warns_when_an_ipc_publisher_hits_its_limit_with_a_subscriber_behind() {
    let mut now = three_streams();
    assert_eq!(judge(None, &now, no_mark(), BUILT).verdict, Verdict::Ok);
    set(&mut now, 110, 1000);
    let health = judge(None, &now, no_mark(), BUILT);
    assert_eq!(health.verdict, Verdict::Warn);
    assert!(health.to_string().contains("IPC stream 2 session 12"));
    set(&mut now, 112, 1000);
    assert_eq!(judge(None, &now, no_mark(), BUILT).verdict, Verdict::Ok);
}

#[test]
fn health_names_the_held_publisher_first_and_the_cycle_times_last() {
    let mut now = three_streams();
    set(&mut now, 110, 1000);
    set(&mut now, 18, 4);
    set(&mut now, 26, 1_500_000);
    now.notes.push("a note".into());
    let reasons = judge(None, &now, no_mark(), BUILT).reasons;
    let starts = [
        "IPC stream 2 session 12: publisher at its limit",
        "Sender flow control limits",
        "a note",
        "Conductor max cycle time",
    ];
    assert_eq!(reasons.len(), starts.len(), "{reasons:?}");
    for (reason, start) in reasons.iter().zip(starts) {
        assert!(reason.starts_with(start), "{reasons:?}");
    }
}

#[test]
fn c1_a_stale_heartbeat_is_an_alarm() {
    let mut now = healthy(10_000);
    now.driver.heartbeat_ms = 10_000 - 10_001;
    let h = judge(None, &now, no_mark(), BUILT);
    assert_eq!(h.verdict, Verdict::Alarm);
    assert!(h.reasons[0].contains("driver gone"), "{:?}", h.reasons);
}

#[test]
fn c1_a_rising_watched_counter_is_an_alarm_and_a_flat_one_a_warning() {
    let mut before = healthy(9_000);
    set(&mut before, 18, 4);
    let mut now = healthy(10_000);
    set(&mut now, 18, 4);
    set(&mut now, 26, 1_500_000);
    let flat = judge(Some(&before), &now, no_mark(), BUILT);
    assert_eq!(flat.verdict, Verdict::Warn);
    assert_eq!(
        flat.reasons,
        [
            "Sender flow control limits, i.e. back-pressure events: 4",
            "Conductor max cycle time doing its work in ns: 1500000 ns",
        ]
    );
    set(&mut now, 14, 2);
    let rising = judge(Some(&before), &now, no_mark(), BUILT);
    assert_eq!(rising.verdict, Verdict::Alarm);
    assert_eq!(rising.reasons[0], "Invalid packets: rose by 2 to 2");
    // Counters that are not watched never count, however they move.
    let mut busy = healthy(10_000);
    set(&mut busy, 0, 1 << 40);
    assert_eq!(
        judge(Some(&healthy(9_000)), &busy, no_mark(), BUILT).verdict,
        Verdict::Ok
    );
}

#[test]
fn c2_the_mark_clears_old_warnings() {
    let mut now = healthy(10_000);
    set(&mut now, 18, 4);
    let mut m = monitor_with(now.clone());
    assert_eq!(m.health().verdict, Verdict::Warn);
    m.apply(Action::Mark);
    m.update(now);
    assert_eq!(m.health().verdict, Verdict::Ok, "{:?}", m.health().reasons);
}

#[test]
fn c1_archive_counters_are_watched_by_type() {
    let mut now = healthy(10_000);
    now.counters.push(Counter {
        id: 60,
        type_id: 101,
        value: 1,
        label: "Archive errors".into(),
        stream: None,
    });
    let h = judge(None, &now, no_mark(), BUILT);
    assert_eq!(h.verdict, Verdict::Warn);
    assert_eq!(h.reasons, ["Archive errors: 1"]);
}

#[test]
fn c7_the_version_guard_names_each_difference() {
    let mut other = healthy(10_000);
    assert_eq!(version_guard(&other, BUILT), Vec::<String>::new());
    other.driver.cnc_version = 1 << 16;
    other.driver.aeron_version = Some((1 << 16) | (55 << 8));
    other.counters.pop();
    assert_eq!(
        version_guard(&other, BUILT),
        [
            "CnC version 1.0.0 differs from the 0.2.0 this tool was built for",
            "driver runs Aeron 1.55.0, this tool was built for 1.54.4: counter labels may not match",
            "driver has 45 system counters, this tool knows 46",
        ]
    );
    other.driver.aeron_version = None;
    assert!(version_guard(&other, BUILT)[1].contains("Aeron version is unknown"));
    assert_eq!(judge(None, &other, no_mark(), BUILT).verdict, Verdict::Warn);
    assert_eq!(BUILT_CNC_VERSION, 2 << 8);
}

/// An IPC stream: publisher position 3000, limit 4000; two subscribers at
/// 1000 (registration 7) and 2500 (registration 9).
fn ipc() -> Snapshot {
    let mut s = healthy(10_000);
    let k = (77, 1001);
    s.counters.extend([
        position(50, 1, 5, k, "aeron:ipc", 4000),
        position(51, 12, 5, k, "aeron:ipc", 3000),
        position(52, 4, 9, k, "aeron:ipc", 2500),
        position(53, 4, 7, k, "aeron:ipc", 1000),
    ]);
    s
}

#[test]
fn c3_the_slowest_subscriber_holds_the_publisher() -> TestResult {
    let all = streams(&ipc());
    assert_eq!(all.len(), 1);
    let st = &all[0];
    assert_eq!((st.stream_id, st.session_id), (1001, 77));
    assert_eq!(st.subscribers.len(), 2);
    assert_eq!(st.slowest, Some(7));
    assert_eq!(st.slowest_backlog, Some(2000));
    assert_eq!(st.sender_backlog, None);
    // limit 4000, position 3000, base (slowest) 1000: 1000 of 3000 left.
    let pct = st.headroom_pct.ok_or("no headroom")?;
    assert!((pct - 100.0 / 3.0).abs() < 1e-9, "{pct}");
    // The offer that reached the limit ended past it (seen on a live IPC
    // stream): no headroom, never a negative share.
    let mut past = ipc();
    set(&mut past, 51, 4064);
    assert_eq!(streams(&past)[0].headroom_pct, Some(0.0));
    Ok(())
}

#[test]
fn c3_a_network_stream_measures_from_the_sender_and_the_receiver() -> TestResult {
    let mut s = healthy(10_000);
    let k = (5, 2002);
    let ch = "aeron:udp?endpoint=10.0.0.1:40123";
    s.counters.extend([
        position(60, 1, 11, k, ch, 9000),
        position(61, 12, 11, k, ch, 8000),
        position(62, 2, 11, k, ch, 7000),
        position(63, 9, 11, k, ch, 9500),
        position(64, 3, 12, k, ch, 8000),
        position(65, 5, 12, k, ch, 7900),
        position(66, 4, 13, k, ch, 7500),
    ]);
    let st = &streams(&s)[0];
    assert_eq!(st.sender_backlog, Some(1000));
    assert_eq!(st.slowest_backlog, Some(500), "receiver hwm 8000 - 7500");
    let pct = st.headroom_pct.ok_or("no headroom")?;
    assert!((pct - 50.0).abs() < 1e-9, "(9000-8000)/(9000-7000): {pct}");
    Ok(())
}

#[test]
fn c3_one_stream_however_its_publisher_and_subscribers_spell_the_channel() {
    // The publisher's counters carry its URI, each subscriber's its own; the
    // subscriber's counter comes first.
    let mut s = healthy(10_000);
    let k = (77, 1001);
    s.counters.extend([
        position(50, 4, 7, k, "aeron:ipc", 1000),
        position(51, 1, 5, k, "aeron:ipc?term-length=65536", 4000),
        position(52, 12, 5, k, "aeron:ipc?term-length=65536", 3000),
    ]);
    let all = streams(&s);
    assert_eq!(all.len(), 1, "{all:?}");
    let st = &all[0];
    assert_eq!(
        st.channel, "aeron:ipc?term-length=65536",
        "the publisher's URI"
    );
    assert_eq!(st.slowest, Some(7));
    assert!(st.headroom_pct.is_some());
}

#[test]
fn c3_a_spy_behind_the_sender_sets_a_network_publishers_limit() -> TestResult {
    let mut s = healthy(10_000);
    let k = (5, 2002);
    let ch = "aeron:udp?endpoint=10.0.0.1:40123";
    s.counters.extend([
        position(60, 1, 11, k, ch, 9000),
        position(61, 12, 11, k, ch, 8000),
        position(62, 2, 11, k, ch, 7000),
        position(66, 4, 13, k, &format!("aeron-spy:{ch}"), 6000),
    ]);
    let all = streams(&s);
    assert_eq!(all.len(), 1, "{all:?}");
    let st = &all[0];
    assert_eq!(st.slowest, Some(13));
    assert_eq!(st.slowest_backlog, Some(2000), "publisher 8000 - spy 6000");
    let pct = st.headroom_pct.ok_or("no headroom")?;
    assert!(
        (pct - 100.0 / 3.0).abs() < 1e-9,
        "(9000-8000)/(9000-6000): {pct}"
    );
    Ok(())
}

#[test]
fn a_failed_read_turns_the_health_line_to_alarm() {
    let mut m = monitor_with(healthy(10_000));
    assert_eq!(m.health().verdict, Verdict::Ok);
    m.failed("no cnc.dat".into());
    let h = m.health();
    assert_eq!(h.verdict, Verdict::Alarm);
    assert_eq!(h.reasons[0], "read failed: no cnc.dat");
    m.update(healthy(11_000));
    assert_eq!(m.health().verdict, Verdict::Ok);
}

#[test]
fn the_selection_stays_on_the_same_counter_across_reads() {
    let mut m = monitor_with(small(10_000, 100));
    m.apply(Action::SortBy(2));
    m.apply(Action::Bottom);
    assert_eq!(ids(&m)[3], "34", "largest value last");
    // Bytes sent overtakes the version: the rows reorder under the selection.
    m.update(small(11_000, 1 << 40));
    let s = m.screen();
    let at = s.selected.unwrap_or(usize::MAX);
    assert_eq!(s.table.rows.get(at).map(|r| r[0].as_str()), Some("34"));
    // A new counter above it does not move it either.
    let mut more = small(12_000, 1 << 40);
    more.counters
        .insert(0, common::position(-1, 0, 0, (0, 0), "x", 1));
    more.counters[0].stream = None;
    m.update(more);
    let s = m.screen();
    let at = s.selected.unwrap_or(usize::MAX);
    assert_eq!(s.table.rows.get(at).map(|r| r[0].as_str()), Some("34"));
}

#[test]
fn every_tab_as_a_table() {
    let mut now = ipc();
    now.counters.retain(|c| c.id >= 50 || c.id == 34);
    now.errors.push(ErrorEntry {
        count: 3,
        first_ms: 0,
        last_ms: 1_000,
        message: "timeout\n\tat conductor".into(),
    });
    now.losses.push(LossEntry {
        count: 2,
        bytes: 640,
        first_ms: 86_400_000,
        last_ms: 86_400_001,
        session_id: 77,
        stream_id: 1001,
        channel: "aeron:udp?endpoint=h:1".into(),
        source: "10.0.0.2:5000".into(),
    });
    let src = Source {
        now: &now,
        previous: None,
        mark: None,
    };
    let text: Vec<String> = TABS.iter().map(|t| table(t.tab, src).render()).collect();
    assert_eq!(
        text[0],
        "id  type  value  per s  since mark  label
34     0  79364      -           -  Aeron software: version=1.54.4 commit=0
50     1   4000      -           -  type 1: 5 77 1001 aeron:ipc
51    12   3000      -           -  type 12: 5 77 1001 aeron:ipc
52     4   2500      -           -  type 4: 9 77 1001 aeron:ipc
53     4   1000      -           -  type 4: 7 77 1001 aeron:ipc
"
    );
    assert_eq!(
        text[1],
        "stream  session  pub pos  pub limit  snd pos  snd limit  rcv hwm  rcv pos  subscribers (id@pos)  slowest  behind  headroom %  alias  writer   readers           channel
  1001       77     3000       4000        -          -        -        -  7@1000 9@2500               7    2000        33.3  -      unknown  unknown, unknown  aeron:ipc
"
    );
    assert_eq!(
        text[2],
        "count  first (UTC)              last (UTC)               error                    context
    3  1970-01-01 00:00:00.000  1970-01-01 00:00:01.000  timeout |  at conductor
"
    );
    assert_eq!(
        text[3],
        "gaps  bytes lost  first (UTC)              last (UTC)               session  stream  channel                 source         alias  clients
   2         640  1970-01-02 00:00:00.000  1970-01-02 00:00:00.001       77    1001  aeron:udp?endpoint=h:1  10.0.0.2:5000  -      -
"
    );
    assert!(text[4].starts_with("field                       value\naeron dir                   /dev/shm/aeron-test\npid                         4121\nAeron version               1.54.4\nCnC version                 0.2.0\n"), "{}", text[4]);
    assert!(text[4].contains("heartbeat age ms            3\n"));
}

#[test]
fn every_tab_as_json() {
    let now = ipc();
    let src = Source {
        now: &now,
        previous: None,
        mark: None,
    };
    let counters = json(Tab::Counters, src);
    assert_eq!(counters.len(), now.counters.len());
    // 46 system counters, then the stream counters from id 50.
    assert_eq!(counters[46]["id"], 50);
    assert_eq!(counters[46]["stream"]["registration_id"], 5);
    assert_eq!(counters[46]["per_s"], serde_json::Value::Null);
    let st = json(Tab::Streams, src);
    assert_eq!(st.len(), 1);
    assert_eq!(st[0]["slowest"], 7);
    assert_eq!(st[0]["subscribers"][0]["position"], 1000);
    let driver = json(Tab::Driver, src);
    assert_eq!(driver[0]["alive"], true);
    assert_eq!(driver[0]["heartbeat_age_ms"], 3);
    assert_eq!(driver[0]["driver"]["pid"], 4121);
    assert_eq!(json(Tab::Errors, src), Vec::<serde_json::Value>::new());
    assert_eq!(json(Tab::Loss, src), Vec::<serde_json::Value>::new());
}

#[test]
fn control_characters_never_reach_a_table() {
    let mut now = small(10_000, 1);
    now.counters[0].label = "evil\u{1b}[2J\u{7}label\r".into();
    now.errors.push(ErrorEntry {
        count: 1,
        first_ms: 0,
        last_ms: 0,
        message: "bad\u{1b}]0;title\u{7}".into(),
    });
    let src = Source {
        now: &now,
        previous: None,
        mark: None,
    };
    for t in TABS {
        let text = table(t.tab, src).render();
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n'),
            "{:?}: {text:?}",
            t.tab
        );
    }
}

#[test]
fn c3_with_no_backlog_the_lowest_position_is_the_slowest() {
    // Everyone is caught up, so the positions tie; the lowest registration
    // id wins, the same on every read, not the highest.
    let mut s = healthy(10_000);
    let k = (77, 1001);
    s.counters.extend([
        position(50, 1, 5, k, "aeron:ipc", 4000),
        position(51, 12, 5, k, "aeron:ipc", 3000),
        position(52, 4, 9, k, "aeron:ipc", 3000),
        position(53, 4, 7, k, "aeron:ipc", 3000),
    ]);
    let st = &streams(&s)[0];
    assert_eq!(st.slowest_backlog, Some(0));
    assert_eq!(st.slowest, Some(7));
}

#[test]
fn c3_a_subscriber_ahead_of_its_head_is_zero_behind() {
    // A network image's subscriber read after the receiver's high-water mark
    // moved on is never a negative backlog.
    let mut s = healthy(10_000);
    let k = (5, 2002);
    let ch = "aeron:udp?endpoint=10.0.0.1:40123";
    s.counters.extend([
        position(64, 3, 12, k, ch, 8000),
        position(65, 4, 13, k, ch, 8100),
    ]);
    let st = &streams(&s)[0];
    assert_eq!(st.slowest, Some(13));
    assert_eq!(st.slowest_backlog, Some(0));
}

#[test]
fn the_selection_stays_on_the_same_stream_when_its_publication_appears() {
    // Stream 2002 is first known by its subscriber's URI; its publication
    // then names it differently, and a new stream sorts above it.
    let k = (5, 2002);
    let mut before = healthy(10_000);
    before
        .counters
        .push(position(50, 4, 7, k, "aeron:ipc", 1000));
    let mut m = Monitor::new(BUILT);
    m.set_page(10);
    m.update(before.clone());
    m.apply(Action::SelectTab(1));
    m.apply(Action::Bottom);
    let stream_id = |m: &Monitor| {
        let s = m.screen();
        let at = s.selected.unwrap_or(usize::MAX);
        s.table.rows.get(at).map(|r| r[0].clone())
    };
    assert_eq!(stream_id(&m).as_deref(), Some("2002"));
    let mut after = before;
    after.taken_ms += 1000;
    after.counters.extend([
        position(51, 1, 5, k, "aeron:ipc?term-length=65536", 4000),
        position(52, 12, 5, k, "aeron:ipc?term-length=65536", 3000),
        position(53, 4, 3, (1, 1500), "aeron:ipc", 10),
    ]);
    m.update(after);
    assert_eq!(stream_id(&m).as_deref(), Some("2002"));
}

#[test]
fn the_health_verdict_is_spelled_as_the_table_spells_it() -> TestResult {
    for v in [Verdict::Ok, Verdict::Warn, Verdict::Alarm] {
        assert_eq!(serde_json::to_value(v)?, v.to_string());
    }
    Ok(())
}

/// Row 9: a new read builds the shown tab's table, not every tab's (twice,
/// as it used to: once to remember each selection and once to find it).
#[test]
fn a_new_read_builds_only_the_shown_tab() {
    let mut m = Monitor::new(BUILT);
    m.set_page(10);
    m.update(three_streams());
    // Give every tab a selection to keep, as a user who has been through them.
    for i in 0..TABS.len() {
        m.apply(Action::SelectTab(i));
        m.apply(Action::Down);
    }
    m.apply(Action::SelectTab(0));
    let mut read = three_streams();
    for round in 1..=5 {
        read.taken_ms += 1000 * round;
        let before = m.tables_built();
        m.update(read.clone());
        let built = m.tables_built() - before;
        // The shown tab alone, three times (its selected key, finding it
        // again, clamping the selection), not once or more for each of the
        // tabs.
        assert!(built <= 3, "{built} tables built by one read");
    }
}

/// What the selection kept, for a tab that is not shown: the item, not the
/// row, so it is found again when the tab is shown after rows moved.
#[test]
fn a_tab_that_is_not_shown_keeps_its_selection_on_the_same_item() {
    let mut before = healthy(10_000);
    let k = (5, 2002);
    before
        .counters
        .push(position(50, 4, 7, k, "aeron:ipc", 1000));
    let mut m = Monitor::new(BUILT);
    m.set_page(10);
    m.update(before.clone());
    m.apply(Action::SelectTab(1));
    m.apply(Action::Bottom);
    // Away from Streams, while a stream that sorts above it appears.
    m.apply(Action::SelectTab(0));
    let mut after = before;
    after.taken_ms += 1000;
    after.counters.extend([
        position(51, 1, 5, k, "aeron:ipc?term-length=65536", 4000),
        position(53, 4, 3, (1, 1500), "aeron:ipc", 10),
    ]);
    m.update(after);
    m.apply(Action::SelectTab(1));
    let s = m.screen();
    let at = s.selected.unwrap_or(usize::MAX);
    assert_eq!(s.table.rows.get(at).map(|r| r[0].as_str()), Some("2002"));
}

#[test]
fn an_error_prints_on_one_line_whatever_the_directory_or_aeron_says() {
    for dir in ["/tmp/a\nb", "/tmp/\r\u{1b}[2J", "/tmp/\u{9b}x"] {
        for e in [
            ergo_aeron_tools::Error::Open {
                dir: dir.into(),
                reason: format!("no cnc.dat\n  at {dir}"),
            },
            ergo_aeron_tools::Error::Aeron(format!("two\nlines {dir}")),
        ] {
            let text = e.to_string();
            assert!(!text.chars().any(char::is_control), "{text:?}");
            assert!(text.contains("tmp"), "{text:?}");
        }
    }
}

/// Stream 1001 published to 8192 with recording 4 at `recorded`.
fn recording(taken_ms: i64, recorded: i64) -> Snapshot {
    let mut s = healthy(taken_ms);
    s.counters
        .push(position(90, 12, 7, (55, 1001), "aeron:ipc", 8192));
    s.counters.push(Counter {
        id: 91,
        type_id: 100,
        value: recorded,
        label: "rec-pos: 4 55 1001 aeron:ipc".into(),
        stream: None,
    });
    s
}

#[test]
fn health_warns_when_a_recording_stands_still_behind_its_stream() {
    let now = recording(10_000, 6144);
    let h = judge(Some(&recording(9_000, 6144)), &now, no_mark(), BUILT);
    assert_eq!(h.verdict, Verdict::Warn, "{:?}", h.reasons);
    assert_eq!(
        h.reasons,
        ["recording 4 of stream 1001 session 55: stood at 6144 for 1000 ms, 2048 bytes behind"]
    );
    for (before, now) in [
        // Moving, though still behind.
        (recording(9_000, 4096), recording(10_000, 6144)),
        // Flat, with nothing left to record.
        (recording(9_000, 8192), recording(10_000, 8192)),
        // Reads too close together to say that it stands.
        (recording(9_990, 6144), recording(10_000, 6144)),
    ] {
        let h = judge(Some(&before), &now, no_mark(), BUILT);
        assert_eq!(h.verdict, Verdict::Ok, "{:?}", h.reasons);
    }
    // One read cannot say.
    assert_eq!(judge(None, &now, no_mark(), BUILT).verdict, Verdict::Ok);
}

#[test]
fn health_does_not_warn_on_a_burst_just_before_the_second_read() {
    let mut before = recording(9_000, 6144);
    set(&mut before, 90, 6144);
    let h = judge(Some(&before), &recording(10_000, 6144), no_mark(), BUILT);
    assert_eq!(h.verdict, Verdict::Ok, "{:?}", h.reasons);
}

/// Packet loss holds a recording at the gap, where it has nothing to read: the
/// receiver has seen past the gap and its position has not.
#[test]
fn health_does_not_blame_a_recording_for_a_gap_in_the_stream() {
    let received = |taken_ms: i64, contiguous: i64| {
        let mut s = recording(taken_ms, 6144);
        s.counters.retain(|c| c.id != 90);
        let k = (55, 1001);
        s.counters.extend([
            position(92, 3, 7, k, "aeron:ipc", 8192),
            position(93, 5, 7, k, "aeron:ipc", contiguous),
        ]);
        s
    };
    for (contiguous, reasons) in [
        (6144, &[][..]),
        (
            7168,
            &[
                "recording 4 of stream 1001 session 55: stood at 6144 for 1000 ms, 1024 bytes behind",
            ],
        ),
    ] {
        let before = received(9_000, contiguous);
        let now = received(10_000, contiguous);
        let h = judge(Some(&before), &now, no_mark(), BUILT);
        assert_eq!(h.reasons, reasons, "contiguous to {contiguous}");
    }
}
