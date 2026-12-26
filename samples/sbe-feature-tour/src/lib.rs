//! ErgoSBE feature tour: live demos of generated APIs.
//!
//! Schema: [`schemas/feature-tour.xml`](../schemas/feature-tour.xml)  
//! Generated codecs: `src/generated/feature_tour.rs` after `cargo build`
//! (gitignored; open that path for go-to-definition or browsing).
//!
//! # Features covered
//!
//! | Demo | Feature |
//! |------|---------|
//! | [`demo_fixed_heartbeat`] | Fixed message + `compute_length_with_header()` |
//! | [`demo_car_size_and_encode`] | Staged `CarEncodedLength` + exact buffer encode |
//! | [`demo_car_decode_stages`] | Staged decoder lane (`into_*` iterators → var-data) |
//! | [`demo_car_ordered_lane`] | Ordered lane: one callback per tail, with `EntryInfo` |
//! | [`demo_car_visit_entries`] | Non-advancing `*_count` / `*_len`, then a partial `&mut iter` walk |
//! | [`demo_car_random_access`] | Random-access lane (any-order dynamic getters) |
//! | [`demo_car_domain_dto`] | Owned `CarDomain` DTO + re-encode round-trip |
//! | [`demo_any_message`] | Multi-template `AnyMessage` dispatch |
//! | [`demo_decode_frame`] | `AnyMessage::decode_frame`: skip a message the schema does not have |
//! | [`demo_try_vs_trusted`] | `try_decode` / `try_from` / `wrap` + full-tail `verify` |
//! | [`demo_display_debug`] | Diagnostic `Display` / `Debug` (not a wire format) |
//! | [`demo_conversion_only`] | **`with_conversion` only**: generic `price_as` / `price_from` (no domain type on field) |
//! | [`demo_domain_type_manual_impl`] | **`with_manual_domain_type(..)`**: concrete `manual_price(...)?`, app-supplied impl |
//! | [`demo_bulk_add`] | `bulk_add` on the fixed-stride nested `acceleration` group |
//! | [`demo_group_from`] | `acceleration_from`: the same group from an exact-size iterator |
//! | [`demo_message_holder`] | `NoteMessage`: `len()` and `encode` over a var-data source |
//! | [`demo_group_holder`] | `DepthMessage` over a group iterator, checked and unchecked |
//! | [`demo_group_from_closure`] | `fuel_figures_from(iter, f)`: entries that carry var-data |
//! | [`demo_lazy_var_data`] | `sbe_rt::Lazy`: var-data written straight into the frame |
//! | [`demo_partial_read`] | Header, then two fixed fields, with no tail walked |
//! | [`demo_seen_before`] | Drop a repeated message by its id alone |
//! | [`demo_decode_unchecked`] | Prove a frame once, then `unsafe decode_unchecked` |
//! | [`demo_unknown_enum`] | `try_from_raw` tells an undeclared value from the null |
//! | [`run_all`] | Runs every demo; used by `main` and tests |

#![allow(
    dead_code,
    unused_imports,
    non_camel_case_types,
    non_snake_case,
    clippy::all
)]

// Real file path (not OUT_DIR include) so rust-analyzer can jump into impls.
// Created by build.rs; listed in root `.gitignore` as `**/src/generated/`.
#[allow(
    dead_code,
    unused_imports,
    unused_variables,
    unused_mut,
    unused_must_use,
    non_camel_case_types,
    non_snake_case,
    clippy::all,
    warnings
)]
// ANCHOR: include_build_dep_only
#[path = "generated/feature_tour.rs"]
pub mod feature_tour;
pub use feature_tour::*;
// ANCHOR_END: include_build_dep_only

use jiff::Timestamp;
use rust_decimal::Decimal as Rd;

// ─── 1. Fixed-only message ─────────────────────────────────────────────────

/// Heartbeat is fixed-block only: size with `HeartbeatEncoder::compute_length_with_header()`,
/// no staged length builder.
///
// ANCHOR: demo_fixed_heartbeat
pub fn demo_fixed_heartbeat() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    // Const length → stack array (no heap).
    let mut buf = [0u8; HeartbeatEncoder::compute_length_with_header()];
    let nanos: i64 = 1_720_000_000_000_000_000;
    // Buffer pre-sized via const compute_length_with_header; try_* still validates extent.
    let written = HeartbeatEncoder::try_wrap_and_apply_header(&mut buf, 0)
        .unwrap()
        .fixed(&HeartbeatFixedFields {
            sequence: 7,
            timestamp: nanos as u64,
        })
        .encoded_length_with_header();

    let dec = HeartbeatDecoder::try_decode(&buf[..written], 0)?;
    assert_eq!(dec.sequence(), 7);
    let decoded_ts: Timestamp = dec.timestamp()?;
    assert_eq!(decoded_ts.as_nanosecond(), i128::from(nanos));
    Ok(buf[..written].to_vec())
}
// ANCHOR_END: demo_fixed_heartbeat

// ─── 2. EncodedLength + encode ─────────────────────────────────────────────

/// Compute exact wire length for a Car with known group shapes, allocate once,
/// encode with `wrap_and_apply_header` + fixed phase + consuming tails.
// ANCHOR: demo_car_size_and_encode
pub fn demo_car_size_and_encode() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    // Fuel: 2 entries with usage ASCII lengths 5 and 7.
    // Performance: 1 entry with 2 nested acceleration rows (fixed-only entries).
    // Message var-data: manufacturer / model / activationCode lengths.
    let complete_len = CarEncoder::compute_length()
        .fuel_figures_ragged(2, |ff| {
            ff.add()?.usage_description(5)?; // "Urban"
            ff.add()?.usage_description(7)?; // "Highway"
            Ok(())
        })?
        .performance_figures_ragged(1, |pf| {
            pf.add()?.acceleration(|acc| {
                acc.uniform(2)?;
                Ok(())
            })?;
            Ok(())
        })?
        .manufacturer(5)? // "Honda"
        .model(9)? // "Civic VTi"
        .activation_code(6)? // "abcdef"
        .encoded_length_with_header();

    // Exact size from compute_length → stack pad (this demo fits well under 512).
    const CAR_PAD: usize = 512;
    assert!(
        complete_len <= CAR_PAD,
        "sample car length {complete_len} exceeds stack pad {CAR_PAD}"
    );
    let mut storage = [0u8; CAR_PAD];
    let written = encode_sample_car(&mut storage[..complete_len])?;
    assert_eq!(
        written, complete_len,
        "CarEncodedLength must equal encoder-produced length"
    );
    Ok(storage[..written].to_vec())
}
/// Encode the canonical sample car into `buf` (must be pre-sized).
// ANCHOR: encode_sample_car
pub fn encode_sample_car(buf: &mut [u8]) -> Result<usize, sbe_rt::EncodeError> {
    let mut extras = OptionalExtras::default();
    extras.cruise_control(true).sports_pack(true);

    // Buffer pre-sized from EncodedLength; try_* still validates extent.
    let len = CarEncoder::try_wrap_and_apply_header(buf, 0)
        .unwrap()
        .fixed(&CarFixedFields {
            serial_number: 1234,
            model_year: 2013,
            available: true.into(),
            code: Model::A,
            some_numbers: [10, 20, 30, 40],
            vehicle_code: [b'A', b'B', b'C', b'D', b'E', b'F'],
            extras,
            engine: Engine::new(
                2000,
                4,
                [b'1', b'2', b'3'],
                0i8,
                false.into(),
                Booster::new(BoostType::TURBO, 210),
            ),
        })
        .fuel_figures(2, |g| {
            g.add(|mut e| {
                e.speed(30).mpg(35.9);
                e.usage_description_as_str("Urban")
            })?;
            g.add(|mut e| {
                e.speed(60).mpg(25.0);
                e.usage_description_as_str("Highway")
            })?;
            Ok(())
        })?
        .performance_figures(1, |g| {
            g.add(|mut e| {
                e.octane_rating(95);
                e.acceleration(2, |a| {
                    a.add(|x| {
                        x.mph(30).seconds(4.0);
                        Ok(())
                    })?;
                    a.add(|x| {
                        x.mph(60).seconds(7.5);
                        Ok(())
                    })
                })
            })?;
            Ok(())
        })?
        .manufacturer_as_str("Honda")?
        .model_as_str("Civic VTi")?
        .activation_code_as_str("abcdef")?
        .encoded_length_with_header();

    Ok(len)
}
// ANCHOR_END: encode_sample_car
// ANCHOR_END: demo_car_size_and_encode

/// Nested `acceleration` rows are a fixed-stride leaf group, and `bulk_add`
/// writes every entry after one region check.
// ANCHOR: demo_bulk_add
pub fn demo_bulk_add() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut extras = OptionalExtras::default();
    extras.cruise_control(true);
    let rows = [
        CarPerformanceFiguresAccelerationEntry {
            mph: 30,
            seconds: 4.0,
        },
        CarPerformanceFiguresAccelerationEntry {
            mph: 60,
            seconds: 7.5,
        },
    ];
    let complete_len = CarEncoder::compute_length()
        .fuel_figures_ragged(0, |_| Ok(()))?
        .performance_figures_ragged(1, |pf| {
            pf.add()?.acceleration(|acc| {
                acc.uniform(2)?;
                Ok(())
            })?;
            Ok(())
        })?
        .manufacturer(5)?
        .model(5)?
        .activation_code(3)?
        .encoded_length_with_header();
    const PAD: usize = 256;
    assert!(
        complete_len <= PAD,
        "bulk-add car length {complete_len} exceeds pad {PAD}"
    );
    let mut storage = [0u8; PAD];
    let buf = &mut storage[..complete_len];
    let len = CarEncoder::try_wrap_and_apply_header(buf, 0)?
        .fixed(&CarFixedFields {
            serial_number: 1234,
            model_year: 2013,
            available: true.into(),
            code: Model::A,
            some_numbers: [10, 20, 30, 40],
            vehicle_code: *b"ABCDEF",
            extras,
            engine: Engine::new(
                2000,
                4,
                *b"123",
                0i8,
                false.into(),
                Booster::new(BoostType::TURBO, 210),
            ),
        })
        .fuel_figures(0, |_| Ok(()))?
        .performance_figures(1, |g| {
            g.add(|mut e| {
                e.octane_rating(95);
                e.acceleration(2, |a| {
                    a.bulk_add(&rows)?;
                    Ok(())
                })
            })?;
            Ok(())
        })?
        .manufacturer_as_str("Honda")?
        .model_as_str("Civic")?
        .activation_code_as_str("abc")?
        .encoded_length_with_header();
    assert_eq!(len, complete_len);
    Ok(buf[..len].to_vec())
}
// ANCHOR_END: demo_bulk_add

/// The same frame as [`demo_bulk_add`], with `acceleration_from` writing the
/// group from an exact-size iterator.
// ANCHOR: demo_group_from
pub fn demo_group_from() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut extras = OptionalExtras::default();
    extras.cruise_control(true);
    let rows = [
        CarPerformanceFiguresAccelerationEntry {
            mph: 30,
            seconds: 4.0,
        },
        CarPerformanceFiguresAccelerationEntry {
            mph: 60,
            seconds: 7.5,
        },
    ];
    let mut storage = [0u8; 256];
    let len = CarEncoder::try_wrap_and_apply_header(&mut storage, 0)?
        .fixed(&CarFixedFields {
            serial_number: 1234,
            model_year: 2013,
            available: true.into(),
            code: Model::A,
            some_numbers: [10, 20, 30, 40],
            vehicle_code: *b"ABCDEF",
            extras,
            engine: Engine::new(
                2000,
                4,
                *b"123",
                0i8,
                false.into(),
                Booster::new(BoostType::TURBO, 210),
            ),
        })
        .fuel_figures(0, |_| Ok(()))?
        .performance_figures(1, |g| {
            g.add(|mut e| {
                e.octane_rating(95);
                // The count is the iterator's `len()`. One that yields more is
                // `GroupFull`, one that yields fewer is `GroupCountMismatch`.
                e.acceleration_from(rows)
            })?;
            Ok(())
        })?
        .manufacturer_as_str("Honda")?
        .model_as_str("Civic")?
        .activation_code_as_str("abc")?
        .encoded_length_with_header();
    Ok(storage[..len].to_vec())
}
// ANCHOR_END: demo_group_from

/// `NoteMessage`: the fixed fields and the var-data source as one value.
/// `len()` is the whole frame, and `encode` writes exactly that many bytes.
// ANCHOR: demo_message_holder
pub fn demo_message_holder() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let note = NoteMessage {
        fixed: NoteFixedFields { note_id: 99 },
        body: "hello holder",
    };
    let mut wire = vec![0u8; note.len()];
    let written = note.encode(&mut wire)?;
    assert_eq!(written, wire.len());
    Ok(wire)
}
// ANCHOR_END: demo_message_holder

/// `DepthMessage` over an iterator that maps the application's own levels, then
/// the same frame on the unchecked tier. Returns both frames.
// ANCHOR: demo_group_holder
pub fn demo_group_holder() -> Result<[Vec<u8>; 2], Box<dyn std::error::Error>> {
    let book = [(100_i64, 5_i64), (101, 7), (102, 9)];
    let message = DepthMessage {
        fixed: DepthFixedFields { sequence: 42 },
        levels: book
            .iter()
            .map(|&(price, qty)| DepthLevelsEntry { price, qty }),
    };

    let mut checked = vec![0u8; message.len()];
    message.clone().encode(&mut checked)?;

    let mut unchecked = vec![0u8; message.len()];
    // SAFETY: the buffer holds `len()` bytes, and a mapped slice yields exactly `len()` items.
    unsafe { message.encode_unchecked(&mut unchecked) }?;
    Ok([checked, unchecked])
}
// ANCHOR_END: demo_group_holder

/// `<group>_from` for entries that carry var-data: the closure writes one entry
/// from one item.
// ANCHOR: demo_group_from_closure
pub fn demo_group_from_closure<'a>(
    car: CarEncoder<'a, sbe_rt::HeaderPresent, sbe_rt::FieldsFixed>,
    figures: &[(u16, f32, &str)],
) -> Result<CarAfterFuelFigures<'a>, sbe_rt::EncodeError> {
    car.fuel_figures_from(figures, |mut entry, &(speed, mpg, usage)| {
        entry.speed(speed).mpg(mpg);
        entry.usage_description_as_str(usage)
    })
}
// ANCHOR_END: demo_group_from_closure

/// `sbe_rt::Lazy`: var-data produced straight into the frame, with no scratch
/// `String`. The length comes first, the closure then fills exactly that many bytes.
// ANCHOR: demo_lazy_var_data
pub fn demo_lazy_var_data(base: &str, quote: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let note = NoteMessage {
        fixed: NoteFixedFields { note_id: 7 },
        body: sbe_rt::Lazy::new(base.len() + 1 + quote.len(), |dst: &mut [u8]| {
            let (left, right) = dst.split_at_mut(base.len());
            left.copy_from_slice(base.as_bytes());
            right[0] = b'-';
            right[1..].copy_from_slice(quote.as_bytes());
            Ok(())
        }),
    };
    let mut wire = vec![0u8; note.len()];
    note.encode(&mut wire)?;
    Ok(wire)
}
// ANCHOR_END: demo_lazy_var_data

// ─── 3. Decoder consuming stages ───────────────────────────────────────────

/// Walk Car in wire order: fixed random-access fields, then groups, then var-data.
// ANCHOR: demo_car_decode_stages
pub fn demo_car_decode_stages(wire: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    // ANCHOR: flyweight_access
    let car = CarDecoder::try_decode(wire, 0)?;
    assert_eq!(car.serial_number(), 1234);
    assert_eq!(car.model_year(), 2013);
    // Domain conversion: BooleanType → bool when configured.
    let available: bool = car.available()?;
    assert!(available);
    assert_eq!(car.code(), Model::A);
    assert_eq!(car.discounted_model(), Model::C); // constant field
    assert_eq!(car.engine().capacity(), 2000);
    // ANCHOR_END: flyweight_access

    // Schema order: groups then var-data, one chain. Both of Car's groups have
    // entries that carry their own tails, so both take a visit closure: the
    // completion the closure returns is where the next entry starts, so the
    // group is walked exactly once.
    let mut speeds = Vec::new();
    let mut octanes = Vec::new();
    let (mfr, decoder) = car
        .into_fuel_figures(|entry| -> Result<_, sbe_rt::DecodeError> {
            speeds.push(entry.speed());
            // usageDescription is this entry's only tail, so reading it
            // completes the entry.
            entry.into_usage_description().map(|(_usage, done)| done)
        })?
        .into_performance_figures(|entry| -> Result<_, sbe_rt::DecodeError> {
            octanes.push(entry.octane_rating());
            // acceleration has fixed-stride entries, so it is a real iterator.
            let mut accel = entry.into_acceleration()?;
            assert_eq!((&mut accel).len(), 2);
            accel.finish()
        })?
        .into_manufacturer_as_str()?;
    assert_eq!(speeds, vec![30, 60]);
    assert_eq!(octanes, vec![95]);
    let (model, decoder) = decoder.into_model_as_str()?;
    let (code, _decoder) = decoder.into_activation_code_as_str()?;
    // All three &str coexist: each borrows 'a from the original wire buffer.
    assert_eq!((mfr, model, code), ("Honda", "Civic VTi", "abcdef"));
    Ok(())
}
// ANCHOR_END: demo_car_decode_stages

/// Size the walk before it starts, then stop it early: `*_count` / `*_len`
/// read the wire without advancing, and an unfinished iterator still knows
/// how to reach the next tail.
// ANCHOR: demo_car_visit_entries
pub fn demo_car_visit_entries(wire: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let car = CarDecoder::try_decode(wire, 0)?;

    // Non-advancing: `car` is untouched and still owns every tail.
    assert_eq!(car.fuel_figures_count()?, 2);
    assert_eq!(car.manufacturer_len()?, 5);

    // A fixed-stride group is a real iterator, and it does not have to be
    // drained. Read one acceleration entry, then let the walk move on: the
    // unread entries are skipped by the next step, not lost.
    let (mfr, _rest) = car
        .skip_fuel_figures()?
        .into_performance_figures(|entry| -> Result<_, sbe_rt::DecodeError> {
            let mut accel = entry.into_acceleration()?;
            assert_eq!((&mut accel).len(), 2);
            let first = (&mut accel).next().expect("acceleration is not empty");
            assert_eq!(first.mph(), 30);
            assert_eq!(accel.remaining_entries(), 1);
            // `finish()` skips the entry we did not read and completes.
            accel.finish()
        })?
        .into_manufacturer_as_str()?;
    assert_eq!(mfr, "Honda");
    Ok(())
}
// ANCHOR_END: demo_car_visit_entries

/// Ordered lane: one callback per tail, in wire order, same spelling at every
/// tail. A façade over the staged stages, with the same single traversal.
// ANCHOR: demo_car_ordered_lane
pub fn demo_car_ordered_lane(wire: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let mut speeds = Vec::new();
    let mut octanes = Vec::new();
    let mut text = Vec::new();

    let len = CarDecoder::try_decode(wire, 0)?
        .ordered()
        .fixed(|car| {
            assert_eq!(car.serial_number(), 1234);
            Ok(())
        })?
        .fuel_figures(|entry, info| {
            // `info` carries the position the wire declares.
            assert_eq!(info.count, 2);
            assert_eq!(info.is_last(), info.index == 1);
            speeds.push(entry.speed());
            Ok(entry.ordered().usage_description(|_| Ok(()))?)
        })?
        .performance_figures(|entry, _info| {
            octanes.push(entry.octane_rating());
            Ok(entry.ordered().acceleration(|a, _| {
                let _ = (a.mph(), a.seconds());
                Ok(())
            })?)
        })?
        .manufacturer_as_str(|s| {
            text.push(s.to_owned());
            Ok(())
        })?
        .model_as_str(|s| {
            text.push(s.to_owned());
            Ok(())
        })?
        .activation_code_as_str(|s| {
            text.push(s.to_owned());
            Ok(())
        })?
        .encoded_length_with_header();

    assert_eq!(speeds, vec![30, 60]);
    assert_eq!(octanes, vec![95]);
    assert_eq!(text, vec!["Honda", "Civic VTi", "abcdef"]);
    assert_eq!(len, wire.len());
    Ok(())
}
// ANCHOR_END: demo_car_ordered_lane

/// Random-access lane: dynamic getters may be called in any order.
// ANCHOR: demo_car_random_access
pub fn demo_car_random_access(wire: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let car = CarDecoder::try_decode(wire, 0)?;
    // Manufacturer is the first var-data field, after both groups, and still legal
    // here because random access rescan preceding tails.
    assert_eq!(car.manufacturer_as_str()?, "Honda");
    assert_eq!(car.serial_number(), 1234);
    // An entry that holds text or a group of its own is a `Result`.
    let mut speeds = Vec::new();
    for entry in car.fuel_figures()? {
        speeds.push(entry?.speed());
    }
    assert_eq!(speeds, vec![30, 60]);
    // An entry of a fixed size, such as one of `acceleration`, is a plain value.
    for figure in car.performance_figures()? {
        let figure = figure?;
        for run in figure.acceleration()? {
            assert!(run.mph() > 0);
        }
    }
    assert_eq!(car.model_as_str()?, "Civic VTi");
    Ok(())
}
// ANCHOR_END: demo_car_random_access

// ─── 4. Domain DTO ─────────────────────────────────────────────────────────

/// Materialise owned `CarDomain`, re-encode, compare bytes.
// ANCHOR: demo_car_domain_dto
pub fn demo_car_domain_dto(wire: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let dec = CarDecoder::try_decode(wire, 0)?;
    // try_from_decoder (not TryFrom/From): two fallible sources, decoder vs
    // try_from_slice_with_header for framed bytes; materialisation can fail.
    let dto = CarDomain::try_from_decoder(dec)?;
    assert_eq!(dto.serial_number, 1234);
    assert!(dto.available); // bool domain field
    assert_eq!(dto.fuel_figures.len(), 2);
    assert_eq!(dto.fuel_figures[0].usage_description, "Urban");
    assert_eq!(dto.manufacturer, "Honda");

    const RE_PAD: usize = 512;
    assert!(wire.len() <= RE_PAD);
    let mut storage = [0u8; RE_PAD];
    let n = dto.encode(&mut storage[..wire.len()])?;
    assert_eq!(&storage[..n], wire, "DTO re-encode must be byte-identical");
    Ok(())
}
// ANCHOR_END: demo_car_domain_dto

// ─── 5. AnyMessage ─────────────────────────────────────────────────────────

/// Encode Heartbeat + Note into one buffer and dispatch by template id.
// ANCHOR: demo_any_message
pub fn demo_any_message() -> Result<(), Box<dyn std::error::Error>> {
    let mut hb = [0u8; HeartbeatEncoder::compute_length_with_header()];
    let hb_len = HeartbeatEncoder::compute_length_with_header();
    let nanos: u64 = 1_700_000_000_000_000_000;
    let _hb_len = HeartbeatEncoder::try_wrap_and_apply_header(&mut hb, 0)
        .unwrap()
        .fixed(&HeartbeatFixedFields {
            sequence: 1,
            timestamp: nanos,
        })
        .encoded_length_with_header();

    let note_body = "hello AnyMessage";
    let note_len = NoteEncoder::compute_length_with_header(note_body.len());
    const NOTE_PAD: usize = 64;
    assert!(note_len <= NOTE_PAD);
    let mut note_storage = [0u8; NOTE_PAD];
    let note = &mut note_storage[..note_len];
    let note_written = NoteEncoder::try_wrap_and_apply_header(note, 0)?
        .fixed(&NoteFixedFields { note_id: 99 })
        .body_as_str(note_body)?
        .encoded_length_with_header();
    assert_eq!(note_written, note_len);

    // Concatenate framed messages (each includes its own SBE header).
    let mut stream = Vec::new();
    stream.extend_from_slice(&hb[..hb_len]);
    stream.extend_from_slice(&note[..note_written]);

    let mut offset = 0usize;
    let mut saw_heartbeat = false;
    let mut saw_note = false;
    while offset < stream.len() {
        match AnyMessage::try_decode(&stream, offset)? {
            AnyMessage::Heartbeat(d) => {
                assert_eq!(d.sequence(), 1);
                offset += d.encoded_length_with_header()?;
                saw_heartbeat = true;
            }
            AnyMessage::Note(d) => {
                assert_eq!(d.note_id(), 99);
                let (body, complete) = d.into_body_as_str()?;
                assert_eq!(body, note_body);
                offset += complete.encoded_length() + NoteDecoder::HEADER_LENGTH;
                saw_note = true;
            }
            AnyMessage::Car(_) => return Err("unexpected Car in this demo stream".into()),
            AnyMessage::Quote(_) => return Err("unexpected Quote in this demo stream".into()),
            AnyMessage::Depth(_) => return Err("unexpected Depth in this demo stream".into()),
            // For an unknown id `try_decode` is an `Err`: only `decode_frame` gives this.
            AnyMessage::Unknown { .. } => return Err("unexpected Unknown".into()),
        }
    }
    assert!(saw_heartbeat && saw_note);
    Ok(())
}
// ANCHOR_END: demo_any_message

/// Read one frame of a feed. The frame's length is known, so a message this
/// schema does not have is skipped.
// ANCHOR: demo_decode_frame
pub fn demo_decode_frame(frame: &[u8]) -> Result<(), sbe_rt::DecodeError> {
    match AnyMessage::decode_frame(frame, 0, frame.len())?.message {
        AnyMessage::Heartbeat(d) => println!("   heartbeat {}", d.sequence()),
        AnyMessage::Unknown { header, .. } => {
            println!("   skipped a message with id {}", header.template_id());
        }
        _ => println!("   another message of this schema"),
    }
    Ok(())
}
// ANCHOR_END: demo_decode_frame

// ─── 6. Checked constructors + verify ───────────────────────────────────────

/// Trust-boundary constructors reject short / wrong-schema buffers.
// ANCHOR: demo_try_vs_trusted
pub fn demo_try_vs_trusted(valid_car: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    // `try_decode` validates template_id, schema_id, version, and the
    // version-aware fixed body extent at message start (offset 0).
    let _dec = CarDecoder::try_decode(valid_car, 0)?;

    // `verify` walks the complete dynamic tail (groups + var-data). It does
    // not compare the template or schema id: `try_decode` does that.
    CarDecoder::verify(valid_car)?;

    // Truncated buffers fail checked entry points with Result errors.
    assert!(
        CarDecoder::try_decode(&valid_car[..8.min(valid_car.len())], 0).is_err(),
        "truncated buffer should fail try_decode"
    );
    if valid_car.len() > 16 {
        assert!(
            CarDecoder::verify(&valid_car[..16]).is_err(),
            "truncated buffer should fail verify (incomplete tail)"
        );
    }

    // `try_wrap` takes the acting block length and version from the caller and
    // validates the body extent (message start, not sbe-tool body offset).
    let mut hdr_bytes = [0u8; 8];
    hdr_bytes.copy_from_slice(&valid_car[..8]);
    let hdr = MessageHeader(hdr_bytes);
    let dec = CarDecoder::try_wrap(valid_car, 0, hdr.block_length() as usize, hdr.version())?;
    assert_eq!(dec.serial_number(), 1234);
    Ok(())
}
// ANCHOR_END: demo_try_vs_trusted

/// Read only what you need: route on the header, then two fixed fields. The
/// groups and var-data after them are not walked.
// ANCHOR: demo_partial_read
pub fn demo_partial_read(frame: &[u8]) -> Result<Option<(u64, u16)>, Box<dyn std::error::Error>> {
    let header = MessageHeaderDecoder::try_wrap(frame, 0)?;
    if (header.schema_id(), header.template_id())
        != (CarDecoder::SCHEMA_ID, CarDecoder::TEMPLATE_ID)
    {
        return Ok(None);
    }
    let car = CarDecoder::try_decode(frame, 0)?;
    Ok(Some((car.serial_number(), car.model_year())))
}
// ANCHOR_END: demo_partial_read

/// After a reconnect or a replay a message can arrive again: drop it by its id.
// ANCHOR: demo_seen_before
pub fn demo_seen_before(frame: &[u8], last: &mut u64) -> Result<bool, sbe_rt::DecodeError> {
    // Tests the ids and the block length, then reads eight bytes. No group or string is walked.
    let id = CarDecoder::try_decode(frame, 0)?.serial_number();
    if id <= *last {
        return Ok(true);
    }
    *last = id;
    Ok(false)
}
// ANCHOR_END: demo_seen_before

/// `decode_unchecked` checks nothing, so prove the frame where it enters the process.
// ANCHOR: demo_decode_unchecked
pub fn demo_decode_unchecked(frame: &[u8]) -> Result<u64, Box<dyn std::error::Error>> {
    // Once, at the edge: ids, header and fixed block, then every group and var-data.
    let _checked = CarDecoder::try_decode(frame, 0)?;
    CarDecoder::verify(frame)?;

    // Later, in the hot loop, on the same bytes:
    // SAFETY: the two checks above proved a complete Car frame at offset 0.
    let car = unsafe { CarDecoder::decode_unchecked(frame, 0) };
    Ok(car.serial_number())
}
// ANCHOR_END: demo_decode_unchecked

/// An undeclared discriminant: `from_raw` folds it into `NullVal`, `try_from_raw` refuses it.
// ANCHOR: demo_unknown_enum
pub fn demo_unknown_enum() {
    let from_a_newer_schema = b'Z';
    assert_eq!(Model::from_raw(from_a_newer_schema), Model::NullVal);
    assert_eq!(
        Model::try_from_raw(from_a_newer_schema),
        Err(sbe_rt::UnknownEnum {
            discriminant: i128::from(b'Z')
        })
    );
    // The schema's own null value is not an error.
    assert_eq!(
        Model::try_from_raw(Model::NullVal.raw()),
        Ok(Model::NullVal)
    );
}
// ANCHOR_END: demo_unknown_enum

// ─── 7. Display / Debug ────────────────────────────────────────────────────

/// Diagnostic formatting, not a stable serialization format.
// ANCHOR: demo_display_debug
pub fn demo_display_debug(valid_car: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let car = CarDecoder::try_from(valid_car)?;
    let display = format!("{car}");
    let debug = format!("{car:#?}");

    // Display is a compact one-liner; field names use the schema's camelCase.
    assert!(display.contains("serialNumber: 1234"));
    assert!(display.contains("modelYear: 2013"));
    assert!(display.contains("available: true"));
    assert!(display.contains(r#"code: A"#));
    assert!(display.contains("manufacturer: \"Honda\""));
    assert!(display.contains("model: \"Civic VTi\""));
    assert!(display.contains("fuelFigures: ["));
    assert!(display.contains("performanceFigures: ["));
    assert!(display.contains(r#"activationCode: "abcdef""#));

    // Pretty Debug ({:#?}) shows each field on its own line with indentation.
    for expected in &[
        "serialNumber: 1234",
        "modelYear: 2013",
        "available: true",
        r#"manufacturer: "Honda""#,
        r#"model: "Civic VTi""#,
        r#"activationCode: "abcdef""#,
        r#"usageDescription: "Urban""#,
        "speed: 30",
        "mpg: 35.9",
        "octaneRating: 95",
    ] {
        assert!(
            debug.contains(expected),
            "Debug missing: {expected}\n--- full debug ---\n{debug}"
        );
    }

    // ── CarDomain DTO ───────────────────────────────────────────────────
    // ANCHOR: car_domain_dto_struct
    // Owned, heap-allocated, serialisable snapshot of the full message tree.
    // Generated by `with_domain_objects(DomainVarData::Strings)`.
    let dto = CarDomain::try_from_decoder(car)?;
    let dto_dbg = format!("{dto:#?}");
    // DTO field names use Rust snake_case (different from wire decoder camelCase).
    assert!(dto_dbg.contains("serial_number: 1234"));
    assert!(dto_dbg.contains("model_year: 2013"));
    assert!(dto_dbg.contains("available: true"));
    assert!(dto_dbg.contains("fuel_figures: ["));
    assert!(dto_dbg.contains(r#"usage_description: "Urban""#));
    assert!(dto_dbg.contains(r#"manufacturer: "Honda""#));
    assert!(dto_dbg.contains(r#"activation_code: "abcdef""#));
    // ANCHOR_END: car_domain_dto_struct

    Ok(())
}
// ANCHOR_END: demo_display_debug

// ─── 8. with_conversion only: generic price_as / price_from ────────────────

// App adapter: the generator does not depend on rust_decimal.
impl TryFromSbe<Decimal> for Rd {
    type Error = &'static str;

    fn try_from_sbe(wire: Decimal) -> Result<Self, Self::Error> {
        let mantissa = i128::from(wire.mantissa());
        let exponent = wire.exponent();
        let (mantissa, scale) = if exponent < 0 {
            (mantissa, (-exponent) as u32)
        } else {
            (
                mantissa.saturating_mul(10i128.saturating_pow(exponent as u32)),
                0,
            )
        };
        Rd::try_from_i128_with_scale(mantissa, scale).map_err(|_| "Decimal overflow")
    }
}

impl TryToSbe<Decimal> for Rd {
    type Error = &'static str;

    fn try_to_sbe(&self) -> Result<Decimal, Self::Error> {
        let mantissa: i64 = self
            .mantissa()
            .try_into()
            .map_err(|_| "Decimal mantissa overflow i64")?;
        Ok(Decimal::new(mantissa, -(self.scale() as i8)))
    }
}

/// Second adapter for the same wire type (shows conversion is pluggable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedPrice {
    pub mantissa: i64,
    pub exponent: i8,
}

impl TryFromSbe<Decimal> for FixedPrice {
    type Error = &'static str;

    fn try_from_sbe(wire: Decimal) -> Result<Self, Self::Error> {
        Ok(Self {
            mantissa: wire.mantissa(),
            exponent: wire.exponent(),
        })
    }
}

impl TryToSbe<Decimal> for FixedPrice {
    type Error = &'static str;

    fn try_to_sbe(&self) -> Result<Decimal, Self::Error> {
        Ok(Decimal::new(self.mantissa, self.exponent))
    }
}

/// `with_conversion(Decimal)` only (see `build.rs`).
///
/// | API on Quote | Present? |
/// |--------------|----------|
/// | `price_from` / `price_as::<T>` | yes |
/// | `price() -> rust_decimal::Decimal` | **no** (that needs `with_domain_type`) |
/// | `price_value()` wire composite | yes |
// ANCHOR: demo_conversion_only
pub fn demo_conversion_only() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut buf = [0u8; QuoteEncoder::compute_length_with_header()];

    let price = Rd::new(12345, 2); // 123.45
    let size = Rd::new(10, 0);
    let mut enc = QuoteEncoder::try_wrap_and_apply_header(&mut buf, 0)?;
    enc.price_from(&price)?;
    enc.size_from(&size)?;
    let len = QuoteEncoder::compute_length_with_header();

    let dec = QuoteDecoder::try_from(&buf[..len])?;
    let wire = dec.price_value();
    assert_eq!(wire.mantissa(), 12345);
    assert_eq!(wire.exponent(), -2);

    let price2: Rd = dec.price_as()?;
    let size2: Rd = dec.size_as()?;
    assert_eq!(price2, price);
    assert_eq!(size2, size);

    // Same buffer, different app type, only possible with with_conversion.
    let fixed: FixedPrice = dec.price_as()?;
    assert_eq!(
        fixed,
        FixedPrice {
            mantissa: 12345,
            exponent: -2
        }
    );

    let dto = QuoteDomain::try_from_decoder(dec)?;
    assert_eq!(dto.price.mantissa(), 12345);
    let mut re = [0u8; QuoteEncoder::compute_length_with_header()];
    let n = dto.encode(&mut re)?;
    assert_eq!(&re[..n], &buf[..len]);
    Ok(buf[..len].to_vec())
}
// ANCHOR_END: demo_conversion_only

// ─── 9. with_manual_domain_type(..): concrete signatures, own impl ──

// App-supplied conversion for `ManualDecimal` (see build.rs). This is a
// straight copy-paste of the doc comment on `manual_price` in the
// generated module, which is there so you don't have to write this from
// scratch.
impl TryFromSbe<ManualDecimal> for Rd {
    type Error = &'static str;

    fn try_from_sbe(wire: ManualDecimal) -> Result<Self, Self::Error> {
        let mantissa = wire.mantissa() as i128;
        let exponent = wire.exponent() as i32;
        let (mantissa, scale) = if exponent < 0 {
            let scale = exponent.unsigned_abs();
            (mantissa, scale)
        } else {
            let pow = 10i128
                .checked_pow(exponent as u32)
                .ok_or("Decimal exponent overflow")?;
            let scaled = mantissa
                .checked_mul(pow)
                .ok_or("Decimal mantissa overflow")?;
            (scaled, 0)
        };
        Rd::try_from_i128_with_scale(mantissa, scale).map_err(|_| "Decimal overflow")
    }
}

impl TryToSbe<ManualDecimal> for Rd {
    type Error = &'static str;

    fn try_to_sbe(&self) -> Result<ManualDecimal, Self::Error> {
        let mantissa: i64 = self
            .mantissa()
            .try_into()
            .map_err(|_| "Decimal mantissa overflow i64")?;
        Ok(ManualDecimal::new(mantissa, -(self.scale() as i8)))
    }
}

/// `with_manual_domain_type(ManualDecimal, "rust_decimal::Decimal")`
/// (see `build.rs`). Same concrete `manual_price(...)?` / `manual_price()?`
/// signatures as `with_domain_type` gives `Decimal64`-style fields
/// elsewhere. The difference is entirely in who writes the two `impl`
/// blocks above.
///
/// | API on Quote | Present? |
/// |--------------|----------|
/// | `manual_price(rust_decimal::Decimal) -> Result<..>` | yes |
/// | `manual_price() -> Result<rust_decimal::Decimal, ..>` | yes |
/// | Auto-generated `impl TryFromSbe<ManualDecimal>` | **no**: that's the `impl` block above |
// ANCHOR: demo_domain_type_manual_impl
pub fn demo_domain_type_manual_impl() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut buf = [0u8; QuoteEncoder::compute_length_with_header()];

    let price = Rd::new(12345, 2); // 123.45
    let mut enc = QuoteEncoder::try_wrap_and_apply_header(&mut buf, 0)?;
    enc.price_from(&Rd::new(1, 0))?;
    enc.size_from(&Rd::new(1, 0))?;
    enc.manual_price(price)?;
    let len = QuoteEncoder::compute_length_with_header();

    let dec = QuoteDecoder::try_from(&buf[..len])?;
    let decoded = dec.manual_price()?;
    assert_eq!(decoded, price);
    Ok(buf[..len].to_vec())
}
// ANCHOR_END: demo_domain_type_manual_impl

// ─── Orchestrator ──────────────────────────────────────────────────────────

/// Run every feature demo. Returns Ok when all assertions pass.
pub fn run_all() -> Result<(), Box<dyn std::error::Error>> {
    println!("1) Fixed Heartbeat + compute_length_with_header()");
    let _hb = demo_fixed_heartbeat()?;
    println!("   ok\n");

    println!("2) Car EncodedLength + encode");
    let car = demo_car_size_and_encode()?;
    println!("   ok ({} bytes)\n", car.len());

    println!("3) Car decode consuming stages");
    demo_car_decode_stages(&car)?;
    println!("   ok\n");

    println!("3b) Car staged iterator walk");
    demo_car_visit_entries(&car)?;
    demo_car_ordered_lane(&car)?;
    println!("   ok\n");

    println!("3c) Car random-access lane");
    demo_car_random_access(&car)?;
    println!("   ok\n");

    println!("4) CarDomain DTO round-trip");
    demo_car_domain_dto(&car)?;
    println!("   ok\n");

    println!("5) AnyMessage multi-template dispatch");
    demo_any_message()?;
    let mut frame = demo_fixed_heartbeat()?;
    demo_decode_frame(&frame)?;
    frame[2..4].copy_from_slice(&999u16.to_le_bytes()); // an id the schema does not have
    assert!(AnyMessage::try_decode(&frame, 0).is_err());
    demo_decode_frame(&frame)?;
    println!("   ok\n");

    println!("6) checked decode / wrap / verify (trust boundary)");
    demo_try_vs_trusted(&car)?;
    println!("   ok\n");

    println!("7) Display / Debug diagnostics");
    demo_display_debug(&car)?;
    println!("   ok\n");

    println!("8) with_conversion only (generic price_as / price_from)");
    let _q = demo_conversion_only()?;
    println!("   ok\n");

    println!("9) with_manual_domain_type(..): concrete signatures, own impl");
    let _mq = demo_domain_type_manual_impl()?;
    println!("   ok\n");

    println!("10) bulk_add on fixed-stride acceleration rows");
    let _bulk = demo_bulk_add()?;
    println!("   ok\n");

    println!("11) group_from and the message holder");
    let _from = demo_group_from()?;
    let _holder = demo_message_holder()?;
    let _group_holder = demo_group_holder()?;
    let _lazy = demo_lazy_var_data("BTC", "USD")?;
    println!("   ok\n");

    println!("12) partial read, decode_unchecked and unknown enum values");
    let _fields = demo_partial_read(&car)?;
    let _serial = demo_decode_unchecked(&car)?;
    demo_unknown_enum();
    println!("   ok\n");

    println!("All feature-tour demos passed.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_feature_demos() -> Result<(), Box<dyn std::error::Error>> {
        run_all()
    }

    #[test]
    fn heartbeat_encoded_length_is_constant() {
        assert!(HeartbeatEncoder::compute_length_with_header() >= 8 + 16);
    }

    #[test]
    fn conversion_only_roundtrip_rust_decimal_and_fixed() -> Result<(), Box<dyn std::error::Error>>
    {
        let wire = demo_conversion_only()?;
        let dec = QuoteDecoder::try_from(wire.as_slice())?;
        let rd: Rd = dec.price_as()?;
        assert_eq!(rd, Rd::new(12345, 2));
        let fixed: FixedPrice = dec.price_as()?;
        assert_eq!(fixed.mantissa, 12345);
        assert_eq!(fixed.exponent, -2);
        // Wire setter path still works without any adapter:
        let mut buf = [0u8; QuoteEncoder::compute_length_with_header()];
        QuoteEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .price_wire(Decimal::new(1, -2))
            .size_wire(Decimal::new(2, 0));
        let d2 = QuoteDecoder::try_from(buf.as_slice())?;
        assert_eq!(d2.price_value().mantissa(), 1);
        Ok(())
    }

    #[test]
    fn domain_type_manual_impl_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let wire = demo_domain_type_manual_impl()?;
        let dec = QuoteDecoder::try_from(wire.as_slice())?;
        assert_eq!(dec.manual_price()?, Rd::new(12345, 2));
        // The raw wire composite is a plain ManualDecimal, with no auto-impl and
        // no hidden generated conversion beyond the app's own impl above.
        assert_eq!(dec.manual_price_value().mantissa(), 12345);
        assert_eq!(dec.manual_price_value().exponent(), -2);
        Ok(())
    }
}
