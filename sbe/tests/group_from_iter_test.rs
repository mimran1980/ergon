//! `<group>_from(iter)`: write a whole group from an exact-size iterator.
//!
//! The count comes from `len()`. These tests pin wire parity with the closure
//! paths, empty and maximum-count groups, the unchecked tier, and the
//! compile error for an inexact iterator.

#![allow(unsafe_code)]
#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(clippy::nursery)]

mod common;
use common::{Paths, compile_and_run, compile_fails_with_diagnostics, generate, generate_inline};
use std::error::Error;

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
mod car {
    include!("./golden/car_example.rs");
}
use car::*;

/// Large enough for the car frame with 65,535 six-byte nested entries.
const CAR_MAX_FRAME: usize = 400_000;

type Fuel = (u16, f32, &'static [u8]);
type Perf = (u8, Vec<PerformanceFiguresAccelerationEntry>);

fn fixed() -> CarFixedFields {
    CarFixedFields {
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
    }
}

fn accel(i: u16) -> PerformanceFiguresAccelerationEntry {
    PerformanceFiguresAccelerationEntry {
        mph: 30u16.wrapping_add(i),
        seconds: 4.0 + f32::from(i),
    }
}

fn fuel() -> Vec<Fuel> {
    vec![
        (30, 35.9, b"Urban"),
        (55, 49.0, b"Combined"),
        (75, 40.0, b""),
    ]
}

fn perf() -> Vec<Perf> {
    vec![
        (95, vec![accel(0), accel(1), accel(2)]),
        (91, vec![]),
        (99, vec![accel(7)]),
    ]
}

/// The frame through the closure paths only (`add`, `add_struct`).
fn by_hand(fuel: &[Fuel], perf: &[Perf], buf: &mut [u8]) -> Vec<u8> {
    let car = CarEncoder::try_wrap_and_apply_header(buf, 0)
        .unwrap()
        .fixed(&fixed())
        .fuel_figures(fuel.len() as u16, |g| {
            for f in fuel {
                g.add(|mut e| {
                    e.speed(f.0).mpg(f.1);
                    e.usage_description(f.2)
                })?;
            }
            Ok(())
        })
        .unwrap()
        .performance_figures(perf.len() as u16, |g| {
            for (octane, accs) in perf {
                g.add(|mut e| {
                    e.octane_rating(*octane);
                    e.acceleration(accs.len() as u16, |a| {
                        for x in accs {
                            a.add_struct(x)?;
                        }
                        Ok(())
                    })
                })?;
            }
            Ok(())
        })
        .unwrap();
    car.manufacturer(b"m")
        .unwrap()
        .model(b"mo")
        .unwrap()
        .activation_code(b"ac")
        .unwrap()
        .as_bytes_with_header()
        .to_vec()
}

/// The same frame through `fuel_figures_from`, `performance_figures_from` and
/// the nested `acceleration_from`.
fn by_from(fuel: &[Fuel], perf: &[Perf], buf: &mut [u8]) -> Vec<u8> {
    let car = CarEncoder::try_wrap_and_apply_header(buf, 0)
        .unwrap()
        .fixed(&fixed())
        .fuel_figures_from(fuel.iter(), |mut e, f| {
            e.speed(f.0).mpg(f.1);
            e.usage_description(f.2)
        })
        .unwrap()
        .performance_figures_from(perf.iter(), |mut e, (octane, accs)| {
            e.octane_rating(*octane);
            e.acceleration_from(accs.iter().cloned())
        })
        .unwrap();
    car.manufacturer(b"m")
        .unwrap()
        .model(b"mo")
        .unwrap()
        .activation_code(b"ac")
        .unwrap()
        .as_bytes_with_header()
        .to_vec()
}

/// Encode one car whose only nested group comes from `iter`.
fn nested_from<I>(buf: &mut [u8], iter: I) -> Result<(), sbe_rt::EncodeError>
where
    I: IntoIterator<Item = PerformanceFiguresAccelerationEntry>,
    I::IntoIter: ExactSizeIterator,
{
    CarEncoder::try_wrap_and_apply_header(buf, 0)
        .unwrap()
        .fixed(&fixed())
        .fuel_figures(0, |_| Ok(()))
        .unwrap()
        .performance_figures(1, move |g| {
            g.add(move |mut e| {
                e.octane_rating(95);
                e.acceleration_from(iter)
            })
        })
        .map(|_| ())
}

/// An iterator whose `len()` is not the number of items it yields is an error on the
/// checked tier: extra items are never dropped in silence.
#[test]
fn miscounting_iterator_is_an_error() {
    struct Claims(
        std::vec::IntoIter<PerformanceFiguresAccelerationEntry>,
        usize,
    );
    impl Iterator for Claims {
        type Item = PerformanceFiguresAccelerationEntry;
        fn next(&mut self) -> Option<Self::Item> {
            self.0.next()
        }
        fn size_hint(&self) -> (usize, Option<usize>) {
            (self.1, Some(self.1))
        }
    }
    impl ExactSizeIterator for Claims {}

    let two = || vec![accel(1), accel(2)].into_iter();
    let mut buf = [0u8; 512];
    assert_eq!(
        nested_from(&mut buf, Claims(two(), 1)),
        Err(sbe_rt::EncodeError::GroupFull {
            declared: 1,
            attempted: 2
        })
    );
    assert_eq!(
        nested_from(&mut buf, Claims(two(), 3)),
        Err(sbe_rt::EncodeError::GroupCountMismatch {
            declared: 3,
            actual: 2
        })
    );
    assert_eq!(nested_from(&mut buf, Claims(two(), 2)), Ok(()));
}

#[test]
fn from_iter_bytes_equal_add_struct_all_golden_groups() -> Result<(), Box<dyn Error>> {
    let (fuel, perf) = (fuel(), perf());
    let expected = by_hand(&fuel, &perf, &mut [0x5Au8; 512]);
    let got = by_from(&fuel, &perf, &mut [0x5Au8; 512]);
    assert_eq!(got, expected, "Car");

    // Composite entries (l2-depth) and primitive entries (orderbook), checked
    // and through the unchecked tier.
    compile_and_run(
        "from_l2",
        &generate(
            &Paths::sbe_dir().join("benchmarks/schemas/l2-depth.xml"),
            "from_l2",
        )
        .1,
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        let entries: Vec<LevelsEntry> = (0..20).map(entry).collect();
        let mut by_add = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut by_add, 0).fixed(&fixed())
            .levels(20, |g| { for e in &entries { g.add_struct(e)?; } Ok::<(), sbe_rt::EncodeError>(()) })?;
        assert_eq!(&by_add[..], &reference(20)[..], "reference");

        let mut by_from = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut by_from, 0).fixed(&fixed())
            .levels_from(entries.iter().cloned())?;
        assert_eq!(by_from, by_add, "levels_from over an iterator");

        let mut by_vec = [0x5Au8; 450];
        L2DepthEncoder::wrap_and_apply_header(&mut by_vec, 0).fixed(&fixed())
            .levels_from(entries.clone())?;
        assert_eq!(by_vec, by_add, "levels_from over a Vec");

        let mut by_unchecked = [0x5Au8; 450];
        // SAFETY: 450 bytes is the whole frame, and the iterator yields exactly 20 entries.
        unsafe { L2DepthEncoder::wrap_and_apply_header_unchecked(&mut by_unchecked, 0) }
            .fixed(&fixed())
            .levels_from(entries.iter().cloned())?;
        assert_eq!(by_unchecked, by_add, "the unchecked chain through levels_from");
        "#
        ),
    );
    compile_and_run(
        "from_ob",
        &generate(
            &Paths::sbe_dir().join("benchmarks/schemas/orderbook.xml"),
            "from_ob",
        )
        .1,
        r#"
        let entries: Vec<LevelsEntry> = (0..20i64)
            .map(|i| LevelsEntry { price: 100 + i, qty: 7 * i, num_orders: i as u32 })
            .collect();
        let mut a = [0x5Au8; 12 + 20 * 20];
        BookSnapshotEncoder::wrap_and_apply_header(&mut a, 0).fixed(&BookSnapshotFixedFields {})
            .levels(20, |g| g.bulk_add(&entries))?;
        let mut b = [0x5Au8; 12 + 20 * 20];
        BookSnapshotEncoder::wrap_and_apply_header(&mut b, 0).fixed(&BookSnapshotFixedFields {})
            .levels_from(entries.iter().cloned())?;
        assert_eq!(a, b);
        "#,
    );
    Ok(())
}

#[test]
fn from_iter_empty_group() -> Result<(), Box<dyn Error>> {
    let expected = by_hand(&[], &[], &mut [0x5Au8; 512]);
    let got = by_from(&[], &[], &mut [0x5Au8; 512]);
    assert_eq!(got, expected, "Car, both dynamic groups empty");

    let perf: Vec<Perf> = vec![(95, vec![])];
    assert_eq!(
        by_from(&[], &perf, &mut [0x5Au8; 512]),
        by_hand(&[], &perf, &mut [0x5Au8; 512]),
        "Car, empty nested group"
    );

    compile_and_run(
        "from_l2_empty",
        &generate(
            &Paths::sbe_dir().join("benchmarks/schemas/l2-depth.xml"),
            "from_l2_empty",
        )
        .1,
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        let mut a = [0x5Au8; 64];
        let la = L2DepthEncoder::wrap_and_apply_header(&mut a, 0).fixed(&fixed())
            .levels(0, |_| Ok::<(), sbe_rt::EncodeError>(()))?
            .encoded_length_with_header();
        let mut b = [0x5Au8; 64];
        let lb = L2DepthEncoder::wrap_and_apply_header(&mut b, 0).fixed(&fixed())
            .levels_from(std::iter::empty::<LevelsEntry>())?
            .encoded_length_with_header();
        assert_eq!((la, a), (lb, b));
        assert_eq!(&b[..lb], &reference(0)[..]);
        "#
        ),
    );
    Ok(())
}

#[test]
fn from_iter_count_at_dimension_max() -> Result<(), Box<dyn Error>> {
    // The nested group counts in a u16: 65,535 entries fit, 65,536 do not.
    let max = usize::from(u16::MAX);
    let big: Vec<PerformanceFiguresAccelerationEntry> = (0..max).map(|i| accel(i as u16)).collect();
    let perf: Vec<Perf> = vec![(95, big.clone())];
    let expected = by_hand(&[], &perf, &mut vec![0u8; CAR_MAX_FRAME]);
    let got = by_from(&[], &perf, &mut vec![0u8; CAR_MAX_FRAME]);
    assert_eq!(got, expected, "65,535 nested entries");

    let mut buf = vec![0xAAu8; CAR_MAX_FRAME];
    let result = nested_from(&mut buf, std::iter::repeat_n(accel(0), max + 1));
    assert!(
        matches!(
            result,
            Err(sbe_rt::EncodeError::GroupCountOverflow {
                group: "acceleration",
                maximum: 65_535,
                actual: 65_536
            })
        ),
        "65,536 entries: {result:?}"
    );

    // The message-level group is also bounded by its own count type.
    let mut small = [0u8; 256];
    let result = CarEncoder::try_wrap_and_apply_header(&mut small, 0)
        .unwrap()
        .fixed(&fixed())
        .fuel_figures_from(std::iter::repeat_n(0u8, max + 1), |e, _| {
            e.usage_description(b"")
        })
        .map(|_| ());
    assert!(
        matches!(
            result,
            Err(sbe_rt::EncodeError::GroupCountOverflow {
                group: "fuelFigures",
                maximum: 65_535,
                actual: 65_536
            })
        ),
        "65,536 fuel entries: {result:?}"
    );

    compile_and_run(
        "from_l2_max",
        &generate(
            &Paths::sbe_dir().join("benchmarks/schemas/l2-depth.xml"),
            "from_l2_max",
        )
        .1,
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        const MAX: usize = 65_535;
        const FRAME: usize = 30 + MAX * 21;
        let e = entry(1);
        let mut a = vec![0u8; FRAME];
        let la = L2DepthEncoder::wrap_and_apply_header(&mut a, 0).fixed(&fixed())
            .levels(MAX as u16, |g| { for _ in 0..MAX { g.add_struct(&e)?; } Ok::<(), sbe_rt::EncodeError>(()) })?
            .encoded_length_with_header();
        let mut b = vec![0u8; FRAME];
        let lb = L2DepthEncoder::wrap_and_apply_header(&mut b, 0).fixed(&fixed())
            .levels_from(std::iter::repeat_n(e.clone(), MAX))?
            .encoded_length_with_header();
        assert_eq!((la, lb), (FRAME, FRAME));
        assert!(a == b, "65,535 levels");

        let mut short = [0u8; 450];
        let r = L2DepthEncoder::wrap_and_apply_header(&mut short, 0).fixed(&fixed())
            .levels_from(std::iter::repeat_n(e, MAX + 1));
        assert!(
            matches!(r, Err(sbe_rt::EncodeError::GroupCountOverflow { group: "levels", maximum: 65_535, actual: 65_536 })),
            "overflow is reported before the extent"
        );
        "#
        ),
    );
    Ok(())
}

/// Groups whose `numInGroup` declares `maxValue="1"` (a `uint8` count): one
/// fixed-size group, and one whose entries carry a nested group.
const CAPPED_XML: &str = r#"<messageSchema package="capped" id="41" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="oneMax">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint8" maxValue="1"/>
    </composite>
  </types>
  <message name="Capped" id="1">
    <field name="id" id="1" type="uint8"/>
    <group name="fixedLegs" id="2" dimensionType="oneMax">
      <field name="qty" id="3" type="uint8"/>
    </group>
    <group name="dynLegs" id="4" dimensionType="oneMax">
      <field name="px" id="5" type="uint8"/>
      <group name="inner" id="6" dimensionType="oneMax">
        <field name="q" id="7" type="uint8"/>
      </group>
    </group>
  </message>
</messageSchema>"#;

/// A count over the declared `numInGroup` `maxValue` (1) is `GroupCountOverflow`
/// from `<group>_from` (both tiers) and from `<group>(count, ..)`, at message level
/// and nested, and an `_unknown_size` group takes no entry past it. One entry is fine.
#[test]
fn count_over_declared_num_in_group_max_is_err() -> Result<(), Box<dyn Error>> {
    let schema =
        ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(CAPPED_XML))?);
    let src = ergo_sbe::Generator::new(ergo_sbe::GenerationConfig::new("capped_max"))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    compile_and_run(
        "capped_max",
        &src,
        r#"
        fn over<T>(r: Result<T, sbe_rt::EncodeError>, what: &str) {
            let r = r.map(|_| ());
            assert!(
                matches!(r, Err(sbe_rt::EncodeError::GroupCountOverflow { maximum: 1, actual: 2, .. })),
                "{what}: {r:?}"
            );
        }
        let leg = FixedLegsEntry { qty: 3 };
        let inner = DynLegsInnerEntry { q: 4 };
        let fixed = CappedFixedFields { id: 1 };

        let mut buf = [0xAAu8; 64];
        over(CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs_from([leg.clone(), leg.clone()]), "fixed _from");
        let mut buf = [0xAAu8; 64];
        // SAFETY: 64 bytes hold any frame of this schema with two entries per group.
        over(unsafe { CappedEncoder::wrap_and_apply_header_unchecked(&mut buf, 0) }.fixed(&fixed)
            .fixed_legs_from([leg.clone(), leg.clone()]), "fixed _from, unchecked");
        let mut buf = [0xAAu8; 64];
        over(CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs(2, |g| { g.add_struct(&leg)?; g.add_struct(&leg) }), "fixed (2, ..)");
        let mut buf = [0xAAu8; 64];
        CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs_unknown_size(|g| {
                g.add_struct(&leg)?;
                assert!(g.add_struct(&leg).is_err(), "fixed _unknown_size took a second entry");
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(buf[11], 1, "fixed _unknown_size count");

        let mut buf = [0xAAu8; 64];
        over(CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs_from([leg.clone()]).unwrap()
            .dyn_legs_from([5u8, 6], |mut e, px| { e.px(px); e.inner_from([]) }), "dyn _from");
        let mut buf = [0xAAu8; 64];
        over(CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs_from([leg.clone()]).unwrap()
            .dyn_legs(2, |g| {
                g.add(|mut e| { e.px(5); e.inner_from([]) })?;
                g.add(|mut e| { e.px(6); e.inner_from([]) })
            }), "dyn (2, ..)");
        let mut buf = [0xAAu8; 64];
        CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs_from([leg.clone()]).unwrap()
            .dyn_legs_unknown_size(|g| {
                g.add(|mut e| { e.px(5); e.inner_from([]) })?;
                assert!(g.add(|mut e| { e.px(6); e.inner_from([]) }).is_err(), "dyn _unknown_size took a second entry");
                Ok::<(), sbe_rt::EncodeError>(())
            })?;
        assert_eq!(buf[15], 1, "dyn _unknown_size count");

        let mut buf = [0xAAu8; 64];
        over(CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs_from([leg.clone()]).unwrap()
            .dyn_legs_from([5u8], |mut e, px| { e.px(px); e.inner_from([inner.clone(), inner.clone()]) }),
            "nested _from");
        let mut buf = [0xAAu8; 64];
        over(CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs_from([leg.clone()]).unwrap()
            .dyn_legs_from([5u8], |mut e, px| {
                e.px(px);
                e.inner(2, |g| { g.add_struct(&inner)?; g.add_struct(&inner) })
            }), "nested (2, ..)");
        let mut buf = [0xAAu8; 64];
        CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed)
            .fixed_legs_from([leg.clone()]).unwrap()
            .dyn_legs_from([5u8], |mut e, px| {
                e.px(px);
                e.inner_unknown_size(|g| {
                    g.add_struct(&inner)?;
                    assert!(g.add_struct(&inner).is_err(), "nested _unknown_size took a second entry");
                    Ok::<(), sbe_rt::EncodeError>(())
                })
            })?;
        assert_eq!(buf[19], 1, "nested _unknown_size count");

        // At the maximum, every path writes the same frame.
        let mut a = [0u8; 64];
        let la = CappedEncoder::wrap_and_apply_header(&mut a, 0).fixed(&fixed)
            .fixed_legs_from([leg.clone()])?
            .dyn_legs_from([5u8], |mut e, px| { e.px(px); e.inner_from([inner.clone()]) })?
            .encoded_length_with_header();
        let mut b = [0u8; 64];
        let lb = CappedEncoder::wrap_and_apply_header(&mut b, 0).fixed(&fixed)
            .fixed_legs(1, |g| g.add_struct(&leg))?
            .dyn_legs(1, |g| g.add(|mut e| { e.px(5); e.inner(1, |n| n.add_struct(&inner)) }))?
            .encoded_length_with_header();
        assert_eq!(la, 8 + 1 + 3 + 1 + 3 + 1 + 3 + 1);
        assert_eq!(a[..la], b[..lb]);
        "#,
    );
    Ok(())
}

/// Generated source for an inline schema; `sources` adds the source traits.
fn gen_source(xml: &str, module: &str, sources: bool) -> Result<String, Box<dyn Error>> {
    let config = ergo_sbe::GenerationConfig::new(module).with_source_traits(sources);
    Ok(generate_inline(xml, config)?)
}

/// The count's `maxValue` is the `numInGroup` member's own, even when another
/// token of the dimension composite (here an enum value) is also named `numInGroup`.
#[test]
fn count_max_is_the_count_members_own() -> Result<(), Box<dyn Error>> {
    let xml = CAPPED_XML.replace(
        r#"<type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint8" maxValue="1"/>"#,
        r#"<type name="blockLength" primitiveType="uint16"/>
      <enum name="kind" encodingType="uint8"><validValue name="numInGroup">0</validValue></enum>
      <type name="numInGroup" primitiveType="uint8" maxValue="1"/>"#,
    );
    assert_ne!(xml, CAPPED_XML, "the dimension composite was not rewritten");
    compile_and_run(
        "capped_shadow",
        &gen_source(&xml, "capped_shadow", false)?,
        r#"
        let leg = FixedLegsEntry { qty: 3 };
        let mut buf = [0xAAu8; 64];
        let r = CappedEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&CappedFixedFields { id: 1 })
            .fixed_legs_from([leg.clone(), leg.clone()])
            .map(|_| ());
        assert!(
            matches!(r, Err(sbe_rt::EncodeError::GroupCountOverflow { maximum: 1, actual: 2, .. })),
            "{r:?}"
        );
        "#,
    );
    Ok(())
}

/// A standalone group encoder from `wrap` takes no entry past the declared
/// `numInGroup` `maxValue`, whatever count it was given.
#[test]
fn standalone_wrap_takes_no_entry_past_declared_max() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "capped_wrap",
        &gen_source(CAPPED_XML, "capped_wrap", false)?,
        r#"
        let leg = FixedLegsEntry { qty: 3 };
        let mut buf = [0u8; 16];
        let mut g = FixedLegsEncoder::wrap(&mut buf, 3, 2);
        g.add_struct(&leg)?;
        assert!(g.add_struct(&leg).is_err(), "a second entry past maxValue 1");
        "#,
    );
    Ok(())
}

/// The length helpers refuse a count the encoder refuses: the staged builder on
/// every path.
#[test]
fn length_helpers_refuse_a_count_over_declared_max() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "capped_len",
        &gen_source(CAPPED_XML, "capped_len", true)?,
        r#"
        fn over<T>(r: Result<T, sbe_rt::EncodeError>, what: &str) {
            let r = r.map(|_| ());
            assert!(
                matches!(r, Err(sbe_rt::EncodeError::GroupCountOverflow { maximum: 1, actual: 2, .. })),
                "{what}: {r:?}"
            );
        }
        over(CappedEncodedLength::new().fixed_legs(2), "staged fixed");
        over(
            CappedEncodedLength::new().fixed_legs(1).and_then(|s| s.dyn_legs_ragged(2, |b| {
                b.add()?;
                b.add()?;
                Ok(())
            })),
            "staged ragged",
        );
        let uniform = CappedEncodedLength::new().fixed_legs(1)?.dyn_legs(2).inner(0);
        over(uniform, "staged uniform");
        let nested = CappedEncodedLength::new().fixed_legs(1)?.dyn_legs(1).inner(2);
        over(nested, "staged nested");
        "#,
    );
    Ok(())
}

/// The ragged builder's nested group refuses an entry count over the declared
/// maximum, as the nested encoder does.
#[test]
fn ragged_nested_length_refuses_a_count_over_declared_max() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "capped_ragged",
        &gen_source(CAPPED_XML, "capped_ragged", true)?,
        r#"
        let entries = |n: usize| {
            CappedEncodedLength::new().fixed_legs(1).and_then(|s| {
                s.dyn_legs_ragged(1, |b| {
                    b.add()?.inner(|i| {
                        for _ in 0..n {
                            i.add()?;
                        }
                        Ok(())
                    })?;
                    Ok(())
                })
            })
        };
        let r = entries(2).map(|_| ());
        assert!(
            matches!(r, Err(sbe_rt::EncodeError::GroupCountOverflow { maximum: 1, actual: 2, .. })),
            "nested ragged: {r:?}"
        );
        assert!(entries(1).is_ok(), "one nested entry is within the maximum");
        "#,
    );
    Ok(())
}

/// A nested ragged group that fails, its error swallowed and a valid group
/// retried, leaves the builder failed: never `Ok` with a length that lost the
/// bytes counted before the failure.
#[test]
fn ragged_nested_failure_stays_failed() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "capped_ragged_retry",
        &gen_source(CAPPED_XML, "capped_ragged_retry", true)?,
        r#"
        let r = CappedEncodedLength::new().fixed_legs(1).and_then(|s| {
            s.dyn_legs_ragged(1, |b| {
                b.add()?;
                let over = b.inner(|i| {
                    i.add()?;
                    i.add()?;
                    Ok(())
                });
                assert!(over.is_err(), "two nested entries over maxValue 1");
                b.inner(|i| {
                    i.add()?;
                    Ok(())
                })?;
                Ok(())
            })
        });
        let r = r.map(|s| s.encoded_length());
        assert!(
            matches!(r, Err(sbe_rt::EncodeError::GroupCountOverflow { maximum: 1, actual: 2, .. })),
            "retry after a swallowed nested failure: {r:?}"
        );
        "#,
    );
    Ok(())
}

/// The same for a message whose only group has fixed-size entries:
/// `try_compute_encoded_length` and `encoded_length_with_header_from`.
#[test]
fn flat_length_helpers_refuse_a_count_over_declared_max() -> Result<(), Box<dyn Error>> {
    let flat = CAPPED_XML.replace(
        r#"<group name="dynLegs" id="4" dimensionType="oneMax">
      <field name="px" id="5" type="uint8"/>
      <group name="inner" id="6" dimensionType="oneMax">
        <field name="q" id="7" type="uint8"/>
      </group>
    </group>"#,
        "",
    );
    assert_ne!(flat, CAPPED_XML, "the nested group was not removed");
    compile_and_run(
        "capped_len_flat",
        &gen_source(&flat, "capped_len_flat", true)?,
        r#"
        fn over<T>(r: Result<T, sbe_rt::EncodeError>, what: &str) {
            let r = r.map(|_| ());
            assert!(
                matches!(r, Err(sbe_rt::EncodeError::GroupCountOverflow { maximum: 1, actual: 2, .. })),
                "{what}: {r:?}"
            );
        }
        over(CappedEncoder::try_compute_encoded_length(2), "try_compute");
        struct Legs(Vec<Leg>);
        struct Leg(u8);
        impl CappedSource for Legs {
            fn id(&self) -> u8 { 1 }
            fn fixed_legs(&self) -> impl ExactSizeIterator<Item = impl FixedLegsEntrySource> {
                self.0.iter()
            }
        }
        impl FixedLegsEntrySource for &Leg {
            fn qty(&self) -> u8 { self.0 }
        }
        let two = Legs(vec![Leg(3), Leg(4)]);
        over(CappedEncoder::encoded_length_with_header_from(&two), "encoded_length_with_header_from");
        let one = Legs(vec![Leg(3)]);
        assert_eq!(CappedEncoder::encoded_length_with_header_from(&one)?, 8 + 1 + 3 + 1);
        "#,
    );
    Ok(())
}

/// A DTO's `encoded_length` refuses a group the encoder refuses, at message
/// level and nested.
#[test]
fn dto_encoded_length_refuses_a_count_over_declared_max() -> Result<(), Box<dyn Error>> {
    let schema =
        ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(CAPPED_XML))?);
    let config = ergo_sbe::GenerationConfig::new("capped_dto")
        .with_domain_objects(ergo_sbe::DomainVarData::Bytes);
    let src = ergo_sbe::Generator::new(config)
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    compile_and_run(
        "capped_dto",
        &src,
        r#"
        fn over<T: std::fmt::Debug>(r: Result<T, sbe_rt::EncodeError>, what: &str) {
            assert!(
                matches!(r, Err(sbe_rt::EncodeError::GroupCountOverflow { maximum: 1, actual: 2, .. })),
                "{what}: {r:?}"
            );
        }
        let leg = || CappedFixedLegsEntryDomain { qty: 3 };
        let inner = || CappedDynLegsEntryInnerEntryDomain { q: 4 };
        let dto = CappedDomain { id: 1, fixed_legs: vec![leg(), leg()], dyn_legs: vec![] };
        over(dto.encoded_length(), "message level");
        let dto = CappedDomain {
            id: 1,
            fixed_legs: vec![leg()],
            dyn_legs: vec![CappedDynLegsEntryDomain { px: 5, inner: vec![inner(), inner()] }],
        };
        over(dto.encoded_length(), "nested");
        let dto = CappedDomain {
            id: 1,
            fixed_legs: vec![leg()],
            dyn_legs: vec![CappedDynLegsEntryDomain { px: 5, inner: vec![inner()] }],
        };
        assert_eq!(dto.encoded_length()?, 1 + 3 + 1 + 3 + 1 + 3 + 1);
        "#,
    );
    Ok(())
}

/// The size of a DTO refuses a list its encoder refuses, also where only the
/// count type limits the group (255 for a `uint8`), at message level and nested.
#[test]
fn dto_encoded_length_refuses_a_count_over_the_count_type() -> Result<(), Box<dyn Error>> {
    let xml = CAPPED_XML.replace(r#" maxValue="1""#, "");
    let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(&xml))?);
    let config = ergo_sbe::GenerationConfig::new("uncapped_dto")
        .with_domain_objects(ergo_sbe::DomainVarData::Bytes);
    let src = ergo_sbe::Generator::new(config)
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    compile_and_run(
        "uncapped_dto",
        &src,
        r#"
        let legs = |n: usize| vec![CappedFixedLegsEntryDomain { qty: 3 }; n];
        let nested = |n: usize| {
            let inner = vec![CappedDynLegsEntryInnerEntryDomain { q: 4 }; n];
            vec![CappedDynLegsEntryDomain { px: 5, inner }]
        };
        let full = CappedDomain { id: 1, fixed_legs: legs(255), dyn_legs: nested(255) };
        let mut buf = vec![0u8; full.encoded_length_with_header()?];
        assert_eq!(full.encode(&mut buf)?, buf.len());
        for (group, over) in [
            ("fixedLegs", CappedDomain { id: 1, fixed_legs: legs(256), dyn_legs: vec![] }),
            ("inner", CappedDomain { id: 1, fixed_legs: vec![], dyn_legs: nested(256) }),
        ] {
            let refused = Err(sbe_rt::EncodeError::GroupCountOverflow { group, maximum: 255, actual: 256 });
            assert_eq!(over.encode(&mut buf), refused, "encode");
            assert_eq!(over.encoded_length_with_header(), refused, "size");
        }
        "#,
    );
    Ok(())
}

/// A one-message schema around `body`, with `extra_types` beside the standard ones.
fn names_xml(extra_types: &str, body: &str) -> String {
    format!(
        r#"<messageSchema package="names" id="42" version="0" byteOrder="littleEndian">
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
    <composite name="varDataEncoding">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
    {extra_types}
  </types>
  <message name="M" id="1">
    {body}
  </message>
</messageSchema>"#
    )
}

/// Compile the schema's module with `main_body`, with the source traits.
fn names_case(module: &str, xml: &str, main_body: &str) -> Result<(), Box<dyn Error>> {
    compile_and_run(module, &gen_source(xml, module, true)?, main_body);
    Ok(())
}

/// Composite members named like the decoder's constructors keep the getters
/// they had before the constructors existed; the constructors step aside.
#[test]
fn composite_members_named_like_constructors_compile() -> Result<(), Box<dyn Error>> {
    let xml = names_xml(
        r#"<composite name="pair">
      <type name="tryWrap" primitiveType="uint8"/>
      <type name="wrapUnchecked" primitiveType="uint8"/>
    </composite>"#,
        r#"<field name="p" id="1" type="pair"/>"#,
    );
    names_case(
        "names_composite",
        &xml,
        r#"
        let buf = [7u8, 9];
        let d = PairDecoder::try_wrap_flyweight(&buf, 0)?;
        assert_eq!((d.try_wrap(), d.wrap_unchecked()), (7, 9));
        "#,
    )
}

/// Schema names that spell every step a generated name could take: each
/// generated member steps aside until it is free, schema names keep the names
/// they had before, and the module compiles and reads and writes its bytes.
#[test]
fn adversarial_names_compile() -> Result<(), Box<dyn Error>> {
    names_case("names_adversarial", &adversarial_xml(), ADVERSARIAL_MAIN)
}

/// The same schema with every optional surface that adds methods beside the
/// schema names: domain objects, validation, display, null-as-option enums.
#[test]
fn adversarial_names_compile_with_every_feature() -> Result<(), Box<dyn Error>> {
    let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(
        &adversarial_xml(),
    ))?);
    let config = ergo_sbe::GenerationConfig::new("names_adversarial_full")
        .with_source_traits(true)
        .with_domain_objects(ergo_sbe::DomainVarData::Bytes)
        .with_validate(true)
        .with_display_debug(true)
        .with_meta_attributes(true)
        .with_all_enums_as_option();
    let src = ergo_sbe::Generator::new(config)
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    compile_and_run("names_adversarial_full", &src, ADVERSARIAL_MAIN);
    Ok(())
}

/// Composite members, fields and tails that spell every step of a generated name.
fn adversarial_xml() -> String {
    names_xml(
        r#"<composite name="pair">
      <type name="tryWrap" primitiveType="uint8"/>
      <type name="tryWrapField" primitiveType="uint8"/>
      <type name="tryWrapFieldField" primitiveType="uint8"/>
      <type name="tryWrapFlyweight" primitiveType="uint8"/>
      <type name="wrapUnchecked" primitiveType="uint8"/>
      <type name="wrapUncheckedField" primitiveType="uint8"/>
      <type name="wrapUncheckedFlyweight" primitiveType="uint8"/>
    </composite>"#,
        r#"<field name="intoChecked" id="1" type="uint8"/>
    <field name="intoCheckedField" id="2" type="uint8"/>
    <field name="intoCheckedTier" id="3" type="uint8"/>
    <field name="legsFrom" id="4" type="uint8"/>
    <field name="p" id="5" type="pair"/>
    <group name="legs" id="6" dimensionType="groupSizeEncoding">
      <field name="q" id="7" type="pair"/>
      <field name="innerFrom" id="8" type="uint8"/>
      <group name="inner" id="9" dimensionType="groupSizeEncoding">
        <field name="v" id="10" type="uint8"/>
      </group>
    </group>"#,
    )
}

/// Reads and writes every name of [`adversarial_xml`].
const ADVERSARIAL_MAIN: &str = r#"
        // The constructors step past every member that spells them.
        let bytes = [1u8, 2, 3, 4, 5, 6, 7];
        let d = PairDecoder::try_wrap_flyweight_flyweight(&bytes, 0)?;
        assert_eq!(
            (d.try_wrap(), d.try_wrap_field(), d.try_wrap_field_field(), d.try_wrap_flyweight()),
            (1, 2, 3, 4)
        );
        // SAFETY: `bytes` holds the whole composite at offset 0.
        let d = unsafe { PairDecoder::wrap_unchecked_flyweight_flyweight(&bytes, 0) };
        assert_eq!((d.wrap_unchecked(), d.wrap_unchecked_field(), d.wrap_unchecked_flyweight()), (5, 6, 7));

        // The fields keep their setters; the private tier conversion steps aside.
        let mut buf = [0u8; 64];
        let mut e = MEncoder::wrap_and_apply_header(&mut buf, 0);
        e.into_checked(1).into_checked_field(2).into_checked_tier(3).legs_from(4);
        let n = e
            .fixed(&MFixedFields {
                into_checked: 1,
                into_checked_field: 2,
                into_checked_tier: 3,
                legs_from: 4,
                p: Pair::new(1, 2, 3, 4, 5, 6, 7),
            })
            .legs(1, |g| {
                g.add(|mut e| {
                    e.q(Pair::new(7, 6, 5, 4, 3, 2, 1));
                    e.inner_from(9);
                    e.inner(1, |n| n.add_struct(&LegsInnerEntry { v: 8 }))
                })
            })?
            .encoded_length_with_header();

        // The decoders build the composite through the moved constructor.
        let m = MDecoder::try_decode(&buf[..n], 0)?;
        assert_eq!((m.into_checked(), m.into_checked_field(), m.into_checked_tier(), m.legs_from()), (1, 2, 3, 4));
        assert_eq!((m.p().try_wrap(), m.p().wrap_unchecked_flyweight()), (1, 7));
        let mut legs = m.legs()?;
        let leg = legs.next().ok_or("no entry")??;
        assert_eq!((leg.q().try_wrap(), leg.q().wrap_unchecked_flyweight(), leg.inner_from()), (7, 1, 9));
        "#;

/// A fixed field spelling the first group's `<group>_from` keeps its setter;
/// the group is still written through `<group>(count, ..)`.
#[test]
fn field_named_like_first_group_from_compiles() -> Result<(), Box<dyn Error>> {
    let xml = names_xml(
        "",
        r#"<field name="legsFrom" id="1" type="uint8"/>
    <group name="legs" id="2" dimensionType="groupSizeEncoding">
      <field name="qty" id="3" type="uint8"/>
    </group>"#,
    );
    names_case(
        "names_group_from",
        &xml,
        r#"
        let mut buf = [0u8; 32];
        let mut e = MEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&MFixedFields { legs_from: 0 });
        e.legs_from(7);
        let n = e.legs(1, |g| g.add_struct(&LegsEntry { qty: 3 }))?.encoded_length_with_header();
        assert_eq!(&buf[8..n], &[7, 1, 0, 1, 0, 3]);
        "#,
    )
}

/// The same for a message whose first tail is a var-data field.
#[test]
fn field_named_like_first_var_data_from_compiles() -> Result<(), Box<dyn Error>> {
    let xml = names_xml(
        "",
        r#"<field name="noteFrom" id="1" type="uint8"/>
    <data name="note" id="2" type="varDataEncoding"/>"#,
    );
    names_case(
        "names_vd_from",
        &xml,
        r#"
        let mut buf = [0u8; 32];
        let mut e = MEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&MFixedFields { note_from: 0 });
        e.note_from(7);
        let n = e.note(b"hi")?.encoded_length_with_header();
        assert_eq!(&buf[8..n], &[7, 2, b'h', b'i']);
        "#,
    )
}

/// The same for an entry field spelling its first nested group's `_from`.
#[test]
fn entry_field_named_like_nested_group_from_compiles() -> Result<(), Box<dyn Error>> {
    let xml = names_xml(
        "",
        r#"<group name="legs" id="1" dimensionType="groupSizeEncoding">
      <field name="innerFrom" id="2" type="uint8"/>
      <group name="inner" id="3" dimensionType="groupSizeEncoding">
        <field name="q" id="4" type="uint8"/>
      </group>
    </group>"#,
    );
    names_case(
        "names_nested_from",
        &xml,
        r#"
        let mut buf = [0u8; 32];
        let n = MEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&MFixedFields {})
            .legs(1, |g| g.add(|mut e| { e.inner_from(7); e.inner(1, |n| n.add_struct(&LegsInnerEntry { q: 4 })) }))?
            .encoded_length_with_header();
        assert_eq!(&buf[8..n], &[1, 0, 1, 0, 7, 1, 0, 1, 0, 4]);
        "#,
    )
}

/// An entry closure that panics, caught inside `_unknown_size`, ends the group
/// as a failed closure does: no later entry is taken, the published count is
/// the entries before it, and the failed entry's bytes are outside the frame.
#[test]
fn caught_panic_in_an_entry_ends_the_group() -> Result<(), Box<dyn Error>> {
    let xml = names_xml(
        "",
        r#"<field name="id" id="1" type="uint8"/>
    <group name="legs" id="2" dimensionType="groupSizeEncoding">
      <field name="qty" id="3" type="uint8"/>
    </group>"#,
    );
    names_case(
        "names_panic",
        &xml,
        r#"
        use std::panic::{AssertUnwindSafe, catch_unwind};
        std::panic::set_hook(Box::new(|_| {}));
        let mut buf = [0u8; 32];
        let n = MEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&MFixedFields { id: 1 })
            .legs_unknown_size(|g| {
                g.add(|e| { e.qty(3); Ok(()) })?;
                let caught = catch_unwind(AssertUnwindSafe(|| g.add(|e| { e.qty(9); panic!("entry") })));
                let _ = std::panic::take_hook();
                assert!(caught.is_err());
                let after = g.add(|e| { e.qty(4); Ok(()) });
                assert!(after.is_err(), "an entry after a caught panic: {after:?}");
                Ok(())
            })?
            .encoded_length_with_header();
        assert_eq!(&buf[8..n], &[1, 1, 0, 1, 0, 3]);
        "#,
    )
}

/// A fixed field named like the encoder's private tier conversion keeps its
/// setter; the private conversion steps aside.
#[test]
fn field_named_into_checked_compiles() -> Result<(), Box<dyn Error>> {
    let xml = names_xml("", r#"<field name="intoChecked" id="1" type="uint8"/>"#);
    names_case(
        "names_into_checked",
        &xml,
        r#"
        let mut buf = [0u8; 16];
        {
            let mut e = MEncoder::wrap_and_apply_header(&mut buf, 0);
            e.into_checked(7);
        }
        assert_eq!(buf[8], 7);
        "#,
    )
}

/// Helpers shared by the L2 snippets: 20 levels of 21 bytes, a 450-byte frame.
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
        /// The frame written with plain slice writes, independent of the codec.
        fn reference(count: u64) -> Vec<u8> {
            let mut b = Vec::new();
            for v in [18u16, 1, 720, 0] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(&7u64.to_le_bytes());
            b.extend_from_slice(&9u64.to_le_bytes());
            b.extend_from_slice(&[1, 1]);
            b.extend_from_slice(&21u16.to_le_bytes());
            b.extend_from_slice(&(count as u16).to_le_bytes());
            for i in 0..count {
                b.extend_from_slice(&(100_000 + i * 7).to_le_bytes());
                b.push((-2i8) as u8);
                b.extend_from_slice(&(1_000 + i * 13).to_le_bytes());
                b.push((-4i8) as u8);
                let orders: u16 = if i % 5 == 0 { 0 } else { i as u16 + 1 };
                b.extend_from_slice(&orders.to_le_bytes());
                b.push(if i % 2 == 0 { 0 } else { 1 });
            }
            b
        }
"#;

/// An inexact iterator is rejected when the program is compiled, naming the missing bound.
#[test]
fn inexact_iterator_is_a_compile_error() -> Result<(), Box<dyn Error>> {
    let src = generate(
        &Paths::sbe_dir().join("benchmarks/schemas/l2-depth.xml"),
        "from_cf",
    )
    .1;
    compile_fails_with_diagnostics(
        "from_cf",
        &src,
        &format!(
            "{L2_PRELUDE}{}",
            r#"
        let v: Vec<LevelsEntry> = (0..20).map(entry).collect();
        let mut buf = [0u8; 450];
        // ILLEGAL: a filtered iterator has no exact length.
        let _ = L2DepthEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fixed())
            .levels_from(v.iter().filter(|e| e.level.0[0] != 0).cloned());
        "#
        ),
        &["ExactSizeIterator"],
    );
    Ok(())
}
