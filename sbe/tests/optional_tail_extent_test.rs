//! Optional fields at the end of the fixed block, outside the proven extent.
//!
//! `try_decode` and group access prove only the extent of the required
//! fields, so a valid older frame, or a group whose wire `blockLength` stops
//! early, may end before an optional enum, set or composite. Every getter of
//! such a field must read it as absent and never read past the block: past the
//! last entry that is past the caller's slice.
//!
//! Each frame is decoded twice, from the front of a larger buffer with two
//! different fills after it. Any read past the frame shows up as a difference
//! between the two runs, on top of the per-field expectations. The same sweep
//! runs under Miri on exact-length buffers in `sbe/miri-fixtures`.
#![allow(clippy::all, clippy::pedantic, clippy::restriction, clippy::nursery)]
use std::error::Error;

mod common;
use common::{Paths, compile_and_run, generate_domain_with, generate_inline};
use ergo_sbe::{ConversionSelector, DomainVarData, GenerationConfig};

/// Generates the fixture as module `optional_tail_<level>` and runs `body`
/// after the shared constants, helpers and checks in [`PRELUDE`].
fn run(level: &str, body: &str) -> Result<(), Box<dyn Error>> {
    let module = format!("optional_tail_{level}");
    let schema = Paths::sbe_dir().join("tests/fixtures/schemas/optional-tail-extent.xml");
    let (_schema, source) = generate_domain_with(&schema, &module, |c| {
        c.with_null_as_option(ConversionSelector::named_type("Wide"))
            .with_domain_objects(DomainVarData::Bytes)
            .with_validate(true)
    });
    compile_and_run(&module, &source, &format!("{PRELUDE}{body}"));
    Ok(())
}

const PRELUDE: &str = r###"
        // a, side, wide, flag, flags, pair, later: every field present.
        const IMAGE: [u8; 18] = [
            0x0D, 0x0C, 0x0B, 0x0A, // a
            2,                      // side: Sell
            0x01, 0x02,             // wide: Hi (513)
            1,                      // flag: T
            3,                      // flags: a | b
            7, 0, 0, 0, 0xFB, 0xFF, 0xFF, 0xFF, // pair: lo 7, hi -5
            1,                      // later: Buy (sinceVersion 1)
        ];
        // The encoder's null image for `pair`: zeros, then `hi`'s i32::MIN.
        const PAIR_NULL: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 0x80];
        const V0_BLOCK: usize = 17;
        // 0x01 bytes decode as a valid value of every field (Buy, Mid, T, {a}
        // and a pair), so an over-read gives a plausible wrong answer.
        const FILLS: [u8; 2] = [0x01, 0xA5];

        fn hdr(f: &mut Vec<u8>, block: usize, template: u16, version: u16) {
            for v in [block as u16, template, 77, version] {
                f.extend_from_slice(&v.to_le_bytes());
            }
        }
        fn dim(f: &mut Vec<u8>, block: usize, count: u16) {
            f.extend_from_slice(&(block as u16).to_le_bytes());
            f.extend_from_slice(&count.to_le_bytes());
        }
        fn framed(frame: &[u8], fill: u8) -> Vec<u8> {
            let mut big = frame.to_vec();
            big.extend_from_slice(&[fill; 32]);
            big
        }

        // Every wrong read, reported together by `report!` at the end of the
        // body, so a failing run names every getter that reads past the block.
        let mut bad: Vec<String> = Vec::new();
        macro_rules! expect {
            ($getter:expr, $bl:expr, $got:expr, $want:expr) => {{
                let (got, want) = ($got, $want);
                if got != want {
                    bad.push(format!("{}, block {}: got {:?}, want {:?}", $getter, $bl, got, want));
                }
            }};
        }
        macro_rules! report {
            () => {{
                let getters: std::collections::BTreeSet<&str> =
                    bad.iter().filter_map(|m| m.split(',').next()).collect();
                assert!(
                    bad.is_empty(),
                    "{} wrong reads, getters {getters:?}:\n{}",
                    bad.len(),
                    bad.iter().take(80).cloned().collect::<Vec<_>>().join("\n")
                );
            }};
        }

        // Every getter of one message or entry decoder whose block is `bl`
        // bytes, at acting version `ver`: present when the field's end is
        // inside the block (and the version has it), absent otherwise.
        macro_rules! check {
            ($d:expr, $bl:expr, $ver:expr) => {{
                let d = &$d;
                let bl: usize = $bl;
                let ver: u16 = $ver;
                let has = |end: usize| end <= bl;
                expect!("a", bl, d.a(), 0x0A0B_0C0D);
                let (side, raw_side) = if has(5) { (Side::Sell, 2) } else { (Side::NullVal, Side::NullVal.raw()) };
                expect!("side", bl, d.side(), side);
                expect!("raw_side", bl, d.raw_side(), raw_side);
                let (wide, raw_wide) = if has(7) { (Some(Wide::Hi), 513) } else { (None, Wide::NullVal.raw()) };
                expect!("wide", bl, d.wide(), wide);
                expect!("raw_wide", bl, d.raw_wide(), raw_wide);
                // An absent bool enum reads as null, which `*_bool` refuses.
                let (flag, flag_bool) = if has(8) { (BooleanType::T, Some(true)) } else { (BooleanType::NullVal, None) };
                expect!("flag", bl, d.flag(), flag);
                expect!("flag_bool", bl, d.flag_bool().ok(), flag_bool);
                expect!("flags", bl, d.flags().0, if has(9) { 3 } else { 0 });
                let (lo, hi, image) = if has(17) {
                    (7u32, Some(-5i32), [7, 0, 0, 0, 0xFB, 0xFF, 0xFF, 0xFF])
                } else {
                    (0, None, PAIR_NULL)
                };
                expect!("pair", bl, (d.pair().lo(), d.pair().hi()), (lo, hi));
                expect!("pair_value", bl, d.pair_value().0, image);
                let later = if ver >= 1 && has(18) { Some(Side::Buy) } else { None };
                expect!("later", bl, d.later(), later);
            }};
        }
        // Raw accessors group entries add for sets and composites.
        macro_rules! check_entry_raw {
            ($d:expr, $bl:expr) => {{
                let d = &$d;
                let bl: usize = $bl;
                expect!("raw_flags", bl, d.raw_flags(), if 9 <= bl { 3 } else { 0 });
                let image = if 17 <= bl { [7, 0, 0, 0, 0xFB, 0xFF, 0xFF, 0xFF] } else { PAIR_NULL };
                expect!("raw_pair", bl, d.raw_pair().0, image);
            }};
        }
"###;

#[test]
fn message_optional_tail_fields_read_absent_past_a_short_block() -> Result<(), Box<dyn Error>> {
    run(
        "flat",
        r###"
        // Message level: version-0 frames of a version-1 schema, every block
        // length from the required extent to the version-0 layout.
        for bl in 4..=V0_BLOCK {
            let mut frame = Vec::new();
            hdr(&mut frame, bl, 1, 0);
            frame.extend_from_slice(&IMAGE[..bl]);
            let mut seen = Vec::new();
            for fill in FILLS {
                let big = framed(&frame, fill);
                let dec = FlatDecoder::try_decode(&big[..frame.len()], 0)?;
                check!(dec, bl, 0);
                seen.push(format!(
                    "{dec:?} {:?} {:?}",
                    dec.validate(),
                    FlatDomain::try_from_decoder(dec)
                ));
            }
            // Equal unless a read depends on the bytes past the frame.
            expect!("Debug/validate/DTO", bl, seen[0] == seen[1], true);
        }
        // The current version, every field present.
        let mut frame = Vec::new();
        hdr(&mut frame, 18, 1, 1);
        frame.extend_from_slice(&IMAGE);
        let dec = FlatDecoder::try_decode(&frame, 0)?;
        check!(dec, 18, 1);
        FlatDomain::try_from_decoder(dec)?;
        report!();

        // An absent optional composite reads as the image the encoder writes
        // for one, so decode-absent and encode-null agree.
        let mut nulls = [0xEEu8; 64];
        let mut enc = FlatEncoder::try_wrap_and_apply_header(&mut nulls, 0)?;
        enc.apply_nulls();
        let dec = FlatDecoder::try_decode(&nulls, 0)?;
        assert_eq!(dec.pair_value().0, PAIR_NULL);
        assert_eq!(dec.raw_side(), Side::NullVal.raw());
        assert_eq!(dec.raw_wide(), Wide::NullVal.raw());
    "###,
    )
}

#[test]
fn group_entry_optional_tail_fields_read_absent_past_a_short_block() -> Result<(), Box<dyn Error>> {
    run(
        "group",
        r###"
        // Group entry: a fixed-stride group, two entries, the last one ending
        // the frame, at the older and the current version.
        for (bl, ver) in (4..=V0_BLOCK).flat_map(|bl| [(bl, 0u16), (bl, 1)]) {
            let mut frame = Vec::new();
            hdr(&mut frame, 4, 2, ver);
            frame.extend_from_slice(&IMAGE[..4]);
            dim(&mut frame, bl, 2);
            frame.extend_from_slice(&IMAGE[..bl]);
            frame.extend_from_slice(&IMAGE[..bl]);
            let mut seen = Vec::new();
            for fill in FILLS {
                let big = framed(&frame, fill);
                let dec = GrpDecoder::try_decode(&big[..frame.len()], 0)?;
                let mut n = 0;
                let mut out = String::new();
                // A fixed-stride group yields its entries directly.
                for entry in dec.g()? {
                    check!(entry, bl, ver);
                    check_entry_raw!(entry, bl);
                    out.push_str(&format!("{entry:?} {:?} ", entry.validate()));
                    n += 1;
                }
                assert_eq!(n, 2);
                out.push_str(&format!("{dec:?} {:?} ", dec.validate()));
                out.push_str(&format!("{:?}", GrpDomain::try_from_decoder(dec)));
                seen.push(out);
            }
            expect!(format!("Debug/validate/DTO v{ver}"), bl, seen[0] == seen[1], true);
        }
        report!();
    "###,
    )
}

#[test]
fn nested_entry_optional_tail_fields_read_absent_past_a_short_block() -> Result<(), Box<dyn Error>>
{
    run(
        "nested",
        r###"
        // Nested entry: a group with a nested group (so the outer group has
        // no fixed stride), two entries at each depth, the outer and nested
        // block lengths swept in opposite directions, at the older and the
        // current version.
        for (bl, ver) in (4..=V0_BLOCK).flat_map(|bl| [(bl, 0u16), (bl, 1)]) {
            let nbl = 4 + V0_BLOCK - bl;
            let mut frame = Vec::new();
            hdr(&mut frame, 4, 3, ver);
            frame.extend_from_slice(&IMAGE[..4]);
            dim(&mut frame, bl, 2);
            for _ in 0..2 {
                frame.extend_from_slice(&IMAGE[..bl]);
                dim(&mut frame, nbl, 2);
                frame.extend_from_slice(&IMAGE[..nbl]);
                frame.extend_from_slice(&IMAGE[..nbl]);
            }
            let mut seen = Vec::new();
            for fill in FILLS {
                let big = framed(&frame, fill);
                let dec = NestDecoder::try_decode(&big[..frame.len()], 0)?;
                let mut outer = 0;
                let mut out = String::new();
                for entry in dec.h()? {
                    let entry = entry?;
                    check!(entry, bl, ver);
                    check_entry_raw!(entry, bl);
                    out.push_str(&format!("{entry:?} {:?} ", entry.validate()));
                    let mut inner = 0;
                    for nested in entry.n()? {
                        check!(nested, nbl, ver);
                        check_entry_raw!(nested, nbl);
                        out.push_str(&format!("{nested:?} {:?} ", nested.validate()));
                        inner += 1;
                    }
                    assert_eq!(inner, 2);
                    outer += 1;
                }
                assert_eq!(outer, 2);
                out.push_str(&format!("{dec:?} {:?} ", dec.validate()));
                out.push_str(&format!("{:?}", NestDomain::try_from_decoder(dec)));
                seen.push(out);
            }
            expect!(format!("Debug/validate/DTO v{ver} nested {nbl}"), bl, seen[0] == seen[1], true);
        }
        report!();
    "###,
    )
}

/// Bare `wrap` takes the block length and the version from outside the frame and
/// accepts a block shorter than the version's required fields: only `try_wrap`
/// refuses it. Optional fields, arrays and `sinceVersion` fields past that block
/// are absent, or they would read the group behind it as their own bytes.
#[test]
fn wrap_reads_nothing_past_a_block_shorter_than_its_version() -> Result<(), Box<dyn Error>> {
    let source = generate_inline(
        r#"<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="cut" id="1" version="1" byteOrder="littleEndian">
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
    <composite name="Pair">
      <type name="lo" primitiveType="uint16"/>
      <type name="hi" primitiveType="uint16"/>
    </composite>
    <type name="Numbers" primitiveType="uint16" length="4"/>
    <type name="Code" primitiveType="char" length="4" characterEncoding="US-ASCII"/>
    <enum name="Side" encodingType="uint8"><validValue name="Buy">1</validValue></enum>
    <set name="Marks" encodingType="uint8"><choice name="a">0</choice></set>
  </types>
  <sbe:message name="Cut" id="1">
    <field name="id" id="1" type="uint32"/>
    <field name="note" id="11" type="uint32" presence="optional"/>
    <field name="numbers" id="2" type="Numbers"/>
    <field name="code" id="3" type="Code"/>
    <field name="qty" id="4" type="uint32" sinceVersion="1"/>
    <field name="side" id="5" type="Side" sinceVersion="1"/>
    <field name="marks" id="6" type="Marks" sinceVersion="1"/>
    <field name="pair" id="7" type="Pair" sinceVersion="1"/>
    <field name="late" id="8" type="Numbers" sinceVersion="1"/>
    <group name="rows" id="9" dimensionType="groupSizeEncoding">
      <field name="x" id="10" type="uint16"/>
    </group>
  </sbe:message>
</sbe:messageSchema>"#,
        GenerationConfig::new("cut_block"),
    )?;
    compile_and_run(
        "cut_block",
        &source,
        r#"
        // 0x01 bytes everywhere: the bytes past the block are a valid value of every field.
        let mut buf = [1u8; 64];
        let one = [0x0101u16; 4];
        for version in [0u16, 1] {
            for block in 4..=38usize {
                let has = |since: u16, end: usize| version >= since && end <= block;
                let d = CutDecoder::wrap(&buf, 0, block, version);
                let at = format!("version {version}, block {block}");
                assert_eq!(d.id(), 0x0101_0101, "{at}");
                // Optional, and it ends before a required field.
                assert_eq!(d.note(), has(0, 8).then_some(0x0101_0101), "note, {at}");
                assert_eq!(d.numbers(), if has(0, 16) { one } else { [0; 4] }, "numbers, {at}");
                assert_eq!(d.code(), if has(0, 20) { [1; 4] } else { [0; 4] }, "code, {at}");
                assert_eq!(d.code_as_str()?, if has(0, 20) { "\u{1}\u{1}\u{1}\u{1}" } else { "" }, "code_as_str, {at}");
                assert_eq!(d.qty(), has(1, 24).then_some(0x0101_0101), "qty, {at}");
                assert_eq!(d.side(), has(1, 25).then_some(Side::Buy), "side, {at}");
                assert_eq!(d.raw_side(), has(1, 25).then_some(1), "raw_side, {at}");
                assert_eq!(d.marks().map(|m| m.0), has(1, 26).then_some(1), "marks, {at}");
                assert_eq!(d.pair().map(|p| p.hi()), has(1, 30).then_some(0x0101), "pair, {at}");
                assert_eq!(d.pair_value().map(|p| p.0), has(1, 30).then_some([1; 4]), "pair_value, {at}");
                assert_eq!(d.late(), if has(1, 38) { one } else { [u16::MAX; 4] }, "late, {at}");
            }
        }
        // A frame of the older version, as its writer sends it: 20 bytes, then the group.
        buf[..8].copy_from_slice(&[20, 0, 1, 0, 1, 0, 0, 0]);
        let d = CutDecoder::try_decode(&buf, 0)?;
        assert_eq!((d.numbers(), d.qty(), d.late()), (one, None, [u16::MAX; 4]));
        // The same block under the newer version's number is refused.
        buf[6] = 1;
        assert!(CutDecoder::try_decode(&buf, 0).is_err());
    "#,
    );
    Ok(())
}
