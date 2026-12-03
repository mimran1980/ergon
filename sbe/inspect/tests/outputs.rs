//! The three outputs (spec 6.7): `compact` is one line per message, `pretty`
//! puts the match class and evidence on the first line, `json` is one valid
//! JSON object per record per line; printed strings are escaped (6.8).

mod common;

use common::{TestResult, car_sample, catalogue, order_sample};
use ergo_sbe_inspect::Inspector;

/// A NaN prints as `NaN` only with the canonical quiet bits; any other NaN
/// keeps its sign and payload in the text, so no bit of it is lost.
#[test]
fn a_nan_other_than_the_canonical_one_keeps_its_bits() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let mpg = 35.9f32.to_le_bytes();
    let at = car.windows(4).position(|w| w == mpg).ok_or("no mpg")?;
    for (bits, text) in [
        (0x7fc0_0000u32, "mpg: NaN }"),
        (0x7fc0_0001, "mpg: NaN(0x7fc00001) }"),
        (0xffc0_0000, "mpg: NaN(0xffc00000) }"),
    ] {
        let mut bytes = car.clone();
        bytes.splice(at..at + 4, bits.to_le_bytes());
        let reading = Inspector::new(&catalogue).inspect(&bytes);
        let line = reading.compact().to_string();
        assert!(line.contains(text), "{line}");
        let value = text.trim_start_matches("mpg: ").trim_end_matches(" }");
        assert!(reading.pretty().to_string().contains(value));
        assert!(
            reading.json().to_string().contains(&format!("\"{value}\"")),
            "{value}"
        );
    }
    Ok(())
}

#[test]
fn compact_is_one_line_with_the_match_class_first() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?;
    let line = Inspector::new(&catalogue)
        .inspect(&car.bytes)
        .compact()
        .to_string();
    assert!(!line.contains('\n'), "{line}");
    assert!(
        line.starts_with("Exact Car { serialNumber: 1234, "),
        "{line}"
    );
    Ok(())
}

#[test]
fn pretty_puts_one_field_per_line_under_a_header_line() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?;
    let text = Inspector::new(&catalogue)
        .inspect(&car.bytes)
        .pretty()
        .to_string();
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    assert!(first.starts_with("Car  Exact  schema 1 v1"), "{first}");
    assert!(first.contains("evidence: "), "{first}");
    assert!(text.contains("\n  serialNumber: 1234\n"), "{text}");
    assert!(text.contains("\n  fuelFigures: 2 entries\n"), "{text}");
    assert!(text.contains("\n      speed: 30\n"), "{text}");
    Ok(())
}

#[test]
fn pretty_with_shows_a_fields_own_text_beside_its_value() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?;
    let reading = Inspector::new(&catalogue).inspect(&car.bytes);
    let text = reading
        .pretty_with(&|path: &str, _field: &ergo_sbe_inspect::Field<'_>| {
            (path == "serialNumber").then(|| "1234 -> a number".to_string())
        })
        .to_string();
    assert!(
        text.contains("\n  serialNumber: 1234 -> a number\n"),
        "{text}"
    );
    // The fields with no text of their own keep their plain value.
    assert!(text.contains("\n  vehicleCode: \"ABCDEF\"\n"), "{text}");
    Ok(())
}

#[test]
fn json_is_one_valid_object_per_record_line() -> TestResult {
    let catalogue = catalogue()?;
    let mut bytes = car_sample()?.bytes;
    bytes.extend_from_slice(&order_sample(Some(5))?.bytes);
    let text = Inspector::new(&catalogue)
        .inspect(&bytes)
        .json()
        .to_string();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    let car: serde_json::Value = serde_json::from_str(lines[0])?;
    assert_eq!(car["class"], "Exact");
    assert_eq!(car["message"], "Car");
    assert_eq!(car["schema"]["id"], 1);
    assert_eq!(car["fields"]["serialNumber"], 1234);
    assert_eq!(car["fields"]["vehicleCode"], "ABCDEF");
    assert_eq!(car["fields"]["fuelFigures"][1]["mpg"], 25.0);
    assert_eq!(car["fields"]["engine"]["maxRpm"], "9000");
    let order: serde_json::Value = serde_json::from_str(lines[1])?;
    assert_eq!(order["fields"]["qty"], 5);
    assert_eq!(order["fields"]["blob"], "0xff007f");
    assert_eq!(order["fields"]["side"], "Sell");
    Ok(())
}

#[test]
fn control_characters_in_payload_text_are_escaped() -> TestResult {
    let catalogue = catalogue()?;
    let mut bytes = order_sample(None)?.bytes;
    // The `text` var data (UTF-8) holds "héllo"; overwrite `h` with ESC.
    let at = bytes
        .windows(2)
        .position(|w| w == [b'h', 0xC3])
        .ok_or("text not found")?;
    bytes[at] = 0x1b;
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    for out in [
        reading.compact().to_string(),
        reading.pretty().to_string(),
        reading.json().to_string(),
    ] {
        assert!(!out.contains('\u{1b}'), "{out:?}");
        assert!(out.contains("1b"), "{out:?}");
    }
    Ok(())
}
