#![allow(unused_unsafe)]
//! Allocation-count tests using a counting global allocator.
//!
//! Proves zero heap allocation for core encode/decode operations.
//! Warm-up settles lazy-inits once (guard via `std::sync::Once`).
//! Each test snapshots the alloc count after warm-up and asserts zero
//! new allocations during the measured operation.
//!
//! Safe to run in parallel — warm-up is idempotent and only the
//! measuring thread asserts zero allocations for its own measured span.

#![allow(unsafe_code)]
#![allow(unused_must_use)]
#![allow(clippy::unwrap_used)]
// Tests return Result for `?` consistency project-wide even when a path has no `?`.
#![allow(clippy::unnecessary_wraps)]

use serial_test::serial;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static MEASURED_ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        MEASURING.with(|measuring| {
            if measuring.get() {
                MEASURED_ALLOCATIONS.with(|count| count.set(count.get() + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn measure(label: &str, f: impl FnOnce()) {
    warm_up_all();
    MEASURED_ALLOCATIONS.with(|count| count.set(0));
    MEASURING.with(|measuring| measuring.set(true));
    f();
    MEASURING.with(|measuring| measuring.set(false));
    let allocs = MEASURED_ALLOCATIONS.with(Cell::get);
    assert_eq!(allocs, 0, "{label} allocated {allocs} times");
}

#[allow(
    clippy::absurd_extreme_comparisons,
    clippy::double_must_use,
    clippy::erasing_op,
    clippy::identity_op,
    clippy::unnecessary_cast,
    unused_assignments,
    unused_comparisons,
    unused_attributes
)]
#[allow(non_camel_case_types)]
#[allow(non_snake_case)]
#[allow(clippy::identity_op)]
#[allow(clippy::eq_op)]
#[allow(clippy::needless_borrow)]
#[allow(clippy::manual_range_contains)]
#[allow(unused_imports)]
#[allow(unused_variables)]
#[allow(unused_mut)]
#[allow(dead_code)]
#[allow(clippy::all)]
#[allow(clippy::pedantic)]
#[allow(clippy::restriction)]
#[allow(clippy::nursery)]
mod generated {
    include!("./golden/car_example.rs");
}
use generated::*;

static BASELINE: &[u8] = include_bytes!("fixtures/car_example_baseline_data.sbe");

// Call each code path once to settle lazy-inits (thread-locals,
// std-internal statics, etc.) before snapshotting.
// Tests using this MUST run with --test-threads=1 because the counting
// allocator is global and parallel tests would race.

fn warm_up_all() {
    let car = CarDecoder::try_from(BASELINE).unwrap();
    let _sn = car.serial_number();
    let _my = car.model_year();
    let _av = car.available();
    let _cd = car.code();
    let _nums = car.some_numbers();
    let _vc = car.vehicle_code();

    // Group + var-data iteration in wire order via the consuming stages
    // (settles per-entry/per-field lazy-inits).
    let after_perf = car
        .into_fuel_figures(|e| -> Result<_, sbe_rt::DecodeError> {
            let _speed = e.speed();
            let _mpg = e.mpg();
            e.into_usage_description().map(|(_, complete)| complete)
        })
        .unwrap()
        .into_performance_figures(|e| -> Result<_, sbe_rt::DecodeError> {
            let _ = e.octane_rating();
            let mut acc = e.into_acceleration()?;
            for a in &mut acc {
                let _ = a.mph();
            }
            acc.finish()
        })
        .unwrap();
    let (_mfr, a1) = after_perf.into_manufacturer().unwrap();
    let (_mod, _a2) = a1.into_model().unwrap();

    let cached = CarDecoder::try_from(BASELINE).unwrap();
    let _ = cached.activation_code();
    let _ = cached.manufacturer();
    let _ = cached.fuel_figures();

    // Frame cursor — actually unwrap and inspect to settle lazy-inits
    let msg = AnyMessage::decode_frame(BASELINE, 0, BASELINE.len()).unwrap();
    let _ = black_box(msg);
    let _ = black_box((CarDecoder::SCHEMA_ID, CarDecoder::TEMPLATE_ID));

    let mut buf = [0u8; 512];
    let enc = CarEncoder::try_wrap_and_apply_header(&mut buf, 0)
        .unwrap()
        .fixed(&CarFixedFields {
            serial_number: 1234,
            model_year: 2013,
            available: BooleanType::T,
            code: Model::A,
            some_numbers: [1u32, 2, 3, 4],
            vehicle_code: [97, 98, 99, 100, 101, 102],
            extras: OptionalExtras(0),
            engine: Engine::new(
                2000,
                4,
                [78, 57, 48],
                35,
                BooleanType::T,
                Booster::new(BoostType::TURBO, 200),
            ),
        });
    let enc = enc.fuel_figures(0, |_g| Ok(())).unwrap();
    let enc = enc.performance_figures(0, |_g| Ok(())).unwrap();
    let enc = enc.manufacturer(b"Honda").unwrap();
    let enc = enc.model(b"Civic").unwrap();
    let encoded = enc.activation_code(b"abc").unwrap();
    let _ = black_box(encoded.as_bytes_with_header());

    // Settle EncodedLength builder (uniform_length_builder test)
    let _len = CarEncodedLength::new()
        .fuel_figures(2)
        .usage_description(5)
        .unwrap()
        .performance_figures(0)
        .acceleration(0)
        .unwrap()
        .manufacturer(5)
        .unwrap()
        .model(4)
        .unwrap()
        .activation_code(3)
        .unwrap()
        .encoded_length_with_header();
}

// ── Consuming stage decode path ─────────────────────────────────────
// Warm + measure sequential decoder stages: into_<group> -> iterate ->
// finish -> into_<vd> -> complete. Must allocate nothing.

// ── Decode entrypoint ───────────────────────────────────────────────

#[test]
#[serial(alloc_count)]
fn decode_entrypoint_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    measure("decode entrypoint", || {
        let car = CarDecoder::try_from(black_box(BASELINE)).unwrap();
        black_box(car);
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn raw_scalar_accessor_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    let car = CarDecoder::try_from(BASELINE).unwrap();
    measure("scalar accessors", || {
        black_box((
            car.serial_number(),
            car.model_year(),
            car.available(),
            car.code(),
        ));
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn random_access_decode_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    measure("random-access decode", || {
        let car = CarDecoder::try_from(black_box(BASELINE)).unwrap();
        black_box(car.serial_number());
        black_box(car.activation_code().unwrap());
        black_box(car.manufacturer().unwrap());
        let fuel = car.fuel_figures().unwrap();
        for entry in fuel {
            let e = entry.unwrap();
            black_box(e.speed());
            black_box(e.usage_description().unwrap());
        }
        black_box(car.model().unwrap());
        black_box(car.encoded_length_with_header().unwrap());
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn memoized_decode_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    // The memoized lane claims O(1) construction and no heap traffic: the
    // boundary cache is an inline `Cell` array, not a `Vec`. Same reads as the
    // base-lane case above, out of wire order so the cache is exercised.
    measure("memoized decode", || {
        let car = CarDecoder::try_from(black_box(BASELINE))
            .unwrap()
            .memoized();
        black_box(car.activation_code().unwrap());
        black_box(car.serial_number());
        black_box(car.manufacturer().unwrap());
        let fuel = car.fuel_figures().unwrap();
        for entry in fuel {
            let e = entry.unwrap();
            black_box(e.speed());
            black_box(e.usage_description().unwrap());
        }
        black_box(car.model().unwrap());
        black_box(car.encoded_length().unwrap());
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn group_iteration_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    let car = CarDecoder::try_from(BASELINE).unwrap();
    measure("group iteration", || {
        let mut count = 0u64;
        car.into_fuel_figures(|entry| -> Result<_, sbe_rt::DecodeError> {
            count += u64::from(entry.speed());
            entry.into_usage_description().map(|(_, complete)| complete)
        })
        .unwrap();
        black_box(count);
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn encode_into_caller_buffer_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    let mut buf = [0u8; 512];
    measure("encode into caller buffer", || {
        let car = CarEncoder::try_wrap_and_apply_header(black_box(&mut buf), 0)
            .unwrap()
            .fixed(&CarFixedFields {
                serial_number: 1234,
                model_year: 2013,
                available: BooleanType::T,
                code: Model::A,
                some_numbers: [1u32, 2, 3, 4],
                vehicle_code: [97, 98, 99, 100, 101, 102],
                extras: OptionalExtras(0),
                engine: Engine::new(
                    2000,
                    4,
                    [78, 57, 48],
                    35,
                    BooleanType::T,
                    Booster::new(BoostType::TURBO, 200),
                ),
            });
        let car = car.fuel_figures(0, |_g| Ok(())).unwrap();
        let car = car.performance_figures(0, |_g| Ok(())).unwrap();
        let car = car.manufacturer(b"Honda").unwrap();
        let car = car.model(b"Civic").unwrap();
        let encoded = car.activation_code(b"abc").unwrap();
        black_box(encoded.as_bytes_with_header());
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn from_iter_no_alloc() -> Result<(), Box<dyn std::error::Error>> {
    let mut buf = [0u8; 512];
    measure("<group>_from over array iterators", || {
        let car = CarEncoder::try_wrap_and_apply_header(black_box(&mut buf), 0)
            .unwrap()
            .fixed(&CarFixedFields {
                serial_number: 1234,
                model_year: 2013,
                available: BooleanType::T,
                code: Model::A,
                some_numbers: [1u32, 2, 3, 4],
                vehicle_code: [97, 98, 99, 100, 101, 102],
                extras: OptionalExtras(0),
                engine: Engine::new(
                    2000,
                    4,
                    [78, 57, 48],
                    35,
                    BooleanType::T,
                    Booster::new(BoostType::TURBO, 200),
                ),
            });
        let car = car
            .fuel_figures_from([(30u16, 35.9f32), (55, 49.0)], |mut e, (speed, mpg)| {
                e.speed(speed).mpg(mpg);
                e.usage_description(b"Urban")
            })
            .unwrap();
        let car = car
            .performance_figures_from([95u8, 91], |mut e, octane| {
                e.octane_rating(octane);
                e.acceleration_from([
                    PerformanceFiguresAccelerationEntry {
                        mph: 30,
                        seconds: 4.0,
                    },
                    PerformanceFiguresAccelerationEntry {
                        mph: 60,
                        seconds: 7.5,
                    },
                ])
            })
            .unwrap();
        let car = car.manufacturer(b"Honda").unwrap();
        let car = car.model(b"Civic").unwrap();
        let encoded = car.activation_code(b"abc").unwrap();
        black_box(encoded.as_bytes_with_header());
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn domain_encode_flat_nested_group_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    let dto = CarDomain::try_from_decoder(CarDecoder::try_from(BASELINE)?)?;
    let len = dto.encoded_length_with_header()?;
    let mut storage = [0u8; 512];
    assert!(len <= storage.len());
    dto.encode(&mut storage[..len])?;

    let mut outcome = Ok(0);
    measure("domain encode with flat nested group", || {
        outcome = dto.encode(black_box(&mut storage[..len]));
        if let Ok(written) = &outcome {
            black_box(&storage[..*written]);
        }
    });
    outcome?;
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn uniform_length_builder_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    measure("uniform length builder", || {
        let len = CarEncodedLength::new()
            .fuel_figures(2)
            .usage_description(5)
            .unwrap()
            .performance_figures(0)
            .acceleration(0)
            .unwrap()
            .manufacturer(5)
            .unwrap()
            .model(4)
            .unwrap()
            .activation_code(3)
            .unwrap()
            .encoded_length_with_header();
        black_box(len);
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn vardata_decode_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    let car = CarDecoder::try_from(BASELINE).unwrap();
    measure("var-data decode", || {
        let (mfr, a1) = car
            .skip_fuel_figures()
            .unwrap()
            .skip_performance_figures()
            .unwrap()
            .into_manufacturer()
            .unwrap();
        let (model, _done) = a1.into_model().unwrap();
        black_box((mfr, model));
    });
    Ok(())
}

#[test]
#[serial(alloc_count)]
fn static_metadata_lookup_zero_alloc() -> Result<(), Box<dyn std::error::Error>> {
    measure("static metadata lookup", || {
        let descriptor = (
            black_box(CarDecoder::SCHEMA_ID),
            black_box(CarDecoder::TEMPLATE_ID),
        );
        black_box(descriptor);
    });
    Ok(())
}
