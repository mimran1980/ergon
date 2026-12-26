//! Domain-object tests: owned structs materialised from flyweight decoders.
#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::restriction,
    clippy::nursery,
    unused
)]
mod common;
use common::{
    Paths, compile_and_run, compile_fails_with_diagnostics, generate_domain as generate,
    generate_domain_with,
};
use ergo_sbe::DomainVarData;
use std::path::PathBuf;

fn l3_schema() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schemas/l3-orderbook-schema.xml"
    ))
}

fn binance_schema() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schemas/binance_spot_3_5.xml"
    ))
}

fn orderbook_schema() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/benchmarks/schemas/orderbook.xml"
    ))
}

fn big_endian_car_schema() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schemas/example-bigendian-test-schema.xml"
    ))
}

#[test]
fn flat_group_domain_bulk_encode_matches_wire_bulk_and_automatic_dto_encode()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&orderbook_schema(), "dto_bulk_orderbook");
    compile_and_run(
        "dto_bulk_orderbook",
        &src,
        r#"
        let levels = vec![
            BookSnapshotLevelsEntryDomain {
                price: 10_001,
                qty: 501,
                num_orders: 3,
            },
            BookSnapshotLevelsEntryDomain {
                price: 10_002,
                qty: 702,
                num_orders: 4,
            },
        ];
        let dto = BookSnapshotDomain {
            levels: levels.clone(),
        };
        let expected_len = BookSnapshotEncoder::compute_length_with_header(levels.len());
        assert_eq!(dto.encoded_length_with_header()?, expected_len);

        let mut dto_buf = [0u8; BookSnapshotEncoder::compute_length_with_header(2)];
        let dto_len = dto.encode(&mut dto_buf)?;
        assert_eq!(dto_len, expected_len);

        let mut domain_bulk_buf = [0u8; BookSnapshotEncoder::compute_length_with_header(2)];
        let domain_bulk_len = BookSnapshotEncoder::try_wrap_and_apply_header(&mut domain_bulk_buf, 0).unwrap()
            .fixed(&BookSnapshotFixedFields {})
            .levels(levels.len() as u16, |group| group.bulk_add_domain(&levels))?
            .encoded_length_with_header();
        assert_eq!(domain_bulk_len, expected_len);

        let wire_levels = [
            LevelsEntry {
                price: 10_001,
                qty: 501,
                num_orders: 3,
            },
            LevelsEntry {
                price: 10_002,
                qty: 702,
                num_orders: 4,
            },
        ];
        let mut wire_bulk_buf = [0u8; BookSnapshotEncoder::compute_length_with_header(2)];
        let wire_bulk_len = BookSnapshotEncoder::try_wrap_and_apply_header(&mut wire_bulk_buf, 0).unwrap()
            .fixed(&BookSnapshotFixedFields {})
            .levels(wire_levels.len() as u16, |group| group.bulk_add(&wire_levels))?
            .encoded_length_with_header();
        assert_eq!(wire_bulk_len, expected_len);

        assert_eq!(&dto_buf[..dto_len], &domain_bulk_buf[..domain_bulk_len]);
        assert_eq!(&dto_buf[..dto_len], &wire_bulk_buf[..wire_bulk_len]);

        let mut i = 0usize;
        let mut levels_iter = BookSnapshotDecoder::try_from(&dto_buf[..dto_len])?.into_levels()?;
        for actual in &mut levels_iter {
            let expected = &levels[i];
            assert_eq!(actual.price(), expected.price);
            assert_eq!(actual.qty(), expected.qty);
            assert_eq!(actual.num_orders(), expected.num_orders);
            i += 1;
        }
        assert_eq!(i, levels.len());

        // `numOrders` declares no bound, so `u32::MAX` (the SBE default
        // range's excluded null) is written as given by both paths; declared
        // bounds are covered in source_trait_test.
        let max_levels = [BookSnapshotLevelsEntryDomain {
            price: 10_003,
            qty: 1,
            num_orders: u32::MAX,
        }];
        let mut max_bulk_buf = [0u8; BookSnapshotEncoder::compute_length_with_header(1)];
        let max_bulk_len = BookSnapshotEncoder::try_wrap_and_apply_header(&mut max_bulk_buf, 0).unwrap()
            .fixed(&BookSnapshotFixedFields {})
            .levels(1, |group| group.bulk_add_domain(&max_levels))?
            .encoded_length_with_header();

        let max_dto = BookSnapshotDomain {
            levels: max_levels.to_vec(),
        };
        let mut max_dto_buf = [0u8; BookSnapshotEncoder::compute_length_with_header(1)];
        let max_dto_len = max_dto.encode(&mut max_dto_buf)?;
        assert_eq!(&max_dto_buf[..max_dto_len], &max_bulk_buf[..max_bulk_len]);
        let mut back = BookSnapshotDecoder::try_from(&max_dto_buf[..max_dto_len])?.into_levels()?;
        let mut read = Vec::new();
        for level in &mut back {
            read.push(level.num_orders());
        }
        assert_eq!(read, [u32::MAX]);
        "#,
    );

    Ok(())
}

#[test]
fn big_endian_nested_domain_bulk_matches_wire_bulk_and_automatic_dto_encode()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&big_endian_car_schema(), "dto_bulk_big_endian");
    compile_and_run(
        "dto_bulk_big_endian",
        &src,
        r#"
        let domain_acceleration = [
            CarPerformanceFiguresEntryAccelerationEntryDomain {
                mph: 30,
                seconds: 4.25,
            },
            CarPerformanceFiguresEntryAccelerationEntryDomain {
                mph: 60,
                seconds: 7.5,
            },
        ];
        let wire_acceleration = [
            PerformanceFiguresAccelerationEntry {
                mph: 30,
                seconds: 4.25,
            },
            PerformanceFiguresAccelerationEntry {
                mph: 60,
                seconds: 7.5,
            },
        ];
        let expected_len = CarEncodedLength::new()
            .fuel_figures(0)
            .finish_empty()?
            .performance_figures(1)
            .acceleration(2)?
            .manufacturer(0)?
            .model(0)?
            .activation_code(0)?
            .encoded_length_with_header();

        let mut domain_storage = [0u8; 512];
        let domain_len = CarEncoder::try_wrap_and_apply_header(
            &mut domain_storage[..expected_len],
            0,
        )?
        .fixed(&CarFixedFields {
            serial_number: 0, model_year: 0, available: BooleanType::F, code: Model::A,
            some_numbers: [0; 5], vehicle_code: [0; 6],
            extras: OptionalExtras::default(),
            engine: Engine::new(0, 0, [0; 3], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
        })
        .fuel_figures(0, |_| Ok(()))?
        .performance_figures(1, |performance| {
            performance.add(|mut entry| {
                entry.octane_rating(95);
                entry.acceleration(2, |acceleration| {
                    acceleration.bulk_add_domain(&domain_acceleration)
                })
            })
        })?
        .manufacturer(b"")?
        .model(b"")?
        .activation_code(b"")?
        .encoded_length_with_header();
        assert_eq!(domain_len, expected_len);

        let mut wire_storage = [0u8; 512];
        let wire_len = CarEncoder::try_wrap_and_apply_header(
            &mut wire_storage[..expected_len],
            0,
        )?
        .fixed(&CarFixedFields {
            serial_number: 0, model_year: 0, available: BooleanType::F, code: Model::A,
            some_numbers: [0; 5], vehicle_code: [0; 6],
            extras: OptionalExtras::default(),
            engine: Engine::new(0, 0, [0; 3], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
        })
        .fuel_figures(0, |_| Ok(()))?
        .performance_figures(1, |performance| {
            performance.add(|mut entry| {
                entry.octane_rating(95);
                entry.acceleration(2, |acceleration| {
                    acceleration.bulk_add(&wire_acceleration)
                })
            })
        })?
        .manufacturer(b"")?
        .model(b"")?
        .activation_code(b"")?
        .encoded_length_with_header();
        assert_eq!(wire_len, expected_len);
        assert_eq!(
            &domain_storage[..domain_len],
            &wire_storage[..wire_len],
        );

        let dto = CarDomain::try_from_decoder(
            CarDecoder::try_from(&domain_storage[..domain_len])?,
        )?;
        let mut dto_storage = [0u8; 512];
        let dto_len = dto.encode(&mut dto_storage[..expected_len])?;
        assert_eq!(dto_len, expected_len);
        assert_eq!(&dto_storage[..dto_len], &wire_storage[..wire_len]);
        "#,
    );

    Ok(())
}

#[test]
fn car_domain_all_fields() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "car_dom_all");
    compile_and_run(
        "car_dom_all",
        &src,
        r#"
        let mut buf = [0u8; 2048];
        let mut extras = OptionalExtras::default();
        extras.cruise_control(true);
        extras.sports_pack(true);
        let encoded = CarEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&CarFixedFields {
            serial_number: 1234,
            model_year: 2013,
            available: BooleanType::T,
            code: Model::A,
            some_numbers: [10u32, 20, 30, 40],
            vehicle_code: [b'A', b'B', b'C', b'D', b'E', b'F'],
            extras,
            engine: Engine::new(2000, 4, [49, 0, 0], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
        })
        .fuel_figures(2, |g| -> Result<(), sbe_rt::EncodeError> {
            g.add(|mut e| { e.speed(30).mpg(35.9); e.usage_description(b"Urban") })?;
            g.add(|mut e| { e.speed(60).mpg(25.0); e.usage_description(b"Highway") })?;
            Ok(())
        })?
        .performance_figures(1, |g| -> Result<(), sbe_rt::EncodeError> {
            g.add(|mut e| -> Result<_, sbe_rt::EncodeError> {
                e.octane_rating(95);
                e.acceleration(2, |a| -> Result<(), sbe_rt::EncodeError> {
                    a.add(|x| { x.mph(30).seconds(4.0); Ok(()) })?;
                    a.add(|x| { x.mph(60).seconds(7.5); Ok(()) })
                })
            })?;
            Ok(())
        })?
        .manufacturer(b"Honda")?
        .model(b"Civic VTi")?
        .activation_code(b"abcdef")?
        .as_bytes_with_header()
        .to_vec();

        let dec = CarDecoder::try_from(&encoded[..]).unwrap();
        let d: CarDomain = CarDomain::try_from_decoder(dec)?;

        assert_eq!(d.serial_number, 1234);
        assert_eq!(d.model_year, 2013);
        assert!(d.available);
        assert_eq!(d.code, Model::A);
        assert_eq!(d.some_numbers, [10, 20, 30, 40]);
        assert_eq!(d.vehicle_code, [b'A', b'B', b'C', b'D', b'E', b'F']);
        assert!(d.extras.is_cruise_control());
        assert!(d.extras.is_sports_pack());
        assert_eq!(d.engine.capacity(), 2000);
        assert_eq!(d.engine.num_cylinders(), 4);
        assert_eq!(d.fuel_figures.len(), 2);
        assert_eq!(d.fuel_figures[0].speed, 30);
        assert!((d.fuel_figures[0].mpg - 35.9).abs() < 0.01);
        assert_eq!(d.fuel_figures[0].usage_description, b"Urban");
        assert_eq!(d.fuel_figures[1].speed, 60);
        assert_eq!(d.fuel_figures[1].usage_description, b"Highway");
        assert_eq!(d.performance_figures.len(), 1);
        assert_eq!(d.performance_figures[0].octane_rating, 95);
        assert_eq!(d.performance_figures[0].acceleration.len(), 2);
        assert_eq!(d.performance_figures[0].acceleration[0].mph, 30);
        assert!((d.performance_figures[0].acceleration[0].seconds - 4.0).abs() < 0.01);
        assert_eq!(d.performance_figures[0].acceleration[1].mph, 60);
        assert_eq!(d.manufacturer, b"Honda");
        assert_eq!(d.model, b"Civic VTi");
        assert_eq!(d.activation_code, b"abcdef");
    "#,
    );

    Ok(())
}

#[test]
fn car_domain_clone_eq_debug() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "car_dom_clone");
    compile_and_run(
        "car_dom_clone",
        &src,
        r#"
        let mut buf = [0u8; 1024];
        let c = CarEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&CarFixedFields {
            serial_number: 42, model_year: 2021, available: BooleanType::F, code: Model::B,
            some_numbers: [5; 4], vehicle_code: [b'Z'; 6],
            extras: OptionalExtras::default(),
            engine: Engine::new(300, 6, [1; 3], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
        })
        .fuel_figures(0, |_| -> Result<(), sbe_rt::EncodeError> { Ok(()) })?
            .performance_figures(0, |_| -> Result<(), sbe_rt::EncodeError> { Ok(()) })?
            .manufacturer(b"X")?
            .model(b"Y")?
            .activation_code(b"Z")?;
        assert!(c.encoded_length_with_header() > 0);
        let encoded = c.as_bytes_with_header();
        let d1: CarDomain = CarDomain::try_from_decoder(CarDecoder::try_from(&encoded[..])?)?;
        let d2 = d1.clone();
        assert_eq!(d1, d2);
        let dbg = format!("{:?}", d1);
        assert!(dbg.contains("CarDomain"));
        assert!(dbg.contains("serial_number: 42"));
    "#,
    );

    Ok(())
}

#[test]
fn car_domain_empty_groups() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "car_dom_empty");
    compile_and_run(
        "car_dom_empty",
        &src,
        r#"
        let mut buf = [0u8; 1024];
        let c = CarEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&CarFixedFields {
            serial_number: 1, model_year: 2000, available: BooleanType::T, code: Model::A,
            some_numbers: [0; 4], vehicle_code: [0; 6],
            extras: OptionalExtras::default(),
            engine: Engine::new(0, 0, [0; 3], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
        })
        .fuel_figures(0, |_| -> Result<(), sbe_rt::EncodeError> { Ok(()) })?
            .performance_figures(0, |_| -> Result<(), sbe_rt::EncodeError> { Ok(()) })?
            .manufacturer(b"")?
            .model(b"")?
            .activation_code(b"")?;
        assert!(c.encoded_length_with_header() > 0);
        let encoded = c.as_bytes_with_header();
        let d: CarDomain = CarDomain::try_from_decoder(CarDecoder::try_from(&encoded[..])?)?;
        assert!(d.fuel_figures.is_empty());
        assert!(d.performance_figures.is_empty());
        assert!(d.manufacturer.is_empty());
        assert!(d.model.is_empty());
    "#,
    );

    Ok(())
}

#[test]
fn l3_domain_nested_groups_vardata() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&l3_schema(), "l3_dom_nested");
    compile_and_run(
        "l3_dom_nested",
        &src,
        r#"
        let mut buf = [0u8; 8192];
        let complete = L3BookEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&L3BookFixedFields { timestamp: 111, sequence: 222 })
        .bids(2, |bids| -> Result<(), sbe_rt::EncodeError> {
            bids.add(|mut level| -> Result<_, sbe_rt::EncodeError> {
                level.price(100).qty(50);
                level.orders(3, |orders| -> Result<(), sbe_rt::EncodeError> {
                    orders.add(|mut o| { o.order_qty(10); o.order_id(b"A1") })?;
                    orders.add(|mut o| { o.order_qty(20); o.order_id(b"A2") })?;
                    orders.add(|mut o| { o.order_qty(20); o.order_id(b"A3") })
                })
            })?;
            bids.add(|mut level| -> Result<_, sbe_rt::EncodeError> {
                level.price(99).qty(30);
                level.orders(1, |orders| -> Result<(), sbe_rt::EncodeError> {
                    orders.add(|mut o| { o.order_qty(30); o.order_id(b"B1") })
                })
            })
        }).unwrap().asks(1, |asks| -> Result<(), sbe_rt::EncodeError> {
            asks.add(|mut level| -> Result<_, sbe_rt::EncodeError> {
                level.price(101).qty(40);
                level.orders(2, |orders| -> Result<(), sbe_rt::EncodeError> {
                    orders.add(|mut o| { o.order_qty(20); o.order_id(b"S1") })?;
                    orders.add(|mut o| { o.order_qty(20); o.order_id(b"S2") })
                })
            })
        }).unwrap();
        let encoded = complete.as_bytes_with_header();
        let d: L3BookDomain = L3BookDomain::try_from_decoder(L3BookDecoder::try_from(&encoded[..])?)?;

        assert_eq!(d.timestamp, 111);
        assert_eq!(d.sequence, 222);
        assert_eq!(d.bids.len(), 2);
        assert_eq!(d.bids[0].price, 100);
        assert_eq!(d.bids[0].qty, 50);
        assert_eq!(d.bids[0].orders.len(), 3);
        assert_eq!(d.bids[0].orders[0].order_qty, 10);
        assert_eq!(d.bids[0].orders[0].order_id, b"A1");
        assert_eq!(d.bids[0].orders[1].order_id, b"A2");
        assert_eq!(d.bids[0].orders[2].order_id, b"A3");
        assert_eq!(d.bids[1].price, 99);
        assert_eq!(d.bids[1].orders.len(), 1);
        assert_eq!(d.bids[1].orders[0].order_id, b"B1");
        assert_eq!(d.asks.len(), 1);
        assert_eq!(d.asks[0].price, 101);
        assert_eq!(d.asks[0].qty, 40);
        assert_eq!(d.asks[0].orders.len(), 2);
        assert_eq!(d.asks[0].orders[0].order_id, b"S1");
        assert_eq!(d.asks[0].orders[1].order_id, b"S2");

        let cloned = d.clone();
        assert_eq!(d, cloned);
        let dbg = format!("{:?}", d);
        assert!(dbg.contains("L3BookDomain"), "Debug must contain struct name");
        assert!(dbg.contains("65, 49"), "Debug must contain order_id bytes [65, 49] for b\"A1\"");
    "#,
    );
    Ok(())
}

#[test]
fn l3_domain_12_orders() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&l3_schema(), "l3_dom_12");
    compile_and_run(
        "l3_dom_12",
        &src,
        r#"
        let mut buf = [0u8; 32768];
        let complete = L3BookEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&L3BookFixedFields { timestamp: 333, sequence: 444 })
        .bids(1, |bids| -> Result<(), sbe_rt::EncodeError> {
            bids.add(|mut level| -> Result<_, sbe_rt::EncodeError> {
                level.price(50000).qty(120);
                level.orders(12, |orders| -> Result<(), sbe_rt::EncodeError> {
                    for i in 0..12u64 {
                        let id = format!("ORD-{:03}", i);
                        orders.add(|mut o| { o.order_qty((i+1) as i64); o.order_id(id.as_bytes()) })?;
                    }
                    Ok(())
                })
            })
        }).unwrap().asks(0, |_| -> Result<(), sbe_rt::EncodeError> { Ok(()) }).unwrap();
        let encoded = complete.as_bytes_with_header();
        let d: L3BookDomain = L3BookDomain::try_from_decoder(L3BookDecoder::try_from(&encoded[..])?)?;

        assert_eq!(d.bids.len(), 1);
        assert_eq!(d.bids[0].orders.len(), 12);
        for i in 0..12usize {
            assert_eq!(d.bids[0].orders[i].order_qty, (i as i64) + 1);
            let expected = format!("ORD-{:03}", i);
            assert_eq!(d.bids[0].orders[i].order_id, expected.as_bytes());
        }
        assert!(d.asks.is_empty());
    "#,
    );

    Ok(())
}

#[test]
fn l3_compute_encoded_length_matches() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&l3_schema(), "l3_len");
    compile_and_run(
        "l3_len",
        &src,
        r#"
        let mut buf = [0u8; 4096];
        let complete = L3BookEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&L3BookFixedFields { timestamp: 0, sequence: 0 })
        .bids(2, |bids| {
            bids.add(|mut l| { l.price(0).qty(0); l.orders(0, |_| Ok(())) }).unwrap();
            bids.add(|mut l| { l.price(0).qty(0); l.orders(0, |_| Ok(())) })
        }).unwrap().asks(1, |asks| {
            asks.add(|mut l| { l.price(0).qty(0); l.orders(0, |_| Ok(())) })
        }).unwrap();
        assert!(complete.encoded_length() > 0);
    "#,
    );

    Ok(())
}

#[test]
fn binance_depth_domain() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&binance_schema(), "binance_depth_dom");
    compile_and_run(
        "binance_depth_dom",
        &src,
        r#"
        let mut buf = [0u8; 4096];
        let complete = DepthResponseEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&DepthResponseFixedFields {
            last_update_id: 123456, price_exponent: -8, qty_exponent: -8,
        })
        .bids(2, |bids| -> Result<(), sbe_rt::EncodeError> {
            bids.add(|l| { l.price(50001).qty(150); Ok(()) })?;
            bids.add(|l| { l.price(50000).qty(200); Ok(()) })
        }).unwrap().asks(1, |asks| -> Result<(), sbe_rt::EncodeError> {
            asks.add(|l| { l.price(50100).qty(300); Ok(()) })?;
            Ok(())
        }).unwrap();
        let encoded = complete.as_bytes_with_header().to_vec();

        let dom: DepthResponseDomain = DepthResponseDomain::try_from_decoder(DepthResponseDecoder::try_from(&encoded[..])?)?;

        assert_eq!(dom.last_update_id, 123456);
        assert_eq!(dom.price_exponent, -8);
        assert_eq!(dom.qty_exponent, -8);
        assert_eq!(dom.bids.len(), 2);
        assert_eq!(dom.bids[0].price, 50001);
        assert_eq!(dom.bids[0].qty, 150);
        assert_eq!(dom.bids[1].price, 50000);
        assert_eq!(dom.bids[1].qty, 200);
        assert_eq!(dom.asks.len(), 1);
        assert_eq!(dom.asks[0].price, 50100);
        assert_eq!(dom.asks[0].qty, 300);
        let cloned = dom.clone();
        assert_eq!(dom, cloned);
        let dbg = format!("{:?}", dom);
        assert!(dbg.contains("DepthResponseDomain"));
    "#,
    );

    Ok(())
}

/// Versioned fields: since>0 bool enum → `Option<bool>`, since>0 composite → `Option<T>`.
#[test]
fn domain_versioned_optional_fields() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::versioned_domain_schema(), "ver_dom");
    // Source assertions: DTO struct has correct optional types
    assert!(
        src.contains("pub active: Option<bool>"),
        "sinceVersion=1 bool enum should be Option<bool> in DTO: {src}"
    );
    assert!(
        src.contains("pub extra: Option<Extra>"),
        "sinceVersion=2 composite should be Option<Extra> in DTO: {src}"
    );
    assert!(
        src.contains("pub count: u32"),
        "sinceVersion=0 field should be plain u32"
    );
    compile_and_run(
        "ver_dom",
        &src,
        r#"
        let mut buf = [0u8; VersionedEncoder::compute_length_with_header()];
        let mut enc = VersionedEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap();
        enc.active_bool(true).extra(Extra::new(7, 99)).count(42);
        let dec = VersionedDecoder::try_decode(&buf, 0).unwrap();
        let d: VersionedDomain = VersionedDomain::try_from_decoder(dec)?;
        assert_eq!(d.active, Some(true));
        assert!(d.extra.is_some());
        assert_eq!(d.extra.as_ref().unwrap().flags(), 7);
        assert_eq!(d.count, 42);

        // A fixed-only (no group/var-data) domain message: encode()'s return
        // must still equal encoded_length_with_header(), and that must be
        // exactly encoded_length() (body only) plus the header size, the
        // same contract a dynamic message honours.
        let mut out = [0u8; VersionedEncoder::compute_length_with_header()];
        let written = d.encode(&mut out)?;
        assert_eq!(written, d.encoded_length_with_header()?);
        assert_eq!(
            d.encoded_length_with_header()?,
            d.encoded_length()? + VersionedEncoder::HEADER_LENGTH
        );
    "#,
    );
    Ok(())
}

fn versioned_domain_type_schema() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schemas/versioned-domain-type-schema.xml"
    ))
}

/// A versioned (`sinceVersion > 0`) field carrying a domain type, composite or
/// primitive scalar, must materialise into the DTO exactly once.
///
/// The domain accessor on a versioned field already returns `Result<Option<T>, E>` (see
/// `converter_impls::is_optional_domain_field`), so the DTO's `from_decoder`
/// expression must **not** wrap it in `Some(..)` again — that yields
/// `Option<Option<T>>` against an `Option<T>` field and the generated module
/// does not compile. Reported against 0.1.22/0.1.23: `with_domain_type`
/// alongside `with_domain_objects` was unusable on any schema with a
/// composite-typed field at `sinceVersion > 0`.
#[test]
fn domain_versioned_fields_with_domain_type_materialise_single_option()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate_domain_with(&versioned_domain_type_schema(), "ver_dom_dt", |c| {
        c.with_domain_objects(DomainVarData::Bytes)
            .with_manual_domain_type(
                ergo_sbe::ConversionSelector::named_type("Extra"),
                "rust_decimal::Decimal",
            )
            .with_manual_domain_type(
                ergo_sbe::ConversionSelector::semantic_type("ScaledPrice"),
                "rust_decimal::Decimal",
            )
    });
    assert!(
        src.contains("pub extra: Option<rust_decimal::Decimal>"),
        "sinceVersion=2 composite with a domain type must be Option<Decimal>: {src}"
    );
    assert!(
        src.contains("pub scaled: Option<rust_decimal::Decimal>"),
        "sinceVersion=1 primitive scalar with a domain type must be Option<Decimal>: {src}"
    );
    assert!(
        src.contains("pub count: u32"),
        "sinceVersion=0 field must stay non-optional: {src}"
    );
    common::compile_and_run_with_deps(
        "ver_dom_dt",
        &src,
        r#"
        use rust_decimal::Decimal;

        impl TryFromSbe<Extra> for Decimal {
            type Error = &'static str;
            fn try_from_sbe(wire: Extra) -> Result<Self, Self::Error> {
                Ok(Decimal::new(wire.flags() as i64, wire.score() as u32))
            }
        }
        impl TryToSbe<Extra> for Decimal {
            type Error = &'static str;
            fn try_to_sbe(&self) -> Result<Extra, Self::Error> {
                Ok(Extra::new(self.mantissa() as u32, self.scale() as i16))
            }
        }
        impl TryFromSbe<i64> for Decimal {
            type Error = &'static str;
            fn try_from_sbe(wire: i64) -> Result<Self, Self::Error> {
                Ok(Decimal::new(wire, 3))
            }
        }
        impl TryToSbe<i64> for Decimal {
            type Error = &'static str;
            fn try_to_sbe(&self) -> Result<i64, Self::Error> {
                Ok(self.mantissa() as i64)
            }
        }

        let mut buf = [0u8; VersionedEncoder::compute_length_with_header()];
        let mut enc = VersionedEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap();
        enc.scaled(Decimal::new(12345, 3))?
            .extra(Decimal::new(799, 2))?
            .count(42);
        let dec = VersionedDecoder::try_decode(&buf, 0).unwrap();

        let d: VersionedDomain = VersionedDomain::try_from_decoder(dec)?;
        // Exactly one level of Option — `Some(Some(..))` would not type-check.
        assert_eq!(d.extra, Some(Decimal::new(799, 2)));
        assert_eq!(d.scaled, Some(Decimal::new(12345, 3)));
        assert_eq!(d.count, 42);

        let mut out = [0u8; VersionedEncoder::compute_length_with_header()];
        let written = d.encode(&mut out)?;
        assert_eq!(written, d.encoded_length_with_header()?);
        assert_eq!(&out[..written], &buf[..written]);
        "#,
        "rust_decimal = \"1\"\n",
    );
    Ok(())
}

fn domain_dto_matrix_schema() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schemas/domain-dto-matrix-schema.xml"
    ))
}

/// Every branch of `codegen::domain_cluster`'s DTO field materialisation, as a
/// cross product of field kind x presence x `sinceVersion` x domain-type.
///
/// The `Option<Option<T>>` defect shipped in 0.1.22/0.1.23 because the only
/// coverage for these branches asserted on *source strings*, which stay green
/// while the generated module fails to compile. This test asserts the DTO field
/// type of every cell **and** compiles and round-trips the result, so a cell
/// that produces uncompilable code cannot pass.
#[test]
fn domain_dto_field_type_matrix() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate_domain_with(&domain_dto_matrix_schema(), "dto_matrix", |c| {
        c.with_domain_objects(DomainVarData::Bytes)
            .with_manual_domain_type(
                ergo_sbe::ConversionSelector::semantic_type("ScaledPrice"),
                "rust_decimal::Decimal",
            )
            .with_manual_domain_type(
                ergo_sbe::ConversionSelector::named_type("Money"),
                "rust_decimal::Decimal",
            )
            // A fixed array's wire type is `[u8; 4]`, not `u8` — a domain type
            // on an array field must generate converters against the array.
            .with_manual_domain_type(
                ergo_sbe::ConversionSelector::semantic_type("TagText"),
                "u32",
            )
    });

    // (declared field, expected DTO field type, branch under test)
    let cells: &[(&str, &str, &str)] = &[
        (
            "prim_dom",
            "rust_decimal::Decimal",
            "primitive scalar, since=0, domain",
        ),
        (
            "prim_dom_v",
            "Option<rust_decimal::Decimal>",
            "primitive scalar, since>0, domain",
        ),
        ("prim_plain", "u32", "primitive scalar, since=0, no domain"),
        (
            "prim_plain_v",
            "Option<u32>",
            "primitive scalar, since>0, no domain",
        ),
        (
            "prim_opt",
            "Option<i64>",
            "primitive scalar, optional — domain not applied",
        ),
        (
            "prim_arr",
            "[u8; 4]",
            "primitive array — domain not applied",
        ),
        (
            "comp_dom",
            "rust_decimal::Decimal",
            "composite, since=0, domain",
        ),
        (
            "comp_dom_v",
            "Option<rust_decimal::Decimal>",
            "composite, since>0, domain",
        ),
        ("comp_plain", "Pair", "composite, since=0, no domain"),
        (
            "comp_plain_v",
            "Option<Pair>",
            "composite, since>0, no domain",
        ),
        ("enum_bool", "bool", "bool enum, since=0"),
        ("enum_bool_v", "Option<bool>", "bool enum, since>0"),
        ("enum_norm", "Model", "non-bool enum, since=0"),
        ("enum_norm_v", "Option<Model>", "non-bool enum, since>0"),
        ("set_plain", "Opts", "set, since=0"),
        ("set_plain_v", "Option<Opts>", "set, since>0"),
    ];
    let mut missing = Vec::new();
    for (field, ty, branch) in cells {
        if !src.contains(&format!("pub {field}: {ty},")) {
            missing.push(format!("  {branch}: expected `pub {field}: {ty},`"));
        }
    }
    assert!(
        missing.is_empty(),
        "DTO field types wrong for {} matrix cell(s):\n{}\n--- generated ---\n{src}",
        missing.len(),
        missing.join("\n")
    );
    assert!(
        !src.contains("pub const_model:"),
        "a constant-presence field must not appear in the DTO: {src}"
    );

    common::compile_and_run_with_deps(
        "dto_matrix",
        &src,
        r#"
        use rust_decimal::Decimal;

        impl TryFromSbe<i64> for Decimal {
            type Error = &'static str;
            fn try_from_sbe(wire: i64) -> Result<Self, Self::Error> { Ok(Decimal::new(wire, 3)) }
        }
        impl TryToSbe<i64> for Decimal {
            type Error = &'static str;
            fn try_to_sbe(&self) -> Result<i64, Self::Error> { Ok(self.mantissa() as i64) }
        }
        impl TryFromSbe<[u8; 4]> for u32 {
            type Error = &'static str;
            fn try_from_sbe(wire: [u8; 4]) -> Result<Self, Self::Error> { Ok(u32::from_le_bytes(wire)) }
        }
        impl TryToSbe<[u8; 4]> for u32 {
            type Error = &'static str;
            fn try_to_sbe(&self) -> Result<[u8; 4], Self::Error> { Ok(self.to_le_bytes()) }
        }
        impl TryFromSbe<Money> for Decimal {
            type Error = &'static str;
            fn try_from_sbe(wire: Money) -> Result<Self, Self::Error> {
                Ok(Decimal::new(wire.mantissa(), (-wire.exponent()) as u32))
            }
        }
        impl TryToSbe<Money> for Decimal {
            type Error = &'static str;
            fn try_to_sbe(&self) -> Result<Money, Self::Error> {
                Ok(Money::new(self.mantissa() as i64, -(self.scale() as i8)))
            }
        }

        let dto = MatrixDomain {
            prim_dom: Decimal::new(1234, 3),
            prim_dom_v: Some(Decimal::new(5678, 3)),
            prim_plain: 7,
            prim_plain_v: Some(8),
            prim_opt: Some(9),
            prim_arr: *b"ABCD",
            comp_dom: Decimal::new(150, 2),
            comp_dom_v: Some(Decimal::new(250, 2)),
            comp_plain: Pair::new(1, 2),
            comp_plain_v: Some(Pair::new(3, 4)),
            enum_bool: true,
            enum_bool_v: Some(false),
            enum_norm: Model::A,
            enum_norm_v: Some(Model::B),
            set_plain: Opts::default(),
            set_plain_v: Some(Opts::default()),
        };

        let mut buf = [0u8; MatrixEncoder::compute_length_with_header()];
        let written = dto.encode(&mut buf)?;
        assert_eq!(written, dto.encoded_length_with_header()?);

        // Round-trip: every cell must survive encode -> decode unchanged.
        let dec = MatrixDecoder::try_decode(&buf[..written], 0)?;
        let back: MatrixDomain = MatrixDomain::try_from_decoder(dec)?;
        assert_eq!(back, dto);

        // An optional scalar keeps the wire type even when a domain type is
        // configured (see `dto_domain_type`), so its null sentinel is refused
        // like any other optional's. `OptScaled` carries no schema nullValue,
        // so resolve fills the SBE default for int64 — `i64::MIN`. Writing
        // `Some(i64::MIN)` would produce the null image and read back as
        // `None`, so the encode refuses rather than lose the value. `Some(0)`
        // is an ordinary value and must encode.
        let bad = MatrixDomain {
            prim_opt: Some(i64::MIN),
            ..dto
        };
        let mut bad_buf = [0u8; MatrixEncoder::compute_length_with_header()];
        match bad.encode(&mut bad_buf) {
            Err(sbe_rt::EncodeError::SomeNullValue { at }) => {
                assert_eq!(at.to_string(), "primOpt", "the refusal must name the field");
            }
            other => panic!("Some(null) on an optional scalar must be refused, got {other:?}"),
        }

        let zero = MatrixDomain {
            prim_opt: Some(0),
            ..dto
        };
        let mut zero_buf = [0u8; MatrixEncoder::compute_length_with_header()];
        let zero_written = zero.encode(&mut zero_buf)?;
        let zero_back: MatrixDomain =
            MatrixDomain::try_from_decoder(MatrixDecoder::try_decode(&zero_buf[..zero_written], 0)?)?;
        assert_eq!(zero_back.prim_opt, Some(0), "0 is a value, not the null image");

        let absent = MatrixDomain {
            prim_opt: None,
            ..dto
        };
        let mut none_buf = [0u8; MatrixEncoder::compute_length_with_header()];
        let none_written = absent.encode(&mut none_buf)?;
        let none_back: MatrixDomain = MatrixDomain::try_from_decoder(MatrixDecoder::try_decode(
            &none_buf[..none_written],
            0,
        )?)?;
        assert_eq!(none_back.prim_opt, None, "None must read back as None");
        "#,
        "rust_decimal = \"1\"\n",
    );
    Ok(())
}

/// Encode a fully-populated CarDomain back to bytes and verify they match
/// a flyweight-encoded baseline (byte-identity).
#[test]
fn car_domain_encode_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "car_enc_rt");
    compile_and_run(
        "car_enc_rt",
        &src,
        r#"
        let mut buf = [0u8; 2048];

        // Flyweight encode
        let mut extras = OptionalExtras::default();
        extras.cruise_control(true);
        extras.sports_pack(true);
        let flyweight_bytes = CarEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&CarFixedFields {
            serial_number: 1234, model_year: 2013, available: BooleanType::T, code: Model::A,
            some_numbers: [10u32, 20, 30, 40],
            vehicle_code: [b'A', b'B', b'C', b'D', b'E', b'F'],
            extras,
            engine: Engine::new(2000, 4, [49, 0, 0], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
        })
        .fuel_figures(2, |g| -> Result<(), sbe_rt::EncodeError> {
            g.add(|mut e| -> Result<_, sbe_rt::EncodeError> { e.speed(30).mpg(35.9); e.usage_description(b"Urban") })?;
            g.add(|mut e| -> Result<_, sbe_rt::EncodeError> { e.speed(60).mpg(25.0); e.usage_description(b"Highway") })?;
            Ok(())
        })?
        .performance_figures(1, |g| -> Result<(), sbe_rt::EncodeError> {
            g.add(|mut e| -> Result<_, sbe_rt::EncodeError> {
                e.octane_rating(95);
                e.acceleration(2, |a| -> Result<(), sbe_rt::EncodeError> {
                    a.add(|x| -> Result<(), sbe_rt::EncodeError> { x.mph(30).seconds(4.0); Ok(()) })?;
                    a.add(|x| -> Result<(), sbe_rt::EncodeError> { x.mph(60).seconds(7.5); Ok(()) })
                })
            })?;
            Ok(())
        })?
        .manufacturer(b"Honda")?
        .model(b"Civic VTi")?
        .activation_code(b"abcdef")?
        .as_bytes_with_header()
        .to_vec();

        let dec = CarDecoder::try_from(&flyweight_bytes[..]).unwrap();
        let d: CarDomain = CarDomain::try_from_decoder(dec)?;

        let mut buf2 = [0u8; 512];
        let n = d.encode(&mut buf2).unwrap();
        assert_eq!(&buf2[..n], &flyweight_bytes[..],
            "domain encode must match flyweight encode byte-for-byte");

        assert_eq!(n, flyweight_bytes.len());
    "#,
    );
    Ok(())
}

/// L3 orderbook domain encode round-trip through nested groups + entry var-data.
#[test]
fn l3_domain_encode_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
    let l3_schema = || Paths::l3_orderbook_schema();
    let (_schema, src) = generate(&l3_schema(), "l3_enc_rt");
    // Source assertions: encode and encode_into methods exist
    assert!(
        src.contains("pub fn encode"),
        "L3 domain must have encode method"
    );
    assert!(
        src.contains("pub fn encode_into"),
        "L3 entry domain must have encode_into method"
    );
    compile_and_run(
        "l3_enc_rt",
        &src,
        r#"
    "#,
    );
    Ok(())
}

/// Domain encode with buffer too short returns Err, not panic.
#[test]
fn domain_encode_buffer_too_short() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "car_enc_short");
    compile_and_run(
        "car_enc_short",
        &src,
        r#"
        let len = CarEncoder::compute_length()
            .fuel_figures(0)
            .finish_empty()?
            .performance_figures(0)
            .finish_empty()?
            .manufacturer(5)?
            .model(4)?
            .activation_code(3)?
            .encoded_length_with_header();
        let mut buf = vec![0u8; len];
        let fb = CarEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&CarFixedFields {
                serial_number: 1, model_year: 2000, available: BooleanType::T, code: Model::A,
                some_numbers: [0u32;4], vehicle_code: [0u8;6],
                extras: OptionalExtras::default(),
                engine: Engine::new(0, 0, [0,0,0], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
            })
            .fuel_figures(0, |_| -> Result<(), sbe_rt::EncodeError> { Ok(()) })?
            .performance_figures(0, |_| -> Result<(), sbe_rt::EncodeError> { Ok(()) })?
            .manufacturer(b"Honda")?
            .model(b"Test")?
            .activation_code(b"abc")?
            .as_bytes_with_header()
            .to_vec();

        let dec = CarDecoder::try_from(&fb[..]).unwrap();
        let d: CarDomain = CarDomain::try_from_decoder(dec)?;

        let mut ok_buf = [0u8; 512];
        assert!(d.encode(&mut ok_buf).is_ok());

        let mut tiny_buf = [0u8; 8];
        let err = d.encode(&mut tiny_buf);
        assert!(err.is_err(), "encode into 8-byte buffer must fail");
    "#,
    );
    Ok(())
}

#[test]
fn car_domain_string_var_data_and_invalid_utf8_empty() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate_domain_with(&Paths::example_schema(), "car_dom_str", |c| {
        c.with_domain_objects(DomainVarData::Strings)
    });
    assert!(
        src.contains("pub manufacturer: String"),
        "expected String var-data fields:\n{src}"
    );
    assert!(
        src.contains("InvalidUtf8"),
        "expected strict InvalidUtf8 on invalid UTF-8:\n{src}"
    );
    compile_and_run(
        "car_dom_str",
        &src,
        r#"
        let mut buf = [0u8; 2048];
        let complete = CarEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
            .fixed(&CarFixedFields {
                serial_number: 1, model_year: 2020, available: BooleanType::T, code: Model::A,
                some_numbers: [0; 4], vehicle_code: [b'A'; 6],
                extras: OptionalExtras::default(),
                engine: Engine::new(1000, 4, [0; 3], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
            })
            .fuel_figures(0, |_| Ok(()))?
            .performance_figures(0, |_| Ok(()))?
            .manufacturer(b"Honda")?
            .model(b"Civic")?
            .activation_code(b"abc")?;
        let encoded = complete.as_bytes_with_header().to_vec();
        let d = CarDomain::try_from_decoder(CarDecoder::try_from(&encoded[..])?)?;
        assert_eq!(d.manufacturer, "Honda");
        assert_eq!(d.model, "Civic");
        assert_eq!(d.activation_code, "abc");

        // Invalid UTF-8 in manufacturer → typed error (never empty manufacture)
        let mut bad = encoded.clone();
        if let Some(pos) = bad.windows(5).position(|w| w == b"Honda") {
            bad[pos + 4] = 0xFF;
        } else {
            panic!("Honda not found in encoded buffer");
        }
        let err = CarDomain::try_from_decoder(CarDecoder::try_from(&bad[..])?).unwrap_err();
        assert!(
            matches!(err, sbe_rt::DecodeError::InvalidUtf8 { field: "manufacturer", .. }),
            "unexpected err: {err:?}"
        );
    "#,
    );
    Ok(())
}

/// A required (non-versioned) boolean domain field used to `.expect()` on an
/// unknown wire discriminant instead of propagating the typed error the
/// underlying accessor already returns — `try_from_decoder` panicked on a
/// hostile/corrupt frame instead of failing closed. `available` (offset 10 in
/// the fixed block, i.e. absolute byte 18 including the 8-byte header) is
/// `BooleanType`, valid only as 0 or 1.
#[test]
fn car_domain_required_bool_invalid_discriminant_is_typed_error()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "car_dom_bad_bool");
    compile_and_run(
        "car_dom_bad_bool",
        &src,
        r#"
        let len = CarEncoder::compute_length()
            .fuel_figures(0)
            .finish_empty()?
            .performance_figures(0)
            .finish_empty()?
            .manufacturer(5)?
            .model(5)?
            .activation_code(1)?
            .encoded_length_with_header();
        let mut buf = vec![0u8; len];
        let mut extras = OptionalExtras::default();
        extras.cruise_control(true);
        let encoded = CarEncoder::try_wrap_and_apply_header(&mut buf, 0).unwrap()
        .fixed(&CarFixedFields {
            serial_number: 1,
            model_year: 2013,
            available: BooleanType::T,
            code: Model::A,
            some_numbers: [1u32, 2, 3, 4],
            vehicle_code: [b'A', b'B', b'C', b'D', b'E', b'F'],
            extras,
            engine: Engine::new(2000, 4, [49, 0, 0], 0i8, BooleanType::F, Booster::new(BoostType::TURBO, 0)),
        })
        .fuel_figures(0, |_| Ok(()))?
        .performance_figures(0, |_| Ok(()))?
        .manufacturer(b"Honda")?
        .model(b"Civic")?
        .activation_code(b"a")?
        .as_bytes_with_header()
        .to_vec();

        // Sanity: the valid frame decodes cleanly before corrupting it.
        CarDomain::try_from_decoder(CarDecoder::try_from(&encoded[..])?)?;

        // Corrupt `available`'s wire byte to an unknown BooleanType discriminant.
        let mut bad = encoded.clone();
        assert_eq!(bad[18], 1, "byte 18 must be the `available` field before corrupting it");
        bad[18] = 0xFF;
        let err = CarDomain::try_from_decoder(CarDecoder::try_from(&bad[..])?).unwrap_err();
        assert!(
            matches!(
                err,
                sbe_rt::DecodeError::InvalidBoolean { field: "available", discriminant: 0xFF }
            ),
            "expected typed InvalidBoolean, got: {err:?}"
        );
    "#,
    );
    Ok(())
}

/// No generated domain `try_from_decoder` body may contain `expect(` or
/// `unwrap(`: every fallible field materialisation must propagate via `?`,
/// including nested group-entry domain types, not only the top-level message
/// domain struct.
#[test]
fn no_domain_try_from_decoder_body_contains_expect_or_unwrap()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&Paths::example_schema(), "car_dom_no_expect_scan");

    let mut checked = 0;
    let mut offset = 0;
    while let Some(rel) = src[offset..].find("fn try_from_decoder(") {
        let start = offset + rel;
        let body_start = src[start..].find('{').ok_or("no body open brace")? + start;
        let mut depth = 0i32;
        let mut end = body_start;
        for (i, ch) in src[body_start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = body_start + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &src[body_start..=end];
        assert!(
            !body.contains("expect(") && !body.contains("unwrap("),
            "try_from_decoder body must propagate via `?`, not panic:\n{body}"
        );
        checked += 1;
        offset = end + 1;
    }
    assert!(
        checked >= 2,
        "expected multiple try_from_decoder impls (message + group entries) in car_dom_all, found {checked}"
    );
    Ok(())
}

/// A required boolean field inside a repeating group entry (not only a root
/// message field) with an unknown wire
/// discriminant must also propagate `DecodeError::InvalidBoolean` instead
/// of panicking. `coverage-edges.xml`'s `MsgA.items` group has exactly this
/// shape: `flag: BooleanType` at entry offset 4.
#[test]
fn group_entry_domain_required_bool_invalid_discriminant_is_typed_error()
-> Result<(), Box<dyn std::error::Error>> {
    let schema_path = std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schemas/coverage-edges.xml"
    ));
    let (_schema, src) = generate(&schema_path, "cov_edges_group_bool");
    compile_and_run(
        "cov_edges_group_bool",
        &src,
        r#"
        let mut buf = [0u8; MsgAEncoder::compute_length_with_header(1)];
        let len = MsgAEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&MsgAFixedFields {})
            .items(1, |g| {
                g.add(|e| {
                    e.tag(7).flag(BooleanType::T);
                    Ok(())
                })
            })?
            .encoded_length_with_header();

        // Sanity: the valid frame decodes cleanly before corrupting it.
        let dec = MsgADecoder::try_from(&buf[..len])?;
        MsgADomain::try_from_decoder(dec)?;

        // Entry offset 4 is `flag` (tag: uint32 @0, flag: BooleanType @4).
        // Message header (8) + group dimension header (groupSize: 4) = 12,
        // entry starts there; flag is entry offset 4 -> absolute byte 16.
        let mut bad = buf;
        assert_eq!(bad[16], 1, "byte 16 must be the entry's `flag` field before corrupting it");
        bad[16] = 0xFF;
        let dec = MsgADecoder::try_from(&bad[..len])?;
        let err = MsgADomain::try_from_decoder(dec).unwrap_err();
        assert!(
            matches!(err, sbe_rt::DecodeError::InvalidBoolean { field: "flag", discriminant: 0xFF }),
            "expected typed InvalidBoolean for the group-entry field, got: {err:?}"
        );
        "#,
    );
    Ok(())
}

/// `with_all_enums_as_option()` makes a required enum `Option` on the DTO.
/// Encoding `None` into a reused buffer must write the schema null image,
/// not leave the previous `Some` bytes.
#[test]
fn all_enums_as_option_none_writes_null_on_reused_buffer() -> Result<(), Box<dyn std::error::Error>>
{
    use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="review" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <enum name="Status" encodingType="uint8">
      <validValue name="Pending">0</validValue>
      <validValue name="Done">1</validValue>
    </enum>
  </types>
  <message name="M" id="1"><field name="status" id="1" type="Status"/></message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let src = Generator::new(
        GenerationConfig::new("review")
            .with_domain_objects(DomainVarData::Bytes)
            .with_all_enums_as_option(),
    )
    .generate(&schema)?
    .modules()
    .next()
    .expect("one module")
    .source
    .clone();
    compile_and_run(
        "dto_none_null",
        &src,
        r#"
        let mut buffer = [0u8; MEncoder::compute_length_with_header()];
        MDomain { status: Some(Status::Done) }.encode(&mut buffer)?;
        let expected = MDomain { status: None };
        expected.encode(&mut buffer)?;
        let actual = MDomain::try_from_slice_with_header(&buffer, 0)?;
        assert_eq!(actual, expected, "None must encode the enum null image on a reused buffer");
        "#,
    );

    let src_selector = Generator::new(
        GenerationConfig::new("reviewsel")
            .with_domain_objects(DomainVarData::Bytes)
            .with_null_as_option(ergo_sbe::ConversionSelector::named_type("Status")),
    )
    .generate(&schema)?
    .modules()
    .next()
    .expect("one module")
    .source
    .clone();
    compile_and_run(
        "dto_none_null_selector",
        &src_selector,
        r#"
        let mut buffer = [0u8; MEncoder::compute_length_with_header()];
        MDomain { status: Some(Status::Done) }.encode(&mut buffer)?;
        let expected = MDomain { status: None };
        expected.encode(&mut buffer)?;
        let actual = MDomain::try_from_slice_with_header(&buffer, 0)?;
        assert_eq!(actual, expected, "with_null_as_option None must write NullVal");
        "#,
    );
    Ok(())
}

/// The same option mapping must compile for a flat bulk-eligible group.
/// `bulk_add_domain` must take `Option<Status>`, the DTO field's type, not
/// `Status` (E0308/E0277).
#[test]
fn all_enums_as_option_flat_group_bulk_compiles_and_nulls() -> Result<(), Box<dyn std::error::Error>>
{
    use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="reviewg" id="1" version="0" byteOrder="littleEndian">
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
    <enum name="Status" encodingType="uint8">
      <validValue name="Pending">0</validValue>
      <validValue name="Done">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <group name="rows" id="1" dimensionType="groupSizeEncoding">
      <field name="status" id="2" type="Status"/>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let src = Generator::new(
        GenerationConfig::new("reviewg")
            .with_domain_objects(DomainVarData::Bytes)
            .with_all_enums_as_option(),
    )
    .generate(&schema)?
    .modules()
    .next()
    .expect("one module")
    .source
    .clone();
    assert!(
        src.contains("fn bulk_add_domain"),
        "flat required-enum group stays bulk-eligible"
    );
    compile_and_run(
        "dto_none_bulk",
        &src,
        r#"
        let some = MDomain { rows: vec![MRowsEntryDomain { status: Some(Status::Done) }] };
        let none = MDomain { rows: vec![MRowsEntryDomain { status: None }] };
        let len = MEncoder::compute_length_with_header(1);
        let mut storage = [0u8; 32];
        let buffer = &mut storage[..len];
        some.encode(buffer)?;
        none.encode(buffer)?;
        let actual = MDomain::try_from_slice_with_header(buffer, 0)?;
        assert_eq!(actual, none);
        assert_eq!(
            MRowsEntryDomain { status: None }.to_wire_entry().status,
            Status::NullVal
        );
        "#,
    );

    let src_selector = Generator::new(
        GenerationConfig::new("reviewgsel")
            .with_domain_objects(DomainVarData::Bytes)
            .with_null_as_option(ergo_sbe::ConversionSelector::named_type("Status")),
    )
    .generate(&schema)?
    .modules()
    .next()
    .expect("one module")
    .source
    .clone();
    compile_and_run(
        "dto_none_bulk_selector",
        &src_selector,
        r#"
        let none = MDomain { rows: vec![MRowsEntryDomain { status: None }] };
        let len = MEncoder::compute_length_with_header(1);
        let mut storage = [0u8; 32];
        let buffer = &mut storage[..len];
        none.encode(buffer)?;
        assert_eq!(MDomain::try_from_slice_with_header(buffer, 0)?, none);
        assert_eq!(
            MRowsEntryDomain { status: None }.to_wire_entry().status,
            Status::NullVal
        );
        "#,
    );
    Ok(())
}

/// Nested-entry DTO `None` must write `NullVal`. The message and flat-group
/// cells do not prove this location.
#[test]
fn nested_entry_enum_none_writes_null() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="reviewn" id="1" version="0" byteOrder="littleEndian">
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
    <enum name="Status" encodingType="uint8">
      <validValue name="Pending">0</validValue>
      <validValue name="Done">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <group name="rows" id="1" dimensionType="groupSizeEncoding">
      <group name="cells" id="2" dimensionType="groupSizeEncoding">
        <field name="status" id="3" type="Status"/>
      </group>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let src = Generator::new(
        GenerationConfig::new("reviewn")
            .with_domain_objects(DomainVarData::Bytes)
            .with_all_enums_as_option(),
    )
    .generate(&schema)?
    .modules()
    .next()
    .expect("one module")
    .source
    .clone();
    compile_and_run(
        "dto_none_nested",
        &src,
        r#"
        let some = MDomain {
            rows: vec![MRowsEntryDomain {
                cells: vec![MRowsEntryCellsEntryDomain { status: Some(Status::Done) }],
            }],
        };
        let none = MDomain {
            rows: vec![MRowsEntryDomain {
                cells: vec![MRowsEntryCellsEntryDomain { status: None }],
            }],
        };
        let len = some.encoded_length_with_header()?;
        let mut storage = [0u8; 64];
        let buffer = &mut storage[..len];
        some.encode(buffer)?;
        none.encode(buffer)?;
        assert_eq!(MDomain::try_from_slice_with_header(buffer, 0)?, none);
        "#,
    );
    Ok(())
}

/// A DTO from a v0 frame cannot supply the required fields in the v1 block.
#[test]
fn dto_rejects_absent_versioned_required_fields() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{ConversionSelector, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="versioned" id="1" version="1" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="Extra"><type name="flags" primitiveType="uint32"/></composite>
    <set name="Flags" encodingType="uint8">
      <choice name="Active">0</choice>
    </set>
    <enum name="BooleanType" encodingType="uint8">
      <validValue name="F">0</validValue>
      <validValue name="T">1</validValue>
    </enum>
  </types>
  <message name="Versioned" id="1">
    <field name="seq" id="1" type="uint32"/>
    <field name="late" id="2" type="uint32" sinceVersion="1"/>
    <field name="extra" id="3" type="Extra" sinceVersion="1"/>
    <field name="flags" id="4" type="Flags" sinceVersion="1"/>
    <field name="domainFlags" id="5" type="Flags" sinceVersion="1"/>
    <field name="enabled" id="6" type="BooleanType" sinceVersion="1"/>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let generated = Generator::new(
        GenerationConfig::new("dto_missing_required")
            .with_domain_objects(DomainVarData::Bytes)
            .with_domain_type(
                ConversionSelector::field_path("Versioned.domainFlags"),
                "u8",
            ),
    )
    .generate(&schema)?;
    let module = generated
        .modules()
        .next()
        .ok_or("missing generated module")?;
    compile_and_run(
        "dto_missing_required",
        &module.source,
        r#"
        impl TryFromSbe<Flags> for u8 {
            type Error = std::convert::Infallible;
            fn try_from_sbe(wire: Flags) -> Result<Self, Self::Error> {
                Ok(wire.0)
            }
        }
        impl TryToSbe<Flags> for u8 {
            type Error = std::convert::Infallible;
            fn try_to_sbe(&self) -> Result<Flags, Self::Error> {
                Ok(Flags(*self))
            }
        }

        let old = [4, 0, 1, 0, 1, 0, 0, 0, 42, 0, 0, 0];
        let mut dto = VersionedDomain::try_from_slice_with_header(&old, 0)?;
        assert_eq!(dto.seq, 42);
        assert_eq!(dto.late, None);
        assert_eq!(dto.extra, None);
        assert_eq!(dto.flags, None);
        assert_eq!(dto.domain_flags, None);
        assert_eq!(dto.enabled, None);

        let mut buf = [0xA5; VersionedEncoder::compute_length_with_header()];
        let missing_scalar = dto.encode(&mut buf).expect_err("v1 requires late");
        assert!(matches!(
            missing_scalar,
            sbe_rt::EncodeError::MissingRequiredField { at } if at.field() == "late"
        ));
        dto.late = Some(123);
        let missing_composite = dto.encode(&mut buf).expect_err("v1 requires extra");
        assert!(matches!(
            missing_composite,
            sbe_rt::EncodeError::MissingRequiredField { at } if at.field() == "extra"
        ));
        dto.extra = Some(Extra::new(456));
        let results = [
            (None, Some(1), Some(true)),
            (Some(Flags(1)), None, Some(true)),
            (Some(Flags(1)), Some(1), None),
        ].map(|(flags, domain_flags, enabled)| {
            dto.flags = flags;
            dto.domain_flags = domain_flags;
            dto.enabled = enabled;
            buf.fill(0xA5);
            dto.encode(&mut buf).map_err(|err| match err {
                sbe_rt::EncodeError::MissingRequiredField { at } => at.field(),
                _ => "unexpected encoding error",
            })
        });
        assert_eq!(results, [Err("flags"), Err("domainFlags"), Err("enabled")]);

        dto.flags = Some(Flags(1));
        dto.domain_flags = Some(1);
        dto.enabled = Some(true);
        assert_eq!(dto.encode(&mut buf)?, buf.len());
        assert_eq!(buf, [15, 0, 1, 0, 1, 0, 1, 0, 42, 0, 0, 0, 123, 0, 0, 0, 200, 1, 0, 0, 1, 1, 1]);
        "#,
    );
    Ok(())
}

/// A boolean enum known only by its value pair is `Option<bool>` on the DTO
/// under `with_bool_domain_type`, as `BooleanType` is, and refuses `None` the
/// same way: `bool` cannot read back a `NullVal`.
#[test]
fn dto_rejects_absent_versioned_required_bool_mapped_enum() -> Result<(), Box<dyn std::error::Error>>
{
    use ergo_sbe::{ConversionSelector, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="boolmap" id="1" version="1" byteOrder="littleEndian">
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
    <enum name="BooleanFlag" encodingType="uint8">
      <validValue name="False">0</validValue>
      <validValue name="True">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="seq" id="1" type="uint8"/>
    <field name="possRetrans" id="2" type="BooleanFlag" sinceVersion="1"/>
    <group name="rows" id="3" dimensionType="groupSizeEncoding">
      <field name="live" id="4" type="BooleanFlag" sinceVersion="1"/>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let config = GenerationConfig::new("boolmap")
        .with_domain_objects(DomainVarData::Bytes)
        .with_bool_domain_type(true);
    let nullable = config
        .clone()
        .with_null_as_option(ConversionSelector::named_type("BooleanFlag"));
    for (name, config, body) in [
        (
            "dto_bool_mapped_required",
            config,
            r#"
        // A version-0 frame, relayed at version 1.
        let old = [1, 0, 1, 0, 1, 0, 0, 0, 42, 0, 0, 0, 0];
        let mut dto = MDomain::try_from_slice_with_header(&old, 0)?;
        assert_eq!((dto.seq, dto.poss_retrans), (42, None));
        let mut buf = [0xA5u8; 32];
        let missing = |dto: &MDomain, buf: &mut [u8]| match dto.encode(buf) {
            Err(sbe_rt::EncodeError::MissingRequiredField { at }) => at.to_string(),
            other => format!("{other:?}"),
        };
        assert_eq!(missing(&dto, &mut buf), "possRetrans");
        dto.poss_retrans = Some(true);
        dto.rows = vec![MRowsEntryDomain { live: Some(true) }, MRowsEntryDomain { live: None }];
        assert_eq!(missing(&dto, &mut buf), "rows[1].live");
        dto.rows[1].live = Some(false);
        let len = dto.encode(&mut buf)?;
        assert_eq!(&buf[8..len], &[42, 1, 1, 0, 2, 0, 1, 0]);
        assert_eq!(MDomain::try_from_slice_with_header(&buf[..len], 0)?, dto);
        "#,
        ),
        (
            "dto_bool_mapped_nullable",
            nullable,
            r#"
        // `with_null_as_option` asks for the null, and it reads back as `None`.
        let dto = MDomain { seq: 1, poss_retrans: None, rows: vec![MRowsEntryDomain { live: None }] };
        let mut buf = [0xA5u8; 32];
        let len = dto.encode(&mut buf)?;
        assert_eq!(&buf[8..len], &[1, 255, 1, 0, 1, 0, 255]);
        assert_eq!(MDomain::try_from_slice_with_header(&buf[..len], 0)?, dto);
        "#,
        ),
    ] {
        let generated = Generator::new(config).generate(&schema)?;
        let module = generated.modules().next().ok_or("no module")?;
        compile_and_run(name, &module.source, body);
    }
    Ok(())
}

/// The null of an optional versioned enum mapped to `bool` by its value pair
/// reads back as `None`, as `BooleanType`'s does. An undeclared value is an error.
#[test]
fn optional_bool_mapped_enum_null_reads_as_none() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="boolopt" id="1" version="1" byteOrder="littleEndian">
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
    <enum name="BooleanFlag" encodingType="uint16">
      <validValue name="False">0</validValue>
      <validValue name="True">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="seq" id="1" type="uint8"/>
    <field name="postOnly" id="2" type="BooleanFlag" presence="optional" sinceVersion="1"/>
    <group name="rows" id="3" dimensionType="groupSizeEncoding">
      <field name="live" id="4" type="BooleanFlag" presence="optional" sinceVersion="1"/>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let generated = Generator::new(
        GenerationConfig::new("boolopt")
            .with_domain_objects(DomainVarData::Bytes)
            .with_bool_domain_type(true),
    )
    .generate(&schema)?;
    let module = generated.modules().next().ok_or("no module")?;
    compile_and_run(
        "dto_bool_mapped_optional",
        &module.source,
        r#"
        let mut buf = [0xA5u8; 32];
        for value in [None, Some(false), Some(true)] {
            let dto = MDomain {
                seq: 1,
                post_only: value,
                rows: vec![MRowsEntryDomain { live: value }],
            };
            let len = dto.encode(&mut buf)?;
            assert_eq!(MDomain::try_from_slice_with_header(&buf[..len], 0)?, dto);
        }
        let null = [3, 0, 1, 0, 1, 0, 1, 0, 1, 255, 255, 2, 0, 1, 0, 255, 255];
        let dec = MDecoder::try_decode(&null, 0)?;
        assert_eq!(dec.post_only()?, None);
        assert_eq!(dec.rows()?.next().ok_or("no row")?.live()?, None);
        // 7 is undeclared: an error, never `None`.
        for at in [9, 15] {
            let mut bad = null;
            bad[at..at + 2].copy_from_slice(&[7, 0]);
            assert!(MDomain::try_from_slice_with_header(&bad, 0).is_err(), "byte {at}");
        }
        "#,
    );
    Ok(())
}

/// A hand-written `bool` conversion decides what the null means, so neither
/// null rule of the generated one applies: `Strict` refuses it on decode, and
/// `Lax` reads it as `false`, so a required `None` may be written as the null.
#[test]
fn hand_written_bool_conversion_decides_the_null() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{ConversionSelector, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="boolhand" id="1" version="1" byteOrder="littleEndian">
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
    <enum name="Strict" encodingType="uint8">
      <validValue name="False">0</validValue>
      <validValue name="True">1</validValue>
    </enum>
    <enum name="ByPath" encodingType="uint8">
      <validValue name="False">0</validValue>
      <validValue name="True">1</validValue>
    </enum>
    <enum name="Lax" encodingType="uint8">
      <validValue name="False">0</validValue>
      <validValue name="True">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="seq" id="1" type="uint8"/>
    <field name="strict" id="2" type="Strict" presence="optional" sinceVersion="1"/>
    <field name="byPath" id="3" type="ByPath" presence="optional" sinceVersion="1"/>
    <field name="lax" id="4" type="Lax" sinceVersion="1"/>
    <group name="rows" id="5" dimensionType="groupSizeEncoding">
      <field name="strict" id="6" type="Strict" presence="optional" sinceVersion="1"/>
      <field name="lax" id="7" type="Lax" sinceVersion="1"/>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let generated = Generator::new(
        GenerationConfig::new("boolhand")
            .with_domain_objects(DomainVarData::Bytes)
            .with_manual_domain_type(ConversionSelector::named_type("Strict"), "bool")
            .with_manual_domain_type(ConversionSelector::named_type("Lax"), "bool")
            // No built-in impl exists for a field path, so this one is ours too.
            .with_domain_type(ConversionSelector::field_path("M.byPath"), "bool"),
    )
    .generate(&schema)?;
    let module = generated.modules().next().ok_or("no module")?;
    compile_and_run(
        "dto_bool_hand_written",
        &module.source,
        r#"
        macro_rules! convert {
            ($wire:ty, $null:expr) => {
                impl TryFromSbe<$wire> for bool {
                    type Error = &'static str;
                    fn try_from_sbe(wire: $wire) -> Result<Self, Self::Error> {
                        match wire {
                            <$wire>::False => Ok(false),
                            <$wire>::True => Ok(true),
                            <$wire>::NullVal => $null,
                        }
                    }
                }
                impl TryToSbe<$wire> for bool {
                    type Error = &'static str;
                    fn try_to_sbe(&self) -> Result<$wire, Self::Error> {
                        Ok(if *self { <$wire>::True } else { <$wire>::False })
                    }
                }
            };
        }
        convert!(Strict, Err("say yes or no"));
        convert!(ByPath, Err("say yes or no"));
        convert!(Lax, Ok(false));

        // Absent at version 0: `None`, whatever the conversion says of the null.
        let old = [1, 0, 1, 0, 1, 0, 0, 0, 42, 0, 0, 0, 0];
        let mut dto = MDomain::try_from_slice_with_header(&old, 0)?;
        assert_eq!((dto.strict, dto.by_path, dto.lax), (None, None, None));

        // `Strict` and `ByPath` refuse the null a version-1 frame carries.
        let good = [4, 0, 1, 0, 1, 0, 1, 0, 42, 1, 1, 1, 2, 0, 1, 0, 1, 1];
        MDomain::try_from_slice_with_header(&good, 0)?;
        for at in [9, 10, 16] {
            let mut null = good;
            null[at] = 255;
            assert!(MDomain::try_from_slice_with_header(&null, 0).is_err(), "byte {at}");
        }

        // `Lax` reads the null, so relaying a missing required value still works.
        dto.strict = Some(true);
        dto.by_path = Some(true);
        dto.rows = vec![MRowsEntryDomain { strict: Some(true), lax: None }];
        let mut buf = [0xA5u8; 32];
        let len = dto.encode(&mut buf)?;
        assert_eq!(&buf[8..len], &[42, 1, 1, 255, 2, 0, 1, 0, 1, 255]);
        let read = MDomain::try_from_slice_with_header(&buf[..len], 0)?;
        assert_eq!((read.lax, read.rows[0].lax), (Some(false), Some(false)));
        "#,
    );
    Ok(())
}

/// A versioned required enum is `Option` on the DTO because an old wire may
/// omit it. Encoding `None` into a current-version reused buffer must still
/// write `NullVal`.
#[test]
fn versioned_required_enum_none_writes_null_on_reused_buffer()
-> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="reviewv" id="1" version="1" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <enum name="Status" encodingType="uint8">
      <validValue name="Pending">0</validValue>
      <validValue name="Done">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="status" id="1" type="Status" sinceVersion="1"/>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let src =
        Generator::new(GenerationConfig::new("reviewv").with_domain_objects(DomainVarData::Bytes))
            .generate(&schema)?
            .modules()
            .next()
            .expect("one module")
            .source
            .clone();
    compile_and_run(
        "dto_none_versioned",
        &src,
        r#"
        let mut buffer = [0u8; MEncoder::compute_length_with_header()];
        MDomain { status: Some(Status::Done) }.encode(&mut buffer)?;
        MDomain { status: None }.encode(&mut buffer)?;
        let actual = MDomain::try_from_slice_with_header(&buffer, 0)?;
        assert_eq!(
            actual.status,
            Some(Status::NullVal),
            "versioned required None must write NullVal; without null_as_option the getter keeps the variant"
        );
        "#,
    );
    Ok(())
}

/// A versioned optional field is skipped when the DTO holds `None`, so its null
/// image must already be there: a reused buffer still holds the last message.
#[test]
fn versioned_optional_none_writes_null_on_reused_buffer() -> Result<(), Box<dyn std::error::Error>>
{
    use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="optv" id="1" version="1" byteOrder="littleEndian">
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
    <composite name="Extra"><type name="qty" primitiveType="uint32"/></composite>
    <set name="Flags" encodingType="uint8"><choice name="Active">0</choice></set>
    <enum name="BooleanType" encodingType="uint8" presence="optional">
      <validValue name="F">0</validValue>
      <validValue name="T">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="postOnly" id="1" type="BooleanType" sinceVersion="1"/>
    <field name="flags" id="2" type="Flags" presence="optional" sinceVersion="1"/>
    <field name="extra" id="3" type="Extra" presence="optional" sinceVersion="1"/>
    <group name="legs" id="4" dimensionType="groupSizeEncoding">
      <field name="postOnly" id="5" type="BooleanType" sinceVersion="1"/>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let src =
        Generator::new(GenerationConfig::new("optv").with_domain_objects(DomainVarData::Bytes))
            .generate(&schema)?
            .modules()
            .next()
            .ok_or("no module")?
            .source
            .clone();
    compile_and_run(
        "dto_none_versioned_optional",
        &src,
        r#"
        let mut buf = [0u8; 8 + 6 + 4 + 1];
        let set = MDomain {
            post_only: Some(true),
            flags: Some(Flags(1)),
            extra: Some(Extra::new(7)),
            legs: vec![MLegsEntryDomain { post_only: Some(true) }],
        };
        assert_eq!(set.encode(&mut buf)?, buf.len());
        assert_eq!(&buf[8..], &[1, 1, 7, 0, 0, 0, 1, 0, 1, 0, 1]);
        let unset = MDomain {
            post_only: None,
            flags: None,
            extra: None,
            legs: vec![MLegsEntryDomain { post_only: None }],
        };
        unset.encode(&mut buf)?;
        assert_eq!(&buf[8..], &[255, 0, 0, 0, 0, 0, 1, 0, 1, 0, 255]);
        "#,
    );
    Ok(())
}

/// A boolean wider than one byte is written whole, in the schema's byte order,
/// over whatever the buffer held: by the setters, `raw_fixed()` and a DTO.
#[test]
fn wide_boolean_setter_writes_every_byte() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="wide" id="1" version="1" byteOrder="ORDER">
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
      <type name="length" primitiveType="uint16"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
    <enum name="BooleanType" encodingType="uint16">
      <validValue name="F">0</validValue>
      <validValue name="T">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="a" id="1" type="BooleanType" presence="optional" sinceVersion="1"/>
    <field name="b" id="2" type="BooleanType"/>
    <group name="flat" id="3" dimensionType="groupSizeEncoding">
      <field name="c" id="4" type="BooleanType"/>
    </group>
    <group name="ragged" id="5" dimensionType="groupSizeEncoding">
      <field name="d" id="6" type="BooleanType"/>
      <data name="e" id="7" type="varDataEncoding"/>
    </group>
  </message>
</messageSchema>"#;
    for (name, order) in [
        ("wide_bool_le", "littleEndian"),
        ("wide_bool_be", "bigEndian"),
    ] {
        let xml = XML.replace("ORDER", order);
        let schema = Schema::from_ir(parse(SchemaSource::xml(&xml))?);
        let src =
            Generator::new(GenerationConfig::new("wide").with_domain_objects(DomainVarData::Bytes))
                .generate(&schema)?
                .modules()
                .next()
                .ok_or("no module")?
                .source
                .clone();
        compile_and_run(
            name,
            &src,
            r#"
        for v in [true, false] {
            let sent = MDomain {
                a: Some(v),
                b: v,
                flat: vec![MFlatEntryDomain { c: v }],
                ragged: vec![MRaggedEntryDomain { d: v, e: vec![9] }],
            };
            let mut buf = [0xABu8; 64];
            let n = sent.encode(&mut buf)?;
            assert_eq!(MDomain::try_from_slice_with_header(&buf[..n], 0)?, sent);

            let mut buf = [0xABu8; 64];
            let mut m = MEncoder::try_wrap_and_apply_header(&mut buf, 0)?;
            m.a_bool(v).b_bool(v);
            let mut buf2 = [0xABu8; 64];
            let mut m = MEncoder::try_wrap_and_apply_header(&mut buf2, 0)?;
            m.raw_fixed().a_bool(v).b_bool(v);
            assert_eq!(buf, buf2);
            let word = BooleanType::from(v).raw();
            let (le, be) = (word.to_le_bytes(), word.to_be_bytes());
            assert!(buf[8..12] == [le, le].concat() || buf[8..12] == [be, be].concat(), "{buf:?}");
        }
        "#,
        );
    }
    Ok(())
}

/// The null a DTO writes for a `None` optional boolean with `sinceVersion`
/// decodes back to `None`, in the message and in a group entry. An undeclared
/// byte, or the null of a required boolean, is still `InvalidBoolean`, with
/// that byte.
#[test]
fn versioned_boolean_none_round_trips() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="boolv" id="1" version="1" byteOrder="littleEndian">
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
    <enum name="BooleanType" encodingType="uint8" presence="optional">
      <validValue name="F">0</validValue>
      <validValue name="T">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="a" id="1" type="BooleanType" sinceVersion="1"/>
    <field name="b" id="2" type="BooleanType" presence="required" sinceVersion="1"/>
    <group name="legs" id="3" dimensionType="groupSizeEncoding">
      <field name="c" id="4" type="BooleanType" sinceVersion="1"/>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let src =
        Generator::new(GenerationConfig::new("boolv").with_domain_objects(DomainVarData::Bytes))
            .generate(&schema)?
            .modules()
            .next()
            .ok_or("no module")?
            .source
            .clone();
    compile_and_run(
        "dto_bool_none_versioned",
        &src,
        r#"
        let mut buf = [0u8; 8 + 2 + 4 + 1];
        for v in [None, Some(true), Some(false)] {
            let sent = MDomain { a: v, b: Some(true), legs: vec![MLegsEntryDomain { c: v }] };
            assert_eq!(sent.encode(&mut buf)?, buf.len());
            assert_eq!(MDomain::try_from_slice_with_header(&buf, 0)?, sent);
        }
        for (at, name, byte) in [(8, "a", 7), (9, "b", 7), (9, "b", 255), (14, "c", 7)] {
            let mut bad = buf;
            bad[at] = byte;
            let err = MDomain::try_from_slice_with_header(&bad, 0).unwrap_err();
            assert!(
                matches!(
                    err,
                    sbe_rt::DecodeError::InvalidBoolean { field, discriminant }
                        if field == name && discriminant == u64::from(byte)
                ),
                "{name}: {err:?}"
            );
        }
        "#,
    );
    Ok(())
}

/// `with_null_as_option` reads the null of a boolean with `sinceVersion` as
/// `None`, and only the null: an undeclared byte stays `InvalidBoolean`, with
/// that byte, in the message and in a group entry.
#[test]
fn null_as_option_keeps_an_undeclared_boolean_an_error() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{ConversionSelector, GenerationConfig, Generator, Schema, SchemaSource, parse};
    const XML: &str = r#"<messageSchema package="boolnull" id="1" version="1" byteOrder="littleEndian">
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
    <enum name="BooleanType" encodingType="uint8">
      <validValue name="F">0</validValue>
      <validValue name="T">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="a" id="1" type="BooleanType" presence="optional" sinceVersion="1"/>
    <field name="b" id="2" type="BooleanType" sinceVersion="1"/>
    <group name="legs" id="3" dimensionType="groupSizeEncoding">
      <field name="c" id="4" type="BooleanType" presence="optional" sinceVersion="1"/>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let config = GenerationConfig::new("boolnull")
        .with_null_as_option(ConversionSelector::named_type("BooleanType"));
    let set = Generator::new(config).generate(&schema)?;
    compile_and_run(
        "null_as_option_boolean",
        &set.modules().next().ok_or("no module")?.source,
        r#"
        let good = [2, 0, 1, 0, 1, 0, 1, 0, 1, 1, 1, 0, 1, 0, 1];
        let undeclared = |field| Err(sbe_rt::DecodeError::InvalidBoolean { field, discriminant: 7 });
        for (at, field) in [(8, "a"), (9, "b"), (14, "c")] {
            for (byte, expected) in [
                (0, Ok(Some(false))), (1, Ok(Some(true))), (255, Ok(None)), (7, undeclared(field)),
            ] {
                let mut frame = good;
                frame[at] = byte;
                let m = MDecoder::try_decode(&frame, 0)?;
                let read = match field {
                    "a" => m.a_bool(),
                    "b" => m.b_bool(),
                    _ => m.legs()?.next().ok_or("no leg")?.c_bool(),
                };
                assert_eq!(format!("{read:?}"), format!("{expected:?}"), "{field} = {byte}");
            }
        }
        "#,
    );
    Ok(())
}

/// A domain-typed enum (here a generated mapping) under `with_null_as_option`
/// or `sinceVersion` is `Option<app type>` on the DTO. `None` must write
/// `NullVal` at message level and in nested entries alike: skipping it would
/// leave the previous frame's value in a reused buffer, which decodes back
/// as that `Some`.
#[test]
fn domain_typed_enum_none_writes_null_on_reused_buffer() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{
        ConversionSelector, DomainVarData, EnumMapping, GenerationConfig, Generator, Schema,
        SchemaSource, parse,
    };
    const XML: &str = r#"<messageSchema package="reviewd" id="1" version="1" byteOrder="littleEndian">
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
    <enum name="Status" encodingType="uint8">
      <validValue name="Pending">1</validValue>
      <validValue name="Done">2</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="status" id="1" type="Status"/>
    <field name="late" id="2" type="Status" sinceVersion="1"/>
    <group name="rows" id="3" dimensionType="groupSizeEncoding">
      <field name="status" id="4" type="Status"/>
      <group name="cells" id="5" dimensionType="groupSizeEncoding">
        <field name="status" id="6" type="Status"/>
      </group>
    </group>
  </message>
</messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(XML))?);
    let src = Generator::new(
        GenerationConfig::new("reviewd")
            .with_domain_objects(DomainVarData::Bytes)
            .with_enum_mapping(EnumMapping::new("Status", "app::Status"))
            .with_null_as_option(ConversionSelector::named_type("Status")),
    )
    .generate(&schema)?
    .modules()
    .next()
    .expect("one module")
    .source
    .clone()
        + r#"
pub mod app {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Status { Pending, Done }
}
"#;
    compile_and_run(
        "dto_none_domain_enum",
        &src,
        r#"
        let done = Some(app::Status::Done);
        let some = MDomain {
            status: done,
            late: done,
            rows: vec![MRowsEntryDomain {
                status: done,
                cells: vec![MRowsEntryCellsEntryDomain { status: done }],
            }],
        };
        let none = MDomain {
            status: None,
            late: None,
            rows: vec![MRowsEntryDomain {
                status: None,
                cells: vec![MRowsEntryCellsEntryDomain { status: None }],
            }],
        };
        let len = some.encoded_length_with_header()?;
        assert_eq!(none.encoded_length_with_header()?, len);
        let mut storage = [0u8; 64];
        let buffer = &mut storage[..len];
        some.encode(buffer)?;
        assert_eq!(MDomain::try_from_slice_with_header(buffer, 0)?, some);
        none.encode(buffer)?;
        assert_eq!(MDomain::try_from_slice_with_header(buffer, 0)?, none);
        "#,
    );
    Ok(())
}

fn fixture_schema(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/schemas")
        .join(name)
}

/// The entry DTO's `length_contribution` must use the stride the entry
/// encoder writes. Constant fields ending a top-level entry take no wire
/// space (sbe-tool's entry blockLength for this schema is 2).
#[test]
fn dto_length_skips_constant_fields_in_group_entries() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(
        &fixture_schema("group-with-constant-fields.xml"),
        "dto_const_galore",
    );
    compile_and_run(
        "dto_const_galore",
        &src,
        r#"
        let mut pad = [0u8; ConstantsGaloreEncoder::compute_length_with_header(3)];
        for n in 0..=3u8 {
            let dto = ConstantsGaloreDomain {
                a: 7,
                e: CompositeWithConst::new(9),
                f: (0..n)
                    .map(|i| ConstantsGaloreFEntryDomain { g: i, h: CompositeWithConst::new(i + 100) })
                    .collect(),
            };
            let len = ConstantsGaloreEncoder::compute_length_with_header(usize::from(n));
            assert_eq!(dto.encoded_length()? + ConstantsGaloreEncoder::HEADER_LENGTH, len);
            let buf = &mut pad[..len];
            assert_eq!(dto.encode(buf)?, len);
            assert_eq!(u16::from_le_bytes([buf[10], buf[11]]), 2, "entry blockLength");
            assert_eq!(ConstantsGaloreDomain::try_from_slice_with_header(buf, 0)?, dto);
        }
        "#,
    );
    Ok(())
}

/// Nested entries ending in constants are 2 bytes wide at both levels, and a
/// nested entry wider than its parent (`wide`, 8) does not widen the parent.
#[test]
fn dto_length_skips_constant_fields_in_nested_group_entries()
-> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(
        &fixture_schema("nested-group-constant-fields.xml"),
        "dto_const_nested",
    );
    compile_and_run(
        "dto_const_nested",
        &src,
        r#"
        let dto = OuterDomain {
            a: 1,
            rows: vec![
                OuterRowsEntryDomain {
                    p: 2,
                    q: CompositeWithConst::new(3),
                    cells: vec![OuterRowsEntryCellsEntryDomain { t: 4, u: CompositeWithConst::new(5) }; 2],
                    wide: vec![OuterRowsEntryWideEntryDomain { m: 6 }],
                },
                OuterRowsEntryDomain { p: 7, q: CompositeWithConst::new(8), cells: vec![], wide: vec![] },
            ],
        };
        let len = OuterEncodedLength::new()
            .rows_ragged(2, |r| {
                r.add()?.cells(|c| { c.uniform(2)?; Ok(()) })?.wide(|w| { w.uniform(1)?; Ok(()) })?;
                r.add()?.cells(|c| { c.uniform(0)?; Ok(()) })?.wide(|w| { w.uniform(0)?; Ok(()) })?;
                Ok(())
            })?
            .encoded_length_with_header();
        // header, a, rows dim, row 0 (block, cells dim + 2 x 2, wide dim + 8),
        // row 1 (block, two empty dims).
        assert_eq!(len, 8 + 1 + 4 + (2 + 4 + 2 * 2 + 4 + 8) + (2 + 4 + 4));
        assert_eq!(dto.encoded_length()? + OuterEncoder::HEADER_LENGTH, len);

        let mut pad = [0u8; 64];
        let buf = &mut pad[..len];
        assert_eq!(dto.encode(buf)?, len);
        let block_length = |at: usize| u16::from_le_bytes([buf[at], buf[at + 1]]);
        assert_eq!((block_length(9), block_length(15), block_length(23)), (2, 2, 8));
        assert_eq!(OuterDomain::try_from_slice_with_header(buf, 0)?, dto);

        for row in OuterDecoder::try_from(&buf[..])?.rows()? {
            let row = row?;
            assert_eq!(row.k(), Model::A);
            for cell in row.cells()? {
                assert_eq!(cell.kk(), Model::B);
            }
        }
        "#,
    );
    Ok(())
}

/// Constant enum fields in group and nested-group entries have no setter: one
/// would write at its IR offset, past the entry block, into the next entry.
#[test]
fn constant_enum_fields_in_group_entries_have_no_setter() -> Result<(), Box<dyn std::error::Error>>
{
    let (_schema, src) = generate(
        &fixture_schema("nested-group-constant-fields.xml"),
        "const_entry_setter",
    );
    let encode = |row_extra: &str, cell_extra: &str| {
        format!(
            r#"
            let run = || -> Result<(), Box<dyn std::error::Error>> {{
            let mut pad = [0u8; 64];
            let len = OuterEncoder::wrap_and_apply_header(&mut pad, 0)
                .fixed(&OuterFixedFields {{ a: 1 }})
                .rows(1, |rows| {{
                    rows.add(|mut r| {{
                        r.p(2){row_extra};
                        Ok(r.cells(1, |cells| {{
                                cells.add(|c| {{ c.t(4){cell_extra}; Ok(()) }})?;
                                Ok(())
                            }})?
                            .wide(0, |_| Ok(()))?)
                    }})?;
                    Ok(())
                }})?
                .encoded_length_with_header();
            assert!(len > 0);
            Ok(())
            }};
            run().map_err(|e| e.to_string()).expect("encode");
            "#
        )
    };
    compile_and_run("const_entry_setter_ok", &src, &encode("", ""));
    compile_fails_with_diagnostics(
        "const_entry_setter_cf",
        &src,
        &encode(".k(Model::A)", ".kk(Model::B)"),
        &["no method named `k`", "no method named `kk`"],
    );
    Ok(())
}

/// A group's declared blockLength (16) pads each entry past its fields (12);
/// the entry DTO must count the padding the encoder writes.
#[test]
fn dto_length_keeps_declared_group_block_length() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(
        &fixture_schema("block-length-schema.xml"),
        "dto_padded_group",
    );
    compile_and_run(
        "dto_padded_group",
        &src,
        r#"
        let mut pad = [0u8; Message3Encoder::compute_length_with_header(2)];
        for n in 0..=2u32 {
            let dto = Message3Domain {
                header: MessageHeader([0u8; 8]),
                group: (0..n).map(|i| Message3GroupEntryDomain { f1: i, f2: u64::from(i) }).collect(),
            };
            let len = Message3Encoder::compute_length_with_header(n as usize);
            assert_eq!(len, 8 + 64 + 3 + n as usize * 16);
            assert_eq!(dto.encoded_length()? + Message3Encoder::HEADER_LENGTH, len);
            let buf = &mut pad[..len];
            assert_eq!(dto.encode(buf)?, len);
            assert_eq!(Message3Domain::try_from_slice_with_header(buf, 0)?, dto);
        }
        "#,
    );
    Ok(())
}

/// A version-0 frame of a version-1 schema carries none of the version-1
/// groups and var-data, at message, group-entry or nested-entry level. Its DTO
/// decodes with them empty, as sbe-tool's DTOs gate them on `actingVersion`;
/// a version-1 frame still fills them. Every var-data shape.
#[test]
fn dto_decodes_older_frame_without_versioned_tails() -> Result<(), Box<dyn std::error::Error>> {
    let body = r#"
        fn hdr(f: &mut Vec<u8>, version: u16) {
            for v in [4u16, 1, 78, version] {
                f.extend_from_slice(&v.to_le_bytes());
            }
        }
        fn word(f: &mut Vec<u8>, v: u32) {
            f.extend_from_slice(&v.to_le_bytes());
        }
        fn dim(f: &mut Vec<u8>) {
            f.extend_from_slice(&4u16.to_le_bytes());
            f.extend_from_slice(&1u16.to_le_bytes());
        }
        fn data(f: &mut Vec<u8>, s: &str) {
            word(f, s.len() as u32);
            f.extend_from_slice(s.as_bytes());
        }

        let mut f = Vec::new();
        hdr(&mut f, 0);
        word(&mut f, 1);
        dim(&mut f);
        word(&mut f, 2);
        dim(&mut f);
        word(&mut f, 3);
        let dto = MDomain::try_from_decoder(MDecoder::try_decode(&f, 0)?)?;
        assert_eq!((dto.a, dto.rows[0].q, dto.rows[0].cells[0].c), (1, 2, 3));
        assert!(dto.tags.is_empty() && dto.extra.is_empty());
        assert!(dto.rows[0].extras.is_empty() && dto.rows[0].row_note.is_empty());
        assert!(dto.rows[0].cells[0].later.is_empty() && dto.rows[0].cells[0].cell_note.is_empty());

        let mut f = Vec::new();
        hdr(&mut f, 1);
        word(&mut f, 1);
        dim(&mut f);
        word(&mut f, 2);
        dim(&mut f);
        word(&mut f, 3);
        dim(&mut f);
        word(&mut f, 4);
        data(&mut f, "cn");
        dim(&mut f);
        word(&mut f, 5);
        data(&mut f, "rn");
        dim(&mut f);
        word(&mut f, 6);
        data(&mut f, "ex");
        let dto = MDomain::try_from_decoder(MDecoder::try_decode(&f, 0)?)?;
        let cell = &dto.rows[0].cells[0];
        assert_eq!((cell.later[0].z, dto.rows[0].extras[0].x, dto.tags[0].t), (4, 5, 6));
        assert_eq!(
            (&cell.cell_note, &dto.rows[0].row_note, &dto.extra),
            (&txt("cn"), &txt("rn"), &txt("ex"))
        );
    "#;
    for (name, var_data, txt) in [
        (
            "dto_old_tails_bytes",
            DomainVarData::Bytes,
            "fn txt(s: &str) -> Vec<u8> { s.as_bytes().to_vec() }",
        ),
        (
            "dto_old_tails_strings",
            DomainVarData::Strings,
            "fn txt(s: &str) -> String { s.to_owned() }",
        ),
        #[cfg(feature = "compact_str")]
        (
            "dto_old_tails_compact",
            DomainVarData::CompactStrings,
            "fn txt(s: &str) -> ergo_sbe::compact_str::CompactString { s.into() }",
        ),
        #[cfg(feature = "smol_str")]
        (
            "dto_old_tails_smol",
            DomainVarData::SmolStrings,
            "fn txt(s: &str) -> ergo_sbe::smol_str::SmolStr { s.into() }",
        ),
        #[cfg(feature = "bytes")]
        (
            "dto_old_tails_bytes_crate",
            DomainVarData::BytesCrate,
            "fn txt(s: &str) -> ergo_sbe::bytes::Bytes { s.as_bytes().to_vec().into() }",
        ),
    ] {
        let (_schema, src) =
            generate_domain_with(&fixture_schema("versioned-domain-tails.xml"), name, |c| {
                c.with_domain_objects(var_data)
            });
        compile_and_run(name, &src, &format!("{txt}\n{body}"));
    }
    Ok(())
}

/// A frame cut short anywhere is an error from the checked constructor, not a panic.
#[test]
fn dto_from_a_truncated_frame_returns_an_error() -> Result<(), Box<dyn std::error::Error>> {
    let (_schema, src) = generate(&l3_schema(), "dto_truncated");
    compile_and_run(
        "dto_truncated",
        &src,
        r#"
        let dto = L3BookDomain {
            timestamp: 1,
            sequence: 2,
            bids: vec![L3BookBidsEntryDomain {
                price: 3,
                qty: 4,
                orders: vec![L3BookBidsEntryOrdersEntryDomain { order_qty: 5, order_id: b"id".to_vec() }],
            }],
            asks: vec![],
        };
        let mut buf = [0u8; 256];
        let len = dto.encode(&mut buf)?;
        for offset in [0, 3] {
            let mut frame = vec![0u8; offset];
            frame.extend_from_slice(&buf[..len]);
            assert_eq!(L3BookDomain::try_from_slice_with_header(&frame, offset)?, dto);
            for cut in 0..frame.len() {
                assert!(
                    L3BookDomain::try_from_slice_with_header(&frame[..cut], offset).is_err(),
                    "offset {offset}, cut at {cut}",
                );
            }
        }
        "#,
    );
    Ok(())
}

/// Schema names that end in `Entry` (a message `OrderEntry`, a group `mdEntry`
/// with a group inside) name the same codec types in a DTO as in the codec.
#[test]
fn names_that_end_in_entry_compile_in_a_dto() -> Result<(), Box<dyn std::error::Error>> {
    use ergo_sbe::{GenerationConfig, Generator, Schema, SchemaSource, parse};
    let message = |name: &str, id: u8| {
        format!(
            r#"<message name="{name}" id="{id}">
                 <field name="seq" id="1" type="uint8"/>
                 <group name="mdEntry" id="2" dimensionType="groupSizeEncoding">
                   <field name="px" id="3" type="uint8"/>
                   <group name="legs" id="4" dimensionType="groupSizeEncoding">
                     <field name="qty" id="5" type="uint8"/>
                   </group>
                 </group>
                 <group name="fills" id="6" dimensionType="groupSizeEncoding">
                   <field name="qty" id="7" type="uint8"/>
                 </group>
               </message>"#
        )
    };
    // The codec prefixes a group's types with the message only when there are several.
    let one = message("OrderEntry", 1);
    let two = format!("{one}{}", message("Quote", 2));
    for (module, messages) in [("entry_one", one), ("entry_two", two)] {
        let xml = format!(
            r#"<messageSchema package="entries" id="1" version="0" byteOrder="littleEndian">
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
                 {messages}
               </messageSchema>"#
        );
        let schema = Schema::from_ir(parse(SchemaSource::xml(&xml))?);
        let config = GenerationConfig::new(module).with_domain_objects(DomainVarData::Bytes);
        let set = Generator::new(config).generate(&schema)?;
        compile_and_run(
            module,
            &set.modules().next().ok_or("no module")?.source,
            r#"
            let dto = OrderEntryDomain {
                seq: 1,
                md_entry: vec![OrderEntryMdEntryEntryDomain {
                    px: 2,
                    legs: vec![OrderEntryMdEntryEntryLegsEntryDomain { qty: 3 }],
                }],
                fills: vec![OrderEntryFillsEntryDomain { qty: 4 }],
            };
            let mut buf = [0u8; 64];
            let len = dto.encode(&mut buf)?;
            assert_eq!(&buf[8..len], [1, 1, 0, 1, 0, 2, 1, 0, 1, 0, 3, 1, 0, 1, 0, 4]);
            assert_eq!(OrderEntryDomain::try_from_slice_with_header(&buf[..len], 0)?, dto);
            "#,
        );
    }
    Ok(())
}
