//! jiff converter benchmarks — measures conversion cost vs raw i64.
//!
//! Run with:
//!   cargo bench -p ergo-sbe-benchmarks --bench jiff_converter_bench --all-features
#![allow(
    missing_docs,
    clippy::unwrap_used,
    clippy::doc_markdown,
    clippy::similar_names
)]

use std::hint::black_box;

fn criterion_benchmark(c: &mut criterion::Criterion) {
    let wire_ns: i64 = black_box(1_720_000_000_000_000_000);
    let now_ts = ergo_sbe::jiff_converters::i64_nanos_to_timestamp(wire_ns);

    c.bench_function("jiff/nanos_to_timestamp", |b| {
        b.iter(|| {
            let ts = ergo_sbe::jiff_converters::i64_nanos_to_timestamp(black_box(wire_ns));
            black_box(ts)
        });
    });

    c.bench_function("jiff/timestamp_to_nanos", |b| {
        b.iter(|| {
            let ns = ergo_sbe::jiff_converters::timestamp_to_i64_nanos(black_box(now_ts));
            black_box(ns)
        });
    });

    let wire_us: i64 = black_box(1_720_000_000_000_000);
    c.bench_function("jiff/micros_to_timestamp", |b| {
        b.iter(|| {
            let ts = ergo_sbe::jiff_converters::i64_micros_to_timestamp(black_box(wire_us));
            black_box(ts)
        });
    });

    let now_micros = ergo_sbe::jiff_converters::i64_micros_to_timestamp(wire_us);
    c.bench_function("jiff/timestamp_to_micros", |b| {
        b.iter(|| {
            let us = ergo_sbe::jiff_converters::timestamp_to_i64_micros(black_box(now_micros));
            black_box(us)
        });
    });

    c.bench_function("jiff/raw_i64_noop", |b| {
        b.iter(|| {
            let v = black_box(wire_ns);
            black_box(v)
        });
    });
}

criterion::criterion_group!(benches, criterion_benchmark);
criterion::criterion_main!(benches);
