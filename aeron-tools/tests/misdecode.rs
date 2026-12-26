//! A message is decoded only when its header's schema id and template id
//! match a loaded schema and the reading uses every byte; anything else is an
//! unknown message that names what was on the wire. The row shows no field of
//! a guess; the preview and the JSON keep it apart, marked `GUESS ONLY` and
//! under `guess`.

mod common;

use common::TestResult;
use ergo_aeron_tools::messages::{self, Schemas};
use ergo_aeron_tools::tap::Captured;
use ergo_sbe_inspect::Catalogue;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// The Aeron Cluster schema (id 111, template 2 `SessionEvent`), loaded as a
/// user's `--schema` is.
fn cluster() -> Result<Catalogue, Box<dyn std::error::Error>> {
    Ok(Catalogue::builder()
        .path(format!("{ROOT}/schemas/aeron-cluster-codecs.xml"))?
        .build()?)
}

/// A market-data message of another system: an SBE header with schema id
/// `schema` and template id 2 (a `SessionEvent` in the cluster schema), a
/// 48-byte block, then two strings (instrument and venue) after a length.
fn market_data(schema: u16, split: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&48u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&schema.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&[7; 48]);
    let instrument = b"SOL_USDC-PERPETUAL";
    let venue = b"DERIBIT";
    if split {
        // Length of the first string, then both strings: 7 bytes left over.
        bytes.extend_from_slice(&u32::try_from(instrument.len()).unwrap_or(0).to_le_bytes());
        bytes.extend_from_slice(instrument);
        bytes.extend_from_slice(venue);
    } else {
        // One var-data field that holds both: every byte used.
        let both = [instrument.as_slice(), venue.as_slice()].concat();
        bytes.extend_from_slice(&u32::try_from(both.len()).unwrap_or(0).to_le_bytes());
        bytes.extend_from_slice(&both);
    }
    bytes
}

const fn captured(bytes: Vec<u8>) -> Captured {
    Captured {
        position: 0,
        session_id: 1,
        stream_id: 311_981_987,
        bytes,
    }
}

#[test]
fn a_foreign_message_with_a_known_template_id_is_unknown_not_a_session_event() -> TestResult {
    let cluster = cluster()?;
    for split in [true, false] {
        let bytes = market_data(9, split);
        assert!((84..=90).contains(&bytes.len()), "{} bytes", bytes.len());
        let d = messages::decode(Some(&cluster), captured(bytes), 1);
        assert_eq!(d.class.as_str(), "Unknown", "split {split}: {}", d.line);
        assert_eq!(d.name, "?", "split {split}");
        assert!(!d.line.contains("SessionEvent"), "{}", d.line);
        assert!(!d.line.contains("TemplateOnly"), "{}", d.line);
        // What is on the wire, what is loaded, and why it is not read.
        assert!(
            d.line
                .starts_with("unknown message (schema id 9 template 2, 85 bytes"),
            "{}",
            d.line
        );
        assert!(d.line.contains("no loaded schema has id 9"), "{}", d.line);
        assert!(d.line.contains("loaded schema ids: 111"), "{}", d.line);
    }
    Ok(())
}

#[test]
fn the_preview_shows_a_marked_guess_and_the_json_keeps_it_apart() -> TestResult {
    let cluster = cluster()?;
    let d = messages::decode(Some(&cluster), captured(market_data(9, true)), 1);
    let preview = messages::preview(Some(&cluster), &d).join("\n");
    assert!(
        preview.contains("unknown message (schema id 9 template 2"),
        "{preview}"
    );
    assert!(preview.contains("GUESS ONLY, not a decode"), "{preview}");
    let json = messages::json(Some(&cluster), &d);
    assert_eq!(json["class"], "Unknown");
    assert!(json["schema"].is_null(), "{json}");
    assert!(json["reading"].is_null(), "{json}");
    assert!(json["guess"].is_object(), "{json}");
    Ok(())
}

#[test]
fn a_message_with_bytes_left_over_is_unknown_even_with_the_right_ids() -> TestResult {
    let cluster = cluster()?;
    // Schema id 111, template 2: a SessionEvent header, but the strings after
    // the length leave bytes the decoder does not use.
    let d = messages::decode(Some(&cluster), captured(market_data(111, true)), 1);
    assert_eq!(d.class.as_str(), "Unknown", "{}", d.line);
    assert!(
        d.line
            .starts_with("unknown message (schema id 111 template 2, 85 bytes"),
        "{}",
        d.line
    );
    assert!(
        d.line.contains("does not read these bytes exactly"),
        "{}",
        d.line
    );
    Ok(())
}

#[test]
fn a_message_whose_ids_match_and_that_uses_every_byte_is_still_decoded() -> TestResult {
    let cluster = cluster()?;
    let d = messages::decode(Some(&cluster), captured(market_data(111, false)), 1);
    assert_eq!(d.class.as_str(), "Exact", "{}", d.line);
    assert_eq!(d.name, "SessionEvent");
    let preview = messages::preview(Some(&cluster), &d).join("\n");
    assert!(preview.contains("schema id 111"), "{preview}");
    Ok(())
}

#[test]
fn the_built_in_schemas_follow_the_same_rule() -> TestResult {
    let builtin = ergo_aeron_tools::builtin::catalogue()?;
    let schemas = Schemas {
        user: None,
        builtin: Some(&builtin),
    };
    // Wrong schema id: never named from the Aeron schemas.
    let d = messages::decode(schemas, captured(market_data(9, false)), 1);
    assert_eq!(d.class.as_str(), "Unknown", "{}", d.line);
    // Right ids with bytes left over: not decoded either.
    let d = messages::decode(schemas, captured(market_data(111, true)), 1);
    assert_eq!(d.class.as_str(), "Unknown", "{}", d.line);
    assert!(
        d.line.starts_with("unknown message (schema id 111"),
        "{}",
        d.line
    );
    Ok(())
}

/// `bytes` with its header's `version` set.
fn at_version(mut bytes: Vec<u8>, version: u16) -> Vec<u8> {
    bytes[6..8].copy_from_slice(&version.to_le_bytes());
    bytes
}

/// The version of the cluster schema (id 111) in `catalogue`.
fn version_of(catalogue: &Catalogue) -> Result<u16, Box<dyn std::error::Error>> {
    Ok(catalogue
        .schemas()
        .find(|s| s.id == 111)
        .ok_or("no schema 111")?
        .version)
}

#[test]
fn a_newer_writers_message_with_data_appended_is_still_named() -> TestResult {
    let user = cluster()?;
    let builtin = ergo_aeron_tools::builtin::catalogue()?;
    let newer = version_of(&user)? + 1;
    // A writer one version ahead appended a var-data field after the ones the
    // loaded version knows: SBE lets a newer schema do that, so the message
    // is still the one the header names.
    let bytes = at_version(market_data(111, true), newer);
    let user_only = messages::decode(Some(&user), captured(bytes.clone()), 1);
    assert_eq!(user_only.class.as_str(), "Exact", "{}", user_only.line);
    assert_eq!(user_only.name, "SessionEvent");
    assert!(
        user_only.line.contains("bytes after the fields version"),
        "{}",
        user_only.line
    );
    let schemas = Schemas {
        user: None,
        builtin: Some(&builtin),
    };
    let named = messages::decode(schemas, captured(bytes), 1);
    assert_eq!(named.name, "SessionEvent", "{}", named.line);
    assert!(
        named.line.contains("bytes after the fields version"),
        "{}",
        named.line
    );
    let preview = messages::preview(schemas, &named).join("\n");
    assert!(
        preview.contains("bytes after the fields version"),
        "{preview}"
    );
    assert!(!preview.contains("GUESS ONLY"), "{preview}");
    // The same bytes from the loaded version itself, or an older one, are
    // still not a decode.
    for version in [newer - 1, newer - 2] {
        let d = messages::decode(
            schemas,
            captured(at_version(market_data(111, true), version)),
            1,
        );
        assert_eq!(d.class.as_str(), "Unknown", "version {version}: {}", d.line);
    }
    Ok(())
}

/// The header's `version` is untrusted wire data. The largest value it can
/// carry buys one thing: the bytes left after the loaded version's fields are
/// tolerated and counted. It never lets a cut message or another schema id
/// through. The leftover itself is read by the inspector like any trailing
/// bytes: as text or bytes, or as a further message when it starts with a
/// header of a loaded template.
#[test]
fn a_header_version_far_above_the_schema_only_tolerates_the_leftover_bytes() -> TestResult {
    let user = cluster()?;
    let loaded = version_of(&user)?;
    let top = u16::MAX;
    let d = messages::decode(
        Some(&user),
        captured(at_version(market_data(111, true), top)),
        1,
    );
    assert_eq!(d.class.as_str(), "Exact", "{}", d.line);
    // 7 bytes follow the one string the loaded version reads: the count is
    // those bytes, whatever the version says.
    let want = format!("7 bytes after the fields version {loaded} knows (the writer's is {top})");
    assert!(d.line.contains(&want), "{}", d.line);
    let preview = messages::preview(Some(&user), &d).join("\n");
    assert!(preview.contains(&want), "{preview}");
    assert!(!preview.contains("GUESS ONLY"), "{preview}");
    // Leftover that is no header of a loaded template is shown as text or
    // bytes after `then:`.
    assert!(preview.contains("then:"), "{preview}");
    assert!(preview.contains("Text, 7 bytes"), "{preview}");
    // Leftover that starts with a header of a loaded template is not held
    // back: the inspector reads it as a further message, so its fields are
    // shown as a second reading (`|` in the row, `then:` in the preview).
    let mut two = market_data(111, true);
    two.truncate(78);
    two.extend_from_slice(&market_data(111, false));
    let d = messages::decode(Some(&user), captured(at_version(two, top)), 1);
    assert_eq!(d.class.as_str(), "Exact", "{}", d.line);
    assert!(d.line.contains(" | Exact SessionEvent {"), "{}", d.line);
    assert!(
        d.line.contains("85 bytes after the fields version"),
        "{}",
        d.line
    );
    let preview = messages::preview(Some(&user), &d).join("\n");
    assert!(
        preview.contains("then:\n  SessionEvent  Exact"),
        "{preview}"
    );
    // A message over the row's 16 KiB input: only that start is read, so the
    // leftover the row sees is 16384 - 78 (header, block, string) bytes, not
    // the 20 KiB; the row shows them as hex, so the line stays under 40 KiB
    // (measured 33010 bytes).
    let mut large = at_version(market_data(111, true), top);
    large.resize(20 << 10, 0);
    let d = messages::decode(Some(&user), captured(large), 1);
    assert_eq!(d.class.as_str(), "Exact", "{}", d.line);
    assert!(d.line.contains("Unknown(16306)"), "{}", d.line);
    assert!(d.line.len() < 40 << 10, "{} bytes of line", d.line.len());
    // A message cut short is not a decode at any version.
    let whole = market_data(111, true);
    let cut = at_version(whole[..58].to_vec(), top);
    let d = messages::decode(Some(&user), captured(cut), 1);
    assert_eq!(d.class.as_str(), "Unknown", "{}", d.line);
    // Nor is one whose schema id is not loaded.
    let d = messages::decode(
        Some(&user),
        captured(at_version(market_data(9, true), top)),
        1,
    );
    assert_eq!(d.class.as_str(), "Unknown", "{}", d.line);
    Ok(())
}

/// A message over the row's input bound is named by its header alone, and its
/// preview reads the same start as its row: both say the same.
#[test]
fn a_large_message_is_named_alike_by_its_row_and_its_preview() -> TestResult {
    let cluster = cluster()?;
    // Bytes left over after the reading, as a guess would have, then padding
    // past the row's 16 KiB (and under the preview's 32 KiB).
    let mut bytes = market_data(111, true);
    bytes.resize(20 << 10, 0);
    let d = messages::decode(Some(&cluster), captured(bytes), 1);
    assert_eq!(d.class.as_str(), "Exact", "{}", d.line);
    let preview = messages::preview(Some(&cluster), &d).join("\n");
    assert!(preview.contains("named by schema id 111"), "{preview}");
    assert!(!preview.contains("GUESS ONLY"), "{preview}");
    Ok(())
}
