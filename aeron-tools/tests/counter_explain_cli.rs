//! `ergo-aeron-tools counters --explain`: the counters table or JSON, each counter
//! with what it counts, what its value means and what support should check,
//! resolved against the whole read even when a filter keeps few counters.
//! Without the flag no explain field is added; the resolved names stay.

#![cfg(feature = "cli")]

mod common;

use clap::Parser;
use common::{TestResult, healthy, position};
use ergo_aeron_tools::cli::{Args, run_with};
use ergo_aeron_tools::snapshot::CounterDetail;
use ergo_aeron_tools::{Counter, Snapshot};
use serde_json::Value;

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
/// heartbeats, on top of the system counters.
fn read() -> Snapshot {
    let mut s = healthy(10_000);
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

fn run(words: &[&str], s: Snapshot) -> Result<String, Box<dyn std::error::Error>> {
    let args =
        Args::try_parse_from(std::iter::once("ergo-aeron-tools").chain(words.iter().copied()))?;
    let command = args.command.as_ref().ok_or("no subcommand")?;
    let mut out = Vec::new();
    let mut reads = vec![s].into_iter();
    let status = run_with(&args, command, &mut out, false, || {
        reads.next().ok_or_else(|| {
            ergo_aeron_tools::Error::Aeron("the command read more than the test gave it".into())
        })
    })?;
    assert_eq!(status, 0, "{words:?}");
    Ok(String::from_utf8(out)?)
}

fn objects(text: &str) -> Result<Vec<Value>, serde_json::Error> {
    text.lines().map(serde_json::from_str).collect()
}

#[test]
fn f02_counter_explanation_bounds_sibling_output() -> TestResult {
    let mut s = healthy(10_000);
    s.counters.extend(
        (100..228).map(|id| position(id, 4, i64::from(id), (77, 1001), "aeron:ipc", 65_536)),
    );
    let out = run(
        &["--format", "table", "counters", "--explain", "--type", "4"],
        s,
    )?;
    assert!(
        out.len() < 512 * 1024,
        "explanation was {} bytes",
        out.len()
    );
    assert!(out.contains("links omitted"));
    Ok(())
}

#[test]
fn explain_adds_the_text_fields_and_the_links_to_each_json_counter() -> TestResult {
    let out = run(
        &["--format", "json", "counters", "--explain", "--type", "4"],
        read(),
    )?;
    let rows = objects(&out)?;
    assert_eq!(rows.len(), 2);
    let first = &rows[0];
    // The existing fields are all there, unchanged.
    assert_eq!(first["id"], 52);
    assert_eq!(first["type_id"], 4);
    assert_eq!(first["value"], 65_536);
    // The new ones.
    for field in ["description", "meaning", "normal", "worrying", "support"] {
        assert!(
            first[field].as_str().is_some_and(|t| t.len() > 10),
            "{field}: {first}"
        );
    }
    assert!(
        first["description"]
            .as_str()
            .is_some_and(|d| d.contains("Subscriber"))
    );
    // `--type 4` kept only the subscribers, yet the owner's heartbeat (type
    // 11) and the stream's other counters are resolved against the whole read.
    let related = first["related"].as_array().ok_or("no related")?;
    let label = |l: &str| related.iter().filter(|r| r["label"] == l).count();
    assert_eq!(label("owner"), 1, "{related:?}");
    assert!(label("sibling") >= 3);
    assert!(label("lag") >= 2);
    assert_eq!(first["ids"]["owner_id"], 4711);
    Ok(())
}

#[test]
fn explain_prints_the_table_then_one_block_per_counter() -> TestResult {
    let out = run(
        &["--format", "table", "counters", "--explain", "--type", "4"],
        read(),
    )?;
    let (table, blocks) = out
        .split_once("\n\n")
        .ok_or("no blank line after the table")?;
    assert!(table.starts_with("id"), "{table}");
    for want in [
        "counter 52",
        "counter 53",
        "sub-pos (documented)",
        "owner id (client)",
        "4711",
        "4712",
        "worrying",
        "support",
        "pub-pos - sub-pos",
    ] {
        assert!(blocks.contains(want), "{want:?} missing:\n{blocks}");
    }
    // The command line marks no jump key: it has no screen to jump on.
    assert!(!blocks.contains("[f:"), "{blocks}");
    Ok(())
}

#[test]
fn explain_says_an_unknown_counter_is_unknown() -> TestResult {
    let mut s = read();
    s.counters.push(Counter {
        id: 90,
        type_id: 9999,
        value: 1,
        label: "something newer".into(),
        stream: None,
    });
    let out = run(
        &[
            "--format",
            "json",
            "counters",
            "--explain",
            "--type",
            "9999",
        ],
        s,
    )?;
    let rows = objects(&out)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["class"], "Unknown");
    assert!(
        rows[0]["description"]
            .as_str()
            .is_some_and(|d| d.starts_with("not documented for this Aeron version: type id 9999")),
        "{}",
        rows[0]
    );
    Ok(())
}

#[test]
fn without_the_flag_the_output_is_what_it_was() -> TestResult {
    // What the read's ids and keys add to a plain `counters` is exactly the
    // resolved fields below (JSON) and their context before the label (table);
    // every other byte equals the same read with its ids and keys stripped.
    let with = read();
    let mut without = with.clone();
    without.details.clear();
    // (counter id, client id, context): the only counters the read resolves.
    let resolved: [(i64, i64, &str); 6] = [
        (50, 4711, "stream 1001/77 by 4711"),
        (51, 4711, "stream 1001/77 by 4711"),
        (52, 4711, "stream 1001/77 by 4711"),
        (53, 4712, "stream 1001/77 by 4712"),
        (60, 4711, "client 4711"),
        (61, 4712, "client 4712"),
    ];
    let json = |words: &[&str], s: &Snapshot| run(words, s.clone()).and_then(|t| Ok(objects(&t)?));
    for words in [
        vec!["--format", "json", "counters"],
        vec!["--format", "json", "counters", "--type", "4"],
    ] {
        let (added, plain) = (json(&words, &with)?, json(&words, &without)?);
        assert_eq!(added.len(), plain.len(), "{words:?}");
        assert!(!added.is_empty(), "{words:?}");
        for (mut row, old) in added.into_iter().zip(plain) {
            let id = row["id"].as_i64().ok_or("no id")?;
            for key in ["alias", "client_id", "client_name", "context"] {
                assert!(old[key].is_null(), "{words:?} unresolved {id} has {key}");
            }
            let want = resolved.iter().find(|r| r.0 == id);
            assert_eq!(row["client_id"], want.map_or(Value::Null, |r| r.1.into()));
            assert_eq!(row["context"], want.map_or(Value::Null, |r| r.2.into()));
            assert!(
                row["alias"].is_null() && row["client_name"].is_null(),
                "{row}"
            );
            for key in ["client_id", "context"] {
                row[key] = Value::Null;
            }
            assert_eq!(row, old, "{words:?}");
        }
    }
    let table = ["--format", "table", "counters"];
    let (added, plain) = (run(&table, with.clone())?, run(&table, without.clone())?);
    assert_eq!(added.lines().count(), plain.lines().count());
    let labels = json(&["--format", "json", "counters"], &with)?;
    for (new, old) in added.lines().zip(plain.lines()) {
        let id = old
            .split_whitespace()
            .next()
            .and_then(|n| n.parse::<i64>().ok());
        match resolved.iter().find(|r| Some(r.0) == id) {
            None => assert_eq!(new, old),
            Some(&(id, _, context)) => {
                let label = labels
                    .iter()
                    .find(|r| r["id"] == id)
                    .and_then(|r| r["label"].as_str())
                    .ok_or("no label")?;
                let head = old.strip_suffix(label).ok_or("label is not last")?;
                assert_eq!(new, format!("{head}{context} | {label}"));
            }
        }
    }
    let plain = run(&["--format", "json", "counters", "--type", "4"], read())?;
    assert!(!plain.contains("description"), "{plain}");
    assert!(!plain.contains("related"), "{plain}");
    Ok(())
}

/// The binary on a real driver: every system counter is explained (by its
/// id) and a client's publication counter links to the client's heartbeat.
#[test]
fn the_binary_explains_a_live_drivers_counters() -> TestResult {
    use common::driver::Fixture;
    use std::time::Duration;
    let fx = Fixture::start("explain-cli")?;
    let (_ctx, aeron) = fx.client()?;
    let _publication = aeron.add_publication(c"aeron:ipc", 1001, Duration::from_secs(3))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let out = common::ergo_aeron_tools()
        .args(["counters", "--explain", "--format", "json", "--aeron-dir"])
        .arg(&fx.dir)
        .output()?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows = objects(&String::from_utf8(out.stdout)?)?;
    assert!(rows.len() > 46);
    for r in rows.iter().filter(|r| r["type_id"] == 0) {
        assert_eq!(r["class"], "Documented", "{r}");
        assert!(r["support"].as_str().is_some_and(|t| t.len() > 20), "{r}");
    }
    let pub_pos = rows
        .iter()
        .find(|r| r["type_id"] == 12)
        .ok_or("no publisher position")?;
    let related = pub_pos["related"].as_array().ok_or("no related")?;
    assert!(related.iter().any(|l| l["label"] == "owner"), "{related:?}");
    assert!(
        related.iter().any(|l| l["label"] == "stream"),
        "{related:?}"
    );
    Ok(())
}

#[test]
fn explain_is_only_for_counters() {
    assert!(Args::try_parse_from(["ergo-aeron-tools", "streams", "--explain"]).is_err());
}

/// Row 9: `--explain` on a driver with very many counters is bounded in work
/// and output (each counter's links used to scan every counter, so the whole
/// was quadratic), and says that it cut.
#[test]
fn explaining_very_many_counters_is_bounded_and_says_so() {
    let mut s = healthy(10_000);
    let base = i32::try_from(s.counters.len()).unwrap_or(0);
    s.counters.extend((0..5_000).map(|n| Counter {
        id: base + n,
        type_id: 0,
        value: 0,
        label: format!("spare {n}"),
        stream: None,
    }));
    let began = std::time::Instant::now();
    let text = ergo_aeron_tools::explain::blocks(&s, &s);
    let blocks = text.matches("\ncounter ").count();
    assert!(blocks <= 1_000, "{blocks} blocks");
    assert!(text.contains("explained the first"), "no note");
    assert!(
        began.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
}
