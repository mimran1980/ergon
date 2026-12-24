//! jiff timestamp helpers (feature `jiff`).
//!
//! SBE timestamp fields are integers on the wire, counted from the Unix epoch in
//! UTC. These four helpers turn raw `i64` nanoseconds or microseconds into a
//! [`jiff::Timestamp`] and back:
//!
//! - [`i64_nanos_to_timestamp`](crate::jiff_converters::i64_nanos_to_timestamp) /
//!   [`timestamp_to_i64_nanos`](crate::jiff_converters::timestamp_to_i64_nanos)
//! - [`i64_micros_to_timestamp`](crate::jiff_converters::i64_micros_to_timestamp) /
//!   [`timestamp_to_i64_micros`](crate::jiff_converters::timestamp_to_i64_micros)
//!
//! Keep raw integers on the hot path and convert where a person reads the value.
//! Generated accessors do not call these helpers: use them yourself, for example
//! inside the `TryFromSbe` / `TryToSbe` impls you write for a type of your own.
//!
//! # What the generator converts on its own
//!
//! `with_domain_type(ConversionSelector::semantic_type("UTCTimestamp"),
//! "jiff::Timestamp")` generates fallible domain getters and setters over the
//! field's `uint64` or `int64` wire value, rescaling a `timeUnit` coarser than
//! nanoseconds. It needs no ergo-sbe feature, only `jiff` in your own crate.
//!
//! # Range
//!
//! | Type | Covers |
//! |---|---|
//! | [`jiff::Timestamp`] | years -9999 to 9999 |
//! | `i64` nanoseconds (the built-in on an `int64` field) | 1677 to 2262: every value converts exactly |
//! | `i64` microseconds | about 290,000 years either way: outside jiff's years the helper saturates |
//! | `u64` nanoseconds (the built-in on a `uint64` field) | 1970 to 2554 |
//!
//! To be told about an out-of-range value instead of saturating, call
//! `jiff::Timestamp::from_microsecond`.
//!
//! # Usage (build.rs)
//!
//! ```rust
//! use ergo_sbe::{ConversionSelector, GenerationConfig};
//!
//! let config = GenerationConfig::new("msgs").with_domain_type(
//!     ConversionSelector::semantic_type("UTCTimestamp"),
//!     "jiff::Timestamp",
//! );
//! ```
//!
//! # Generated API
//!
//! ```rust,no_run
//! # use jiff::Timestamp;
//! # // Stand-ins for the generated codec, so the shape below is compile-checked.
//! # struct CarDecoder;
//! # impl CarDecoder {
//! #     fn created_at(&self) -> Result<Timestamp, Box<dyn std::error::Error>> {
//! #         unimplemented!()
//! #     }
//! # }
//! # struct CarEncoder;
//! # impl CarEncoder {
//! #     fn created_at(&mut self, _v: Timestamp) -> Result<(), Box<dyn std::error::Error>> {
//! #         unimplemented!()
//! #     }
//! # }
//! # fn demo(dec: CarDecoder, mut enc: CarEncoder) -> Result<(), Box<dyn std::error::Error>> {
//! // Decoder
//! let ts: Timestamp = dec.created_at()?;
//! // Encoder
//! enc.created_at(ts)?;
//! # Ok(())
//! # }
//! ```

use jiff::Timestamp;

/// The end of jiff's range on one side of the epoch.
const fn limit(negative: bool) -> Timestamp {
    if negative {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    }
}

/// SBE `i64` wire nanoseconds since the Unix epoch → [`Timestamp`].
///
/// Exact for every `i64`: they cover 1677 to 2262, inside jiff's range.
#[must_use]
#[inline]
pub fn i64_nanos_to_timestamp(nanos: i64) -> Timestamp {
    // Both halves carry the sign of `nanos`, as `Timestamp::new` expects.
    Timestamp::new(nanos / 1_000_000_000, (nanos % 1_000_000_000) as i32)
        .unwrap_or_else(|_| limit(nanos < 0))
}

/// [`Timestamp`] → SBE `i64` wire nanoseconds since the Unix epoch.
///
/// Saturates: `i64::MIN` before 1677, `i64::MAX` after 2262.
#[must_use]
#[inline]
pub fn timestamp_to_i64_nanos(ts: Timestamp) -> i64 {
    // The clamp makes the cast exact.
    ts.as_nanosecond()
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// SBE `i64` wire microseconds since the Unix epoch → [`Timestamp`].
///
/// A microsecond stamp (`UTCTimestampMicros`, or `timeUnit="microsecond"`) counts
/// from the Unix epoch in UTC, so it names one instant. That is a [`Timestamp`],
/// not a `jiff::civil::DateTime`, which is a wall-clock reading with no zone.
/// `jiff::tz::Offset::UTC.to_datetime(ts)` gives the UTC wall clock.
///
/// Saturates at [`Timestamp::MIN`] and [`Timestamp::MAX`] (years -9999 and 9999),
/// which is narrower than `i64` microseconds reach.
#[must_use]
#[inline]
pub fn i64_micros_to_timestamp(micros: i64) -> Timestamp {
    Timestamp::from_microsecond(micros).unwrap_or_else(|_| limit(micros < 0))
}

/// [`Timestamp`] → SBE `i64` wire microseconds since the Unix epoch.
///
/// Every `Timestamp` fits. Digits finer than a microsecond are dropped toward the
/// past, so one nanosecond before 1970 is -1.
#[must_use]
#[inline]
pub fn timestamp_to_i64_micros(ts: Timestamp) -> i64 {
    // `as_microsecond` truncates toward zero: step back over a negative remainder.
    ts.as_microsecond() - i64::from(ts.subsec_nanosecond() % 1_000 < 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_timestamp() {
        let wire = 1_720_000_000_123_456_789;
        assert_eq!(timestamp_to_i64_nanos(i64_nanos_to_timestamp(wire)), wire);
    }

    #[test]
    fn roundtrip_timestamp_micros() {
        let wire = 1_720_000_000_123_456;
        assert_eq!(timestamp_to_i64_micros(i64_micros_to_timestamp(wire)), wire);
    }

    #[test]
    fn zero_is_epoch() {
        assert_eq!(i64_nanos_to_timestamp(0), Timestamp::UNIX_EPOCH);
        assert_eq!(i64_micros_to_timestamp(0), Timestamp::UNIX_EPOCH);
    }

    #[test]
    fn saturates_extremes() {
        // Nanoseconds always fit, so the ends are exact.
        for nanos in [i64::MIN, i64::MAX] {
            assert_eq!(
                i64_nanos_to_timestamp(nanos).as_nanosecond(),
                i128::from(nanos)
            );
        }
        assert_eq!(i64_micros_to_timestamp(i64::MAX), Timestamp::MAX);
        assert_eq!(i64_micros_to_timestamp(i64::MIN), Timestamp::MIN);
        assert_eq!(timestamp_to_i64_nanos(Timestamp::MAX), i64::MAX);
        assert_eq!(timestamp_to_i64_nanos(Timestamp::MIN), i64::MIN);
    }
}
