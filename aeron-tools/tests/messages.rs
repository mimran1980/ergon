//! The Messages tab on the core alone (T21, T19 for the preview, C6): what
//! the tap hands over, decoded, filtered, paused, previewed and searched,
//! with no terminal and no driver.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{BUILT, TestResult, healthy, position};
use ergo_aeron_tools::interpret::{Interpreter, builtin::enum_name, converter};
use ergo_aeron_tools::messages::{COPY_LIMIT, RING};
use ergo_aeron_tools::monitor::{MATCH_LIMIT, search};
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
fn f12_compact_decode_has_an_output_byte_budget() -> TestResult {
    let catalogue = Catalogue::builder()
        .xml(
            "samples",
            r#"
<messageSchema package="demo" id="3" version="0">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint16"/>
    </composite>
  </types>
  <message name="Samples" id="1">
    <group name="samples" id="2">
      <field name="correctedTemperatureInDegreesCelsius" id="3" type="uint8"/>
    </group>
  </message>
</messageSchema>"#,
        )?
        .build()?;
    let mut bytes = [0_u16, 1, 3, 0, 1, 2048]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    bytes.extend([20; 2048]);
    let decoded = messages::decode_with(
        Some(&catalogue),
        None,
        Captured {
            position: 0,
            session_id: 7,
            stream_id: 1,
            bytes,
        },
        0,
    );
    assert_eq!(decoded.name, "Samples");
    assert!(
        decoded.line.len() <= 64 * 1024,
        "{} bytes",
        decoded.line.len()
    );
    assert!(decoded.line.contains("output limit"));
    Ok(())
}

#[test]
fn json_payload_is_detected_and_pretty_printed() -> TestResult {
    let mut m = monitor()?;
    m.take(batch(&[br#" {"event":[1,2]} "#.to_vec()], 0), 1);
    assert_eq!(&m.screen().table.rows[0][3..5], ["JSON", "JSON"]);
    m.apply(Action::Open);
    let preview = m.screen().preview.ok_or("open")?.lines.join("\n");
    assert!(
        preview.contains("{\n  \"event\": [\n    1,\n    2\n  ]\n}"),
        "{preview}"
    );
    Ok(())
}

#[test]
fn non_json_payload_is_not_misdetected() -> TestResult {
    for bytes in [
        b"12345678".as_slice(),
        b"{not json}",
        b"{}\0",
        b"{\"event\":\"\xff\"}",
    ] {
        let mut m = monitor()?;
        m.take(batch(&[bytes.to_vec()], 0), 1);
        assert_ne!(m.screen().table.rows[0][3], "JSON");
        m.apply(Action::Open);
        let preview = m.screen().preview.ok_or("open")?.lines.join("\n");
        assert!(preview.contains('|'), "{preview}");
    }
    Ok(())
}

#[test]
fn oversize_json_payload_stays_raw() -> TestResult {
    // The complete JSON document is at the start of the payload. Its
    // trailing whitespace still counts against the input limit.
    let mut bytes = b"{\"event\":true}".to_vec();
    bytes.resize(ergo_aeron_tools::budget::DECODE_INPUT + 1, b' ');
    let mut m = monitor()?;
    m.take(batch(&[bytes], 0), 1);
    assert_ne!(m.screen().table.rows[0][3], "JSON");
    m.apply(Action::Open);
    let preview = m.screen().preview.ok_or("open")?.lines.join("\n");
    assert!(preview.contains("[truncated]"), "{preview}");
    assert!(preview.contains("7b 22 65 76 65 6e 74 22"), "{preview}");
    Ok(())
}

#[test]
fn deeply_nested_json_payload_stays_raw() -> TestResult {
    let mut m = monitor()?;
    let input = |depth: usize| format!("{}\"[[]]\"{}", "[".repeat(depth), "]".repeat(depth));
    m.take(
        batch(&[input(32).into_bytes(), input(33).into_bytes()], 0),
        1,
    );
    let screen = m.screen();
    assert_eq!(screen.table.rows[0][3], "JSON");
    assert_ne!(screen.table.rows[1][3], "JSON");
    Ok(())
}

#[test]
fn raw_preview_toggles_for_json_and_sbe() -> TestResult {
    for (bytes, decoded_text, raw_text) in [
        (
            br#"{"event":1}"#.to_vec(),
            "\"event\": 1",
            "7b 22 65 76 65 6e 74 22",
        ),
        (car()?, "Civic VTi", "43 69 76 69 63"),
    ] {
        let mut m = monitor()?;
        m.take(batch(&[bytes], 0), 1);
        m.apply(Action::Open);
        let decoded = m.screen().preview.ok_or("open")?.lines;
        m.key(Key::Char('x'));
        let raw = m.screen().preview.ok_or("open")?.lines.join("\n");
        assert!(raw.contains(raw_text) && raw.contains('|'), "{raw}");
        assert!(decoded.join("\n").contains(decoded_text), "{decoded:?}");
        assert_ne!(raw, decoded.join("\n"));
        m.key(Key::Char('x'));
        assert_eq!(m.screen().preview.ok_or("open")?.lines, decoded);
    }
    Ok(())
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
fn the_list_filter_keeps_matching_messages_in_time_order() -> TestResult {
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
fn a_filter_matching_everything_keeps_marks_only_for_what_a_screen_can_show() -> TestResult {
    let mut m = monitor()?;
    // Payloads no schema reads: each decoded line is far wider than a screen.
    m.take(batch(&vec![vec![0xab; 4096]; 150], 0), 1_000);
    m.apply(Action::Search);
    m.key(Key::Char('.'));
    m.apply(Action::InputDone);
    m.apply(Action::Top);
    let s = m.screen();
    assert_eq!(s.table.rows.len(), 150);
    assert!(
        s.table.rows[0][5].chars().count() > 8_000,
        "the line is whole"
    );
    assert!(s.hits[0].iter().any(|cell| !cell.is_empty()));
    for (i, row) in s.hits.iter().enumerate() {
        let most = if i < 100 { 1024 } else { 0 };
        let longest = row.iter().map(Vec::len).max().unwrap_or(0);
        assert!(longest <= most, "row {i}: {longest} marks in a cell");
    }
    Ok(())
}

#[test]
fn the_preview_search_stops_at_its_limit() -> TestResult {
    // A frame searches the whole preview again, so what it holds is bounded.
    let line = format!("é{}", "z".repeat(5_999));
    let found = search("z", &[line, "z".repeat(6_000)])?;
    assert_eq!(found.len(), MATCH_LIMIT);
    assert_eq!(found[0], (0, 1, 2));
    assert_eq!(found[MATCH_LIMIT - 1], (1, 4_000, 4_001));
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
                // Closes the preview, as Back does.
                | Action::Close
                | Action::Open
                | Action::Search
                | Action::NextTab
                | Action::PrevTab
                | Action::Help
                // Opens the history picker, which then takes the keys (modes.rs).
                | Action::History
                // Shows the same text full screen (tui_style.rs).
                | Action::Zoom
        ) {
            continue;
        }
        for key in b.plain {
            m.key(*key);
            if b.action == Action::RawPayload {
                assert_ne!(m.screen().preview.ok_or("still open")?.lines, text);
                m.key(*key);
            }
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
fn the_meanings_are_shown_from_the_start_and_the_interpret_key_hides_them() -> TestResult {
    let mut m = trade_monitor()?;
    m.take(batch(&[trade()], 0), 1_000);
    // The raw value first, what it means next to it, and a guess marked
    // with a question mark.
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

    // The key hides them: the values are as they are on the wire.
    m.apply(Action::Back);
    m.key(Key::Char('i'));
    let before = m.screen().table.rows[0][5].clone();
    assert!(
        !before.contains("->"),
        "the values are as they are on the wire: {before}"
    );
    assert!(!m.screen().messages.contains("interpret"));
    // And on again.
    m.key(Key::Char('i'));
    assert_eq!(m.screen().table.rows[0][5], after);
    Ok(())
}

/// The sample's shape: a message inside another's var data. Its values mean
/// something too, in the list, the preview and the JSON.
#[test]
fn a_message_nested_in_var_data_shows_what_its_values_mean() -> TestResult {
    let mut m = Monitor::new(BUILT).with_schemas(Arc::new(nested_catalogue()?));
    m.tapped("stream 1001 session 7 aeron:ipc (publication)".into());
    on_messages(&mut m);
    m.take(batch(&[app_message(&trade_in_app())], 0), 1_000);
    let row = m.screen().table.rows[0][5].clone();
    let stamp =
        "exchangeTimestamp: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, schema)";
    assert!(row.contains(stamp), "{row}");
    assert!(
        row.contains("mantissa: 12345 -> 123.45 (1e-2, schema)"),
        "{row}"
    );
    m.apply(Action::Open);
    let p = m.screen().preview.ok_or("open")?;
    assert!(p.lines.iter().any(|l| l.contains(stamp)), "{:?}", p.lines);

    let d = messages::decode_with(
        Some(&nested_catalogue()?),
        Some(&Interpreter::standard()),
        captured(app_message(&trade_in_app())),
        1_000,
    );
    let json = messages::json(Some(&nested_catalogue()?), &d);
    let meanings = &json["interpreted"];
    assert_eq!(
        meanings["payload/exchangeTimestamp"]["interpreted"]["value"],
        "2025-12-01 00:00:00.000000000 UTC"
    );
    assert_eq!(
        meanings["payload/price.mantissa"]["interpreted"]["value"],
        "123.45"
    );
    assert_eq!(meanings["payload/price.mantissa"]["raw"], 12_345);
    Ok(())
}

/// The list filter is a regular expression over the whole line, meanings
/// and nested values included: a number matches only where its digits
/// stand together.
#[test]
fn the_list_filter_matches_a_number_only_where_it_stands() -> TestResult {
    let mut m = Monitor::new(BUILT).with_schemas(Arc::new(nested_catalogue()?));
    m.tapped("stream 1001 session 7 aeron:ipc (publication)".into());
    on_messages(&mut m);
    m.take(batch(&[app_message(&trade_in_app())], 0), 1_000);
    let filter = |m: &mut Monitor, text: &str| {
        m.apply(Action::Search);
        for c in text.chars() {
            m.key(Key::Char(c));
        }
        m.key(Key::Enter);
        let rows = m.screen().table.rows.len();
        m.apply(Action::Back);
        rows
    };
    // Every character is in the line, in order, but never together.
    assert_eq!(filter(&mut m, "4545"), 0);
    assert_eq!(filter(&mut m, "BuyBTC"), 0);
    assert_eq!(filter(&mut m, "17645472"), 1);
    // The nested trade's meaning is in the line.
    assert_eq!(filter(&mut m, "2025-12-01"), 1);
    assert_eq!(filter(&mut m, "123\\.45"), 1);
    // Half typed: matched as it is written, and the filter line says so.
    m.apply(Action::Search);
    for c in "123.4(".chars() {
        m.key(Key::Char(c));
    }
    let s = m.screen();
    assert_eq!(s.table.rows.len(), 0);
    assert!(s.filter_literal, "the filter line says it is literal");
    Ok(())
}

/// The catalogue of the sample's schema: an `AppMessage` whose var data
/// holds a `Trade` or an `L2Book`.
fn nested_catalogue() -> Result<Catalogue, Box<dyn std::error::Error>> {
    Ok(Catalogue::builder()
        .path(format!(
            "{ROOT}/../samples/exchange-example/schemas/normalized-app.xml"
        ))?
        .build()?)
}

/// The sample's `Trade`: price 123.45, size 2.
fn trade_in_app() -> Vec<u8> {
    let mut bytes = Vec::new();
    for v in [44u16, 3, 92, 0] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.push(1);
    bytes.extend_from_slice(&1_764_547_200_000_000_000u64.to_le_bytes());
    bytes.extend_from_slice(&1_764_547_200_000_000_500u64.to_le_bytes());
    bytes.extend_from_slice(&7u64.to_le_bytes());
    bytes.extend_from_slice(&12_345i64.to_le_bytes());
    bytes.push((-2i8).cast_unsigned());
    bytes.extend_from_slice(&2i64.to_le_bytes());
    bytes.push(0);
    bytes.push(1);
    bytes.extend_from_slice(&7u32.to_le_bytes());
    bytes.extend_from_slice(b"BTCUSDT");
    bytes
}

/// The sample's `AppMessage` holding `payload`.
fn app_message(payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for v in [8u16, 1, 92, 0] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(&1_764_547_200_000_000_000u64.to_le_bytes());
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(b"app");
    bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(0).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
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

/// The sample's `L2Book` as `just run-sample` publishes it: one bid and one
/// ask, price 50000.12 x 0.25 and 50000.14 x 0.1.
fn book_in_app() -> Vec<u8> {
    let mut bytes = Vec::new();
    for v in [25u16, 2, 92, 0] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.push(1);
    bytes.extend_from_slice(&1_764_547_200_000_000_000u64.to_le_bytes());
    bytes.extend_from_slice(&1_764_547_200_000_000_500u64.to_le_bytes());
    bytes.extend_from_slice(&7u64.to_le_bytes());
    for (price, size) in [(5_000_012i64, 250i64), (5_000_014, 100)] {
        bytes.extend_from_slice(&18u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&price.to_le_bytes());
        bytes.push((-2i8).cast_unsigned());
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.push((-3i8).cast_unsigned());
    }
    bytes.extend_from_slice(&7u32.to_le_bytes());
    bytes.extend_from_slice(b"BTCUSDT");
    bytes
}

/// What the owner of the sample reads: the nested book's and trade's
/// timestamps as dates, prices and sizes as decimals, in the list line and
/// in the preview.
#[test]
fn the_samples_book_and_trade_show_dates_and_decimals_in_the_list_and_the_preview() -> TestResult {
    let dates = [
        "exchangeTimestamp: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC",
        "receiveTimestamp: 1764547200000000500 -> 2025-12-01 00:00:00.000000500 UTC",
    ];
    let cases: [(Vec<u8>, &[&str]); 2] = [
        (
            book_in_app(),
            &[
                "mantissa: 5000012 -> 50000.12 (1e-2, schema)",
                "mantissa: 250 -> 0.25 (1e-3, schema)",
                "mantissa: 5000014 -> 50000.14 (1e-2, schema)",
                "mantissa: 100 -> 0.1 (1e-3, schema)",
            ],
        ),
        (
            trade_in_app(),
            &[
                "mantissa: 12345 -> 123.45 (1e-2, schema)",
                "mantissa: 2 -> 2 (1e0, schema)",
            ],
        ),
    ];
    for (payload, decimals) in cases {
        let mut m = Monitor::new(BUILT).with_schemas(Arc::new(nested_catalogue()?));
        m.tapped("stream 1002 session 7 aeron:ipc (publication)".into());
        on_messages(&mut m);
        m.take(batch(&[app_message(&payload)], 0), 1_000);
        let row = m.screen().table.rows[0][5].clone();
        m.apply(Action::Open);
        let preview = m.screen().preview.ok_or("open")?.lines.join("\n");
        for meaning in dates.iter().chain(decimals) {
            assert!(row.contains(meaning), "list, {meaning}: {row}");
            assert!(preview.contains(meaning), "preview, {meaning}: {preview}");
        }
    }
    Ok(())
}

#[test]
fn zoom_belongs_to_one_open_preview() -> TestResult {
    let mut m = monitor()?;
    let car = car()?;
    m.take(batch(std::slice::from_ref(&car), 0), 1);
    m.apply(Action::Open);
    m.apply(Action::Zoom);
    assert!(m.screen().zoomed);
    // Another tab has its own preview state.
    m.apply(Action::SelectTab(0));
    assert!(!m.screen().zoomed);
    on_messages(&mut m);
    assert!(m.screen().zoomed, "still zoomed on coming back");
    // Its message falls off the ring: the preview closes, and the zoom with it.
    m.take(batch(&vec![vec![1_u8; 4]; RING], 160), 2);
    assert!(m.screen().preview.is_none());
    m.apply(Action::Open);
    assert!(m.screen().preview.is_some());
    assert!(!m.screen().zoomed, "a new preview is beside the list");
    // A new tap starts unzoomed too.
    m.apply(Action::Zoom);
    m.tapped("t".into());
    m.take(batch(std::slice::from_ref(&car), 0), 3);
    m.apply(Action::Open);
    assert!(!m.screen().zoomed);
    Ok(())
}

#[test]
fn a_copy_is_bounded_and_says_what_was_left_out() -> TestResult {
    // With no schema the preview is the bytes in hex, one line per 16.
    let mut bare = Monitor::new(BUILT);
    bare.tapped("t".into());
    on_messages(&mut bare);
    bare.take(batch(&[vec![0xab; 4 << 20]], 0), 1);
    bare.apply(Action::Open);
    bare.apply(Action::Copy);
    let text = bare.take_copy().ok_or("copied")?;
    assert!(text.len() <= COPY_LIMIT, "{}", text.len());
    assert!(text.ends_with("ab ab"), "cut between lines");
    let status = bare.screen().status;
    let copied = text.lines().count();
    let all = bare.screen().preview.ok_or("open")?.lines.len();
    assert!(
        status.contains(&format!("copied only the first {copied} of {all} lines")),
        "{status}"
    );
    // A small preview is copied whole.
    let mut m = monitor()?;
    m.take(batch(&[car()?], 0), 1);
    m.apply(Action::Open);
    m.apply(Action::Copy);
    let lines = m.screen().preview.ok_or("open")?.lines;
    assert_eq!(m.take_copy(), Some(lines.join("\n")));
    Ok(())
}

#[test]
fn a_message_that_falls_off_before_it_is_listed_is_counted_but_not_interpreted() -> TestResult {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let interpreter = Interpreter::builder()
        .convert_field(
            "Trade",
            "ts",
            converter(move |_| {
                counted.fetch_add(1, Ordering::Relaxed);
                None
            }),
        )
        .without_guessing()
        .build();
    let mut m = trade_monitor()?.with_interpreter(Arc::new(interpreter));
    m.take(batch(&vec![trade(); RING + 25], 0), 1);
    assert_eq!(calls.load(Ordering::Relaxed), RING);
    assert_eq!(
        type_row(&m, "Trade").map(|r| r[1].clone()),
        Some((RING + 25).to_string()),
        "all are still counted by type"
    );
    assert_eq!(m.messages().dropped, 25);
    Ok(())
}
