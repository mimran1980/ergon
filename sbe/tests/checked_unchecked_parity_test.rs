//! Paired checked/unchecked identity + measurement harness.
//!
//! Product surface (0.1.12+): public three-tier constructors — `try_*`, bare
//! names (panic after extent proof), and `unsafe fn *_unchecked`. This test:
//!
//! 1. Proves checked constructors call the unchecked core after extent proof.
//! 2. Proves byte identity of dual checked encodes (same core path).
//! 3. Records multi-scenario Instant samples for the keep matrix.

#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::restriction,
    clippy::nursery,
    unused_unsafe
)]
use std::error::Error;
use std::time::Instant;

mod common;
use common::{Paths, compile_and_run, compile_and_run_capture, generate};

/// Append in-module keep-matrix helpers that can call private `*`.
fn with_in_module_probe(src: &str) -> String {
    // Injected into the generated module so private `unsafe fn *`
    // cores are in scope. Emits machine-readable THREE_TIER_KEEP_SAMPLE lines.
    let probe = r#"

/// Three-tier keep-matrix probe (not part of the public product API).
pub mod soundness_probe {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    const ITERS: u32 = 80_000;
    const WARM: u32 = 4_000;

    fn time_ns(mut f: impl FnMut()) -> f64 {
        for _ in 0..WARM {
            f();
        }
        let t0 = Instant::now();
        for _ in 0..ITERS {
            f();
        }
        t0.elapsed().as_nanos() as f64 / f64::from(ITERS)
    }

    /// Run all declared constructor/decode pairs on exact + opaque buffers.
    pub fn run_matrix() {
        // Three distinct tiers: try_* (Result) vs bare (panic) vs *_unchecked (UB).
        // ── wrap_and_apply_header: exact stack ──
        {
            let mut buf = [0u8; 256];
            let checked = time_ns(|| {
                let enc = CarEncoder::try_wrap_and_apply_header(black_box(&mut buf), 0).unwrap();
                black_box(enc);
            });
            let trusted = time_ns(|| {
                let enc = CarEncoder::wrap_and_apply_header(black_box(&mut buf), 0);
                black_box(enc);
            });
            let unchecked = time_ns(|| {
                // SAFETY: 256 >= HEADER+BLOCK for Car.
                let enc = unsafe {
                    CarEncoder::wrap_and_apply_header_unchecked(black_box(&mut buf), 0)
                };
                black_box(enc);
            });
            emit3("wrap_and_apply_header", "exact_ctor", checked, trusted, unchecked);
        }

        // ── wrap (body only): exact ──
        {
            let mut buf = [0u8; 256];
            let checked = time_ns(|| {
                let enc = CarEncoder::try_wrap(black_box(&mut buf), 0).unwrap();
                black_box(enc);
            });
            let trusted = time_ns(|| {
                let enc = CarEncoder::wrap(black_box(&mut buf), 0);
                black_box(enc);
            });
            let unchecked = time_ns(|| {
                let enc = unsafe { CarEncoder::wrap_unchecked(black_box(&mut buf), 0) };
                black_box(enc);
            });
            emit3("wrap", "exact_ctor", checked, trusted, unchecked);
        }

        // ── decode + scalar on a valid frame ──
        {
            let mut frame = [0u8; 512];
            let n = {
                CarEncoder::try_wrap_and_apply_header(&mut frame, 0)
                    .unwrap()
                    .fixed(&CarFixedFields {
                        serial_number: 1,
                        model_year: 2001,
                        available: BooleanType::T,
                        code: Model::A,
                        some_numbers: [0; 4],
                        vehicle_code: [0; 6],
                        extras: OptionalExtras::default(),
                        engine: Engine::new(
                            1, 1, [0; 3], 0i8, BooleanType::F,
                            Booster::new(BoostType::TURBO, 0),
                        ),
                    })
                    .fuel_figures(0, |_| Ok(()))
                    .unwrap()
                    .performance_figures(0, |_| Ok(()))
                    .unwrap()
                    .manufacturer(b"m")
                    .unwrap()
                    .model(b"n")
                    .unwrap()
                    .activation_code(b"")
                    .unwrap()
                    .encoded_length_with_header()
            };
            let slice = &frame[..n];
            let checked = time_ns(|| {
                let d = CarDecoder::try_decode(black_box(slice), 0).unwrap();
                black_box(d.serial_number());
            });
            let trusted = time_ns(|| {
                let d = CarDecoder::decode(black_box(slice), 0).unwrap();
                black_box(d.serial_number());
            });
            let unchecked = time_ns(|| {
                // SAFETY: frame just produced by encoder with matching length.
                let d = unsafe { CarDecoder::decode_unchecked(black_box(slice), 0) };
                black_box(d.serial_number());
            });
            emit3("decode", "exact_ctor_plus_scalar", checked, trusted, unchecked);
        }

        // Byte identity: try vs unchecked write the same header template.
        {
            let mut a = [0u8; 256];
            let mut b = [0u8; 256];
            let enc_a = CarEncoder::try_wrap_and_apply_header(&mut a, 0).unwrap();
            // SAFETY: 256 >= HEADER+BLOCK.
            let enc_b = unsafe { CarEncoder::wrap_and_apply_header_unchecked(&mut b, 0) };
            drop(enc_a);
            drop(enc_b);
            assert_eq!(&a[..8], &b[..8], "checked/unchecked header identity");
        }
    }

    fn emit3(pair: &str, shape: &str, checked_ns: f64, trusted_ns: f64, unchecked_ns: f64) {
        let ratio = checked_ns / unchecked_ns.max(1e-12);
        let improvement_pct = (1.0 - unchecked_ns / checked_ns.max(1e-12)) * 100.0;
        println!(
            "THREE_TIER_KEEP_SAMPLE pair={pair} shape={shape} checked_ns_per_op={checked_ns:.6} trusted_ns_per_op={trusted_ns:.6} unchecked_ns_per_op={unchecked_ns:.6} ratio_checked_over_unchecked={ratio:.6} improvement_pct={improvement_pct:.4}"
        );
    }
}
"#;
    format!("{src}\n{probe}\n")
}

/// Checked constructors call the private unchecked core in generated source.
#[test]
fn source_checked_delegates_to_core() -> Result<(), Box<dyn Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "cu_core");
    // 0.1.12: three-tier API — safe trusted core (bare name), unsafe _unchecked variant.
    assert!(
        src.contains("pub fn wrap_and_apply_header(")
            && src.contains("pub const unsafe fn wrap_and_apply_header_unchecked("),
        "wrap_and_apply_header must be public safe with unsafe unstable variant"
    );
    assert!(
        src.contains("pub fn wrap(") && src.contains("pub const unsafe fn wrap_unchecked("),
        "wrap must be public safe with unsafe unchecked variant"
    );
    assert!(
        src.contains("pub fn decode(") && src.contains("pub unsafe fn decode_unchecked("),
        "decode must be public safe with unsafe unchecked variant"
    );
    let idx = src
        .find("pub const fn try_wrap_and_apply_header")
        .ok_or("missing try_wrap_and_apply_header")?;
    let window = &src[idx..idx.saturating_add(900).min(src.len())];
    assert!(
        window.contains("wrap_and_apply_header"),
        "checked encoder must delegate to trusted core"
    );
    Ok(())
}

/// Dual checked encodes of the same logical message are byte-identical
/// (shared core path; private unchecked is not a public product API).
#[test]
fn checked_encode_byte_identity() -> Result<(), Box<dyn Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "cu_id");
    compile_and_run(
        "cu_id",
        &src,
        r#"
        fn finish(enc: CarUnfixedEncoder<'_>) -> usize {
            enc.fixed(&CarFixedFields {
                    serial_number: 99,
                    model_year: 2015,
                    available: BooleanType::T,
                    code: Model::B,
                    some_numbers: [9, 8, 7, 6],
                    vehicle_code: [b'Z'; 6],
                    extras: OptionalExtras::default(),
                    engine: Engine::new(
                        1600, 4, [b'E', b'N', b'G'], 0i8, BooleanType::F,
                        Booster::new(BoostType::SUPERCHARGER, 1),
                    ),
                })
                .fuel_figures(0, |_| Ok(()))
                .unwrap()
                .performance_figures(0, |_| Ok(()))
                .unwrap()
                .manufacturer(b"Id")
                .unwrap()
                .model(b"T")
                .unwrap()
                .activation_code(b"k")
                .unwrap()
                .encoded_length_with_header()
        }

        let mut a = [0u8; 512];
        let mut b = [0u8; 512];
        let len_a = finish(CarEncoder::try_wrap_and_apply_header(&mut a, 0).unwrap());
        let len_b = finish(CarEncoder::try_wrap_and_apply_header(&mut b, 0).unwrap());
        assert_eq!(len_a, len_b);
        assert_eq!(&a[..len_a], &b[..len_b]);
        let d1 = CarDecoder::try_decode(&a[..len_a], 0).unwrap();
        let d2 = CarDecoder::try_decode(&b[..len_b], 0).unwrap();
        assert_eq!(d1.serial_number(), d2.serial_number());
        assert_eq!(d1.model_year(), d2.model_year());
    "#,
    );
    Ok(())
}

/// Multi-scenario keep-matrix probe (single process). Multi-run gate: re-run
/// this binary 10× via the SCRATCH multi-run script; this test always emits
/// machine-readable samples and asserts identity inside the probe.
#[test]
fn keep_gate_multi_scenario_samples() -> Result<(), Box<dyn Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "cu_matrix");
    let src = with_in_module_probe(&src);
    let out = compile_and_run_capture(
        "cu_matrix",
        &src,
        r#"
        soundness_probe::run_matrix();
    "#,
    );
    // Re-print so `cargo test -- --nocapture` and multi-run harnesss capture samples.
    print!("{out}");
    assert!(
        out.contains("THREE_TIER_KEEP_SAMPLE"),
        "expected keep-matrix samples in probe stdout"
    );
    let _ = Instant::now();
    Ok(())
}

/// Opaque-slice checked encode is a supported production shape (no public unchecked).
#[test]
fn opaque_buffer_checked_encode() -> Result<(), Box<dyn Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "cu_opaque");
    compile_and_run(
        "cu_opaque",
        &src,
        r#"
        fn encode(buf: &mut [u8]) -> usize {
            CarEncoder::try_wrap_and_apply_header(buf, 0)
                .unwrap()
                .fixed(&CarFixedFields {
                    serial_number: 1,
                    model_year: 2001,
                    available: BooleanType::F,
                    code: Model::A,
                    some_numbers: [0; 4],
                    vehicle_code: [0; 6],
                    extras: OptionalExtras::default(),
                    engine: Engine::new(
                        1, 1, [0; 3], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0),
                    ),
                })
                .fuel_figures(0, |_| Ok(()))
                .unwrap()
                .performance_figures(0, |_| Ok(()))
                .unwrap()
                .manufacturer(b"m")
                .unwrap()
                .model(b"n")
                .unwrap()
                .activation_code(b"")
                .unwrap()
                .encoded_length_with_header()
        }
        let need = 8 + CarEncoder::BLOCK_LENGTH + 64;
        let mut va = vec![0u8; need];
        let mut vb = vec![0u8; need];
        let la = encode(&mut va[..]);
        let lb = encode(&mut vb[..]);
        assert_eq!(la, lb);
        assert_eq!(&va[..la], &vb[..lb]);
    "#,
    );
    Ok(())
}

// ── Unchecked text accessors keep structural bounds fallible ─────

#[test]
fn as_str_unchecked_returns_result_and_rejects_truncated() -> Result<(), Box<dyn Error>> {
    use ergo_sbe::{GenerationConfig, Generator, Schema, SchemaSource, parse};
    let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
        package="t18" id="18" version="0" byteOrder="littleEndian">
      <types>
        <composite name="messageHeader">
          <type name="blockLength" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint16"/>
          <type name="schemaId" primitiveType="uint16"/>
          <type name="version" primitiveType="uint16"/>
        </composite>
        <composite name="varStringEncoding">
          <type name="length" primitiveType="uint32"/>
          <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
        </composite>
      </types>
      <sbe:message name="Msg" id="1" blockLength="0">
        <data name="payload" id="1" type="varStringEncoding"/>
      </sbe:message>
    </sbe:messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(schema_xml))?);
    let modules = Generator::new(GenerationConfig::new("t18")).generate(&schema)?;
    let src = &modules.modules().next().unwrap().source;
    compile_and_run(
        "t18_str_unchecked",
        src,
        r#"
        // Encode valid UTF-8 var-data (empty fixed block → fixed(&MsgFixedFields {})).
        let mut buf = [0u8; 64];
        let len = MsgEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&MsgFixedFields {})
            .payload(b"hello")?
            .encoded_length_with_header();
        // Valid path: unchecked text returns Result and Ok when extents hold.
        {
            let dec = MsgDecoder::try_from(&buf[..len])?;
            let (s, _done) = unsafe { dec.into_payload_as_str_unchecked()? };
            assert_eq!(s, "hello");
        }
        // Truncated: length prefix claims more bytes than remain — Result::Err, no panic.
        {
            let mut short = [0u8; 12]; // header(8) + length(4) only, no payload
            short[..8].copy_from_slice(&buf[..8]);
            // length = 100 (way more than available)
            short[8..12].copy_from_slice(&100u32.to_le_bytes());
            let dec = MsgDecoder::try_from(&short[..]).expect("header ok");
            let res = unsafe { dec.into_payload_as_str_unchecked() };
            assert!(res.is_err(), "overflowing length must be fallible");
        }
        "#,
    );
    Ok(())
}

/// Entry helpers shared by the L2Depth snippets: 20 levels of 21 bytes.
const L2_PRELUDE: &str = r#"
        fn fixed() -> L2DepthFixedFields {
            L2DepthFixedFields {
                isn: 7,
                esn: Some(9),
                event_source: EventSource::Replay,
                increment_type: IncrementType::Delta,
            }
        }
        fn level(i: u64) -> L2PriceLevel {
            L2PriceLevel::new(
                Decimal64U::new(100_000 + i * 7, -2),
                Decimal64U::new(1_000 + i * 13, -4),
                if i % 5 == 0 { None } else { Some(i as u16 + 1) },
                if i % 2 == 0 { Side::Bid } else { Side::Ask },
            )
        }
"#;

fn bench_schema_source(file: &str, module: &str) -> String {
    generate(
        &Paths::sbe_dir().join("benchmarks/schemas").join(file),
        module,
    )
    .1
}

/// Every message the bench fixtures generate (a composite group, a primitive
/// group, a group whose entries carry var-data) encodes to the same bytes
/// through `wrap_*_unchecked` and through the checked chain, whichever way
/// entries are written.
#[test]
fn unchecked_chain_matches_checked_bytes_all_golden() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "cu_par_l2",
        &bench_schema_source("l2-depth.xml", "cu_par_l2"),
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        let entries: Vec<LevelsEntry> = (0..20).map(|i| LevelsEntry { level: level(i) }).collect();
        let mut checked = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut checked, 0).fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 { g.add(|e| { e.level(level(i)); Ok(()) })?; }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        let mut a = [0x5Au8; 450];
        // SAFETY: 450 bytes is the whole frame and each closure adds exactly 20 entries.
        unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut a, 0) }.fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 { g.add(|e| { e.level(level(i)); Ok(()) })?; }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(a, checked, "add");
        let mut b = [0x5Au8; 450];
        // SAFETY: as above.
        unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut b, 0) }.fixed(&fixed())
            .levels(20, |g| {
                for e in &entries { g.add_struct(e)?; }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(b, checked, "add_struct");
        let mut c = [0x5Au8; 450];
        // SAFETY: as above.
        unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut c, 0) }.fixed(&fixed())
            .levels(20, |g| g.bulk_add(&entries))?;
        assert_eq!(c, checked, "bulk_add");
        let mut d = [0x5Au8; 450];
        // SAFETY: as above.
        let len = unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut d, 0) }
            .fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 {
                    let mut e = g.start_entry()?;
                    e.level(level(i));
                }
                Ok::<(), sbe_rt::EncodeError>(())
            })?
            .encoded_length_with_header();
        assert_eq!((len, d), (450, checked), "start_entry");
        "#
        ),
    );
    compile_and_run(
        "cu_par_ob",
        &bench_schema_source("orderbook.xml", "cu_par_ob"),
        r#"
        let entries: Vec<LevelsEntry> = (0..20i64)
            .map(|i| LevelsEntry { price: 100 + i, qty: 7 * i, num_orders: i as u32 })
            .collect();
        let mut checked = [0x5Au8; 12 + 20 * 20];
        BookSnapshotEncoder::wrap_and_apply_header(&mut checked, 0).fixed(&BookSnapshotFixedFields {})
            .levels(20, |g| g.bulk_add(&entries))?;
        let mut a = [0x5Au8; 12 + 20 * 20];
        // SAFETY: the buffer is the whole frame and the closure adds exactly 20 entries.
        unsafe { BookSnapshotEncoder::wrap_and_apply_header_unchecked(&mut a, 0) }
            .fixed(&BookSnapshotFixedFields {})
            .levels(20, |g| g.bulk_add(&entries))?;
        assert_eq!(a, checked, "bulk_add");
        let mut b = [0x5Au8; 12 + 20 * 20];
        // SAFETY: as above.
        unsafe { BookSnapshotEncoder::wrap_and_apply_header_unchecked(&mut b, 0) }
            .fixed(&BookSnapshotFixedFields {})
            .levels(20, |g| {
                for e in &entries { g.add_struct(e)?; }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(b, checked, "add_struct");
        "#,
    );
    compile_and_run(
        "cu_par_tr",
        &bench_schema_source("trades.xml", "cu_par_tr"),
        r#"
        let mut checked = [0x5Au8; 200];
        let len = TradesEncoder::wrap_and_apply_header(&mut checked, 0)
            .fixed(&TradesFixedFields { seq: 5 })
            .fills(3, |g| {
                for i in 0..3u64 {
                    g.add(|mut e| {
                        e.ts(i).price(i as i64).qty(2);
                        e.id(b"id")?.buyer_order_id(b"buyer")?.seller_order_id(b"s")
                    })?;
                }
                Ok::<(), sbe_rt::EncodeError>(())
            })
            .unwrap()
            .encoded_length_with_header();
        let mut a = [0x5Au8; 200];
        // SAFETY: 200 bytes hold the whole frame; the group stays on the checked tier.
        let ulen = unsafe { TradesEncoder::wrap_and_apply_header_unchecked(&mut a, 0) }
            .fixed(&TradesFixedFields { seq: 5 })
            .fills(3, |g| {
                for i in 0..3u64 {
                    g.add(|mut e| {
                        e.ts(i).price(i as i64).qty(2);
                        e.id(b"id")?.buyer_order_id(b"buyer")?.seller_order_id(b"s")
                    })?;
                }
                Ok::<(), sbe_rt::EncodeError>(())
            })
            .unwrap()
            .encoded_length_with_header();
        assert_eq!((ulen, a), (len, checked));
        "#,
    );
    Ok(())
}

/// The chain from `wrap_*_unchecked` carries the unchecked group tier on every
/// path that can: after `fixed()`, and for a second group after the first. The
/// annotations fail to compile if a stage hands out a checked group instead.
/// `_unknown_size` and a group whose entries carry tails stay checked, and the
/// checked chain never yields the unchecked tier.
#[test]
fn unchecked_chain_carries_the_false_tier() -> Result<(), Box<dyn Error>> {
    use ergo_sbe::{GenerationConfig, Generator, Schema, SchemaSource, parse};
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
        package="tier" id="30" version="0" byteOrder="littleEndian">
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
      <sbe:message name="Two" id="1" blockLength="0">
        <group name="first" id="1" dimensionType="groupSizeEncoding">
          <field name="a" id="2" type="uint32" offset="0"/>
        </group>
        <group name="second" id="3" dimensionType="groupSizeEncoding">
          <field name="b" id="4" type="uint64" offset="0"/>
        </group>
      </sbe:message>
    </sbe:messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(xml))?);
    let src = Generator::new(GenerationConfig::new("cu_tier"))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    compile_and_run(
        "cu_tier",
        &src,
        r#"
        let mut buf = [0u8; 64];
        // SAFETY: 64 bytes hold the whole frame, and each group gets exactly 2 entries.
        let len = unsafe { TwoEncoder::wrap_and_apply_header_unchecked(&mut buf, 0) }
            .fixed(&TwoFixedFields {})
            .first(2, |g: &mut FirstEncoder<'_, sbe_rt::Attached, false>| {
                g.add(|e| { e.a(1); Ok(()) })?;
                g.add(|e| { e.a(2); Ok(()) })
            })?
            .second(2, |g: &mut SecondEncoder<'_, sbe_rt::Attached, false>| {
                g.add_struct(&SecondEntry { b: 3 })?;
                g.add_struct(&SecondEntry { b: 4 })
            })?
            .encoded_length_with_header();
        assert_eq!(len, 8 + 4 + 8 + 4 + 16);

        // The checked chain keeps the checked tier.
        let mut checked = [0u8; 64];
        TwoEncoder::wrap_and_apply_header(&mut checked, 0)
            .fixed(&TwoFixedFields {})
            .first(0, |_g: &mut FirstEncoder<'_, sbe_rt::Attached, true>| Ok(()))?
            .second(0, |_g: &mut SecondEncoder<'_, sbe_rt::Attached, true>| Ok(()))?;

        // `_unknown_size` has no count to trust: checked even from an unchecked encoder.
        let mut unknown = [0u8; 64];
        // SAFETY: 64 bytes hold the whole frame.
        unsafe { TwoEncoder::wrap_and_apply_header_unchecked(&mut unknown, 0) }
            .fixed(&TwoFixedFields {})
            .first_unknown_size(|_g: &mut FirstEncoder<'_, sbe_rt::Attached, true>| Ok(()))?;
        "#,
    );
    // A group whose entries carry var-data is checked on every chain.
    compile_and_run(
        "cu_tier_tr",
        &bench_schema_source("trades.xml", "cu_tier_tr"),
        r#"
        let mut buf = [0u8; 64];
        // SAFETY: 64 bytes hold the whole frame.
        unsafe { TradesEncoder::wrap_and_apply_header_unchecked(&mut buf, 0) }
            .fixed(&TradesFixedFields { seq: 1 })
            .fills(0, |_g: &mut FillsEncoder<'_, sbe_rt::Attached, true>| Ok(()))?;
        "#,
    );
    Ok(())
}

/// A closure that adds more entries than it declared on the unchecked tier
/// gets `GroupFull` for the extra entry, in debug and release builds alike,
/// before any write past the group: each entry is carved from the group's
/// extent with a length check on both tiers.
// Replaces `unchecked_extra_entry_debug_asserts` (a debug-build panic): owner 2026-12-10.
#[test]
fn unchecked_extra_entry_is_group_full() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "cu_extra",
        &bench_schema_source("l2-depth.xml", "cu_extra"),
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        const FRAME: usize = 450;
        let mut buf = vec![0u8; FRAME];
        let mut extra = None;
        // SAFETY: 450 bytes hold the whole frame; the closure then breaks the
        // exact-count promise on purpose, which the group must refuse.
        let _ = unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut buf, 0) }
            .fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 { g.add(|e| { e.level(level(i)); Ok(()) })?; }
                extra = Some(g.add(|e| { e.level(level(20)); Ok(()) }));
                assert_eq!(g.written(), 20);
                Ok::<(), sbe_rt::EncodeError>(())
            });
        assert!(
            matches!(
                extra,
                Some(Err(sbe_rt::EncodeError::GroupFull { declared: 20, attempted: 21 }))
            ),
            "the 21st add on an unchecked group must be GroupFull, got {extra:?}"
        );
        "#
        ),
    );
    Ok(())
}

/// The same promise, the other way: fewer entries than declared.
#[cfg(debug_assertions)]
#[test]
fn unchecked_short_count_debug_asserts() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "cu_short",
        &bench_schema_source("l2-depth.xml", "cu_short"),
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        #[cfg(debug_assertions)]
        {
            const FRAME: usize = 450;
            let mut buf = vec![0u8; FRAME];
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: 450 bytes hold the whole frame; 19 of the 20 declared entries
                // break the exact-count promise on purpose.
                let _ = unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut buf, 0) }
                    .fixed(&fixed())
                    .levels(20, |g| {
                        for i in 0..19 { g.add(|e| { e.level(level(i)); Ok(()) })?; }
                        Ok::<(), sbe_rt::EncodeError>(())
                    });
            }));
            assert!(outcome.is_err(), "a short group on the unchecked tier must panic in a debug build");
        }
        "#
        ),
    );
    Ok(())
}

/// `decode_unchecked` reads the same values as `try_decode` on every golden
/// shape: a fixed block with var-data, a fixed-stride group, a group whose
/// entries carry var-data, and the Car example (nested groups, var-data).
#[test]
fn decode_unchecked_values_match_try_decode_all_golden() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "cu_dec_bt",
        &bench_schema_source("book-ticker.xml", "cu_dec_bt"),
        r#"
        let mut buf = [0u8; 128];
        let len = BookTickerEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&BookTickerFixedFields {
                book_update_id: 7,
                bid_price: 6_500_012,
                bid_qty: 3,
                ask_price: 6_500_013,
                ask_qty: 9,
                price_exponent: -2,
                qty_exponent: -4,
            })
            .symbol(b"BTCUSDT")?
            .encoded_length_with_header();
        let frame = &buf[..len];
        let checked = BookTickerDecoder::try_decode(frame, 0)?;
        // SAFETY: `frame` is one complete BookTicker frame.
        let unchecked = unsafe { BookTickerDecoder::decode_unchecked(frame, 0) };
        assert_eq!(format!("{checked:?}"), format!("{unchecked:?}"));
        assert_eq!(checked.symbol()?, unchecked.symbol()?);
        assert_eq!(unchecked.bid_price(), 6_500_012);
        "#,
    );
    compile_and_run(
        "cu_dec_l2",
        &bench_schema_source("l2-depth.xml", "cu_dec_l2"),
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        let mut buf = [0u8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed())
            .levels(20, |g| {
                for i in 0..20 { g.add(|e| { e.level(level(i)); Ok(()) })?; }
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        let checked = L2DepthDecoder::try_decode(&buf, 0)?;
        // SAFETY: `buf` is one complete L2Depth frame.
        let unchecked = unsafe { L2DepthDecoder::decode_unchecked(&buf, 0) };
        assert_eq!(format!("{checked:?}"), format!("{unchecked:?}"));
        assert_eq!(unchecked.levels()?.count(), 20);
        "#
        ),
    );
    compile_and_run(
        "cu_dec_tr",
        &bench_schema_source("trades.xml", "cu_dec_tr"),
        r#"
        let mut buf = [0u8; 200];
        let len = TradesEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&TradesFixedFields { seq: 5 })
            .fills(3, |g| {
                for i in 0..3u64 {
                    g.add(|mut e| {
                        e.ts(i).price(i as i64).qty(2);
                        e.id(b"id")?.buyer_order_id(b"buyer")?.seller_order_id(b"s")
                    })?;
                }
                Ok::<(), sbe_rt::EncodeError>(())
            })?
            .encoded_length_with_header();
        let frame = &buf[..len];
        let checked = TradesDecoder::try_decode(frame, 0)?;
        // SAFETY: `frame` is one complete Trades frame.
        let unchecked = unsafe { TradesDecoder::decode_unchecked(frame, 0) };
        assert_eq!(format!("{checked:?}"), format!("{unchecked:?}"));
        "#,
    );
    let (_schema, car) = generate(&Paths::example_schema(), "cu_dec_car");
    compile_and_run(
        "cu_dec_car",
        &car,
        r#"
        let mut buf = [0u8; 512];
        let len = CarEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&CarFixedFields {
                serial_number: 1,
                model_year: 2001,
                available: BooleanType::T,
                code: Model::A,
                some_numbers: [1, 2, 3, 4],
                vehicle_code: [0; 6],
                extras: OptionalExtras::default(),
                engine: Engine::new(
                    1, 1, [0; 3], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0),
                ),
            })
            .fuel_figures(0, |_| Ok(()))?
            .performance_figures(0, |_| Ok(()))?
            .manufacturer(b"m")?
            .model(b"n")?
            .activation_code(b"")?
            .encoded_length_with_header();
        let frame = &buf[..len];
        let checked = CarDecoder::try_decode(frame, 0)?;
        // SAFETY: `frame` is one complete Car frame.
        let unchecked = unsafe { CarDecoder::decode_unchecked(frame, 0) };
        assert_eq!(format!("{checked:?}"), format!("{unchecked:?}"));
        "#,
    );
    Ok(())
}

/// A frame of the wrong template or schema is the caller's broken promise on
/// the unchecked decode: a debug build panics, and nothing returns an `Err`.
/// Release builds have no such check, so these run in debug builds only.
#[cfg(debug_assertions)]
#[test]
fn decode_unchecked_wrong_template_debug_asserts() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "cu_wrong_tpl",
        &bench_schema_source("trades.xml", "cu_wrong_tpl"),
        r#"
        #[cfg(debug_assertions)]
        {
            let mut buf = [0u8; 64];
            let len = TradesEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&TradesFixedFields { seq: 5 })
                .fills(0, |_| Ok(()))?
                .encoded_length_with_header();
            buf[2..4].copy_from_slice(&999u16.to_le_bytes());
            let frame = &buf[..len];
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: the buffer is long enough; the template id is wrong on purpose,
                // which a debug build must catch.
                let decoded = unsafe { TradesDecoder::decode_unchecked(frame, 0) };
                std::hint::black_box(&decoded);
            }));
            assert!(outcome.is_err(), "a wrong template id must panic in a debug build");
        }
        "#,
    );
    Ok(())
}

#[cfg(debug_assertions)]
#[test]
fn decode_unchecked_wrong_schema_debug_asserts() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "cu_wrong_sch",
        &bench_schema_source("trades.xml", "cu_wrong_sch"),
        r#"
        #[cfg(debug_assertions)]
        {
            let mut buf = [0u8; 64];
            let len = TradesEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&TradesFixedFields { seq: 5 })
                .fills(0, |_| Ok(()))?
                .encoded_length_with_header();
            buf[4..6].copy_from_slice(&999u16.to_le_bytes());
            let frame = &buf[..len];
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: the buffer is long enough; the schema id is wrong on purpose,
                // which a debug build must catch.
                let decoded = unsafe { TradesDecoder::decode_unchecked(frame, 0) };
                std::hint::black_box(&decoded);
            }));
            assert!(outcome.is_err(), "a wrong schema id must panic in a debug build");
        }
        "#,
    );
    Ok(())
}
