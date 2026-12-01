//! T6: any bytes against the fixture catalogue never panic and never claim
//! more bytes than they were given; any encoded message reads back `Exact`,
//! complete, with the values the generated decoder shows.

mod common;

use common::{catalogue, contains_in_order, messages, parse_message};
use ergo_sbe_inspect::{Catalogue, Inspector, MatchClass, Reading};
use ergo_sbe_inspect_oracle::{car, cluster};
use proptest::prelude::*;

/// The fixture catalogue, loaded once for every case.
fn shared() -> Result<&'static Catalogue, TestCaseError> {
    static CATALOGUE: std::sync::OnceLock<Result<Catalogue, String>> = std::sync::OnceLock::new();
    CATALOGUE
        .get_or_init(|| catalogue().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| TestCaseError::fail(e.clone()))
}

/// The inspector reads `bytes` as one `Exact`, complete message whose
/// `compact` text holds every pair of the generated `display`.
fn reads_back(catalogue: &Catalogue, bytes: &[u8], display: &str) -> Result<(), String> {
    let mut inspector = Inspector::new(catalogue);
    let reading = inspector.inspect(bytes);
    match &reading {
        Reading::Message(m)
            if m.class == MatchClass::Exact && m.is_complete() && m.consumed == bytes.len() =>
        {
            let got = parse_message(&reading.compact().to_string())?;
            contains_in_order(&parse_message(display)?, &got)
        }
        other => Err(format!(
            "not one Exact complete message: {}",
            other.compact()
        )),
    }
}

fn car_bytes(
    serial: u32,
    year: u16,
    speeds: &[(u16, f32)],
    maker: &str,
) -> Result<(Vec<u8>, String), car::sbe_rt::EncodeError> {
    use car::*;
    let count = u16::try_from(speeds.len()).unwrap_or(u16::MAX);
    let len = CarEncoder::compute_length()
        .fuel_figures(count)?
        .performance_figures(0)
        .acceleration(0)?
        .manufacturer(maker.len())?
        .model(0)?
        .encoded_length_with_header();
    let mut bytes = vec![0u8; len];
    let written = CarEncoder::try_wrap_and_apply_header(&mut bytes, 0)?
        .fixed(&CarFixedFields {
            serial_number: serial,
            model_year: year,
            available: BooleanType::F,
            code: Model::C,
            some_numbers: [0; 5],
            vehicle_code: *b"QWERTY",
            extras: OptionalExtras::default(),
            engine: Engine::new(1, 2, *b"XYZ"),
        })
        .fuel_figures(count, |g| {
            for &(speed, mpg) in speeds {
                g.add(|e| {
                    e.speed(speed).mpg(mpg);
                    Ok(())
                })?;
            }
            Ok(())
        })?
        .performance_figures(0, |_| Ok(()))?
        .manufacturer(maker.as_bytes())?
        .model(b"")?
        .encoded_length_with_header();
    bytes.truncate(written);
    let display = CarDecoder::try_decode(&bytes, 0)
        .map(|d| d.to_string())
        .unwrap_or_default();
    Ok((bytes, display))
}

fn session_bytes(
    id: i64,
    member: i32,
    version: Option<i32>,
    detail: &str,
) -> Result<(Vec<u8>, String), cluster::sbe_rt::EncodeError> {
    use cluster::*;
    let len = SessionEventEncoder::compute_encoded_length_with_message_header(detail.len());
    let mut bytes = vec![0u8; len];
    let written = SessionEventEncoder::try_wrap_and_apply_header(&mut bytes, 0)?
        .fixed(&SessionEventFixedFields {
            cluster_session_id: id,
            correlation_id: id.wrapping_mul(3),
            leadership_term_id: 1,
            leader_member_id: member,
            code: EventCode::OK,
            version,
            leader_heartbeat_timeout_ns: Some(10),
        })
        .detail_as_str(detail)?
        .encoded_length_with_header();
    bytes.truncate(written);
    let display = SessionEventDecoder::try_decode(&bytes, 0)
        .map(|d| d.to_string())
        .unwrap_or_default();
    Ok((bytes, display))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn any_bytes_never_panic_or_overclaim(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let mut inspector = Inspector::new(shared()?);
        let reading = inspector.inspect(&bytes);
        for m in messages(&reading) {
            prop_assert!(m.consumed <= bytes.len());
        }
        let _ = (reading.compact().to_string(), reading.pretty().to_string(), reading.json().to_string());
    }

    #[test]
    fn any_encoded_car_reads_back(
        serial in any::<u32>(),
        year in any::<u16>(),
        speeds in proptest::collection::vec((any::<u16>(), -1.0e6f32..1.0e6f32), 0..6),
        maker in "[a-zA-Z0-9 ]{0,24}",
    ) {
        let (bytes, display) = car_bytes(serial, year, &speeds, &maker)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(reads_back(shared()?, &bytes, &display), Ok(()));
    }

    #[test]
    fn any_encoded_session_event_reads_back(
        id in any::<i64>(),
        member in any::<i32>(),
        version in proptest::option::of(1i32..16_777_215),
        detail in "[ -~]{0,40}",
    ) {
        let (bytes, display) = session_bytes(id, member, version, &detail)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(reads_back(shared()?, &bytes, &display), Ok(()));
    }
}
