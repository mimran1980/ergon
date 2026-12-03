//! `ergo-aeron counters --explain`: the counters table or JSON, each counter
//! with what it counts, what its value means and what support should check,
//! resolved against the whole read even when a filter keeps few counters.
//! Without the flag nothing changes.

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
    let args = Args::try_parse_from(std::iter::once("ergo-aeron").chain(words.iter().copied()))?;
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
    // The extra read data changes nothing a plain `counters` prints: the
    // same read with its ids and keys stripped gives the same bytes.
    let with = read();
    let mut without = with.clone();
    without.details.clear();
    for words in [
        vec!["--format", "json", "counters"],
        vec!["--format", "table", "counters"],
        vec!["--format", "json", "counters", "--type", "4"],
    ] {
        assert_eq!(
            run(&words, with.clone())?,
            run(&words, without.clone())?,
            "{words:?}"
        );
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
    let out = common::ergo_aeron()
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
    assert!(Args::try_parse_from(["ergo-aeron", "streams", "--explain"]).is_err());
}
