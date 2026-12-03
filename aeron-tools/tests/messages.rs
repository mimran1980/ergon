//! The Messages tab on the core alone (T21, T19 for the preview, C6): what
//! the tap hands over, decoded, filtered, paused, previewed and searched,
//! with no terminal and no driver.

mod common;

use std::sync::Arc;

use common::{BUILT, TestResult, healthy, position};
use ergo_aeron_tools::interpret::{Interpreter, builtin::enum_name};
use ergo_aeron_tools::messages::RING;
use ergo_aeron_tools::tap::{Batch, Captured};
use ergo_aeron_tools::{Action, KEYS, Key, Monitor, TABS, Tab, messages};
use ergo_sbe_inspect::Catalogue;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn car() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(std::fs::read(format!(
        "{ROOT}/../sbe/inspect/tests/book/car.bin"
    ))?)
}

fn schemas() -> Result<Arc<Catalogue>, Box<dyn std::error::Error>> {
    Ok(Arc::new(
        Catalogue::builder()
            .path(format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml"))?
            .build()?,
    ))
}

fn batch(payloads: &[Vec<u8>], first: i64) -> Batch {
    Batch {
        messages: payloads
            .iter()
            .enumerate()
            .map(|(i, b)| Captured {
                position: first + 160 * i64::try_from(i).unwrap_or(0),
                session_id: 7,
                stream_id: 1001,
                bytes: b.clone(),
            })
            .collect(),
        ..Batch::default()
    }
}

fn on_messages(m: &mut Monitor) {
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Messages)
        .unwrap_or(0);
    m.apply(Action::SelectTab(at));
}

fn monitor() -> Result<Monitor, Box<dyn std::error::Error>> {
    let mut m = Monitor::new(BUILT).with_schemas(schemas()?);
    m.tapped("stream 1001 session 7 aeron:ipc (publication)".into());
    on_messages(&mut m);
    Ok(m)
}

fn type_row(m: &Monitor, name: &str) -> Option<Vec<String>> {
    m.screen().types.rows.into_iter().find(|r| r[0] == name)
}

#[test]
fn messages_are_decoded_with_the_schemas_and_counted_per_type() -> TestResult {
    let mut m = monitor()?;
    let car = car()?;
    m.update(healthy(1_000));
    m.take(
        batch(&[car.clone(), car.clone(), vec![1, 2, 3], car], 0),
        1_000,
    );
    let s = m.screen();
    assert_eq!(s.tab, Some(Tab::Messages));
    assert_eq!(s.table.columns[5], "decoded");
    assert_eq!(s.table.rows.len(), 4);
    assert_eq!(&s.table.rows[0][3..5], ["Exact", "Car"]);
    assert!(
        s.table.rows[0][5].contains("model: \"Civic VTi\""),
        "{:?}",
        s.table.rows[0]
    );
    assert_eq!(&s.table.rows[2][3..5], ["Unknown", "?"]);
    assert_eq!(
        type_row(&m, "Car"),
        Some(vec!["Car".into(), "3".into(), "-".into(), "108".into()])
    );
    assert_eq!(type_row(&m, "?").map(|r| r[1].clone()), Some("1".into()));
    // Rates per type come with each read of the driver, a second apart.
    m.take(batch(&[car_bytes()?, car_bytes()?], 1000), 1_500);
    m.update(healthy(2_000));
    assert_eq!(type_row(&m, "Car").map(|r| r[2].clone()), Some("5".into()));
    assert!(
        s.messages.contains("stream 1001") && s.messages.contains("4 read"),
        "{}",
        s.messages
    );
    Ok(())
}

fn car_bytes() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    car()
}

#[test]
fn the_fuzzy_filter_keeps_matching_messages_in_time_order() -> TestResult {
    let mut m = monitor()?;
    let car = car()?;
    m.take(
        batch(&[car.clone(), b"plain text here".to_vec(), car], 0),
        1_000,
    );
    m.apply(Action::Search);
    for c in "civic".chars() {
        m.key(Key::Char(c));
    }
    let s = m.screen();
    let positions: Vec<&str> = s.table.rows.iter().map(|r| r[0].as_str()).collect();
    assert_eq!(positions, ["0", "320"], "only the Car messages, in order");
    assert_eq!(
        s.hits[0].iter().map(Vec::len).sum::<usize>(),
        5,
        "the matched characters are marked"
    );
    Ok(())
}

#[test]
fn the_selection_follows_the_newest_message_until_moved() -> TestResult {
    let mut m = monitor()?;
    let car = car()?;
    m.take(batch(&[car.clone(), car.clone()], 0), 1);
    assert_eq!(m.screen().selected, Some(1));
    m.take(batch(std::slice::from_ref(&car), 320), 2);
    assert_eq!(m.screen().selected, Some(2), "at the end, it follows");
    m.apply(Action::Up);
    m.take(batch(&[car], 480), 3);
    let s = m.screen();
    assert_eq!(s.selected, Some(1));
    assert_eq!(s.table.rows[1][0], "160", "moved, it stays on its message");
    Ok(())
}

#[test]
fn pause_freezes_the_list_while_the_tap_reads_on() -> TestResult {
    let mut m = monitor()?;
    let car = car()?;
    m.take(batch(std::slice::from_ref(&car), 0), 1);
    m.apply(Action::Pause);
    m.take(batch(&[car.clone(), car], 160), 2);
    let s = m.screen();
    assert!(s.paused);
    assert_eq!(s.table.rows.len(), 1);
    m.apply(Action::Pause);
    assert_eq!(m.screen().table.rows.len(), 3);
    assert_eq!(m.messages().total, 3);
    Ok(())
}

#[test]
fn the_preview_shows_the_message_and_search_moves_between_matches() -> TestResult {
    let mut m = monitor()?;
    m.set_page(10);
    m.take(batch(&[car()?], 0), 1);
    m.apply(Action::Open);
    let p = m.screen().preview.ok_or("the preview is open")?;
    assert!(
        p.lines[0].starts_with("stream 1001 session 7 position 0"),
        "{}",
        p.lines[0]
    );
    assert!(
        p.lines
            .iter()
            .any(|l| l.trim() == "manufacturer: \"Honda\""),
        "{:?}",
        p.lines
    );
    assert!(
        m.screen().detail.is_none(),
        "the preview replaces the row detail"
    );

    m.apply(Action::Search);
    for c in "speed: \\d+".chars() {
        m.key(Key::Char(c));
    }
    m.key(Key::Enter);
    let p = m.screen().preview.ok_or("open")?;
    assert_eq!(p.matches.len(), 2, "{:?}", p.matches);
    let (first, second) = (p.matches[0], p.matches[1]);
    assert_eq!(p.current, Some(0));
    assert!(p.lines[first.0].contains("speed: 30"));
    let picked: String = p.lines[first.0]
        .chars()
        .skip(first.1)
        .take(first.2 - first.1)
        .collect();
    assert_eq!(picked, "speed: 30", "the range covers the match");
    assert_eq!(p.scroll, first.0, "typing shows the first match");
    m.key(Key::Char('n'));
    let p = m.screen().preview.ok_or("open")?;
    assert_eq!((p.current, p.scroll), (Some(1), second.0));
    m.key(Key::Char('n'));
    assert_eq!(
        m.screen().preview.ok_or("open")?.current,
        Some(0),
        "n wraps"
    );
    m.key(Key::Char('N'));
    assert_eq!(m.screen().preview.ok_or("open")?.current, Some(1));
    // Smart case: a capital makes case count.
    m.apply(Action::Search);
    m.key(Key::Backspace);
    for _ in 0.."speed: \\d".len() {
        m.key(Key::Backspace);
    }
    for c in "Honda".chars() {
        m.key(Key::Char(c));
    }
    assert_eq!(m.screen().preview.ok_or("open")?.matches.len(), 1);
    m.key(Key::Backspace);
    m.key(Key::Char('A'));
    assert_eq!(m.screen().preview.ok_or("open")?.matches.len(), 0);
    m.key(Key::Esc);
    let p = m
        .screen()
        .preview
        .ok_or("Esc first clears the pattern, the preview stays")?;
    assert_eq!(p.query, "");
    Ok(())
}

#[test]
fn a_pattern_that_is_not_a_regex_is_shown_as_an_error_not_a_failure() -> TestResult {
    let mut m = monitor()?;
    m.take(batch(&[car()?], 0), 1);
    m.apply(Action::Open);
    m.apply(Action::Search);
    m.key(Key::Char('('));
    let p = m.screen().preview.ok_or("open")?;
    assert!(p.error.is_some() && p.matches.is_empty(), "{p:?}");
    Ok(())
}

#[test]
fn t19_no_key_changes_the_preview_text() -> TestResult {
    let mut m = monitor()?;
    m.set_page(4);
    m.take(batch(&[car()?], 0), 1);
    m.apply(Action::Open);
    let text = m.screen().preview.ok_or("open")?.lines;
    for b in KEYS {
        if matches!(
            b.action,
            Action::Back
                | Action::Open
                | Action::Search
                | Action::NextTab
                | Action::PrevTab
                | Action::Help
                // Opens the history picker, which then takes the keys (modes.rs).
                | Action::History
        ) {
            continue;
        }
        for key in b.plain {
            m.key(*key);
            let now = m.screen().preview.ok_or("still open")?;
            assert_eq!(now.lines, text, "{key:?} changed the preview");
        }
    }
    // Movement scrolls the preview, not the list.
    m.apply(Action::Top);
    m.apply(Action::Down);
    m.apply(Action::Down);
    assert_eq!(m.screen().preview.ok_or("open")?.scroll, 2);
    m.apply(Action::Bottom);
    assert_eq!(m.screen().preview.ok_or("open")?.scroll, text.len() - 1);
    m.apply(Action::Back);
    assert!(m.screen().preview.is_none(), "Back closes it");
    Ok(())
}

#[test]
fn watch_on_the_streams_tab_asks_for_the_selected_stream() -> TestResult {
    let mut m = Monitor::new(BUILT);
    let mut s = healthy(1_000);
    let next = i32::try_from(s.counters.len())?;
    s.counters
        .push(position(next, 12, 50, (77, 1001), "aeron:ipc", 4096));
    s.counters
        .push(position(next + 1, 1, 50, (77, 1001), "aeron:ipc", 36_864));
    m.update(s);
    m.apply(Action::SelectTab(1));
    assert_eq!(m.tab(), Tab::Streams);
    m.key(Key::Char('w'));
    assert_eq!(m.take_tap_request(), Some((1001, 77)));
    assert_eq!(m.take_tap_request(), None, "asked once");
    assert_eq!(m.tab(), Tab::Messages);
    m.apply(Action::Watch);
    assert_eq!(m.take_tap_request(), None, "only on the Streams tab");
    Ok(())
}

#[test]
fn an_open_preview_stays_on_its_message_as_others_arrive() -> TestResult {
    let mut m = monitor()?;
    let car = car()?;
    m.take(batch(std::slice::from_ref(&car), 0), 1);
    m.apply(Action::Open);
    let first = m.screen().preview.ok_or("open")?.lines;
    m.take(batch(&[car.clone(), car.clone()], 160), 2);
    assert_eq!(m.screen().preview.ok_or("still open")?.lines, first);
    m.apply(Action::Pause);
    m.take(batch(std::slice::from_ref(&car), 480), 3);
    m.apply(Action::Pause);
    assert_eq!(
        m.screen().preview.ok_or("still open")?.lines,
        first,
        "across a pause"
    );
    // Its message falls off the ring: the preview closes, never shows another.
    let many = vec![vec![1_u8; 4]; RING];
    m.take(batch(&many, 640), 4);
    assert!(m.screen().preview.is_none());
    Ok(())
}

#[test]
fn the_ring_is_bounded_and_counts_what_fell_off() -> TestResult {
    let mut m = monitor()?;
    let small = vec![vec![9_u8; 4]; RING + 25];
    m.take(batch(&small, 0), 1);
    let msgs = m.messages();
    assert_eq!(
        (msgs.ring.len(), msgs.total, msgs.dropped),
        (RING, RING as u64 + 25, 25)
    );
    assert_eq!(
        type_row(&m, "?").map(|r| r[1].clone()),
        Some((RING + 25).to_string()),
        "every message is counted by type, kept in the list or not"
    );
    m.take(
        Batch {
            skipped: 4096,
            broken: 1,
            dropped: 3,
            ..Batch::default()
        },
        2,
    );
    let status = m.screen().messages;
    assert!(
        status.contains("skipped 4096 bytes")
            && status.contains("dropped 28")
            && status.contains("cut 1"),
        "{status}"
    );
    Ok(())
}

#[test]
fn with_no_schema_messages_are_shown_as_bytes() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.tapped("t".into());
    on_messages(&mut m);
    m.take(batch(&[vec![0xde, 0xad, 0xbe, 0xef]], 0), 1);
    let s = m.screen();
    assert_eq!(s.table.rows[0][5], "4 bytes  de ad be ef");
    m.apply(Action::Open);
    let p = m.screen().preview.ok_or("open")?;
    assert_eq!(p.lines.last().map(String::as_str), Some("de ad be ef"));
    Ok(())
}

/// The catalogue of the trade schema: a timestamp, a price and a side.
fn trade_catalogue() -> Result<Catalogue, Box<dyn std::error::Error>> {
    Ok(Catalogue::builder()
        .path(format!("{ROOT}/tests/fixtures/interpret.xml"))?
        .build()?)
}

/// A monitor on the Messages tab, with the trade schema.
fn trade_monitor() -> Result<Monitor, Box<dyn std::error::Error>> {
    let mut m = Monitor::new(BUILT).with_schemas(Arc::new(trade_catalogue()?));
    m.tapped("stream 1001 session 7 aeron:ipc (publication)".into());
    on_messages(&mut m);
    Ok(m)
}

/// One trade: a timestamp in nanoseconds, a price and a side.
fn trade() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&17u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&42u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1_764_547_200_000_000_000i64.to_le_bytes());
    bytes.extend_from_slice(&123_450_000_000i64.to_le_bytes());
    bytes.push(1);
    bytes
}

const fn captured(bytes: Vec<u8>) -> Captured {
    Captured {
        position: 0,
        session_id: 7,
        stream_id: 1001,
        bytes,
    }
}

#[test]
fn a_decoded_message_shows_what_its_values_mean() -> TestResult {
    let catalogue = trade_catalogue()?;
    let interpreter = Interpreter::builder()
        .convert_type("Side", enum_name())
        .build();
    let d = messages::decode_with(
        Some(&catalogue),
        Some(&interpreter),
        captured(trade()),
        1_000,
    );

    // The table's decoded column: the raw value, then what it means.
    let row = messages::row(&d);
    assert!(
        row[5].contains("ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, name?)"),
        "{}",
        row[5]
    );
    assert!(
        row[5].contains("value: 123450000000 -> 1234.5 (1e-8, schema)"),
        "{}",
        row[5]
    );
    assert!(row[5].contains("side: 1 -> BUY (converter)"), "{}", row[5]);

    // The JSON: the raw value and what it means.
    let json = messages::json(Some(&catalogue), &d);
    let meanings = &json["interpreted"];
    assert_eq!(meanings["ts"]["raw"], 1_764_547_200_000_000_000i64);
    assert_eq!(
        meanings["ts"]["interpreted"]["value"],
        "2025-12-01 00:00:00.000000000 UTC"
    );
    assert_eq!(meanings["ts"]["interpreted"]["kind"], "timestamp");
    assert_eq!(meanings["ts"]["interpreted"]["how"], "name");
    assert_eq!(meanings["ts"]["interpreted"]["unit"], "ns");
    assert_eq!(meanings["price.value"]["raw"], 123_450_000_000i64);
    assert_eq!(meanings["price.value"]["interpreted"]["value"], "1234.5");
    assert_eq!(meanings["price.value"]["interpreted"]["how"], "schema");
    assert_eq!(meanings["side"]["raw"], 1);
    assert_eq!(meanings["side"]["interpreted"]["value"], "BUY");
    Ok(())
}

#[test]
fn the_interpret_key_shows_what_the_values_mean() -> TestResult {
    let mut m = trade_monitor()?;
    m.take(batch(&[trade()], 0), 1_000);
    let before = m.screen().table.rows[0][5].clone();
    assert!(
        !before.contains("->"),
        "the values are as they are on the wire: {before}"
    );

    // The key turns the meanings on: the raw value first, what it means next
    // to it, and a guess marked with a question mark.
    m.key(Key::Char('i'));
    let after = m.screen().table.rows[0][5].clone();
    assert!(
        after.contains("ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, name?)"),
        "{after}"
    );
    assert!(
        after.contains("value: 123450000000 -> 1234.5 (1e-8, schema)"),
        "{after}"
    );

    // The preview says how each value was derived.
    m.apply(Action::Open);
    let p = m.screen().preview.ok_or("open")?;
    assert!(
        p.lines.iter().any(|l| l
            .contains("ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, name?)")),
        "{:?}",
        p.lines
    );
    assert!(
        p.lines
            .iter()
            .any(|l| l.contains("value: 123450000000 -> 1234.5 (1e-8, schema)")),
        "{:?}",
        p.lines
    );

    // And off again: the reading is the one it was.
    m.key(Key::Char('i'));
    assert_eq!(m.screen().table.rows[0][5], before);
    Ok(())
}

#[test]
fn the_interpreter_the_run_was_given_shows_the_meanings_from_the_start() -> TestResult {
    let mut m = Monitor::new(BUILT).with_schemas(Arc::new(trade_catalogue()?));
    m = m.with_interpreter(Arc::new(Interpreter::standard()));
    m.tapped("stream 1001 session 7 aeron:ipc (publication)".into());
    on_messages(&mut m);
    m.take(batch(&[trade()], 0), 1_000);
    let row = m.screen().table.rows[0][5].clone();
    assert!(
        row.contains("ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, name?)"),
        "{row}"
    );
    // The status line says the meanings are shown.
    assert!(
        m.screen().messages.contains("interpret"),
        "{}",
        m.screen().messages
    );
    Ok(())
}

#[test]
fn with_no_interpreter_the_reading_is_the_one_it_was() -> TestResult {
    let catalogue = trade_catalogue()?;
    let plain = messages::decode(Some(&catalogue), captured(trade()), 1_000);
    assert!(
        plain.line.contains("ts: 1764547200000000000,"),
        "{}",
        plain.line
    );
    assert!(
        plain.line.contains("value: 123450000000 }"),
        "{}",
        plain.line
    );
    assert!(plain.interpreted.is_empty());
    // The JSON carries no interpretation either.
    let json = messages::json(Some(&catalogue), &plain);
    assert_eq!(json["interpreted"], serde_json::json!({}));
    Ok(())
}
