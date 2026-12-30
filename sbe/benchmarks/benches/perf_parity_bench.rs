//! Performance parity: ergon vs sbe-tool (Java reference) head-to-head.
//!
//! Both codecs decode the same Java-produced Car fixture. The partial-read
//! cases also use the TestMessage1 fixture from the group-with-data schema.
//! Every maintained ratio must remain at or below
//! 1.00; a repeatable sbe-tool win is investigated as either a benchmark defect
//! or an ergon regression.
//!
//! The four `parity/partial_read/*` pairs (`car_header`, `car_fields`,
//! `test_message1_header`, `test_message1_fields`) are not read by
//! `scripts/check-bench-gate.sh`, so their wall-clock ratios are ungated
//! diagnostics. `scripts/compare-sbe-probe-pairs.py` grades the same pairs on
//! Ir/op, strictly, when the Linux probe runner first records them.
//!
//! Performance benchmarking generated codecs is notoriously difficult and
//! easy to get wrong. Treat surprising ratios as suspected benchmark bugs
//! until exact work, optimizer opacity, batching, LTO/no-LTO behaviour, and
//! optimized instructions have all been reviewed. Please report any mistake.
//!
//! Note: sbe-tool uses a different API pattern (mutable self, parent
//! references, advance()-based group iteration). These benchmarks compare
//! semantically equivalent operations — same fields, same buffer, same count.
//! Keep-alive rule (the `encode/session_keep_alive` fairness fix, BENCHMARKS.md):
//! sbe-tool's `wrap` does no bounds check, so a matched pair runs ergon's
//! unchecked constructor — ergon's checked `wrap` proves the extent and then
//! panics, which is unequal work. Every body-wrap decode pair, gated
//! `decode/entry_point` included, proves the extent in an untimed preflight and
//! times `wrap_unchecked` against sbe-tool's zero-check wrap.
//!
//! Results are profile-specific. The fairness audit found that sbe-tool
//! performs well with and without LTO because its generated accessors carry
//! explicit `#[inline]` annotations; pre-fix ergon did not and became slower
//! than sbe-tool without LTO. Ergon's hot accessors are now annotated, but both
//! profiles remain mandatory to catch a recurrence.
//! Header-inclusive, header-only, and body-only encode cases are reported
//! separately so fused header stores do not masquerade as scalar-field speed.
//! Within each case both arms must match sbe-tool:
//! - header+body / header-only: ergon `wrap_and_apply_header` ↔ sbe-tool
//!   `wrap(8)` then `header(0).parent()` (official order, before body setters)
//! - body-only: ergon `wrap(0)` ↔ sbe-tool `wrap(8)` with **no** `.header(0)`
//! Never invent length as `8 + encoded_length()` without a real header write.

#![allow(
    unsafe_code,
    missing_docs,
    unused_variables,
    dead_code,
    unused_mut,
    unused_must_use,
    unused_assignments,
    unused_comparisons,
    unused_attributes
)]
#![allow(clippy::all, clippy::pedantic, clippy::restriction, clippy::nursery)]

// ergon generated code

use ergo_sbe_benchmarks::partial_read::{
    CarBody, TestMessage1Body, ergo_header, header_prefix, test_message1_fixture, tool_header,
};
use ergo_sbe_benchmarks::{
    THROUGHPUT_SLOT, assert_baseline_wrap_extent, assert_stream_wrap_extent, ergo_car::*,
    sample_decode_throughput, sample_encode_throughput, sbe_tool_car_body_decoder,
    throughput_decode_ergo, throughput_decode_tool, throughput_encode_ergo, throughput_encode_tool,
};

// sbe-tool Rust SBE generated code (patched for module inclusion)

use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use std::hint::black_box;
use std::time::Duration;

#[path = "_common.rs"]
mod common;
use common::BASELINE;

// Sub-nanosecond codec operations are shorter than the timing harness and are
// highly sensitive to code placement. Repeat identical work inside each
// Criterion iteration so maintained ratios measure codec work.
const MICRO_BATCH_SIZE: usize = 1_024;
const BATCH_SIZE: usize = 10_000;

/// Keep repeated codec reads/writes observable without black-box stack spills.
#[inline(always)]
fn clobber_memory() {
    unsafe { core::arch::asm!("", options(nostack, preserves_flags)) };
}

/// Per-slot buffer view shared by both arms of every encode pair.
///
/// The extent is proved once — by the allocation (`BATCH_SIZE * slot`) and the
/// parity assert in the gated function — and the timed region must not re-prove
/// it. A safe `buf[off..off + slot]` index emits a bounds check every
/// iteration, and rustc does not fuse that check the same way twice: on aarch64
/// it compiled one arm's as `adds`+`b.hs` and the other's as `add`+`cmp`+`b.lo`,
/// one extra instruction per iteration, which measured as a several-percent
/// wall-clock gap while the hot loops were otherwise instruction-identical. That
/// reads the harness, not the codec. Both arms index through this helper so the
/// timed loops retire the same instructions. Guarded mechanically by
/// `fairness_policy_test::encode_arms_index_the_buffer_without_a_per_iteration_bounds_check`.
///
/// # Safety
///
/// `base.add(off..off + len)` must be in bounds of the allocation the caller
/// owns, and the returned view must not be aliased by any other live `&mut`.
#[inline(always)]
const unsafe fn slot_slice<'a>(base: *mut u8, off: usize, len: usize) -> &'a mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(base.add(off), len) }
}

/// Stack slot for a decoder that a timed loop passes to `black_box` by value.
///
/// Left to itself the compiler put ergon's 40-byte decoder 8 bytes past a
/// 16-byte boundary and sbe-tool's 48-byte one on it. Neoverse N1 then took
/// 3.23 ns for ergon's stores against 2.56 ns when aligned, for the same
/// instructions, so the ratio read the stack layout and not the codec.
#[repr(align(64))]
struct StackSlot<T>(T);

const SCALAR_FRAME_SIZE: usize = CarEncoder::HEADER_LENGTH + CarEncoder::BLOCK_LENGTH;

/// # Safety
/// Every frame must hold at least `SCALAR_FRAME_SIZE` bytes.
#[inline(always)]
unsafe fn encode_scalar_bodies_ergo(frames: &mut [&mut [u8]], serial: u64, year: u16) {
    for frame in frames {
        // SAFETY: the caller proves every frame's fixed extent before timing.
        unsafe { CarEncoder::wrap_unchecked(frame, 0) }
            .serial_number(serial)
            .model_year(year);
        clobber_memory();
    }
}

#[inline(always)]
fn encode_scalar_bodies_tool(frames: &mut [&mut [u8]], serial: u64, year: u16) {
    use ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::{
        WriteBuf, car_codec::encoder::CarEncoder as ToolCarEncoder,
    };
    for frame in frames {
        ToolCarEncoder::default()
            .wrap(WriteBuf::new(frame), 8)
            .serial_number(serial)
            .model_year(year);
        clobber_memory();
    }
}

// Header bytes for sbe-tool decoder construction
fn sbe_tool_block_length() -> u16 {
    u16::from_le_bytes(BASELINE[0..2].try_into().unwrap())
}
fn sbe_tool_version() -> u16 {
    u16::from_le_bytes(BASELINE[6..8].try_into().unwrap())
}

// Pre-computed ergon header fields (validate once per stream, like sbe-tool).
// In a real feed handler these are read once at session setup, not per message.
fn ergo_sbe_header_fields() -> (usize, u16) {
    let header = MessageHeader(read_bytes::<8>(BASELINE, 0));
    (header.block_length() as usize, header.version())
}

fn assert_decode_parity() {
    let bl = sbe_tool_block_length();
    let ver = sbe_tool_version();
    let ergon = CarDecoder::try_from(BASELINE).unwrap();
    let sbe_tool = sbe_tool_car_body_decoder(BASELINE, 0, bl, ver);

    assert_eq!(ergon.serial_number(), sbe_tool.serial_number());
    assert_eq!(ergon.model_year(), sbe_tool.model_year());
    assert_eq!(ergon.available() as u8, sbe_tool.available() as u8);
    assert_eq!(ergon.code() as u8, sbe_tool.code() as u8);
    assert_eq!(ergon.some_numbers(), sbe_tool.some_numbers());
    assert_eq!(ergon.vehicle_code(), sbe_tool.vehicle_code());
    assert_eq!(ergon.extras().0, sbe_tool.extras().0);

    let ergon_engine = ergon.engine();
    let sbe_tool_engine = sbe_tool.engine_decoder();
    assert_eq!(ergon_engine.capacity(), sbe_tool_engine.capacity());
    assert_eq!(
        ergon_engine.num_cylinders(),
        sbe_tool_engine.num_cylinders()
    );
    assert_eq!(
        ergon_engine.manufacturer_code(),
        sbe_tool_engine.manufacturer_code()
    );
    assert_eq!(ergon_engine.efficiency(), sbe_tool_engine.efficiency());
    assert_eq!(
        ergon_engine.booster_enabled() as u8,
        sbe_tool_engine.booster_enabled() as u8
    );
    let ergon_booster = ergon_engine.booster();
    let sbe_tool_booster = sbe_tool_engine.booster_decoder();
    assert_eq!(
        ergon_booster.boost_type() as u8,
        sbe_tool_booster.boost_type() as u8
    );
    assert_eq!(ergon_booster.horse_power(), sbe_tool_booster.horse_power());

    let mut ergon_fuel = Vec::new();
    let mut ergon_perf = Vec::new();
    let ergon_after_performance = CarDecoder::try_from(BASELINE)
        .unwrap()
        .into_fuel_figures(|ergon_entry| -> Result<_, sbe_rt::DecodeError> {
            let speed = ergon_entry.speed();
            let mpg = ergon_entry.mpg().to_bits();
            let (usage, complete) = ergon_entry.into_usage_description()?;
            ergon_fuel.push((speed, mpg, usage.to_vec()));
            Ok(complete)
        })
        .unwrap()
        .into_performance_figures(|ergon_entry| -> Result<_, sbe_rt::DecodeError> {
            let octane = ergon_entry.octane_rating();
            let mut acc = Vec::new();
            let mut acc_iter = ergon_entry.into_acceleration()?;
            for ergon_acceleration in &mut acc_iter {
                acc.push((
                    ergon_acceleration.mph(),
                    ergon_acceleration.seconds().to_bits(),
                ));
            }
            ergon_perf.push((octane, acc));
            acc_iter.finish()
        })
        .unwrap();
    let (ergon_manufacturer, ergon_after_manufacturer) =
        ergon_after_performance.into_manufacturer().unwrap();
    let (ergon_model, ergon_after_model) = ergon_after_manufacturer.into_model().unwrap();
    let (ergon_activation_code, _) = ergon_after_model.into_activation_code().unwrap();

    let mut sbe_tool_car = sbe_tool_car_body_decoder(BASELINE, 0, bl, ver);
    let mut sbe_tool_fuel = sbe_tool_car.fuel_figures_decoder();
    let mut tool_fuel = Vec::new();
    while sbe_tool_fuel.advance().unwrap().is_some() {
        let usage_description = sbe_tool_fuel.usage_description_decoder();
        tool_fuel.push((
            sbe_tool_fuel.speed(),
            sbe_tool_fuel.mpg().to_bits(),
            sbe_tool_fuel
                .usage_description_slice(usage_description)
                .to_vec(),
        ));
    }
    sbe_tool_car = sbe_tool_fuel.parent().unwrap();
    let mut sbe_tool_performance = sbe_tool_car.performance_figures_decoder();
    let mut tool_perf = Vec::new();
    while sbe_tool_performance.advance().unwrap().is_some() {
        let octane = sbe_tool_performance.octane_rating();
        let mut sbe_tool_acceleration = sbe_tool_performance.acceleration_decoder();
        let mut acc = Vec::new();
        while sbe_tool_acceleration.advance().unwrap().is_some() {
            acc.push((
                sbe_tool_acceleration.mph(),
                sbe_tool_acceleration.seconds().to_bits(),
            ));
        }
        tool_perf.push((octane, acc));
        sbe_tool_performance = sbe_tool_acceleration.parent().unwrap();
    }
    sbe_tool_car = sbe_tool_performance.parent().unwrap();
    let sbe_tool_manufacturer = sbe_tool_car.manufacturer_decoder();
    let sbe_tool_model = sbe_tool_car.model_decoder();
    let sbe_tool_activation_code = sbe_tool_car.activation_code_decoder();

    assert_eq!(ergon_fuel, tool_fuel);
    assert_eq!(ergon_perf, tool_perf);
    assert_eq!(
        ergon_manufacturer,
        sbe_tool_car.manufacturer_slice(sbe_tool_manufacturer)
    );
    assert_eq!(ergon_model, sbe_tool_car.model_slice(sbe_tool_model));
    assert_eq!(
        ergon_activation_code,
        sbe_tool_car.activation_code_slice(sbe_tool_activation_code)
    );
}

fn assert_ordered_decode_parity() {
    let (bl_e, ver_e) = ergo_sbe_header_fields();
    assert!(
        CarDecoder::try_wrap(BASELINE, 0, bl_e, ver_e).is_ok(),
        "baseline must pass the version-aware fixed extent proof"
    );

    let car = unsafe { CarDecoder::wrap_unchecked(BASELINE, 0, bl_e, ver_e) };
    let mut fuel_rows = Vec::new();
    let mut perf_rows = Vec::new();
    let mut manufacturer = &[][..];
    let mut model = &[][..];
    let mut activation_code = &[][..];
    car.ordered()
        .fuel_figures(|entry, _info| -> Result<_, sbe_rt::DecodeError> {
            let speed = entry.speed();
            let mpg = entry.mpg().to_bits();
            entry.ordered().usage_description(|usage| {
                fuel_rows.push((speed, mpg, usage.to_vec()));
                Ok(())
            })
        })
        .unwrap()
        .performance_figures(|entry, _info| -> Result<_, sbe_rt::DecodeError> {
            let octane = entry.octane_rating();
            let mut acc = Vec::new();
            let complete = entry.ordered().acceleration(|a, _info| {
                acc.push((a.mph(), a.seconds().to_bits()));
                Ok(())
            })?;
            perf_rows.push((octane, acc));
            Ok(complete)
        })
        .unwrap()
        .manufacturer(|mfr| {
            manufacturer = mfr;
            Ok(())
        })
        .unwrap()
        .model(|m| {
            model = m;
            Ok(())
        })
        .unwrap()
        .activation_code(|code| {
            activation_code = code;
            Ok(())
        })
        .unwrap();

    let mut expected_fuel = Vec::new();
    let expected = CarDecoder::try_from(BASELINE).unwrap();
    for entry in expected.fuel_figures().unwrap() {
        let entry = entry.unwrap();
        expected_fuel.push((
            entry.speed(),
            entry.mpg().to_bits(),
            entry.usage_description().unwrap().to_vec(),
        ));
    }
    let mut expected_perf = Vec::new();
    for entry in expected.performance_figures().unwrap() {
        let entry = entry.unwrap();
        let acc: Vec<_> = entry
            .acceleration()
            .unwrap()
            .map(|a| (a.mph(), a.seconds().to_bits()))
            .collect();
        expected_perf.push((entry.octane_rating(), acc));
    }
    let (expected_manufacturer, after_manufacturer) = expected
        .skip_fuel_figures()
        .unwrap()
        .skip_performance_figures()
        .unwrap()
        .into_manufacturer()
        .unwrap();
    let (expected_model, after_model) = after_manufacturer.into_model().unwrap();
    let (expected_activation, _) = after_model.into_activation_code().unwrap();

    assert_eq!(fuel_rows, expected_fuel);
    assert_eq!(perf_rows, expected_perf);
    assert_eq!(manufacturer, expected_manufacturer);
    assert_eq!(model, expected_model);
    assert_eq!(activation_code, expected_activation);
}

fn bench_decode_entry_point(c: &mut Criterion) {
    assert_decode_parity();
    let bl = sbe_tool_block_length();
    let ver = sbe_tool_version();
    let (bl_e, ver_e) = ergo_sbe_header_fields();
    assert_baseline_wrap_extent(BASELINE, 0, bl_e, ver_e);

    let mut group = parity_group(c, "parity/decode/entry_point");
    group.throughput(Throughput::Elements(MICRO_BATCH_SIZE as u64));

    // Gated arm, class `none` like the other body-wrap pairs: the extent is
    // proved once above, outside the measurement, and the timed region wraps
    // with the unchecked constructor. Keep-alive rule (BENCHMARKS.md): match
    // sbe-tool's zero-check `wrap`, which only stores buffer/offset/block-
    // length/version. A validating wrap in the timer would charge ergon for a
    // bounds proof its reference never performs.
    group.bench_function("ergo-sbe_wrap", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let car =
                    unsafe { CarDecoder::wrap_unchecked(black_box(BASELINE), 0, bl_e, ver_e) };
                black_box(StackSlot(car));
            }
        });
    });

    // Informational: full validation (header read + schema_id check every call).
    group.bench_function("ergo-sbe_try_from", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let car = CarDecoder::try_from(black_box(BASELINE)).unwrap();
                black_box(StackSlot(car));
            }
        });
    });

    group.bench_function("sbe-tool_wrap", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let car = sbe_tool_car_body_decoder(black_box(BASELINE), 0, bl, ver);
                black_box(StackSlot(car));
            }
        });
    });

    group.finish();
}

fn bench_decode_scalar(c: &mut Criterion) {
    let car = CarDecoder::try_from(BASELINE).unwrap();
    let bl = sbe_tool_block_length();
    let ver = sbe_tool_version();
    let sbe_tool_car = sbe_tool_car_body_decoder(BASELINE, 0, bl, ver);

    let mut group = parity_group(c, "parity/decode/scalar");
    group.throughput(Throughput::Elements(MICRO_BATCH_SIZE as u64));

    // Keep the 1024 field loads in the loop. A single `black_box` outside lets
    // LLVM rewrite the batch as `(serial_number + model_year) << 10`. Opaque
    // the decoder *inside* the batch (decode_array's shape) instead drowns
    // the getter under 1024 pointer store/reloads — LTO then ties (~1.004).
    // Empty asm is a memory clobber without that extra stack round-trip.
    // First arm in a group pays a position penalty (same class as encode/scalar
    // `warmup_body_only`). Throwaway; the gate matches `ergo-sbe` / `sbe-tool`.
    group.bench_function("warmup", |b| {
        b.iter(|| {
            let car = black_box(&car);
            let mut acc = 0u64;
            for _ in 0..MICRO_BATCH_SIZE {
                clobber_memory();
                acc = acc.wrapping_add(car.serial_number());
                acc = acc.wrapping_add(u64::from(car.model_year()));
            }
            black_box(acc);
        });
    });

    // ANCHOR: decode_scalar
    group.bench_function("ergo-sbe", |b| {
        b.iter(|| {
            let car = black_box(&car);
            let mut acc = 0u64;
            for _ in 0..MICRO_BATCH_SIZE {
                clobber_memory();
                acc = acc.wrapping_add(car.serial_number());
                acc = acc.wrapping_add(u64::from(car.model_year()));
            }
            black_box(acc);
        });
    });

    group.bench_function("sbe-tool", |b| {
        b.iter(|| {
            let sbe_tool_car = black_box(&sbe_tool_car);
            let mut acc = 0u64;
            for _ in 0..MICRO_BATCH_SIZE {
                clobber_memory();
                acc = acc.wrapping_add(sbe_tool_car.serial_number());
                acc = acc.wrapping_add(u64::from(sbe_tool_car.model_year()));
            }
            black_box(acc);
        });
    });
    // ANCHOR_END: decode_scalar

    group.finish();
}

fn bench_decode_array(c: &mut Criterion) {
    let car = CarDecoder::try_from(BASELINE).unwrap();
    let bl = sbe_tool_block_length();
    let ver = sbe_tool_version();
    let sbe_tool_car = sbe_tool_car_body_decoder(BASELINE, 0, bl, ver);

    let mut group = parity_group(c, "parity/decode/array");
    group.throughput(Throughput::Elements(MICRO_BATCH_SIZE as u64));

    group.bench_function("ergo-sbe", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let car = black_box(&car);
                let sn = car.some_numbers();
                black_box(sn);
            }
        });
    });

    group.bench_function("sbe-tool", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let sbe_tool_car = black_box(&sbe_tool_car);
                let sn = sbe_tool_car.some_numbers();
                black_box(sn);
            }
        });
    });

    group.finish();
}

fn bench_decode_composite(c: &mut Criterion) {
    let buf = replicate_baseline(MICRO_BATCH_SIZE);
    let msg_len = BASELINE.len();
    let bl = sbe_tool_block_length();
    let ver = sbe_tool_version();
    let (bl_e, ver_e) = ergo_sbe_header_fields();

    // Untimed: prove every message start the timed loop will wrap unchecked.
    assert_stream_wrap_extent(&buf, msg_len, MICRO_BATCH_SIZE, bl_e, ver_e);

    let ergo_car = CarDecoder::wrap(&buf, 0, bl_e, ver_e);
    let ergo_engine = ergo_car.engine();
    let tool_engine = sbe_tool_car_body_decoder(&buf, 0, bl, ver).engine_decoder();
    assert_eq!(ergo_engine.capacity(), tool_engine.capacity());
    assert_eq!(ergo_engine.num_cylinders(), tool_engine.num_cylinders());

    let mut group = parity_group(c, "parity/decode/composite");
    group.throughput(Throughput::Elements(MICRO_BATCH_SIZE as u64));

    // Traverse a contiguous stream so the gate measures composite decoding,
    // not the code address of a loop repeatedly loading the same three bytes.
    //
    // Equal work: sbe-tool's `wrap` only stores buffer, offset, block length,
    // and version — it performs no extent check. Ergon's bare `wrap` proves the
    // version-aware fixed extent on every message, so timing it here would
    // charge ergon for a bounds proof its reference never performs. The extent
    // is proven once above (both arms decoded the same stream and agreed on
    // every field), and the timed region uses the matching unchecked
    // constructor — the same validation class the other maintained pairs use.
    group.bench_function("ergo-sbe_engine", |b| {
        b.iter(|| {
            let buf = black_box(buf.as_slice());
            let mut total_capacity = 0_u64;
            let mut total_cylinders = 0_u64;
            let mut off = 0;
            for _ in 0..MICRO_BATCH_SIZE {
                // SAFETY: `buf` is a prebuilt concat of whole baseline frames,
                // so every `off` is a message start with a proven extent.
                let car = unsafe { CarDecoder::wrap_unchecked(buf, off, bl_e, ver_e) };
                let engine = car.engine();
                total_capacity += u64::from(engine.capacity());
                total_cylinders += u64::from(engine.num_cylinders());
                off += msg_len;
            }
            black_box((total_capacity, total_cylinders));
        });
    });

    group.bench_function("sbe-tool_engine", |b| {
        b.iter(|| {
            let buf = black_box(buf.as_slice());
            let mut total_capacity = 0_u64;
            let mut total_cylinders = 0_u64;
            let mut off = 0;
            for _ in 0..MICRO_BATCH_SIZE {
                let engine = sbe_tool_car_body_decoder(buf, off, bl, ver).engine_decoder();
                total_capacity += u64::from(engine.capacity());
                total_cylinders += u64::from(engine.num_cylinders());
                off += msg_len;
            }
            black_box((total_capacity, total_cylinders));
        });
    });

    group.finish();
}

fn replicate_baseline(count: usize) -> Vec<u8> {
    let msg_len = BASELINE.len();
    let mut buf = vec![0; count * msg_len];
    for chunk in buf.chunks_mut(msg_len) {
        chunk.copy_from_slice(BASELINE);
    }
    buf
}

fn bench_throughput_batch(c: &mut Criterion) {
    let buf = replicate_baseline(BATCH_SIZE);
    let msg_len = BASELINE.len();
    let bl = sbe_tool_block_length();
    let ver = sbe_tool_version();
    // Validate the stream header once (real feed-handler pattern), then decode fast.
    let (bl_e, ver_e) = ergo_sbe_header_fields();
    // Untimed: prove every message start the timed loop will wrap unchecked.
    assert_stream_wrap_extent(&buf, msg_len, BATCH_SIZE, bl_e, ver_e);
    let decoded = sample_decode_throughput(&buf, msg_len, BATCH_SIZE, bl_e, ver_e, bl, ver);
    assert_eq!(&buf[..msg_len], BASELINE);
    assert_eq!(decoded.ergo_serial, decoded.tool_serial);
    assert_eq!(decoded.ergo_year, decoded.tool_year);
    assert_eq!(decoded.ergo_serial, BATCH_SIZE as u64 * decoded.one_serial);
    assert_eq!(decoded.ergo_year, BATCH_SIZE as u64 * decoded.one_year);

    let mut group = parity_group(c, "parity/throughput/batch_10k");
    group.throughput(Throughput::Elements(BATCH_SIZE as u64));

    // Equal work: both arms stride absolute offsets into one prebuilt buffer
    // (no per-message re-slice). Body starts at off+8 after the LE header.
    // sbe-tool `wrap` does no extent check — use ergon `wrap_unchecked` so the
    // gated pair measures equal logical work (field loads), not product bare
    // wrap's intentional version-aware bounds proof on every message.
    group.bench_function("ergo-sbe", |b| {
        b.iter(|| {
            let mut total: u64 = 0;
            let mut total_year: u64 = 0;
            let mut off = 0;
            for _ in 0..BATCH_SIZE {
                // SAFETY: `buf` is a prebuilt concat of full baseline frames;
                // each `off` is a message start with proven header+body extent.
                let (serial, year) =
                    unsafe { throughput_decode_ergo(black_box(buf.as_slice()), off, bl_e, ver_e) };
                total += serial;
                total_year += year;
                off += msg_len;
            }
            black_box((total, total_year));
        });
    });

    group.bench_function("sbe-tool", |b| {
        b.iter(|| {
            let mut total: u64 = 0;
            let mut total_year: u64 = 0;
            let mut off = 0;
            for _ in 0..BATCH_SIZE {
                let (serial, year) =
                    throughput_decode_tool(black_box(buf.as_slice()), off, bl, ver);
                total += serial;
                total_year += year;
                off += msg_len;
            }
            black_box((total, total_year));
        });
    });

    group.finish();
}

fn bench_encode_scalar(c: &mut Criterion) {
    let mut group = parity_group(c, "parity/encode/scalar");
    group.throughput(Throughput::Elements(MICRO_BATCH_SIZE as u64));

    // ── length parity: both codecs must produce identical encoded lengths ──
    {
        use ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::{
            Encoder, WriteBuf,
            boolean_type::BooleanType as ToolBool,
            boost_type::BoostType as ToolBoost,
            car_codec::encoder::{
                CarEncoder as ToolCarEnc, FuelFiguresEncoder as ToolFuel,
                PerformanceFiguresEncoder as ToolPerf,
            },
            model::Model as ToolModel,
            optional_extras::OptionalExtras as ToolExtras,
        };
        // Encode a complete Car message with both codecs, verify lengths match.
        let mut ebuf = [0u8; 512];
        let ergo_len = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
            .fixed(&CarFixedFields {
                serial_number: 42,
                model_year: 2020,
                available: BooleanType::T,
                code: Model::A,
                some_numbers: [0; 4],
                vehicle_code: *b"ABCDEF",
                extras: OptionalExtras::default(),
                engine: Engine::new(
                    0,
                    0,
                    *b"ABC",
                    0,
                    BooleanType::F,
                    Booster::new(BoostType::TURBO, 0),
                ),
            })
            .fuel_figures(0, |_| Ok(()))
            .unwrap()
            .performance_figures(0, |_| Ok(()))
            .unwrap()
            .manufacturer(b"X")
            .unwrap()
            .model(b"Y")
            .unwrap()
            .activation_code(b"Z")
            .unwrap()
            .encoded_length_with_header();

        let mut tbuf = [0u8; 512];
        // Official order: wrap body @ 8, header @ 0, then body fields.
        let t = ToolCarEnc::default().wrap(WriteBuf::new(&mut tbuf), 8);
        let mut h = t.header(0);
        let mut t = h.parent().unwrap();
        t.serial_number(42)
            .model_year(2020)
            .available(ToolBool::T)
            .code(ToolModel::A)
            .some_numbers(&[0; 4])
            .vehicle_code(b"ABCDEF")
            .extras(ToolExtras::default());
        let mut eng = t.engine_encoder();
        eng.capacity(0)
            .num_cylinders(0)
            .manufacturer_code(b"ABC")
            .efficiency(0)
            .booster_enabled(ToolBool::F);
        let mut boost = eng.booster_encoder();
        boost.boost_type(ToolBoost::TURBO).horse_power(0);
        eng = boost.parent().unwrap();
        t = eng.parent().unwrap();
        let mut fuel = ToolFuel::default();
        fuel = t.fuel_figures_encoder(0, fuel);
        t = fuel.parent().unwrap();
        let mut perf = ToolPerf::default();
        perf = t.performance_figures_encoder(0, perf);
        t = perf.parent().unwrap();
        t.manufacturer("X").model("Y").activation_code(b"Z");
        // Absolute frame end after wrap@8 + header write (not invented `8 + body`).
        let tool_len = t.get_limit();
        assert_eq!(
            ergo_len, tool_len,
            "encode/scalar length mismatch: ergon={ergo_len}, sbe-tool={tool_len}"
        );
    }

    {
        use ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::{
            WriteBuf, car_codec::encoder::CarEncoder as ToolCarEncoder,
        };

        // Exact frame: header (8) + fixed block (45). No tails are written in
        // this preflight, so the fixed extent is the exact frame size.
        // `compute_length_with_header()` is runtime-only here (Car has tails),
        // so the generated consts are the correct static sizing.
        const NEED: usize = CarEncoder::HEADER_LENGTH + CarEncoder::BLOCK_LENGTH;
        let mut ergon = [0u8; NEED];
        black_box(
            CarEncoder::wrap_and_apply_header(&mut ergon, 0)
                .serial_number(1234)
                .model_year(2013),
        );
        let mut sbe_tool = [0u8; NEED];
        black_box(
            ToolCarEncoder::default()
                .wrap(WriteBuf::new(&mut sbe_tool), 8)
                .header(0)
                .parent()
                .unwrap()
                .serial_number(1234)
                .model_year(2013),
        );
        assert_eq!(&ergon[..18], &sbe_tool[..18], "scalar header+body bytes");
    }

    // The timed body-only helpers write successive fixed-block destinations.
    // Check every destination, including untouched bytes.
    {
        let mut ergo_slab = vec![0xA5; SCALAR_FRAME_SIZE * MICRO_BATCH_SIZE];
        let mut tool_slab = ergo_slab.clone();
        let mut ergo_frames: Vec<_> = ergo_slab.chunks_exact_mut(SCALAR_FRAME_SIZE).collect();
        let mut tool_frames: Vec<_> = tool_slab.chunks_exact_mut(SCALAR_FRAME_SIZE).collect();
        // SAFETY: chunks_exact_mut gives every frame its full fixed extent.
        unsafe { encode_scalar_bodies_ergo(&mut ergo_frames, 1234, 2013) };
        encode_scalar_bodies_tool(&mut tool_frames, 1234, 2013);
        for (ergo, tool) in ergo_frames.iter().zip(&tool_frames) {
            assert_eq!(ergo, tool, "scalar body-only frame bytes");
            assert_eq!(&ergo[..8], &[0xA5; 8], "body-only leaves the header alone");
            assert_eq!(&ergo[8..16], &1234u64.to_le_bytes());
            assert_eq!(&ergo[16..18], &2013u16.to_le_bytes());
            assert!(ergo[18..].iter().all(|byte| *byte == 0xA5));
        }
    }

    // Header-inclusive API comparison.
    group.bench_function("ergo-sbe_header_and_body", |b| {
        let mut buf = [0u8; 512];
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                CarEncoder::wrap_and_apply_header(black_box(&mut buf), 0)
                    .serial_number(black_box(1234))
                    .model_year(black_box(2013));
            }
            black_box(&buf[..18]);
        });
    });

    group.bench_function("sbe-tool_header_and_body", |b| {
        let mut buf = [0u8; 512];
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::car_codec::encoder::CarEncoder::default()
                    .wrap(
                        ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::WriteBuf::new(black_box(&mut buf)),
                        8,
                    )
                    .header(0)
                    .parent()
                    .unwrap()
                    .serial_number(black_box(1234))
                    .model_year(black_box(2013));
            }
            black_box(&buf[..18]);
        });
    });

    // Header-only isolates fixed API setup and header-store costs. A stream of
    // destinations, as for the body below. One buffer behind a `black_box` a call
    // also stores the slice and loads it back, and the time followed that, not the
    // header: on an Apple M4 the unchecked constructor took twice as long as the
    // checked one, and on Graviton ergon's one test and one store took 1.5 times
    // as long as sbe-tool's four of each.
    group.bench_function("ergo-sbe_header_only", |b| {
        let mut slab = vec![0u8; SCALAR_FRAME_SIZE * MICRO_BATCH_SIZE];
        let mut frames: Vec<_> = slab.chunks_exact_mut(SCALAR_FRAME_SIZE).collect();
        b.iter(|| {
            for frame in black_box(frames.as_mut_slice()) {
                CarEncoder::wrap_and_apply_header(frame, 0);
                clobber_memory();
            }
        });
    });

    group.bench_function("sbe-tool_header_only", |b| {
        let mut slab = vec![0u8; SCALAR_FRAME_SIZE * MICRO_BATCH_SIZE];
        let mut frames: Vec<_> = slab.chunks_exact_mut(SCALAR_FRAME_SIZE).collect();
        b.iter(|| {
            for frame in black_box(frames.as_mut_slice()) {
                ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::car_codec::encoder::CarEncoder::default()
                    .wrap(
                        ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::WriteBuf::new(frame),
                        8,
                    )
                    .header(0);
                clobber_memory();
            }
        });
    });

    // Body-only isolates the two scalar setters. ergon wrap takes the message
    // start; sbe-tool wrap takes the absolute body offset. sbe-tool wrap does
    // no extent check — use wrap_unchecked so the gated pair is equal work
    // (same unfairness class as batch decode; product bare wrap still proves).
    // Write a stream of preallocated fixed-block destinations, with one opaque
    // descriptor per destination. Inputs are opaque once per batch; a memory
    // clobber keeps each frame's stores observable without black-box spills.
    // Reusing one destination instead lets bounds checks hoist out of the loop
    // and produces identical hot instructions: useful diagnostic evidence, but
    // it does not model a stream of outgoing destinations.
    // Both arms and the throwaway warmup use identical opacity; the gate
    // matches only the two named codec arms.
    group.bench_function("warmup_body_only", |b| {
        let mut slab = vec![0u8; SCALAR_FRAME_SIZE * MICRO_BATCH_SIZE];
        let mut frames: Vec<_> = slab.chunks_exact_mut(SCALAR_FRAME_SIZE).collect();
        b.iter(|| {
            let frames = black_box(frames.as_mut_slice());
            let serial = black_box(1234);
            let year = black_box(2013);
            // SAFETY: every preallocated chunk has its complete fixed extent.
            unsafe { encode_scalar_bodies_ergo(frames, serial, year) };
            black_box(frames);
        });
    });

    group.bench_function("ergo-sbe_body_only", |b| {
        let mut slab = vec![0u8; SCALAR_FRAME_SIZE * MICRO_BATCH_SIZE];
        let mut frames: Vec<_> = slab.chunks_exact_mut(SCALAR_FRAME_SIZE).collect();
        b.iter(|| {
            let frames = black_box(frames.as_mut_slice());
            let serial = black_box(1234);
            let year = black_box(2013);
            // SAFETY: every preallocated chunk has its complete fixed extent.
            unsafe { encode_scalar_bodies_ergo(frames, serial, year) };
            black_box(frames);
        });
    });

    group.bench_function("sbe-tool_body_only", |b| {
        let mut slab = vec![0u8; SCALAR_FRAME_SIZE * MICRO_BATCH_SIZE];
        let mut frames: Vec<_> = slab.chunks_exact_mut(SCALAR_FRAME_SIZE).collect();
        b.iter(|| {
            let frames = black_box(frames.as_mut_slice());
            let serial = black_box(1234);
            let year = black_box(2013);
            encode_scalar_bodies_tool(frames, serial, year);
            black_box(frames);
        });
    });

    group.finish();
}

fn bench_encode_throughput(c: &mut Criterion) {
    let encoded = sample_encode_throughput(BATCH_SIZE);
    assert_eq!(encoded.one_ergo, encoded.one_tool);
    assert_eq!(encoded.batch_ergo, encoded.batch_tool);
    assert_eq!(
        &encoded.batch_ergo[..THROUGHPUT_SLOT],
        &encoded.one_ergo[..]
    );
    assert_eq!(encoded.year_total, BATCH_SIZE as u64 * encoded.one_year);

    let mut group = parity_group(c, "parity/encode/throughput_10k");
    group.throughput(Throughput::Elements(BATCH_SIZE as u64));

    // Equal work: both arms encode header + 2 scalars per message, via the
    // same helpers the preflight just compared. Buffer allocated once and
    // reused — no alloc on the timed path.
    group.bench_function("ergo-sbe", |b| {
        let mut buf = vec![0u8; BATCH_SIZE * THROUGHPUT_SLOT];
        b.iter(|| {
            let base = buf.as_mut_ptr();
            for i in 0..BATCH_SIZE {
                let off = i * THROUGHPUT_SLOT;
                // SAFETY: `BATCH_SIZE * THROUGHPUT_SLOT` allocation, disjoint
                // per iteration. The extent is proved by the allocation and the
                // preflight above, not re-proved every iteration.
                black_box(throughput_encode_ergo(
                    unsafe { slot_slice(base, off, THROUGHPUT_SLOT) },
                    i as u64,
                ));
            }
            black_box(&buf);
        });
    });

    group.bench_function("sbe-tool", |b| {
        let mut buf = vec![0u8; BATCH_SIZE * THROUGHPUT_SLOT];
        b.iter(|| {
            let base = buf.as_mut_ptr();
            for i in 0..BATCH_SIZE {
                let off = i * THROUGHPUT_SLOT;
                // SAFETY: same extent proof as the ergo arm.
                black_box(throughput_encode_tool(
                    unsafe { slot_slice(base, off, THROUGHPUT_SLOT) },
                    i as u64,
                ));
            }
            black_box(&buf);
        });
    });

    group.finish();
}

/// A/A control for the SBE encode harness.
///
/// Both arms run the identical throughput encode chain — same codec, same
/// slice helper, same opaque serial. Their ratio is the harness's own null
/// distribution: any deviation from 1.0 is placement or timing sensitivity,
/// not codec work. Read it beside every maintained pair. A real pair whose
/// ratio falls inside this band has **no established winner** — inconclusive,
/// not an ergon loss and not an ergon win. Ceilings are unchanged; this only
/// says whether a ceiling breach is resolved.
///
/// `fairness_policy_test::aa_control_arms_run_identical_work` keeps the two
/// bodies textually identical.
fn bench_aa_control_encode_throughput(c: &mut Criterion) {
    let encoded = sample_encode_throughput(BATCH_SIZE);
    assert_eq!(encoded.one_ergo, encoded.one_tool);
    assert_eq!(encoded.batch_ergo, encoded.batch_tool);

    let mut group = parity_group(c, "parity/control/aa_encode_throughput");
    group.throughput(Throughput::Elements(BATCH_SIZE as u64));

    group.bench_function("arm_a", |b| {
        let mut buf = vec![0u8; BATCH_SIZE * THROUGHPUT_SLOT];
        b.iter(|| {
            let base = buf.as_mut_ptr();
            for i in 0..BATCH_SIZE {
                let off = i * THROUGHPUT_SLOT;
                // SAFETY: `BATCH_SIZE * THROUGHPUT_SLOT` allocation, disjoint
                // per iteration. The extent is proved by the allocation and the
                // preflight above, not re-proved every iteration.
                black_box(throughput_encode_ergo(
                    unsafe { slot_slice(base, off, THROUGHPUT_SLOT) },
                    i as u64,
                ));
            }
            black_box(&buf);
        });
    });

    group.bench_function("arm_b", |b| {
        let mut buf = vec![0u8; BATCH_SIZE * THROUGHPUT_SLOT];
        b.iter(|| {
            let base = buf.as_mut_ptr();
            for i in 0..BATCH_SIZE {
                let off = i * THROUGHPUT_SLOT;
                // SAFETY: `BATCH_SIZE * THROUGHPUT_SLOT` allocation, disjoint
                // per iteration. The extent is proved by the allocation and the
                // preflight above, not re-proved every iteration.
                black_box(throughput_encode_ergo(
                    unsafe { slot_slice(base, off, THROUGHPUT_SLOT) },
                    i as u64,
                ));
            }
            black_box(&buf);
        });
    });

    group.finish();
}

fn bench_decode_consuming_full(c: &mut Criterion) {
    // Fair four-way full-message decode over the same BASELINE buffer. All
    // arms read all encoded fixed fields, both composite levels, every fuel entry
    // (speed, mpg, usage_description), every performance entry (octane_rating +
    // nested acceleration mph/seconds), and all message-level var-data. Constants
    // are excluded because they do not read the wire. sbe-tool's advance() does
    // not skip per-entry tails, so every codec must traverse the same dynamic
    // members to advance. Extents are proven once outside the timed region;
    // timed wraps use the unchecked constructor.
    assert_decode_parity();
    assert_ordered_decode_parity();
    let bl = sbe_tool_block_length();
    let ver = sbe_tool_version();
    let (bl_e, ver_e) = ergo_sbe_header_fields();

    let mut group = parity_group(c, "parity/decode/full_message");
    group.throughput(Throughput::Elements(MICRO_BATCH_SIZE as u64));

    group.bench_function("ergo-sbe_random", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let car =
                    unsafe { CarDecoder::wrap_unchecked(black_box(BASELINE), 0, bl_e, ver_e) };
                black_box((
                    car.serial_number(),
                    car.model_year(),
                    car.available(),
                    car.code(),
                    car.some_numbers(),
                    car.vehicle_code(),
                    car.extras(),
                ));
                let engine = car.engine();
                // Observed at the same program point as the sbe-tool arm, which
                // must read these before `booster_decoder` consumes the engine.
                black_box((
                    engine.capacity(),
                    engine.num_cylinders(),
                    engine.manufacturer_code(),
                    engine.efficiency(),
                    engine.booster_enabled(),
                ));
                let booster = engine.booster();
                black_box((booster.boost_type(), booster.horse_power()));
                let mut fuel = car.fuel_figures().unwrap();
                while let Some(Ok(e)) = fuel.next() {
                    black_box((e.speed(), e.mpg()));
                    black_box(e.usage_description().unwrap());
                }
                let mut perf = car.performance_figures().unwrap();
                while let Some(Ok(e)) = perf.next() {
                    black_box(e.octane_rating());
                    for a in e.acceleration().unwrap() {
                        black_box((a.mph(), a.seconds()));
                    }
                }
                black_box(car.manufacturer().unwrap());
                black_box(car.model().unwrap());
                black_box(car.activation_code().unwrap());
            }
        });
    });

    group.bench_function("ergo-sbe_consuming", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let car =
                    unsafe { CarDecoder::wrap_unchecked(black_box(BASELINE), 0, bl_e, ver_e) };
                black_box((
                    car.serial_number(),
                    car.model_year(),
                    car.available(),
                    car.code(),
                    car.some_numbers(),
                    car.vehicle_code(),
                    car.extras(),
                ));
                let engine = car.engine();
                // Observed at the same program point as the sbe-tool arm, which
                // must read these before `booster_decoder` consumes the engine.
                black_box((
                    engine.capacity(),
                    engine.num_cylinders(),
                    engine.manufacturer_code(),
                    engine.efficiency(),
                    engine.booster_enabled(),
                ));
                let booster = engine.booster();
                black_box((booster.boost_type(), booster.horse_power()));
                let after_perf = car
                    .into_fuel_figures(|e| -> Result<_, sbe_rt::DecodeError> {
                        black_box((e.speed(), e.mpg()));
                        let (usage, complete) = e.into_usage_description()?;
                        black_box(usage);
                        Ok(complete)
                    })
                    .unwrap()
                    .into_performance_figures(|e| -> Result<_, sbe_rt::DecodeError> {
                        black_box(e.octane_rating());
                        let mut acc = e.into_acceleration()?;
                        for a in &mut acc {
                            black_box((a.mph(), a.seconds()));
                        }
                        acc.finish()
                    })
                    .unwrap();
                let (mfr, a1) = after_perf.into_manufacturer().unwrap();
                black_box(mfr);
                let (model, a2) = a1.into_model().unwrap();
                black_box(model);
                let (code, _done) = a2.into_activation_code().unwrap();
                black_box(code);
            }
        });
    });

    group.bench_function("ergo-sbe_ordered", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let car =
                    unsafe { CarDecoder::wrap_unchecked(black_box(BASELINE), 0, bl_e, ver_e) };
                black_box((
                    car.serial_number(),
                    car.model_year(),
                    car.available(),
                    car.code(),
                    car.some_numbers(),
                    car.vehicle_code(),
                    car.extras(),
                ));
                let engine = car.engine();
                // Observed at the same program point as the sbe-tool arm, which
                // must read these before `booster_decoder` consumes the engine.
                black_box((
                    engine.capacity(),
                    engine.num_cylinders(),
                    engine.manufacturer_code(),
                    engine.efficiency(),
                    engine.booster_enabled(),
                ));
                let booster = engine.booster();
                black_box((booster.boost_type(), booster.horse_power()));
                // The ordered lane, not a second copy of the staged one:
                // same fields, same traversal, one callback per tail.
                car.ordered()
                    .fuel_figures(|entry, _info| -> Result<_, sbe_rt::DecodeError> {
                        black_box((entry.speed(), entry.mpg()));
                        entry.ordered().usage_description(|usage| {
                            black_box(usage);
                            Ok(())
                        })
                    })
                    .unwrap()
                    .performance_figures(|entry, _info| -> Result<_, sbe_rt::DecodeError> {
                        black_box(entry.octane_rating());
                        entry.ordered().acceleration(|a, _info| {
                            black_box((a.mph(), a.seconds()));
                            Ok(())
                        })
                    })
                    .unwrap()
                    .manufacturer(|mfr| -> Result<(), sbe_rt::DecodeError> {
                        black_box(mfr);
                        Ok(())
                    })
                    .unwrap()
                    .model(|model| -> Result<(), sbe_rt::DecodeError> {
                        black_box(model);
                        Ok(())
                    })
                    .unwrap()
                    .activation_code(|code| -> Result<(), sbe_rt::DecodeError> {
                        black_box(code);
                        Ok(())
                    })
                    .unwrap();
            }
        });
    });

    group.bench_function("sbe-tool", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let mut car = sbe_tool_car_body_decoder(black_box(BASELINE), 0, bl, ver);
                black_box((
                    car.serial_number(),
                    car.model_year(),
                    car.available(),
                    car.code(),
                    car.some_numbers(),
                    car.vehicle_code(),
                    car.extras(),
                ));
                let engine = car.engine_decoder();
                black_box((
                    engine.capacity(),
                    engine.num_cylinders(),
                    engine.manufacturer_code(),
                    engine.efficiency(),
                    engine.booster_enabled(),
                ));
                let mut booster = engine.booster_decoder();
                black_box((booster.boost_type(), booster.horse_power()));
                let mut engine = booster.parent().unwrap();
                car = engine.parent().unwrap();
                let mut ff = car.fuel_figures_decoder();
                while let Some(_) = ff.advance().unwrap() {
                    black_box((ff.speed(), ff.mpg()));
                    let c = ff.usage_description_decoder();
                    black_box(ff.usage_description_slice(c));
                }
                car = ff.parent().unwrap();
                let mut pf = car.performance_figures_decoder();
                while let Some(_) = pf.advance().unwrap() {
                    black_box(pf.octane_rating());
                    let mut acc = pf.acceleration_decoder();
                    while let Some(_) = acc.advance().unwrap() {
                        black_box((acc.mph(), acc.seconds()));
                    }
                    pf = acc.parent().unwrap();
                }
                car = pf.parent().unwrap();
                let mfr = car.manufacturer_decoder();
                black_box(car.manufacturer_slice(mfr));
                let model = car.model_decoder();
                black_box(car.model_slice(model));
                let code = car.activation_code_decoder();
                black_box(car.activation_code_slice(code));
            }
        });
    });

    group.finish();
}

fn bench_encode_full_stage_transition(c: &mut Criterion) {
    // ergon-only stage-transition diagnostic (no sbe-tool equivalent) — not a
    // parity scenario, so the group is not under parity/.
    let mut group = parity_group(c, "encode/full_stage");
    group.throughput(Throughput::Elements(1));

    group.bench_function("ergo-sbe", |b| {
        let mut buf = [0u8; 512];
        b.iter(|| {
            let len = CarEncoder::wrap_and_apply_header(black_box(&mut buf), 0)
                .fixed(&CarFixedFields {
                    serial_number: 1234,
                    model_year: 2013,
                    available: BooleanType::T,
                    code: Model::A,
                    some_numbers: [1u32, 2, 3, 4],
                    vehicle_code: [97, 98, 99, 100, 101, 102],
                    extras: OptionalExtras::default(),
                    engine: Engine::new(
                        2000,
                        4,
                        [49, 0, 0],
                        0i8,
                        BooleanType::F,
                        Booster::new(BoostType::TURBO, 0),
                    ),
                })
                .fuel_figures(2, |g| {
                    g.add(|mut e| {
                        e.speed(30).mpg(35.9);
                        e.usage_description(b"")
                    })?;
                    g.add(|mut e| {
                        e.speed(55).mpg(40.0);
                        e.usage_description(b"")
                    })
                })
                .unwrap()
                .performance_figures(1, |g| {
                    g.add(|mut e| {
                        e.octane_rating(95);
                        e.acceleration(0, |_| Ok(()))
                    })?;
                    Ok(())
                })
                .unwrap()
                .manufacturer(b"Honda")
                .unwrap()
                .model(b"Civic")
                .unwrap()
                .activation_code(b"abc")
                .unwrap()
                .encoded_length_with_header();
            black_box(&buf[..len]);
        });
    });

    group.finish();
}

fn assert_full_message_encode_wire_parity() {
    use ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::{
        Encoder, WriteBuf,
        boolean_type::BooleanType as ToolBool,
        boost_type::BoostType as ToolBoost,
        car_codec::encoder::{
            CarEncoder as ToolCarEnc, FuelFiguresEncoder as ToolFuel,
            PerformanceFiguresEncoder as ToolPerf,
        },
        model::Model as ToolModel,
        optional_extras::OptionalExtras as ToolExtras,
    };

    let mut ebuf = [0u8; 512];
    let ergo_len = CarEncoder::wrap_and_apply_header(&mut ebuf, 0)
        .fixed(&CarFixedFields {
            serial_number: 99,
            model_year: 2020,
            available: BooleanType::T,
            code: Model::C,
            some_numbers: [9, 8, 7, 6],
            vehicle_code: *b"XYZXYZ",
            extras: OptionalExtras::default(),
            engine: Engine::new(
                1600,
                4,
                *b"ABC",
                10,
                BooleanType::F,
                Booster::new(BoostType::SUPERCHARGER, 50),
            ),
        })
        .fuel_figures(1, |g| {
            g.add(|mut ent| {
                ent.speed(40).mpg(33.3);
                ent.usage_description(b"city")
            })?;
            Ok(())
        })
        .unwrap()
        .performance_figures(0, |_| Ok(()))
        .unwrap()
        .manufacturer(b"Toyota")
        .unwrap()
        .model(b"Yaris")
        .unwrap()
        .activation_code(b"zz")
        .unwrap()
        .encoded_length_with_header();

    let mut tbuf = [0u8; 512];
    let t = ToolCarEnc::default().wrap(WriteBuf::new(&mut tbuf), 8);
    let mut h = t.header(0);
    let mut t = h.parent().unwrap();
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
    let mut fuel = ToolFuel::default();
    fuel = t.fuel_figures_encoder(1, fuel);
    fuel.advance().unwrap();
    fuel.speed(40).mpg(33.3);
    fuel.usage_description(b"city");
    t = fuel.parent().unwrap();
    let mut perf = ToolPerf::default();
    perf = t.performance_figures_encoder(0, perf);
    t = perf.parent().unwrap();
    t.manufacturer("Toyota")
        .model("Yaris")
        .activation_code(b"zz");
    let tool_len = t.get_limit();
    assert_eq!(ergo_len, tool_len, "wire parity length");
    assert_eq!(&ebuf[..ergo_len], &tbuf[..tool_len], "wire parity bytes");
}

fn bench_wire_parity_encode_full_message(c: &mut Criterion) {
    use ergo_sbe_benchmarks::sbe_tool_car::sbe_tool::{
        Encoder, WriteBuf,
        boolean_type::BooleanType as ToolBool,
        boost_type::BoostType as ToolBoost,
        car_codec::encoder::{
            CarEncoder as ToolCarEnc, FuelFiguresEncoder as ToolFuel,
            PerformanceFiguresEncoder as ToolPerf,
        },
        model::Model as ToolModel,
        optional_extras::OptionalExtras as ToolExtras,
    };

    assert_full_message_encode_wire_parity();
    let mut group = parity_group(c, "parity/wire_parity/encode_full");
    group.throughput(Throughput::Elements(MICRO_BATCH_SIZE as u64));

    group.bench_function("ergo-sbe", |b| {
        let mut buf = [0u8; 512];
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let len = CarEncoder::wrap_and_apply_header(black_box(&mut buf), 0)
                    .fixed(&CarFixedFields {
                        serial_number: 99,
                        model_year: 2020,
                        available: BooleanType::T,
                        code: Model::C,
                        some_numbers: [9, 8, 7, 6],
                        vehicle_code: *b"XYZXYZ",
                        extras: OptionalExtras::default(),
                        engine: Engine::new(
                            1600,
                            4,
                            *b"ABC",
                            10,
                            BooleanType::F,
                            Booster::new(BoostType::SUPERCHARGER, 50),
                        ),
                    })
                    .fuel_figures(1, |g| {
                        g.add(|mut ent| {
                            ent.speed(40).mpg(33.3);
                            ent.usage_description(b"city")
                        })?;
                        Ok(())
                    })
                    .unwrap()
                    .performance_figures(0, |_| Ok(()))
                    .unwrap()
                    .manufacturer(b"Toyota")
                    .unwrap()
                    .model(b"Yaris")
                    .unwrap()
                    .activation_code(b"zz")
                    .unwrap()
                    .encoded_length_with_header();
                black_box(&buf[..len]);
                black_box(len);
            }
        });
    });

    group.bench_function("sbe-tool", |b| {
        let mut buf = [0u8; 512];
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                let t = ToolCarEnc::default().wrap(WriteBuf::new(black_box(&mut buf)), 8);
                let mut h = t.header(0);
                let mut t = h.parent().unwrap();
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
                let mut fuel = ToolFuel::default();
                fuel = t.fuel_figures_encoder(1, fuel);
                fuel.advance().unwrap();
                fuel.speed(40).mpg(33.3);
                fuel.usage_description(b"city");
                t = fuel.parent().unwrap();
                let mut perf = ToolPerf::default();
                perf = t.performance_figures_encoder(0, perf);
                t = perf.parent().unwrap();
                t.manufacturer("Toyota")
                    .model("Yaris")
                    .activation_code(b"zz");
                let len = t.get_limit();
                drop(t);
                black_box(&buf[..len]);
                black_box(len);
            }
        });
    });
    group.finish();
}

fn partial_read_pair<Input: Copy, Output: Eq + std::fmt::Debug>(
    c: &mut Criterion,
    name: &str,
    input: Input,
    expected: Output,
    ergo: impl Fn(Input) -> Output,
    tool: impl Fn(Input) -> Output,
) {
    assert_eq!(ergo(input), expected, "{name} ergo-sbe");
    assert_eq!(tool(input), expected, "{name} sbe-tool");

    let mut group = parity_group(c, name);
    group.throughput(Throughput::Elements(MICRO_BATCH_SIZE as u64));
    group.bench_function("ergo-sbe", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                black_box(ergo(black_box(input)));
            }
        });
    });
    group.bench_function("sbe-tool", |b| {
        b.iter(|| {
            for _ in 0..MICRO_BATCH_SIZE {
                black_box(tool(black_box(input)));
            }
        });
    });
    group.finish();
}

fn register_partial_reads(c: &mut Criterion) -> Result<(), Box<dyn std::error::Error>> {
    let grouped = test_message1_fixture()?;
    partial_read_pair(
        c,
        "parity/partial_read/car_header",
        header_prefix(BASELINE)?,
        (1, 1, 0),
        ergo_header,
        tool_header,
    );
    partial_read_pair(
        c,
        "parity/partial_read/car_fields",
        CarBody::try_from(BASELINE)?,
        (1234, 2013),
        CarBody::ergo_fields,
        CarBody::tool_fields,
    );
    partial_read_pair(
        c,
        "parity/partial_read/test_message1_header",
        header_prefix(&grouped)?,
        (1, 1, 0),
        ergo_header,
        tool_header,
    );
    partial_read_pair(
        c,
        "parity/partial_read/test_message1_fields",
        TestMessage1Body::try_from(grouped.as_slice())?,
        42,
        TestMessage1Body::ergo_fields,
        TestMessage1Body::tool_fields,
    );
    Ok(())
}

fn bench_partial_reads(c: &mut Criterion) {
    if let Err(error) = register_partial_reads(c) {
        eprintln!("partial-read fixture: {error}");
        std::process::exit(1);
    }
}

/// Sampling for the parity suite.
///
/// Criterion's default `Linear` mode ramps each sample up to tens of
/// milliseconds of work. Measured on `parity/control/aa_encode_throughput` — two
/// textually identical arms — with the default mode: per-sample work ramped to
/// 10,900 iterations (about 95 ms) and the per-iteration cost drifted from
/// 8,440 ns to 8,650 ns as the sample lengthened, with spikes to 12,172 and
/// 18,318 ns. One arm took those spikes in a given run and the other did not, so
/// the same code measured 12.5 % CV against 1.6 % and the A/A "null band" came
/// out [1.0418, 1.1201] — a noise band, not a null. Re-running the same binary
/// twice moved the spikes to the other arm. The cause of the spikes is not
/// measured; a sample that absorbs one is not comparable with a clean one.
///
/// Flat mode with a short measurement budget keeps every sample under a few
/// milliseconds. Both arms then land on the same clean cost. Ceilings are
/// unchanged; this only makes the ratio mean what it claims.
///
/// `sampling_mode` lives on `BenchmarkGroup`, not on `Criterion`, so
/// [`parity_group`] applies it. The budget and sample count are set here and
/// bound how long any sample can be. That is why the samples are short; a
/// short sample is still not immune to a stall.
fn parity_criterion() -> Criterion {
    Criterion::default()
        .measurement_time(Duration::from_millis(500))
        .sample_size(200)
}

/// Every group in this suite samples flat. See [`parity_criterion`] for why
/// the sample length matters more than the total budget.
fn parity_group<'a>(
    c: &'a mut Criterion,
    name: &str,
) -> criterion::BenchmarkGroup<'a, criterion::measurement::WallTime> {
    let mut group = c.benchmark_group(name);
    group.sampling_mode(SamplingMode::Flat);
    group
}

criterion_group! {
    name = benches;
    config = parity_criterion();
    targets = bench_decode_entry_point,
        bench_decode_scalar,
        bench_decode_array,
        bench_decode_composite,
        bench_throughput_batch,
        bench_encode_scalar,
        bench_encode_throughput,
        bench_aa_control_encode_throughput,
        bench_decode_consuming_full,
        bench_encode_full_stage_transition,
        bench_wire_parity_encode_full_message,
        bench_partial_reads
}
criterion_main!(benches);
