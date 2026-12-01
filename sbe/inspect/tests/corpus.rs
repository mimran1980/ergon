//! T3, the corpus table: one test per row of spec section 11, so a ranking or
//! framing rule that regresses fails by name.

mod common;

use std::error::Error;

use common::{
    BEGIN, END, TestResult, aeron_frame, app_message_sample, car_sample, catalogue, header,
    messages, order_sample, tiny_schema, value,
};
use ergo_sbe::ByteOrder;
use ergo_sbe_inspect::{
    Catalogue, EvidenceKind, Framing, Inspector, LengthPrefix, Limit, Limits, MatchClass,
    PrefixWidth, Reading, Value,
};

const PING: &str =
    r#"<message name="Ping" id="1"><field name="seq" id="1" type="uint32"/></message>"#;

fn framed<'r, 'a>(
    reading: &'r Reading<'a>,
) -> Result<&'r ergo_sbe_inspect::Framed<'a>, Box<dyn Error>> {
    match reading {
        Reading::Framed(f) => Ok(f),
        other => Err(format!("not framed: {}", other.compact()).into()),
    }
}

#[test]
fn two_schemas_with_the_same_ids_are_both_listed_as_ambiguous() -> TestResult {
    let catalogue = Catalogue::builder()
        .xml("a", &tiny_schema("pkg_a", 50, PING))?
        .xml("b", &tiny_schema("pkg_b", 50, PING))?
        .build()?;
    let mut bytes = header(4, 1, 50, 0);
    bytes.extend_from_slice(&7u32.to_le_bytes());
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let Reading::Ambiguous(amb) = &reading else {
        return Err(format!("expected Ambiguous, got {}", reading.compact()).into());
    };
    let mut packages: Vec<_> = amb
        .candidates
        .iter()
        .flat_map(messages)
        .map(|m| (m.schema.package.as_str(), m.class))
        .collect();
    packages.sort();
    assert_eq!(
        packages,
        [("pkg_a", MatchClass::Exact), ("pkg_b", MatchClass::Exact)]
    );
    Ok(())
}

#[test]
fn the_same_template_under_two_schema_ids_picks_the_right_schema() -> TestResult {
    let other = tiny_schema(
        "other",
        51,
        r#"<message name="Other" id="1"><field name="x" id="1" type="uint64"/></message>"#,
    );
    let catalogue = Catalogue::builder()
        .xml("ping", &tiny_schema("ping", 1, PING))?
        .xml("other", &other)?
        .build()?;
    let mut bytes = header(8, 1, 51, 0);
    bytes.extend_from_slice(&9u64.to_le_bytes());
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let found = messages(&reading);
    let [m] = found.as_slice() else {
        return Err(format!("expected one message, got {}", reading.compact()).into());
    };
    assert_eq!(
        (m.name.as_str(), m.class, m.schema.id),
        ("Other", MatchClass::Exact, 51)
    );
    assert!(m.is_complete());
    Ok(())
}

#[test]
fn a_headerless_body_is_inferred_and_labelled() -> TestResult {
    let catalogue = Catalogue::builder()
        .xml("ping", &tiny_schema("ping", 9, PING))?
        .build()?;
    let reading = Inspector::new(&catalogue).inspect(&[7, 0, 0, 1]);
    let Reading::Message(m) = &reading else {
        return Err(format!("expected a message, got {}", reading.compact()).into());
    };
    assert_eq!((m.class, m.header), (MatchClass::Inferred, None));
    assert_eq!(value(&m.fields, "seq"), Some(&Value::UInt(0x0100_0007)));
    assert!(reading.compact().to_string().starts_with("Inferred "));
    Ok(())
}

#[test]
fn plain_text_is_text() -> TestResult {
    let catalogue = catalogue()?;
    let reading = Inspector::new(&catalogue).inspect(b"hello, world\n\tline two\r\n");
    assert_eq!(
        reading,
        Reading::Text("hello, world\n\tline two\r\n".into())
    );
    Ok(())
}

#[test]
fn all_zeros_are_padding() -> TestResult {
    let catalogue = catalogue()?;
    let reading = Inspector::new(&catalogue).inspect(&[0u8; 48]);
    assert_eq!(reading, Reading::Padding(48));
    Ok(())
}

/// be-order is big-endian with a 12-byte header: blockLength `u32` at 1,
/// version `u16` at 10; its root block is 40 bytes, `rating` at 37 (since
/// version 1) and `venue` at 38 (since version 2).
fn rewrite_order(bytes: &[u8], block_length: u32, version: u16, body: &[u8]) -> Vec<u8> {
    let mut out = bytes[..12].to_vec();
    out[1..5].copy_from_slice(&block_length.to_be_bytes());
    out[10..12].copy_from_slice(&version.to_be_bytes());
    out.extend_from_slice(body);
    out
}

#[test]
fn an_older_writer_reads_with_the_newer_fields_absent() -> TestResult {
    let catalogue = catalogue()?;
    let order = order_sample(Some(5))?.bytes;
    let mut body = order[12..12 + 37].to_vec();
    body.extend_from_slice(&order[12 + 40..]);
    let old = rewrite_order(&order, 37, 0, &body);
    let reading = Inspector::new(&catalogue).inspect(&old);
    let Reading::Message(m) = &reading else {
        return Err(format!("expected a message, got {}", reading.compact()).into());
    };
    assert_eq!(
        (m.class, m.is_complete(), m.consumed),
        (MatchClass::Exact, true, old.len())
    );
    assert_eq!(value(&m.fields, "rating"), Some(&Value::Absent));
    assert_eq!(value(&m.fields, "venue"), Some(&Value::Absent));
    assert_eq!(
        value(&m.fields, "orderId"),
        Some(&Value::UInt(9_000_000_001))
    );
    assert!(
        !m.evidence
            .iter()
            .any(|e| e.kind == EvidenceKind::VersionEqual)
    );
    Ok(())
}

#[test]
fn a_newer_writer_skips_the_extra_root_bytes() -> TestResult {
    let catalogue = catalogue()?;
    let order = order_sample(Some(5))?.bytes;
    let mut body = order[12..12 + 40].to_vec();
    body.extend_from_slice(&[0xAA; 4]);
    body.extend_from_slice(&order[12 + 40..]);
    let new = rewrite_order(&order, 44, 3, &body);
    let reading = Inspector::new(&catalogue).inspect(&new);
    let Reading::Message(m) = &reading else {
        return Err(format!("expected a message, got {}", reading.compact()).into());
    };
    assert_eq!(
        (m.class, m.is_complete(), m.consumed),
        (MatchClass::Exact, true, new.len())
    );
    assert_eq!(m.against(), 0, "{:?}", m.evidence);
    assert!(
        m.evidence
            .iter()
            .any(|e| e.kind == EvidenceKind::NewerBytesSkipped { count: 4 }),
        "{:?}",
        m.evidence
    );
    assert_eq!(value(&m.fields, "venue"), Some(&Value::UInt(7)));
    let Some(Value::Data(text)) = value(&m.fields, "text") else {
        return Err("text is not var data".into());
    };
    assert_eq!(text.text.as_deref(), Some("héllo"));
    Ok(())
}

#[test]
fn var_data_nested_three_deep_is_read_at_every_level() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let level1 = app_message_sample(&car)?.bytes;
    let level2 = app_message_sample(&level1)?.bytes;
    let level3 = app_message_sample(&level2)?.bytes;
    let reading = Inspector::new(&catalogue).inspect(&level3);
    let names: Vec<_> = messages(&reading)
        .iter()
        .map(|m| (m.name.as_str(), m.class, m.is_complete()))
        .collect();
    let exact = |name| (name, MatchClass::Exact, true);
    assert_eq!(
        names,
        [
            exact("AppMessage"),
            exact("AppMessage"),
            exact("AppMessage"),
            exact("Car")
        ]
    );
    Ok(())
}

#[test]
fn a_single_message_is_read_without_a_framing_wrapper() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let reading = Inspector::new(&catalogue).inspect(&car);
    assert!(
        matches!(&reading, Reading::Message(m) if m.class == MatchClass::Exact && m.consumed == car.len())
    );
    Ok(())
}

#[test]
fn back_to_back_messages_are_framed_back_to_back() -> TestResult {
    let catalogue = catalogue()?;
    let mut bytes = car_sample()?.bytes;
    bytes.extend_from_slice(&order_sample(None)?.bytes);
    bytes.extend_from_slice(&car_sample()?.bytes);
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let f = framed(&reading)?;
    assert_eq!(f.framing, Framing::BackToBack);
    let names: Vec<_> = f
        .records
        .iter()
        .flat_map(|r| messages(&r.reading))
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(names, ["Car", "Order", "Car"]);
    Ok(())
}

fn prefixed(prefix: LengthPrefix, payloads: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for payload in payloads {
        let width = prefix.width.bytes();
        let length = payload.len() + if prefix.includes_prefix { width } else { 0 };
        let bytes: Vec<u8> = match (prefix.width, prefix.byte_order) {
            (PrefixWidth::Two, ByteOrder::LittleEndian) => {
                u16::try_from(length).unwrap_or(0).to_le_bytes().to_vec()
            }
            (PrefixWidth::Two, ByteOrder::BigEndian) => {
                u16::try_from(length).unwrap_or(0).to_be_bytes().to_vec()
            }
            (PrefixWidth::Four, ByteOrder::LittleEndian) => {
                u32::try_from(length).unwrap_or(0).to_le_bytes().to_vec()
            }
            (PrefixWidth::Four, ByteOrder::BigEndian) => {
                u32::try_from(length).unwrap_or(0).to_be_bytes().to_vec()
            }
        };
        out.extend_from_slice(&bytes);
        out.extend_from_slice(payload);
    }
    out
}

#[test]
fn every_length_prefix_variant_is_detected() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let order = order_sample(Some(5))?.bytes;
    for width in [PrefixWidth::Two, PrefixWidth::Four] {
        for byte_order in [ByteOrder::LittleEndian, ByteOrder::BigEndian] {
            for includes_prefix in [false, true] {
                let prefix = LengthPrefix {
                    width,
                    byte_order,
                    includes_prefix,
                };
                let bytes = prefixed(prefix, &[&car, &order, &car]);
                let reading = Inspector::new(&catalogue).inspect(&bytes);
                let f = framed(&reading)?;
                assert_eq!(f.framing, Framing::LengthPrefix(prefix), "{prefix:?}");
                let exact = f
                    .records
                    .iter()
                    .flat_map(|r| messages(&r.reading))
                    .filter(|m| m.class == MatchClass::Exact && m.is_complete())
                    .count();
                assert_eq!(exact, 3, "{prefix:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_sofh_stream_is_detected() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let mut bytes = Vec::new();
    for payload in [&car, &car] {
        let length = u32::try_from(payload.len() + 6)?;
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(&0xEB50u16.to_be_bytes()); // SBE 1.0 little-endian
        bytes.extend_from_slice(payload);
    }
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let f = framed(&reading)?;
    assert_eq!(
        f.framing,
        Framing::Sofh {
            byte_order: ByteOrder::BigEndian
        }
    );
    assert_eq!(f.records.len(), 2);
    Ok(())
}

#[test]
fn aeron_frames_are_read_and_fragments_reassembled() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let order = order_sample(Some(5))?.bytes;
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let at = term.len();
    term.extend(aeron_frame(0, 0, at, &[0u8; 32])); // padding frame
    let first = term.len();
    term.extend(aeron_frame(BEGIN, 1, first, &order[..40]));
    let second = term.len();
    term.extend(aeron_frame(END, 1, second, &order[40..]));
    term.extend_from_slice(&[0u8; 64]); // not yet written
    let reading = Inspector::new(&catalogue).inspect(&term);
    let f = framed(&reading)?;
    assert_eq!(f.framing, Framing::AeronFrame);
    let records: Vec<_> = f
        .records
        .iter()
        .map(|r| {
            let names: Vec<_> = messages(&r.reading)
                .iter()
                .map(|m| (m.name.clone(), m.is_complete()))
                .collect();
            (r.fragments, names)
        })
        .collect();
    assert_eq!(
        records,
        [
            (1, vec![("Car".to_string(), true)]),
            (2, vec![("Order".to_string(), true)]),
            // The unwritten zeros at the end of the term, shown as padding.
            (1, vec![])
        ]
    );
    assert!(matches!(
        f.records.last().map(|r| &r.reading),
        Some(Reading::Padding(64))
    ));
    Ok(())
}

#[test]
fn a_broken_fragment_chain_is_shown_never_dropped() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let order = order_sample(Some(5))?.bytes;
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let first = term.len();
    term.extend(aeron_frame(BEGIN, 1, first, &order[..40]));
    // The next fragment does not start where the first ended.
    let wrong = term.len() + 32;
    term.extend(aeron_frame(END, 1, wrong, &order[40..]));
    // Fixed framing; detection gives the same (next test).
    let reading = Inspector::new(&catalogue)
        .with_framing(Framing::AeronFrame)
        .inspect(&term);
    let f = framed(&reading)?;
    assert_eq!(f.framing, Framing::AeronFrame);
    let unknown: Vec<_> = f
        .records
        .iter()
        .filter_map(|r| match &r.reading {
            Reading::Unknown(u) => Some(u.bytes.to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(unknown, [order[..40].to_vec(), order[40..].to_vec()]);
    Ok(())
}

#[test]
fn a_broken_fragment_chain_is_read_as_aeron_frames_not_scan() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let order = order_sample(Some(5))?.bytes;
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let first = term.len();
    term.extend(aeron_frame(BEGIN, 1, first, &order[..40]));
    let wrong = term.len() + 32; // the END fragment does not follow the BEGIN one
    term.extend(aeron_frame(END, 1, wrong, &order[40..]));
    // A frame chain that is well formed over the whole buffer is never
    // beaten by `scan`, which would read an `Order` out of the first
    // fragment's header and zero alignment padding.
    let reading = Inspector::new(&catalogue).inspect(&term);
    let f = framed(&reading)?;
    assert_eq!(f.framing, Framing::AeronFrame, "{}", reading.compact());
    Ok(())
}

#[test]
fn a_leading_header_is_skipped_then_the_framing_found() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let prefix = LengthPrefix {
        width: PrefixWidth::Two,
        byte_order: ByteOrder::LittleEndian,
        includes_prefix: false,
    };
    let mut bytes = vec![0x93, 0x01, 0xC7, 0x55, 0x02, 0x80, 0xEE, 0x11, 0x03, 0xF0];
    bytes.extend(prefixed(prefix, &[&car, &car]));
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let f = framed(&reading)?;
    assert_eq!(
        f.framing,
        Framing::SkipThen {
            skip: 10,
            then: Box::new(Framing::LengthPrefix(prefix))
        }
    );
    Ok(())
}

#[test]
fn garbage_between_records_is_scanned_past() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let order = order_sample(None)?.bytes;
    let mut bytes = vec![0x93, 0x01, 0xC7];
    bytes.extend_from_slice(&car);
    bytes.extend_from_slice(&[0x80, 0xEE, 0x11, 0x03, 0xF0, 0x9F]);
    bytes.extend_from_slice(&order);
    bytes.extend_from_slice(&[0x81]);
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let f = framed(&reading)?;
    assert_eq!(f.framing, Framing::Scan);
    let exact: Vec<_> = f
        .records
        .iter()
        .flat_map(|r| messages(&r.reading))
        .filter(|m| m.class == MatchClass::Exact && m.is_complete())
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(exact, ["Car", "Order"]);
    let gaps: usize = f
        .records
        .iter()
        .filter(|r| matches!(r.reading, Reading::Unknown(_)))
        .map(|r| r.length)
        .sum();
    assert_eq!(gaps, 3 + 6 + 1);
    Ok(())
}

#[test]
fn the_learnt_framing_is_kept_while_it_explains_the_input() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let prefix = LengthPrefix {
        width: PrefixWidth::Four,
        byte_order: ByteOrder::LittleEndian,
        includes_prefix: true,
    };
    let mut inspector = Inspector::new(&catalogue);
    let _ = inspector.inspect(&prefixed(prefix, &[&car, &car]));
    assert_eq!(
        inspector.learnt_framing(),
        Some(&Framing::LengthPrefix(prefix))
    );
    let next = prefixed(prefix, &[&car]);
    let _ = inspector.inspect(&next);
    assert_eq!(
        inspector.learnt_framing(),
        Some(&Framing::LengthPrefix(prefix))
    );
    // The same buffer through a fresh inspector tries every framing.
    let mut fresh = Inspector::new(&catalogue);
    let _ = fresh.inspect(&next);
    assert!(
        inspector.work().walks < fresh.work().walks,
        "learnt {} walks, fresh {}",
        inspector.work().walks,
        fresh.work().walks
    );
    Ok(())
}

#[test]
fn a_template_id_under_another_schema_id_is_template_only() -> TestResult {
    let other = tiny_schema(
        "other",
        51,
        r#"<message name="Other" id="1"><field name="x" id="1" type="uint64"/></message>"#,
    );
    let catalogue = Catalogue::builder().xml("other", &other)?.build()?;
    let mut bytes = header(8, 1, 7, 0);
    bytes.extend_from_slice(&9u64.to_le_bytes());
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let Reading::Message(m) = &reading else {
        return Err(format!("expected a message, got {}", reading.compact()).into());
    };
    assert_eq!(
        (m.name.as_str(), m.class, m.is_complete()),
        ("Other", MatchClass::TemplateOnly, true)
    );
    assert!(reading.compact().to_string().starts_with("TemplateOnly "));
    Ok(())
}

#[test]
fn a_little_endian_sofh_header_is_detected() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let mut bytes = Vec::new();
    for payload in [&car, &car] {
        bytes.extend_from_slice(&u32::try_from(payload.len() + 6)?.to_le_bytes());
        bytes.extend_from_slice(&0xEB50u16.to_le_bytes());
        bytes.extend_from_slice(payload);
    }
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    assert_eq!(
        framed(&reading)?.framing,
        Framing::Sofh {
            byte_order: ByteOrder::LittleEndian
        }
    );
    Ok(())
}

#[test]
fn an_incomplete_last_record_is_kept_as_pending_bytes() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let prefix = LengthPrefix {
        width: PrefixWidth::Two,
        byte_order: ByteOrder::LittleEndian,
        includes_prefix: false,
    };
    let whole = prefixed(prefix, &[&car]);
    let mut cut = prefixed(prefix, &[&car, &car]);
    cut.truncate(whole.len() + 12);
    let reading = Inspector::new(&catalogue).inspect(&cut);
    let f = framed(&reading)?;
    assert_eq!(f.framing, Framing::LengthPrefix(prefix));
    assert_eq!(f.pending.as_ref(), &cut[whole.len()..]);
    assert!(reading.compact().to_string().contains("Pending(12) 0x"));
    Ok(())
}

#[test]
fn on_a_stream_prefix_pending_bytes_keep_the_learnt_framing() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let prefix = LengthPrefix {
        width: PrefixWidth::Two,
        byte_order: ByteOrder::LittleEndian,
        includes_prefix: false,
    };
    let first = prefixed(prefix, &[&car, &car]);
    let mut next = prefixed(prefix, &[&car, &car]);
    next.truncate(next.len() - 5);
    let mut whole = Inspector::new(&catalogue);
    let mut stream = Inspector::new(&catalogue).with_stream_prefix(true);
    let _ = (whole.inspect(&first), stream.inspect(&first));
    let _ = (whole.inspect(&next), stream.inspect(&next));
    // Counted as unexplained, the pending bytes send `whole` back to trying
    // every framing; on a stream prefix the learnt framing is kept.
    assert!(
        stream.work().walks < whole.work().walks,
        "stream {} walks, whole {}",
        stream.work().walks,
        whole.work().walks
    );
    Ok(())
}

#[test]
fn a_budget_spent_among_candidates_gives_unknown_not_a_guess() -> TestResult {
    let catalogue = Catalogue::builder()
        .xml("a", &tiny_schema("pkg_a", 50, PING))?
        .xml("b", &tiny_schema("pkg_b", 50, PING))?
        .build()?;
    let mut bytes = header(4, 1, 50, 0);
    bytes.extend_from_slice(&7u32.to_le_bytes());
    let limits = Limits {
        max_walks: 1,
        ..Limits::default()
    };
    let reading = Inspector::new(&catalogue)
        .with_limits(limits)
        .with_framing(Framing::Single)
        .inspect(&bytes);
    assert!(
        matches!(&reading, Reading::Unknown(u) if u.limit == Some(Limit::Work) && u.bytes.len() == bytes.len()),
        "{}",
        reading.compact()
    );
    Ok(())
}

#[test]
fn text_in_an_encoding_it_cannot_decode_is_shown_as_bytes() -> TestResult {
    let schema = tiny_schema(
        "enc",
        52,
        r#"<message name="Note" id="1"><data name="body" id="1" type="varDataEncoding" characterEncoding="windows-1252"/></message>"#,
    );
    let catalogue = Catalogue::builder()
        .xml("enc", &schema)?
        .path(common::schema_paths()[0].clone())?
        .build()?;
    // The body holds a whole car message, which must not be read as SBE.
    let car = car_sample()?.bytes;
    let mut bytes = header(0, 1, 52, 0);
    bytes.extend_from_slice(&u32::try_from(car.len())?.to_le_bytes());
    bytes.extend_from_slice(&car);
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let Reading::Message(m) = &reading else {
        return Err(format!("expected a message, got {}", reading.compact()).into());
    };
    let Some(Value::Data(body)) = value(&m.fields, "body") else {
        return Err("body is not var data".into());
    };
    assert_eq!((body.text.is_none(), body.nested.is_none()), (true, true));
    assert_eq!(body.bytes.as_ref(), car.as_slice());
    Ok(())
}

#[test]
fn a_constant_header_member_is_taken_from_the_schema() -> TestResult {
    // `schemaId` is a constant: it takes no wire bytes, so `version` follows
    // `templateId` and the header is 6 bytes.
    let schema = tiny_schema("consthdr", 54, PING).replace(
        r#"<type name="schemaId" primitiveType="uint16"/>"#,
        r#"<type name="schemaId" primitiveType="uint16" presence="constant">54</type>"#,
    );
    let catalogue = Catalogue::builder().xml("consthdr", &schema)?.build()?;
    let mut bytes = Vec::new();
    for v in [4u16, 1, 0] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(&7u32.to_le_bytes());
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let Reading::Message(m) = &reading else {
        return Err(format!("expected a message, got {}", reading.compact()).into());
    };
    assert_eq!(
        (
            m.class,
            m.is_complete(),
            m.consumed,
            m.header.map(|h| h.schema_id)
        ),
        (MatchClass::Exact, true, 10, Some(54))
    );
    assert_eq!(value(&m.fields, "seq"), Some(&Value::UInt(7)));
    Ok(())
}

#[test]
fn schema_text_is_escaped_when_printed() -> TestResult {
    // XML forbids ESC, but allows C1 controls such as CSI (U+009B) and
    // newlines in an attribute.
    let schema = tiny_schema("pkg&#x9b;31m&#10;", 53, PING);
    let catalogue = Catalogue::builder().xml("esc", &schema)?.build()?;
    let mut bytes = header(4, 1, 53, 0);
    bytes.extend_from_slice(&7u32.to_le_bytes());
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let pretty = reading.pretty().to_string();
    assert!(pretty.contains("pkg\\u{9b}31m\\n"), "{pretty:?}");
    let json = reading.json().to_string();
    assert!(json.contains("pkg\\u009b31m\\u000a"), "{json:?}");
    for out in [pretty, reading.compact().to_string(), json] {
        assert!(!out.contains('\u{9b}'), "{out:?}");
    }
    Ok(())
}
