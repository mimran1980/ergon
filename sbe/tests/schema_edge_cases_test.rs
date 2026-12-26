//! Structural tests for upstream schema edge cases (Items 1 & 2 of).
//!
//! For each upstream test schema we:
//! 1. Parse the XML via `generate()`
//! 2. Verify the generated Rust is syntactically valid (`assert_source_ok`)
//! 3. Check that expected types (decoders, encoders, enums, composites) exist
//!
//! Schemas that require Java-generated binary fixtures document the requirement.
//! These are structural checks: the parser and codegen must produce valid Rust
//! from each edge-case input.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::{Paths, assert_source_ok, compile_and_run, generate};
use std::path::PathBuf;

fn assert_tool_schema(name: &str, filename: &str, expected: &[&str]) {
    let (_schema, src) = generate(&Paths::sbe_tool_test_resource(filename), name);
    assert_source_ok(&src, expected);
}

/// Schema extension (version 2): Car with `uuid`, `cupHolderCount`, `mpg (sinceVersion=2)`.
#[test]
fn extension_schema_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "ext",
        "example-extension-schema.xml",
        &[
            "CarDecoder",
            "CarEncoder",
            "Engine",
            "Booster",
            "OptionalExtras",
            "Model",
            "BooleanType",
            "FuelFiguresDecoder",
            "FuelFiguresEntryDecoder",
            "PerformanceFiguresDecoder",
            "PerformanceFiguresEntryDecoder",
            "AccelerationDecoder",
            "AccelerationEntryDecoder",
            "GroupSizeEncoding",
            "VarStringEncoding",
            "VarAsciiEncoding",
            "VarDataEncoding",
        ],
    );

    Ok(())
}

/// Null semantics: optional enum fields, optional enum encoding, optional composite.
#[test]
fn optional_enum_nullify_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "oen",
        "optional_enum_nullify.xml",
        &[
            "OptionalEnumNullifyDecoder",
            "OptionalEnumNullifyEncoder",
            "EnumType",
            "OptionalEncodingEnumType",
            "OptionalComposite",
        ],
    );

    Ok(())
}

/// Since-version filtering: types, fields, groups, composites, enums, sets with sinceVersion.
/// Note: plain <type name="TypeSince0" .../> definitions don't generate
/// standalone structs (they are inlined).  Only composites, enums, and sets
/// produce named types.
#[test]
fn since_version_filter_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "since_dep",
        "since-version-filter-schema.xml",
        &[
            "MessageSince0Decoder",
            "MessageSince0Encoder",
            "MessageSince4Decoder",
            "MessageSince4Encoder",
            "MessageSince5Decoder",
            "MessageSince5Encoder",
            "MessageWithSinceDecoder",
            "MessageWithSinceEncoder",
            "CompositeSince0",
            "CompositeSince4",
            "CompositeSince5",
            "CompositeWithSinceFields",
            "EnumSince0",
            "EnumSince4",
            "EnumSince5",
            "EnumWithSinceValues",
            "SetSince0",
            "SetSince4",
            "SetSince5",
            "SetWithSinceChoices",
            "GroupSizeEncoding",
            "VarStringEncoding",
        ],
    );

    Ok(())
}

/// Issue 895: optional float/double with NaN-as-null semantics.
#[test]
fn issue_895_optional_float_double_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "issue895",
        "issue895.xml",
        &["Issue895Decoder", "Issue895Encoder"],
    );

    Ok(())
}

/// Issue 972: optional composite with versioned fields.
#[test]
fn issue_972_optional_composite_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "issue972",
        "issue972.xml",
        &["Issue972Decoder", "Issue972Encoder", "NewComposite"],
    );

    Ok(())
}

/// Composite elements: enum, set, and nested composite inside a composite.
/// Note: inline enum/set/composite types (`EnumOne`, `SetOne`, Inner) are
/// embedded in the Outer composite and don't generate standalone structs.
#[test]
fn composite_elements_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "comp_el",
        "composite-elements-schema.xml",
        &["struct Outer", "MsgDecoder", "MsgEncoder"],
    );

    Ok(())
}

/// Explicit field offsets in composites and messages.
#[test]
fn composite_offsets_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "comp_off",
        "composite-offsets-schema.xml",
        &[
            "TestMessage1Decoder",
            "TestMessage1Encoder",
            "TestMessage2Decoder",
            "TestMessage2Encoder",
            "TestComposite",
        ],
    );

    Ok(())
}

/// Basic repeating group with custom dimensionType.
#[test]
fn basic_group_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "basic_grp",
        "basic-group-schema.xml",
        &[
            "TestMessage1Decoder",
            "TestMessage1Encoder",
            "GroupSizeEncoding",
        ],
    );

    Ok(())
}

/// Flat group slices use one checked destination region and preserve entry order.
#[test]
fn basic_group_bulk_add_encodes_and_checks_boundaries() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(
        &Paths::sbe_tool_test_resource("basic-group-schema.xml"),
        "basic_group_bulk",
    );
    compile_and_run(
        "basic_group_bulk",
        &src,
        r#"
        let first = EntriesEntry {
            tag_group1: {
                let mut symbol = [0u8; 20];
                symbol[..3].copy_from_slice(b"ABC");
                symbol
            },
            tag_group2: 101,
        };
        let second = EntriesEntry {
            tag_group1: {
                let mut symbol = [0u8; 20];
                symbol[..3].copy_from_slice(b"XYZ");
                symbol
            },
            tag_group2: -202,
        };
        let entries = [first.clone(), second.clone()];

        let mut buf = [0u8; 128];
        let len = TestMessage1Encoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
            .fixed(&TestMessage1FixedFields { tag1: 0 })
            .entries(2, |group| group.bulk_add(&entries))?
            .encoded_length_with_header();
        let mut decoded = TestMessage1Decoder::try_from(&buf[..len])?.entries()?;
        let row = decoded.next().unwrap();
        assert_eq!(row.tag_group1(), first.tag_group1);
        assert_eq!(row.tag_group2(), first.tag_group2);
        let row = decoded.next().unwrap();
        assert_eq!(row.tag_group1(), second.tag_group1);
        assert_eq!(row.tag_group2(), second.tag_group2);
        assert!(decoded.next().is_none());

        let mut full_buf = [0u8; 128];
        let len = TestMessage1Encoder::try_wrap_and_apply_header(&mut full_buf, 0).unwrap()
            .fixed(&TestMessage1FixedFields { tag1: 0 })
            .entries(1, |group| {
                let err = group.bulk_add(&entries).unwrap_err();
                assert!(matches!(
                    err,
                    sbe_rt::EncodeError::GroupFull {
                        declared: 1,
                        attempted: 2,
                    }
                ));
                group.bulk_add(&entries[..1])
            })?
            .encoded_length_with_header();
        assert_eq!(
            TestMessage1Decoder::try_from(&full_buf[..len])?
                .entries()?
                .count(),
            1
        );

        let mut short_buf = [0u8; 54];
        let err = TestMessage1Encoder::try_wrap_and_apply_header(&mut short_buf, 0).unwrap()
            .fixed(&TestMessage1FixedFields { tag1: 0 })
            .entries(1, |group| group.bulk_add(&entries[..1]))
            .unwrap_err();
        assert!(matches!(
            err,
            sbe_rt::EncodeError::BufferTooShort {
                needed: 28,
                available: 27,
                ..
            }
        ));

        let mut empty_buf = [0u8; 32];
        let len = TestMessage1Encoder::try_wrap_and_apply_header(&mut empty_buf, 0).unwrap()
            .fixed(&TestMessage1FixedFields { tag1: 0 })
            .entries(0, |group| group.bulk_add(&[]))?
            .encoded_length_with_header();
        assert_eq!(len, 27);
        "#,
    );

    Ok(())
}

/// Zero-width fixed entries carry count but no entry bytes; bulk encode must not panic.
#[test]
fn zero_block_group_bulk_add_records_count_without_chunks_panic()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(
        &Paths::sbe_tool_test_resource("zero-block-group-schema.xml"),
        "zero_block_group_bulk",
    );
    compile_and_run(
        "zero_block_group_bulk",
        &src,
        r#"
        let entries = [EntriesEntry {}, EntriesEntry {}, EntriesEntry {}];
        let mut buf = [0u8; 12];
        let len = ZeroBlockMessageEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
            .fixed(&ZeroBlockMessageFixedFields {})
            .entries(3, |group| group.bulk_add(&entries))?
            .encoded_length_with_header();
        assert_eq!(len, 12);

        let decoded = ZeroBlockMessageDecoder::try_from(&buf[..len])?.entries()?;
        assert_eq!(decoded.count(), 3);
        "#,
    );

    Ok(())
}

/// Triply-nested repeating groups.
#[test]
fn nested_group_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "nested_grp",
        "nested-group-schema.xml",
        &["TopDecoder", "TopEncoder", "GroupSizeEncoding"],
    );

    Ok(())
}

/// Groups that contain var-data fields (single, multiple, nested).
#[test]
fn group_with_data_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "grp_data",
        "group-with-data-schema.xml",
        &[
            "TestMessage1Decoder",
            "TestMessage1Encoder",
            "TestMessage2Decoder",
            "TestMessage2Encoder",
            "TestMessage3Decoder",
            "TestMessage3Encoder",
            "TestMessage4Decoder",
            "TestMessage4Encoder",
            "VarDataEncoding",
            "GroupSizeEncoding",
        ],
    );

    Ok(())
}

/// Message with embedded length/count (group dimension inside composite) and var data.
#[test]
fn embedded_length_and_count_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "emb_len",
        "embedded-length-and-count-schema.xml",
        &[
            "Message1Decoder",
            "Message1Encoder",
            "Message2Decoder",
            "Message2Encoder",
            "GroupSizeEncoding",
            "VarDataEncoding",
        ],
    );

    Ok(())
}

/// Group with constant fields inside and outside messages.
/// Note: `PrimitiveConst` and `StrConst` are simple type aliases;
/// they don't generate standalone structs.
#[test]
fn group_with_constant_fields_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "const_flds",
        "group-with-constant-fields.xml",
        &[
            "ConstantsGaloreDecoder",
            "ConstantsGaloreEncoder",
            "CompositeWithConst",
            "GroupSizeEncoding",
        ],
    );

    Ok(())
}

/// Value-ref schemas: constant enum valueRef and constant type valueRef.
#[test]
fn value_ref_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "val_ref",
        "value-ref-schema.xml",
        &[
            "MsgOneDecoder",
            "MsgOneEncoder",
            "MsgTwoDecoder",
            "MsgTwoEncoder",
            "MsgThreeDecoder",
            "MsgThreeEncoder",
            "MsgFourDecoder",
            "MsgFourEncoder",
            "MsgFiveDecoder",
            "MsgFiveEncoder",
            "TimeUnit",
            "UTCTimestampNanos",
        ],
    );

    Ok(())
}

/// Basic minimal schema (single uint32 field, no groups/var-data).
#[test]
fn basic_schema_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "basic",
        "basic-schema.xml",
        &["TestMessage50001Decoder", "TestMessage50001Encoder"],
    );

    Ok(())
}

/// Types schema with various primitive types.
#[test]
fn basic_types_schema_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "basic_types",
        "basic-types-schema.xml",
        &[
            "Message1Decoder",
            "Message1Encoder",
            "Message1WithOffsetsDecoder",
            "Message1WithOffsetsEncoder",
        ],
    );

    Ok(())
}

/// Block-length test schema with explicit blockLength on messages.
#[test]
fn block_length_schema_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "bl_len",
        "block-length-schema.xml",
        &[
            "Message1Decoder",
            "Message1Encoder",
            "Message2Decoder",
            "Message2Encoder",
            "Message3Decoder",
            "Message3Encoder",
            "Message4Decoder",
            "Message4Encoder",
        ],
    );

    Ok(())
}

/// UTF-16 var-data encoding: verify schema parses and generates valid Rust.
/// The generated code currently hardcodes `core::str::from_utf8` for var-data
/// accessors, so UTF-16 decoding will fail at runtime. This test asserts the
/// structural gap: valid schema, valid Rust output, no UTF-16-specific method.
#[test]
fn utf16_encoding_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "utf16",
        "utf16-test-schema.xml",
        &[
            "Utf16MessageDecoder",
            "Utf16MessageEncoder",
            "VarDataEncoding",
            "AsciiDataEncoding",
        ],
    );

    Ok(())
}

/// Unit attribute: verify schema with `unit` on types parses successfully.
/// The `unit` attribute is currently NOT stored in the IR or emitted into
/// generated `field_meta`. This test asserts the schema parses and produces
/// valid Rust despite the gap. The generated code should include
/// `FIELD_MIN` / `FIELD_MAX` constants for types with `minValue`/`maxValue`.
#[test]
fn unit_attribute_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "unit_attr",
        "unit-attribute-test-schema.xml",
        &[
            "TradeMessageDecoder",
            "TradeMessageEncoder",
            "PRICE_MIN",
            "PRICE_MAX",
            "QUANTITY_MIN",
            "QUANTITY_MAX",
            "PERCENTAGE_MIN",
            "PERCENTAGE_MAX",
        ],
    );

    Ok(())
}

/// Decode older group-entry layouts using the acting block length carried in
/// the wire dimension header, rather than the latest compiled entry size.
#[test]
fn group_extension_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(
        &Paths::sbe_tool_test_resource("group-extension-test-schema.xml"),
        "grp_ext",
    );
    assert_source_ok(
        &src,
        &[
            "GroupExtensionMessageDecoder",
            "GroupExtensionMessageEncoder",
            "EntriesDecoder",
            "EntriesEntryDecoder",
            "ENTRY_BLOCK_LENGTH",
        ],
    );
    compile_and_run(
        "grp_ext",
        &src,
        r#"
        fn append_u16(buf: &mut Vec<u8>, value: u16) {
            buf.extend_from_slice(&value.to_le_bytes());
        }
        fn append_u32(buf: &mut Vec<u8>, value: u32) {
            buf.extend_from_slice(&value.to_le_bytes());
        }
        fn append_u64(buf: &mut Vec<u8>, value: u64) {
            buf.extend_from_slice(&value.to_le_bytes());
        }

        // Version 0: group entries contain only price + volume (12 bytes).
        let mut v0 = Vec::new();
        append_u16(&mut v0, 4);   // root blockLength
        append_u16(&mut v0, 1);   // templateId
        append_u16(&mut v0, 303); // schemaId
        append_u16(&mut v0, 0);   // acting version
        append_u32(&mut v0, 77);  // seqNum
        append_u16(&mut v0, 12);  // acting entry blockLength
        append_u16(&mut v0, 2);   // count
        append_u64(&mut v0, 101);
        append_u32(&mut v0, 11);
        append_u64(&mut v0, 202);
        append_u32(&mut v0, 22);

        let decoded = GroupExtensionMessageDecoder::try_from(v0.as_slice())?;
        assert_eq!(decoded.seq_num(), 77);
        let rows: Vec<_> = decoded.entries()?.collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].price(), 101);
        assert_eq!(rows[0].volume(), 11);
        assert_eq!(rows[0].counterparty_id(), None);
        assert_eq!(rows[0].flags(), None);
        assert_eq!(rows[1].price(), 202);
        assert_eq!(rows[1].volume(), 22);

        // Version 1: counterpartyId is present; flags is not. Two entries
        // prove that iteration advances by wire blockLength=20, not latest=21.
        let mut v1 = Vec::new();
        append_u16(&mut v1, 4);
        append_u16(&mut v1, 1);
        append_u16(&mut v1, 303);
        append_u16(&mut v1, 1);
        append_u32(&mut v1, 88);
        append_u16(&mut v1, 20);
        append_u16(&mut v1, 2);
        append_u64(&mut v1, 303);
        append_u32(&mut v1, 33);
        append_u64(&mut v1, 3003);
        append_u64(&mut v1, 404);
        append_u32(&mut v1, 44);
        append_u64(&mut v1, 4004);

        let decoded = GroupExtensionMessageDecoder::try_from(v1.as_slice())?;
        let rows: Vec<_> = decoded.entries()?.collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].price(), 303);
        assert_eq!(rows[0].volume(), 33);
        assert_eq!(rows[0].counterparty_id(), Some(3003));
        assert_eq!(rows[0].flags(), None);
        assert_eq!(rows[1].price(), 404);
        assert_eq!(rows[1].volume(), 44);
        assert_eq!(rows[1].counterparty_id(), Some(4004));
        assert_eq!(rows[1].flags(), None);
        "#,
    );

    Ok(())
}

#[test]
fn versioned_group_non_scalar_fields_do_not_read_past_older_entry_blocks()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(
        &Paths::sbe_tool_test_resource("group-versioned-types-schema.xml"),
        "grp_versioned_types",
    );
    compile_and_run(
        "grp_versioned_types",
        &src,
        r#"
        // Version-0 frame decoded by the version-1 schema. The entry block
        // contains only `base`; all sinceVersion=1 members are absent.
        let wire = [
            0, 0,       // root blockLength
            1, 0,       // templateId
            48, 1,      // schemaId 304
            0, 0,       // acting version
            1, 0,       // entry blockLength
            2, 0,       // count
            7, 9,       // two version-0 entries
        ];
        let decoded = VersionedGroupMessageDecoder::try_from(wire.as_slice())?;
        let rows: Vec<_> = decoded.entries()?.collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].base(), 7);
        assert_eq!(rows[1].base(), 9);
        for row in rows {
            assert_eq!(row.later_array(), [u16::MAX; 2]);
            assert!(row.later_composite().is_none());
            assert_eq!(row.later_composite_value(), None);
            assert_eq!(row.raw_later_composite(), None);
            assert_eq!(row.later_enum(), None);
            assert_eq!(row.raw_later_enum(), None);
            assert_eq!(row.later_set(), None);
            assert_eq!(row.raw_later_set(), None);
            assert_eq!(row.later_bool(), None);
            assert_eq!(row.raw_later_bool(), None);
            assert_eq!(row.later_bool_bool().unwrap(), None);
        }

        // Acting version 1 declares laterArray..laterBool required, so a v1
        // frame whose entry block cannot hold them is malformed. Each short
        // block below would previously have yielded an entry whose required
        // getter silently reported absence; the trust boundary now refuses the
        // frame. Every case keeps a second entry present, so a weaker check
        // could read across the boundary without leaving the supplied slice.
        for (entry_block_length, _missing) in [
            (7u16, "laterEnum at offset 7"),
            (8, "laterSet at offset 8"),
            (9, "laterBool at offset 9"),
        ] {
            let mut wire = vec![
                0, 0,       // root blockLength
                1, 0,       // templateId
                48, 1,      // schemaId 304
                1, 0,       // acting version
            ];
            wire.extend_from_slice(&entry_block_length.to_le_bytes());
            wire.extend_from_slice(&2u16.to_le_bytes()); // count
            wire.extend(std::iter::repeat(1u8).take(usize::from(entry_block_length) * 2));

            let decoded = VersionedGroupMessageDecoder::try_from(wire.as_slice())?;
            let Err(_) = decoded.entries() else {
                panic!("blockLength {entry_block_length} cannot hold version-1 required fields");
            };
        }

        // The optional field at offset 10 is *not* part of the required
        // extent, so a ten-byte v1 entry block is well formed.
        let opt_short = [
            0, 0,       // root blockLength
            1, 0,       // templateId
            48, 1,      // schemaId 304
            1, 0,       // acting version
            10, 0,      // entry blockLength
            2, 0,       // count
            7,          // first base
            0x22, 0x11, 0x44, 0x33,
            0x66, 0x55,
            1,          // first enum
            1,          // first set
            1,          // first bool (BooleanType::T)
            0xDD, 0xCC, 0xBB, 0xAA, // second entry data
            9,          // second base
            0, 0, 0, 0,
            0, 0,
            0,
            0,
            0,
        ];
        let decoded = VersionedGroupMessageDecoder::try_from(opt_short.as_slice())?;
        let Some(first) = decoded.entries()?.next() else {
            panic!("a well-formed v1 entry block must yield its entry");
        };
        assert_eq!(first.later_bool_bool().unwrap(), Some(true));
        assert!(first.later_value().is_none());

        // Latest-version add_struct covers multi-byte primitive arrays plus
        // composite/enum/set fields in a flat group entry.
        let mut latest = [0u8; 64];
        let len = VersionedGroupMessageEncoder::try_wrap_and_apply_header(&mut latest, 0).unwrap()
            .fixed(&VersionedGroupMessageFixedFields {})
            .entries(1, |group| {
                group.add_struct(&EntriesEntry {
                    base: 5,
                    later_array: [0x1122, 0x3344],
                    later_composite: LaterComposite::new(0x5566),
                    later_enum: LaterEnum::A,
                    later_set: LaterSet(1),
                    later_bool: BooleanType::T,
                    later_value: 42u32,
                })
            })?
            .encoded_length_with_header();
        let decoded = VersionedGroupMessageDecoder::try_from(&latest[..len])?;
        let row = decoded.entries()?.next().unwrap();
        assert_eq!(row.base(), 5);
        assert_eq!(row.later_array(), [0x1122, 0x3344]);
        assert_eq!(row.later_composite_value(), Some(LaterComposite::new(0x5566)));
        assert_eq!(row.later_enum(), Some(LaterEnum::A));
        assert_eq!(row.later_set(), Some(LaterSet(1)));
        assert_eq!(row.later_bool(), Some(BooleanType::T));
        assert_eq!(row.later_bool_bool().unwrap(), Some(true));
        assert_eq!(row.later_value(), Some(42u32));
        "#,
    );

    Ok(())
}

#[test]
fn group_primitive_array_respects_the_wire_entry_block_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(
        &Paths::sbe_tool_test_resource("group-array-boundary-schema.xml"),
        "group_array_boundary",
    );
    compile_and_run(
        "group_array_boundary",
        &src,
        r#"
        // The generated array starts at offset 1 and needs eight bytes, so a
        // wire blockLength of 8 cannot hold this entry's required fields. That
        // frame is malformed and is refused at the group trust boundary rather
        // than handed out as an entry whose required getter would read a
        // schema-width array past the acting block. A second entry is present
        // so a weaker check could read across the boundary without running off
        // the supplied slice.
        let short = [
            0, 0,       // root blockLength
            1, 0,       // templateId
            49, 1,      // schemaId 305
            0, 0,       // acting version
            8, 0,       // entry blockLength (required minimum is 9)
            2, 0,       // count
            7, 1, 2, 3, 4, 5, 6, 7,
            9, 8, 7, 6, 5, 4, 3, 2,
        ];
        let decoded = ArrayBoundaryMessageDecoder::try_from(short.as_slice())?;
        let Err(_) = decoded.entries() else {
            panic!("a group whose block length cannot hold its required fields must not expose an entry");
        };

        // Zero entries: nothing is ever read, so the short block is harmless.
        let empty = [
            0, 0, 1, 0, 49, 1, 0, 0,
            8, 0,       // same short entry blockLength
            0, 0,       // count = 0
        ];
        let decoded = ArrayBoundaryMessageDecoder::try_from(empty.as_slice())?;
        assert!(decoded.entries()?.is_empty());

        let complete = [
            0, 0,       // root blockLength
            1, 0,       // templateId
            49, 1,      // schemaId 305
            0, 0,       // acting version
            9, 0,       // complete entry blockLength
            1, 0,       // count
            7,
            0x44, 0x33, 0x22, 0x11,
            0x88, 0x77, 0x66, 0x55,
        ];
        let decoded = ArrayBoundaryMessageDecoder::try_from(complete.as_slice())?;
        let Some(row) = decoded.entries()?.next() else {
            panic!("a complete entry block must yield its entry");
        };
        assert_eq!(row.base(), 7);
        assert_eq!(row.values(), [0x1122_3344, 0x5566_7788]);
        "#,
    );

    Ok(())
}

/// Constant enum valueRef fields: top-level and group entry constants.
#[test]
fn constant_enum_fields_types_exist() -> Result<(), Box<dyn std::error::Error>> {
    assert_tool_schema(
        "const_enum",
        "constant-enum-fields.xml",
        &[
            "ConstantEnumsDecoder",
            "ConstantEnumsEncoder",
            "Model",
            "GroupSizeEncoding",
        ],
    );

    Ok(())
}

/// A group with 2+ nested groups and 2+ var-data fields exercises the
/// `ng_idx` and `nvd_idx` counters in `generate_group_decoder`. Mutations
/// that break the counter (e.g. `+=` → `*=`) produce duplicate tail-offset
/// function names → compile error in the generated code.
#[test]
fn multi_nested_group_compiles_and_roundtrips() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::multi_nested_group_schema(), "multi_nested");
    compile_and_run(
        "multi_nested",
        &src,
        r#"
        let mut buf = [0u8; 256];
        // Non-zero nested entries so tail_offset indices diverge: if the
        // `ng_idx` counter regresses (e.g. `*=` stays at 0), both children
        // call `tail_offset_0` and the second group reads the wrong dimension.
        let enc = MultiNestedEncoder::try_wrap_and_apply_header(&mut buf, 0)
            .unwrap()
            .fixed(&MultiNestedFixedFields { header: 0u32 })
            .parent(1, |parent| {
                parent.add(|mut entry| {
                    entry.parent_field(42u16);
                    entry.kind(EntryKind::A);
                    entry
                        .child_a(1, |a| {
                            a.add(|mut e| {
                                e.value_a(0xA000_0001u32);
                                Ok(())
                            })?;
                            Ok(())
                        })?
                        .child_b(2, |b| {
                            b.add(|mut e| {
                                e.value_b(0xB000_0000_0000_0001u64);
                                Ok(())
                            })?;
                            b.add(|mut e| {
                                e.value_b(0xB000_0000_0000_0002u64);
                                Ok(())
                            })?;
                            Ok(())
                        })?
                        .note1(b"hello")?
                        .note2(b"world")
                })?;
                Ok(())
            })
            .unwrap();
        let len = enc.encoded_length_with_header();

        let dec = MultiNestedDecoder::try_from(&buf[..len])?;
        // Field name `header` is not reserved (no inherent header() method) —
        // natural accessor keeps the schema name.
        assert_eq!(dec.header(), 0u32);

        let mut entries = dec.parent()?;
        let mut count = 0usize;
        while let Some(Ok(entry)) = entries.next() {
            assert_eq!(entry.parent_field(), 42u16);
            assert_eq!(entry.kind(), EntryKind::A);

            let child_a: Vec<_> = entry.child_a()?.collect();
            assert_eq!(child_a.len(), 1);
            assert_eq!(child_a[0].value_a(), 0xA000_0001u32);

            let child_b: Vec<_> = entry.child_b()?.collect();
            assert_eq!(child_b.len(), 2);
            assert_eq!(child_b[0].value_b(), 0xB000_0000_0000_0001u64);
            assert_eq!(child_b[1].value_b(), 0xB000_0000_0000_0002u64);

            assert_eq!(entry.note1()?, b"hello");
            assert_eq!(entry.note2()?, b"world");

            // Display exercises the entry_display_out_idx counters and the
            // primitive-field skip logic (constant / array).
            let s = entry.to_string();
            assert!(s.contains("parentField"), "Display missing parentField: {s}");
            assert!(s.contains("kind"), "Display missing kind: {s}");
            // The separator ", " confirms entry_display_out_idx advanced
            // beyond the first field (mutations like `*=` leave it at zero).
            assert!(s.contains(", "), "Display missing field separator: {s}");
            // A constant field (padding) is excluded from Display;
            // the `||` → `&&` mutation would include it.
            assert!(!s.contains("padding"), "Display should exclude constant field: {s}");

            // Call the constant accessor — a `||` mutation changes the return
            // type from u16 to &str and would not compile against this assert.
            assert_eq!(entry.padding(), 42u16);
            assert_eq!(entry.delim(), b',');

            count += 1;
        }
        assert_eq!(count, 1);
        "#,
    );

    Ok(())
}

/// Group entry decoders implement `Display`. Mutations that change the
/// field-skipping logic (e.g. `||` → `&&`) or the separator counter
/// (e.g. `+=` → `*=`) survive only because no test formats a group entry.
#[test]
fn group_entry_display_includes_fields() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "group_display");
    compile_and_run(
        "group_display",
        &src,
        r#"
        let mut buf = [0u8; 512];
        let car = CarEncoder::try_wrap_and_apply_header(&mut buf, 0)
            .unwrap()
            .fixed(&CarFixedFields {
                serial_number: 1,
                model_year: 2020,
                available: BooleanType::T,
                code: Model::A,
                some_numbers: [0u32; 4],
                vehicle_code: [0u8; 6],
                extras: OptionalExtras::default(),
                engine: Engine::new(2000, 4, [0, 0, 0], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
            })
            .fuel_figures(2, |ff| {
                ff.add(|mut e| {
                    e.speed(100).mpg(35.5f32);
                    e.usage_description(b"city")
                })?;
                ff.add(|mut e| {
                    e.speed(200).mpg(25.0f32);
                    e.usage_description(b"hwy")
                })?;
                Ok(())
            })
            .unwrap()
            .performance_figures(0, |_| Ok(()))
            .unwrap()
            .manufacturer(b"Ford")
            .unwrap()
            .model(b"Mustang")
            .unwrap()
            .activation_code(b"ABC")
            .unwrap();
        let len = car.encoded_length_with_header();

        let dec = CarDecoder::try_from(&buf[..len])?;
        let mut fuel = dec.fuel_figures()?;
        let mut i = 0usize;
        while let Some(Ok(entry)) = fuel.next() {
            let s = entry.to_string();
            assert!(s.contains("speed"), "entry {} Display missing 'speed': {s}", i);
            assert!(s.contains("mpg"), "entry {} Display missing 'mpg': {s}", i);
            // The separator between fields is ", " when the output-index
            // counter advances correctly; mutations like `*=` keep the
            // counter at 0 which makes every separator the empty string.
            assert!(s.contains(", "), "entry {} Display missing field separator ', ': {s}", i);
            i += 1;
        }
        assert_eq!(i, 2);
        "#,
    );

    Ok(())
}

/// A `presence="constant"` field carries no wire bytes — its value comes from
/// the schema. A message whose only field is constant therefore encodes to a
/// bare header with a zero-length body.
///
/// The message-level readable-extent calculation used to count constant fields,
/// so it demanded body space the wire format never contains and the decoder
/// rejected frames its own encoder had just produced. A group with a tail
/// masked this — the dimension header supplied the missing byte — so the
/// regression only shows on a tail-free message.
#[test]
fn a_constant_only_message_round_trips_through_an_empty_body()
-> Result<(), Box<dyn std::error::Error>> {
    let (_, src) = generate(
        &PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/schemas/constant-only-message.xml"
        )),
        "const_only_body",
    );

    compile_and_run(
        "const_only_body",
        &src,
        r#"
        // Constant fields occupy no wire space, so the body is empty.
        assert_eq!(ConstOnlyEncoder::BLOCK_LENGTH, 0, "a constant field is not on the wire");
        assert_eq!(
            ConstOnlyDecoder::min_readable_fixed_extent(0),
            0,
            "no wire byte is required to read a schema-supplied constant"
        );

        let mut buf = [0u8; ConstOnlyEncoder::compute_length_with_header()];
        let len = ConstOnlyEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&ConstOnlyFixedFields {})
            .encoded_length_with_header();
        assert_eq!(len, ConstOnlyEncoder::HEADER_LENGTH, "header only, empty body");

        // The decoder must accept what the encoder just produced.
        let decoded = ConstOnlyDecoder::try_from(&buf[..len])?;
        assert_eq!(decoded.c(), Model::C, "the constant reads from the schema");
        "#,
    );
    Ok(())
}

/// A set choice added at `sinceVersion` 2 reads false when the acting
/// version is older, even if that bit is set in the word. sbe-tool 1.41.0
/// Java and C++ do this in the instance getter (issue #1035). The buffer
/// and a group `raw_*` accessor keep the bit. A set inside a composite is
/// not gated. A choice with `sinceVersion` 0 emits no version check.
#[test]
fn set_choice_since_version_reads_false_below_that_version()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
    package="choice_since" id="1" version="2" semanticVersion="1" byteOrder="littleEndian">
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
        <set name="Flags" encodingType="uint8">
            <choice name="oldBit">0</choice>
            <choice name="newBit" sinceVersion="2">1</choice>
        </set>
        <set name="Wide" encodingType="uint64">
            <choice name="lowBit">0</choice>
            <choice name="highBit" sinceVersion="2">63</choice>
        </set>
        <set name="Plain" encodingType="uint8">
            <choice name="only">0</choice>
        </set>
        <composite name="Widget">
            <type name="flags" type="Flags"/>
        </composite>
    </types>
    <sbe:message name="Msg" id="1">
        <field name="flags" id="1" type="Flags"/>
        <field name="wide" id="2" type="Wide"/>
        <field name="plain" id="3" type="Plain"/>
        <field name="widget" id="4" type="Widget"/>
        <group name="rows" id="5">
            <field name="flags" id="1" type="Flags"/>
        </group>
    </sbe:message>
</sbe:messageSchema>"#;
    let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(xml))?);
    let src = ergo_sbe::Generator::new(ergo_sbe::GenerationConfig::new("choice_since"))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    assert!(
        src.contains("acting_version < 2"),
        "a choice added at version 2 must be checked against the acting version"
    );
    assert!(
        !src.contains("acting_version < 0"),
        "sinceVersion 0 emits no version check"
    );

    compile_and_run(
        "choice_since",
        &src,
        r#"
        fn flags_both() -> Flags {
            let mut flags = Flags::default();
            flags.old_bit(true);
            flags.new_bit(true);
            flags
        }
        fn wide_both() -> Wide {
            let mut wide = Wide::default();
            wide.low_bit(true);
            wide.high_bit(true);
            wide
        }
        fn plain_on() -> Plain {
            let mut plain = Plain::default();
            plain.only(true);
            plain
        }

        assert_eq!(MsgEncoder::BLOCK_LENGTH, 11);
        let mut buf = [0u8; 64];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields {
                flags: flags_both(),
                wide: wide_both(),
                plain: plain_on(),
                widget: Widget::new(flags_both()),
            })
            .rows(1, |group| group.add_struct(&RowsEntry { flags: flags_both() }))?
            .encoded_length_with_header();

        assert_eq!(buf[6], 2, "encoder stamps schema version 2");
        assert_eq!(buf[8], 0b11, "message flags word");
        assert_eq!(buf[9], 1, "wide low byte");
        assert_eq!(buf[16], 0x80, "wide bit 63");
        assert_eq!(buf[18], 0b11, "composite flags word");

        let current = MsgDecoder::try_from(&buf[..len])?;
        assert!(current.flags().is_old_bit());
        assert!(current.flags().is_new_bit());
        assert_eq!(current.flags().raw(), 0b11);
        assert_eq!(format!("{}", current.flags()), "oldBit|newBit");
        assert!(current.wide().is_high_bit());
        assert_eq!(current.wide().raw(), 1 | (1u64 << 63));

        buf[6] = 0;
        let older = MsgDecoder::try_from(&buf[..len])?;
        assert!(older.flags().is_old_bit());
        assert!(!older.flags().is_new_bit());
        assert_eq!(older.flags().raw(), 0b01);
        assert_eq!(format!("{}", older.flags()), "oldBit");
        assert!(older.wide().is_low_bit());
        assert!(!older.wide().is_high_bit());
        assert_eq!(older.wide().raw(), 1);
        assert!(older.plain().is_only());
        assert_eq!(older.plain().raw(), 1);
        assert!(older.widget().flags().is_new_bit(), "a composite set is not version-gated");
        assert_eq!(older.widget().flags().raw(), 0b11);
        let row = older.rows()?.next().unwrap();
        assert!(row.flags().is_old_bit());
        assert!(!row.flags().is_new_bit());
        assert_eq!(row.flags().raw(), 0b01);
        assert_eq!(row.raw_flags(), 0b11, "raw_* keeps the wire word");
        assert_eq!(buf[8], 0b11, "the buffer is not rewritten");
        assert_eq!(buf[16], 0x80);

        buf[6] = 1;
        let one = MsgDecoder::try_from(&buf[..len])?;
        assert!(!one.flags().is_new_bit());
        buf[6] = 2;
        let back = MsgDecoder::try_from(&buf[..len])?;
        assert!(back.flags().is_new_bit());
        assert!(back.wide().is_high_bit());
        "#,
    );
    Ok(())
}

/// `bulk_decode` reads a set as iterating the group does: a choice newer than
/// the frame's version is off.
#[test]
fn bulk_decode_hides_set_choices_newer_than_the_frame() -> Result<(), Box<dyn std::error::Error>> {
    let src = generate_inline(
        r#"<messageSchema package="choice_bulk" id="1" version="2" byteOrder="littleEndian">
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
        <set name="Flags" encodingType="uint16">
            <choice name="oldBit">0</choice>
            <choice name="newBit" sinceVersion="2">9</choice>
        </set>
    </types>
    <message name="Msg" id="1">
        <group name="rows" id="1">
            <field name="flags" id="2" type="Flags"/>
        </group>
    </message>
</messageSchema>"#,
        "choice_bulk",
    )?;
    compile_and_run(
        "choice_bulk",
        &src,
        r#"
        let mut buf = [0u8; 64];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields {})
            .rows(2, |g| g.bulk_add(&[RowsEntry { flags: Flags(0x201) }, RowsEntry { flags: Flags(0x200) }]))?
            .encoded_length_with_header();
        for (version, expected) in [(0u8, [0x001u16, 0]), (1, [0x001, 0]), (2, [0x201, 0x200])] {
            buf[6] = version;
            let msg = MsgDecoder::try_from(&buf[..len])?;
            let bulk: Vec<u16> = msg.rows()?.bulk_decode()?.iter().map(|r| r.flags.raw()).collect();
            let each: Vec<u16> = msg.rows()?.map(|r| r.flags().raw()).collect();
            assert_eq!(bulk, expected, "version {version}");
            assert_eq!(bulk, each, "version {version}");
        }
        "#,
    );
    Ok(())
}

fn generate_inline(xml: &str, module: &str) -> Result<String, Box<dyn std::error::Error>> {
    let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(xml))?);
    Ok(
        ergo_sbe::Generator::new(ergo_sbe::GenerationConfig::new(module))
            .generate(&schema)?
            .modules()
            .next()
            .ok_or("no module")?
            .source
            .clone(),
    )
}

const EDGE_HEADER: &str = r#"
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>"#;

/// A composite `<ref>` to a type declared in a later `<types>` block keeps
/// the member at sbe-tool's offsets (`<ref>` is looked up across the whole
/// document), and a `<ref offset>` moves the member.
#[test]
fn composite_ref_to_later_types_block_has_sbe_tool_layout() -> Result<(), Box<dyn std::error::Error>>
{
    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <composite name="Px">
      <type name="a" primitiveType="uint32"/>
      <ref name="side" type="Side"/>
      <type name="b" primitiveType="uint32"/>
    </composite>
    <composite name="Gap">
      <type name="a" primitiveType="uint8"/>
      <ref name="q" type="Qty" offset="4"/>
    </composite>
  </types>
  <types>
    <enum name="Side" encodingType="uint8"><validValue name="Buy">1</validValue><validValue name="Sell">2</validValue></enum>
    <type name="Qty" primitiveType="uint32"/>
  </types>
  <message name="Msg" id="1">
    <field name="px" id="1" type="Px"/>
    <field name="gap" id="2" type="Gap"/>
  </message>
</messageSchema>"#
    );
    let src = generate_inline(&xml, "ref_later_block")?;
    compile_and_run(
        "ref_later_block",
        &src,
        r#"
        assert_eq!(core::mem::size_of::<Px>(), 9);
        assert_eq!(core::mem::size_of::<Gap>(), 8);
        assert_eq!(MsgEncoder::BLOCK_LENGTH, 17);
        let px = Px([1, 0, 0, 0, 2, 7, 0, 0, 0]);
        assert_eq!(px.a(), 1);
        assert_eq!(px.side(), Side::Sell);
        assert_eq!(px.b(), 7);
        let gap = Gap([9, 0, 0, 0, 5, 0, 0, 0]);
        assert_eq!(gap.a(), 9);
        assert_eq!(gap.q(), 5);
        "#,
    );
    Ok(())
}

/// A composite member named `varData` is only variable-length in a var-data
/// composite; elsewhere it takes its fixed size, as in sbe-tool.
#[test]
fn composite_member_named_vardata_outside_data_has_fixed_size()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <composite name="P">
      <type name="varData" primitiveType="uint32"/>
      <type name="x" primitiveType="uint8"/>
    </composite>
  </types>
  <message name="Msg" id="1"><field name="p" id="1" type="P"/></message>
</messageSchema>"#
    );
    let src = generate_inline(&xml, "vardata_named_member")?;
    compile_and_run(
        "vardata_named_member",
        &src,
        r#"
        assert_eq!(core::mem::size_of::<P>(), 5);
        assert_eq!(MsgEncoder::BLOCK_LENGTH, 5);
        let p = P([4, 3, 2, 1, 9]);
        assert_eq!(p.var_data(), 0x0102_0304);
        assert_eq!(p.x(), 9);
        "#,
    );
    Ok(())
}

/// A composite shaped like var data (`length` then `varData`, no `length`
/// attribute) is a 2-byte composite as a `<field>`, and var data only where a
/// `<data>` uses it, as in sbe-tool.
#[test]
fn length_vardata_composite_is_variable_only_as_data() -> Result<(), Box<dyn std::error::Error>> {
    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <composite name="P">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8"/>
    </composite>
    <composite name="D">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8"/>
    </composite>
  </types>
  <message name="Msg" id="1">
    <field name="p" id="1" type="P"/>
    <field name="q" id="2" type="D"/>
    <data name="d" id="3" type="D"/>
  </message>
</messageSchema>"#
    );
    let src = generate_inline(&xml, "length_vardata_composite")?;
    // `D` is also a `<data>`, so the field `q` has no block bytes, as in
    // sbe-tool (message blockLength 2, frame `07 08 03 x y z`).
    compile_and_run(
        "length_vardata_composite",
        &src,
        r#"
        assert_eq!(core::mem::size_of::<P>(), 2);
        assert_eq!(core::mem::size_of::<D>(), 1);
        assert_eq!(MsgEncoder::BLOCK_LENGTH, 2);
        let mut buf = [0u8; 32];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields { p: P([7, 8]) })
            .d(b"xyz")?
            .encoded_length_with_header();
        assert_eq!(&buf[8..len], &[7, 8, 3, b'x', b'y', b'z']);
        let dec = MsgDecoder::try_from(&buf[..len])?;
        assert_eq!(dec.p_value(), P([7, 8]));
        "#,
    );
    Ok(())
}

/// A field of a composite that a `<data>` uses takes no block space, so sbe-tool
/// gives a later field offset -1 (its Java and Rust codecs write different
/// bytes) and reads an explicit offset on the field as group padding. ergon
/// rejects both; a constant field has no bytes and may follow.
#[test]
fn data_composite_field_rejects_what_cannot_be_laid_out() {
    let schema = |members: &str| {
        format!(
            r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <composite name="D">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8"/>
    </composite>
    <enum name="E" encodingType="uint8"><validValue name="A">1</validValue></enum>
  </types>
  <message name="Msg" id="1">{members}<data name="d" id="9" type="D"/></message>
</messageSchema>"#
        )
    };
    let error = |members: &str| {
        generate_inline(&schema(members), "data_composite_reject")
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    };

    let after = error(r#"<field name="q" id="1" type="D"/><field name="r" id="2" type="uint16"/>"#);
    assert!(
        after.contains("'r' follows a field whose composite a <data> uses"),
        "{after}"
    );
    let offset = error(r#"<field name="q" id="1" type="D" offset="4"/>"#);
    assert!(offset.contains("'q' cannot have an offset"), "{offset}");

    let ok = generate_inline(
        &schema(
            r#"<field name="q" id="1" type="D"/><field name="q2" id="2" type="D" offset="0"/><field name="c" id="3" type="E" presence="constant" valueRef="E.A"/>"#,
        ),
        "data_composite_accept",
    );
    assert!(ok.is_ok(), "{:?}", ok.err());
}

/// A `<ref>` inside another composite is its own copy in sbe-tool, so it keeps
/// both members; a group entry whose only field is dropped has block length 0.
#[test]
fn data_composite_ref_keeps_its_size_and_an_entry_may_be_empty()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint8"/>
    </composite>
    <composite name="D">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8"/>
    </composite>
    <composite name="Outer"><type name="x" primitiveType="uint8"/><ref name="inner" type="D"/></composite>
  </types>
  <message name="Msg" id="1">
    <field name="outer" id="1" type="Outer"/>
    <group name="legs" id="2">
      <field name="q" id="3" type="D"/>
      <data name="note" id="4" type="D"/>
    </group>
    <data name="d" id="5" type="D"/>
  </message>
</messageSchema>"#
    );
    let src = generate_inline(&xml, "data_composite_ref")?;
    compile_and_run(
        "data_composite_ref",
        &src,
        r#"
        assert_eq!(core::mem::size_of::<D>(), 2);
        assert_eq!(MsgEncoder::BLOCK_LENGTH, 3);
        let mut buf = [0u8; 32];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields { outer: Outer([1, 2, 3]) })
            .legs(2, |g| {
                g.add(|leg| leg.note(b"a"))?;
                g.add(|leg| leg.note(b""))?;
                Ok(())
            })?
            .d(b"z")?
            .encoded_length_with_header();
        assert_eq!(&buf[8..len], &[1, 2, 3, 0, 0, 2, 1, b'a', 0, 1, b'z']);
        MsgDecoder::verify(&buf[..len])?;
        "#,
    );
    Ok(())
}

/// A composite only `<data>` uses is its `length` prefix. Its `varData` has no
/// bytes there even without `length="0"`, so no accessor may index past it.
#[test]
// The format strings are inside the generated program's source.
#[allow(clippy::literal_string_with_formatting_args)]
fn data_only_composite_without_zero_length_never_reads_past_its_prefix()
-> Result<(), Box<dyn std::error::Error>> {
    let generate = |zero: &str| -> Result<String, Box<dyn std::error::Error>> {
        let xml = format!(
            r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint8"/>
    </composite>
    <composite name="V">
      <type name="length" primitiveType="uint32"/>
      <type name="varData" primitiveType="uint8"{zero}/>
    </composite>
  </types>
  <message name="Msg" id="1">
    <group name="legs" id="1">
      <group name="fills" id="2">
        <data name="deep" id="3" type="V"/>
      </group>
      <data name="note" id="4" type="V"/>
    </group>
    <data name="d" id="5" type="V"/>
  </message>
</messageSchema>"#
        );
        let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(&xml))?);
        let config = ergo_sbe::GenerationConfig::new("data_only_composite")
            .with_domain_objects(ergo_sbe::DomainVarData::Bytes)
            .with_composite_mapping(ergo_sbe::CompositeMapping::new("V", "app::Prefix"))
            .with_source_traits(true)
            .with_validate(true)
            .with_extension_consts(true)
            .with_meta_attributes(true);
        Ok(ergo_sbe::Generator::new(config)
            .generate(&schema)?
            .modules()
            .next()
            .ok_or("no module")?
            .source
            .clone())
    };
    // Both spellings are one codec, as in sbe-tool; only the schema digest differs.
    let without_digest = |src: &str| -> Vec<String> {
        src.lines()
            // The digest's name, hex text and byte array rows.
            .filter(|line| !line.contains("SCHEMA_SHA256") && !line.trim().starts_with("0x"))
            .map(str::to_string)
            .collect()
    };
    let src = generate("")?;
    assert_eq!(
        without_digest(&src),
        without_digest(&generate(r#" length="0""#)?)
    );
    let src = src
        + "\npub mod app {\n#[derive(Debug, Clone, Copy, PartialEq)]\n\
           pub struct Prefix { pub length: u32, pub var_data: [u8; 0] }\n}\n";
    common::compile_fails_with_diagnostics(
        "data_only_decoder_private",
        &src,
        r#"
        let header = V::new(3, Default::default());
        let _ = VDecoder { buf: &header.0, offset: 0 };
        let _ = MsgDecoder { buf: &[], offset: 8, acting_version: 0, acting_block_length: 0 };
        "#,
        &[
            "fields `buf` and `offset` of struct `data_only_decoder_private::VDecoder` are private",
            "fields `buf`, `offset`, `acting_version` and `acting_block_length` of struct `data_only_decoder_private::MsgDecoder` are private",
        ],
    );
    compile_and_run(
        "data_only_composite",
        &src,
        r#"
        let header = V::new(3, Default::default());
        assert_eq!(header.0, [3, 0, 0, 0]);
        assert_eq!(header.length(), 3);
        assert_eq!(core::mem::size_of_val(&header.var_data()), 0);
        assert!(format!("{:?}", header).contains("varData"));
        let prefix = <app::Prefix as TryFromSbe<V>>::try_from_sbe(header)?;
        assert_eq!(<app::Prefix as TryToSbe<V>>::try_to_sbe(&prefix)?, header);
        let flyweight = VDecoder::try_wrap(&header.0, 0)?;
        assert_eq!(core::mem::size_of_val(&flyweight.var_data()), 0);
        assert_eq!(flyweight.length(), 3);
        for offset in [1, 4, 5, usize::MAX] {
            assert!(matches!(
                VDecoder::try_wrap(&header.0, offset),
                Err(sbe_rt::DecodeError::BufferTooShort { needed: 4, .. })
            ));
        }

        let mut buf = [0u8; 64];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields {})
            .legs(1, |legs| {
                legs.add(|leg| {
                    leg.fills(1, |fills| {
                        fills.add(|fill| fill.deep(b"xy"))?;
                        Ok(())
                    })?
                    .note(b"n")
                })?;
                Ok(())
            })?
            .d(b"z")?
            .encoded_length_with_header();
        assert_eq!(
            &buf[8..len],
            &[0, 0, 1, 0, 0, 1, 2, 0, 0, 0, b'x', b'y', 1, 0, 0, 0, b'n', 1, 0, 0, 0, b'z']
        );
        MsgDecoder::verify(&buf[..len])?;
        let decoder = MsgDecoder::try_from(&buf[..len])?;
        let _ = decoder.to_string();
        assert_eq!(MsgDecoder::try_from(&buf[..len])?.memoized().d()?, b"z");
        let dto = MsgDomain::try_from_decoder(decoder)?;
        assert_eq!(dto.legs[0].fills[0].deep, b"xy");
        assert_eq!(dto.legs[0].note, b"n");
        assert_eq!(dto.d, b"z");
        let mut again = [0u8; 64];
        let written = dto.encode(&mut again)?;
        assert_eq!(&again[..written], &buf[..len]);
        "#,
    );
    Ok(())
}

/// A `valueRef` on a `char` is the char it names, as sbe-tool's
/// `lookupValueRef` gives it: on a field of a longer `char` type, and on a
/// constant `<type>` or composite member, even one declared before its enum.
/// A literal spelt like a reference stays a string.
#[test]
fn char_value_ref_constants_are_the_named_char() -> Result<(), Box<dyn std::error::Error>> {
    let schema = |types: &str| {
        format!(
            r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <type name="Early" primitiveType="char" presence="constant" valueRef="S.x"/>
    <type name="Long" primitiveType="char" length="6" presence="constant" valueRef="S.x"/>
    <enum name="S" encodingType="char"><validValue name="x">Q</validValue></enum>
    <enum name="N" encodingType="uint8"><validValue name="one">1</validValue></enum>
    <type name="Word" primitiveType="char" length="6"/>
    <type name="Spelt" primitiveType="char" length="3" presence="constant">S.x</type>
    <composite name="Parts">
      <type name="inline" primitiveType="char" presence="constant" valueRef="S.x"/>
      <ref name="early" type="Early"/>
      <type name="wide" primitiveType="char" length="6" presence="constant" valueRef="S.x"/>
      <type name="real" primitiveType="uint8"/>
    </composite>
    {types}
  </types>
  <message name="Msg" id="1">
    <field name="early" id="1" type="Early"/>
    <field name="onWord" id="2" type="Word" presence="constant" valueRef="S.x"/>
    <field name="spelt" id="3" type="Spelt"/>
    <field name="parts" id="4" type="Parts"/>
    <field name="long" id="5" type="Long"/>
  </message>
</messageSchema>"#
        )
    };
    let src = generate_inline(&schema(""), "char_value_ref")?;
    compile_and_run(
        "char_value_ref",
        &src,
        r#"
        let mut buf = [0u8; 16];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields { parts: Parts::new(7) })
            .encoded_length_with_header();
        let dec = MsgDecoder::try_from(&buf[..len])?;
        let early: u8 = dec.early();
        let on_word: u8 = dec.on_word();
        let spelt: &str = dec.spelt();
        assert_eq!((early, on_word, spelt), (b'Q', b'Q', "S.x"));
        let parts = dec.parts_value();
        let inline: u8 = parts.inline();
        let early: u8 = parts.early();
        let wrapped: u8 = dec.parts().inline();
        assert_eq!((inline, early, wrapped, parts.real()), (b'Q', b'Q', b'Q', 7));
        let long: u8 = dec.long();
        let wide: u8 = parts.wide();
        assert_eq!((long, wide), (b'Q', b'Q'));
        "#,
    );

    let wrong = generate_inline(
        &schema(r#"<type name="Bad" primitiveType="char" presence="constant" valueRef="N.one"/>"#),
        "char_value_ref_bad",
    )
    .err()
    .map(|e| e.to_string())
    .unwrap_or_default();
    assert!(
        wrong.contains("valueRef does not match field type"),
        "{wrong}"
    );
    // An enum of a later `<types>` block is not looked up (sbe-tool does),
    // from a top-level `<type>` or a composite member.
    for ahead in [
        r#"<type name="Ahead" primitiveType="char" presence="constant" valueRef="Late.x"/>"#,
        r#"<composite name="Ahead">
      <type name="inline" primitiveType="char" presence="constant" valueRef="Late.x"/>
      <type name="real" primitiveType="uint8"/>
    </composite>"#,
    ] {
        let later = generate_inline(
            &schema(&format!(
                r#"{ahead}
  </types>
  <types>
    <enum name="Late" encodingType="char"><validValue name="x">L</validValue></enum>"#
            )),
            "char_value_ref_later",
        )
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
        assert!(later.contains("valueRef enum name not found"), "{later}");
    }
    // Nor one of a later include.
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("char_value_ref_include");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("late.xml"),
        r#"<types><enum name="Late" encodingType="char"><validValue name="x">L</validValue></enum></types>"#,
    )?;
    std::fs::write(
        dir.join("schema.xml"),
        format!(
            r#"<?xml version="1.0"?>
<messageSchema xmlns:xi="http://www.w3.org/2001/XInclude" package="t" id="1" version="0">
  <types>{EDGE_HEADER}
    <type name="Ahead" primitiveType="char" presence="constant" valueRef="Late.x"/>
  </types>
  <xi:include href="late.xml"/>
  <message name="Msg" id="1"><field name="ahead" id="1" type="Ahead"/></message>
</messageSchema>"#
        ),
    )?;
    let included = ergo_sbe::parse(ergo_sbe::SchemaSource::file(dir.join("schema.xml")))
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(
        included.contains("valueRef enum name not found"),
        "{included}"
    );
    Ok(())
}

/// A selector's domain type converts the wire type of its fields. A `char`
/// type with a declared `length` is `[u8; N]` there, so a constant of it,
/// read as the one char its `valueRef` names, gets no domain getter. A plain
/// `char` constant gets one, set by `valueRef` or by a literal.
#[test]
fn char_value_ref_domain_getter_follows_the_declared_length()
-> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::ConversionSelector as Select;

    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema xmlns:ext="urn:test" package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint8"/>
    </composite>
    <enum name="S" encodingType="char"><validValue name="x">Q</validValue></enum>
    <type name="Tag" primitiveType="char" length="4"/>
    <type name="Other" primitiveType="char" length="4"/>
    <type name="One" primitiveType="char" length="1"/>
    <type name="Fixed" primitiveType="char" length="4" presence="constant" valueRef="S.x"/>
  </types>
  <message name="Msg" id="1">
    <field name="live" id="1" type="Tag" semanticType="TagText"/>
    <field name="liveExt" id="2" type="Other" ext:mark="y"/>
    <field name="liveOne" id="3" type="One"/>
    <field name="kSem" id="4" type="Other" semanticType="TagText" presence="constant" valueRef="S.x"/>
    <field name="kNamed" id="5" type="Tag" presence="constant" valueRef="S.x"/>
    <field name="kExt" id="6" type="Other" presence="constant" valueRef="S.x" ext:mark="y"/>
    <field name="kOne" id="7" type="One" presence="constant" valueRef="S.x"/>
    <field name="kFixed" id="8" type="Fixed" semanticType="TagText"/>
    <field name="kRef" id="9" type="char" semanticType="Flag" presence="constant" valueRef="S.x"/>
    <field name="kLit" id="10" type="char" semanticType="Flag" presence="constant" constantValue="Q"/>
    <group name="rows" id="11" dimensionType="groupSizeEncoding">
      <field name="live" id="12" type="Tag" semanticType="TagText"/>
      <field name="kSem" id="13" type="Tag" semanticType="TagText" presence="constant" valueRef="S.x"/>
      <group name="cells" id="14" dimensionType="groupSizeEncoding">
        <field name="live" id="15" type="Tag"/>
        <field name="kNamed" id="16" type="Tag" presence="constant" valueRef="S.x"/>
      </group>
    </group>
  </message>
</messageSchema>"#
    );
    let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(&xml))?);
    let config = ergo_sbe::GenerationConfig::new("char_value_ref_domain")
        .with_manual_domain_type(Select::semantic_type("TagText"), "u32")
        .with_manual_domain_type(Select::named_type("Tag"), "u32")
        .with_manual_domain_type(Select::extension_attr("mark"), "u32")
        .with_manual_domain_type(Select::named_type("One"), "u16")
        .with_manual_domain_type(Select::semantic_type("Flag"), "u64");
    let src = ergo_sbe::Generator::new(config)
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    // Only `[u8; N]` (and `u8` for the plain `char`) convert: a domain getter
    // on a constant of a longer type would not compile.
    let impls = r#"
        impl TryFromSbe<[u8; 4]> for u32 {
            type Error = &'static str;
            fn try_from_sbe(w: [u8; 4]) -> Result<Self, Self::Error> { Ok(u32::from_le_bytes(w)) }
        }
        impl TryToSbe<[u8; 4]> for u32 {
            type Error = &'static str;
            fn try_to_sbe(&self) -> Result<[u8; 4], Self::Error> { Ok(self.to_le_bytes()) }
        }
        impl TryFromSbe<[u8; 1]> for u16 {
            type Error = &'static str;
            fn try_from_sbe(w: [u8; 1]) -> Result<Self, Self::Error> { Ok(u16::from(w[0])) }
        }
        impl TryToSbe<[u8; 1]> for u16 {
            type Error = &'static str;
            fn try_to_sbe(&self) -> Result<[u8; 1], Self::Error> { Ok([*self as u8]) }
        }
        impl TryFromSbe<u8> for u64 {
            type Error = &'static str;
            fn try_from_sbe(w: u8) -> Result<Self, Self::Error> { Ok(u64::from(w)) }
        }
    "#;
    compile_and_run(
        "char_value_ref_domain",
        &format!("{src}\n{impls}"),
        r#"
        let mut buf = [0u8; 64];
        buf[..8].copy_from_slice(&[9, 0, 1, 0, 1, 0, 0, 0]);
        buf[8..17].copy_from_slice(b"abcdefghi");
        // `rows`: one 4-byte entry, whose `cells` holds one too.
        buf[17..20].copy_from_slice(&[4, 0, 1]);
        buf[20..24].copy_from_slice(b"jklm");
        buf[24..27].copy_from_slice(&[4, 0, 1]);
        buf[27..31].copy_from_slice(b"nopq");
        let dec = MsgDecoder::try_from(&buf[..31])?;
        let live: u32 = dec.live()?;
        let live_ext: u32 = dec.live_ext()?;
        let live_one: u16 = dec.live_one()?;
        assert_eq!(live, u32::from_le_bytes(*b"abcd"));
        assert_eq!(live_ext, u32::from_le_bytes(*b"efgh"));
        assert_eq!(live_one, u16::from(b'i'));
        let constants: [u8; 5] = [
            dec.k_sem_wire(),
            dec.k_named_wire(),
            dec.k_ext_wire(),
            dec.k_one_wire(),
            dec.k_fixed_wire(),
        ];
        assert_eq!(constants, [b'Q'; 5]);
        let (by_ref, by_literal): (u64, u64) = (dec.k_ref()?, dec.k_lit()?);
        assert_eq!((by_ref, by_literal), (u64::from(b'Q'), u64::from(b'Q')));
        assert_eq!((dec.k_ref_wire(), dec.k_lit_wire()), (b'Q', b'Q'));
        let memo = dec.memoized();
        assert_eq!((memo.k_sem_wire(), memo.k_fixed_wire()), (b'Q', b'Q'));
        assert_eq!((memo.k_ref()?, memo.k_ref_wire()), (u64::from(b'Q'), b'Q'));
        let mut rows = MsgDecoder::try_from(&buf[..31])?.rows()?;
        let row = rows.next().ok_or("no row")??;
        let row_live: u32 = row.live()?;
        assert_eq!((row_live, row.k_sem_wire()), (u32::from_le_bytes(*b"jklm"), b'Q'));
        let cell = row.cells()?.next().ok_or("no cell")?;
        let cell_live: u32 = cell.live()?;
        assert_eq!((cell_live, cell.k_named_wire()), (u32::from_le_bytes(*b"nopq"), b'Q'));
        "#,
    );
    for name in ["k_sem", "k_named", "k_ext", "k_one", "k_fixed"] {
        assert!(
            !src.contains(&format!("fn {name}(")),
            "domain getter {name}"
        );
    }
    Ok(())
}

/// sbe-tool takes any one character as a char constant, control characters
/// included; each must still be a valid Rust byte literal.
#[test]
fn char_constants_with_control_bytes_compile() -> Result<(), Box<dyn std::error::Error>> {
    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}</types>
  <message name="Msg" id="1">
    <field name="x" id="1" type="uint8"/>
    <field name="lf" id="2" type="char" presence="constant" constantValue="&#10;"/>
    <field name="cr" id="3" type="char" presence="constant" constantValue="&#13;"/>
    <field name="tab" id="4" type="char" presence="constant" constantValue="&#9;"/>
    <field name="del" id="5" type="char" presence="constant" constantValue="&#127;"/>
  </message>
</messageSchema>"#
    );
    let src = generate_inline(&xml, "char_control_consts")?;
    compile_and_run(
        "char_control_consts",
        &src,
        r#"
        let mut buf = [0u8; 16];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields { x: 1 })
            .encoded_length_with_header();
        let dec = MsgDecoder::try_from(&buf[..len])?;
        assert_eq!([dec.lf(), dec.cr(), dec.tab(), dec.del()], [10, 13, 9, 127]);
        "#,
    );
    Ok(())
}

/// sbe-tool reads a `char` validValue untrimmed, so a lone space is `0x20`.
#[test]
fn char_enum_valid_value_may_be_a_space() -> Result<(), Box<dyn std::error::Error>> {
    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <enum name="E" encodingType="char"><validValue name="Blank"> </validValue><validValue name="A">A</validValue></enum>
  </types>
  <message name="Msg" id="1"><field name="e" id="1" type="E"/></message>
</messageSchema>"#
    );
    let src = generate_inline(&xml, "char_enum_space")?;
    compile_and_run(
        "char_enum_space",
        &src,
        r#"
        assert_eq!(E::Blank as u8, b' ');
        assert_eq!(E::A as u8, b'A');
        "#,
    );
    Ok(())
}

/// Single-char constants that need escaping in a Rust byte literal.
#[test]
fn char_constants_quote_and_backslash_compile() -> Result<(), Box<dyn std::error::Error>> {
    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <type name="Quote" primitiveType="char" presence="constant">'</type>
  </types>
  <message name="Msg" id="1">
    <field name="x" id="1" type="uint8"/>
    <field name="quote" id="2" type="Quote"/>
    <field name="slash" id="3" type="char" presence="constant" constantValue="\"/>
  </message>
</messageSchema>"#
    );
    let src = generate_inline(&xml, "char_escape_consts")?;
    compile_and_run(
        "char_escape_consts",
        &src,
        r#"
        let mut buf = [0u8; 16];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields { x: 1 })
            .encoded_length_with_header();
        let dec = MsgDecoder::try_from(&buf[..len])?;
        assert_eq!(dec.quote(), b'\'');
        assert_eq!(dec.slash(), b'\\');
        "#,
    );
    Ok(())
}

/// Composite members named like the composite decoder's constructors keep
/// their getters; the constructors step aside (`_flyweight`, repeated until no
/// member holds the name), and the parent getters build the decoder through
/// the moved constructor: required, optional (null image past the block) and
/// `sinceVersion` fields, at message level, in a group entry and in a nested
/// group entry.
#[test]
fn composite_members_named_like_decoder_constructors_compile()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="1" byteOrder="littleEndian">
  <types>{EDGE_HEADER}
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint16"/>
    </composite>
    <composite name="pair">
      <type name="tryWrap" primitiveType="uint8"/>
      <type name="wrapUnchecked" primitiveType="uint8"/>
      <type name="tryWrapFlyweight" primitiveType="uint8"/>
    </composite>
  </types>
  <message name="Msg" id="1">
    <field name="p" id="1" type="pair"/>
    <field name="o" id="2" type="pair" presence="optional"/>
    <field name="s" id="3" type="pair" sinceVersion="1"/>
    <group name="legs" id="4" dimensionType="groupSizeEncoding">
      <field name="q" id="5" type="pair"/>
      <field name="qo" id="6" type="pair" presence="optional"/>
      <field name="qs" id="7" type="pair" sinceVersion="1"/>
      <group name="inner" id="8" dimensionType="groupSizeEncoding">
        <field name="r" id="9" type="pair"/>
      </group>
    </group>
  </message>
</messageSchema>"#
    );
    let src = generate_inline(&xml, "composite_ctor_names")?;
    compile_and_run(
        "composite_ctor_names",
        &src,
        r#"
        let buf = [
            9u8, 0, 1, 0, 1, 0, 1, 0, // header: block 9, version 1
            1, 2, 3, 4, 5, 6, 7, 8, 9, // p, o, s
            9, 0, 1, 0, // legs: block 9, one entry
            10, 11, 12, 13, 14, 15, 16, 17, 18, // q, qo, qs
            3, 0, 1, 0, // inner: block 3, one entry
            19, 20, 21, // r
        ];
        let m = MsgDecoder::try_decode(&buf, 0)?;
        let p = m.p();
        assert_eq!((p.try_wrap(), p.wrap_unchecked(), p.try_wrap_flyweight()), (1, 2, 3));
        assert_eq!(m.o().wrap_unchecked(), 5);
        assert_eq!(m.s().ok_or("no s")?.try_wrap_flyweight(), 9);
        let mut legs = m.legs()?;
        let leg = legs.next().ok_or("no entry")??;
        let q = leg.q();
        assert_eq!((q.try_wrap(), q.wrap_unchecked(), q.try_wrap_flyweight()), (10, 11, 12));
        assert_eq!(leg.qo().try_wrap(), 13);
        assert_eq!(leg.qs().ok_or("no qs")?.try_wrap(), 16);
        let mut inner = leg.inner()?;
        let inner_entry = inner.next().ok_or("no inner entry")?;
        let r = inner_entry.r();
        assert_eq!((r.try_wrap(), r.wrap_unchecked(), r.try_wrap_flyweight()), (19, 20, 21));

        // Version 0 with a 3-byte block: `o` reads the null image, `s` is absent.
        let short = [3u8, 0, 1, 0, 1, 0, 0, 0, 1, 2, 3, 9, 0, 0, 0];
        let m = MsgDecoder::try_decode(&short, 0)?;
        assert_eq!(m.p().try_wrap(), 1);
        let o = m.o();
        assert_eq!((o.try_wrap(), o.wrap_unchecked(), o.try_wrap_flyweight()), (0, 0, 0));
        assert!(m.s().is_none());

        let d = PairDecoder::try_wrap_flyweight_flyweight(&buf, 8)?;
        assert_eq!(d.try_wrap(), 1);
        assert!(PairDecoder::try_wrap_flyweight_flyweight(&buf, buf.len() - 2).is_err());
        // SAFETY: the composite's three bytes lie at offset 8.
        let d = unsafe { PairDecoder::wrap_unchecked_flyweight(&buf, 8) };
        assert_eq!(d.wrap_unchecked(), 2);
        "#,
    );
    Ok(())
}
