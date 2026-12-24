//! Extended performance parity: ergon vs sbe-tool for gap-feature schemas.
//!
//! Covers null-as-option enums and group/var-data messages.
//! Follows the same fairness rules as perf_parity_bench.
//!
//! Run with:
//!   cargo bench -p ergo-sbe-benchmarks --bench perf_parity_extended_bench

#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::restriction,
    clippy::nursery,
    missing_docs,
    unused,
    unused_variables,
    unused_must_use,
    unsafe_code
)]

use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use ergo_sbe_benchmarks::parity_group_with_data::{
    MessageHeader, TestMessage1Decoder, TestMessage1Encoder, TestMessage1FixedFields, read_bytes,
    sbe_rt,
};
use ergo_sbe_benchmarks::parity_optional_enum_nullify::{
    EnumType, OptionalComposite, OptionalEncodingEnumType, OptionalEnumNullifyDecoder,
    OptionalEnumNullifyEncoder, OptionalEnumNullifyFixedFields,
};
use std::hint::black_box;
use std::time::Duration;

/// Sampling shared with `perf_parity_bench`. Criterion's default `Linear` mode
/// ramps a sample to tens of milliseconds of work; under that mode one arm of
/// an A/A pair took long-sample spikes and the other did not. Flat mode over a
/// short budget keeps samples under a few milliseconds. The rationale and the
/// A/A evidence are in [`parity_criterion`] there.
fn parity_group<'a>(
    c: &'a mut Criterion,
    name: &str,
) -> criterion::BenchmarkGroup<'a, criterion::measurement::WallTime> {
    let mut group = c.benchmark_group(name);
    group.sampling_mode(SamplingMode::Flat);
    group
}

const AMP: usize = 1024;
// One running total makes the amplified loop a single dependency chain. On
// that shape sbe-tool's predicted length checks cover the `black_box` spill
// and can beat ergon's shorter unchecked body. Four totals are the same
// three reads per message, overlapped, which is the throughput this row gates.
const INDEPENDENT_SUMS: usize = 4;
const _: () = assert!(AMP % INDEPENDENT_SUMS == 0);

// Both arms decode the same three members: two enums and the optional
// composite's counter. Each message makes the encoded buffer opaque once and
// passes a literal offset (ergon's message offset 0, sbe-tool's body offset
// 8). Harness symmetry is load-bearing: black-boxing only ergon's offset
// made that arm alone spill a register every iteration, and placement then
// swung the LTO ratio from 0.77 to 1.01. `fairness_policy_test` rejects any
// value made opaque in one arm only.
fn bench_optional_enum_nullify(c: &mut Criterion) {
    let mut group = parity_group(c, "parity_extended/optional_enum_nullify");
    group.throughput(Throughput::Elements(AMP as u64));

    let mut enc_buf = [0u8; OptionalEnumNullifyEncoder::ENCODED_LENGTH];
    let enc_len = OptionalEnumNullifyEncoder::wrap_and_apply_header(&mut enc_buf, 0)
        .fixed(&OptionalEnumNullifyFixedFields {
            optional_enum: Some(EnumType::One),
            required_enum_from_optional_type: OptionalEncodingEnumType::Alpha,
            optional_composite: OptionalComposite::new(Some(42u16)),
        })
        .encoded_length_with_header();
    let encoded = &enc_buf[..enc_len];

    // Pre-parse header — sbe-tool does zero validation
    let oe_header = MessageHeader(read_bytes::<8>(encoded, 0));
    let oe_bl = oe_header.block_length() as usize;
    let oe_version = oe_header.version();

    {
        let ergo =
            unsafe { OptionalEnumNullifyDecoder::wrap_unchecked(encoded, 0, oe_bl, oe_version) };
        use sbe_tool_optional_enum_nullify::{
            ReadBuf, optional_enum_nullify_codec::decoder::OptionalEnumNullifyDecoder as StDecoder,
        };
        let tool = StDecoder::default().wrap(
            ReadBuf::new(encoded),
            8,
            OptionalEnumNullifyDecoder::BLOCK_LENGTH as u16,
            OptionalEnumNullifyDecoder::SCHEMA_VERSION,
        );
        assert_eq!(ergo.optional_enum() as u32, tool.optional_enum() as u32);
        assert_eq!(
            ergo.required_enum_from_optional_type() as u32,
            tool.required_enum_from_optional_type() as u32
        );
        assert_eq!(
            ergo.optional_composite().optional_counter(),
            tool.optional_composite_decoder().optional_counter()
        );
    }

    group.bench_function("ergo-sbe", |b| {
        b.iter(|| {
            #[inline(always)]
            fn fold_message(encoded: &[u8], block_length: usize, version: u16) -> u32 {
                let dec = unsafe {
                    OptionalEnumNullifyDecoder::wrap_unchecked(
                        black_box(encoded),
                        0,
                        block_length,
                        version,
                    )
                };
                (dec.optional_enum() as u32)
                    .wrapping_add(dec.required_enum_from_optional_type() as u32)
                    .wrapping_add(dec.optional_composite().optional_counter().unwrap_or(0) as u32)
            }
            let mut s0: u32 = 0;
            let mut s1: u32 = 0;
            let mut s2: u32 = 0;
            let mut s3: u32 = 0;
            for _ in 0..(AMP / INDEPENDENT_SUMS) {
                s0 = s0.wrapping_add(fold_message(encoded, oe_bl, oe_version));
                s1 = s1.wrapping_add(fold_message(encoded, oe_bl, oe_version));
                s2 = s2.wrapping_add(fold_message(encoded, oe_bl, oe_version));
                s3 = s3.wrapping_add(fold_message(encoded, oe_bl, oe_version));
            }
            black_box(s0.wrapping_add(s1).wrapping_add(s2).wrapping_add(s3));
        });
    });

    group.bench_function("sbe-tool", |b| {
        b.iter(|| {
            #[inline(always)]
            fn fold_message(encoded: &[u8]) -> u32 {
                use sbe_tool_optional_enum_nullify::{
                    ReadBuf,
                    optional_enum_nullify_codec::decoder::OptionalEnumNullifyDecoder as StDecoder,
                };
                let dec = StDecoder::default().wrap(
                    ReadBuf::new(black_box(encoded)),
                    8,
                    OptionalEnumNullifyDecoder::BLOCK_LENGTH as u16,
                    OptionalEnumNullifyDecoder::SCHEMA_VERSION,
                );
                (dec.optional_enum() as u32)
                    .wrapping_add(dec.required_enum_from_optional_type() as u32)
                    .wrapping_add(
                        dec.optional_composite_decoder()
                            .optional_counter()
                            .unwrap_or(0) as u32,
                    )
            }
            let mut s0: u32 = 0;
            let mut s1: u32 = 0;
            let mut s2: u32 = 0;
            let mut s3: u32 = 0;
            for _ in 0..(AMP / INDEPENDENT_SUMS) {
                s0 = s0.wrapping_add(fold_message(encoded));
                s1 = s1.wrapping_add(fold_message(encoded));
                s2 = s2.wrapping_add(fold_message(encoded));
                s3 = s3.wrapping_add(fold_message(encoded));
            }
            black_box(s0.wrapping_add(s1).wrapping_add(s2).wrapping_add(s3));
        });
    });

    group.finish();
}

const GROUP_SYMBOL: [u8; 9] = *b"ABCDEFGHI";
const GROUP_TAG2: i64 = 7;
const GROUP_VAR: &[u8] = b"test";

fn encode_group_with_data_message(buf: &mut [u8]) -> usize {
    TestMessage1Encoder::wrap_and_apply_header(buf, 0)
        .fixed(&TestMessage1FixedFields { tag1: 42u32 })
        .entries(1, |g| {
            g.add(|mut e| {
                e.tag_group1(GROUP_SYMBOL).tag_group2(GROUP_TAG2);
                e.var_data_field(GROUP_VAR)
            })?;
            Ok(())
        })
        .unwrap()
        .encoded_length_with_header()
}

fn fold_group_entry(tag1: u32, symbol: &[u8], tag2: i64, var: &[u8]) -> u32 {
    let mut total = tag1;
    total = total.wrapping_add(tag2 as u32);
    total = total.wrapping_add(var.len() as u32);
    for byte in symbol.iter().chain(var) {
        total = total.wrapping_add(u32::from(*byte));
    }
    total
}

fn decode_group_with_data_ergon(buf: &[u8], msg_offset: usize, bl: usize, version: u16) -> u32 {
    let dec = unsafe { TestMessage1Decoder::wrap_unchecked(buf, msg_offset, bl, version) };
    let tag1 = dec.tag1();
    let mut total = 0u32;
    dec.into_entries(|entry| -> Result<_, sbe_rt::DecodeError> {
        let symbol = entry.tag_group1();
        let tag2 = entry.tag_group2();
        let (var, complete) = entry.into_var_data_field()?;
        total = fold_group_entry(tag1, &symbol, tag2, var);
        Ok(complete)
    })
    .expect("entries");
    total
}

fn decode_group_with_data_tool(buf: &[u8], msg_offset: usize, bl: u16, version: u16) -> u32 {
    use sbe_tool_group_with_data::{
        ReadBuf, test_message_1_codec::decoder::TestMessage1Decoder as StDecoder,
    };
    let dec = StDecoder::default().wrap(ReadBuf::new(buf), 8 + msg_offset, bl, version);
    let tag1 = dec.tag_1();
    // The same walk as ergon's `into_entries`: every entry until the count is
    // exhausted, then back to the message with the limit after the group.
    let mut entries = dec.entries_decoder();
    let mut total = 0u32;
    while entries.advance().expect("advance").is_some() {
        let symbol = entries.tag_group_1();
        let tag2 = entries.tag_group_2();
        let coords = entries.var_data_field_decoder();
        let var = entries.var_data_field_slice(coords);
        total = fold_group_entry(tag1, &symbol, tag2, var);
    }
    // Discarded like ergon's next stage: `black_box`ing only this arm's
    // parent stored a whole decoder per op that ergon never pays.
    entries.parent().expect("entries parent");
    total
}

fn assert_group_with_data_value_parity(encoded: &[u8], bl: usize, version: u16) {
    let ergo = decode_group_with_data_ergon(encoded, 0, bl, version);
    let tool = decode_group_with_data_tool(encoded, 0, bl as u16, version);
    assert_eq!(ergo, tool, "group+var-data decode must match before timing");
    assert_eq!(
        ergo,
        fold_group_entry(42, &GROUP_SYMBOL, GROUP_TAG2, GROUP_VAR)
    );
}

fn bench_group_with_data(c: &mut Criterion) {
    let mut group = parity_group(c, "parity_extended/group_with_data");
    group.throughput(Throughput::Elements(AMP as u64));

    let len = TestMessage1Encoder::compute_length()
        .entries(1)
        .var_data_field(GROUP_VAR.len())
        .unwrap()
        .encoded_length_with_header();

    let mut big_buf = vec![0u8; len * AMP];
    for i in 0..AMP {
        let elen = encode_group_with_data_message(&mut big_buf[i * len..]);
        assert_eq!(elen, len);
    }

    let header = MessageHeader(read_bytes::<8>(&big_buf, 0));
    let bl = header.block_length() as usize;
    let version = header.version();
    assert_group_with_data_value_parity(&big_buf[..len], bl, version);

    group.bench_function("ergo-sbe", |b| {
        b.iter(|| {
            let buf = black_box(&big_buf);
            let mut total: u32 = 0;
            for i in 0..AMP {
                total = total.wrapping_add(decode_group_with_data_ergon(buf, i * len, bl, version));
            }
            black_box(total);
        });
    });

    group.bench_function("sbe-tool", |b| {
        b.iter(|| {
            let buf = black_box(&big_buf);
            let mut total: u32 = 0;
            for i in 0..AMP {
                total = total.wrapping_add(decode_group_with_data_tool(
                    buf,
                    i * len,
                    bl as u16,
                    version,
                ));
            }
            black_box(total);
        });
    });

    group.finish();
}

criterion_group! {
    name = parity_extended;
    config = Criterion::default()
        .measurement_time(Duration::from_millis(500))
        .sample_size(200);
    targets = bench_optional_enum_nullify, bench_group_with_data
}
criterion_main!(parity_extended);
