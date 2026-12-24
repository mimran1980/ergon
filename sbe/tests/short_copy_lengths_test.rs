//! Every length around the short-copy, text-trim and bulk-decode fast paths.
//!
//! Those paths pick a chunk size from the length, so a mistake shows at one length
//! only. Each test walks all lengths past the largest chunk and compares with the
//! plain definition of the operation.

mod common;

#[allow(
    missing_docs,
    non_camel_case_types,
    unsafe_code,
    unused,
    clippy::all,
    clippy::nursery,
    clippy::pedantic,
    clippy::restriction
)]
mod car {
    include!("./golden/car_example.rs");
}

use car::sbe_rt::{DecodeError, EncodeError, decode_fixed_text, encode_fixed_text};
use car::{
    BooleanType, BoostType, Booster, CarDecoder, CarEncoder, CarFixedFields, Engine, Model,
    OptionalExtras, PerformanceFiguresAccelerationDecoder, PerformanceFiguresAccelerationEntry,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn car_fields() -> CarFixedFields {
    CarFixedFields {
        serial_number: 1,
        model_year: 2,
        available: BooleanType::T,
        code: Model::A,
        some_numbers: [1, 2, 3, 4],
        vehicle_code: *b"abcdef",
        extras: OptionalExtras(0),
        engine: Engine::new(
            1,
            2,
            *b"abc",
            1,
            BooleanType::T,
            Booster::new(BoostType::TURBO, 1),
        ),
    }
}

/// Bytes that differ from their neighbours, so a shifted copy cannot pass.
fn payload(len: usize, seed: u8) -> Result<Vec<u8>, std::num::TryFromIntError> {
    (0..len)
        .map(|i| u8::try_from(i % 97).map(|b| b ^ seed))
        .collect()
}

#[test]
fn var_data_of_every_short_length_round_trips() -> TestResult {
    for len in 0..=70 {
        let (usage, maker, model, code) = (
            payload(len, 0)?,
            payload(70 - len, 1)?,
            payload(len, 2)?,
            payload(len / 2, 3)?,
        );
        let mut buf = [0xEE_u8; 512];
        let written = CarEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&car_fields())
            .fuel_figures(1, |g| g.add(|e| e.usage_description(&usage)))?
            .performance_figures(0, |_| Ok(()))?
            .manufacturer(&maker)?
            .model_from(model.as_slice())?
            .activation_code(&code)?
            .encoded_length_with_header();

        let car = CarDecoder::try_decode(&buf[..written], 0)?;
        let entry = car.fuel_figures()?.next().ok_or("one entry")??;
        assert_eq!(entry.usage_description()?, usage);
        assert_eq!(car.manufacturer()?, maker);
        assert_eq!(car.model()?, model);
        assert_eq!(car.activation_code()?, code);
        assert!(
            buf[written..].iter().all(|b| *b == 0xEE),
            "wrote past {len}"
        );
    }
    Ok(())
}

/// Run `write` on a buffer of exactly `len` bytes; the bytes either side must not change.
fn write_exactly(
    len: usize,
    write: impl FnOnce(&mut [u8]) -> Result<(), EncodeError>,
) -> Result<Vec<u8>, EncodeError> {
    const GUARD: usize = 64;
    let mut backing = vec![0xEE_u8; GUARD + len + GUARD];
    write(&mut backing[GUARD..GUARD + len])?;
    let (before, rest) = backing.split_at(GUARD);
    let (frame, after) = rest.split_at(len);
    assert_eq!(before, [0xEE; GUARD], "wrote before the buffer");
    assert_eq!(after, [0xEE; GUARD], "wrote past the buffer");
    Ok(frame.to_vec())
}

type LastPayload =
    for<'a> fn(car::CarAfterModel<'a>, &str) -> Result<car::CarComplete<'a>, EncodeError>;

#[test]
fn the_last_payload_of_every_length_stays_in_an_exact_buffer() -> TestResult {
    let setters: [LastPayload; 5] = [
        |stage, text| stage.activation_code(text.as_bytes()),
        |stage, text| stage.activation_code_unchecked(text.as_bytes()),
        |stage, text| stage.activation_code_from(text.as_bytes()),
        |stage, text| stage.activation_code_from(text),
        |stage, text| stage.activation_code_as_str(text),
    ];
    let empty_frame = 8 + 45 + 4 + 4 + 3 * 4;
    let mut empty = Vec::new();
    for len in 0..=70 {
        let text: String = ('0'..='z').take(len).collect();
        assert_eq!(text.len(), len);
        for setter in setters {
            let frame = write_exactly(empty_frame + len, |buf| {
                let stage = CarEncoder::wrap_and_apply_header(buf, 0)
                    .fixed(&car_fields())
                    .fuel_figures(0, |_| Ok(()))?
                    .performance_figures(0, |_| Ok(()))?
                    .manufacturer(b"")?
                    .model(b"")?;
                setter(stage, &text).map(|_| ())
            })?;
            let car = CarDecoder::try_decode(&frame, 0)?;
            assert_eq!(car.activation_code_as_str()?, text);
            if len == 0 {
                empty.clone_from(&frame);
            }
            let before_length = empty_frame - 4;
            assert_eq!(
                frame[..before_length],
                empty[..before_length],
                "earlier fields changed"
            );
        }
        for as_str in [false, true] {
            let entry = write_exactly(6 + 4 + len, |buf| {
                car::FuelFiguresEncoder::wrap(buf, 0, 1).add(|e| {
                    if as_str {
                        e.usage_description_as_str(&text)
                    } else {
                        e.usage_description(text.as_bytes())
                    }
                })
            })?;
            assert_eq!(&entry[10..], text.as_bytes());
        }
    }
    Ok(())
}

fn check_fixed_text<const N: usize>() -> TestResult {
    for len in 0..=N {
        let text: String = ('a'..='z').cycle().take(len).collect();
        let field = encode_fixed_text::<N>("f", &text, true)?;
        assert_eq!(&field[..len], text.as_bytes());
        assert!(field[len..].iter().all(|b| *b == 0));
        for ascii in [true, false] {
            assert_eq!(decode_fixed_text("f", &field, ascii)?, text);
        }
        // A zero inside the text is text; only the trailing run is padding.
        for hole in 0..len.saturating_sub(1) {
            let mut holed = field;
            holed[hole] = 0;
            assert_eq!(
                decode_fixed_text("f", &holed, true)?.as_bytes(),
                &holed[..len]
            );
        }
        for bad in 0..len {
            let mut high = field;
            high[bad] = 0x80;
            assert_eq!(
                decode_fixed_text("f", &high, true),
                Err(DecodeError::InvalidAscii { field: "f" })
            );
            assert_eq!(
                decode_fixed_text("f", &high, false),
                core::str::from_utf8(&high[..len])
                    .map_err(|error| DecodeError::InvalidUtf8 { field: "f", error })
            );
        }
    }
    Ok(())
}

#[test]
fn fixed_text_of_every_length_trims_and_validates() -> TestResult {
    check_fixed_text::<1>()?;
    check_fixed_text::<3>()?;
    check_fixed_text::<8>()?;
    check_fixed_text::<12>()?;
    check_fixed_text::<16>()?;
    check_fixed_text::<20>()?;
    check_fixed_text::<33>()?;
    let field = encode_fixed_text::<16>("f", "h\u{e9}llo", false)?;
    assert_eq!(decode_fixed_text("f", &field, false)?, "h\u{e9}llo");
    Ok(())
}

#[test]
fn bulk_decode_equals_iteration_at_every_stride() -> TestResult {
    // The schema's entry is 6 bytes; a later version of it may send more.
    for stride in 6_u16..=12 {
        for count in 0_u16..=5 {
            let mut frame = Vec::new();
            frame.extend_from_slice(&stride.to_le_bytes());
            frame.extend_from_slice(&count.to_le_bytes());
            for i in 0..count {
                let mut entry = vec![0xEE_u8; usize::from(stride)];
                entry[..2].copy_from_slice(&(100 + i).to_le_bytes());
                entry[2..6].copy_from_slice(&f32::from(i).to_le_bytes());
                frame.extend_from_slice(&entry);
            }
            for skip in 0..=usize::from(count) {
                let mut group = PerformanceFiguresAccelerationDecoder::wrap(&frame, 0, 0)?;
                group.skip_n(skip)?;
                let expected: Vec<_> = PerformanceFiguresAccelerationDecoder::wrap(&frame, 0, 0)?
                    .skip(skip)
                    .map(|e| PerformanceFiguresAccelerationEntry {
                        mph: e.mph(),
                        seconds: e.seconds(),
                    })
                    .collect();
                assert_eq!(group.bulk_decode()?, expected);
                assert!(group.next().is_none(), "bulk decode consumes the group");
                assert_eq!(group.rewind().bulk_decode()?.len(), usize::from(count));
            }
        }
    }
    // An empty group may leave its block length at zero.
    assert_eq!(
        PerformanceFiguresAccelerationDecoder::wrap(&[0; 4], 0, 0)?.bulk_decode()?,
        []
    );
    Ok(())
}

/// An entry may take no bytes at all: constant fields, or a composite of constants,
/// which is a field of the row. The count alone says how many there are.
#[test]
fn bulk_decode_of_zero_width_entries_yields_the_count() -> TestResult {
    let xml = r#"<messageSchema package="konst" id="1" version="0" byteOrder="littleEndian">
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
    <type name="Seven" primitiveType="uint8" presence="constant">7</type>
    <composite name="Unit">
      <type name="scale" primitiveType="uint8" presence="constant">9</type>
    </composite>
  </types>
  <message name="M" id="1" blockLength="0">
    <group name="rows" id="1" dimensionType="groupSizeEncoding">
      <field name="seven" id="2" type="Seven"/>
    </group>
    <group name="units" id="3" dimensionType="groupSizeEncoding">
      <field name="unit" id="4" type="Unit"/>
    </group>
    <group name="padded" id="5" dimensionType="groupSizeEncoding" blockLength="3">
      <field name="unit" id="6" type="Unit"/>
    </group>
  </message>
</messageSchema>"#;
    let schema = ergo_sbe::Schema::from_ir(ergo_sbe::parse(ergo_sbe::SchemaSource::xml(xml))?);
    let modules =
        ergo_sbe::Generator::new(ergo_sbe::GenerationConfig::new("konst")).generate(&schema)?;
    let source = &modules.modules().next().ok_or("one module")?.source;
    common::compile_and_run(
        "bulk_zero_width",
        source,
        r"
        for stride in [0u8, 3] {
            for count in [0u8, 4] {
                let frame = [stride, 0, count, 0, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9];
                let n = usize::from(count);
                assert_eq!(RowsDecoder::wrap(&frame, 0, 0)?.bulk_decode()?.len(), n);
                let units = UnitsDecoder::wrap(&frame, 0, 0)?.bulk_decode()?;
                assert_eq!(units, vec![UnitsEntry { unit: Unit([]) }; n]);
                let padded = PaddedDecoder::wrap(&frame, 0, 0)?.bulk_decode()?;
                assert_eq!(padded, vec![PaddedEntry { unit: Unit([]) }; n]);
            }
        }
        ",
    );
    Ok(())
}
