//! The Aeron Archive and Cluster schemas the tool carries: what they name,
//! when the user's schema wins, and a cluster session header's payload read
//! with the user's schema.

#![cfg(feature = "cli")]

mod common;

use std::time::Duration;

use clap::Parser as _;
use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::builtin;
use ergo_aeron_tools::cli::Args;
use ergo_aeron_tools::messages::{Decoded, Schemas, decode, json, preview};
use ergo_aeron_tools::tap::Captured;
use ergo_sbe_inspect::Catalogue;

const CAR_SCHEMA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../sbe/tests/fixtures/schemas/car.xml"
);
const CAR: &[u8] = include_bytes!("../../sbe/inspect/tests/book/car.bin");
const ARCHIVE: u16 = 101;
const CLUSTER: u16 = 111;

/// An SBE message: the 8-byte header, then `block`.
fn message(schema: u16, template: u16, version: u16, block: &[u8]) -> Vec<u8> {
    let length = u16::try_from(block.len()).unwrap_or(0);
    let mut out: Vec<u8> = [length, template, schema, version]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    out.extend_from_slice(block);
    out
}

fn longs(values: &[i64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn read(schemas: Schemas<'_>, bytes: Vec<u8>) -> Decoded {
    let captured = Captured {
        position: 0,
        session_id: 1,
        stream_id: 10,
        bytes,
    };
    decode(schemas, captured, 0)
}

const fn only(builtin: &Catalogue) -> Schemas<'_> {
    Schemas {
        user: None,
        builtin: Some(builtin),
    }
}

/// An archive `KeepAliveRequest`, `RecordingProgress` and so on, with each
/// `var` field after the block.
fn archive(template: u16, block: &[u8], var: &[&str]) -> Vec<u8> {
    let mut out = message(ARCHIVE, template, 14, block);
    for text in var {
        out.extend(u32::try_from(text.len()).unwrap_or(0).to_le_bytes());
        out.extend(text.as_bytes());
    }
    out
}

#[test]
fn archive_and_cluster_messages_are_named_with_no_schema_given() -> TestResult {
    let builtin = builtin::catalogue()?;
    let mut started = longs(&[7, 0]);
    started.extend(5_i32.to_le_bytes());
    started.extend(1002_i32.to_le_bytes());
    let mut response = longs(&[1, 2, 0]);
    response.extend(0_i32.to_le_bytes()); // code OK
    response.extend(0_i32.to_le_bytes()); // version
    for (bytes, name, package) in [
        (
            archive(61, &longs(&[41, 42]), &[]),
            "KeepAliveRequest",
            "io.aeron.archive.codecs",
        ),
        (
            archive(1, &response, &[""]),
            "ControlResponse",
            "io.aeron.archive.codecs",
        ),
        (
            archive(101, &started, &["aeron:ipc", "source"]),
            "RecordingStarted",
            "io.aeron.archive.codecs",
        ),
        (
            archive(102, &longs(&[7, 0, 4096]), &[]),
            "RecordingProgress",
            "io.aeron.archive.codecs",
        ),
        (
            message(CLUSTER, 5, 18, &longs(&[3, 99])),
            "SessionKeepAlive",
            "io.aeron.cluster.codecs",
        ),
    ] {
        let d = read(only(&builtin), bytes);
        assert_eq!(
            (d.class.as_str(), d.name.as_str()),
            ("Exact", name),
            "{}",
            d.line
        );
        // The reading says which schema named it.
        assert!(
            d.line.starts_with(&format!("[built-in {package}] ")),
            "{}",
            d.line
        );
        let shown = preview(only(&builtin), &d).join("\n");
        assert!(shown.contains(package), "{shown}");
        assert!(shown.contains("built-in"), "{shown}");
        let out = json(only(&builtin), &d);
        assert_eq!(out["schema"]["package"], package, "{out}");
        assert_eq!(out["schema"]["builtin"], true, "{out}");
        assert_eq!(out["message"], name, "{out}");
    }
    Ok(())
}

#[test]
fn a_users_own_bytes_are_never_given_an_aeron_name() -> TestResult {
    let builtin = builtin::catalogue()?;
    // Schema 1, template 1: a template the cluster schema also has.
    let d = read(only(&builtin), message(1, 1, 0, &longs(&[3, 99, 7])));
    assert_eq!(d.name, "?", "{}", d.line);
    // A built-in schema id with a template it does not have.
    let d = read(only(&builtin), message(ARCHIVE, 60_000, 14, &longs(&[1])));
    assert_eq!(d.name, "?", "{}", d.line);
    Ok(())
}

#[test]
fn a_cut_off_message_with_an_aeron_header_is_not_named_by_the_built_in_schema() -> TestResult {
    let builtin = builtin::catalogue()?;
    // The header of a ControlResponse (block length 40, template 1), then
    // nothing, and then 8 of its 40 block bytes.
    let header: Vec<u8> = [40_u16, 1, ARCHIVE, 14]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let mut short = header.clone();
    short.extend(longs(&[1]));
    for bytes in [header, short] {
        let d = read(only(&builtin), bytes);
        assert_eq!(
            (d.class.as_str(), d.name.as_str()),
            ("Unknown", "?"),
            "{}",
            d.line
        );
        assert!(!d.line.contains("built-in"), "{}", d.line);
    }
    Ok(())
}

#[test]
fn the_preview_of_a_message_behind_a_session_header_says_the_header_was_named() -> TestResult {
    let builtin = builtin::catalogue()?;
    let user = Catalogue::builder().path(CAR_SCHEMA)?.build()?;
    let mut bytes = message(CLUSTER, 1, 18, &longs(&[3, 99, 1_000]));
    bytes.extend_from_slice(CAR);
    let schemas = Schemas {
        user: Some(&user),
        builtin: Some(&builtin),
    };
    let d = read(schemas, bytes);
    let shown = preview(schemas, &d).join("\n");
    assert!(
        shown.contains("session header named by the built-in schema io.aeron.cluster.codecs"),
        "{shown}"
    );
    Ok(())
}

#[test]
fn the_users_schema_wins_when_its_id_clashes() -> TestResult {
    let builtin = builtin::catalogue()?;
    let xml = r#"<messageSchema package="mine" id="101" version="1">
  <types><composite name="messageHeader">
    <type name="blockLength" primitiveType="uint16"/>
    <type name="templateId" primitiveType="uint16"/>
    <type name="schemaId" primitiveType="uint16"/>
    <type name="version" primitiveType="uint16"/>
  </composite></types>
  <message name="Mine" id="61"><field name="a" id="1" type="int64"/><field name="b" id="2" type="int64"/></message>
</messageSchema>"#;
    let user = Catalogue::builder().xml("mine", xml)?.build()?;
    let schemas = Schemas {
        user: Some(&user),
        builtin: Some(&builtin),
    };
    let d = read(schemas, message(ARCHIVE, 61, 1, &longs(&[41, 42])));
    assert_eq!(d.name, "Mine", "{}", d.line);
    assert!(!d.line.contains("built-in"), "{}", d.line);
    let out = json(schemas, &d);
    assert_eq!(out["schema"]["package"], "mine", "{out}");
    assert_eq!(out["schema"]["builtin"], false, "{out}");
    // Not even a template the user's schema lacks falls through to the archive's.
    let d = read(schemas, archive(102, &longs(&[7, 0, 4096]), &[]));
    assert_ne!(d.name, "RecordingProgress", "{}", d.line);
    Ok(())
}

#[test]
fn a_cluster_session_headers_payload_is_read_with_the_users_schema() -> TestResult {
    let builtin = builtin::catalogue()?;
    let user = Catalogue::builder().path(CAR_SCHEMA)?.build()?;
    // SessionMessageHeader: leadership term, cluster session, timestamp.
    let mut bytes = message(CLUSTER, 1, 18, &longs(&[3, 99, 1_000]));
    bytes.extend_from_slice(CAR);
    let schemas = Schemas {
        user: Some(&user),
        builtin: Some(&builtin),
    };
    let d = read(schemas, bytes.clone());
    assert_eq!(
        (d.class.as_str(), d.name.as_str()),
        ("Exact", "Car"),
        "{}",
        d.line
    );
    for want in [
        "SessionMessageHeader",
        "clusterSessionId: 99",
        "Car {",
        "serialNumber",
    ] {
        assert!(d.line.contains(want), "{want}: {}", d.line);
    }
    let shown = preview(schemas, &d).join("\n");
    assert!(shown.contains("SessionMessageHeader"), "{shown}");
    assert!(shown.contains("serialNumber"), "{shown}");
    // Without the user's schema the header is named and the rest stays bytes.
    let d = read(only(&builtin), bytes);
    assert_eq!(d.name, "SessionMessageHeader", "{}", d.line);
    assert!(d.line.contains("clusterSessionId: 99"), "{}", d.line);
    assert!(
        d.line.contains(&format!("{} bytes", CAR.len())),
        "{}",
        d.line
    );
    Ok(())
}

#[test]
fn the_flag_turns_the_built_in_schemas_off() -> TestResult {
    let args = Args::try_parse_from(["ergo-aeron-tools", "streams"])?;
    assert!(ergo_aeron_tools::cli::builtin(&args)?.is_some());
    let args = Args::try_parse_from(["ergo-aeron-tools", "--no-builtin-schemas", "streams"])?;
    assert!(ergo_aeron_tools::cli::builtin(&args)?.is_none());
    Ok(())
}

/// The binary on a real driver: a message on the archive's control stream is
/// named with no `--schema`.
#[test]
fn the_binary_names_an_archive_message_unless_told_not_to() -> TestResult {
    let fx = Fixture::start("builtin-schemas")?;
    let (_ctx, aeron) = fx.client()?;
    let publication = aeron.add_publication(c"aeron:ipc", 10, Duration::from_secs(3))?;
    let _sub = aeron.add_subscription(c"aeron:ipc", 10, Duration::from_secs(3))?;
    let bytes = archive(61, &longs(&[41, 42]), &[]);
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while publication.offer(&bytes).is_err() && std::time::Instant::now() < until {}
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value > 0))?;
    let run = |more: &[&str]| -> Result<String, Box<dyn std::error::Error>> {
        let out = common::ergo_aeron_tools()
            .args([
                "messages",
                "--stream",
                "10",
                "--format",
                "compact",
                "--no-history",
            ])
            .args(more)
            .arg("--aeron-dir")
            .arg(&fx.dir)
            .output()?;
        assert_eq!(
            out.status.code(),
            Some(0),
            "{more:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?)
    };
    let text = run(&[])?;
    assert!(text.contains("KeepAliveRequest"), "{text}");
    assert!(text.contains("io.aeron.archive.codecs"), "{text}");
    // Off, the same message is still read, as its bytes.
    let text = run(&["--no-builtin-schemas"])?;
    assert!(!text.contains("KeepAliveRequest"), "{text}");
    assert!(text.contains(&format!("{} bytes", bytes.len())), "{text}");
    Ok(())
}

/// What each copy carries after the XML declaration: where it is from and
/// under which licence.
const HEADER: &str = "<!--
  From the Aeron project, https://github.com/aeron-io/aeron: this schema is
  unchanged apart from this comment.
  Copyright 2014-2025 Real Logic Limited. Licensed under the Apache License,
  Version 2.0: http://www.apache.org/licenses/LICENSE-2.0
-->
";

/// `copy` without its [`HEADER`]; `None` when it has none.
fn without_header(copy: &str) -> Option<String> {
    copy.contains(HEADER).then(|| copy.replacen(HEADER, "", 1))
}

/// The copies are the pinned sources, byte for byte, apart from the header.
#[test]
fn the_cluster_schema_copies_match_the_workspace_schemas() {
    for (copy, source) in [
        (
            include_str!("../schemas/aeron-cluster-codecs.xml"),
            include_str!("../../cluster/schemas/aeron-cluster-codecs.xml"),
        ),
        (
            include_str!("../schemas/aeron-cluster-mark-codecs.xml"),
            include_str!("../../cluster/schemas/aeron-cluster-mark-codecs.xml"),
        ),
    ] {
        assert_eq!(
            without_header(copy).as_deref(),
            Some(source),
            "a cluster schema copy has no header or differs from cluster/schemas"
        );
    }
}

/// The archive schema is the one in the pinned ergo-aeron-src crate, which
/// Aeron's C sources ship in.
#[cfg(feature = "archive")]
#[test]
fn the_archive_schema_copy_matches_the_pinned_ergo_aeron_src() -> TestResult {
    let out = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let manifest = metadata["packages"]
        .as_array()
        .and_then(|all| all.iter().find(|p| p["name"] == "ergo-aeron-src"))
        .and_then(|p| p["manifest_path"].as_str())
        .ok_or("no ergo-aeron-src in cargo metadata")?;
    let source = std::path::Path::new(manifest)
        .parent()
        .ok_or("no crate directory")?
        .join("aeron/aeron-archive/src/main/resources/archive/aeron-archive-codecs.xml");
    let source = std::fs::read_to_string(source)?;
    assert_eq!(
        without_header(include_str!("../schemas/aeron-archive-codecs.xml")),
        Some(source),
        "the archive schema copy has no header or differs from ergo-aeron-src's"
    );
    Ok(())
}
