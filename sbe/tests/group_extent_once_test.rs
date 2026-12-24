//! A fixed-stride group checks its whole extent once, before its first entry.
//!
//! `<group>(count, ..)` proves `count * ENTRY_BLOCK_LENGTH` bytes fit and hands
//! the group exactly that region, so no entry can run past the buffer and the
//! per-entry work is one length test. These tests pin what that must not
//! change: wire bytes (padded blocks, big-endian), the error each misuse
//! reports, and the groups whose count is not known up front.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(clippy::nursery)]

mod common;
use common::{compile_and_run, generate_inline, l2_source};
use ergo_sbe::GenerationConfig;
use std::error::Error;

/// Helpers shared by the L2Depth snippets: 20 levels of 21 bytes, a 450-byte frame.
const L2_PRELUDE: &str = r#"
        fn fixed() -> L2DepthFixedFields {
            L2DepthFixedFields {
                isn: 7,
                esn: Some(9),
                event_source: EventSource::Replay,
                increment_type: IncrementType::Delta,
            }
        }
        fn level(i: u64) -> L2PriceLevel {
            L2PriceLevel::new(
                Decimal64U::new(100_000 + i * 7, -2),
                Decimal64U::new(1_000 + i * 13, -4),
                if i % 5 == 0 { None } else { Some(i as u16 + 1) },
                if i % 2 == 0 { Side::Bid } else { Side::Ask },
            )
        }
        fn entry(i: u64) -> LevelsEntry {
            LevelsEntry { level: level(i) }
        }
        /// The frame written with plain slice writes, independent of the codec.
        fn reference(count: u64) -> Vec<u8> {
            let mut b = Vec::new();
            for v in [18u16, 1, 720, 0] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(&7u64.to_le_bytes());
            b.extend_from_slice(&9u64.to_le_bytes());
            b.extend_from_slice(&[1, 1]);
            b.extend_from_slice(&21u16.to_le_bytes());
            b.extend_from_slice(&(count as u16).to_le_bytes());
            for i in 0..count {
                b.extend_from_slice(&(100_000 + i * 7).to_le_bytes());
                b.push((-2i8) as u8);
                b.extend_from_slice(&(1_000 + i * 13).to_le_bytes());
                b.push((-4i8) as u8);
                let orders: u16 = if i % 5 == 0 { 0 } else { i as u16 + 1 };
                b.extend_from_slice(&orders.to_le_bytes());
                b.push(if i % 2 == 0 { 0 } else { 1 });
            }
            b
        }
"#;

fn l2_snippet(body: &str) -> String {
    format!("{L2_PRELUDE}\n{body}")
}

/// One byte short for 20 levels: the stage method refuses, before the closure
/// runs, and nothing past the message block is written.
#[test]
fn short_buffer_fails_before_first_entry() -> Result<(), Box<dyn Error>> {
    let src = l2_source("extent_short");
    compile_and_run(
        "extent_short",
        &src,
        &l2_snippet(
            r#"
        let mut buf = [0xAAu8; 449];
        let mut ran = false;
        let result = L2DepthEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&fixed())
            .levels(20, |_g| {
                ran = true;
                Ok::<(), sbe_rt::EncodeError>(())
            });
        match result {
            Err(sbe_rt::EncodeError::BufferTooShort { needed: 420, available: 419, .. }) => {}
            Err(e) => panic!("wrong error: {e:?}"),
            Ok(_) => panic!("a group that does not fit was accepted"),
        }
        assert!(!ran, "the closure must not run when the extent does not fit");
        // The group header sits at 26..30: nothing from there on is touched.
        assert!(buf[26..].iter().all(|b| *b == 0xAA), "bytes after the message block changed");
        "#,
        ),
    );
    Ok(())
}

/// Every way to write an entry produces the same frame, byte for byte.
#[test]
fn every_entry_path_writes_the_same_bytes() -> Result<(), Box<dyn Error>> {
    let src = l2_source("extent_paths");
    compile_and_run(
        "extent_paths",
        &src,
        &l2_snippet(
            r#"
        let expected = reference(20);
        assert_eq!(expected.len(), 450);

        // Garbage in the buffer must not leak into the frame.
        let mut a = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut a, 0).fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 { g.add(|e| { e.level(level(i)); Ok(()) })?; }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(&a[..], &expected[..], "add");

        let mut b = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut b, 0).fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 { g.add_struct(&entry(i))?; }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(&b[..], &expected[..], "add_struct");

        let mut c = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut c, 0).fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 {
                    g.add_checked(|mut e| { e.level(level(i)); Ok(e.complete()) })?;
                }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(&c[..], &expected[..], "add_checked");

        let mut d = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut d, 0).fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 { g.start_entry()?.level(level(i)); }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(&d[..], &expected[..], "start_entry");

        let entries: Vec<LevelsEntry> = (0..20).map(entry).collect();
        let mut e = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut e, 0).fixed(&fixed())
            .levels(20, |g| g.bulk_add(&entries))?;
        assert_eq!(&e[..], &expected[..], "bulk_add");

        let mut f = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut f, 0).fixed(&fixed())
            .levels_unknown_size(|g| {
                for i in 0..20 { g.add_struct(&entry(i))?; }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(&f[..], &expected[..], "levels_unknown_size");
        "#,
        ),
    );
    Ok(())
}

/// A 21st entry in a group declared with 20 is `GroupFull` on every path, and
/// the group is left as it was.
#[test]
fn group_full_still_reported() -> Result<(), Box<dyn Error>> {
    let src = l2_source("extent_full");
    compile_and_run(
        "extent_full",
        &src,
        &l2_snippet(
            r#"
        let mut buf = [0u8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 { g.add_struct(&entry(i))?; }
                macro_rules! full {
                    ($r:expr) => {
                        assert!(
                            matches!($r, Err(sbe_rt::EncodeError::GroupFull { declared: 20, attempted: 21 })),
                            "expected GroupFull"
                        )
                    };
                }
                full!(g.add_struct(&entry(20)));
                full!(g.add(|e| { e.level(level(20)); Ok(()) }));
                full!(g.add_checked(|mut e| { e.level(level(20)); Ok(e.complete()) }));
                full!(g.start_entry().map(|_| ()));
                full!(g.bulk_add(&[entry(20)]));
                assert_eq!(g.written(), 20);
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(&buf[..], &reference(20)[..]);
        "#,
        ),
    );
    Ok(())
}

/// A group with no declared room, a count the buffer cannot hold, and a
/// detached group over too few bytes all fail with an error and no panic.
#[test]
fn counts_the_buffer_cannot_hold_are_errors() -> Result<(), Box<dyn Error>> {
    let src = l2_source("extent_hostile");
    compile_and_run(
        "extent_hostile",
        &src,
        &l2_snippet(
            r#"
        // The largest count the dimension type holds, over a 450-byte buffer.
        let mut buf = [0u8; 450];
        let result = L2DepthEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed())
            .levels(u16::MAX, |_g| panic!("closure ran"));
        assert!(matches!(
            result,
            Err(sbe_rt::EncodeError::BufferTooShort { needed: 1_376_235, available: 420, .. })
        ));

        // Declared zero: the first add is `GroupFull`, and the frame is still valid.
        let mut zero = [0u8; 30];
        L2DepthEncoder::wrap_and_apply_header(&mut zero, 0).fixed(&fixed())
            .levels(0, |g| {
                assert!(matches!(
                    g.add_struct(&entry(0)),
                    Err(sbe_rt::EncodeError::GroupFull { declared: 0, attempted: 1 })
                ));
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(&zero[..], &reference(0)[..]);

        // Detached group over 419 bytes: 19 entries fit, the 20th is `BufferTooShort`.
        let mut raw = [0u8; 419];
        let mut g = LevelsEncoder::wrap(&mut raw, 0, 20);
        for i in 0..19 {
            g.add_struct(&entry(i))?;
        }
        assert!(matches!(
            g.add_struct(&entry(19)),
            Err(sbe_rt::EncodeError::BufferTooShort { needed: 21, available: 20, .. })
        ));
        assert_eq!(g.written(), 19);

        // The count is unknown: the group runs until the buffer ends, then reports it.
        let mut short = [0u8; 449];
        let result = L2DepthEncoder::wrap_and_apply_header(&mut short, 0).fixed(&fixed())
            .levels_unknown_size(|g| {
                for i in 0..20 { g.add_struct(&entry(i))?; }
                Ok::<(), sbe_rt::EncodeError>(())
            });
        assert!(matches!(result, Err(sbe_rt::EncodeError::BufferTooShort { needed: 21, .. })));
        "#,
        ),
    );
    Ok(())
}

const PADDED_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="padded" id="9" version="0" byteOrder="BYTE_ORDER">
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
  <message name="Padded" id="1" blockLength="4">
    <field name="seq" id="1" type="uint32" offset="0"/>
    <group name="rows" id="2" blockLength="16">
      <field name="a" id="3" type="uint32" offset="0"/>
      <field name="b" id="4" type="uint16" offset="4"/>
    </group>
  </message>
</messageSchema>"#;

/// The padding bytes of a block wider than its fields are left alone, and the
/// fields land at their offsets, in either byte order.
fn padded_case(order: &str, expected: &str) -> Result<(), Box<dyn Error>> {
    let xml = PADDED_XML.replace("BYTE_ORDER", order);
    let module = format!("padded_{}", order.to_lowercase());
    let src = generate_inline(&xml, GenerationConfig::new(&module))?;
    let code = format!(
        r#"
        let expected: Vec<u8> = {expected};
        assert_eq!(expected.len(), 8 + 4 + 4 + 2 * 16);
        let rows = [
            RowsEntry {{ a: 0x1122_3344, b: 0x5566 }},
            RowsEntry {{ a: 0xAABB_CCDD, b: 0x7788 }},
        ];
        let write = |buf: &mut [u8], how: &str| -> Result<(), sbe_rt::EncodeError> {{
            let stage = PaddedEncoder::wrap_and_apply_header(buf, 0)
                .fixed(&PaddedFixedFields {{ seq: 7 }});
            match how {{
                "add_struct" => stage.rows(2, |g| {{
                    for r in &rows {{ g.add_struct(r)?; }}
                    Ok::<(), sbe_rt::EncodeError>(())
                }}).map(|_| ()),
                "add" => stage.rows(2, |g| {{
                    for r in &rows {{ g.add(|e| {{ e.a(r.a).b(r.b); Ok(()) }})?; }}
                    Ok::<(), sbe_rt::EncodeError>(())
                }}).map(|_| ()),
                "bulk_add" => stage.rows(2, |g| g.bulk_add(&rows)).map(|_| ()),
                other => panic!("{{other}}"),
            }}
        }};
        for how in ["add_struct", "add", "bulk_add"] {{
            let mut buf = vec![0u8; expected.len()];
            write(&mut buf, how)?;
            assert_eq!(buf, expected, "{{how}}");
        }}
        "#
    );
    compile_and_run(&module, &src, &code);
    Ok(())
}

#[test]
fn padded_block_bytes_match_previous_encoder() -> Result<(), Box<dyn Error>> {
    // header, seq, dimension (blockLength 16, count 2), then two 16-byte blocks.
    padded_case(
        "littleEndian",
        "vec![4,0, 1,0, 9,0, 0,0,  7,0,0,0,  16,0, 2,0, \
              0x44,0x33,0x22,0x11, 0x66,0x55, 0,0,0,0,0,0,0,0,0,0, \
              0xDD,0xCC,0xBB,0xAA, 0x88,0x77, 0,0,0,0,0,0,0,0,0,0]",
    )
}

#[test]
fn big_endian_group_bytes_match_golden() -> Result<(), Box<dyn Error>> {
    padded_case(
        "bigEndian",
        "vec![0,4, 0,1, 0,9, 0,0,  0,0,0,7,  0,16, 0,2, \
              0x11,0x22,0x33,0x44, 0x55,0x66, 0,0,0,0,0,0,0,0,0,0, \
              0xAA,0xBB,0xCC,0xDD, 0x77,0x88, 0,0,0,0,0,0,0,0,0,0]",
    )
}
