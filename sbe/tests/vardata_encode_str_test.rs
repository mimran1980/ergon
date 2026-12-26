//! Encode-side `<name>_as_str` var-data setters, the write counterpart of
//! the decode-side `<name>_as_str` / `<name>_as_str_unchecked` readers.
//!
//! Emitted at the same two locations as the readers (message-level in
//! `message_encoder.rs`, group-entry in `group_encoder.rs`), gated on the
//! same `characterEncoding`, and both forward into the existing checked byte
//! setter so length/buffer validation lives in one place. Compilation is the
//! assertion for shape; runtime assertions cover the one behavioural
//! difference from the byte setter: ASCII validation.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::compile_and_run;

const XML: &str = r#"<messageSchema package="vdstr" id="1" version="0" byteOrder="littleEndian">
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
    <composite name="varAscii">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="ASCII"/>
    </composite>
    <composite name="varUtf8">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
    </composite>
    <composite name="varBinary">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
  </types>
  <message name="Msg" id="1" blockLength="4">
    <field name="seq" id="1" type="uint32" offset="0"/>
    <group name="legs" id="5" dimensionType="groupSizeEncoding" blockLength="4">
      <field name="qty" id="6" type="uint32" offset="0"/>
      <data name="legTag" id="7" type="varAscii"/>
      <data name="legNote" id="8" type="varUtf8"/>
    </group>
    <data name="tag" id="2" type="varAscii"/>
    <data name="note" id="3" type="varUtf8"/>
    <data name="blob" id="4" type="varBinary"/>
  </message>
</messageSchema>"#;

fn generated_source(module_name: &str) -> Result<String, Box<dyn std::error::Error>> {
    generated_source_from(module_name, XML)
}

fn generated_source_from(
    module_name: &str,
    xml: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    use ergo_sbe::{GenerationConfig, Generator, Schema, SchemaSource, parse};
    let schema = Schema::from_ir(parse(SchemaSource::xml(xml))?);
    let src = Generator::new(GenerationConfig::new(module_name))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("one module")?
        .source
        .clone();
    Ok(src)
}

// A fixed field named `<vd>AsStr` already owns the name the var-data setter
// would claim, at both message and entry level. The setter must stand down,
// as the decode-side reader in `var_data_as_str_methods` does.
const COLLIDING_XML: &str = r#"<messageSchema package="vdstrcollide" id="1" version="0" byteOrder="littleEndian">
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
    <composite name="varAscii">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="ASCII"/>
    </composite>
  </types>
  <message name="Msg" id="1" blockLength="8">
    <field name="seq" id="1" type="uint32" offset="0"/>
    <field name="tagAsStr" id="2" type="uint32" offset="4"/>
    <group name="legs" id="5" dimensionType="groupSizeEncoding" blockLength="8">
      <field name="qty" id="6" type="uint32" offset="0"/>
      <field name="legTagAsStr" id="7" type="uint32" offset="4"/>
      <data name="legTag" id="8" type="varAscii"/>
    </group>
    <data name="tag" id="3" type="varAscii"/>
  </message>
</messageSchema>"#;

#[test]
fn as_str_setters_exist_only_where_text_is_declared() -> Result<(), Box<dyn std::error::Error>> {
    let src = generated_source("vdstr_shape")?;
    // Message level: ASCII and UTF-8 fields get the setter, binary does not.
    assert!(
        src.contains("fn tag_as_str("),
        "ASCII message field missing setter"
    );
    assert!(
        src.contains("fn note_as_str("),
        "UTF-8 message field missing setter"
    );
    assert!(
        !src.contains("fn blob_as_str("),
        "binary var-data must not get a text setter"
    );
    // Group entry: same rule.
    assert!(
        src.contains("fn leg_tag_as_str("),
        "ASCII entry field missing setter"
    );
    assert!(
        src.contains("fn leg_note_as_str("),
        "UTF-8 entry field missing setter"
    );
    Ok(())
}

#[test]
fn ascii_as_str_setter_accepts_ascii_and_rejects_non_ascii()
-> Result<(), Box<dyn std::error::Error>> {
    let src = generated_source("vdstr_ascii")?;
    compile_and_run(
        "vdstr_ascii",
        &src,
        r#"
        // Accepts plain ASCII, message level and group entry both.
        let sized = MsgEncodedLength::new()
            .legs_ragged(1, |g| { g.add()?.leg_tag(3)?.leg_note("wörld".len())?; Ok(()) })?
            .tag(3)?
            .note("héllo".len())?
            .blob(1)?
            .encoded_length_with_header();
        let mut storage = vec![0u8; sized];
        let len = MsgEncoder::wrap_and_apply_header(&mut storage, 0)
            .fixed(&MsgFixedFields { seq: 1 })
            .legs(1, |g| {
                g.add(|mut e| {
                    e.qty(9u32);
                    e.leg_tag_as_str("xyz")?.leg_note_as_str("wörld")
                })?;
                Ok(())
            })?
            .tag_as_str("abc")?
            .note_as_str("héllo")?
            .blob(&[0xFFu8])?
            .encoded_length_with_header();
        assert_eq!(sized, len);
        let buf = &storage[..len];

        let dec = MsgDecoder::try_decode(&buf[..len], 0)?;
        assert_eq!(dec.tag_as_str()?, "abc");
        assert_eq!(dec.note_as_str()?, "héllo");
        assert_eq!(dec.blob()?, &[0xFFu8]);
        let leg = dec.legs()?.next().unwrap()?;
        assert_eq!(leg.leg_tag_as_str()?, "xyz");
        assert_eq!(leg.leg_note_as_str()?, "wörld");

        // Rejects non-ASCII text on the ASCII field at message level. Sized
        // for the call to succeed on bytes; the ASCII check must still
        // reject it before any byte is written.
        let sized2 = MsgEncodedLength::new()
            .legs_ragged(0, |_| Ok(()))?
            .tag("café".len())?
            .note(0)?
            .blob(0)?
            .encoded_length_with_header();
        let mut buf2 = vec![0u8; sized2];
        let err = MsgEncoder::wrap_and_apply_header(&mut buf2, 0)
            .fixed(&MsgFixedFields { seq: 1 })
            .legs(0, |_| Ok(()))?
            .tag_as_str("café")
            .unwrap_err();
        assert!(
            matches!(err, sbe_rt::EncodeError::InvalidAscii { field: "tag" }),
            "expected InvalidAscii for non-ASCII text on an ASCII field, got {err:?}"
        );

        // Rejects non-ASCII text on the ASCII field in a group entry.
        let sized3 = MsgEncodedLength::new()
            .legs_ragged(1, |g| { g.add()?.leg_tag("café".len())?.leg_note(0)?; Ok(()) })?
            .tag(0)?
            .note(0)?
            .blob(0)?
            .encoded_length_with_header();
        let mut buf3 = vec![0u8; sized3];
        let err = MsgEncoder::wrap_and_apply_header(&mut buf3, 0)
            .fixed(&MsgFixedFields { seq: 1 })
            .legs(1, |g| {
                g.add(|mut e| {
                    e.qty(9u32);
                    e.leg_tag_as_str("café")?.leg_note(b"")
                })?;
                Ok(())
            })
            .unwrap_err();
        assert!(
            matches!(err, sbe_rt::EncodeError::InvalidAscii { field: "legTag" }),
            "expected InvalidAscii for non-ASCII text on an ASCII entry field, got {err:?}"
        );
        "#,
    );
    Ok(())
}

#[test]
fn as_str_setter_matches_the_byte_setter_bit_for_bit() -> Result<(), Box<dyn std::error::Error>> {
    // The `_as_str` setter is a thin wrapper over the byte setter: same
    // length/buffer validation, same wire bytes, for any text that would
    // pass both. Encoding through each path from the same source text must
    // produce an identical wire image.
    let src = generated_source("vdstr_match")?;
    compile_and_run(
        "vdstr_match",
        &src,
        r#"
        let text = "identical";
        let sized = MsgEncodedLength::new()
            .legs_ragged(0, |_| Ok(()))?
            .tag(text.len())?
            .note(0)?
            .blob(0)?
            .encoded_length_with_header();

        let mut via_bytes = vec![0u8; sized];
        let len_a = MsgEncoder::wrap_and_apply_header(&mut via_bytes, 0)
            .fixed(&MsgFixedFields { seq: 1 })
            .legs(0, |_| Ok(()))?
            .tag(text.as_bytes())?
            .note(b"")?
            .blob(&[])?
            .encoded_length_with_header();

        let mut via_str = vec![0u8; sized];
        let len_b = MsgEncoder::wrap_and_apply_header(&mut via_str, 0)
            .fixed(&MsgFixedFields { seq: 1 })
            .legs(0, |_| Ok(()))?
            .tag_as_str(text)?
            .note(b"")?
            .blob(&[])?
            .encoded_length_with_header();

        assert_eq!(sized, len_a);
        assert_eq!(len_a, len_b);
        assert_eq!(&via_bytes[..len_a], &via_str[..len_b]);
        "#,
    );
    Ok(())
}

// `characterEncoding` is free text in the SBE spec, not a closed enum: ASCII
// legally spells as `ASCII` or `US-ASCII`, UTF-8 as `UTF-8` or `UTF8`, both
// case-insensitively. Message decode, group-entry decode, and message/entry
// encode must all recognise every spelling the same way: a schema using
// `US-ASCII` (as `samples/cluster-rfq`'s real schema does) or `UTF8` must not
// silently lose the `_as_str` accessor at some locations while keeping it at
// others.
const SPELLING_VARIANTS_XML: &str = r#"<messageSchema package="vdstrspell" id="1" version="0" byteOrder="littleEndian">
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
    <composite name="varUsAscii">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="US-ASCII"/>
    </composite>
    <composite name="varUtf8NoHyphen">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF8"/>
    </composite>
  </types>
  <message name="Msg" id="1" blockLength="4">
    <field name="seq" id="1" type="uint32" offset="0"/>
    <group name="legs" id="5" dimensionType="groupSizeEncoding" blockLength="4">
      <field name="qty" id="6" type="uint32" offset="0"/>
      <data name="legTag" id="7" type="varUsAscii"/>
    </group>
    <data name="note" id="2" type="varUtf8NoHyphen"/>
  </message>
</messageSchema>"#;

#[test]
fn as_str_setter_recognises_every_character_encoding_spelling()
-> Result<(), Box<dyn std::error::Error>> {
    let src = generated_source_from("vdstr_spell", SPELLING_VARIANTS_XML)?;
    // Decode side: message-level `note` (UTF8, no hyphen) and group-entry
    // `legTag` (US-ASCII) both get the reader.
    assert!(
        src.contains("fn note_as_str("),
        "UTF8 (no hyphen) message field missing decode _as_str, got source:\n{src}"
    );
    assert!(
        src.contains("fn leg_tag_as_str("),
        "US-ASCII entry field missing decode _as_str, got source:\n{src}"
    );
    // Encode side: the same two fields get the `&str`-taking setter too; the
    // `fn note_as_str(`/`fn leg_tag_as_str(` count above already includes it
    // (one per decode lane plus the encoder); the compile-and-run round-trip
    // below is the precise proof, calling both as `_as_str(&str) -> Result<_,
    // EncodeError>`.

    compile_and_run(
        "vdstr_spell",
        &src,
        r#"
        let sized = MsgEncodedLength::new()
            .legs_ragged(1, |g| { g.add()?.leg_tag(3)?; Ok(()) })?
            .note("héllo".len())?
            .encoded_length_with_header();
        let mut storage = vec![0u8; sized];
        let len = MsgEncoder::wrap_and_apply_header(&mut storage, 0)
            .fixed(&MsgFixedFields { seq: 1 })
            .legs(1, |g| {
                g.add(|mut e| {
                    e.qty(9u32);
                    e.leg_tag_as_str("xyz")
                })?;
                Ok(())
            })?
            .note_as_str("héllo")?
            .encoded_length_with_header();
        assert_eq!(sized, len);
        let buf = &storage[..len];

        // Base decoder, both lanes.
        let dec = MsgDecoder::try_decode(buf, 0)?;
        assert_eq!(dec.note_as_str()?, "héllo");
        let leg = dec.legs()?.next().unwrap()?;
        assert_eq!(leg.leg_tag_as_str()?, "xyz");

        // Memoized lane.
        let mem = MsgDecoder::try_decode(buf, 0)?.memoized();
        assert_eq!(mem.note_as_str()?, "héllo");

        // Staged chain in wire order: legs, then note.
        let (note, _) = MsgDecoder::try_decode(buf, 0)?
            .into_legs(|e| -> Result<_, sbe_rt::DecodeError> {
                let (tag, complete) = e.into_leg_tag_as_str()?;
                assert_eq!(tag, "xyz");
                Ok(complete)
            })?
            .into_note_as_str()?;
        assert_eq!(note, "héllo");
        "#,
    );
    Ok(())
}

/// `characterEncoding` on the `<data>` element, not on the composite member.
/// It must still produce the `*_as_str` accessors.
#[test]
fn data_element_character_encoding_emits_as_str() -> Result<(), Box<dyn std::error::Error>> {
    const XML: &str = r#"<messageSchema package="vdelem" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="varStringEncoding">
      <type name="length" primitiveType="uint16"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
  </types>
  <message name="M" id="1">
    <data name="note" id="2" type="varStringEncoding" characterEncoding="UTF-8"/>
  </message>
</messageSchema>"#;
    let src = generated_source_from("vdelem", XML)?;
    assert!(
        src.contains("fn note_as_str("),
        "data-element characterEncoding must emit *_as_str, got:\n{src}"
    );
    compile_and_run(
        "vdelem",
        &src,
        r#"
        let len = MEncoder::compute_length_with_header("hi".len());
        let mut storage = [0u8; 32];
        let actual = MEncoder::wrap_and_apply_header(&mut storage[..len], 0)
            .fixed(&MFixedFields {})
            .note_as_str("hi")?
            .encoded_length_with_header();
        assert_eq!(len, actual);
        let dec = MDecoder::try_decode(&storage[..actual], 0)?;
        assert_eq!(dec.note_as_str()?, "hi");
        let (text, _) = MDecoder::try_decode(&storage[..actual], 0)?.into_note_as_str()?;
        assert_eq!(text, "hi");
        "#,
    );
    Ok(())
}

#[test]
fn as_str_setter_stands_down_when_a_sibling_field_already_claims_the_name()
-> Result<(), Box<dyn std::error::Error>> {
    // A group entry has its own fixed field `legTagAsStr` alongside var-data
    // `legTag` (ASCII), the same collision shape the decode-side guard in
    // `var_data_as_str_methods` handles. If the encoder emitted the var-data
    // `_as_str` setter unconditionally, the generated module would carry two
    // `fn leg_tag_as_str` methods on the same entry type and fail to compile.
    // Compilation succeeding is the proof: without the guard, the entry
    // encoder would carry both `fn leg_tag_as_str(&mut self, val: u32)` (the
    // fixed field) and `fn leg_tag_as_str(self, src: &str)` (the var-data
    // setter) on the same type, which rustc rejects as a duplicate
    // definition. `leg_tag_as_str` itself legitimately appears elsewhere too
    // (decoder getters, per-lane accessors), so only the var-data setter's
    // distinctive `&str` signature is checked directly.
    let src = generated_source_from("vdstr_collide", COLLIDING_XML)?;
    assert!(
        !src.contains("fn leg_tag_as_str(self, src: &str)"),
        "the var-data `_as_str` setter must stand down when a fixed field \
         already claims the name, got source:\n{src}"
    );
    compile_and_run(
        "vdstr_collide",
        &src,
        r#"
        let sized = MsgEncodedLength::new()
            .legs_ragged(1, |g| { g.add()?.leg_tag(3)?; Ok(()) })?
            .tag(3)?
            .encoded_length_with_header();
        let mut storage = vec![0u8; sized];
        let len = MsgEncoder::wrap_and_apply_header(&mut storage, 0)
            .fixed(&MsgFixedFields { seq: 1, tag_as_str: 9 })
            .legs(1, |g| {
                g.add(|mut e| {
                    e.qty(9u32);
                    e.leg_tag_as_str(7u32);
                    e.leg_tag(b"xyz")
                })?;
                Ok(())
            })?
            .tag(b"abc")?
            .encoded_length_with_header();
        assert_eq!(sized, len);
        "#,
    );
    Ok(())
}

/// `<field>_as_str` yields to a sibling *tail* of that name, not only a field.
/// Message, group-entry, and nested-entry are separate codegen locations.
/// Encode stages are one tail each, so the first-stage `_as_str` setter still
/// exists beside a later tail of that name.
#[test]
fn as_str_yields_to_a_sibling_tail_at_every_location() -> Result<(), Box<dyn std::error::Error>> {
    const XML: &str = r#"<messageSchema package="vdtail" id="1" version="0" byteOrder="littleEndian">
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
    <composite name="varUtf8">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
    </composite>
  </types>
  <message name="M" id="1">
    <data name="note" id="1" type="varUtf8"/>
    <data name="noteAsStr" id="2" type="varUtf8"/>
  </message>
  <message name="E" id="2">
    <group name="legs" id="1" dimensionType="groupSizeEncoding">
      <group name="cells" id="4" dimensionType="groupSizeEncoding">
        <data name="note" id="5" type="varUtf8"/>
        <data name="noteAsStr" id="6" type="varUtf8"/>
      </group>
      <data name="note" id="2" type="varUtf8"/>
      <data name="noteAsStr" id="3" type="varUtf8"/>
    </group>
  </message>
</messageSchema>"#;
    let src = generated_source_from("vdtail", XML)?;
    compile_and_run(
        "vdtail",
        &src,
        r#"
        // Message: sibling tail owns note_as_str(); the text helper yields.
        // Encode stages differ, so note_as_str(&str) still writes `note`.
        let len = MEncoder::compute_length_with_header(2, 2);
        let mut storage = [0u8; 64];
        let actual = MEncoder::wrap_and_apply_header(&mut storage[..len], 0)
            .fixed(&MFixedFields {})
            .note_as_str("hi")?
            .note_as_str(b"ok")?
            .encoded_length_with_header();
        assert_eq!(len, actual);
        let dec = MDecoder::try_decode(&storage[..actual], 0)?;
        assert_eq!(dec.note()?, b"hi");
        assert_eq!(dec.note_as_str()?, b"ok");
        assert_eq!(dec.note_as_str_as_str()?, "ok");
        unsafe { assert_eq!(dec.note_as_str_unchecked()?, "hi"); }

        // Entry + nested-entry: same yield, compile_and_run is the lock.
        let len = EEncodedLength::new()
            .legs_ragged(1, |b| {
                b.add()?.cells(|c| {
                    c.add()?.note(2)?.note_as_str(2)?;
                    Ok(())
                })?.note(2)?.note_as_str(2)?;
                Ok(())
            })?
            .encoded_length_with_header();
        let mut storage = [0u8; 128];
        let actual = EEncoder::wrap_and_apply_header(&mut storage[..len], 0)
            .fixed(&EFixedFields {})
            .legs(1, |g| {
                g.add(|e| {
                    e.cells(1, |c| {
                        c.add(|n| n.note_as_str("ef")?.note_as_str(b"gh"))?;
                        Ok(())
                    })?
                    .note_as_str("ab")?
                    .note_as_str(b"cd")
                })?;
                Ok(())
            })?
            .encoded_length_with_header();
        assert_eq!(len, actual);
        let dec = EDecoder::try_decode(&storage[..actual], 0)?;
        for leg in dec.legs()? {
            let leg = leg?;
            assert_eq!(leg.note()?, b"ab");
            assert_eq!(leg.note_as_str()?, b"cd");
            unsafe { assert_eq!(leg.note_as_str_unchecked()?, "ab"); }
            for cell in leg.cells()? {
                let cell = cell?;
                assert_eq!(cell.note()?, b"ef");
                assert_eq!(cell.note_as_str()?, b"gh");
                unsafe { assert_eq!(cell.note_as_str_unchecked()?, "ef"); }
            }
        }
        "#,
    );
    Ok(())
}

/// A sibling that takes `*_as_str` must not drop `*_as_str_unchecked`.
#[test]
fn as_str_unchecked_survives_when_as_str_is_taken() -> Result<(), Box<dyn std::error::Error>> {
    const XML: &str = r#"<messageSchema package="vdunchecked" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="varUtf8">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
    </composite>
  </types>
  <message name="M" id="1">
    <field name="noteAsStr" id="1" type="uint32"/>
    <data name="note" id="2" type="varUtf8"/>
  </message>
</messageSchema>"#;
    let src = generated_source_from("vdunchecked", XML)?;
    compile_and_run(
        "vdunchecked",
        &src,
        r#"
        let len = MEncoder::compute_length_with_header(2);
        let mut storage = [0u8; 32];
        let buf = &mut storage[..len];
        let actual = MEncoder::wrap_and_apply_header(buf, 0)
            .fixed(&MFixedFields { note_as_str: 7 })
            .note(b"hi")?
            .encoded_length_with_header();
        assert_eq!(len, actual);
        let dec = MDecoder::try_decode(&storage[..actual], 0)?;
        assert_eq!(dec.note_as_str(), 7);
        assert_eq!(dec.note()?, b"hi");
        unsafe { assert_eq!(dec.note_as_str_unchecked()?, "hi"); }
        "#,
    );
    Ok(())
}

/// A text DTO follows the schema's `characterEncoding`: text that is not ASCII
/// is refused by a US-ASCII field, in a message and in a group entry, and
/// written to a UTF-8 field and to one that declares no encoding.
#[test]
fn a_text_dto_refuses_non_ascii_in_an_ascii_field() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    for (module, var_data, feature) in [
        ("vdstr_dto_string", DomainVarData::Strings, ""),
        #[cfg(feature = "compact_str")]
        (
            "vdstr_dto_compact",
            DomainVarData::CompactStrings,
            "compact_str",
        ),
        #[cfg(feature = "smol_str")]
        ("vdstr_dto_smol", DomainVarData::SmolStrings, "smol_str"),
    ] {
        let config = GenerationConfig::new(module).with_domain_objects(var_data);
        let set = Generator::new(config).generate(&schema)?;
        let src = &set.modules().next().ok_or("one module")?.source;
        let code = r#"
        let good = MsgDomain {
            seq: 1,
            legs: vec![MsgLegsEntryDomain { qty: 2, leg_tag: "leg".into(), leg_note: "né".into() }],
            tag: "tag".into(),
            note: "né".into(),
            blob: "né".into(),
        };
        let mut buf = [0u8; 256];
        let len = good.encode(&mut buf)?;
        assert_eq!(MsgDomain::try_from_slice_with_header(&buf[..len], 0)?, good);
        let mut bad = good.clone();
        bad.tag = "né".into();
        assert_eq!(bad.encode(&mut buf), Err(sbe_rt::EncodeError::InvalidAscii { field: "tag" }));
        let mut bad = good.clone();
        bad.legs[0].leg_tag = "né".into();
        assert_eq!(bad.encode(&mut buf), Err(sbe_rt::EncodeError::InvalidAscii { field: "legTag" }));
        "#;
        if feature.is_empty() {
            compile_and_run(module, src, code);
        } else {
            common::compile_and_run_with_feature(module, src, code, feature);
        }
    }
    Ok(())
}
