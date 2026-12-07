//! Ids are shown with what they stand for: a client's name beside its id, a
//! channel's alias, and the context of counters, errors and loss.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy, position};
use ergo_aeron_tools::snapshot::{CounterDetail, ErrorEntry, LossEntry, StreamKey};
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{
    Action, Counter, Key, Monitor, Snapshot, Source, TABS, Tab, Table, json, table,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json as value};

const ORDERS: &str = "aeron:ipc?alias=orders";
const SESSION: i32 = -88;

fn owned(s: &mut Snapshot, id: i32, registration_id: i64, owner_id: i64) {
    s.details.insert(
        id,
        CounterDetail {
            key: Vec::new(),
            registration_id,
            owner_id,
        },
    );
}

fn plain(id: i32, type_id: i32, label: &str) -> Counter {
    Counter {
        id,
        type_id,
        value: 1,
        label: label.to_owned(),
        stream: None,
    }
}

fn heartbeat(s: &mut Snapshot, id: i32, client: i64, named: &str) {
    let label = format!("client-heartbeat: id={client}{named}");
    s.counters.push(plain(id, 11, &label));
    s.details.insert(
        id,
        CounterDetail {
            key: client.to_le_bytes().to_vec(),
            registration_id: client,
            owner_id: -1,
        },
    );
}

/// Stream 1002 on `orders`: client 7 (named `publisher`, when not empty)
/// publishes, client 9, which has no name, subscribes and is also the
/// archive's control session; one error and one loss name them.
fn driver(publisher: &str) -> Snapshot {
    let mut s = healthy(10_000);
    let id = (SESSION, 1002);
    s.counters.extend([
        position(100, 12, 14, id, ORDERS, 64),
        position(101, 1, 14, id, ORDERS, 65_536),
        position(102, 4, 5, id, ORDERS, 0),
    ]);
    for (counter, registration, client) in [(100, 14, 7), (101, 14, 7), (102, 5, 9)] {
        owned(&mut s, counter, registration, client);
    }
    let named = if publisher.is_empty() {
        String::new()
    } else {
        format!(" name={publisher} version=1.54.3")
    };
    heartbeat(&mut s, 200, 7, &named);
    heartbeat(&mut s, 201, 9, "");
    s.counters.push(plain(300, 113, "control-session"));
    let mut key = 3_i64.to_le_bytes().to_vec();
    key.extend(41_i64.to_le_bytes());
    s.details.insert(
        300,
        CounterDetail {
            key,
            registration_id: 0,
            owner_id: 9,
        },
    );
    s.errors.push(ErrorEntry {
        count: 1,
        first_ms: 9_000,
        last_ms: 9_000,
        message: format!("timeout clientId=7 channel={ORDERS}"),
    });
    s.losses.push(LossEntry {
        count: 1,
        bytes: 64,
        first_ms: 9_000,
        last_ms: 9_000,
        session_id: SESSION,
        stream_id: 1002,
        channel: ORDERS.into(),
        source: "aeron:ipc".into(),
    });
    s
}

const fn source(s: &Snapshot) -> Source<'_> {
    Source {
        now: s,
        previous: None,
        mark: None,
    }
}

/// The cell of `column` in the first row whose `key` column is `is`.
fn cell(t: &Table, key: &str, is: &str, column: &str) -> String {
    let at = |name: &str| t.columns.iter().position(|c| *c == name);
    let (Some(k), Some(c)) = (at(key), at(column)) else {
        return format!("no column {key} or {column} in {:?}", t.columns);
    };
    t.rows
        .iter()
        .find(|r| r[k] == is)
        .map_or_else(|| format!("no row {is}"), |r| r[c].clone())
}

fn row(rows: &[Value], id: i64) -> Value {
    rows.iter()
        .find(|r| r["id"] == value!(id))
        .cloned()
        .unwrap_or(Value::Null)
}

#[test]
fn a_counters_siblings_name_their_client_beside_its_id() {
    let s = driver("md-writer");
    let siblings: Vec<String> = ergo_aeron_tools::links::related(&s, 102)
        .into_iter()
        .filter(|l| l.label == "sibling")
        .map(|l| l.text)
        .collect();
    assert_eq!(siblings.len(), 2, "{siblings:?}");
    assert!(
        siblings
            .iter()
            .all(|t| t.ends_with(", client 7 (md-writer)")),
        "{siblings:?}"
    );
}

#[test]
fn counters_lead_with_what_their_ids_stand_for() {
    let s = driver("md-writer");
    let t = table(Tab::Counters, source(&s));
    for (id, context) in [
        ("100", "stream 1002/-88 (orders) by 7 md-writer | "),
        ("102", "stream 1002/-88 (orders) by 9 | "),
        ("200", "client 7 md-writer | client-heartbeat"),
        ("201", "client 9 | client-heartbeat"),
        ("300", "archive 3 control session 41 by 9 | control-session"),
    ] {
        let label = cell(&t, "id", id, "label");
        assert!(label.starts_with(context), "{id}: {label}");
    }
    // A system counter has no ids, so its label stays as it is.
    assert!(!cell(&t, "id", "0", "label").contains('|'));
    let rows = json(Tab::Counters, source(&s));
    let publisher = row(&rows, 100);
    assert_eq!(publisher["client_id"], value!(7), "{publisher}");
    assert_eq!(publisher["client_name"], value!("md-writer"));
    assert_eq!(publisher["alias"], value!("orders"));
    assert!(publisher["label"].is_string(), "the old fields stay");
    let unnamed = row(&rows, 102);
    assert_eq!(unnamed["client_id"], value!(9), "{unnamed}");
    assert_eq!(unnamed["client_name"], Value::Null);
}

#[test]
fn streams_show_the_alias_and_each_client_by_id_and_name() {
    for (name, publisher) in [("md-writer", "7 md-writer"), ("", "7")] {
        let s = driver(name);
        let mut m = Monitor::new(BUILT);
        m.update(driver(name));
        m.apply(Action::SelectTab(1));
        m.apply(Action::Open);
        let detail = m.screen().detail.unwrap_or_default();
        assert!(
            detail.contains(&("alias".to_owned(), "orders".to_owned())),
            "{detail:?}"
        );
        let t = table(Tab::Streams, source(&s));
        assert_eq!(cell(&t, "stream", "1002", "alias"), "orders");
        assert_eq!(cell(&t, "stream", "1002", "writer"), publisher);
        assert_eq!(cell(&t, "stream", "1002", "readers"), "9");
        let rows = json(Tab::Streams, source(&s));
        assert_eq!(rows[0]["alias"], value!("orders"), "{rows:?}");
        assert_eq!(rows[0]["publisher"]["client_id"], value!(7));
        assert_eq!(rows[0]["publisher"]["registration_id"], value!(14));
        let want = if name.is_empty() {
            Value::Null
        } else {
            value!(name)
        };
        assert_eq!(rows[0]["publisher"]["client_name"], want);
        assert_eq!(rows[0]["subscribers"][0]["client_id"], value!(9));
        assert_eq!(rows[0]["subscribers"][0]["client_name"], Value::Null);
    }
}

#[test]
fn errors_and_loss_say_who_and_which_channel() {
    let s = driver("md-writer");
    let errors = table(Tab::Errors, source(&s));
    let context = cell(&errors, "count", "1", "context");
    assert!(context.contains("(orders)"), "{context}");
    assert!(context.contains("client 7 md-writer"), "{context}");
    let loss = table(Tab::Loss, source(&s));
    assert_eq!(cell(&loss, "stream", "1002", "alias"), "orders");
    assert_eq!(
        cell(&loss, "stream", "1002", "clients"),
        "pub 7 md-writer | subs 9"
    );
    let rows = json(Tab::Loss, source(&s));
    assert_eq!(rows[0]["alias"], value!("orders"), "{rows:?}");
    assert_eq!(rows[0]["publisher_client"]["client_id"], value!(7));
    assert_eq!(rows[0]["subscriber_clients"][0]["client_id"], value!(9));
    let rows = json(Tab::Errors, source(&s));
    assert!(rows[0]["context"].is_string(), "{rows:?}");
}

/// One publication whose counter key and label are `key` and `label`.
fn publication(key: &str, label: String) -> Snapshot {
    let mut s = healthy(10_000);
    s.counters.push(Counter {
        id: 100,
        type_id: 12,
        value: 64,
        label,
        stream: Some(StreamKey {
            registration_id: 14,
            session_id: SESSION,
            stream_id: 1002,
            channel: key.to_owned(),
        }),
    });
    s
}

#[test]
fn a_cut_channel_is_completed_from_its_own_label_or_said_to_be_cut() {
    let full = format!(
        "aeron:udp?endpoint=localhost:40123|control=localhost:40124|term-length=65536|linger=0|session-id={SESSION}|alias=orders"
    );
    let cut = full.get(..92).unwrap_or(&full);
    assert!(!cut.contains("alias="), "{cut}");
    // The label holds more of the channel than the key does.
    let s = publication(cut, format!("pub-pos: 14 -88 1002 {full}"));
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "alias"), "orders");
    // Every counter cut: say so.
    let mut label = format!("pub-pos: 14 -88 1002 {cut}{}", "x".repeat(400));
    label.truncate(379);
    let s = publication(cut, label);
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "alias"), "(channel cut short)");
}

/// The channel `alias=orders` past the 92 bytes a key keeps.
fn long_orders() -> (String, String) {
    let full = "aeron:udp?endpoint=localhost:40123|control=localhost:40124|term-length=65536|linger=0|mtu=1408|alias=orders".to_owned();
    assert!((93..108).contains(&full.len()), "{}", full.len());
    let cut = full.get(..92).unwrap_or(&full).to_owned();
    (full, cut)
}

#[test]
fn a_cut_channel_is_completed_from_a_second_counter_of_its_registration() {
    let (full, cut) = long_orders();
    // The position counter's key is cut, and its label has no channel.
    let mut s = publication(&cut, "pub-pos: 14 -88 1002".to_owned());
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "alias"), "(channel cut short)");
    // The same publication's limit counter has the whole channel in its label.
    s.counters.push(Counter {
        id: 101,
        type_id: 1,
        value: 4096,
        label: format!("pub-lmt: 14 -88 1002 {full}"),
        stream: Some(StreamKey {
            registration_id: 14,
            session_id: SESSION,
            stream_id: 1002,
            channel: cut,
        }),
    });
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "alias"), "orders");
}

/// A send channel status counter whose key holds `channel`, and the local
/// socket address that names it.
fn status_and_socket(channel: &str) -> Snapshot {
    let mut s = healthy(10_000);
    // The send channel status counter's key holds the channel.
    let mut key = i32::try_from(channel.len())
        .unwrap_or(0)
        .to_le_bytes()
        .to_vec();
    key.extend(channel.bytes());
    s.counters.push(plain(110, 6, "snd-channel: ACTIVE"));
    s.details.insert(
        110,
        CounterDetail {
            key,
            registration_id: 14,
            owner_id: -1,
        },
    );
    // Its local socket address's key names the status counter by id.
    let address = "127.0.0.1:40123";
    let mut key = 110_i32.to_le_bytes().to_vec();
    key.extend(i32::try_from(address.len()).unwrap_or(0).to_le_bytes());
    key.extend(address.bytes());
    s.counters
        .push(plain(111, 14, "snd-local-sockaddr: 127.0.0.1:40123"));
    s.details.insert(
        111,
        CounterDetail {
            key,
            registration_id: 0,
            owner_id: -1,
        },
    );
    s
}

#[test]
fn a_local_socket_address_is_given_the_alias_of_its_channel_status() {
    let (full, _) = long_orders();
    let s = status_and_socket(&full);
    let t = table(Tab::Counters, source(&s));
    assert_eq!(
        cell(&t, "id", "111", "label"),
        "(orders) | snd-local-sockaddr: 127.0.0.1:40123"
    );
}

#[test]
fn a_channel_that_fills_a_status_key_is_said_to_be_cut() {
    // 108 bytes is all a channel status key holds, so the alias may be gone.
    let channel = format!("aeron:udp?endpoint=localhost:40123|{}", "x".repeat(108));
    let s = status_and_socket(channel.get(..108).unwrap_or(&channel));
    let t = table(Tab::Counters, source(&s));
    assert_eq!(
        cell(&t, "id", "111", "label"),
        "(channel cut short) | snd-local-sockaddr: 127.0.0.1:40123"
    );
}

#[test]
fn a_writer_is_named_from_the_limit_counter_when_the_position_has_no_owner() {
    let mut s = driver("md-writer");
    s.details.remove(&100);
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "writer"), "7 md-writer");
}

#[test]
fn a_received_image_keeps_the_alias_its_label_holds_beyond_the_key() {
    let (full, cut) = long_orders();
    let mut s = healthy(10_000);
    // A network image: a receiver position counter and nothing of a publisher.
    s.counters.push(Counter {
        id: 100,
        type_id: 5,
        value: 64,
        label: format!("rcv-pos: 14 -88 1002 {full}"),
        stream: Some(StreamKey {
            registration_id: 14,
            session_id: SESSION,
            stream_id: 1002,
            channel: cut,
        }),
    });
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "alias"), "orders");
    let out = json(Tab::Streams, source(&s));
    let one = &out[0];
    assert_eq!(one["alias"], "orders", "{one}");
    assert!(
        one["channel"]
            .as_str()
            .is_some_and(|c| c.contains("alias=orders")),
        "{one}"
    );
}

#[test]
fn two_images_sharing_ids_on_different_endpoints_keep_their_own_alias_and_channel() {
    let mut s = healthy(10_000);
    for (id, reg, port, alias) in [(100, 14, 40123, "orders"), (101, 15, 40125, "quotes")] {
        let channel = format!("aeron:udp?endpoint=localhost:{port}|alias={alias}");
        s.counters.push(Counter {
            id,
            type_id: 5,
            value: 64,
            label: format!("rcv-pos: {reg} -88 1002 {channel}"),
            stream: Some(StreamKey {
                registration_id: reg,
                session_id: SESSION,
                stream_id: 1002,
                channel,
            }),
        });
    }
    let t = table(Tab::Streams, source(&s));
    let at = |name: &str| {
        t.columns
            .iter()
            .position(|c| *c == name)
            .unwrap_or(usize::MAX)
    };
    let (alias, channel) = (at("alias"), at("channel"));
    let mut pairs: Vec<(String, String)> = t
        .rows
        .iter()
        .map(|r| (r[channel].clone(), r[alias].clone()))
        .collect();
    pairs.sort();
    assert_eq!(
        pairs,
        [
            (
                "aeron:udp?endpoint=localhost:40123|alias=orders".to_owned(),
                "orders".to_owned()
            ),
            (
                "aeron:udp?endpoint=localhost:40125|alias=quotes".to_owned(),
                "quotes".to_owned()
            ),
        ]
    );
    let out = json(Tab::Streams, source(&s));
    for one in &out {
        let channel = one["channel"].as_str().unwrap_or_default();
        assert!(
            channel.ends_with(&format!("alias={}", one["alias"].as_str().unwrap_or("?"))),
            "{one}"
        );
    }
}

#[test]
fn an_empty_alias_before_other_parameters_in_a_cut_channel_is_none() {
    let full = "aeron:udp?endpoint=localhost:40123|alias=|control=localhost:40124|term-length=65536|linger=0|mtu=1408";
    let cut = full.get(..92).unwrap_or(full);
    assert!(cut.contains("alias=|control"), "{cut}");
    let s = publication(cut, "pub-pos: 14 -88 1002".to_owned());
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "alias"), "-");
    let out = json(Tab::Streams, source(&s));
    assert!(out[0]["alias"].is_null(), "{}", out[0]);
}

#[test]
fn an_uncut_recording_channel_over_92_bytes_with_a_spaced_alias_is_whole() {
    let mut s = healthy(10_000);
    s.counters.push(plain(
        400,
        100,
        "rec-pos: 7 5 1002 aeron:udp?endpoint=localhost:40123|control=localhost:40124|term-length=65536|alias=order book - archiveId=3",
    ));
    owned(&mut s, 400, 7, -1);
    let rows = json(Tab::Counters, source(&s));
    assert_eq!(row(&rows, 400)["alias"], value!("order book"));
}

#[test]
fn an_alias_with_a_space_in_a_stream_key_is_whole_and_an_empty_alias_is_none() {
    let mut s = healthy(10_000);
    s.counters.push(position(
        100,
        12,
        14,
        (SESSION, 1002),
        "aeron:ipc?alias=order book",
        64,
    ));
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "alias"), "order book");
    let mut s = healthy(10_000);
    s.counters.push(position(
        100,
        12,
        14,
        (SESSION, 1002),
        "aeron:ipc?alias=",
        64,
    ));
    let t = table(Tab::Streams, source(&s));
    assert_eq!(cell(&t, "stream", "1002", "alias"), "-");
}

#[test]
fn an_error_naming_a_channel_in_brackets_or_quotes_gets_the_bare_alias() {
    for text in [
        "failed [aeron:ipc?alias=orders]",
        "failed \"aeron:ipc?alias=orders\"",
    ] {
        let mut s = driver("md-writer");
        s.errors[0].message = text.to_owned();
        let t = table(Tab::Errors, source(&s));
        assert_eq!(cell(&t, "count", "1", "context"), "(orders)", "{text}");
    }
}

#[test]
fn an_error_names_the_alias_of_a_registration_nobody_owns() {
    let mut s = driver("md-writer");
    s.details.clear();
    s.errors[0].message = "failed registrationId=14".to_owned();
    let t = table(Tab::Errors, source(&s));
    assert_eq!(cell(&t, "count", "1", "context"), "(orders)");
}

#[test]
fn a_loss_row_takes_the_alias_of_its_stream_when_its_own_channel_has_none() {
    let mut s = driver("md-writer");
    s.losses[0].channel = "aeron:ipc".into();
    let t = table(Tab::Loss, source(&s));
    assert!(
        t.rows.iter().flatten().any(|c| c.contains("orders")),
        "{:?}",
        t.rows
    );
}

#[test]
fn the_filter_matches_the_alias_the_client_id_and_the_name() {
    for tab in [Tab::Streams, Tab::Counters] {
        for wanted in ["orders", "md-writer", "7 md"] {
            let mut m = Monitor::new(BUILT);
            m.update(driver("md-writer"));
            let at = TABS.iter().position(|t| t.tab == tab);
            m.apply(Action::SelectTab(at.unwrap_or(0)));
            m.key(Key::Char('/'));
            for c in wanted.chars() {
                m.key(Key::Char(c));
            }
            let rows = m.screen().table.rows;
            assert!(!rows.is_empty(), "{tab:?} {wanted}");
            assert!(
                rows.iter().all(|r| r.join(" ").contains(wanted)),
                "{tab:?} {wanted}: {rows:?}"
            );
        }
    }
}

/// A position cut short reads as a smaller number: headers are cut first.
#[test]
fn headers_are_cut_before_the_numbers_under_them() -> TestResult {
    let mut s = driver("md-writer");
    s.counters
        .push(position(103, 4, 6, (SESSION, 1002), ORDERS, 97_920));
    let mut m = Monitor::new(BUILT);
    m.update(s);
    m.apply(Action::SelectTab(1));
    let mut terminal = Terminal::new(TestBackend::new(150, 12))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    let screen: String = (0..12)
        .map(|y| {
            (0..150)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                + "\n"
        })
        .collect();
    assert!(screen.contains("5@0 6@97920"), "{screen}");
    Ok(())
}

#[test]
fn a_narrow_screen_shortens_the_name_not_the_id() -> TestResult {
    let mut s = driver("a-very-long-client-name-indeed");
    for id in [100, 101] {
        owned(&mut s, id, 14, 1_234_567);
    }
    heartbeat(&mut s, 202, 1_234_567, " name=a-very-long-client-name");
    let mut m = Monitor::new(BUILT);
    m.update(s);
    m.apply(Action::SelectTab(1));
    let mut terminal = Terminal::new(TestBackend::new(80, 10))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    let screen: String = (0..10)
        .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n")
        .collect();
    assert!(screen.contains("1234567"), "{screen}");
    // The stream and its alias stay whole too: they say which row is which.
    assert!(screen.contains("1002 "), "{screen}");
    assert!(screen.contains("orders "), "{screen}");
    Ok(())
}
