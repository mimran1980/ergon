//! The built-in converters: what a number means when the schema or the name
//! says so.
//!
//! Every converter takes the raw value and returns what it means, or `None`
//! when the value is not the kind it converts.

use std::sync::Arc;

use super::{Converter, How, Interpreted, Kind, Value};
use crate::interpret::rules::Unit;
use crate::tables;

/// A UTC timestamp from seconds since the epoch.
#[must_use]
pub fn epoch_s() -> Converter {
    epoch(Unit::Seconds)
}

/// A UTC timestamp from milliseconds since the epoch.
#[must_use]
pub fn epoch_ms() -> Converter {
    epoch(Unit::Millis)
}

/// A UTC timestamp from microseconds since the epoch.
#[must_use]
pub fn epoch_us() -> Converter {
    epoch(Unit::Micros)
}

/// A UTC timestamp from nanoseconds since the epoch.
#[must_use]
pub fn epoch_ns() -> Converter {
    epoch(Unit::Nanos)
}

/// A UTC timestamp from a count of `unit` since the epoch.
pub(super) fn epoch(unit: Unit) -> Converter {
    Arc::new(move |value| {
        let raw = value.as_integer()?;
        Some(Interpreted {
            value: stamp(raw, unit)?,
            kind: Kind::Timestamp,
            how: How::Converter,
            unit: Some(unit.as_str().to_string()),
        })
    })
}

/// A decimal scaled by a power of ten: `123450000000` with `-8` is `1234.5`.
#[must_use]
pub fn scaled(exponent: i32) -> Converter {
    let exponent = exponent.clamp(-18, 18);
    Arc::new(move |value| {
        let text = shift_point(&number(&value)?, exponent);
        Some(Interpreted {
            value: text,
            kind: Kind::Decimal,
            how: How::Converter,
            unit: Some(format!("1e{exponent}")),
        })
    })
}

/// A decimal with a fixed number of decimal places: `1230` with `2` is
/// `12.30`.
#[must_use]
pub fn plain(decimals: u32) -> Converter {
    let decimals = decimals.min(18);
    Arc::new(move |value| {
        let text = match &value {
            Value::Int(x) => plain_text(i128::from(*x), decimals),
            Value::UInt(x) => plain_text(i128::from(*x), decimals),
            // A float has its own places: the point moves, nothing is rounded.
            _ => shift_point(&number(&value)?, -i32::try_from(decimals).unwrap_or(0)),
        };
        Some(Interpreted {
            value: text,
            kind: Kind::Decimal,
            how: How::Converter,
            unit: Some(format!("1e-{decimals}")),
        })
    })
}

/// An enum's name.
#[must_use]
pub fn enum_name() -> Converter {
    Arc::new(|value| match value {
        Value::Enum {
            name: Some(name), ..
        } => Some(Interpreted {
            value: name,
            kind: Kind::Enum,
            how: How::Converter,
            unit: None,
        }),
        Value::Enum { name: None, raw } => Some(Interpreted {
            value: format!("invalid({raw})"),
            kind: Kind::Enum,
            how: How::Converter,
            unit: None,
        }),
        _ => None,
    })
}

/// The names of the bits a set has set.
#[must_use]
pub fn flags() -> Converter {
    Arc::new(|value| match value {
        Value::Flags { names, .. } => Some(Interpreted {
            value: names.join("|"),
            kind: Kind::Flags,
            how: How::Converter,
            unit: None,
        }),
        _ => None,
    })
}

/// Basis points: `25` is `25 bps`.
#[must_use]
pub fn bps() -> Converter {
    Arc::new(|value| {
        let raw = value.as_integer()?;
        Some(Interpreted {
            value: format!("{raw} bps"),
            kind: Kind::Bps,
            how: How::Converter,
            unit: None,
        })
    })
}

/// A percentage: `1250` is `12.50%`.
#[must_use]
pub fn percent() -> Converter {
    Arc::new(|value| {
        let raw = value.as_integer()?;
        Some(Interpreted {
            value: format!("{}%", plain_text(raw, 2)),
            kind: Kind::Percent,
            how: How::Converter,
            unit: None,
        })
    })
}

/// Hexadecimal: `31` is `0x1f`.
#[must_use]
pub fn hex() -> Converter {
    Arc::new(|value| {
        let raw = value.as_integer()?;
        Some(Interpreted {
            value: format!("{raw:#x}"),
            kind: Kind::Hex,
            how: How::Converter,
            unit: None,
        })
    })
}

/// A duration in milliseconds: `1500` is `1.5s`.
#[must_use]
pub fn duration_ms() -> Converter {
    duration(Unit::Millis)
}

/// A duration in microseconds: `1500` is `1.5ms`.
#[must_use]
pub fn duration_us() -> Converter {
    duration(Unit::Micros)
}

/// A duration in nanoseconds: `1500` is `1.5us`.
#[must_use]
pub fn duration_ns() -> Converter {
    duration(Unit::Nanos)
}

/// A length of time, counted in `unit`; from 1000 up it reads in the next
/// larger unit, which seconds do not have.
pub(super) fn duration(unit: Unit) -> Converter {
    let larger = match unit {
        Unit::Seconds => None,
        Unit::Millis => Some("s"),
        Unit::Micros => Some("ms"),
        Unit::Nanos => Some("us"),
    };
    Arc::new(move |value| {
        let raw = value.as_integer()?;
        let text = larger.filter(|_| raw.unsigned_abs() >= 1000).map_or_else(
            || format!("{raw}{}", unit.as_str()),
            |larger| format!("{}{larger}", shift_point(&raw.to_string(), -3)),
        );
        Some(Interpreted {
            value: text,
            kind: Kind::Duration,
            how: How::Converter,
            unit: None,
        })
    })
}

/// An IPv4 address from a `u32`: `167772161` is `10.0.0.1`.
#[must_use]
pub fn ipv4() -> Converter {
    Arc::new(|value| {
        let raw = match value {
            Value::UInt(x) => x,
            Value::Int(x) => u64::try_from(x).ok()?,
            _ => return None,
        };
        Some(Interpreted {
            value: format!(
                "{}.{}.{}.{}",
                (raw >> 24) & 0xff,
                (raw >> 16) & 0xff,
                (raw >> 8) & 0xff,
                raw & 0xff
            ),
            kind: Kind::Ipv4,
            how: How::Converter,
            unit: None,
        })
    })
}

/// The converter an SBE `semanticType` asks for.
#[must_use]
pub fn by_semantic_type(name: &str, description: Option<&str>) -> Option<Converter> {
    by_kind_name(name, description)
}

/// The converter the name of a schema type asks for.
#[must_use]
pub fn by_type_name(name: &str, description: Option<&str>) -> Option<Converter> {
    by_kind_name(name, description)
}

/// The converter a field's description asks for.
#[must_use]
pub fn by_description(description: Option<&str>) -> Option<Converter> {
    let text = description?;
    if let Some(unit) = unit_in(text) {
        return Some(if is_duration(text) {
            duration(unit)
        } else {
            epoch(unit)
        });
    }
    if let Some(exponent) = scale_in(text) {
        return Some(scaled(exponent));
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("basis point") || lower.contains("bps") {
        return Some(bps());
    }
    if lower.contains("percent") {
        return Some(percent());
    }
    if lower.contains("hexadecimal") {
        return Some(hex());
    }
    if lower.contains("ipv4") {
        return Some(ipv4());
    }
    None
}

/// The converter a semantic type or a type name asks for.
///
/// A price or a quantity needs its scale: without one the value stays raw.
fn by_kind_name(name: &str, description: Option<&str>) -> Option<Converter> {
    match name {
        "UTCTimestamp" | "UTCTimestampNanos" | "UTCTimestampNanoseconds" => Some(epoch_ns()),
        "UTCTimestampMicros" | "UTCTimestampMicroseconds" => Some(epoch_us()),
        "UTCTimestampMillis" | "UTCTimestampMilliseconds" => Some(epoch_ms()),
        "UTCTimestampSeconds" => Some(epoch_s()),
        "Timestamp" | "Time" => Some(epoch(
            unit_in(description.unwrap_or_default()).unwrap_or(Unit::Nanos),
        )),
        "Price" | "Qty" | "Quantity" | "Amount" | "Decimal" => {
            Some(scaled(scale_in(description.unwrap_or_default())?))
        }
        "Percentage" => Some(percent()),
        "BasisPoint" | "Bps" => Some(bps()),
        "Duration" => Some(duration(
            unit_in(description.unwrap_or_default()).unwrap_or(Unit::Millis),
        )),
        _ => None,
    }
}

/// The UTC time of `raw`, counted in `unit` since the epoch; `None` for one
/// no calendar here holds (past an `i64` of milliseconds).
fn stamp(raw: i128, unit: Unit) -> Option<String> {
    let per_second = i128::from(unit.per_second());
    let seconds = raw.div_euclid(per_second);
    let fraction = raw.rem_euclid(per_second);
    let millis = i64::try_from(seconds.checked_mul(1000)?).ok()?;
    let (year, month, day, hour, minute, second, _) = tables::utc_parts(millis);
    Some(if unit.digits() == 0 {
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
    } else {
        format!(
            "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{fraction:0digits$} UTC",
            digits = unit.digits()
        )
    })
}

/// A number's own digits; `None` for an enum or a set.
fn number(value: &Value) -> Option<String> {
    match value {
        Value::Int(x) => Some(x.to_string()),
        Value::UInt(x) => Some(x.to_string()),
        Value::Float(x) => Some(x.to_string()),
        Value::Double(x) => Some(x.to_string()),
        Value::Enum { .. } | Value::Flags { .. } => None,
    }
}

/// `text`, a number in plain digits, times ten to the `exponent`: the point
/// moves, so no digit is rounded, and zeros that say nothing are dropped.
/// `NaN` and `inf` stay as they are.
fn shift_point(text: &str, exponent: i32) -> String {
    let (sign, digits) = text.strip_prefix('-').map_or(("", text), |d| ("-", d));
    if !digits.starts_with(|c: char| c.is_ascii_digit()) {
        return text.to_string();
    }
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let point = i64::try_from(whole.len())
        .unwrap_or(i64::MAX)
        .saturating_add(i64::from(exponent));
    let mut all = "0".repeat(usize::try_from(-point).unwrap_or(0));
    all.push_str(whole);
    all.push_str(fraction);
    let point = usize::try_from(point).unwrap_or(0);
    all.extend(std::iter::repeat_n('0', point.saturating_sub(all.len())));
    let (whole, fraction) = all.split_at(point);
    let whole = match whole.trim_start_matches('0') {
        "" => "0",
        whole => whole,
    };
    match fraction.trim_end_matches('0') {
        "" => format!("{sign}{whole}"),
        fraction => format!("{sign}{whole}.{fraction}"),
    }
}

/// The value with exactly `decimals` decimal places.
fn plain_text(raw: i128, decimals: u32) -> String {
    let digits = usize::try_from(decimals).unwrap_or(0);
    let divisor = 10i128.pow(decimals);
    let whole = raw / divisor;
    let fraction = (raw % divisor).unsigned_abs();
    let sign = if raw < 0 && whole == 0 { "-" } else { "" };
    if digits == 0 {
        return whole.to_string();
    }
    format!("{sign}{whole}.{fraction:0digits$}")
}

/// The unit a description names, if it names one.
fn unit_in(description: &str) -> Option<Unit> {
    for word in description.split(|c: char| !c.is_ascii_alphanumeric()) {
        // `US` is a country, not microseconds.
        if word == "US" {
            continue;
        }
        match word.to_ascii_lowercase().as_str() {
            "nanoseconds" | "nanosecond" | "nanos" | "ns" => return Some(Unit::Nanos),
            "microseconds" | "microsecond" | "micros" | "us" => return Some(Unit::Micros),
            "milliseconds" | "millisecond" | "millis" | "ms" => return Some(Unit::Millis),
            "seconds" | "second" => return Some(Unit::Seconds),
            _ => {}
        }
    }
    None
}

/// True when a description says the value is a length of time, not a point
/// in time.
fn is_duration(description: &str) -> bool {
    let lower = description.to_ascii_lowercase();
    lower.contains("duration") || lower.contains("elapsed") || lower.contains("latency")
}

/// The scale a description gives: `1e-8`, `10^-8` or `scale 8` is eight
/// decimal places. One outside ±18 is none: the value stays raw.
fn scale_in(description: &str) -> Option<i32> {
    let words: Vec<&str> = description.split_whitespace().collect();
    words
        .iter()
        .enumerate()
        .find_map(|(i, word)| {
            exponent(word).map(Some).or_else(|| {
                matches!(*word, "scale" | "scaled")
                    .then(|| words.get(i + 1)?.parse::<i32>().ok())
                    .flatten()
                    .map(i32::checked_neg)
            })
        })
        .flatten()
        .filter(|e| (-18..=18).contains(e))
}

/// The exponent of a word like `1e-8` or `10^-8`; `code-1` or `5e3` is no
/// scale.
fn exponent(word: &str) -> Option<i32> {
    let trimmed = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '+');
    ["1e", "1E", "10^"]
        .iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::{
        Unit, bps, by_description, by_semantic_type, by_type_name, duration, duration_ms,
        duration_ns, duration_us, enum_name, epoch_ms, epoch_ns, epoch_s, epoch_us, flags, hex,
        ipv4, percent, plain, scaled,
    };
    use crate::interpret::{Kind, Value};

    fn value(converter: &super::Converter, raw: Value) -> Option<String> {
        converter(raw).map(|i| i.value)
    }

    #[test]
    fn an_epoch_converter_prints_the_utc_time() {
        assert_eq!(
            value(&epoch_ms(), Value::Int(1_764_547_200_000)),
            Some("2025-12-01 00:00:00.000 UTC".to_string())
        );
        assert_eq!(
            value(&epoch_s(), Value::Int(1_764_547_200)),
            Some("2025-12-01 00:00:00 UTC".to_string())
        );
        assert_eq!(
            value(&epoch_us(), Value::Int(1_764_547_200_000_000)),
            Some("2025-12-01 00:00:00.000000 UTC".to_string())
        );
        assert_eq!(
            value(&epoch_ns(), Value::Int(1_764_547_200_000_000_000)),
            Some("2025-12-01 00:00:00.000000000 UTC".to_string())
        );
    }

    #[test]
    fn an_epoch_converter_says_its_unit_and_its_kind() {
        let interpreted = epoch_ns()(Value::Int(0));
        assert_eq!(interpreted.as_ref().map(|i| i.kind), Some(Kind::Timestamp));
        assert_eq!(
            interpreted.as_ref().and_then(|i| i.unit.clone()),
            Some("ns".to_string())
        );
    }

    #[test]
    fn an_epoch_converter_leaves_a_value_that_is_not_a_number_alone() {
        assert_eq!(value(&epoch_ms(), Value::Float(1.0)), None);
    }

    #[test]
    fn a_scaled_decimal_drops_the_zeros_it_does_not_need() {
        assert_eq!(
            value(&scaled(-8), Value::Int(123_450_000_000)),
            Some("1234.5".to_string())
        );
        assert_eq!(
            value(&scaled(-8), Value::Int(120_000_000_000)),
            Some("1200".into())
        );
        assert_eq!(value(&scaled(0), Value::Int(1234)), Some("1234".into()));
        assert_eq!(value(&scaled(3), Value::Int(2)), Some("2000".into()));
    }

    #[test]
    fn a_scaled_decimal_rounds_half_away_from_zero() {
        assert_eq!(value(&scaled(-2), Value::Int(1234)), Some("12.34".into()));
        assert_eq!(value(&scaled(-2), Value::Int(1235)), Some("12.35".into()));
        assert_eq!(value(&scaled(-2), Value::Int(1236)), Some("12.36".into()));
        assert_eq!(value(&scaled(-2), Value::Int(-1235)), Some("-12.35".into()));
        assert_eq!(value(&scaled(-2), Value::Int(-1234)), Some("-12.34".into()));
        assert_eq!(value(&scaled(-2), Value::Int(-5)), Some("-0.05".into()));
    }

    #[test]
    fn a_plain_decimal_keeps_its_decimal_places() {
        assert_eq!(value(&plain(2), Value::Int(1230)), Some("12.30".into()));
        assert_eq!(value(&plain(2), Value::Int(1234)), Some("12.34".into()));
        assert_eq!(value(&plain(0), Value::Int(1234)), Some("1234".into()));
    }

    #[test]
    fn an_enum_passes_its_name_through() {
        assert_eq!(
            value(
                &enum_name(),
                Value::Enum {
                    name: Some("BUY".to_string()),
                    raw: 1
                }
            ),
            Some("BUY".to_string())
        );
        assert_eq!(
            value(&enum_name(), Value::Enum { name: None, raw: 7 }),
            Some("invalid(7)".to_string())
        );
    }

    #[test]
    fn a_set_passes_its_bit_names_through() {
        assert_eq!(
            value(
                &flags(),
                Value::Flags {
                    names: vec!["sunRoof".to_string(), "sportsPack".to_string()],
                    raw: 3
                }
            ),
            Some("sunRoof|sportsPack".to_string())
        );
    }

    #[test]
    fn a_rate_has_its_own_scale() {
        assert_eq!(value(&bps(), Value::Int(25)), Some("25 bps".to_string()));
        assert_eq!(
            value(&percent(), Value::Int(1250)),
            Some("12.50%".to_string())
        );
        assert_eq!(bps()(Value::Int(25)).map(|i| i.kind), Some(Kind::Bps));
        assert_eq!(
            percent()(Value::Int(25)).map(|i| i.kind),
            Some(Kind::Percent)
        );
    }

    #[test]
    fn a_number_can_be_hexadecimal_or_an_address() {
        assert_eq!(value(&hex(), Value::UInt(31)), Some("0x1f".to_string()));
        assert_eq!(
            value(&ipv4(), Value::UInt(167_772_161)),
            Some("10.0.0.1".to_string())
        );
    }

    #[test]
    fn a_duration_says_how_long_it_is() {
        assert_eq!(value(&duration_ms(), Value::Int(1500)), Some("1.5s".into()));
        assert_eq!(value(&duration_ms(), Value::Int(2000)), Some("2s".into()));
        assert_eq!(
            value(&duration_us(), Value::Int(1500)),
            Some("1.5ms".into())
        );
        assert_eq!(
            value(&duration_ns(), Value::Int(1500)),
            Some("1.5us".into())
        );
        // Under 1000 it stays in its own unit; seconds have no larger one.
        assert_eq!(value(&duration_ms(), Value::Int(-5)), Some("-5ms".into()));
        let seconds = duration(Unit::Seconds);
        assert_eq!(value(&seconds, Value::Int(1500)), Some("1500s".into()));
    }

    #[test]
    fn a_semantic_type_says_what_the_value_is() {
        let converter = by_semantic_type("UTCTimestamp", None);
        assert_eq!(
            converter.and_then(|c| value(&c, Value::Int(1_764_547_200_000_000_000))),
            Some("2025-12-01 00:00:00.000000000 UTC".to_string())
        );
        assert!(by_semantic_type("UTCTimestampMicros", None).is_some());
        assert!(by_semantic_type("Price", Some("price in 1e-8 USD")).is_some());
        assert!(by_semantic_type("Nothing", None).is_none());
    }

    #[test]
    fn a_type_name_says_what_the_value_is() {
        assert!(by_type_name("UTCTimestamp", None).is_some());
        assert!(by_type_name("Price", Some("price in 1e-8")).is_some());
        assert!(
            by_type_name("Price", None).is_none(),
            "a price needs its scale"
        );
    }

    #[test]
    fn a_description_says_the_unit_or_the_scale() {
        assert_eq!(
            by_description(Some("nanoseconds since the epoch"))
                .and_then(|c| value(&c, Value::Int(1_764_547_200_000_000_000))),
            Some("2025-12-01 00:00:00.000000000 UTC".to_string())
        );
        assert_eq!(
            by_description(Some("price in 1e-8 USD"))
                .and_then(|c| value(&c, Value::Int(123_450_000_000))),
            Some("1234.5".to_string())
        );
        assert_eq!(
            by_description(Some("the spread in basis points"))
                .and_then(|c| value(&c, Value::Int(25))),
            Some("25 bps".to_string())
        );
        assert!(by_description(Some("the model of the car")).is_none());
        assert!(by_description(None).is_none());
    }

    #[test]
    fn zero_is_shown_as_zero_at_any_scale() {
        for exponent in [-18, -2, 0, 2] {
            assert_eq!(
                value(&scaled(exponent), Value::Int(0)),
                Some("0".into()),
                "{exponent}"
            );
        }
        assert_eq!(value(&duration_ms(), Value::Int(0)), Some("0ms".into()));
    }

    #[test]
    fn a_scaled_float_is_never_rounded() {
        let at = |e, x| value(&scaled(e), Value::Double(x));
        assert_eq!(at(0, 1.2345), Some("1.2345".into()));
        assert_eq!(at(2, 1.2345), Some("123.45".into()));
        assert_eq!(at(-2, 1.2345), Some("0.012345".into()));
        assert_eq!(at(-2, -150.0), Some("-1.5".into()));
        assert_eq!(at(3, 2.5), Some("2500".into()));
        assert_eq!(at(-2, f64::NAN), Some("NaN".into()));
        // A float is shown with its own digits, not its widening's.
        assert_eq!(
            value(&scaled(1), Value::Float(1.2345)),
            Some("12.345".into())
        );
        assert_eq!(value(&plain(2), Value::Double(150.0)), Some("1.5".into()));
    }

    #[test]
    fn a_timestamp_out_of_range_is_left_raw() {
        let seconds = Value::Int(-10_000_000_000_000_000);
        assert_eq!(value(&epoch_s(), seconds), None);
        assert_eq!(value(&epoch_ms(), Value::UInt(u64::MAX - 1)), None);
        assert_eq!(value(&epoch_s(), Value::UInt(u64::MAX - 1)), None);
    }

    #[test]
    fn a_description_gives_a_scale_or_a_unit_only_when_it_says_one() {
        for text in [
            "see note-1",
            "error code-2",
            "size 5e3 or less",
            "price in 1e-30",
            "price, scale 30",
            "price, scale -2147483648",
            "price in US dollars",
        ] {
            assert!(by_description(Some(text)).is_none(), "{text}");
        }
        let price = |text| by_description(Some(text)).and_then(|c| value(&c, Value::Int(150)));
        assert_eq!(price("price in 1e-2 US dollars"), Some("1.5".into()));
        assert_eq!(price("price in 10^-2"), Some("1.5".into()));
        assert_eq!(price("price, scale 2"), Some("1.5".into()));
    }
}
