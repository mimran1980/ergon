//! What the tool holds for messages stays inside one budget, whatever the
//! stream carries and however the screen is used: the lists on both tabs,
//! live and paused, and a message's preview. (The fragments and the queue
//! are bounded in `tap.rs`'s own tests; `budget.rs` adds them all up.)

mod common;

use std::sync::Arc;

use common::{BUILT, TestResult};
use ergo_aeron_tools::messages::Schemas;
use ergo_aeron_tools::tap::{Batch, Captured};
use ergo_aeron_tools::{Action, Monitor, TABS, Tab, budget};
use ergo_sbe_inspect::Catalogue;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// `n` messages of `size` bytes whose positions start at `first`.
fn batch(n: usize, size: usize, first: i64) -> Batch {
    Batch {
        messages: (0..n)
            .map(|i| Captured {
                position: first + i64::try_from(i * size).unwrap_or(0),
                session_id: 7,
                stream_id: 1001,
                bytes: vec![0xAB; size],
            })
            .collect(),
        ..Batch::default()
    }
}

fn on(m: &mut Monitor, tab: Tab) {
    let at = TABS.iter().position(|t| t.tab == tab).unwrap_or(0);
    m.apply(Action::SelectTab(at));
}

/// Both lists full of the largest message, paused, and read on: the live
/// lists and the copies the pause holds together stay inside their share.
#[test]
fn both_lists_live_and_paused_hold_no_more_than_their_share() {
    let big = budget::MESSAGE;
    let mut m = Monitor::new(BUILT);
    m.tapped("stream 1001".into());
    let mut first = 0;
    let mut read = |m: &mut Monitor, rounds: usize| {
        for _ in 0..rounds {
            m.take(batch(1, big, first), 1);
            m.take_replay(batch(1, big, first), 1);
            first += i64::try_from(big).unwrap_or(0);
        }
    };
    read(&mut m, 40);
    let live = m.held_bytes();
    assert!(
        live <= 2 * (budget::LIST + big),
        "{live} bytes held by two live lists"
    );
    m.apply(Action::Pause);
    read(&mut m, 40);
    let both = m.held_bytes();
    assert!(
        both <= budget::LISTS_WORST,
        "{both} bytes held by two lists, live and paused, over {}",
        budget::LISTS_WORST
    );
    // The paused copy is the old list, so it costs about a list more, not 40.
    assert!(both > live, "the pause kept nothing: {both} <= {live}");
    // Every part of the budget, added up, is under the total (also asserted
    // when `budget.rs` is compiled).
    const { assert!(budget::WORST <= budget::TOTAL) };
}

/// Reading a message for its row costs what its start costs: the text and
/// the meanings made while it is decoded do not grow with a 2 MiB message.
#[test]
fn decoding_a_large_message_reads_its_start_only() -> TestResult {
    let schemas = Arc::new(
        Catalogue::builder()
            .path(format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml"))?
            .build()?,
    );
    let car = std::fs::read(format!("{ROOT}/../sbe/inspect/tests/book/car.bin"))?;
    // A message of car after car, as the reader of one payload goes on past
    // the first (so a large message has a great deal to say).
    let many: Vec<u8> = car.iter().copied().cycle().take(budget::MESSAGE).collect();
    let captured = || Captured {
        position: 0,
        session_id: 7,
        stream_id: 1001,
        bytes: many.clone(),
    };
    for catalogue in [None, Some(schemas.as_ref())] {
        let d = ergo_aeron_tools::messages::decode(catalogue, captured(), 1);
        assert_eq!(
            d.bytes.len(),
            budget::MESSAGE,
            "the message itself is whole"
        );
        assert!(
            d.line.len() <= 8 * budget::DECODE_INPUT,
            "{} bytes of text for {} of input (schema: {})",
            d.line.len(),
            budget::DECODE_INPUT,
            catalogue.is_some()
        );
    }
    Ok(())
}

/// A valid message longer than the start a row is read from keeps its class
/// and name (the per-type counts depend on them), and its row says that it
/// was read from the start only, wherever the row is printed.
#[test]
fn a_valid_message_over_the_row_window_keeps_its_class_and_says_it_was_cut() -> TestResult {
    let schemas = Catalogue::builder()
        .path(format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml"))?
        .build()?;
    let car = std::fs::read(format!("{ROOT}/../sbe/inspect/tests/book/car.bin"))?;
    // The car with a `model` of `n` bytes: its length prefix starts at 95.
    let with_model = |n: usize| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut bytes = car[..95].to_vec();
        bytes.extend(u32::try_from(n)?.to_le_bytes());
        bytes.extend(vec![b'x'; n]);
        Ok(bytes)
    };
    let decode = |bytes: Vec<u8>| {
        ergo_aeron_tools::messages::decode(
            Some(&schemas),
            Captured {
                position: 0,
                session_id: 7,
                stream_id: 1001,
                bytes,
            },
            1,
        )
    };
    let small = decode(with_model(10)?);
    let large = decode(with_model(10 * budget::DECODE_INPUT)?);
    assert_eq!((large.class, &large.name), (small.class, &small.name));
    // The JSON of a row (what `--format json` prints) reads the same start,
    // is bounded by it, and says how much it read.
    let json = ergo_aeron_tools::messages::json(Some(&schemas), &large);
    assert_eq!(
        json["read_bytes"],
        budget::DECODE_INPUT,
        "{}",
        json["length"]
    );
    assert_eq!(json["length"], 10 * budget::DECODE_INPUT + 99);
    assert!(
        json.to_string().len() <= 64 * budget::DECODE_INPUT,
        "{} bytes of JSON",
        json.to_string().len()
    );
    assert!(
        ergo_aeron_tools::messages::json(Some(&schemas), &small)
            .get("read_bytes")
            .is_none()
    );
    assert!(!small.line.contains("first"), "{}", small.line);
    assert!(
        large
            .line
            .contains(&format!("first {} bytes", budget::DECODE_INPUT)),
        "a row read from a start says so: {}",
        large.line
    );
    Ok(())
}

/// A message counted but not listed (`--counts`, or one the list has no room
/// for) is read for its name from the same start as a row, not whole: the
/// inspector's memory grows with what it is given.
#[test]
fn counting_a_large_message_reads_its_start_only() -> TestResult {
    let schemas = Arc::new(
        Catalogue::builder()
            .path(format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml"))?
            .build()?,
    );
    let car = std::fs::read(format!("{ROOT}/../sbe/inspect/tests/book/car.bin"))?;
    let many: Vec<u8> = car.iter().copied().cycle().take(budget::MESSAGE).collect();
    let big = |position| Captured {
        position,
        session_id: 7,
        stream_id: 1001,
        bytes: many.clone(),
    };
    let named = |m: &ergo_aeron_tools::messages::Messages| {
        m.types()
            .rows
            .iter()
            .map(|r| r[0].clone())
            .collect::<Vec<_>>()
    };
    // The overflow path of `take`: the batch is longer than the list.
    let mut messages = vec![big(0)];
    messages.extend(batch(ergo_aeron_tools::messages::RING, 8, 1).messages);
    let overflow = Batch {
        messages,
        ..Batch::default()
    };
    let mut listed = ergo_aeron_tools::messages::Messages::new(Some(schemas.clone()));
    let _ = ergo_aeron_tools::messages::take_largest_read();
    listed.take(overflow, 1);
    let largest = ergo_aeron_tools::messages::take_largest_read();
    assert!(
        largest <= budget::DECODE_INPUT,
        "the overflow path read {largest} bytes at once"
    );
    // The `--counts` path.
    let mut counted = ergo_aeron_tools::messages::Messages::new(Some(schemas));
    counted.tally(Batch {
        messages: vec![big(0)],
        ..Batch::default()
    });
    let largest = ergo_aeron_tools::messages::take_largest_read();
    assert!(
        largest <= budget::DECODE_INPUT,
        "the counts path read {largest} bytes at once"
    );
    // The name still comes out of the header.
    assert_eq!(named(&counted), ["Car"], "a counted message keeps its name");
    assert!(named(&listed).iter().any(|n| n == "Car"));
    Ok(())
}

/// What a command prints from a batch is decoded a few messages at a time,
/// every message once and in order: a batch of small messages (the worst
/// case, since each decodes to far more than it weighs) is never all alive.
#[test]
fn a_batch_to_print_is_decoded_a_few_messages_at_a_time() {
    let n = 10_000;
    let messages = batch(n, 8, 0).messages;
    let chunks: Vec<Vec<ergo_aeron_tools::messages::Decoded>> =
        ergo_aeron_tools::messages::decode_chunks(Schemas::default(), None, messages, 1).collect();
    let most = chunks.iter().map(Vec::len).max().unwrap_or(0);
    assert!(
        most <= budget::CHUNK_MESSAGES,
        "{most} messages decoded at once"
    );
    let positions: Vec<i64> = chunks.iter().flatten().map(|d| d.position).collect();
    assert_eq!(positions.len(), n, "every message, once");
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "in order");
    // By input too: 4 KiB messages fill a chunk long before 256 of them.
    let big = batch(100, 4096, 0).messages;
    let bytes = |c: &Vec<ergo_aeron_tools::messages::Decoded>| -> usize {
        c.iter().map(|d| d.bytes.len()).sum()
    };
    let largest = ergo_aeron_tools::messages::decode_chunks(Schemas::default(), None, big, 1)
        .map(|c| bytes(&c))
        .max()
        .unwrap_or(0);
    assert!(
        largest <= budget::CHUNK_INPUT + 4096,
        "{largest} bytes decoded at once"
    );
    // A message longer than a chunk is a chunk of its own.
    let one = batch(3, budget::MESSAGE, 0).messages;
    let lens: Vec<usize> =
        ergo_aeron_tools::messages::decode_chunks(Schemas::default(), None, one, 1)
            .map(|c| c.len())
            .collect();
    assert_eq!(lens, [1, 1, 1]);
}

/// A preview's text is cut to its budget, on a line boundary, with a note.
#[test]
fn preview_text_over_its_budget_is_cut_with_a_note() {
    let mut lines: Vec<String> = (0..10).map(|_| "x".repeat(400)).collect();
    ergo_aeron_tools::messages::cap_text(&mut lines, 1_000);
    assert_eq!(lines.len(), 3, "two whole lines and the note");
    assert!(lines[2].contains("1000"), "{}", lines[2]);
    let mut small = vec!["a".to_owned(); 3];
    ergo_aeron_tools::messages::cap_text(&mut small, 1_000);
    assert_eq!(small.len(), 3, "text within its budget is untouched");
}

/// A preview of the largest message reads its start only, and says so.
#[test]
fn a_preview_of_a_large_message_reads_its_start_only() -> TestResult {
    let schemas = Arc::new(
        Catalogue::builder()
            .path(format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml"))?
            .build()?,
    );
    for with in [None, Some(schemas)] {
        let mut m = Monitor::new(BUILT);
        if let Some(c) = with.clone() {
            m = m.with_schemas(c);
        }
        m.set_page(10);
        m.tapped("stream 1001".into());
        on(&mut m, Tab::Messages);
        m.take(batch(1, budget::MESSAGE, 0), 1);
        m.apply(Action::Open);
        let p = m.screen().preview.ok_or("the preview is open")?;
        let text: usize = p.lines.iter().map(String::len).sum();
        assert!(
            text <= 8 * budget::PREVIEW_INPUT,
            "{text} bytes of preview (schema: {})",
            with.is_some()
        );
        assert!(
            p.lines
                .iter()
                .any(|l| l.contains(&budget::PREVIEW_INPUT.to_string()) && l.contains("shown")),
            "the preview does not say it is cut: {:?}",
            p.lines.iter().take(3).collect::<Vec<_>>()
        );
        // The first line still names the whole message.
        assert!(
            p.lines[0].contains(&format!("{} bytes", budget::MESSAGE)),
            "{}",
            p.lines[0]
        );
    }
    Ok(())
}
