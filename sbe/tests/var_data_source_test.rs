//! `sbe_rt::VarData` sources for var-data fields: `<vd>_from(source)`.
//!
//! A source knows its length before a byte is written (so a claim can be
//! sized) and then fills exactly that many bytes. `&[u8]`, `&str` and
//! `sbe_rt::Lazy` implement it; the generated stage checks the field's own
//! rules (prefix maximum, `maxValue`, US-ASCII) on the checked tier.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::{compile_and_run_modules, generate_inline};
use ergo_sbe::{GenerationConfig, Generator, Schema, SchemaSource, parse};
use std::error::Error;

const NOTE_XML: &str = r#"<messageSchema package="note" id="31" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="asciiData">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="US-ASCII"/>
    </composite>
    <composite name="binData">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
    <composite name="cappedData">
      <type name="length" primitiveType="uint16" maxValue="5"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
  </types>
  <message name="Note" id="1">
    <field name="id" id="1" type="uint64"/>
    <data name="text" id="2" type="asciiData"/>
    <data name="blob" id="3" type="binData"/>
    <data name="capped" id="4" type="cappedData"/>
  </message>
</messageSchema>"#;

fn note_module() -> Result<String, Box<dyn Error>> {
    Ok(generate_inline(NOTE_XML, GenerationConfig::new("note"))?)
}

/// `&[u8]`, `&str` and the setters they replace write the same frame.
#[test]
fn bytes_and_str_write_same_wire() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "vd_src_same",
        &[("note", &note_module()?)],
        r#"
        use note::*;
        fn run() -> Result<(), sbe_rt::EncodeError> {
            let mut a = [0u8; 64];
            let la = NoteEncoder::wrap_and_apply_header(&mut a, 0)
                .fixed(&NoteFixedFields { id: 7 })
                .text(b"hi")?.blob(&[1, 2, 3])?.capped(b"abc")?
                .encoded_length_with_header();
            let mut b = [0u8; 64];
            let lb = NoteEncoder::wrap_and_apply_header(&mut b, 0)
                .fixed(&NoteFixedFields { id: 7 })
                .text_from("hi")?.blob_from(&[1u8, 2, 3][..])?.capped_from(&b"abc"[..])?
                .encoded_length_with_header();
            assert_eq!(la, lb);
            assert_eq!(a[..la], b[..lb]);
            Ok(())
        }
        run().unwrap();
        "#,
    );
    Ok(())
}

/// `Lazy` fills exactly the length it was given, in place; its writer's error
/// comes back unchanged.
#[test]
fn lazy_fills_exact_len() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "vd_src_lazy",
        &[("note", &note_module()?)],
        r#"
        use note::*;
        fn run() -> Result<(), sbe_rt::EncodeError> {
            let mut buf = [0xAAu8; 64];
            let len = NoteEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&NoteFixedFields { id: 7 })
                .text_from("")?
                .blob_from(sbe_rt::Lazy::new(4, |dst: &mut [u8]| {
                    assert_eq!(dst.len(), 4);
                    dst.copy_from_slice(&[9, 8, 7, 6]);
                    Ok(())
                }))?
                .capped_from(&b""[..])?
                .encoded_length_with_header();
            // header 8 + id 8 + text (1 + 0) + blob (1 + 4) + capped (2 + 0)
            assert_eq!(len, 8 + 8 + 1 + 1 + 4 + 2);
            assert_eq!(&buf[17..22], &[4, 9, 8, 7, 6]);

            let mut buf = [0u8; 64];
            let failed = NoteEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&NoteFixedFields { id: 7 })
                .text_from("")?
                .blob_from(sbe_rt::Lazy::new(2, |_dst: &mut [u8]| Err(sbe_rt::EncodeError::EncodedLengthOverflow)));
            assert!(matches!(failed, Err(sbe_rt::EncodeError::EncodedLengthOverflow)));
            Ok(())
        }
        run().unwrap();
        "#,
    );
    Ok(())
}

/// A `&str` into a US-ASCII field must be ASCII, whatever source it comes from.
#[test]
fn non_ascii_str_into_ascii_field_is_err() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "vd_src_ascii",
        &[("note", &note_module()?)],
        r#"
        use note::*;
        let mut buf = [0u8; 64];
        let r = NoteEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&NoteFixedFields { id: 7 })
            .text_from("caf\u{e9}");
        assert!(matches!(r, Err(sbe_rt::EncodeError::InvalidAscii { field: "text" })));
        let mut buf = [0u8; 64];
        let r = NoteEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&NoteFixedFields { id: 7 })
            .text_from(&[0x63u8, 0xE9][..]);
        assert!(matches!(r, Err(sbe_rt::EncodeError::InvalidAscii { field: "text" })));
        "#,
    );
    Ok(())
}

/// More bytes than the length prefix can count (u8, 300 bytes) is an error,
/// never a truncated length.
#[test]
fn over_prefix_max_is_err() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "vd_src_prefix",
        &[("note", &note_module()?)],
        r#"
        use note::*;
        let mut buf = [0u8; 400];
        let r = NoteEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&NoteFixedFields { id: 7 })
            .text_from("")
            .unwrap()
            .blob_from(&[0u8; 300][..]);
        assert!(
            matches!(r, Err(sbe_rt::EncodeError::VarDataTooLong { max_length: 254, actual: 300, .. })),
            "{:?}", r.err()
        );
        "#,
    );
    Ok(())
}

/// A field's own `maxValue` (5) is checked before any byte is written.
#[test]
fn over_max_length_is_err() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "vd_src_max",
        &[("note", &note_module()?)],
        r#"
        use note::*;
        let mut buf = [0u8; 64];
        let r = NoteEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&NoteFixedFields { id: 7 })
            .text_from("").unwrap()
            .blob_from(&[][..]).unwrap()
            .capped_from(&[0u8; 6][..]);
        assert!(
            matches!(r, Err(sbe_rt::EncodeError::VarDataTooLong { field: "capped", max_length: 5, actual: 6 })),
            "{:?}", r.err()
        );
        "#,
    );
    Ok(())
}

/// A source length whose frame extent does not fit in `usize` is an error on
/// both tiers, never an overflow panic or a wrapped extent: `prefix + len`
/// overflowing, and `offset + prefix + len` overflowing, through `_from` and
/// `_with`. The source's writer never runs.
#[test]
fn source_length_past_usize_is_err() -> Result<(), Box<dyn Error>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/schemas/uint64-vardata-be-schema.xml");
    let schema = Schema::from_ir(parse(SchemaSource::file(&path))?);
    let wide = Generator::new(GenerationConfig::new("wide"))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    compile_and_run_modules(
        "vd_src_overflow",
        &[("wide", &wide)],
        r#"
        use wide::*;
        let never = |_dst: &mut [u8]| -> Result<(), sbe_rt::EncodeError> {
            panic!("the writer of a refused source ran")
        };
        // usize::MAX - 1 overflows `prefix + len`; usize::MAX - 8 makes
        // `prefix + len` exactly usize::MAX, so only `offset + ..` overflows.
        // (usize::MAX itself is over the uint64 prefix's default maximum, 2^64 - 2.)
        for len in [usize::MAX - 1, usize::MAX - 8] {
            let mut buf = [0u8; 20];
            let r = WideDataEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&WideDataFixedFields { sequence: 1 })
                .payload_from(sbe_rt::Lazy::new(len, never))
                .map(|_| ());
            assert!(matches!(r, Err(sbe_rt::EncodeError::EncodedLengthOverflow)), "{len}: {r:?}");

            let mut buf = [0u8; 20];
            let r = WideDataEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&WideDataFixedFields { sequence: 1 })
                .payload_with(len, |_dst: &mut [u8]| -> Result<(), sbe_rt::EncodeError> {
                    panic!("the closure of a refused length ran")
                })
                .map(|_| ());
            assert!(matches!(r, Err(sbe_rt::EncodeError::EncodedLengthOverflow)), "{len}: {r:?}");

            let mut buf = [0u8; 20];
            // SAFETY: 20 bytes hold the header and fixed block; the var-data
            // length is still checked against the buffer.
            let r = unsafe { WideDataEncoder::wrap_and_apply_header_unchecked(&mut buf, 0) }
                .fixed(&WideDataFixedFields { sequence: 1 })
                .payload_from(sbe_rt::Lazy::new(len, never))
                .map(|_| ());
            assert!(matches!(r, Err(sbe_rt::EncodeError::EncodedLengthOverflow)), "unchecked {len}: {r:?}");
        }
        let mut buf = [0u8; 20];
        let r = WideDataEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&WideDataFixedFields { sequence: 1 })
            .payload_from(sbe_rt::Lazy::new(usize::MAX, never))
            .map(|_| ());
        assert!(matches!(r, Err(sbe_rt::EncodeError::VarDataTooLong { .. })), "usize::MAX: {r:?}");
        // A length that fits in usize but not in the buffer stays BufferTooShort.
        let mut buf = [0u8; 20];
        let r = WideDataEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&WideDataFixedFields { sequence: 1 })
            .payload_from(sbe_rt::Lazy::new(5, never))
            .map(|_| ());
        assert!(matches!(r, Err(sbe_rt::EncodeError::BufferTooShort { needed: 13, available: 8, .. })), "{r:?}");
        "#,
    );
    Ok(())
}

/// The unchecked tier writes the bytes as given: no ASCII test.
#[test]
fn unchecked_skips_ascii_check() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "vd_src_unchecked",
        &[("note", &note_module()?)],
        r#"
        use note::*;
        let mut buf = [0u8; 64];
        // SAFETY: 64 bytes hold the whole frame (8 + 8 + 3 + 1 + 2 = 22).
        let stage = unsafe { NoteEncoder::wrap_and_apply_header_unchecked(&mut buf, 0) }
            .fixed(&NoteFixedFields { id: 7 })
            .text_from("caf\u{e9}")
            .expect("the unchecked tier does not test ASCII");
        assert_eq!(&buf[16..22], &[5, b'c', b'a', b'f', 0xC3, 0xA9]);
        "#,
    );
    Ok(())
}
