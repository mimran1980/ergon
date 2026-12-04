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
use common::{Paths, compile_and_run, generate_domain_with};
use ergo_sbe::{ConversionSelector, DomainVarData};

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
