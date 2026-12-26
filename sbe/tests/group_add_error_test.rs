//! What a fixed-stride group does when an entry cannot be added.
//!
//! An `_unknown_size` group has no declared count, so nothing but the group's
//! own bookkeeping stops it past the count type's maximum or after an `add`
//! closure that failed. Both must leave a well-formed frame: the entries
//! before the failure, a count that matches them, and the next tail where the
//! last entry ends.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(clippy::nursery)]

mod common;
use common::{compile_and_run, l2_source};
use std::error::Error;

/// Helpers shared by the L2 snippets: a 30-byte head (message block and group
/// header), then 21-byte entries.
const L2_PRELUDE: &str = r#"
        fn fixed() -> L2DepthFixedFields {
            L2DepthFixedFields {
                isn: 7,
                esn: Some(9),
                event_source: EventSource::Replay,
                increment_type: IncrementType::Delta,
            }
        }
        fn entry(i: u64) -> LevelsEntry {
            LevelsEntry {
                level: L2PriceLevel::new(
                    Decimal64U::new(100_000 + i * 7, -2),
                    Decimal64U::new(1_000 + i * 13, -4),
                    if i % 5 == 0 { None } else { Some(i as u16 + 1) },
                    if i % 2 == 0 { Side::Bid } else { Side::Ask },
                ),
            }
        }
        /// The count in the group header (bytes 28..30 of a frame at offset 0).
        fn header_count(buf: &[u8]) -> u16 {
            u16::from_le_bytes([buf[28], buf[29]])
        }
"#;

/// An `_unknown_size` group stops at the count type's maximum with `GroupFull`
/// instead of wrapping its entry counter, even when the buffer holds more.
#[test]
fn unknown_size_group_is_full_at_the_count_maximum() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "add_err_max",
        &l2_source("add_err_max"),
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        const MAX: usize = 65_535;
        // Room for one entry more than the count type can count.
        const FRAME: usize = 30 + (MAX + 1) * 21 + 64;
        let e = entry(1);
        let mut buf = vec![0u8; FRAME];
        let stage = L2DepthEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed())
            .levels_unknown_size(|g| {
                for _ in 0..MAX {
                    g.add_struct(&e)?;
                }
                assert_eq!(g.written(), 65_535);
                let over = g.add_struct(&e);
                assert!(
                    matches!(over, Err(sbe_rt::EncodeError::GroupFull { declared: 65_535, attempted: 65_536 })),
                    "the 65,536th entry: {over:?}"
                );
                assert_eq!(g.written(), 65_535, "a refused entry is not counted");
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(stage.encoded_length_with_header(), 30 + MAX * 21);
        assert_eq!(header_count(&buf), 65_535);
        "#
        ),
    );
    Ok(())
}

/// An `add` closure that fails ends its group: a caller that swallows the
/// error cannot add more entries after the hole, so an `_unknown_size` frame
/// holds the entries before the failure, counted correctly, and nothing else.
#[test]
fn failed_add_ends_the_group_and_leaves_a_well_formed_frame() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "add_err_unknown",
        &l2_source("add_err_unknown"),
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        let mut buf = [0xAAu8; 450];
        let stage = L2DepthEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed())
            .levels_unknown_size(|g| {
                g.add_struct(&entry(0))?;
                let failed = g.add(|_e| Err::<(), _>(sbe_rt::EncodeError::EncodedLengthOverflow));
                assert!(matches!(failed, Err(sbe_rt::EncodeError::EncodedLengthOverflow)));
                // The error is swallowed; the group takes no entry after the hole.
                assert!(g.add_struct(&entry(2)).is_err(), "an entry after a failed one was accepted");
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(stage.encoded_length_with_header(), 30 + 21);
        assert_eq!(header_count(&buf), 1, "only the entry before the failure is counted");

        let mut good = [0xAAu8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut good, 0).fixed(&fixed())
            .levels_unknown_size(|g| g.add_struct(&entry(0)))?;
        assert_eq!(&buf[..51], &good[..51], "the first entry is intact");
        "#
        ),
    );
    Ok(())
}

/// A group whose entries are zero bytes wide: no region length can end it, so
/// a failed entry must end it some other way.
const EMPTY_ENTRY_XML: &str = r#"<messageSchema package="empty_entry" id="42" version="0" byteOrder="littleEndian">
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
  <message name="Tally" id="1">
    <field name="id" id="1" type="uint8"/>
    <group name="marks" id="2" dimensionType="groupSizeEncoding"/>
  </message>
</messageSchema>"#;

/// A failed entry ends a group of zero-width entries too: a swallowed error
/// leaves no way to add another, through `add`, `add_checked` or `start_entry`,
/// so a counted group ends in `GroupCountMismatch` and an `_unknown_size`
/// group counts only the entries before the failure.
#[test]
fn failed_add_ends_a_group_of_zero_width_entries() -> Result<(), Box<dyn Error>> {
    let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(
        EMPTY_ENTRY_XML,
    ))?);
    let src = ergo_sbe::Generator::new(ergo_sbe::GenerationConfig::new("add_err_zero"))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    compile_and_run(
        "add_err_zero",
        &src,
        r#"
        let fail = || Err::<(), _>(sbe_rt::EncodeError::EncodedLengthOverflow);
        let mut buf = [0xAAu8; 32];
        let r = TallyEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&TallyFixedFields { id: 1 })
            .marks(1, |g| {
                assert!(g.add(|_e| fail()).is_err());
                assert!(g.add(|_e| Ok::<(), sbe_rt::EncodeError>(())).is_err(), "add after a failed add");
                assert!(g.start_entry().is_err(), "start_entry after a failed add");
                Ok::<(), sbe_rt::EncodeError>(())
            })
            .map(|_| ());
        assert!(
            matches!(r, Err(sbe_rt::EncodeError::GroupCountMismatch { declared: 1, actual: 0 })),
            "{r:?}"
        );

        let mut buf = [0xAAu8; 32];
        TallyEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&TallyFixedFields { id: 1 })
            .marks_unknown_size(|g| {
                g.add(|_e| Ok::<(), sbe_rt::EncodeError>(()))?;
                assert!(g.add(|_e| fail()).is_err());
                assert!(g.add(|_e| Ok::<(), sbe_rt::EncodeError>(())).is_err(), "add after a failed add");
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(u16::from_le_bytes([buf[11], buf[12]]), 1, "only the entry before the failure");
        "#,
    );
    Ok(())
}

/// A standalone group of zero-width entries wrapped past the end of its buffer
/// takes no entry: every entry path is `BufferTooShort`, as for a group whose
/// entries have bytes.
#[test]
fn standalone_zero_width_group_refuses_an_offset_past_the_buffer() -> Result<(), Box<dyn Error>> {
    let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(
        EMPTY_ENTRY_XML,
    ))?);
    let src = ergo_sbe::Generator::new(ergo_sbe::GenerationConfig::new("add_err_past"))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    compile_and_run(
        "add_err_past",
        &src,
        r#"
        fn short<T: std::fmt::Debug>(r: Result<T, sbe_rt::EncodeError>, path: &str) {
            assert!(
                matches!(r, Err(sbe_rt::EncodeError::BufferTooShort { needed: 0, available: 0, .. })),
                "{path}: {r:?}"
            );
        }
        let mut buf = [0u8; 4];
        let past = buf.len() + 1;
        short(MarksEncoder::wrap(&mut buf, past, 1).add(|_e| Ok::<(), sbe_rt::EncodeError>(())), "add");
        short(MarksEncoder::wrap(&mut buf, past, 1).add_checked(|e| Ok(e.complete())), "add_checked");
        short(MarksEncoder::wrap(&mut buf, past, 1).start_entry().map(|_| ()), "start_entry");
        short(MarksEncoder::wrap(&mut buf, past, 1).add_struct(&MarksEntry {}), "add_struct");
        short(MarksEncoder::wrap(&mut buf, past, 1).bulk_add(&[MarksEntry {}]), "bulk_add");
        // At the end of the buffer the group is in bounds and takes its entry.
        let end = buf.len();
        assert!(MarksEncoder::wrap(&mut buf, end, 1).add_struct(&MarksEntry {}).is_ok());
        "#,
    );
    Ok(())
}

/// Safe code cannot name or build the unchecked tier: a checked encoder does not
/// have the `false` type, and a group encoder's fields are private.
#[test]
fn unchecked_tier_cannot_be_built_in_safe_code() -> Result<(), Box<dyn Error>> {
    let src = l2_source("add_err_cf");
    common::compile_fails_with_diagnostics(
        "add_err_cf_enc",
        &src,
        r#"
        let mut buf = [0u8; 64];
        // ILLEGAL: the safe constructor returns the checked tier.
        let _e: L2DepthEncoder<'_, sbe_rt::HeaderPresent, sbe_rt::FieldsUnfixed, false> =
            L2DepthEncoder::wrap_and_apply_header(&mut buf, 0);
    "#,
        &["mismatched types"],
    );
    common::compile_fails_with_diagnostics(
        "add_err_cf_grp",
        &src,
        r#"
        // ILLEGAL: the group's region, count and tier cannot be set from outside.
        let _g = LevelsEncoder::<sbe_rt::Attached, false> {
            region: &mut [],
            room: 0,
            spare: 0,
            start: 0,
            count: 0,
            _c: core::marker::PhantomData,
        };
    "#,
        &["E0451", "are private"],
    );
    Ok(())
}

/// With a declared count, a failed entry that the caller swallows still ends
/// in `GroupCountMismatch`, never a frame with a hole in it.
#[test]
fn failed_add_in_a_counted_group_is_a_count_mismatch() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "add_err_counted",
        &l2_source("add_err_counted"),
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        let mut buf = [0xAAu8; 450];
        let r = L2DepthEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed())
            .levels(3, |g| {
                g.add_struct(&entry(0))?;
                let _ = g.add(|_e| Err::<(), _>(sbe_rt::EncodeError::EncodedLengthOverflow));
                let _ = g.add_struct(&entry(2));
                Ok::<(), sbe_rt::EncodeError>(())
            });
        match r {
            Err(sbe_rt::EncodeError::GroupCountMismatch { declared: 3, actual }) => assert!(actual < 3),
            other => panic!("expected GroupCountMismatch, got {:?}", other.map(|_| ())),
        }
        "#
        ),
    );
    Ok(())
}
