//! Multi-schema **byte-identical wire parity**: ergo-sbe vs official sbe-tool
//! Rust codecs.
//!
//! ## How this works
//!
//! 1. Checked-in sbe-tool reference crates live under
//!    `sbe/tests/sbe_tool_reference/<key>/` (package `parity_<key>`), regenerated
//!    by `scripts/regenerate-sbe-tool-reference.sh` from the vendored
//!    `simple-binary-encoding` submodule.
//! 2. Each test generates ergo-sbe for the same XML, path-depends the matching
//!    reference crate, dual-encodes the same logical payload, and asserts
//!    `ergo_bytes == tool_bytes`.
//!
//! ## Covered schemas (live dual-encode)
//!
//! Every dual-encode-capable key under `sbe_tool_reference/` has a test below
//! (or in `sbe_tool_wire_parity_test` for deep Car). Non-empty payloads where
//! the message has fields.
//!
//! The pinned sbe-tool Rust backend emits invalid Rust identifiers for three
//! schemas. The regeneration script applies documented compile-only keyword
//! repairs to those packages so every reference header can be exercised.

#![allow(clippy::all, clippy::pedantic, clippy::restriction, unused)]

mod common;
use common::{Paths, dual_encode_run, dual_header_decode_run};

fn schema(name: &str) -> std::path::PathBuf {
    Paths::sbe_tool_test_resource(name)
}

/// Every checked-in sbe-tool package must agree with ergo-sbe on decoding and
/// encoding the schema-declared message-header byte order. This is separate
/// from full-frame encoder parity so an encoder/decoder disagreement cannot be
/// hidden by a self-roundtrip.
#[test]
fn all_reference_message_headers_follow_schema_byte_order() {
    let cases = [
        ("basic_schema", "basic-schema.xml", false),
        ("basic_types", "basic-types-schema.xml", false),
        ("basic_group", "basic-group-schema.xml", false),
        ("nested_group", "nested-group-schema.xml", false),
        ("group_with_data", "group-with-data-schema.xml", false),
        ("composite_elements", "composite-elements-schema.xml", false),
        ("encoding_types", "encoding-types-schema.xml", false),
        ("code_generation", "code-generation-schema.xml", false),
        ("value_ref", "value-ref-schema.xml", false),
        (
            "embedded_length",
            "embedded-length-and-count-schema.xml",
            false,
        ),
        ("new_order_single", "new-order-single-schema.xml", false),
        ("block_length", "block-length-schema.xml", false),
        ("dto_test", "dto-test-schema.xml", false),
        (
            "basic_var_length",
            "basic-variable-length-schema.xml",
            false,
        ),
        ("issue435", "issue435.xml", true),
        ("issue895", "issue895.xml", true),
        ("issue972", "issue972.xml", false),
        ("issue984", "issue984.xml", false),
        ("issue987", "issue987.xml", false),
        ("issue1028", "issue1028.xml", false),
        ("issue1057", "issue1057.xml", false),
        ("issue1066", "issue1066.xml", false),
        ("issue1116", "issue1116.xml", false),
        ("issue1118", "issue1118.xml", false),
        ("infinity", "floating-point-infinity-schema.xml", false),
        (
            "message_block_length",
            "message-block-length-test.xml",
            false,
        ),
        (
            "lower_case_bitset",
            "message-with-lower-case-bitset.xml",
            false,
        ),
        (
            "lower_case_enum",
            "value-ref-with-lower-case-enum.xml",
            false,
        ),
        (
            "since_version_filter",
            "since-version-filter-schema.xml",
            false,
        ),
        (
            "group_constant_fields",
            "group-with-constant-fields.xml",
            false,
        ),
        ("optional_enum_nullify", "optional_enum_nullify.xml", false),
        (
            "fixed_array",
            "fixed-sized-primitive-array-types.xml",
            false,
        ),
        ("nested_composite", "nested-composite-name.xml", false),
        ("bigendian", "example-bigendian-test-schema.xml", true),
        ("baseline", "example-schema.xml", false),
        ("extension", "example-extension-schema.xml", false),
        ("bench_car", "car.xml", false),
        ("fix_messages", "fix-message-samples.xml", false),
        ("all_types_le", "all-types-le-schema.xml", false),
        ("all_types_be", "all-types-be-schema.xml", true),
        ("uint64_vardata_be", "uint64-vardata-be-schema.xml", true),
        ("group_null_init_le", "group-null-init-le-schema.xml", false),
        ("group_null_init_be", "group-null-init-be-schema.xml", true),
        ("shared_var_data", "shared-var-data-schema.xml", false),
        ("char_value_ref", "char-value-ref-schema.xml", false),
        ("custom_header", "rust-custom-header.xml", false),
        (
            "composite_optional_enums",
            "composite-optional-enums.xml",
            false,
        ),
        ("uint64_length", "uint64-length-schema.xml", false),
    ];

    // Independent cases: run in parallel, fail with the first failing case.
    common::parallel_map(&cases, |_, &(key, schema_name, big_endian)| {
        dual_header_decode_run(
            &format!("header_{key}"),
            &schema(schema_name),
            key,
            big_endian,
        );
    });
}

/// sbe-tool's own regression schema uses a seven-byte message header with
/// uint8 templateId, version, and blockLength fields. Exercise the exact bytes
/// and both cross-decoding directions so the general header path cannot
/// silently assume the recommended four-uint16 layout.
#[test]
fn small_width_message_header_is_byte_identical_and_cross_decodable() {
    dual_encode_run(
        "small_width_message_header",
        &schema("npe-small-header.xml"),
        "small_header",
        r###"
        use tool::{
            Decoder, Encoder, ReadBuf, WriteBuf,
            message_header_codec::MessageHeaderDecoder as ToolHeaderDec,
            ping_codec::{
                PingDecoder as ToolDec,
                PingEncoder as ToolEnc,
            },
        };

        let mut ergo_buf = [0u8; 32];
        let _ergo_enc = PingEncoder::wrap_and_apply_header(&mut ergo_buf, 0);
        let ergo_len = PingEncoder::ENCODED_LENGTH;

        let mut tool_buf = [0u8; 32];
        let mut tool_enc = ToolEnc::default().wrap(
            WriteBuf::new(&mut tool_buf),
            tool::message_header_codec::ENCODED_LENGTH,
        );
        tool_enc = tool_enc.header(0).parent().unwrap();
        let tool_len = tool_enc.get_limit();

        let expected = [0xd1, 0x07, 1, 0, 0, 0, 0];
        assert_eq!(PingEncoder::HEADER_LENGTH, 7);
        assert_eq!(tool::message_header_codec::ENCODED_LENGTH, 7);
        assert_eq!(&ergo_buf[..ergo_len], &expected);
        assert_frames_eq(
            "small-width message header",
            &ergo_buf[..ergo_len],
            &tool_buf[..tool_len],
        );

        // Ergo encoding -> independent sbe-tool decoding.
        let tool_header =
            ToolHeaderDec::default().wrap(ReadBuf::new(&ergo_buf[..ergo_len]), 0);
        assert_eq!(tool_header.schema_id(), 2001);
        assert_eq!(tool_header.version(), 1);
        assert_eq!(tool_header.template_id(), 0);
        assert_eq!(tool_header.block_length(), 0);
        assert_eq!(tool_header.num_groups(), 0);
        assert_eq!(tool_header.num_var_data_fields(), 0);
        let tool_dec = ToolDec::default().header(tool_header, 0);
        assert_eq!(tool_dec.encoded_length(), 0);

        // sbe-tool encoding -> Ergo decoding and schema dispatch helpers.
        let ergo_dec = PingDecoder::try_from(&tool_buf[..tool_len]).unwrap();
        assert_eq!(ergo_dec.acting_version(), 1);
        assert_eq!(ergo_dec.acting_block_length(), 0);
        assert_eq!(MessageHeader::peek_header(&tool_buf[..tool_len]), Some(PeekedHeader { template_id: 0, schema_id: 2001 }));
        assert_eq!(schema_id_from_header(&tool_buf[..tool_len]), Some(2001));
        match AnyMessage::decode(&tool_buf[..tool_len], 0).unwrap() {
            AnyMessage::Ping(_) => {}
            AnyMessage::Unknown { .. } => panic!("known Ping decoded as unknown"),
        }
        println!("PASS: small_width_message_header");
        "###,
    );
}

/// The common eight-byte header matrix above intentionally constructs four
/// `uint16` fields. This separate oracle covers the standard's supported
/// non-recommended blockLength width and schema-defined composite padding.
#[test]
fn custom_message_header_layout_is_byte_identical_and_cross_decodable() {
    dual_encode_run(
        "custom_header_layout",
        &Paths::custom_header_layout_schema(),
        "custom_header_layout",
        r###"
        use tool::{
            Decoder, Encoder, ReadBuf, WriteBuf,
            custom_message_codec::{
                CustomMessageDecoder as ToolDec,
                CustomMessageEncoder as ToolEnc,
            },
            message_header_codec::MessageHeaderDecoder as ToolHeaderDec,
        };

        for value in [0u32, 1, 0x1234_5678, u32::MAX - 1] {
            let mut ergo_buf = [0u8; 64];
            let mut ergo_enc =
                CustomMessageEncoder::wrap_and_apply_header(&mut ergo_buf, 0);
            ergo_enc.value(value);
            let ergo_len = CustomMessageEncoder::ENCODED_LENGTH;

            let mut tool_buf = [0u8; 64];
            let mut tool_enc = ToolEnc::default().wrap(
                WriteBuf::new(&mut tool_buf),
                tool::message_header_codec::ENCODED_LENGTH,
            );
            tool_enc = tool_enc.header(0).parent().unwrap();
            tool_enc.value(value);
            let tool_len = tool_enc.get_limit();

            assert_eq!(CustomMessageEncoder::HEADER_LENGTH, 14);
            assert_eq!(tool::message_header_codec::ENCODED_LENGTH, 14);
            assert_frames_eq(
                &format!("custom header value={value}"),
                &ergo_buf[..ergo_len],
                &tool_buf[..tool_len],
            );

            let mut expected = [0u8; 18];
            expected[..14].copy_from_slice(&[
                4,       // uint8 blockLength at offset 0
                0, 0,    // schema padding
                7, 0,    // templateId at offset 3
                2, 1,    // schemaId 258 at offset 5
                3, 0,    // version at offset 7
                0,       // schema padding
                0, 0,    // numGroups
                0, 0,    // numVarDataFields
            ]);
            expected[14..18].copy_from_slice(&value.to_le_bytes());
            assert_eq!(&ergo_buf[..ergo_len], &expected);

            // Ergo encoding -> independent sbe-tool decoding.
            let tool_header =
                ToolHeaderDec::default().wrap(ReadBuf::new(&ergo_buf[..ergo_len]), 0);
            assert_eq!(tool_header.block_length(), 4);
            assert_eq!(tool_header.template_id(), 7);
            assert_eq!(tool_header.schema_id(), 258);
            assert_eq!(tool_header.version(), 3);
            let tool_dec =
                ToolDec::default().header(tool_header, 0);
            assert_eq!(tool_dec.value(), value);

            // sbe-tool encoding -> Ergo decoding, including dispatch helpers.
            let ergo_dec =
                CustomMessageDecoder::try_from(&tool_buf[..tool_len]).unwrap();
            assert_eq!(ergo_dec.value(), value);
            assert_eq!(MessageHeader::peek_header(&tool_buf[..tool_len]), Some(PeekedHeader { template_id: 7, schema_id: 258 }));
            assert_eq!(schema_id_from_header(&tool_buf[..tool_len]), Some(258));
        }
        println!("PASS: custom_message_header_layout");
        "###,
    );
}

/// Upstream's `rust-custom-header.xml` uses a custom-named header with an extra
/// `uint32` member. sbe-tool 1.42.1 generates codecs for this header.
#[test]
fn custom_named_header_matches_upstream_bytes() {
    dual_encode_run(
        "custom_named_header",
        &schema("rust-custom-header.xml"),
        "custom_header",
        r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf,
            custom_message_header_codec::{self, CustomMessageHeaderDecoder as ToolHeader},
            test_message_codec::{TestMessageDecoder as ToolDec, TestMessageEncoder as ToolEnc},
        };
        const HEADER: [u8; 12] = [8, 0, 7, 0, 42, 0, 3, 0, 123, 0, 0, 0];
        const OFFSET: usize = 5;
        const LEN: usize = TestMessageEncoder::ENCODED_LENGTH;
        assert_eq!(TestMessageEncoder::HEADER_LENGTH, HEADER.len());
        assert_eq!(custom_message_header_codec::ENCODED_LENGTH, HEADER.len());

        let mut buf = [0xABu8; OFFSET + LEN];
        buf[OFFSET..OFFSET + 12].copy_from_slice(&CustomMessageHeader::new(8, 7, 42, 3, 123).0);
        TestMessageEncoder::wrap(&mut buf, OFFSET).value(456);
        assert_eq!(&buf[OFFSET..OFFSET + 12], &HEADER);
        assert_eq!(&buf[OFFSET + 12..OFFSET + 20], &456u64.to_le_bytes());

        let mut tool_buf = [0xABu8; OFFSET + LEN];
        let mut tool_header = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tool_buf), OFFSET + custom_message_header_codec::ENCODED_LENGTH)
            .header(OFFSET);
        tool_header.extra(123);
        let mut tool_enc = tool_header.parent()?;
        tool_enc.value(456);
        let end = tool_enc.get_limit();
        assert_frames_eq("custom named header", &buf[OFFSET..], &tool_buf[OFFSET..end]);
        assert_eq!(buf[..OFFSET], [0xAB; OFFSET]);
        assert_eq!(tool_buf[..OFFSET], [0xAB; OFFSET]);

        let header = CustomMessageHeader(tool_buf[OFFSET..OFFSET + 12].try_into()?);
        assert_eq!(header.block_length(), 8);
        assert_eq!(header.template_id(), 7);
        assert_eq!(header.schema_id(), 42);
        assert_eq!(header.version(), 3);
        assert_eq!(header.extra(), 123);
        let dec = TestMessageDecoder::try_from(&tool_buf[OFFSET..end])?;
        assert_eq!(dec.value(), 456);
        let tool_header = ToolHeader::default().wrap(ReadBuf::new(&buf), OFFSET);
        assert_eq!(tool_header.extra(), 123);
        assert_eq!(ToolDec::default().header(tool_header, OFFSET).value(), 456);

        // The default header write leaves the extra member zero, not dirty.
        let mut buf = [0xABu8; LEN];
        let _ = TestMessageEncoder::wrap_and_apply_header(&mut buf, 0);
        assert_eq!(&buf[..12], &[8, 0, 7, 0, 42, 0, 3, 0, 0, 0, 0, 0]);
        "###,
    );
}

#[test]
fn custom_big_endian_message_header_layout_is_byte_identical_and_cross_decodable() {
    dual_encode_run(
        "custom_header_layout_be",
        &Paths::custom_header_layout_be_schema(),
        "custom_header_layout_be",
        r###"
        use tool::{
            Decoder, Encoder, ReadBuf, WriteBuf,
            custom_be_message_codec::{
                CustomBeMessageDecoder as ToolDec,
                CustomBeMessageEncoder as ToolEnc,
            },
            message_header_codec::MessageHeaderDecoder as ToolHeaderDec,
        };

        for value in [0u32, 1, 0x1234_5678, u32::MAX - 1] {
            let mut ergo_buf = [0u8; 64];
            let mut ergo_enc =
                CustomBeMessageEncoder::wrap_and_apply_header(&mut ergo_buf, 0);
            ergo_enc.value(value);
            let ergo_len = CustomBeMessageEncoder::ENCODED_LENGTH;

            let mut tool_buf = [0u8; 64];
            let mut tool_enc = ToolEnc::default().wrap(
                WriteBuf::new(&mut tool_buf),
                tool::message_header_codec::ENCODED_LENGTH,
            );
            tool_enc = tool_enc.header(0).parent().unwrap();
            tool_enc.value(value);
            let tool_len = tool_enc.get_limit();

            assert_eq!(CustomBeMessageEncoder::HEADER_LENGTH, 17);
            assert_eq!(tool::message_header_codec::ENCODED_LENGTH, 17);
            assert_frames_eq(
                &format!("custom BE header value={value}"),
                &ergo_buf[..ergo_len],
                &tool_buf[..tool_len],
            );

            let mut expected = [0u8; 21];
            expected[..17].copy_from_slice(&[
                0,             // schema padding
                0, 0, 0, 4,   // uint32 blockLength at offset 1
                0,             // schema padding
                0, 8,          // templateId at offset 6
                1, 3,          // schemaId 259 at offset 8
                0, 4,          // version at offset 10
                0,             // schema padding
                0, 0,          // numGroups
                0, 0,          // numVarDataFields
            ]);
            expected[17..21].copy_from_slice(&value.to_be_bytes());
            assert_eq!(&ergo_buf[..ergo_len], &expected);

            let tool_header =
                ToolHeaderDec::default().wrap(ReadBuf::new(&ergo_buf[..ergo_len]), 0);
            assert_eq!(tool_header.block_length(), 4);
            assert_eq!(tool_header.template_id(), 8);
            assert_eq!(tool_header.schema_id(), 259);
            assert_eq!(tool_header.version(), 4);
            let tool_dec = ToolDec::default().header(tool_header, 0);
            assert_eq!(tool_dec.value(), value);

            let ergo_dec =
                CustomBeMessageDecoder::try_from(&tool_buf[..tool_len]).unwrap();
            assert_eq!(ergo_dec.value(), value);
            assert_eq!(MessageHeader::peek_header(&tool_buf[..tool_len]), Some(PeekedHeader { template_id: 8, schema_id: 259 }));
            assert_eq!(schema_id_from_header(&tool_buf[..tool_len]), Some(259));
        }
        println!("PASS: custom_big_endian_message_header_layout");
        "###,
    );
}

// ── basic_schema ──────────────────────────────────────────────────────────

#[test]
fn basic_schema_fixed_scalar_matrix() {
    dual_encode_run(
        "basic_schema_fixed",
        &schema("basic-schema.xml"),
        "basic_schema",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            test_message_50001_codec::TestMessage50001Encoder as ToolEnc,
        };

        for tag in [0u32, 1, 42, 0xFFFF_FFFE] {
            let mut ebuf = [0u8; 64];
            let e = TestMessage50001Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage50001FixedFields { tag40001: tag });
            let el = TestMessage50001Encoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 64];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_40001(tag);
            let tl = t.get_limit();
            assert_frames_eq(&format!("basic_schema tag={tag}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: basic_schema_fixed_scalar_matrix");
        "###,
    );
}

/// A constant required header member has zero wire footprint. This upstream
/// sbe-tool parser fixture therefore has a six-byte header even though
/// `schemaId` remains observable as the constant value `1`.
#[test]
fn constant_schema_id_header_is_byte_identical_and_cross_decodable() {
    dual_encode_run(
        "constant_schema_id_header",
        &schema("basic-schema-constant-header-field.xml"),
        "constant_header",
        r###"
        use tool::{
            Decoder, Encoder, ReadBuf, WriteBuf,
            message_header_codec::MessageHeaderDecoder as ToolHeaderDec,
            test_message_50001_codec::{
                TestMessage50001Decoder as ToolDec,
                TestMessage50001Encoder as ToolEnc,
            },
        };

        for tag in [0u32, 1, 0x1234_5678, u32::MAX - 1] {
            let mut ergo_buf = [0u8; 64];
            let mut ergo_enc =
                TestMessage50001Encoder::wrap_and_apply_header(&mut ergo_buf, 0);
            ergo_enc.tag40001(tag);
            let ergo_len = TestMessage50001Encoder::ENCODED_LENGTH;

            let mut tool_buf = [0u8; 64];
            let mut tool_enc = ToolEnc::default().wrap(
                WriteBuf::new(&mut tool_buf),
                tool::message_header_codec::ENCODED_LENGTH,
            );
            tool_enc = tool_enc.header(0).parent().unwrap();
            tool_enc.tag_40001(tag);
            let tool_len = tool_enc.get_limit();

            assert_eq!(TestMessage50001Encoder::HEADER_LENGTH, 6);
            assert_eq!(tool::message_header_codec::ENCODED_LENGTH, 6);
            assert_frames_eq(
                &format!("constant schemaId header tag={tag}"),
                &ergo_buf[..ergo_len],
                &tool_buf[..tool_len],
            );

            let mut expected = [0u8; 22];
            expected[..6].copy_from_slice(&[16, 0, 0x51, 0xc3, 0, 0]);
            expected[6..10].copy_from_slice(&tag.to_le_bytes());
            assert_eq!(&ergo_buf[..ergo_len], &expected);

            // Ergo encoding -> independent sbe-tool decoding.
            let tool_header =
                ToolHeaderDec::default().wrap(ReadBuf::new(&ergo_buf[..ergo_len]), 0);
            assert_eq!(tool_header.block_length(), 16);
            assert_eq!(tool_header.template_id(), 50001);
            assert_eq!(tool_header.schema_id(), 1);
            assert_eq!(tool_header.version(), 0);
            let tool_dec = ToolDec::default().header(tool_header, 0);
            assert_eq!(tool_dec.tag_40001(), tag);

            // sbe-tool encoding -> Ergo decoding and dispatch helpers.
            let ergo_dec =
                TestMessage50001Decoder::try_from(&tool_buf[..tool_len]).unwrap();
            assert_eq!(ergo_dec.tag40001(), tag);
            assert_eq!(
                MessageHeader::peek_header(&tool_buf[..tool_len]),
                Some(PeekedHeader { template_id: 50001, schema_id: 1 }),
            );
            assert_eq!(schema_id_from_header(&tool_buf[..tool_len]), Some(1));
            assert_eq!(schema_id_from_header(&[]), None);
            assert_eq!(schema_id_from_header(&tool_buf[..5]), None);
            match AnyMessage::decode(&tool_buf[..tool_len], 0).unwrap() {
                AnyMessage::TestMessage50001(decoder) => {
                    assert_eq!(decoder.tag40001(), tag);
                }
                AnyMessage::Unknown { .. } => {
                    panic!("known TestMessage50001 decoded as unknown");
                }
            }
        }
        println!("PASS: constant_schema_id_header");
        "###,
    );
}

// ── dual-decode: encode with ergon, decode with sbe-tool (and vice versa) ──

#[test]
fn dual_decode_basic_schema_scalar_roundtrip() {
    dual_encode_run(
        "dd_basic_schema",
        &schema("basic-schema.xml"),
        "basic_schema",
        r###"
        use tool::{
            Decoder,
            message_header_codec,
            test_message_50001_codec::TestMessage50001Decoder as ToolDec,
        };

        // Encode with ergon, decode with ergon + sbe-tool — compare field values.
        for tag in [0u32, 1, 42, 0xFFFF_FFFE] {
            let mut ebuf = [0u8; 64];
            let e = TestMessage50001Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage50001FixedFields { tag40001: tag });
            let ergo_bytes = &ebuf[..TestMessage50001Encoder::ENCODED_LENGTH];

            // Decode ergon-produced bytes with ergon's own decoder (sanity check)
            let ergo_dec = TestMessage50001Decoder::try_from(ergo_bytes).unwrap();
            assert_eq!(ergo_dec.tag40001(), tag, "ergon self-decode mismatch");

            // Decode ergon-produced bytes with sbe-tool decoder
            let bl = u16::from_le_bytes(ergo_bytes[0..2].try_into().unwrap());
            let ver = u16::from_le_bytes(ergo_bytes[6..8].try_into().unwrap());
            let tool_buf = tool::ReadBuf::new(ergo_bytes);
            let tool_dec = ToolDec::default()
                .wrap(tool_buf, message_header_codec::ENCODED_LENGTH, bl, ver);
            assert_eq!(tool_dec.tag_40001(), tag,
                "sbe-tool decode of ergon bytes: tag mismatch for tag={tag}");
        }
        println!("PASS: dual_decode_basic_schema_scalar_roundtrip");
        "###,
    );
}

// ── basic_types ───────────────────────────────────────────────────────────

#[test]
fn basic_types_message1() {
    dual_encode_run(
        "basic_types",
        &schema("basic-types-schema.xml"),
        "basic_types",
        r###"
        use tool::{
            Encoder, WriteBuf,
            enums::ENUM as ToolEnum,
            message_header_codec,
            message_1_codec::Message1Encoder as ToolEnc,
            set::SET as ToolSet,
        };

        for (ev, tev) in [(ENUM::Value1, ToolEnum::Value1), (ENUM::Value10, ToolEnum::Value10)] {
            for sv_bits in [0u32, 1u32 << 26] {
                let sv = ToolSet::new(sv_bits);
                let mut ebuf = [0u8; 256];
                let e = Message1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                    .fixed(&Message1FixedFields {
                        // header/edtfield were never set pre-`fixed()`; keep the
                        // zero wire image so the parity bytes are unchanged.
                        header: MessageHeader::new(0, 0, 0, 0),
                        edtfield: [0u8; 20],
                        int64_field: -42,
                        enumfield: ev,
                        setfield: SET(sv_bits),
                    });
                let el = Message1Encoder::ENCODED_LENGTH;

                let mut tbuf = [0u8; 256];
                let mut t = ToolEnc::default()
                    .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
                t = t.header(0).parent().unwrap();
                t.int_64_field(-42);
                t.enum_field(tev);
                t.set_field(sv);
                let tl = t.get_limit();
                assert_frames_eq(
                    &format!("basic_types ev={ev:?} sv_bits={sv_bits}"),
                    &ebuf[..el],
                    &tbuf[..tl],
                );
            }
        }
        println!("PASS: basic_types_message1");
        "###,
    );
}

// ── basic_group ───────────────────────────────────────────────────────────

#[test]
fn basic_group_counts_and_symbols() {
    dual_encode_run(
        "basic_group_matrix",
        &schema("basic-group-schema.xml"),
        "basic_group",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            test_message_1_codec::{
                TestMessage1Encoder as ToolEnc,
                encoder::EntriesEncoder as ToolEntries,
            },
        };

        let cases: &[(u32, &[(&str, i64)])] = &[
            (0, &[]),
            (1, &[("ABC", 10)]),
            (7, &[("SYM1", 1), ("SYM2", -2), ("", 0)]),
            (99, &[("ABCDEFGHIJ1234567890", i64::MAX - 1)]),
            (12345, &[("x", 0), ("y", 1), ("z", -1), ("w", 42), ("v", -99)]),
        ];

        for (tag1, entries) in cases {
            let mut ebuf = [0u8; 512];
            let e = TestMessage1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage1FixedFields { tag1: *tag1 });
            let e = e.entries(entries.len() as u8, |g| {
                for (sym, v) in *entries {
                    g.add(|mut ent| {
                        let mut arr = [0u8; 20];
                        let b = sym.as_bytes();
                        let n = b.len().min(20);
                        arr[..n].copy_from_slice(&b[..n]);
                        ent.tag_group1(arr);
                        ent.tag_group2(*v);
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(*tag1);
            let mut entries_enc = ToolEntries::default();
            entries_enc = t.entries_encoder(entries.len() as u8, entries_enc);
            for (i, (sym, v)) in entries.iter().enumerate() {
                assert_eq!(Some(i), entries_enc.advance().unwrap());
                let mut arr = [0u8; 20];
                let b = sym.as_bytes();
                let n = b.len().min(20);
                arr[..n].copy_from_slice(&b[..n]);
                entries_enc.tag_group_1(&arr).tag_group_2(*v);
            }
            t = entries_enc.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(
                &format!("basic_group tag1={tag1} n={}", entries.len()),
                &ebuf[..el],
                &tbuf[..tl],
            );
        }
        println!("PASS: basic_group_counts_and_symbols");
        "###,
    );
}

// ── nested_group ──────────────────────────────────────────────────────────

#[test]
fn nested_group_depth_matrix() {
    dual_encode_run(
        "nested_group_matrix",
        &schema("nested-group-schema.xml"),
        "nested_group",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            top_codec::{
                TopEncoder as ToolEnc,
                encoder::{XEncoder as ToolX, YEncoder as ToolY, ZEncoder as ToolZ},
            },
        };

        let shapes = [
            (0u8, 0usize, 0usize, 0usize),
            (1, 1, 0, 0),
            (2, 1, 1, 0),
            (3, 1, 1, 1),
            (4, 2, 2, 2),
            (5, 3, 1, 2),
            (255, 1, 3, 0),
        ];

        for (a, nx, ny, nz) in shapes {
            let mut ebuf = [0u8; 1024];
            let e = TopEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TopFixedFields { a: a });
            let e = e.x(nx as u8, |xg| {
                for xi in 0..nx {
                    // Each entry completes with its nested group, so the closure
                    // returns that group's result rather than `Ok(())`.
                    xg.add(|mut x| {
                        x.b(xi as u8);
                        x.y(ny as u8, |yg| {
                            for yi in 0..ny {
                                yg.add(|mut y| {
                                    y.c(yi as u8);
                                    y.z(nz as u8, |zg| {
                                        for zi in 0..nz {
                                            zg.add(|mut z| {
                                                z.d(zi as u8);
                                                Ok(())
                                            })?;
                                        }
                                        Ok(())
                                    })
                                })?;
                            }
                            Ok(())
                        })
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 1024];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.a(a);
            let mut x_enc = ToolX::default();
            // sbe-tool mangles single-letter group names: x_encoder → xe_ncoder
            x_enc = t.xe_ncoder(nx as u8, x_enc);
            for xi in 0..nx {
                assert_eq!(Some(xi), x_enc.advance().unwrap());
                x_enc.b(xi as u8);
                let mut y_enc = ToolY::default();
                y_enc = x_enc.ye_ncoder(ny as u8, y_enc);
                for yi in 0..ny {
                    assert_eq!(Some(yi), y_enc.advance().unwrap());
                    y_enc.c(yi as u8);
                    let mut z_enc = ToolZ::default();
                    z_enc = y_enc.ze_ncoder(nz as u8, z_enc);
                    for zi in 0..nz {
                        assert_eq!(Some(zi), z_enc.advance().unwrap());
                        z_enc.d(zi as u8);
                    }
                    y_enc = z_enc.parent().unwrap();
                }
                x_enc = y_enc.parent().unwrap();
            }
            t = x_enc.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(
                &format!("nested a={a} x={nx} y={ny} z={nz}"),
                &ebuf[..el],
                &tbuf[..tl],
            );
        }
        println!("PASS: nested_group_depth_matrix");
        "###,
    );
}

// ── composite_elements ────────────────────────────────────────────────────

#[test]
fn composite_elements_structure_variants() {
    dual_encode_run(
        "composite_elements",
        &schema("composite-elements-schema.xml"),
        "composite_elements",
        r###"
        use tool::{
            Encoder, WriteBuf,
            enum_one::EnumOne as ToolEnum,
            message_header_codec,
            msg_codec::MsgEncoder as ToolEnc,
            set_one::SetOne as ToolSet,
        };

        for (enum_v, zeroth, bit0, bit16, bit26, first, second) in [
            (1u8, 0u8, false, false, false, 0i64, 0i64),
            (1, 1, true, false, false, 1, -1),
            (10, 255, true, true, true, i64::MAX - 1, i64::MIN + 1),
            (1, 7, false, true, false, 100, 200),
        ] {
            let mut ebuf = [0u8; 128];
            let mut e = MsgEncoder::wrap_and_apply_header(&mut ebuf, 0);
            let enum_one = match enum_v {
                10 => EnumOne::Value10,
                _ => EnumOne::Value1,
            };
            let mut set = SetOne::default();
            set.bit0(bit0);
            set.bit16(bit16);
            set.bit26(bit26);
            let structure = Outer::new(enum_one, zeroth, set, Inner::new(first, second));
            e.structure(structure);
            let el = MsgEncoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 128];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            let mut outer = t.structure_encoder();
            outer.enum_one(match enum_v {
                10 => ToolEnum::Value10,
                _ => ToolEnum::Value1,
            });
            outer.zeroth(zeroth);
            let mut set = ToolSet::default();
            set.set_bit_0(bit0).set_bit_16(bit16).set_bit_26(bit26);
            outer.set_one(set);
            let mut inner = outer.inner_encoder();
            inner.first(first).second(second);
            outer = inner.parent().unwrap();
            t = outer.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(
                &format!("composite enum={enum_v} z={zeroth}"),
                &ebuf[..el],
                &tbuf[..tl],
            );
        }
        println!("PASS: composite_elements_structure_variants");
        "###,
    );
}

// ── nested_composite ──────────────────────────────────────────────────────

#[test]
fn nested_composite_ref_field() {
    dual_encode_run(
        "nested_composite",
        &schema("nested-composite-name.xml"),
        "nested_composite",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            my_message_codec::MyMessageEncoder as ToolEnc,
        };

        for val in [0u16, 1, 42, 65534] {
            let mut ebuf = [0u8; 64];
            let mut e = MyMessageEncoder::wrap_and_apply_header(&mut ebuf, 0);
            // Field 1 is a messageHeader composite *inside* the body (unusual).
            e.irrelevant_header(MessageHeader::new(
                MyMessageEncoder::BLOCK_LENGTH as u16,
                MyMessageEncoder::TEMPLATE_ID,
                MyMessageEncoder::SCHEMA_ID,
                MyMessageEncoder::SCHEMA_VERSION,
            ));
            e.irrelevant_field(MyComposite::new(MyNestedComposite::new(val)));
            let el = MyMessageEncoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 64];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            {
                let mut h = t.irrelevant_header_encoder();
                h.block_length(tool::my_message_codec::SBE_BLOCK_LENGTH)
                    .template_id(tool::my_message_codec::SBE_TEMPLATE_ID)
                    .schema_id(tool::SBE_SCHEMA_ID)
                    .version(tool::SBE_SCHEMA_VERSION);
                t = h.parent().unwrap();
            }
            {
                let mut c = t.irrelevant_field_encoder();
                let mut n = c.my_field_name_encoder();
                n.irrelevant_field(val);
                c = n.parent().unwrap();
                t = c.parent().unwrap();
            }
            let tl = t.get_limit();
            assert_frames_eq(&format!("nested_composite val={val}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: nested_composite_ref_field");
        "###,
    );
}

// ── issue984 ──────────────────────────────────────────────────────────────

#[test]
fn issue984_group_fixed_strings() {
    dual_encode_run(
        "issue984",
        &schema("issue984.xml"),
        "issue984",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            simple_message_codec::{
                SimpleMessageEncoder as ToolEnc,
                encoder::MyGroupEncoder as ToolG,
            },
        };

        let cases: &[(u16, &[(&str, &str, &str)])] = &[
            (0, &[]),
            (1, &[("abcd", "efghi", "jklmno")]),
            (2, &[("AAAA", "BBBBB", "CCCCCC"), ("1234", "12345", "123456")]),
            (99, &[("    ", "     ", "      ")]),
        ];

        for (id, rows) in cases {
            let mut ebuf = [0u8; 512];
            let e = SimpleMessageEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&SimpleMessageFixedFields { id: *id });
            let e = e.my_group(rows.len() as u8, |g| {
                for (f1, f2, f3) in *rows {
                    g.add(|mut ent| {
                        let mut a = [b' '; 4];
                        let mut b = [b' '; 5];
                        let mut c = [b' '; 6];
                        a[..f1.len().min(4)].copy_from_slice(&f1.as_bytes()[..f1.len().min(4)]);
                        b[..f2.len().min(5)].copy_from_slice(&f2.as_bytes()[..f2.len().min(5)]);
                        c[..f3.len().min(6)].copy_from_slice(&f3.as_bytes()[..f3.len().min(6)]);
                        ent.f1(a).f2(b).f3(c);
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.id(*id);
            let mut ge = ToolG::default();
            ge = t.my_group_encoder(rows.len() as u8, ge);
            for (i, (f1, f2, f3)) in rows.iter().enumerate() {
                assert_eq!(Some(i), ge.advance().unwrap());
                let mut a = [b' '; 4];
                let mut b = [b' '; 5];
                let mut c = [b' '; 6];
                a[..f1.len().min(4)].copy_from_slice(&f1.as_bytes()[..f1.len().min(4)]);
                b[..f2.len().min(5)].copy_from_slice(&f2.as_bytes()[..f2.len().min(5)]);
                c[..f3.len().min(6)].copy_from_slice(&f3.as_bytes()[..f3.len().min(6)]);
                ge.f1(&a).f2(&b).f3(&c);
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(&format!("issue984 id={id} n={}", rows.len()), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: issue984_group_fixed_strings");
        "###,
    );
}

// ── baseline Car ──────────────────────────────────────────────────────────

#[test]
fn baseline_car_empty_and_minimal() {
    dual_encode_run(
        "baseline_car_minimal",
        &schema("example-schema.xml"),
        "baseline",
        r###"
        use tool::{
            Encoder, WriteBuf,
            boolean_type::BooleanType as ToolBool,
            boost_type::BoostType as ToolBoost,
            car_codec::encoder::{
                CarEncoder as ToolEnc, FuelFiguresEncoder, PerformanceFiguresEncoder,
            },
            message_header_codec,
            model::Model as ToolModel,
            optional_extras::OptionalExtras as ToolExtras,
        };

        // Empty tails
        {
            let mut ebuf = [0u8; 256];
            let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&CarFixedFields { serial_number: 1, model_year: 2000, available: false.into(), code: Model::B, some_numbers: [0; 4], vehicle_code: [0; 6], extras: OptionalExtras::default(), engine: Engine::new(0, 0, [0; 3], 0, false.into(), Booster::new(BoostType::TURBO, 0)) });
            let e = e.fuel_figures(0, |_| Ok(()))?;
            let e = e.performance_figures(0, |_| Ok(()))?;
            let e = e.manufacturer(b"")?;
            let e = e.model(b"")?;
            let e = e.activation_code(b"")?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 256];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.serial_number(1)
                .model_year(2000)
                .available(ToolBool::F)
                .code(ToolModel::B)
                .some_numbers(&[0, 0, 0, 0])
                .vehicle_code(&[0; 6])
                .extras(ToolExtras::default());
            let mut eng = t.engine_encoder();
            eng.capacity(0)
                .num_cylinders(0)
                .manufacturer_code(&[0; 3])
                .efficiency(0)
                .booster_enabled(ToolBool::F);
            let mut boost = eng.booster_encoder();
            boost.boost_type(ToolBoost::TURBO).horse_power(0);
            eng = boost.parent().unwrap();
            t = eng.parent().unwrap();
            let mut fuel = FuelFiguresEncoder::default();
            fuel = t.fuel_figures_encoder(0, fuel);
            t = fuel.parent().unwrap();
            let mut perf = PerformanceFiguresEncoder::default();
            perf = t.performance_figures_encoder(0, perf);
            t = perf.parent().unwrap();
            t.manufacturer("").model("").activation_code(b"");
            let tl = t.get_limit();
            assert_frames_eq("baseline empty", &ebuf[..el], &tbuf[..tl]);
        }

        // One fuel entry, empty perf, short var-data
        {
            let mut ebuf = [0u8; 512];
            let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&CarFixedFields { serial_number: 99, model_year: 2020, available: true.into(), code: Model::C, some_numbers: [9, 8, 7, 6], vehicle_code: *b"XYZXYZ", extras: OptionalExtras::default(), engine: Engine::new(1600, 4, *b"ABC", 10, false.into(), Booster::new(BoostType::SUPERCHARGER, 50)) });
            let e = e.fuel_figures(1, |g| {
                g.add(|mut ent| {
                    ent.speed(40).mpg(33.3);
                    ent.usage_description(b"city")
                })?;
                Ok(())
            })?;
            let e = e.performance_figures(0, |_| Ok(()))?;
            let e = e.manufacturer(b"Toyota")?;
            let e = e.model(b"Yaris")?;
            let e = e.activation_code(b"zz")?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.serial_number(99)
                .model_year(2020)
                .available(ToolBool::T)
                .code(ToolModel::C)
                .some_numbers(&[9, 8, 7, 6])
                .vehicle_code(b"XYZXYZ")
                .extras(ToolExtras::default());
            let mut eng = t.engine_encoder();
            eng.capacity(1600)
                .num_cylinders(4)
                .manufacturer_code(b"ABC")
                .efficiency(10)
                .booster_enabled(ToolBool::F);
            let mut boost = eng.booster_encoder();
            boost.boost_type(ToolBoost::SUPERCHARGER).horse_power(50);
            eng = boost.parent().unwrap();
            t = eng.parent().unwrap();
            let mut fuel = FuelFiguresEncoder::default();
            fuel = t.fuel_figures_encoder(1, fuel);
            assert_eq!(Some(0), fuel.advance().unwrap());
            fuel.speed(40).mpg(33.3).usage_description(b"city");
            t = fuel.parent().unwrap();
            let mut perf = PerformanceFiguresEncoder::default();
            perf = t.performance_figures_encoder(0, perf);
            t = perf.parent().unwrap();
            t.manufacturer("Toyota").model("Yaris").activation_code(b"zz");
            let tl = t.get_limit();
            assert_frames_eq("baseline single fuel", &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: baseline_car_empty_and_minimal");
        "###,
    );
}

// ── bigendian Car empty ───────────────────────────────────────────────────

#[test]
fn bigendian_car_empty() {
    dual_encode_run(
        "bigendian_car_empty",
        &schema("example-bigendian-test-schema.xml"),
        "bigendian",
        r###"
        use tool::{
            Encoder, WriteBuf,
            boolean_type::BooleanType as ToolBool,
            boost_type::BoostType as ToolBoost,
            car_codec::encoder::{
                CarEncoder as ToolEnc, FuelFiguresEncoder, PerformanceFiguresEncoder,
            },
            car_codec::decoder::CarDecoder as ToolDec,
            message_header_codec,
            model::Model as ToolModel,
            optional_extras::OptionalExtras as ToolExtras,
        };

        // BE schema someNumbers length may be 5 — detect from encoder constants / API.
        let mut ebuf = [0u8; 256];
        let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&CarFixedFields {
                serial_number: 1,
                model_year: 2000,
                available: false.into(),
                code: Model::B,
                some_numbers: [0; 5],
                vehicle_code: [0; 6],
                extras: OptionalExtras::default(),
                engine: Engine::new(0, 0, [0; 3], 0, false.into(), Booster::new(BoostType::TURBO, 0)),
            });
        let e = e.fuel_figures(0, |_| Ok(()))?;
        let e = e.performance_figures(0, |_| Ok(()))?;
        let e = e.manufacturer(b"")?;
        let e = e.model(b"")?;
        let e = e.activation_code(b"")?;
        let el = e.encoded_length_with_header();

        let mut tbuf = [0u8; 256];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        t.serial_number(1)
            .model_year(2000)
            .available(ToolBool::F)
            .code(ToolModel::B)
            .some_numbers(&[0, 0, 0, 0, 0])
            .vehicle_code(&[0; 6])
            .extras(ToolExtras::default());
        let mut eng = t.engine_encoder();
        eng.capacity(0)
            .num_cylinders(0)
            .manufacturer_code(&[0; 3])
            .efficiency(0)
            .booster_enabled(ToolBool::F);
        let mut boost = eng.booster_encoder();
        boost.boost_type(ToolBoost::TURBO).horse_power(0);
        eng = boost.parent().unwrap();
        t = eng.parent().unwrap();
        let mut fuel = FuelFiguresEncoder::default();
        fuel = t.fuel_figures_encoder(0, fuel);
        t = fuel.parent().unwrap();
        let mut perf = PerformanceFiguresEncoder::default();
        perf = t.performance_figures_encoder(0, perf);
        t = perf.parent().unwrap();
        // BE schema activation_code may be &str
        t.manufacturer("").model("").activation_code("");
        let tl = t.get_limit();
        assert_frames_eq("bigendian empty", &ebuf[..el], &tbuf[..tl]);

        // Cross-decode the complete BE frame in both directions. Full-frame
        // encode equality alone cannot catch a decoder using the wrong order.
        let ergo_from_tool = CarDecoder::try_from(&tbuf[..tl])?;
        assert_eq!(ergo_from_tool.serial_number(), 1);
        assert_eq!(ergo_from_tool.model_year(), 2000);
        assert_eq!(ergo_from_tool.code(), Model::B);

        let tool_header = tool::message_header_codec::MessageHeaderDecoder::default()
            .wrap(tool::ReadBuf::new(&ebuf[..el]), 0);
        let tool_from_ergo = ToolDec::default().header(tool_header, 0);
        assert_eq!(tool_from_ergo.serial_number(), 1);
        assert_eq!(tool_from_ergo.model_year(), 2000);
        assert_eq!(tool_from_ergo.code(), ToolModel::B);

        // Non-trivial: one fuel entry with non-zero data, short var-data
        {
            let mut ebuf = [0u8; 512];
            let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&CarFixedFields { serial_number: 99, model_year: 2020, available: true.into(), code: Model::C, some_numbers: [9, 8, 7, 6, 5], vehicle_code: *b"XYZXYZ", extras: OptionalExtras::default(), engine: Engine::new(1600, 4, *b"ABC", 10, false.into(), Booster::new(BoostType::SUPERCHARGER, 50)) });
            let e = e.fuel_figures(1, |g| {
                g.add(|mut ent| {
                    ent.speed(40).mpg(33.3);
                    ent.usage_description(b"city")
                })?;
                Ok(())
            })?;
            let e = e.performance_figures(0, |_| Ok(()))?;
            let e = e.manufacturer(b"Toyota")?;
            let e = e.model(b"Yaris")?;
            let e = e.activation_code(b"zz")?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.serial_number(99).model_year(2020).available(ToolBool::T).code(ToolModel::C)
                .some_numbers(&[9, 8, 7, 6, 5]).vehicle_code(b"XYZXYZ").extras(ToolExtras::default());
            let mut eng = t.engine_encoder();
            eng.capacity(1600).num_cylinders(4).manufacturer_code(b"ABC").efficiency(10).booster_enabled(ToolBool::F);
            let mut boost = eng.booster_encoder();
            boost.boost_type(ToolBoost::SUPERCHARGER).horse_power(50);
            eng = boost.parent().unwrap();
            t = eng.parent().unwrap();
            let mut fuel = FuelFiguresEncoder::default();
            fuel = t.fuel_figures_encoder(1, fuel);
            assert_eq!(Some(0), fuel.advance().unwrap());
            fuel.speed(40).mpg(33.3).usage_description("city");
            t = fuel.parent().unwrap();
            let mut perf = PerformanceFiguresEncoder::default();
            perf = t.performance_figures_encoder(0, perf);
            t = perf.parent().unwrap();
            t.manufacturer("Toyota").model("Yaris").activation_code("zz");
            let tl = t.get_limit();
            assert_frames_eq("bigendian non-trivial", &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: bigendian_car_empty");
        "###,
    );
}

// ── basic_var_length (uint8 length prefix) ────────────────────────────────

#[test]
fn basic_var_length_passwords() {
    dual_encode_run(
        "basic_var_length",
        &schema("basic-variable-length-schema.xml"),
        "basic_var_length",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            test_message_1_codec::TestMessage1Encoder as ToolEnc,
        };

        // uint8 length: max payload 254 (0xff is null sentinel); both generators
        // must agree on frames for every legal length including the max.
        for len in [0usize, 1, 10, 50, 254] {
            let password: Vec<u8> = std::iter::repeat(b'x').take(len).collect();
            let mut ebuf = vec![0u8; 2048];
            let e = TestMessage1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage1FixedFields {});
            let e = e.encrypted_new_password(&password)?;
            let el = e.encoded_length_with_header();

            let mut tbuf = vec![0u8; 2048];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.encrypted_new_password(&password);
            let tl = t.get_limit();
            assert_frames_eq(&format!("var_len len={len}"), &ebuf[..el], &tbuf[..tl]);
        }

        // Even the explicitly unchecked API may bypass only the schema's
        // maxValue; it must never truncate a length that does not fit the
        // uint8 wire prefix.
        let overflow = vec![b'x'; 256];
        let mut overflow_buf = vec![0u8; 512];
        let overflow_enc = TestMessage1Encoder::wrap_and_apply_header(&mut overflow_buf, 0)
            .fixed(&TestMessage1FixedFields {});
        assert!(matches!(
            overflow_enc.encrypted_new_password(&overflow),
            Err(sbe_rt::EncodeError::VarDataTooLong {
                max_length: 254,
                actual: 256,
                ..
            })
        ));
        println!("PASS: basic_var_length_passwords");
        "###,
    );
}

// ── group_with_data msg1 ──────────────────────────────────────────────────

#[test]
fn group_with_data_message1() {
    dual_encode_run(
        "group_with_data_m1",
        &schema("group-with-data-schema.xml"),
        "group_with_data",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            test_message_1_codec::{
                TestMessage1Encoder as T1,
                encoder::EntriesEncoder as T1E,
            },
        };

        // empty group
        {
            let mut ebuf = [0u8; 128];
            let e = TestMessage1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage1FixedFields { tag1: 0 });
            let e = e.entries(0, |_| Ok(()))?;
            let el = e.encoded_length_with_header();
            let mut tbuf = [0u8; 128];
            let mut t = T1::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(0);
            let mut ge = T1E::default();
            ge = t.entries_encoder(0, ge);
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq("gwd empty", &ebuf[..el], &tbuf[..tl]);
        }
        // two entries with var-data
        {
            let mut ebuf = [0u8; 512];
            let e = TestMessage1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage1FixedFields { tag1: 7 });
            let e = e.entries(2, |g| {
                g.add(|mut ent| {
                    ent.tag_group1(*b"SYM1     ");
                    ent.tag_group2(100);
                    ent.var_data_field(b"hello")
                })?;
                g.add(|mut ent| {
                    ent.tag_group1(*b"SYM2     ");
                    ent.tag_group2(-5);
                    ent.var_data_field(b"")
                })?;
                Ok(())
            })?;
            let el = e.encoded_length_with_header();
            let mut tbuf = [0u8; 512];
            let mut t = T1::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(7);
            let mut ge = T1E::default();
            ge = t.entries_encoder(2, ge);
            assert_eq!(Some(0), ge.advance().unwrap());
            ge.tag_group_1(b"SYM1     ").tag_group_2(100).var_data_field("hello");
            assert_eq!(Some(1), ge.advance().unwrap());
            ge.tag_group_1(b"SYM2     ").tag_group_2(-5).var_data_field("");
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq("gwd two", &ebuf[..el], &tbuf[..tl]);
        }
        // Stress uint8 numInGroup: 250 entries (close to 255 max) — proves
        // the count byte doesn't overflow or mangle in the group header.
        {
            let n: u8 = 250;
            let mut ebuf = vec![0u8; 32768];
            let e = TestMessage1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage1FixedFields { tag1: 255 });
            let e = e.entries(n, |g| {
                for i in 0..n {
                    g.add(|mut ent| {
                        let mut arr = [0u8; 9];
                        arr[0] = b'A';
                        arr[1] = (i % 10) + b'0';
                        ent.tag_group1(arr);
                        ent.tag_group2(i as i64);
                        ent.var_data_field(if i % 3 == 0 { &b"x"[..] } else { &b""[..] })
                    })?;
                }
                Ok(())
            }).unwrap();
            let el = e.encoded_length_with_header();

            let mut tbuf = vec![0u8; 32768];
            let mut t = T1::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(255);
            let mut ge = T1E::default();
            ge = t.entries_encoder(n, ge);
            for i in 0..n {
                assert_eq!(ge.advance().unwrap(), Some(i as usize));
                let mut arr = [0u8; 9];
                arr[0] = b'A';
                arr[1] = (i % 10) + b'0';
                ge.tag_group_1(&arr).tag_group_2(i as i64);
                ge.var_data_field(if i % 3 == 0 { "x" } else { "" });
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(&format!("gwd uint8_max n={n}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: group_with_data_message1");
        "###,
    );
}

#[test]
fn group_with_data_multi_var_data_message2() {
    dual_encode_run(
        "gwd_m2",
        &schema("group-with-data-schema.xml"),
        "group_with_data",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            test_message_2_codec::{
                TestMessage2Encoder as T2,
                encoder::EntriesEncoder as T2E,
            },
        };

        // TestMessage2: group with two var-data fields per entry.
        let cases: &[(u32, &[(&[u8; 9], i64, &[u8], &[u8])])] = &[
            (0, &[]),
            (1, &[(b"SYM\0\0\0\0\0\0", 42, b"hello", b"world")]),
            (2, &[
                (b"AAA\0\0\0\0\0\0", 10, b"one", b""),
                (b"BBB\0\0\0\0\0\0", -7, b"", b"two"),
            ]),
            (3, &[
                (b"X\0\0\0\0\0\0\0\0", 1, b"a", b"bb"),
                (b"Y\0\0\0\0\0\0\0\0", 2, b"ccc", b"dddd"),
                (b"Z\0\0\0\0\0\0\0\0", 3, b"eeeee", b"ffffff"),
            ]),
        ];
        for (tag, entries) in cases {
            let mut ebuf = [0u8; 1024];
            let e = TestMessage2Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage2FixedFields { tag1: *tag });
            let e = e.entries(entries.len() as u8, |g| {
                for (sym, v, vd1, vd2) in *entries {
                    g.add(|mut ent| {
                        ent.tag_group1(**sym);
                        ent.tag_group2(*v);
                        ent.var_data_field1(*vd1)?.var_data_field2(*vd2)
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 1024];
            let mut t = T2::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(*tag);
            let mut ge = T2E::default();
            ge = t.entries_encoder(entries.len() as u8, ge);
            for (i, (sym, v, vd1, vd2)) in entries.iter().enumerate() {
                assert_eq!(Some(i), ge.advance().unwrap());
                ge.tag_group_1(*sym).tag_group_2(*v).var_data_field_1(
                    std::str::from_utf8(vd1).unwrap(),
                );
                ge.var_data_field_2(std::str::from_utf8(vd2).unwrap());
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(
                &format!("gwd_m2 tag={tag} n={}", entries.len()),
                &ebuf[..el],
                &tbuf[..tl],
            );
        }
        println!("PASS: group_with_data_multi_var_data_message2");
        "###,
    );
}

#[test]
fn group_with_data_nested_group_message3() {
    dual_encode_run(
        "gwd_m3",
        &schema("group-with-data-schema.xml"),
        "group_with_data",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            test_message_3_codec::{
                TestMessage3Encoder as T3,
                encoder::{EntriesEncoder as T3E, NestedEntriesEncoder as T3N},
            },
        };

        // TestMessage3: group with nested group + var-data at both levels.
        let shapes: &[(u32, u8, &[(u8, &[u8])], &[u8])] = &[
            (0, 0, &[], b""),
            (42, 1, &[(1, b"abc")], b""),
            (7, 2, &[(2, b"xx"), (1, b"y")], b"outer"),
            (255, 3, &[(0, b""), (2, b"ab"), (5, b"cde")], b"data"),
        ];
        for (tag, n_ent, nested_data, outer_vd) in shapes {
            let mut ebuf = [0u8; 2048];
            let e = TestMessage3Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage3FixedFields { tag1: *tag });
            let e = e.entries(*n_ent, |g| {
                for (n_nested, nested_vd) in *nested_data {
                    g.add(|mut ent| {
                        ent.tag_group1(*b"SYM\0\0\0\0\0\0");
                        // `nested_entries` consumes the entry and returns the
                        // next stage, so the outer var-data must chain off it.
                        ent.nested_entries(*n_nested, |ng| {
                            for _ in 0..*n_nested {
                                ng.add(|mut nent| {
                                    nent.tag_group2(42);
                                    nent.var_data_field_nested(*nested_vd)
                                })?;
                            }
                            Ok(())
                        })?
                        .var_data_field(*outer_vd)
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 2048];
            let mut t = T3::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(*tag);
            let mut ge = T3E::default();
            ge = t.entries_encoder(*n_ent, ge);
            for (i, (n_nested, nested_vd)) in nested_data.iter().enumerate() {
                assert_eq!(Some(i), ge.advance().unwrap());
                ge.tag_group_1(b"SYM\0\0\0\0\0\0");
                let mut ne = T3N::default();
                ne = ge.nested_entries_encoder(*n_nested, ne);
                for (j, _) in (0..*n_nested).enumerate() {
                    assert_eq!(Some(j), ne.advance().unwrap());
                    ne.tag_group_2(42);
                    ne.var_data_field_nested(
                        std::str::from_utf8(nested_vd).unwrap(),
                    );
                }
                ge = ne.parent().unwrap();
                ge.var_data_field(std::str::from_utf8(outer_vd).unwrap());
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(
                &format!(
                    "gwd_m3 tag={tag} n_ent={} n_nested={}",
                    n_ent, nested_data.len()
                ),
                &ebuf[..el],
                &tbuf[..tl],
            );
        }
        println!("PASS: group_with_data_nested_group_message3");
        "###,
    );
}

#[test]
fn group_with_data_var_data_only_message4() {
    dual_encode_run(
        "gwd_m4",
        &schema("group-with-data-schema.xml"),
        "group_with_data",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            test_message_4_codec::{
                TestMessage4Encoder as T4,
                encoder::EntriesEncoder as T4E,
            },
        };

        // TestMessage4: group with only var-data fields (no fixed body fields).
        let cases: &[(u32, &[(&[u8], &[u8])])] = &[
            (0, &[]),
            (1, &[(b"a", b"b")]),
            (2, &[(b"hello", b"world"), (b"", b"")]),
            (3, &[(b"short", b"longer-data"), (b"", b"x"), (b"abc", b"")]),
        ];
        for (tag, entries) in cases {
            let mut ebuf = [0u8; 1024];
            let e = TestMessage4Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage4FixedFields { tag1: *tag });
            let e = e.entries(entries.len() as u8, |g| {
                for (vd1, vd2) in *entries {
                    g.add(|mut ent| {
                        ent.var_data_field1(*vd1)?.var_data_field2(*vd2)
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 1024];
            let mut t = T4::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(*tag);
            let mut ge = T4E::default();
            ge = t.entries_encoder(entries.len() as u8, ge);
            for (i, (vd1, vd2)) in entries.iter().enumerate() {
                assert_eq!(Some(i), ge.advance().unwrap());
                ge.var_data_field_1(std::str::from_utf8(vd1).unwrap());
                ge.var_data_field_2(std::str::from_utf8(vd2).unwrap());
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(
                &format!("gwd_m4 tag={tag} n={}", entries.len()),
                &ebuf[..el],
                &tbuf[..tl],
            );
        }
        println!("PASS: group_with_data_var_data_only_message4");
        "###,
    );
}

// ── fixed_array (u8/i8 patterns) ──────────────────────────────────────────

#[test]
fn fixed_array_u8_and_i8_patterns() {
    dual_encode_run(
        "fixed_array",
        &schema("fixed-sized-primitive-array-types.xml"),
        "fixed_array",
        r###"
        use tool::{
            Encoder, WriteBuf,
            demo_codec::DemoEncoder as ToolEnc,
            message_header_codec,
        };

        /// All-zero `DemoFixedFields` — the wire image the pre-`fixed()` form
        /// left for unset fields. `FixedFields` has no `Default` by design, so
        /// spell the base once and override with struct-update syntax.
        fn demo_zero() -> DemoFixedFields {
            DemoFixedFields {
                fixed16_char: [0u8; 16], fixed16_char_end: 0,
                fixed16_ascii_char: [0u8; 16], fixed16_ascii_char_end: 0,
                fixed16_gb18030_char: [0u8; 16], fixed16_gb18030_char_end: 0,
                fixed16_utf8_char: [0u8; 16], fixed16_utf8_char_end: 0,
                fixed16_u8: [0u8; 16], fixed16_u8_end: 0,
                fixed16_ascii_u8: [0u8; 16], fixed16_ascii_u8_end: 0,
                fixed16_gb18030_u8: [0u8; 16], fixed16_gb18030_u8_end: 0,
                fixed16_utf8_u8: [0u8; 16], fixed16_utf8_u8_end: 0,
                fixed16i8: [0i8; 16], fixed16i8_end: 0,
                fixed16i16: [0i16; 16], fixed16i16_end: 0,
                fixed16i32: [0i32; 16], fixed16i32_end: 0,
                fixed16i64: [0i64; 16], fixed16i64_end: 0,
                fixed16u16: [0u16; 16], fixed16u16_end: 0,
                fixed16u32: [0u32; 16], fixed16u32_end: 0,
                fixed16u64: [0u64; 16], fixed16u64_end: 0,
            }
        }

        let patterns: &[[u8; 16]] = &[
            [0u8; 16],
            *b"0123456789ABCDEF",
            {
                let mut a = [0u8; 16];
                for i in 0..16 { a[i] = i as u8; }
                a
            },
        ];
        for a16 in patterns {
            let i8v: [i8; 16] = core::array::from_fn(|i| a16[i] as i8);
            let mut ebuf = [0u8; 1024];
            let _e = DemoEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&DemoFixedFields {
                    fixed16_u8: *a16,
                    fixed16_char: *a16,
                    fixed16_ascii_u8: *a16,
                    fixed16_utf8_u8: *a16,
                    fixed16i8: i8v,
                    ..demo_zero()
                });
            let el = DemoEncoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 1024];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.fixed_16_u8(a16);
            t.fixed_16_char(a16);
            t.fixed_16_ascii_u8(a16);
            t.fixed_16_utf_8_u8(a16);
            // sbe-tool names: fixed16I8 (camel) → fixed_16i_8
            t.fixed_16_i8(&i8v);
            let tl = t.get_limit();
            assert_eq!(el, tl, "encoded lengths must match");
            assert_frames_eq("fixed_array full", &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: fixed_array_u8_and_i8_patterns");
        "###,
    );
}

#[test]
fn fixed_array_multibyte_types() {
    dual_encode_run(
        "fixed_array_mb",
        &schema("fixed-sized-primitive-array-types.xml"),
        "fixed_array",
        r###"
        use tool::{
            Encoder, WriteBuf,
            demo_codec::DemoEncoder as ToolEnc,
            message_header_codec,
        };

        // Cover multi-byte fixed-size array types: i16/u16/i32/u32/i64/u64.
        let patterns: &[i16; 16] = &[0, -1, 2, -3, 4, -5, 6, -7, 8, -9, 10, -11, 12, -13, 14, -15];

        // Convert i16 reference patterns to each target type
        let i16v: [i16; 16] = *patterns;
        let u16v: [u16; 16] = core::array::from_fn(|i| patterns[i] as u16);
        let i32v: [i32; 16] = core::array::from_fn(|i| patterns[i] as i32 + (i as i32) * 1000);
        let u32v: [u32; 16] = core::array::from_fn(|i| patterns[i].unsigned_abs() as u32 + (i as u32) * 1000);
        let i64v: [i64; 16] = core::array::from_fn(|i| patterns[i] as i64 * 1_000_000);
        let u64v: [u64; 16] = core::array::from_fn(|i| (i as u64 + 1) * 1_000_000_000);


        /// spell the base once and override with struct-update syntax.
        fn demo_zero() -> DemoFixedFields {
            DemoFixedFields {
                fixed16_char: [0u8; 16], fixed16_char_end: 0,
                fixed16_ascii_char: [0u8; 16], fixed16_ascii_char_end: 0,
                fixed16_gb18030_char: [0u8; 16], fixed16_gb18030_char_end: 0,
                fixed16_utf8_char: [0u8; 16], fixed16_utf8_char_end: 0,
                fixed16_u8: [0u8; 16], fixed16_u8_end: 0,
                fixed16_ascii_u8: [0u8; 16], fixed16_ascii_u8_end: 0,
                fixed16_gb18030_u8: [0u8; 16], fixed16_gb18030_u8_end: 0,
                fixed16_utf8_u8: [0u8; 16], fixed16_utf8_u8_end: 0,
                fixed16i8: [0i8; 16], fixed16i8_end: 0,
                fixed16i16: [0i16; 16], fixed16i16_end: 0,
                fixed16i32: [0i32; 16], fixed16i32_end: 0,
                fixed16i64: [0i64; 16], fixed16i64_end: 0,
                fixed16u16: [0u16; 16], fixed16u16_end: 0,
                fixed16u32: [0u32; 16], fixed16u32_end: 0,
                fixed16u64: [0u64; 16], fixed16u64_end: 0,
            }
        }

        let mut ebuf = [0u8; 2048];
        let mut e = DemoEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&DemoFixedFields { fixed16i16: i16v, fixed16u16: u16v, fixed16i32: i32v, fixed16u32: u32v, fixed16i64: i64v, fixed16u64: u64v, ..demo_zero() });
        let el = DemoEncoder::ENCODED_LENGTH;

        let mut tbuf = [0u8; 2048];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        // sbe-tool naming: fixed16I16 → fixed_16_i16, etc.
        t.fixed_16_i16(&i16v);
        t.fixed_16_u16(&u16v);
        t.fixed_16_i32(&i32v);
        t.fixed_16_u32(&u32v);
        t.fixed_16_i64(&i64v);
        t.fixed_16_u64(&u64v);
        let tl = t.get_limit();
        assert_eq!(el, tl, "encoded lengths must match");
        assert_frames_eq("fixed_array multibyte", &ebuf[..el], &tbuf[..tl]);
        println!("PASS: fixed_array_multibyte_types");
        "###,
    );
}

// ── issue1066 optional u16 ────────────────────────────────────────────────

#[test]
fn issue1066_optional_field() {
    dual_encode_run(
        "issue1066",
        &schema("issue1066.xml"),
        "issue1066",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            issue_1066_codec::Issue1066Encoder as ToolEnc,
        };

        for v in [None, Some(0u16), Some(1), Some(65534)] {
            let mut ebuf = [0u8; 64];
            let mut e = Issue1066Encoder::wrap_and_apply_header(&mut ebuf, 0);
            match v {
                Some(x) => { e.field(x); }
                None => { e.field(Issue1066Encoder::FIELD_NULL); }
            }
            let el = Issue1066Encoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 64];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.field_opt(v);
            let tl = t.get_limit();
            assert_frames_eq(&format!("issue1066 {v:?}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: issue1066_optional_field");
        "###,
    );
}

// ── sbe-tool 1.40.2 regressions ───────────────────────────────────────────

/// The enum's null comes from its encodingType typedef (`nullValue="254"`),
/// not the uint8 default 255.
#[test]
fn issue1116_enum_null_from_encoding_type() {
    dual_encode_run(
        "issue1116",
        &schema("issue1116.xml"),
        "issue1116",
        r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf,
            foo_bar::FooBar as ToolFooBar,
            message_header_codec,
            issue_1116_codec::{Issue1116Decoder as ToolDec, Issue1116Encoder as ToolEnc},
        };

        const LEN: usize = Issue1116Encoder::compute_length_with_header();
        for (ev, tv) in [
            (FooBar::Foo, ToolFooBar::Foo),
            (FooBar::Bar, ToolFooBar::Bar),
            (FooBar::NullVal, ToolFooBar::NullVal),
        ] {
            let mut ebuf = [0u8; LEN];
            let el = Issue1116Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Issue1116FixedFields { foo_bar: ev })
                .encoded_length_with_header();

            let mut tbuf = [0u8; LEN];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.foo_bar(tv);
            let tl = t.get_limit();
            assert_frames_eq(&format!("issue1116 {tv:?}"), &ebuf[..el], &tbuf[..tl]);
            if tv == ToolFooBar::NullVal {
                assert_eq!(ebuf[8], 254, "NullVal is the typedef's nullValue");
            }

            assert_eq!(Issue1116Decoder::try_from(&tbuf[..tl])?.foo_bar(), ev);
            let tool_header = message_header_codec::MessageHeaderDecoder::default()
                .wrap(ReadBuf::new(&ebuf[..el]), 0);
            assert_eq!(ToolDec::default().header(tool_header, 0).foo_bar(), tv);
        }
        println!("PASS: issue1116_enum_null_from_encoding_type");
        "###,
    );
}

/// Choices named after Rust keywords (`Type`, `Match`) set the same bits on
/// both sides, whatever each generator calls the accessor.
#[test]
fn issue1118_keyword_set_choices() {
    dual_encode_run(
        "issue1118",
        &schema("issue1118.xml"),
        "issue1118",
        r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf,
            flags::Flags as ToolFlags,
            message_header_codec,
            issue_1118_codec::{Issue1118Decoder as ToolDec, Issue1118Encoder as ToolEnc},
        };

        const LEN: usize = Issue1118Encoder::compute_length_with_header();
        for bits in 0u8..8 {
            let (ty, mt, ord) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            let mut flags = Flags::default();
            flags.type_(ty).match_(mt).ordinary(ord);
            let mut ebuf = [0u8; LEN];
            let el = Issue1118Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Issue1118FixedFields { flags })
                .encoded_length_with_header();

            let mut tool_flags = ToolFlags::new(0);
            tool_flags.set_type(ty).set_match(mt).set_ordinary(ord);
            let mut tbuf = [0u8; LEN];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.flags(tool_flags);
            let tl = t.get_limit();
            assert_frames_eq(&format!("issue1118 bits={bits}"), &ebuf[..el], &tbuf[..tl]);
            assert_eq!(ebuf[8], bits);

            let decoded = Issue1118Decoder::try_from(&tbuf[..tl])?.flags();
            assert_eq!((decoded.is_type_(), decoded.is_match_(), decoded.is_ordinary()), (ty, mt, ord));
            let tool_header = message_header_codec::MessageHeaderDecoder::default()
                .wrap(ReadBuf::new(&ebuf[..el]), 0);
            let tool_decoded = ToolDec::default().header(tool_header, 0).flags();
            assert_eq!(
                (tool_decoded.get_type(), tool_decoded.get_match(), tool_decoded.get_ordinary()),
                (ty, mt, ord),
            );
        }
        println!("PASS: issue1118_keyword_set_choices");
        "###,
    );
}

/// Optional floats whose nullValue is +/-Infinity: `None` writes the infinity
/// image on both sides and each side decodes the other's as `None`; finite
/// values (including the opposite infinity) stay present.
#[test]
fn infinity_null_values_and_constants() {
    dual_encode_run(
        "infinity",
        &schema("floating-point-infinity-schema.xml"),
        "infinity",
        r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf,
            message_header_codec,
            infinity_values_codec::{
                InfinityValuesDecoder as ToolDec,
                InfinityValuesEncoder as ToolEnc,
            },
        };

        const LEN: usize = InfinityValuesEncoder::compute_length_with_header();
        let cases: [(Option<f32>, Option<f32>, Option<f64>, Option<f64>); 4] = [
            (None, None, None, None),
            (Some(1.5), Some(-1.5), Some(1.5), Some(-1.5)),
            (Some(f32::NEG_INFINITY), Some(f32::INFINITY), Some(f64::NEG_INFINITY), Some(f64::INFINITY)),
            (Some(-0.0), None, Some(0.25), None),
        ];
        for (fp, fneg, dp, dneg) in cases {
            let mut ebuf = [0xABu8; LEN];
            let el = InfinityValuesEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&InfinityValuesFixedFields {
                    float_positive_null: fp,
                    float_negative_null: fneg,
                    double_positive_null: dp,
                    double_negative_null: dneg,
                })
                .encoded_length_with_header();

            let mut tbuf = [0xABu8; LEN];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.float_positive_null_opt(fp)
                .float_negative_null_opt(fneg)
                .double_positive_null_opt(dp)
                .double_negative_null_opt(dneg);
            let tl = t.get_limit();
            let label = format!("infinity {fp:?} {fneg:?} {dp:?} {dneg:?}");
            assert_frames_eq(&label, &ebuf[..el], &tbuf[..tl]);

            let ergo = InfinityValuesDecoder::try_from(&tbuf[..tl])?;
            let ergo_values = (
                ergo.float_positive_null(),
                ergo.float_negative_null(),
                ergo.double_positive_null(),
                ergo.double_negative_null(),
            );
            assert_eq!(ergo_values, (fp, fneg, dp, dneg), "{label}: ergon decode");
            assert_eq!(ergo.float_positive_infinity().to_bits(), 0x7f80_0000);
            assert_eq!(ergo.float_negative_infinity().to_bits(), 0xff80_0000);
            assert_eq!(ergo.double_positive_infinity().to_bits(), 0x7ff0_0000_0000_0000);
            assert_eq!(ergo.double_negative_infinity().to_bits(), 0xfff0_0000_0000_0000);

            let tool_header = message_header_codec::MessageHeaderDecoder::default()
                .wrap(ReadBuf::new(&ebuf[..el]), 0);
            let tool = ToolDec::default().header(tool_header, 0);
            let tool_values = (
                tool.float_positive_null(),
                tool.float_negative_null(),
                tool.double_positive_null(),
                tool.double_negative_null(),
            );
            assert_eq!(tool_values, (fp, fneg, dp, dneg), "{label}: sbe-tool decode");
        }
        println!("PASS: infinity_null_values_and_constants");
        "###,
    );
}

// ── pin-time sbe-tool schemas ─────────────────────────────────────────────

/// An explicit message blockLength (11) larger than its fields (9) pads the
/// block before a group with a uint8 count.
#[test]
fn message_block_length_padding_and_group() {
    dual_encode_run(
        "message_block_length",
        &schema("message-block-length-test.xml"),
        "message_block_length",
        r###"
        use tool::{
            Encoder, WriteBuf,
            event_type::EventType as ToolEvent,
            message_header_codec,
            msg_name_codec::{MsgNameEncoder as ToolEnc, encoder::GrNameEncoder as ToolGroup},
        };

        const MAX_ENTRIES: u8 = 3;
        let mut epad = [0u8; MsgNameEncoder::compute_length_with_header(MAX_ENTRIES as usize)];
        let mut tpad = epad;
        for n in 0..=MAX_ENTRIES {
            let len = MsgNameEncoder::compute_length_with_header(usize::from(n));
            assert_eq!(len, 8 + 11 + 3 + usize::from(n) * 16, "n={n}: blockLength 11, entries 16");
            let (ebuf, tbuf) = (&mut epad[..len], &mut tpad[..len]);
            let mut event = EventType::default();
            event.choice0(true).choice7(n % 2 == 1);
            let el = MsgNameEncoder::wrap_and_apply_header(ebuf, 0)
                .fixed(&MsgNameFixedFields { field1: 0x0102_0304_0506_0708, field2: event })
                .gr_name(n, |g| {
                    for i in 0..n {
                        g.add(|ent| {
                            ent.gr_field1(u64::from(i) + 1).gr_field2(-i64::from(i));
                            Ok(())
                        })?;
                    }
                    Ok(())
                })?
                .encoded_length_with_header();
            assert_eq!(el, len);

            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.field_1(0x0102_0304_0506_0708);
            let mut tool_event = ToolEvent::new(0);
            tool_event.set_choice_0(true).set_choice_7(n % 2 == 1);
            t.field_2(tool_event);
            let mut g = t.gr_name_encoder(n, ToolGroup::default());
            for i in 0..n {
                assert_eq!(g.advance().unwrap(), Some(usize::from(i)));
                g.gr_field_1(u64::from(i) + 1).gr_field_2(-i64::from(i));
            }
            t = g.parent().unwrap();
            assert_eq!(t.get_limit(), len);
            assert_frames_eq(&format!("message_block_length n={n}"), &epad[..len], &tpad[..len]);
        }
        println!("PASS: message_block_length_padding_and_group");
        "###,
    );
}

#[test]
fn lower_case_bitset_choices() {
    dual_encode_run(
        "lower_case_bitset",
        &schema("message-with-lower-case-bitset.xml"),
        "lower_case_bitset",
        r###"
        use tool::{
            Encoder, WriteBuf,
            event_type::EventType as ToolEvent,
            message_header_codec,
            some_message_codec::SomeMessageEncoder as ToolEnc,
        };

        const LEN: usize = SomeMessageEncoder::compute_length_with_header();
        for bits in 0u8..32 {
            let on = |b: u8| bits & (1 << b) != 0;
            let mut event = EventType::default();
            event.a(on(0)).bb(on(1)).ccc(on(2)).d(on(3)).ee_eee(on(4));
            let mut ebuf = [0u8; LEN];
            let el = SomeMessageEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&SomeMessageFixedFields { my_event: event })
                .encoded_length_with_header();

            let mut tool_event = ToolEvent::new(0);
            tool_event.set_a(on(0)).set_bb(on(1)).set_ccc(on(2)).set_d(on(3)).set_ee_eee(on(4));
            let mut tbuf = [0u8; LEN];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.my_event(tool_event);
            let tl = t.get_limit();
            assert_frames_eq(&format!("lower_case_bitset bits={bits}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: lower_case_bitset_choices");
        "###,
    );
}

/// A message whose only field is a constant enum (`valueRef="engineType.gas"`)
/// is a header with an empty body on both sides.
#[test]
fn lower_case_enum_constant_message() {
    dual_encode_run(
        "lower_case_enum",
        &schema("value-ref-with-lower-case-enum.xml"),
        "lower_case_enum",
        r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf,
            engine_type::EngineType as ToolEngine,
            message_header_codec,
            some_message_codec::{SomeMessageDecoder as ToolDec, SomeMessageEncoder as ToolEnc},
        };

        const LEN: usize = SomeMessageEncoder::compute_length_with_header();
        let mut ebuf = [0u8; LEN];
        let el = SomeMessageEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&SomeMessageFixedFields {})
            .encoded_length_with_header();

        let mut tbuf = [0u8; LEN];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        let tl = t.get_limit();
        assert_frames_eq("lower_case_enum", &ebuf[..el], &tbuf[..tl]);

        assert_eq!(SomeMessageDecoder::try_from(&tbuf[..tl])?.engine_type(), EngineType::Gas);
        let tool_header = message_header_codec::MessageHeaderDecoder::default()
            .wrap(ReadBuf::new(&ebuf[..el]), 0);
        assert_eq!(ToolDec::default().header(tool_header, 0).engine_type(), ToolEngine::gas);
        println!("PASS: lower_case_enum_constant_message");
        "###,
    );
}

/// Messages introduced at schema versions 0 and 5 stamp the same header.
#[test]
fn since_version_filter_messages() {
    dual_encode_run(
        "since_version_filter",
        &schema("since-version-filter-schema.xml"),
        "since_version_filter",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            message_since_0_codec::MessageSince0Encoder as Tool0,
            message_since_5_codec::MessageSince5Encoder as Tool5,
        };

        for a in [0i32, -1, i32::MAX] {
            let mut ebuf = [0u8; MessageSince0Encoder::compute_length_with_header()];
            let el = MessageSince0Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&MessageSince0FixedFields { a })
                .encoded_length_with_header();
            let mut tbuf = [0u8; MessageSince0Encoder::compute_length_with_header()];
            let mut t = Tool0::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.a(a);
            let tl = t.get_limit();
            assert_frames_eq(&format!("since0 a={a}"), &ebuf[..el], &tbuf[..tl]);

            let mut ebuf = [0u8; MessageSince5Encoder::compute_length_with_header()];
            let el = MessageSince5Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&MessageSince5FixedFields { a })
                .encoded_length_with_header();
            let mut tbuf = [0u8; MessageSince5Encoder::compute_length_with_header()];
            let mut t = Tool5::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.a(a);
            let tl = t.get_limit();
            assert_frames_eq(&format!("since5 a={a}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: since_version_filter_messages");
        "###,
    );
}

/// Constant fields (on the message, in composites and in group entries) take
/// no wire space; only `a`, `e.w`, and each entry's `g` and `h.w` are written.
/// Each side decodes the other's frame, constants included.
#[test]
fn group_constant_fields_entries() {
    dual_encode_run(
        "group_constant_fields",
        &schema("group-with-constant-fields.xml"),
        "group_constant_fields",
        r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf,
            message_header_codec,
            model::Model as ToolModel,
            constants_galore_codec::{
                ConstantsGaloreDecoder as ToolDec,
                ConstantsGaloreEncoder as ToolEnc,
                encoder::FEncoder as ToolF,
            },
        };

        const MAX_ENTRIES: u16 = 3;
        let mut epad = [0xABu8; ConstantsGaloreEncoder::compute_length_with_header(MAX_ENTRIES as usize)];
        let mut tpad = epad;
        for n in 0..=MAX_ENTRIES {
            let len = ConstantsGaloreEncoder::compute_length_with_header(usize::from(n));
            assert_eq!(len, 8 + 2 + 4 + usize::from(n) * 2, "n={n}: sbe-tool's blocks are 2 bytes");
            let (ebuf, tbuf) = (&mut epad[..len], &mut tpad[..len]);
            let el = ConstantsGaloreEncoder::wrap_and_apply_header(ebuf, 0)
                .fixed(&ConstantsGaloreFixedFields { a: 7, e: CompositeWithConst::new(9) })
                .f(n, |g| {
                    for i in 0..n as u8 {
                        g.add(|ent| {
                            ent.g(i).h(CompositeWithConst::new(i + 100));
                            Ok(())
                        })?;
                    }
                    Ok(())
                })?
                .encoded_length_with_header();
            assert_eq!(el, len);

            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.a(7);
            let mut e = t.ee_ncoder();
            e.w(9);
            t = e.parent().unwrap();
            let mut g = t.fe_ncoder(n, ToolF::default());
            for i in 0..n as u8 {
                assert_eq!(g.advance().unwrap(), Some(usize::from(i)));
                g.g(i);
                let mut h = g.he_ncoder();
                h.w(i + 100);
                g = h.parent().unwrap();
            }
            t = g.parent().unwrap();
            assert_eq!(t.get_limit(), len);
            let (ebuf, tbuf) = (&epad[..len], &tpad[..len]);
            assert_frames_eq(&format!("group_constant_fields n={n}"), ebuf, tbuf);

            let ergo = ConstantsGaloreDecoder::try_from(tbuf)?;
            let e = ergo.e_value();
            assert_eq!(
                (ergo.a(), ergo.b(), ergo.c(), ergo.d(), e.w(), e.x(), e.y()),
                (7, 9000, Model::C, 9000, 9, 250, 9000),
            );
            let mut seen = 0u8;
            for entry in ergo.f()? {
                let h = entry.h_value();
                assert_eq!(
                    (entry.g(), h.w(), h.x(), h.y(), entry.i(), entry.j(), entry.k(), entry.l()),
                    (seen, seen + 100, 250, 9000, 9000, 9000, Model::C, "Huzzah"),
                );
                seen += 1;
            }
            assert_eq!(u16::from(seen), n);

            let tool_header = message_header_codec::MessageHeaderDecoder::default()
                .wrap(ReadBuf::new(ebuf), 0);
            let tool = ToolDec::default().header(tool_header, 0);
            assert_eq!((tool.a(), tool.b(), tool.c(), tool.d()), (7, 9000, ToolModel::C, 9000));
            let mut e = tool.ed_ecoder();
            assert_eq!((e.w(), e.x(), e.y()), (9, 250, 9000));
            let tool = e.parent().unwrap();
            let mut f = tool.fd_ecoder();
            assert_eq!(f.count(), n);
            for i in 0..n as u8 {
                assert_eq!(f.advance().unwrap(), Some(usize::from(i)));
                assert_eq!(
                    (f.g(), f.i(), f.j(), f.k(), f.l()),
                    (i, 9000, 9000, ToolModel::C, &b"Huzzah"[..]),
                );
                let mut h = f.hd_ecoder();
                assert_eq!((h.w(), h.x(), h.y()), (i + 100, 250, 9000));
                f = h.parent().unwrap();
            }
            assert_eq!(f.advance().unwrap(), None);
        }
        println!("PASS: group_constant_fields_entries");
        "###,
    );
}

// ── issue987 composite ────────────────────────────────────────────────────

#[test]
fn issue987_composite_field() {
    dual_encode_run(
        "issue987",
        &schema("issue987.xml"),
        "issue987",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            issue_987_codec::Issue987Encoder as ToolEnc,
        };

        for (old, f1, f2) in [(0u16, 0u16, 0u32), (1, 2, 3), (100, 200, 300)] {
            let mut ebuf = [0u8; 64];
            let e = Issue987Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Issue987FixedFields { old_field: old, new_field: NewComposite::new(f1, f2) });
            let el = Issue987Encoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 64];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.old_field(old);
            let mut c = t.new_field_encoder();
            c.f1(f1).f2(f2);
            t = c.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(&format!("issue987 {old}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: issue987_composite_field");
        "###,
    );
}

// ── issue972 optional composite ───────────────────────────────────────────

#[test]
fn issue972_optional_composite() {
    dual_encode_run(
        "issue972",
        &schema("issue972.xml"),
        "issue972",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            issue_972_codec::Issue972Encoder as ToolEnc,
        };

        // present
        {
            let mut ebuf = [0u8; 64];
            let e = Issue972Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Issue972FixedFields { old_field: 9, new_field: Some(NewComposite::new(Some(1), Some(2))) });
            let el = Issue972Encoder::ENCODED_LENGTH;
            let mut tbuf = [0u8; 64];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.old_field(9);
            let mut c = t.new_field_encoder();
            c.f1(1).f2(2);
            t = c.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq("issue972 present", &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: issue972_optional_composite");
        "###,
    );
}

// ── issue895 optional float/double BE (present values only) ───────────────

#[test]
fn issue895_optional_floats() {
    dual_encode_run(
        "issue895",
        &schema("issue895.xml"),
        "issue895",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            issue_895_codec::{
                Issue895Decoder as ToolDec,
                Issue895Encoder as ToolEnc,
            },
        };

        // Present floats.
        for (f, d) in [(1.0f32, 2.0f64), (3.14, -2.5), (-0.0, 0.0)] {
            let mut ebuf = [0u8; 64];
            let e = Issue895Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Issue895FixedFields { optional_float: Some(f), optional_double: Some(d) });
            let el = Issue895Encoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 64];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.optional_float(f);
            t.optional_double(d);
            let tl = t.get_limit();
            assert_frames_eq(&format!("issue895 {f} {d}"), &ebuf[..el], &tbuf[..tl]);

            let ergo_from_tool = Issue895Decoder::try_from(&tbuf[..tl])?;
            assert_eq!(ergo_from_tool.optional_float(), Some(f));
            assert_eq!(ergo_from_tool.optional_double(), Some(d));

            let tool_header = tool::message_header_codec::MessageHeaderDecoder::default()
                .wrap(tool::ReadBuf::new(&ebuf[..el]), 0);
            let tool_from_ergo = ToolDec::default().header(tool_header, 0);
            assert_eq!(tool_from_ergo.optional_float(), Some(f));
            assert_eq!(tool_from_ergo.optional_double(), Some(d));
        }
        // None / null sentinels on a dirty buffer — FixedFields writes the
        // schema null image so ergo matches sbe-tool nullify.
        {
            let mut ebuf = [0xABu8; 64];
            let _ = Issue895Encoder::wrap_and_apply_header(&mut ebuf, 0).fixed(
                &Issue895FixedFields {
                    optional_float: None,
                    optional_double: None,
                },
            );
            let el = Issue895Encoder::ENCODED_LENGTH;
            let mut tbuf = [0xABu8; 64];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.nullify_optional_fields();
            let tl = t.get_limit();
            assert_frames_eq("issue895 nulls", &ebuf[..el], &tbuf[..tl]);
            let dec = Issue895Decoder::try_from(&ebuf[..el])?;
            assert_eq!(dec.optional_float(), None);
            assert_eq!(dec.optional_double(), None);
        }
        println!("PASS: issue895_optional_floats");
        "###,
    );
}

// ── optional_enum_nullify ─────────────────────────────────────────────────

#[test]
fn optional_enum_nullify_values() {
    dual_encode_run(
        "optional_enum_nullify",
        &schema("optional_enum_nullify.xml"),
        "optional_enum_nullify",
        r###"
        use tool::{
            Encoder, WriteBuf,
            enum_type::EnumType as ToolEnum,
            message_header_codec,
            optional_encoding_enum_type,
            optional_enum_nullify_codec::OptionalEnumNullifyEncoder as ToolEnc,
        };

        {
            let mut ebuf = [0u8; 128];
            let e = OptionalEnumNullifyEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&OptionalEnumNullifyFixedFields {
                    optional_enum: None,
                    required_enum_from_optional_type: OptionalEncodingEnumType::NullVal,
                    optional_composite: OptionalComposite::new(None),
                });
            // optional composite: leave zero / tool nullify
            let el = OptionalEnumNullifyEncoder::ENCODED_LENGTH;
            let mut tbuf = [0u8; 128];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.nullify_optional_fields();
            // `requiredEnumFromOptionalType` is a REQUIRED field, so
            // nullify_optional_fields() leaves it untouched while ergon's
            // FixedFields must write it. Both arms write the same value so the
            // comparison covers identical logical work.
            t.required_enum_from_optional_type(
                optional_encoding_enum_type::OptionalEncodingEnumType::NullVal,
            );
            let tl = t.get_limit();
            assert_frames_eq("opt_enum null", &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: optional_enum_nullify_values");
        "###,
    );
}

#[test]
fn composite_optional_enums_have_the_same_null_image() {
    dual_encode_run(
        "composite_optional_enum_nulls",
        &schema("composite-optional-enums.xml"),
        "composite_optional_enums",
        r###"
        use tool::{
            Encoder, WriteBuf, message_header_codec,
            quote_codec::QuoteEncoder as ToolEnc,
        };

        const LEN: usize = QuoteEncoder::ENCODED_LENGTH;
        let mut ergo = [0xABu8; LEN];
        QuoteEncoder::wrap_and_apply_header(&mut ergo, 0).apply_nulls();

        let mut tool = [0xABu8; LEN];
        let mut enc = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tool), message_header_codec::ENCODED_LENGTH)
            .header(0)
            .parent()?;
        enc.nullify_optional_fields();
        let len = enc.get_limit();

        assert_frames_eq("optional enums in a composite", &ergo, &tool[..len]);
        assert_eq!(&ergo[QuoteEncoder::HEADER_LENGTH..], &[0xff, 0xfe, 0xff]);
        "###,
    );
}

/// A field with no `presence` takes the `<enum>`'s own, so nullifying the
/// optional fields writes the enum's null there. `presence="required"` on the
/// field wins, and an `encodingType` typedef's presence does not count.
#[test]
fn field_presence_from_its_enum_has_the_same_null_image() {
    dual_encode_run(
        "field_presence_from_enum_nulls",
        &schema("composite-optional-enums.xml"),
        "composite_optional_enums",
        r###"
        use tool::{
            Encoder, WriteBuf, message_header_codec,
            order_codec::OrderEncoder as ToolEnc,
        };

        const LEN: usize = OrderEncoder::HEADER_LENGTH + OrderEncoder::BLOCK_LENGTH;
        let mut ergo = [0xABu8; LEN];
        OrderEncoder::wrap_and_apply_header(&mut ergo, 0).apply_nulls();

        let mut tool = [0xABu8; LEN];
        let mut enc = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tool), message_header_codec::ENCODED_LENGTH)
            .header(0)
            .parent()?;
        enc.nullify_optional_fields();
        assert_eq!(enc.get_limit(), LEN);

        assert_eq!(ergo, tool, "side, requiredSide, route, optionalSide");
        assert_eq!(&ergo[OrderEncoder::HEADER_LENGTH..], &[200, 0xAB, 0xAB, 0xAB, 200]);
        "###,
    );
}

/// The same field is an `Option` in `fixed(..)` and is nulled by `add` in a
/// group entry; whole frames match sbe-tool's, which reads the nulls back.
#[test]
fn field_presence_from_its_enum_encodes_the_same_frame() {
    dual_encode_run(
        "field_presence_from_enum_frame",
        &schema("composite-optional-enums.xml"),
        "composite_optional_enums",
        r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf, message_header_codec,
            order_codec::{
                OrderDecoder as ToolDec, OrderEncoder as ToolEnc, encoder::LegsEncoder,
            },
            route::Route as ToolRoute, side::Side as ToolSide,
        };

        for side in [None, Some(Side::Buy)] {
            let mut ergo = [0xABu8; 64];
            let len = OrderEncoder::wrap_and_apply_header(&mut ergo, 0)
                .fixed(&OrderFixedFields {
                    side,
                    required_side: Side::Buy,
                    route: Route::Lit,
                    optional_side: None,
                })
                .legs(1, |g| g.add(|e| { e.required_side(Side::Buy); Ok(()) }))?
                .encoded_length_with_header();

            let mut tool = [0u8; 64];
            let mut enc = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tool), message_header_codec::ENCODED_LENGTH)
                .header(0)
                .parent()?;
            enc.nullify_optional_fields();
            enc.side_opt(side.map(|_| ToolSide::Buy));
            enc.required_side(ToolSide::Buy);
            enc.route(ToolRoute::Lit);
            let mut legs = enc.legs_encoder(1, LegsEncoder::default());
            legs.advance()?;
            legs.nullify_optional_fields();
            legs.required_side(ToolSide::Buy);
            let enc = legs.parent()?;
            let tool_len = enc.get_limit();
            assert_frames_eq("own enum presence", &ergo[..len], &tool[..tool_len]);

            let header = ToolDec::default()
                .wrap(ReadBuf::new(&ergo[..len]), message_header_codec::ENCODED_LENGTH, 5, 0);
            let expected = if side.is_some() { ToolSide::Buy } else { ToolSide::NullVal };
            assert_eq!(header.side(), expected);
            let mut legs = header.legs_decoder();
            legs.advance()?;
            assert_eq!((legs.side(), legs.required_side()), (ToolSide::NullVal, ToolSide::Buy));
        }
        "###,
    );
}

// ── group_null_init ───────────────────────────────────────────────────────

/// ergon encodes over a garbage-filled buffer setting only `req` at every
/// location; sbe-tool encodes over a zeroed one, calling
/// `nullify_optional_fields()` on the message and every entry. sbe-tool's
/// nullify covers optional scalars, enums and composite members but not
/// optional arrays, so its arm writes the array nulls explicitly. The frames
/// must be identical, and sbe-tool must read every ergon optional as null.
const GROUP_NULL_INIT_BODY: &str = r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf,
            message_header_codec,
            msg_codec::{
                MsgDecoder as ToolDec, MsgEncoder as ToolEnc,
                encoder::{CellsEncoder as ToolCells, RowsEncoder as ToolRows},
            },
            side::Side as ToolSide,
        };
        const N: u16 = 2;

        let mut ebuf = [0xABu8; 1024];
        let el = MsgEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&MsgFixedFields {
                req: 1,
                opt_scalar: None,
                opt_enum: None,
                opt_small: None,
                opt_pair: None,
                opt_wide: None,
                opt_text: None,
                opt_comp: None,
                opt_nest: None,
                opt_late: None,
            })
            .rows(N, |g| {
                for i in 0..N {
                    g.add(|mut e| {
                        e.req(10 + u32::from(i));
                        e.cells(N, |g| {
                            for j in 0..N {
                                g.add(|e| {
                                    e.req(100 + u32::from(i * N + j));
                                    Ok(())
                                })?;
                            }
                            Ok(())
                        })
                    })?;
                }
                Ok(())
            })?
            .encoded_length_with_header();

        macro_rules! tool_nulls {
            ($enc:expr) => {{
                $enc.nullify_optional_fields();
                $enc.opt_small(&[u8::MAX; 4]);
                $enc.opt_pair(&[u16::MAX; 2]);
                $enc.opt_wide(&[i32::MIN; 4]);
                $enc.opt_text(&[0u8; 12]);
                $enc.opt_late(&[u16::MAX; 2]);
            }};
        }
        let mut tbuf = [0u8; 1024];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        tool_nulls!(t);
        t.req(1);
        let mut rows = t.rows_encoder(N, ToolRows::default());
        for i in 0..N {
            assert_eq!(rows.advance().unwrap(), Some(usize::from(i)));
            tool_nulls!(rows);
            rows.req(10 + u32::from(i));
            let mut cells = rows.cells_encoder(N, ToolCells::default());
            for j in 0..N {
                assert_eq!(cells.advance().unwrap(), Some(usize::from(j)));
                tool_nulls!(cells);
                cells.req(100 + u32::from(i * N + j));
            }
            rows = cells.parent().unwrap();
        }
        t = rows.parent().unwrap();
        let tl = t.get_limit();
        assert_frames_eq("group null images", &ebuf[..el], &tbuf[..tl]);

        macro_rules! assert_tool_nulls {
            ($dec:expr) => {{
                assert_eq!($dec.opt_scalar(), None);
                assert_eq!($dec.opt_enum(), ToolSide::NullVal);
                assert_eq!($dec.opt_small(), [u8::MAX; 4]);
                assert_eq!($dec.opt_pair(), [u16::MAX; 2]);
                assert_eq!($dec.opt_wide(), [i32::MIN; 4]);
                assert_eq!($dec.opt_text(), [0u8; 12]);
                assert_eq!($dec.opt_late(), [u16::MAX; 2]);
                let mut comp = $dec.opt_comp_decoder();
                assert_eq!((comp.lo(), comp.hi()), (None, 0));
                let mut nest = comp.parent().unwrap().opt_nest_decoder();
                assert_eq!(nest.tag(), None);
                let mut inner = nest.inner_decoder();
                assert_eq!((inner.lo(), inner.hi()), (None, 0));
                nest = inner.parent().unwrap();
                nest.parent().unwrap()
            }};
        }
        let header = message_header_codec::MessageHeaderDecoder::default()
            .wrap(ReadBuf::new(&ebuf[..el]), 0);
        let d = ToolDec::default().header(header, 0);
        assert_eq!(d.req(), 1);
        let d = assert_tool_nulls!(d);
        let mut rows = d.rows_decoder();
        assert_eq!(rows.count(), N);
        for i in 0..N {
            assert_eq!(rows.advance().unwrap(), Some(usize::from(i)));
            assert_eq!(rows.req(), 10 + u32::from(i));
            rows = assert_tool_nulls!(rows);
            let mut cells = rows.cells_decoder();
            assert_eq!(cells.count(), N);
            for j in 0..N {
                assert_eq!(cells.advance().unwrap(), Some(usize::from(j)));
                assert_eq!(cells.req(), 100 + u32::from(i * N + j));
                cells = assert_tool_nulls!(cells);
            }
            assert_eq!(cells.advance().unwrap(), None);
            rows = cells.parent().unwrap();
        }
        assert_eq!(rows.advance().unwrap(), None);
"###;

#[test]
fn group_null_init_le_entries_match_sbe_tool_nullify() {
    dual_encode_run(
        "group_null_init_le",
        &schema("group-null-init-le-schema.xml"),
        "group_null_init_le",
        GROUP_NULL_INIT_BODY,
    );
}

#[test]
fn group_null_init_be_entries_match_sbe_tool_nullify() {
    dual_encode_run(
        "group_null_init_be",
        &schema("group-null-init-be-schema.xml"),
        "group_null_init_be",
        GROUP_NULL_INIT_BODY,
    );
}

// ── new_order_single ──────────────────────────────────────────────────────

#[test]
fn new_order_single_payload() {
    dual_encode_run(
        "new_order_single",
        &schema("new-order-single-schema.xml"),
        "new_order_single",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            new_order_single_codec::NewOrderSingleEncoder as ToolEnc,
            ord_type_enum::OrdTypeEnum as ToolOrd,
            side_enum::SideEnum as ToolSide,
        };

        // Zero buffers + set only required fixed fields (no optional price).
        let mut ebuf = [0u8; 256];
        let e = NewOrderSingleEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&NewOrderSingleFixedFields {
                cl_ord_id: *b"CLORD001",
                account: *b"ACCT0001",
                symbol: *b"EURUSD  ",
                side: SideEnum::Buy,
                ord_type: OrdTypeEnum::Limit,
                order_qty: QtyEncoding::new(100),
                // unset pre-`fixed()`; keep the zero wire image so the parity
                // bytes are unchanged (zero mantissa, not the null image).
                price: OptionalDecimalEncoding::new(Some(0)),
                stop_px: OptionalDecimalEncoding::new(Some(0)),
                transact_time: 0,
            });
        let el = NewOrderSingleEncoder::ENCODED_LENGTH;

        let mut tbuf = [0u8; 256];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        t.cl_ord_id(b"CLORD001");
        t.account(b"ACCT0001");
        t.symbol(b"EURUSD  ");
        t.side(ToolSide::Buy);
        t.ord_type(ToolOrd::Limit);
        {
            let mut q = t.order_qty_encoder();
            q.mantissa(100);
            t = q.parent().unwrap();
        }
        let tl = t.get_limit();
        assert_frames_eq("nos", &ebuf[..el], &tbuf[..tl]);
        println!("PASS: new_order_single_payload");
        "###,
    );
}

// ── extension + bench_car empty ───────────────────────────────────────────

#[test]
fn extension_car_empty() {
    dual_encode_run(
        "extension_car_empty",
        &schema("example-extension-schema.xml"),
        "extension",
        r###"
        use tool::{
            Encoder, WriteBuf,
            boolean_type::BooleanType as ToolBool,
            boost_type::BoostType as ToolBoost,
            car_codec::encoder::{
                CarEncoder as ToolEnc, FuelFiguresEncoder, PerformanceFiguresEncoder,
            },
            message_header_codec,
            model::Model as ToolModel,
            optional_extras::OptionalExtras as ToolExtras,
        };

        let mut ebuf = [0u8; 256];
        let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&CarFixedFields { serial_number: 1, model_year: 2000, available: false.into(), code: Model::B, some_numbers: [0; 4], vehicle_code: [0; 6], extras: OptionalExtras::default(), engine: Engine::new(0, 0, [0; 3], 0, false.into(), Booster::new(BoostType::TURBO, 0)), cup_holder_count: Some(0), uuid: Some([0i64; 2]) });
        let e = e.fuel_figures(0, |_| Ok(()))?;
        let e = e.performance_figures(0, |_| Ok(()))?;
        let e = e.manufacturer(b"")?;
        let e = e.model(b"")?;
        let e = e.activation_code(b"")?;
        let el = e.encoded_length_with_header();

        let mut tbuf = [0u8; 256];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        t.serial_number(1)
            .model_year(2000)
            .available(ToolBool::F)
            .code(ToolModel::B)
            .some_numbers(&[0; 4])
            .vehicle_code(&[0; 6])
            .extras(ToolExtras::default());
        let mut eng = t.engine_encoder();
        eng.capacity(0).num_cylinders(0).manufacturer_code(&[0; 3]).efficiency(0).booster_enabled(ToolBool::F);
        let mut boost = eng.booster_encoder();
        boost.boost_type(ToolBoost::TURBO).horse_power(0);
        eng = boost.parent().unwrap();
        t = eng.parent().unwrap();
        let mut fuel = FuelFiguresEncoder::default();
        fuel = t.fuel_figures_encoder(0, fuel);
        t = fuel.parent().unwrap();
        let mut perf = PerformanceFiguresEncoder::default();
        perf = t.performance_figures_encoder(0, perf);
        t = perf.parent().unwrap();
        t.manufacturer("").model("").activation_code(b"");
        let tl = t.get_limit();
        assert_frames_eq("extension empty", &ebuf[..el], &tbuf[..tl]);

        // Non-trivial: one fuel entry with non-zero data
        {
            let mut ebuf = [0u8; 512];
            let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&CarFixedFields { serial_number: 42, model_year: 2021, available: true.into(), code: Model::A, some_numbers: [1, 2, 3, 4], vehicle_code: *b"EXT123", extras: OptionalExtras::default(), engine: Engine::new(2000, 6, *b"XYZ", 20, true.into(), Booster::new(BoostType::NITROUS, 200)), cup_holder_count: Some(0), uuid: Some([0i64; 2]) });
            let e = e.fuel_figures(1, |g| {
                g.add(|mut ent| {
                    ent.speed(60).mpg(25.5);
                    ent.usage_description(b"ext-hwy")
                })?;
                Ok(())
            })?;
            let e = e.performance_figures(0, |_| Ok(()))?;
            let e = e.manufacturer(b"ExtCo")?;
            let e = e.model(b"ExtModel")?;
            let e = e.activation_code(b"ex")?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.serial_number(42).model_year(2021).available(ToolBool::T).code(ToolModel::A)
                .some_numbers(&[1, 2, 3, 4]).vehicle_code(b"EXT123").extras(ToolExtras::default());
            let mut eng = t.engine_encoder();
            eng.capacity(2000).num_cylinders(6).manufacturer_code(b"XYZ").efficiency(20).booster_enabled(ToolBool::T);
            let mut boost = eng.booster_encoder();
            boost.boost_type(ToolBoost::NITROUS).horse_power(200);
            eng = boost.parent().unwrap();
            t = eng.parent().unwrap();
            let mut fuel = FuelFiguresEncoder::default();
            fuel = t.fuel_figures_encoder(1, fuel);
            assert_eq!(Some(0), fuel.advance().unwrap());
            fuel.speed(60).mpg(25.5).usage_description(b"ext-hwy");
            t = fuel.parent().unwrap();
            let mut perf = PerformanceFiguresEncoder::default();
            perf = t.performance_figures_encoder(0, perf);
            t = perf.parent().unwrap();
            t.manufacturer("ExtCo").model("ExtModel").activation_code(b"ex");
            let tl = t.get_limit();
            assert_frames_eq("extension non-trivial", &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: extension_car_empty");
        "###,
    );
}

#[test]
fn bench_car_empty() {
    dual_encode_run(
        "bench_car_empty",
        &schema("car.xml"),
        "bench_car",
        r###"
        use tool::{
            Encoder, WriteBuf,
            boolean_type::BooleanType as ToolBool,
            car_codec::encoder::{
                CarEncoder as ToolEnc, FuelFiguresEncoder, PerformanceFiguresEncoder,
            },
            message_header_codec,
            model::Model as ToolModel,
            optional_extras::OptionalExtras as ToolExtras,
        };

        // car.xml: someNumbers=[i32;5], no activationCode; manufacturer/model are last var-data.
        let mut ebuf = [0u8; 256];
        let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&CarFixedFields { serial_number: 1, model_year: 2000, available: false.into(), code: Model::B, some_numbers: [0; 5], vehicle_code: [0; 6], extras: OptionalExtras::default(), engine: Engine::new(0, 0, [0; 3]) });
        let e = e.fuel_figures(0, |_| Ok(()))?;
        let e = e.performance_figures(0, |_| Ok(()))?;
        let e = e.manufacturer(b"")?;
        let e = e.model(b"")?;
        let el = e.encoded_length_with_header();

        let mut tbuf = [0u8; 256];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        t.serial_number(1)
            .model_year(2000)
            .available(ToolBool::F)
            .code(ToolModel::B)
            .some_numbers(&[0; 5])
            .vehicle_code(&[0; 6])
            .extras(ToolExtras::default());
        let mut eng = t.engine_encoder();
        eng.capacity(0).num_cylinders(0).manufacturer_code(&[0; 3]);
        t = eng.parent().unwrap();
        let mut fuel = FuelFiguresEncoder::default();
        fuel = t.fuel_figures_encoder(0, fuel);
        t = fuel.parent().unwrap();
        let mut perf = PerformanceFiguresEncoder::default();
        perf = t.performance_figures_encoder(0, perf);
        t = perf.parent().unwrap();
        t.manufacturer(b"").model(b"");
        let tl = t.get_limit();
        assert_frames_eq("bench_car empty", &ebuf[..el], &tbuf[..tl]);

        // Non-trivial: one fuel entry with non-zero data
        {
            let mut ebuf = [0u8; 512];
            let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&CarFixedFields { serial_number: 7, model_year: 2022, available: true.into(), code: Model::A, some_numbers: [1, 2, 3, 4, 5], vehicle_code: *b"BNCHMK", extras: OptionalExtras::default(), engine: Engine::new(3000, 8, *b"BMW") });
            let e = e.fuel_figures(1, |g| {
                g.add(|mut ent| {
                    ent.speed(80).mpg(18.5);
                    Ok(())
                })?;
                Ok(())
            })?;
            let e = e.performance_figures(0, |_| Ok(()))?;
            let e = e.manufacturer(b"BMW")?;
            let e = e.model(b"M3")?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.serial_number(7).model_year(2022).available(ToolBool::T).code(ToolModel::A)
                .some_numbers(&[1, 2, 3, 4, 5]).vehicle_code(b"BNCHMK").extras(ToolExtras::default());
            let mut eng = t.engine_encoder();
            eng.capacity(3000).num_cylinders(8).manufacturer_code(b"BMW");
            t = eng.parent().unwrap();
            let mut fuel = FuelFiguresEncoder::default();
            fuel = t.fuel_figures_encoder(1, fuel);
            assert_eq!(Some(0), fuel.advance().unwrap());
            fuel.speed(80).mpg(18.5);
            t = fuel.parent().unwrap();
            let mut perf = PerformanceFiguresEncoder::default();
            perf = t.performance_figures_encoder(0, perf);
            t = perf.parent().unwrap();
            t.manufacturer(b"BMW").model(b"M3");
            let tl = t.get_limit();
            assert_frames_eq("bench_car non-trivial", &ebuf[..el], &tbuf[..tl]);
        }

        // Stress uint16 numInGroup + uint32 var-data length: 300 entries in
        // fuel_figures (proves uint16 width), long manufacturer (proves uint32).
        {
            let n: u16 = 300;
            let long_mfr: Vec<u8> = std::iter::repeat(b'X').take(500).collect(); // >255, needs uint32

            // Ergon encode
            let mut ebuf = vec![0u8; 65536];
            let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&CarFixedFields { serial_number: 1, model_year: 2000, available: false.into(), code: Model::A, some_numbers: [0; 5], vehicle_code: [0; 6], extras: OptionalExtras::default(), engine: Engine::new(0, 0, [0; 3]) });
            let e = e.fuel_figures(n, |g| {
                for i in 0..n {
                    g.add(|mut ent| {
                        ent.speed(i).mpg((i as f32) * 0.5);
                        Ok(())
                    })?;
                }
                Ok(())
            }).unwrap();
            let e = e.performance_figures(0, |_| Ok(())).unwrap();
            let e = e.manufacturer(&long_mfr).unwrap();
            let e = e.model(b"").unwrap();
            let el = e.encoded_length_with_header();

            // sbe-tool encode
            let mut tbuf = vec![0u8; 65536];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.serial_number(1).model_year(2000).available(ToolBool::F).code(ToolModel::A)
                .some_numbers(&[0; 5]).vehicle_code(&[0; 6]).extras(ToolExtras::default());
            let mut eng = t.engine_encoder();
            eng.capacity(0).num_cylinders(0).manufacturer_code(&[0; 3]);
            t = eng.parent().unwrap();
            let mut fuel = FuelFiguresEncoder::default();
            fuel = t.fuel_figures_encoder(n, fuel);
            for i in 0..n {
                assert_eq!(fuel.advance().unwrap(), Some(i as usize));
                fuel.speed(i).mpg((i as f32) * 0.5);
            }
            t = fuel.parent().unwrap();
            let mut perf = PerformanceFiguresEncoder::default();
            perf = t.performance_figures_encoder(0, perf);
            t = perf.parent().unwrap();
            t.manufacturer(&long_mfr);
            t.model(b"");
            let tl = t.get_limit();
            assert_frames_eq(
                &format!("bench_car uint16_group_n={n}_uint32_vardata_len={}", long_mfr.len()),
                &ebuf[..el],
                &tbuf[..tl],
            );
        }
        println!("PASS: bench_car_empty");
        "###,
    );
}

// ── encoding_types ────────────────────────────────────────────────────────

#[test]
fn encoding_types_message1() {
    dual_encode_run(
        "encoding_types",
        &schema("encoding-types-schema.xml"),
        "encoding_types",
        r###"
        use tool::{
            Encoder, WriteBuf,
            ec_har::EChar as ToolEChar,
            eu_int_8::EUInt8 as ToolEUInt8,
            message_header_codec,
            message_1_codec::Message1Encoder as ToolEnc,
            su_int_8::SUInt8 as ToolS8,
            su_int_16::SUInt16 as ToolS16,
            su_int_32::SUInt32 as ToolS32,
            su_int_64::SUInt64 as ToolS64,
        };

        // Non-trivial: set every enum/set field (and body messageHeader).
        let cases = [
            (EChar::ValueA, EUInt8::Value1, true, false, true, false, true),
            (EChar::ValueB, EUInt8::Value10, false, true, true, true, false),
        ];
        for (i, (ec, e8, b0, b6, b15, b16, b26)) in cases.iter().enumerate() {
            let mut ebuf = [0u8; 128];
            let mut s8 = SUInt8::default();
            s8.bit0(*b0);
            s8.bit6(*b6);
            let mut s16 = SUInt16::default();
            s16.bit0(*b0);
            s16.bit15(*b15);
            let mut s32 = SUInt32::default();
            s32.bit0(*b0);
            s32.bit16(*b16);
            s32.bit26(*b26);
            let mut s64 = SUInt64::default();
            s64.bit0(*b0);
            s64.bit16(*b16);
            s64.bit26(*b26);
            let _e = Message1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Message1FixedFields {
                    header: MessageHeader::new(
                        Message1Encoder::BLOCK_LENGTH as u16,
                        Message1Encoder::TEMPLATE_ID,
                        Message1Encoder::SCHEMA_ID,
                        Message1Encoder::SCHEMA_VERSION,
                    ),
                    ec: *ec,
                    e8: *e8,
                    s8,
                    s16,
                    s32,
                    s64,
                });
            let el = Message1Encoder::BLOCK_LENGTH + Message1Encoder::HEADER_LENGTH;

            let mut tbuf = [0u8; 128];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            {
                let mut h = t.header_encoder();
                h.block_length(tool::message_1_codec::SBE_BLOCK_LENGTH)
                    .template_id(tool::message_1_codec::SBE_TEMPLATE_ID)
                    .schema_id(tool::SBE_SCHEMA_ID)
                    .version(tool::SBE_SCHEMA_VERSION);
                t = h.parent().unwrap();
            }
            t.ec(match ec {
                EChar::ValueA => ToolEChar::ValueA,
                EChar::ValueB => ToolEChar::ValueB,
                _ => ToolEChar::ValueA,
            });
            t.e8(match e8 {
                EUInt8::Value1 => ToolEUInt8::Value1,
                EUInt8::Value10 => ToolEUInt8::Value10,
                _ => ToolEUInt8::Value1,
            });
            let mut ts8 = ToolS8::default();
            ts8.set_bit_0(*b0).set_bit_6(*b6);
            t.s8(ts8);
            let mut ts16 = ToolS16::default();
            ts16.set_bit_0(*b0).set_bit_15(*b15);
            t.s16(ts16);
            let mut ts32 = ToolS32::default();
            ts32.set_bit_0(*b0).set_bit_16(*b16).set_bit_26(*b26);
            t.s32(ts32);
            let mut ts64 = ToolS64::default();
            ts64.set_bit_0(*b0).set_bit_16(*b16).set_bit_26(*b26);
            t.s64(ts64);
            let tl = t.get_limit();
            assert_frames_eq(&format!("encoding_types case {i}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: encoding_types_message1");
        "###,
    );
}

#[test]
fn block_length_message4_var_data() {
    dual_encode_run(
        "block_length",
        &schema("block-length-schema.xml"),
        "block_length",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            message_4_codec::Message4Encoder as ToolEnc,
        };

        // Message4: blockLength=64 body + EncryptedNewPassword var-data.
        // Non-trivial: body header field + non-empty password (and empty).
        let long_pw = b"xxxxxxxxxxxxxxxxxxxx"; // 20 bytes
        for (i, pw) in [b"" as &[u8], b"secret", long_pw].iter().enumerate() {
            let pw: &[u8] = pw;
            let mut ebuf = [0u8; 512];
            let e = Message4Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Message4FixedFields {
                    header: MessageHeader::new(
                Message4Encoder::BLOCK_LENGTH as u16,
                Message4Encoder::TEMPLATE_ID,
                Message4Encoder::SCHEMA_ID,
                Message4Encoder::SCHEMA_VERSION,
                    ),
                });
            let e = e.encrypted_new_password(pw)?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            {
                let mut h = t.header_encoder();
                h.block_length(tool::message_4_codec::SBE_BLOCK_LENGTH)
                    .template_id(tool::message_4_codec::SBE_TEMPLATE_ID)
                    .schema_id(tool::SBE_SCHEMA_ID)
                    .version(tool::SBE_SCHEMA_VERSION);
                t = h.parent().unwrap();
            }
            t.encrypted_new_password(pw);
            let tl = t.get_limit();
            assert_frames_eq(&format!("block_length m4 pw_case={i}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: block_length_message4_var_data");
        "###,
    );
}

#[test]
fn block_length_no_block_length_message1() {
    dual_encode_run(
        "block_length_m1",
        &schema("block-length-schema.xml"),
        "block_length",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            message_1_codec::{
                Message1Encoder as T1,
                encoder::GroupEncoder as T1G,
            },
        };

        // Message1: no blockLength set on message or group.
        // Header is a composite field, group with F1+F2.
        for n in [0u8, 1, 3] {
            let mut ebuf = [0u8; 512];
            let e = Message1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Message1FixedFields {
                    header: MessageHeader::new(
                Message1Encoder::BLOCK_LENGTH as u16,
                Message1Encoder::TEMPLATE_ID,
                Message1Encoder::SCHEMA_ID,
                Message1Encoder::SCHEMA_VERSION,
                    ),
                });
            let e = e.group(n, |g| {
                for i in 0..n as u32 {
                    g.add(|mut ent| {
                        ent.f1(i);
                        ent.f2(i as u64 * 100);
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = T1::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            {
                let mut h = t.header_encoder();
                h.block_length(tool::message_1_codec::SBE_BLOCK_LENGTH)
                    .template_id(tool::message_1_codec::SBE_TEMPLATE_ID)
                    .schema_id(tool::SBE_SCHEMA_ID)
                    .version(tool::SBE_SCHEMA_VERSION);
                t = h.parent().unwrap();
            }
            let mut ge = T1G::default();
            ge = t.group_encoder(n, ge);
            for i in 0..n as u32 {
                assert_eq!(Some(i as usize), ge.advance().unwrap());
                ge.f1(i).f2(i as u64 * 100);
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(&format!("bl_m1 n={n}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: block_length_no_block_length_message1");
        "###,
    );
}

#[test]
fn block_length_on_message2() {
    dual_encode_run(
        "block_length_m2",
        &schema("block-length-schema.xml"),
        "block_length",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            message_2_codec::{
                Message2Encoder as T2,
                encoder::GroupEncoder as T2G,
            },
        };

        // Message2: blockLength=64 on message, no blockLength on group.
        for n in [0u8, 1, 2] {
            let mut ebuf = [0u8; 512];
            let e = Message2Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Message2FixedFields {
                    header: MessageHeader::new(
                Message2Encoder::BLOCK_LENGTH as u16,
                Message2Encoder::TEMPLATE_ID,
                Message2Encoder::SCHEMA_ID,
                Message2Encoder::SCHEMA_VERSION,
                    ),
                });
            let e = e.group(n, |g| {
                for i in 0..n as u32 {
                    g.add(|mut ent| {
                        ent.f1(i);
                        ent.f2(i as u64 * 200);
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = T2::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            {
                let mut h = t.header_encoder();
                h.block_length(tool::message_2_codec::SBE_BLOCK_LENGTH)
                    .template_id(tool::message_2_codec::SBE_TEMPLATE_ID)
                    .schema_id(tool::SBE_SCHEMA_ID)
                    .version(tool::SBE_SCHEMA_VERSION);
                t = h.parent().unwrap();
            }
            let mut ge = T2G::default();
            ge = t.group_encoder(n, ge);
            for i in 0..n as u32 {
                assert_eq!(Some(i as usize), ge.advance().unwrap());
                ge.f1(i).f2(i as u64 * 200);
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(&format!("bl_m2 n={n}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: block_length_on_message2");
        "###,
    );
}

#[test]
fn block_length_on_group_message3() {
    dual_encode_run(
        "block_length_m3",
        &schema("block-length-schema.xml"),
        "block_length",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            message_3_codec::{
                Message3Encoder as T3,
                encoder::GroupEncoder as T3G,
            },
        };

        // Message3: blockLength=64 on message, blockLength=16 on group.
        for n in [0u8, 1, 4] {
            let mut ebuf = [0u8; 512];
            let e = Message3Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Message3FixedFields {
                    header: MessageHeader::new(
                Message3Encoder::BLOCK_LENGTH as u16,
                Message3Encoder::TEMPLATE_ID,
                Message3Encoder::SCHEMA_ID,
                Message3Encoder::SCHEMA_VERSION,
                    ),
                });
            let e = e.group(n, |g| {
                for i in 0..n as u32 {
                    g.add(|mut ent| {
                        ent.f1(i + 100);
                        ent.f2(i as u64 * 300 + 1);
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = T3::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            {
                let mut h = t.header_encoder();
                h.block_length(tool::message_3_codec::SBE_BLOCK_LENGTH)
                    .template_id(tool::message_3_codec::SBE_TEMPLATE_ID)
                    .schema_id(tool::SBE_SCHEMA_ID)
                    .version(tool::SBE_SCHEMA_VERSION);
                t = h.parent().unwrap();
            }
            let mut ge = T3G::default();
            ge = t.group_encoder(n, ge);
            for i in 0..n as u32 {
                assert_eq!(Some(i as usize), ge.advance().unwrap());
                ge.f1(i + 100).f2(i as u64 * 300 + 1);
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(&format!("bl_m3 n={n}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: block_length_on_group_message3");
        "###,
    );
}

#[test]
fn embedded_length_message2() {
    dual_encode_run(
        "embedded_length",
        &schema("embedded-length-and-count-schema.xml"),
        "embedded_length",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            message_2_codec::Message2Encoder as ToolEnc,
        };

        // Message2: Tag1 + EncryptedPassword (uint8 length prefix var-data).
        for (tag, pw) in [
            (0u32, b"" as &[u8]),
            (42, b"pwd"),
            (0xDEAD_BEEF, b"embedded-length-password"),
        ] {
            let mut ebuf = [0u8; 256];
            let e = Message2Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Message2FixedFields { tag1: tag });
            let e = e.encrypted_password(pw)?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 256];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(tag);
            t.encrypted_password(pw);
            let tl = t.get_limit();
            assert_frames_eq(
                &format!("embedded m2 tag={tag} pw_len={}", pw.len()),
                &ebuf[..el],
                &tbuf[..tl],
            );
        }
        println!("PASS: embedded_length_message2");
        "###,
    );
}

#[test]
fn embedded_length_group_with_dimension_message1() {
    dual_encode_run(
        "embedded_len_m1",
        &schema("embedded-length-and-count-schema.xml"),
        "embedded_length",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            message_1_codec::{
                Message1Encoder as T1,
                encoder::ListOrdGrpEncoder as T1G,
            },
        };

        // Message1: group with embedded-length dimension (uint8-based).
        for n in [0u8, 1, 3] {
            let mut ebuf = [0u8; 512];
            let e = Message1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Message1FixedFields { tag1: 42 });
            let e = e.list_ord_grp(n, |g| {
                for i in 0..n {
                    let mut arr = [0u8; 14];
                    let s = format!("ORD{:011}", i);
                    let b = s.as_bytes();
                    let m = b.len().min(14);
                    arr[..m].copy_from_slice(&b[..m]);
                    g.add(|mut ent| {
                        ent.cl_ord_id(arr);
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            let el = e.encoded_length_with_header();

            let mut tbuf = [0u8; 512];
            let mut t = T1::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            t.tag_1(42);
            let mut ge = T1G::default();
            ge = t.list_ord_grp_encoder(n, ge);
            for i in 0..n {
                assert_eq!(Some(i as usize), ge.advance().unwrap());
                let s = format!("ORD{:011}", i as u32);
                ge.cl_ord_id(s.as_bytes());
            }
            t = ge.parent().unwrap();
            let tl = t.get_limit();
            assert_frames_eq(&format!("emb_len_m1 n={n}"), &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: embedded_length_group_with_dimension_message1");
        "###,
    );
}

// ── value_ref: constant fields with valueRef ──────────────────────────────

#[test]
fn value_ref_constant_messages() {
    dual_encode_run(
        "value_ref",
        &schema("value-ref-schema.xml"),
        "value_ref",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            msg_one_codec::MsgOneEncoder as T1,
            msg_two_codec::MsgTwoEncoder as T2,
            msg_three_codec::MsgThreeEncoder as T3,
            msg_four_codec::MsgFourEncoder as T4,
            msg_five_codec::MsgFiveEncoder as T5,
        };

        // MsgOne: composite timestamp with constant unit field (fixed-only).
        {
            let mut ebuf = [0u8; 256];
            let e = MsgOneEncoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&MsgOneFixedFields { timestamp_composite: UTCTimestampNanos::new(12345u64) });
            let el = MsgOneEncoder::ENCODED_LENGTH;
            let ergo_bytes = e.as_bytes_with_header();

            let mut tbuf = [0u8; 256];
            let mut t = T1::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            let mut ts = t.timestamp_composite_encoder();
            ts.time(12345);
            t = ts.parent().unwrap();
            let tl = t.get_limit();
            assert_eq!(el, ergo_bytes.len(), "MsgOne fixed length mismatch");
            assert_frames_eq("value_ref MsgOne", ergo_bytes, &tbuf[..tl]);
        }
        // MsgTwo: uint8 constant with valueRef.
        {
            let mut ebuf = [0u8; 256];
            let _e = MsgTwoEncoder::wrap_and_apply_header(&mut ebuf, 0);
            let el = MsgTwoEncoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 256];
            let mut t = T2::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            let _ = t; // constant — no setters
            let tl = t.get_limit();
            assert_frames_eq("value_ref MsgTwo", &ebuf[..el], &tbuf[..tl]);
        }
        // MsgThree: TimeUnit enum constant with valueRef.
        {
            let mut ebuf = [0u8; 256];
            let _e = MsgThreeEncoder::wrap_and_apply_header(&mut ebuf, 0);
            let el = MsgThreeEncoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 256];
            let mut t = T3::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            let _ = t;
            let tl = t.get_limit();
            assert_frames_eq("value_ref MsgThree", &ebuf[..el], &tbuf[..tl]);
        }
        // MsgFour: constant uint8 field.
        {
            let mut ebuf = [0u8; 256];
            let _e = MsgFourEncoder::wrap_and_apply_header(&mut ebuf, 0);
            let el = MsgFourEncoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 256];
            let mut t = T4::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            let _ = t;
            let tl = t.get_limit();
            assert_frames_eq("value_ref MsgFour", &ebuf[..el], &tbuf[..tl]);
        }
        // MsgFive: constant uint8 field with valueRef.
        {
            let mut ebuf = [0u8; 256];
            let _e = MsgFiveEncoder::wrap_and_apply_header(&mut ebuf, 0);
            let el = MsgFiveEncoder::ENCODED_LENGTH;

            let mut tbuf = [0u8; 256];
            let mut t = T5::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            let _ = t;
            let tl = t.get_limit();
            assert_frames_eq("value_ref MsgFive", &ebuf[..el], &tbuf[..tl]);
        }
        println!("PASS: value_ref_constant_messages");
        "###,
    );
}

// ── issue435: 9-byte header composite with set ref ────────────────────────

#[test]
fn issue435_set_ref_in_header() {
    dual_encode_run(
        "issue435",
        &schema("issue435.xml"),
        "issue435",
        r###"
        use tool::{
            Encoder, WriteBuf,
            message_header_codec,
            issue_435_codec::{
                Issue435Decoder as ToolDec,
                Issue435Encoder as ToolEnc,
            },
            example_ref_codec::ExampleRefEncoder,
            enum_ref::EnumRef as ToolEnum,
        };

        // issue435: big-endian, 9-byte header (set ref), composite field.
        for (ev, e_val) in [(EnumRef::One, ToolEnum::One), (EnumRef::Two, ToolEnum::Two)] {
            let mut ebuf = [0u8; 256];
            let e = Issue435Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&Issue435FixedFields { example: ExampleRef::new(ev) });

            let mut tbuf = [0u8; 256];
            let mut t = ToolEnc::default()
                .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
            t = t.header(0).parent().unwrap();
            {
                let mut ex = t.example_encoder();
                ex.e(e_val);
                t = ex.parent().unwrap();
            }
            let tl = t.get_limit();
            let ergo_bytes = e.as_bytes_with_header();
            assert_frames_eq(
                &format!("issue435 e={e_val:?}"),
                ergo_bytes,
                &tbuf[..tl],
            );

            let ergo_from_tool = Issue435Decoder::try_from(&tbuf[..tl])?;
            assert_eq!(ergo_from_tool.example_value().e(), ev);

            let tool_header = tool::message_header_codec::MessageHeaderDecoder::default()
                .wrap(tool::ReadBuf::new(ergo_bytes), 0);
            let tool_from_ergo = ToolDec::default().header(tool_header, 0);
            assert_eq!(tool_from_ergo.example_decoder().e(), e_val);
        }
        println!("PASS: issue435_set_ref_in_header");
        "###,
    );
}

// ── issue1028 / issue1057: FIXP execution reports ────────────────────────

#[test]
fn issue1028_execution_report() {
    dual_encode_run(
        "duali1028",
        &schema("issue1028.xml"),
        "issue1028",
        r###"
        use tool::{Encoder, WriteBuf, message_header_codec, event_indicator::EventIndicator as ToolEv};
        use tool::execution_report_new_codec::ExecutionReport_NewEncoder as ToolEnc;

        // Empty encode: default business header with zero event indicator.
        let mut ebuf = [0u8; 512];
        let _e = ExecutionReportNewEncoder::wrap_and_apply_header(&mut ebuf, 0);
        let el = ExecutionReportNewEncoder::ENCODED_LENGTH;

        let mut tbuf = [0u8; 512];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        {
            let mut bh = t.business_header_encoder();
            bh.event_indicator(ToolEv::default());
            t = bh.parent().unwrap();
        }
        let tl = t.get_limit();
        assert_frames_eq("issue1028 empty", &ebuf[..el], &tbuf[..tl]);
        println!("PASS: issue1028_execution_report");
        "###,
    );
}

#[test]
fn issue1057_execution_report() {
    dual_encode_run(
        "duali1057",
        &schema("issue1057.xml"),
        "issue1057",
        r###"
        use tool::{Encoder, WriteBuf, message_header_codec, event_indicator::EventIndicator as ToolEv};
        use tool::execution_report_new_codec::ExecutionReport_NewEncoder as ToolEnc;

        // Empty encode: default business header with zero event indicator.
        let mut ebuf = [0u8; 512];
        let _e = ExecutionReportNewEncoder::wrap_and_apply_header(&mut ebuf, 0);
        let el = ExecutionReportNewEncoder::ENCODED_LENGTH;

        let mut tbuf = [0u8; 512];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        {
            let mut bh = t.business_header_encoder();
            bh.event_indicator(ToolEv::default());
            t = bh.parent().unwrap();
        }
        let tl = t.get_limit();
        assert_frames_eq("issue1057 empty", &ebuf[..el], &tbuf[..tl]);
        println!("PASS: issue1057_execution_report");
        "###,
    );
}

// ── code_generation + dto_test: keyword-conflict schemas (patched refs) ──

#[test]
fn code_generation_car() {
    dual_encode_run(
        "duali_cg",
        &schema("code-generation-schema.xml"),
        "code_generation",
        r###"
        use tool::{Encoder, WriteBuf, message_header_codec};
        use tool::car_codec::encoder::CarEncoder as ToolEnc;

        // Verify ergon and sbe-tool agree on the header template bytes.
        let mut ebuf = [0u8; 256];
        let _e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0);

        let mut tbuf = [0u8; 256];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        let _ = t;

        // Compare just the header portion (both sides write the header immediately).
        let ergo_hdr = &ebuf[..8];
        let tool_hdr = &tbuf[..8];
        // A header alone is not a frame, so compare bytes without `validate()`.
        assert_eq!(ergo_hdr, tool_hdr, "code_generation header");
        println!("PASS: code_generation_car");
        "###,
    );
}

#[test]
fn dto_test_car() {
    dual_encode_run(
        "duali_dto",
        &schema("dto-test-schema.xml"),
        "dto_test",
        r###"
        use tool::{Encoder, WriteBuf, message_header_codec};
        use tool::extended_car_codec::encoder::ExtendedCarEncoder as ToolEnc;

        // Verify ergon and sbe-tool agree on the header template bytes.
        let mut ebuf = [0u8; 256];
        let _e = ExtendedCarEncoder::wrap_and_apply_header(&mut ebuf, 0);

        let mut tbuf = [0u8; 256];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        let _ = t;

        let ergo_hdr = &ebuf[..8];
        let tool_hdr = &tbuf[..8];
        // A header alone is not a frame, so compare bytes without `validate()`.
        assert_eq!(ergo_hdr, tool_hdr, "dto_test header");
        println!("PASS: dto_test_car");
        "###,
    );
}

// ── dual-decode: encode with ergon, decode with sbe-tool (cross-roundtrip) ──

#[test]
fn dual_decode_group_cross_roundtrip() {
    dual_encode_run(
        "dd_group",
        &schema("basic-group-schema.xml"),
        "basic_group",
        r###"
        use tool::{message_header_codec, test_message_1_codec::TestMessage1Decoder as ToolDec};

        let cases: &[(u32, &[(&str, i64)])] = &[
            (0, &[]),
            (7, &[("SYM1", 1), ("SYM2", -2)]),
            (99, &[("ABCDEFGHIJ", 9999999), ("", 0)]),
        ];
        for (tag1, entries) in cases {
            // Encode non-trivial payload with ergon
            let mut ebuf = [0u8; 512];
            let e = TestMessage1Encoder::wrap_and_apply_header(&mut ebuf, 0)
                .fixed(&TestMessage1FixedFields { tag1: *tag1 });
            let e = e.entries(entries.len() as u8, |g| {
                for (sym, v) in *entries {
                    g.add(|mut ent| {
                        let mut arr = [0u8; 20];
                        let b = sym.as_bytes();
                        arr[..b.len().min(20)].copy_from_slice(&b[..b.len().min(20)]);
                        ent.tag_group1(arr);
                        ent.tag_group2(*v);
                        Ok(())
                    })?;
                }
                Ok(())
            }).unwrap();
            let el = e.encoded_length_with_header();
            drop(e);
            let ergo_bytes = &ebuf[..el];

            // Decode with sbe-tool and verify every field
            let bl = u16::from_le_bytes(ergo_bytes[0..2].try_into().unwrap());
            let ver = u16::from_le_bytes(ergo_bytes[6..8].try_into().unwrap());
            let mut tool_dec = ToolDec::default()
                .wrap(tool::ReadBuf::new(ergo_bytes), message_header_codec::ENCODED_LENGTH, bl, ver);
            assert_eq!(tool_dec.tag_1(), *tag1, "dd_group tag1");

            let mut gd = tool_dec.entries_decoder();
            assert_eq!(gd.count() as usize, entries.len(), "dd_group count");
            for (i, (exp_sym, exp_v)) in entries.iter().enumerate() {
                assert_eq!(gd.advance().unwrap(), Some(i), "dd_group advance");
                let sym = gd.tag_group_1();
                let mut exp_arr = [0u8; 20];
                let b = exp_sym.as_bytes();
                exp_arr[..b.len().min(20)].copy_from_slice(&b[..b.len().min(20)]);
                assert_eq!(sym, exp_arr, "dd_group sym[{i}]");
                assert_eq!(gd.tag_group_2(), *exp_v, "dd_group val[{i}]");
            }
        }
        println!("PASS: dual_decode_group_cross_roundtrip");
        "###,
    );
}

// ── all_types_le: uint16 var-data length and scalar fields, little-endian ─

#[test]
fn all_types_le_uint16_var_data_and_scalars() {
    dual_encode_run(
        "duali_atl",
        &schema("all-types-le-schema.xml"),
        "all_types_le",
        r###"
        use tool::{
            Encoder, WriteBuf, message_header_codec,
            all_types_codec::{
                AllTypesDecoder as ToolDec,
                AllTypesEncoder as ToolEnc,
            },
            test_enum::TestEnum as ToolEnum,
        };

        // Write var-data longer than 255 bytes to prove uint16 length prefix.
        let long_data: Vec<u8> = (0..200u8).cycle().take(400).collect(); // 400 bytes > uint8 max
        let mut ebuf = vec![0u8; 8192];
        let e = AllTypesEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&AllTypesFixedFields {
                // Only enum_field was set pre-`fixed()`; the rest keep the zero
                // wire image so parity bytes are unchanged.
                scalar_composite: AllScalars::new(0, 0, 0, 0, 0, 0, 0, 0, 0.0, 0.0),
                float_pair: FloatPair::new(0.0, 0.0),
                enum_field: TestEnum::A,
                set_field: TestSet::default(),
                fixed_array: [0u8; 8],
            });
        let e = e.var_data(&long_data)?;
        let el = e.encoded_length_with_header();
        let ergo_bytes = &ebuf[..el];

        let mut tbuf = vec![0u8; 8192];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        t.enum_field(ToolEnum::A);
        t.var_data(&long_data);
        let tl = t.get_limit();
        assert_frames_eq(
            &format!("all_types_le uint16_vardata len={}", long_data.len()),
            ergo_bytes,
            &tbuf[..tl],
        );
        println!("PASS: all_types_le_uint16_var_data_and_scalars");
        "###,
    );
}

#[test]
fn all_types_be_big_endian() {
    dual_encode_run(
        "duali_atb",
        &schema("all-types-be-schema.xml"),
        "all_types_be",
        r###"
        use tool::{
            Encoder, WriteBuf, message_header_codec,
            all_types_codec::{
                AllTypesDecoder as ToolDec,
                AllTypesEncoder as ToolEnc,
            },
            test_enum::TestEnum as ToolEnum,
        };

        // Big-endian: encode with non-trivial enum + var-data to verify BE wire format.
        let data = b"BE-test-data";
        let mut ebuf = vec![0u8; 2048];
        let e = AllTypesEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&AllTypesFixedFields {
                // Only enum_field was set pre-`fixed()`; the rest keep the zero
                // wire image so parity bytes are unchanged.
                scalar_composite: AllScalars::new(0, 0, 0, 0, 0, 0, 0, 0, 0.0, 0.0),
                float_pair: FloatPair::new(0.0, 0.0),
                enum_field: TestEnum::A,
                set_field: TestSet::default(),
                fixed_array: [0u8; 8],
            });
        let e = e.var_data(data)?;
        let el = e.encoded_length_with_header();
        let ergo_bytes = &ebuf[..el];

        let mut tbuf = vec![0u8; 2048];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        t.enum_field(ToolEnum::A);
        t.var_data(data);
        let tl = t.get_limit();
        assert_frames_eq("all_types_be", ergo_bytes, &tbuf[..tl]);

        let ergo_from_tool = AllTypesDecoder::try_from(&tbuf[..tl])?;
        assert_eq!(ergo_from_tool.enum_field(), TestEnum::A);
        let (decoded_data, _complete) = ergo_from_tool.into_var_data()?;
        assert_eq!(decoded_data, data);

        let tool_header = tool::message_header_codec::MessageHeaderDecoder::default()
            .wrap(tool::ReadBuf::new(ergo_bytes), 0);
        let mut tool_from_ergo = ToolDec::default().header(tool_header, 0);
        assert_eq!(tool_from_ergo.enum_field(), ToolEnum::A);
        let coordinates = tool_from_ergo.var_data_decoder();
        assert_eq!(tool_from_ergo.var_data_slice(coordinates), data);
        println!("PASS: all_types_be_big_endian");
        "###,
    );
}

#[test]
fn uint64_var_data_length_is_byte_identical_and_cross_decodable() {
    dual_encode_run(
        "duali_u64_vardata_be",
        &Paths::uint64_vardata_be_schema(),
        "uint64_vardata_be",
        r###"
        use tool::{
            Decoder, Encoder, ReadBuf, WriteBuf,
            message_header_codec,
            wide_data_codec::{
                WideDataDecoder as ToolDec,
                WideDataEncoder as ToolEnc,
            },
        };

        for data in [
            Vec::new(),
            vec![0xa5],
            (0..=255u8).cycle().take(300).collect::<Vec<_>>(),
        ] {
            let sequence = 0x1234_5678;

            let mut ergo_buf = vec![0u8; 1024];
            let ergo_enc = WideDataEncoder::wrap_and_apply_header(&mut ergo_buf, 0)
                .fixed(&WideDataFixedFields { sequence: sequence });
            let ergo_complete = ergo_enc.payload(&data)?;
            let ergo_len = ergo_complete.encoded_length_with_header();

            let mut tool_buf = vec![0u8; 1024];
            let mut tool_enc = ToolEnc::default().wrap(
                WriteBuf::new(&mut tool_buf),
                message_header_codec::ENCODED_LENGTH,
            );
            tool_enc = tool_enc.header(0).parent().unwrap();
            tool_enc.sequence(sequence).payload(&data);
            let tool_len = tool_enc.get_limit();

            assert_frames_eq(
                &format!("uint64 BE var-data len={}", data.len()),
                &ergo_buf[..ergo_len],
                &tool_buf[..tool_len],
            );
            assert_eq!(
                &ergo_buf[12..20],
                &(data.len() as u64).to_be_bytes(),
                "the length prefix must occupy eight big-endian bytes",
            );

            let ergo_from_tool = WideDataDecoder::try_from(&tool_buf[..tool_len])?;
            assert_eq!(ergo_from_tool.sequence(), sequence);
            assert_eq!(ergo_from_tool.payload_slice()?, data.as_slice());
            let (ergo_payload, _complete) = ergo_from_tool.into_payload()?;
            assert_eq!(ergo_payload, data.as_slice());

            let tool_header = tool::message_header_codec::MessageHeaderDecoder::default()
                .wrap(ReadBuf::new(&ergo_buf[..ergo_len]), 0);
            let mut tool_from_ergo = ToolDec::default().header(tool_header, 0);
            assert_eq!(tool_from_ergo.sequence(), sequence);
            let coordinates = tool_from_ergo.payload_decoder();
            assert_eq!(tool_from_ergo.payload_slice(coordinates), data.as_slice());
        }

        // A malicious 64-bit prefix must return an error, never truncate on a
        // narrower target or overflow offset arithmetic.
        let mut malformed = vec![0u8; 20];
        let malformed_enc = WideDataEncoder::wrap_and_apply_header(&mut malformed, 0)
            .fixed(&WideDataFixedFields { sequence: 1 });
        let malformed_complete = malformed_enc.payload(&[])?;
        assert_eq!(malformed_complete.encoded_length_with_header(), 20);
        malformed[12..20].copy_from_slice(&(u64::MAX - 1).to_be_bytes());
        let malformed_dec = WideDataDecoder::try_from(malformed.as_slice())?;
        assert!(malformed_dec.payload_slice().is_err());
        assert!(WideDataDecoder::verify(&malformed).is_err());
        println!("PASS: uint64_var_data_length_is_byte_identical_and_cross_decodable");
        "###,
    );
}

#[test]
fn uint64_group_count_and_var_data_length_are_byte_identical() {
    dual_encode_run(
        "uint64_lengths",
        &schema("uint64-length-schema.xml"),
        "uint64_length",
        r###"
        use tool::{
            Decoder, Encoder, ReadBuf, WriteBuf,
            message_header_codec::{self, MessageHeaderDecoder as ToolHeader},
            uint_64_lengths_codec::{
                Uint64LengthsDecoder as ToolDec, Uint64LengthsEncoder as ToolEnc,
                encoder::EntriesEncoder as ToolEntries,
            },
        };

        let values = [0x1234_5678, 0x9876_5432];
        let text = "wide lengths";
        const COUNT_AT: usize = 14;
        const TEXT_LENGTH_AT: usize = 30;
        let len = Uint64LengthsEncoder::try_compute_length_with_header(2, text.len())?;
        assert_eq!(len, TEXT_LENGTH_AT + size_of::<u64>() + text.len());
        let mut ergo = vec![0xABu8; len];
        let ergo_len = Uint64LengthsEncoder::wrap_and_apply_header(&mut ergo, 0)
            .fixed(&Uint64LengthsFixedFields { id: 7 })
            .entries(2, |entries| {
                for value in values {
                    entries.add(|entry| {
                        entry.value(value);
                        Ok(())
                    })?;
                }
                Ok(())
            })?
            .text(text.as_bytes())?
            .encoded_length_with_header();

        let mut tool = vec![0xABu8; len];
        let mut enc = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tool), message_header_codec::ENCODED_LENGTH)
            .header(0)
            .parent()?;
        enc.id(7);
        let mut entries = enc.entries_encoder(2, ToolEntries::default());
        for value in values {
            entries.advance()?;
            entries.value(value);
        }
        let mut enc = entries.parent()?;
        enc.text(text);
        assert_eq!(enc.get_limit(), len);
        assert_eq!(ergo_len, len);
        assert_frames_eq("uint64 group and var-data lengths", &ergo, &tool);
        assert_eq!(&ergo[COUNT_AT..COUNT_AT + 8], &2u64.to_le_bytes());
        assert_eq!(&ergo[TEXT_LENGTH_AT..TEXT_LENGTH_AT + 8], &(text.len() as u64).to_le_bytes());

        let dec = Uint64LengthsDecoder::try_from(tool.as_slice())?;
        assert_eq!(dec.id(), 7);
        let mut entries = dec.entries()?;
        for value in values {
            assert_eq!(entries.next().ok_or("missing entry")?.value(), value);
        }
        assert!(entries.next().is_none());
        assert_eq!(dec.text_as_str()?, text);

        let header = ToolHeader::default().wrap(ReadBuf::new(&ergo), 0);
        let dec = ToolDec::default().header(header, 0);
        assert_eq!(dec.id(), 7);
        let mut entries = dec.entries_decoder();
        for (index, value) in values.into_iter().enumerate() {
            assert_eq!(entries.advance()?, Some(index));
            assert_eq!(entries.value(), value);
        }
        assert_eq!(entries.advance()?, None);
        let mut dec = entries.parent()?;
        let coords = dec.text_decoder();
        assert_eq!(dec.text_slice(coords), text.as_bytes());

        // A count whose low 32 bits still say "2" must be rejected.
        tool[COUNT_AT..COUNT_AT + 8].copy_from_slice(&((1u64 << 32) + 2).to_le_bytes());
        assert!(Uint64LengthsDecoder::verify(&tool).is_err());
        "###,
    );
}

// ── extension sinceVersion stress ─────────────────────────────────────────

#[test]
fn extension_car_versioned_fields() {
    dual_encode_run(
        "extension_ver",
        &schema("example-extension-schema.xml"),
        "extension",
        r###"
        use tool::{
            Encoder, WriteBuf,
            boolean_type::BooleanType as ToolBool,
            car_codec::encoder::{
                CarEncoder as ToolEnc, FuelFiguresEncoder, PerformanceFiguresEncoder,
            },
            message_header_codec,
            model::Model as ToolModel,
        };

        // Encode extension Car with non-trivial sinceVersion fields. The
        // extension schema adds fields at sinceVersion > 0 (e.g. cruiseControl,
        // sportsPack, sunRoof). Setting actingVersion high enough should
        // include them.
        let mut ebuf = [0u8; 1024];
        let e = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&CarFixedFields { serial_number: 5, model_year: 2023, available: true.into(), code: Model::A, some_numbers: [1, 2, 3, 4], vehicle_code: *b"EXTVER", extras: OptionalExtras::default(), engine: Engine::new(1800, 4, *b"EXV", 12, false.into(), Booster::new(BoostType::TURBO, 150)), cup_holder_count: Some(0), uuid: Some([0i64; 2]) });
        let e = e.fuel_figures(1, |g| {
            g.add(|mut ent| { ent.speed(50).mpg(30.0); ent.usage_description(b"hwy") })?;
            Ok(())
        }).unwrap();
        let e = e.performance_figures(0, |_| Ok(())).unwrap();
        let e = e.manufacturer(b"ExtVer")?;
        let e = e.model(b"Versioned")?;
        let complete = e.activation_code(b"ev")?;
        let el = complete.encoded_length_with_header();
        let ergo_bytes = &ebuf[..el];

        let mut tbuf = [0u8; 1024];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH);
        t = t.header(0).parent().unwrap();
        t.serial_number(5).model_year(2023).available(ToolBool::T).code(ToolModel::A)
            .some_numbers(&[1, 2, 3, 4]).vehicle_code(b"EXTVER")
            .extras(tool::optional_extras::OptionalExtras::default());
        let mut eng = t.engine_encoder();
        eng.capacity(1800).num_cylinders(4).manufacturer_code(b"EXV").efficiency(12)
            .booster_enabled(ToolBool::F);
        let mut boost = eng.booster_encoder();
        boost.boost_type(tool::boost_type::BoostType::TURBO).horse_power(150);
        eng = boost.parent().unwrap();
        t = eng.parent().unwrap();
        let mut fuel = FuelFiguresEncoder::default();
        fuel = t.fuel_figures_encoder(1, fuel);
        assert_eq!(fuel.advance().unwrap(), Some(0));
        fuel.speed(50).mpg(30.0).usage_description(b"hwy");
        t = fuel.parent().unwrap();
        let mut perf = PerformanceFiguresEncoder::default();
        perf = t.performance_figures_encoder(0, perf);
        t = perf.parent().unwrap();
        t.manufacturer("ExtVer").model("Versioned").activation_code(b"ev");
        let tl = t.get_limit();
        assert_frames_eq("extension versioned", ergo_bytes, &tbuf[..tl]);
        println!("PASS: extension_car_versioned_fields");
        "###,
    );
}

// ── composite shared by <field> and <data> ────────────────────────────────

/// sbe-tool turns a composite variable length at its first `<data>`: a field of
/// it in that message or a later one takes no block bytes (its accessor would
/// overlap the var data, so ergon generates none), while an earlier message
/// keeps the field.
#[test]
fn composite_shared_by_field_and_data_is_byte_identical() {
    dual_encode_run(
        "composite_shared_field_data",
        &schema("shared-var-data-schema.xml"),
        "shared_var_data",
        r###"
        use tool::{
            Decoder, Encoder, ReadBuf, WriteBuf,
            message_header_codec::{ENCODED_LENGTH as HEADER, MessageHeaderDecoder as ToolHeader},
            plain_codec::PlainEncoder as ToolPlain,
            shared_codec::{SharedDecoder as ToolSharedDec, SharedEncoder as ToolShared},
            grouped_codec::{GroupedEncoder as ToolGrouped, encoder::LegsEncoder},
            nested_codec::NestedEncoder as ToolNested,
            later_codec::LaterEncoder as ToolLater,
        };

        // Before the first <data>: every field keeps its bytes.
        let mut e = [0u8; 64];
        let len = PlainEncoder::wrap_and_apply_header(&mut e, 0)
            .fixed(&PlainFixedFields {
                head: Pair([7, 8]),
                extra: Blob([9, 10]),
                note: Text([0x0b, 0x0c]),
                seq: 0x0e0d,
            })
            .encoded_length_with_header();
        let mut t = [0u8; 64];
        let mut enc = ToolPlain::default().wrap(WriteBuf::new(&mut t), HEADER);
        enc = enc.header(0).parent()?;
        let mut head = enc.head_encoder();
        head.length(7).var_data(8);
        enc = head.parent()?;
        let mut extra = enc.extra_encoder();
        extra.length(9).var_data(10);
        enc = extra.parent()?;
        let mut note = enc.note_encoder();
        note.length(0x0c0b);
        enc = note.parent()?;
        enc.seq(0x0e0d);
        let tl = enc.get_limit();
        assert_frames_eq("plain", &e[..len], &t[..tl]);
        assert_eq!(&e[..len], &[8, 0, 1, 0, 0xd2, 7, 0, 0, 7, 8, 9, 10, 11, 12, 13, 14]);

        // The message with the <data>: only `head` is in the block.
        let mut e = [0u8; 64];
        let len = SharedEncoder::wrap_and_apply_header(&mut e, 0)
            .fixed(&SharedFixedFields { head: Pair([7, 8]) })
            .blob_data(b"xyz")?
            .text_data(b"hi")?
            .encoded_length_with_header();
        let mut t = [0u8; 64];
        let mut enc = ToolShared::default().wrap(WriteBuf::new(&mut t), HEADER);
        enc = enc.header(0).parent()?;
        let mut head = enc.head_encoder();
        head.length(7).var_data(8);
        enc = head.parent()?;
        enc.blob_data(b"xyz");
        enc.text_data(b"hi");
        let tl = enc.get_limit();
        assert_frames_eq("shared", &e[..len], &t[..tl]);
        assert_eq!(
            &e[..len],
            &[2, 0, 2, 0, 0xd2, 7, 0, 0, 7, 8, 3, b'x', b'y', b'z', 2, 0, b'h', b'i']
        );
        let dec = SharedDecoder::try_from(&t[..tl])?;
        assert_eq!(dec.head_value(), Pair([7, 8]));
        assert_eq!(dec.blob_data_slice()?, b"xyz");
        SharedDecoder::verify(&t[..tl])?;
        let memo = SharedDecoder::try_from(&t[..tl])?.memoized();
        assert_eq!(memo.blob_data()?, b"xyz");
        assert_eq!(memo.text_data()?, b"hi");
        let header = ToolHeader::default().wrap(ReadBuf::new(&e[..len]), 0);
        let mut dec = ToolSharedDec::default().header(header, 0);
        let at = dec.blob_data_decoder();
        assert_eq!(dec.blob_data_slice(at), b"xyz");
        let at = dec.text_data_decoder();
        assert_eq!(dec.text_data_slice(at), b"hi");

        // The same inside a group entry.
        let mut e = [0u8; 64];
        let len = GroupedEncoder::wrap_and_apply_header(&mut e, 0)
            .fixed(&GroupedFixedFields { head: Pair([7, 8]) })
            .legs(1, |g| {
                g.add(|mut leg| {
                    leg.side(0x11);
                    leg.leg_data(b"xyz")
                })?;
                Ok(())
            })?
            .encoded_length_with_header();
        let mut t = [0u8; 64];
        let mut enc = ToolGrouped::default().wrap(WriteBuf::new(&mut t), HEADER);
        enc = enc.header(0).parent()?;
        let mut head = enc.head_encoder();
        head.length(7).var_data(8);
        enc = head.parent()?;
        let mut legs = enc.legs_encoder(1, LegsEncoder::default());
        legs.advance()?;
        legs.side(0x11).leg_data(b"xyz");
        let enc = legs.parent()?;
        let tl = enc.get_limit();
        assert_frames_eq("grouped", &e[..len], &t[..tl]);
        assert_eq!(&e[8..len], &[7, 8, 1, 0, 1, 0x11, 3, b'x', b'y', b'z']);
        let mut read = 0;
        for leg in GroupedDecoder::try_from(&t[..tl])?.legs()? {
            assert_eq!(leg?.leg_data()?, b"xyz");
            read += 1;
        }
        assert_eq!(read, 1);

        // A `<ref>` inside another composite keeps its full size.
        let mut e = [0u8; 64];
        let len = NestedEncoder::wrap_and_apply_header(&mut e, 0)
            .fixed(&NestedFixedFields { outer: Outer([1, 2, 3]) })
            .blob_data(b"xyz")?
            .encoded_length_with_header();
        let mut t = [0u8; 64];
        let mut enc = ToolNested::default().wrap(WriteBuf::new(&mut t), HEADER);
        enc = enc.header(0).parent()?;
        let mut outer = enc.outer_encoder();
        outer.x(1);
        let mut inner = outer.inner_encoder();
        inner.length(2).var_data(3);
        outer = inner.parent()?;
        enc = outer.parent()?;
        enc.blob_data(b"xyz");
        let tl = enc.get_limit();
        assert_frames_eq("nested", &e[..len], &t[..tl]);

        // A later message without any <data>: `extra` is still out, and the
        // declared blockLength stays.
        let mut e = [0u8; 64];
        let len = LaterEncoder::wrap_and_apply_header(&mut e, 0)
            .fixed(&LaterFixedFields { head: Pair([7, 8]) })
            .encoded_length_with_header();
        let mut t = [0u8; 64];
        let mut enc = ToolLater::default().wrap(WriteBuf::new(&mut t), HEADER);
        enc = enc.header(0).parent()?;
        let mut head = enc.head_encoder();
        head.length(7).var_data(8);
        enc = head.parent()?;
        let tl = enc.get_limit();
        assert_frames_eq("later", &e[..len], &t[..tl]);
        println!("PASS: composite_shared_by_field_and_data_is_byte_identical");
        "###,
    );
}

// ── a char field set by valueRef ──────────────────────────────────────────

/// A constant takes no wire space, so beside byte parity both decoders must
/// give the same `u8` at message, group and nested-group level.
#[test]
fn char_value_ref_is_the_same_char_as_sbe_tool() {
    dual_encode_run(
        "char_value_ref",
        &schema("char-value-ref-schema.xml"),
        "char_value_ref",
        r###"
        use tool::{
            Encoder, ReadBuf, WriteBuf,
            message_header_codec::{ENCODED_LENGTH as HEADER, MessageHeaderDecoder as ToolHeader},
            chars_codec::{
                CharsDecoder as ToolDec, CharsEncoder as ToolEnc,
                encoder::{CellsEncoder, RowsEncoder},
            },
        };

        let mut e = [0u8; 64];
        let len = CharsEncoder::wrap_and_apply_header(&mut e, 0)
            .fixed(&CharsFixedFields { seq: 7 })
            .rows(1, |g| {
                g.add(|mut row| {
                    row.qty(1);
                    row.cells(1, |c| {
                        c.add(|mut cell| {
                            cell.qty(2);
                            Ok(())
                        })?;
                        Ok(())
                    })
                })?;
                Ok(())
            })?
            .encoded_length_with_header();

        let mut t = [0u8; 64];
        let mut enc = ToolEnc::default().wrap(WriteBuf::new(&mut t), HEADER);
        enc = enc.header(0).parent()?;
        enc.seq(7);
        let mut rows = enc.rows_encoder(1, RowsEncoder::default());
        rows.advance()?;
        rows.qty(1);
        let mut cells = rows.cells_encoder(1, CellsEncoder::default());
        cells.advance()?;
        cells.qty(2);
        let mut rows = cells.parent()?;
        let enc = rows.parent()?;
        let tl = enc.get_limit();
        assert_frames_eq("char_value_ref", &e[..len], &t[..tl]);

        let ergo = CharsDecoder::try_from(&t[..tl])?;
        let header = ToolHeader::default().wrap(ReadBuf::new(&e[..len]), 0);
        let tool = ToolDec::default().header(header, 0);
        let message: u8 = ergo.raw_char();
        assert_eq!((message, tool.raw_char()), (b'C', b'C'));
        let memo: u8 = CharsDecoder::try_from(&t[..tl])?.memoized().raw_char();
        assert_eq!(memo, b'C');
        let mut ergo_rows = ergo.rows()?;
        let mut tool_rows = tool.rows_decoder();
        let mut ergo_row = ergo_rows.next().ok_or("no row")??;
        tool_rows.advance()?;
        let row: u8 = ergo_row.raw_char();
        assert_eq!((row, tool_rows.raw_char()), (b'A', b'A'));
        let ergo_cell = ergo_row.cells()?.next().ok_or("no cell")?;
        let mut tool_cells = tool_rows.cells_decoder();
        tool_cells.advance()?;
        let cell: u8 = ergo_cell.raw_char();
        assert_eq!((cell, tool_cells.raw_char()), (b'C', b'C'));
        println!("PASS: char_value_ref_is_the_same_char_as_sbe_tool");
        "###,
    );
}

// ── reference inventory ───────────────────────────────────────────────────

#[test]
fn all_vendored_reference_crates_have_manifests() {
    let keys = [
        "baseline",
        "basic_schema",
        "basic_group",
        "nested_group",
        "constant_header",
        "composite_elements",
        "issue984",
        "bigendian",
        "nested_composite",
        "group_with_data",
        "basic_var_length",
        "fixed_array",
        "basic_types",
        "issue435",
        "issue895",
        "issue972",
        "issue987",
        "issue1028",
        "issue1057",
        "issue1066",
        "issue1116",
        "issue1118",
        "infinity",
        "message_block_length",
        "lower_case_bitset",
        "lower_case_enum",
        "since_version_filter",
        "group_constant_fields",
        "optional_enum_nullify",
        "new_order_single",
        "code_generation",
        "dto_test",
        "extension",
        "bench_car",
        "fix_messages",
        "all_types_le",
        "all_types_be",
        "value_ref",
        "block_length",
        "embedded_length",
        "encoding_types",
        "custom_header_layout",
        "custom_header_layout_be",
        "uint64_vardata_be",
        "small_header",
        "shared_var_data",
        "char_value_ref",
        "custom_header",
        "composite_optional_enums",
        "uint64_length",
    ];
    for k in keys {
        let p = Paths::sbe_tool_reference(k).join("Cargo.toml");
        assert!(p.is_file(), "missing vendored sbe-tool crate: {p:?}");
    }
}

/// An sbe-tool frame whose optional `added4` boolean is null decodes into the
/// DTO as `None`, and the DTO encodes the same frame again.
#[test]
fn dto_reads_sbe_tool_null_boolean_as_none() {
    let (_, ergo) = common::generate_domain_with(&schema("dto-test-schema.xml"), "ergo", |c| {
        c.with_domain_objects(ergo_sbe::DomainVarData::Bytes)
    });
    common::dual_encode_run_modules(
        "dto_null_boolean",
        &[("ergo", &ergo)],
        "dto_test",
        r###"
        use tool::{
            Encoder, WriteBuf, message_header_codec,
            boolean_type::BooleanType as ToolBool, boost_type::BoostType as ToolBoost,
            extended_car_codec::encoder::{
                ExtendedCarEncoder as ToolEnc, FuelFiguresEncoder, PerformanceFiguresEncoder,
            },
            model::Model as ToolModel,
        };

        let mut tbuf = [0u8; 256];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tbuf), message_header_codec::ENCODED_LENGTH)
            .header(0)
            .parent()?;
        t.nullify_optional_fields();
        t.available(ToolBool::T).code(ToolModel::A);
        let mut engine = t.engine_encoder();
        engine.booster_enabled(ToolBool::F);
        let mut booster = engine.booster_encoder();
        booster.boost_type(ToolBoost::TURBO);
        engine = booster.parent()?;
        t = engine.parent()?;
        t = t.fuel_figures_encoder(0, FuelFiguresEncoder::default()).parent()?;
        t = t.performance_figures_encoder(0, PerformanceFiguresEncoder::default()).parent()?;
        t.manufacturer("").model("").activation_code(b"").added_5("").var_char_data(b"");
        let len = t.get_limit();
        let tool = &tbuf[..len];

        let car = ExtendedCarDomain::try_from_slice_with_header(tool, 0)?;
        assert_eq!(car.added4, None);
        let mut ebuf = [0u8; 256];
        let n = car.encode(&mut ebuf)?;
        assert_frames_eq("null added4", &ebuf[..n], tool);
        "###,
    );
}

/// A set has no null: `apply_nulls` leaves an optional set (`added7`) with no
/// flag on, as sbe-tool's `nullify_optional_fields` does in a zeroed buffer.
#[test]
fn optional_set_has_the_same_null_image() {
    dual_encode_run(
        "optional_set_null",
        &schema("dto-test-schema.xml"),
        "dto_test",
        r###"
        use tool::{
            Encoder, WriteBuf, message_header_codec,
            extended_car_codec::encoder::ExtendedCarEncoder as ToolEnc,
        };

        const LEN: usize = ExtendedCarEncoder::HEADER_LENGTH + ExtendedCarEncoder::BLOCK_LENGTH;
        let mut tool = [0u8; LEN];
        let mut t = ToolEnc::default()
            .wrap(WriteBuf::new(&mut tool), message_header_codec::ENCODED_LENGTH)
            .header(0)
            .parent()?;
        t.nullify_optional_fields();

        let mut ergo = [0u8; LEN];
        ExtendedCarEncoder::wrap_and_apply_header(&mut ergo, 0).apply_nulls();
        assert_eq!(ergo, tool, "added1, added4, added6, added7");

        // sbe-tool leaves a set alone in a reused buffer; ergon clears it.
        let mut dirty = [0xABu8; LEN];
        ExtendedCarEncoder::wrap_and_apply_header(&mut dirty, 0).apply_nulls();
        assert_eq!(dirty[LEN - 1], 0, "added7");
        "###,
    );
}
