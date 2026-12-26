//! Integration tests for the feature-tour sample (same demos as `run_all`).

#[test]
fn feature_tour_run_all() -> Result<(), Box<dyn std::error::Error>> {
    sbe_feature_tour::run_all()
}

#[test]
fn car_length_matches_encode() -> Result<(), Box<dyn std::error::Error>> {
    let wire = sbe_feature_tour::demo_car_size_and_encode()?;
    assert!(!wire.is_empty());
    sbe_feature_tour::demo_car_decode_stages(&wire)?;
    sbe_feature_tour::demo_car_visit_entries(&wire)?;
    sbe_feature_tour::demo_car_random_access(&wire)?;
    sbe_feature_tour::demo_car_domain_dto(&wire)?;
    Ok(())
}

#[test]
fn heartbeat_and_any_message() -> Result<(), Box<dyn std::error::Error>> {
    let _ = sbe_feature_tour::demo_fixed_heartbeat()?;
    sbe_feature_tour::demo_any_message()?;
    Ok(())
}

#[test]
fn bulk_add_acceleration_encodes() -> Result<(), Box<dyn std::error::Error>> {
    let wire = sbe_feature_tour::demo_bulk_add()?;
    assert!(!wire.is_empty());
    Ok(())
}

#[test]
fn group_from_bytes_equal_bulk_add() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        sbe_feature_tour::demo_group_from()?,
        sbe_feature_tour::demo_bulk_add()?
    );
    Ok(())
}

#[test]
fn message_holder_bytes_equal_builder() -> Result<(), Box<dyn std::error::Error>> {
    let wire = sbe_feature_tour::demo_message_holder()?;
    let body = "hello holder";
    let mut built =
        vec![0u8; sbe_feature_tour::NoteEncoder::compute_length_with_header(body.len())];
    let _ = sbe_feature_tour::NoteEncoder::try_wrap_and_apply_header(&mut built, 0)?
        .fixed(&sbe_feature_tour::NoteFixedFields { note_id: 99 })
        .body_as_str(body)?;
    assert_eq!(wire, built);
    Ok(())
}

#[test]
fn group_holder_bytes_equal_bulk_add() -> Result<(), Box<dyn std::error::Error>> {
    use sbe_feature_tour::{DepthEncoder, DepthFixedFields, DepthLevelsEntry};
    let [checked, unchecked] = sbe_feature_tour::demo_group_holder()?;
    let entry = |price, qty| DepthLevelsEntry { price, qty };
    let mut built = vec![0u8; checked.len()];
    let len = DepthEncoder::try_wrap_and_apply_header(&mut built, 0)?
        .fixed(&DepthFixedFields { sequence: 42 })
        .levels(3, |g| {
            g.bulk_add(&[entry(100, 5), entry(101, 7), entry(102, 9)])
        })?
        .encoded_length_with_header();
    assert_eq!(len, checked.len());
    assert_eq!(checked, built);
    assert_eq!(unchecked, built);
    Ok(())
}

#[test]
fn group_from_closure_writes_every_entry() -> Result<(), Box<dyn std::error::Error>> {
    use sbe_feature_tour::{CarDecoder, CarEncoder, demo_group_from_closure};
    // The sample car has the same two entries, written with `add`.
    let wire = sbe_feature_tour::demo_car_size_and_encode()?;
    let car = CarDecoder::try_decode(&wire, 0)?;
    let mut buf = vec![0u8; wire.len()];
    let stage = CarEncoder::try_wrap_and_apply_header(&mut buf, 0)?.fixed(
        &sbe_feature_tour::CarFixedFields {
            serial_number: car.serial_number(),
            model_year: car.model_year(),
            available: true.into(),
            code: car.code(),
            some_numbers: car.some_numbers(),
            vehicle_code: car.vehicle_code(),
            extras: car.extras(),
            engine: car.engine_value(),
        },
    );
    let len = demo_group_from_closure(stage, &[(30, 35.9, "Urban"), (60, 25.0, "Highway")])?
        .performance_figures(0, |_| Ok(()))?
        .manufacturer_as_str("")?
        .model_as_str("")?
        .activation_code_as_str("")?
        .encoded_length_with_header();
    // Header, fixed block, group header and both entries (15 and 17 bytes).
    let end = CarDecoder::HEADER_LENGTH + CarDecoder::BLOCK_LENGTH + 4 + 15 + 17;
    assert!(len > end);
    assert_eq!(buf[..end], wire[..end]);
    Ok(())
}

#[test]
fn lazy_var_data_bytes_equal_text() -> Result<(), Box<dyn std::error::Error>> {
    let wire = sbe_feature_tour::demo_lazy_var_data("BTC", "USD")?;
    let note = sbe_feature_tour::NoteDecoder::try_from(wire.as_slice())?;
    assert_eq!(note.body_as_str()?, "BTC-USD");
    Ok(())
}

#[test]
fn partial_read_routes_on_the_header() -> Result<(), Box<dyn std::error::Error>> {
    let car = sbe_feature_tour::demo_car_size_and_encode()?;
    assert_eq!(
        sbe_feature_tour::demo_partial_read(&car)?,
        Some((1234, 2013))
    );
    assert_eq!(sbe_feature_tour::demo_decode_unchecked(&car)?, 1234);
    let note = sbe_feature_tour::demo_message_holder()?;
    assert_eq!(sbe_feature_tour::demo_partial_read(&note)?, None);
    assert!(sbe_feature_tour::demo_decode_unchecked(&note).is_err());
    Ok(())
}

#[test]
fn a_repeated_message_is_seen_once() -> Result<(), Box<dyn std::error::Error>> {
    let car = sbe_feature_tour::demo_car_size_and_encode()?;
    let mut last = 0;
    assert!(!sbe_feature_tour::demo_seen_before(&car, &mut last)?);
    assert_eq!(last, 1234);
    assert!(sbe_feature_tour::demo_seen_before(&car, &mut last)?);
    // Another message type is an error, never a repeat, and leaves `last` alone.
    let note = sbe_feature_tour::demo_message_holder()?;
    assert!(sbe_feature_tour::demo_seen_before(&note, &mut last).is_err());
    assert!(sbe_feature_tour::demo_seen_before(&car[..20], &mut last).is_err());
    assert_eq!(last, 1234);
    Ok(())
}

/// `with_conversion(Decimal)` alone: generic `price_as` / `price_from`, not
/// concrete `price() -> rust_decimal::Decimal` (that requires `with_domain_type`).
#[test]
fn conversion_only_not_redundant_with_domain_type() -> Result<(), Box<dyn std::error::Error>> {
    let wire = sbe_feature_tour::demo_conversion_only()?;
    assert_eq!(wire.len(), sbe_feature_tour::QuoteEncoder::ENCODED_LENGTH);
    let dec = sbe_feature_tour::QuoteDecoder::try_from(wire.as_slice())?;
    let price: rust_decimal::Decimal = dec.price_as()?;
    assert_eq!(price, rust_decimal::Decimal::new(12345, 2));
    let fixed: sbe_feature_tour::FixedPrice = dec.price_as()?;
    assert_eq!(fixed.mantissa, 12345);
    assert_eq!(fixed.exponent, -2);
    Ok(())
}
