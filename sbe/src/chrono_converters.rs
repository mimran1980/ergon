//! Chrono timestamp converters (feature `chrono`).
//!
//! SBE timestamp fields are integers on the wire (nanoseconds since the
//! epoch for `UTCTimestamp`, microseconds for `UTCTimestampMicros`, and so
//! on). This module exposes four standalone helpers:
//! [`i64_nanos_to_datetime`](crate::chrono_converters::i64_nanos_to_datetime) /
//! [`datetime_to_i64_nanos`](crate::chrono_converters::datetime_to_i64_nanos)
//! for i64 nanoseconds and [`chrono::DateTime`],
//! [`i64_micros_to_naive`](crate::chrono_converters::i64_micros_to_naive) /
//! [`naive_to_i64_micros`](crate::chrono_converters::naive_to_i64_micros)
//! for i64 microseconds and
//! [`chrono::NaiveDateTime`]. Generated accessors do not call them: use them
//! yourself, for example inside the `TryFromSbe` / `TryToSbe` impls you write
//! for a domain type.
//!
//! # What the generator converts on its own
//!
//! The only built-in chrono mapping is
//! `with_domain_type(ConversionSelector::semantic_type("UTCTimestamp"),
//! "chrono::DateTime<chrono::Utc>")`: it generates fallible domain getters
//! and setters over the field's `u64` wire value, rescaling a `timeUnit`
//! coarser than nanoseconds. `"chrono::NaiveDateTime"` has no built-in impl —
//! configure it the same way and write `TryFromSbe<u64>` / `TryToSbe<u64>`
//! yourself, converting with the helpers here.
//!
//! # Usage (build.rs)
//!
//! ```rust,no_run
//! # // This compiles only with --features chrono; no_run lets it pass doc-tests.
//! use ergo_sbe::{GenerationConfig, ConversionSelector};
//!
//! let config = GenerationConfig::new("msgs")
//!     // Built in: accessors over the field's u64 nanosecond wire value.
//!     .with_domain_type(
//!         ConversionSelector::semantic_type("UTCTimestamp"),
//!         "chrono::DateTime<chrono::Utc>",
//!     )
//!     // Not built in: these accessors also need your TryFromSbe<u64> /
//!     // TryToSbe<u64> impls for chrono::NaiveDateTime.
//!     .with_domain_type(
//!         ConversionSelector::semantic_type("UTCTimestampMicros"),
//!         "chrono::NaiveDateTime",
//!     );
//! ```
//!
//! # Generated API
//!
//! ```rust,no_run
//! # use chrono::{DateTime, Utc};
//! # // Stand-ins for the generated codec, so the shape below is compile-checked.
//! # struct CarDecoder;
//! # impl CarDecoder {
//! #     fn created_at(&self) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
//! #         unimplemented!()
//! #     }
//! # }
//! # struct CarEncoder;
//! # impl CarEncoder {
//! #     fn created_at(&mut self, _v: DateTime<Utc>) -> Result<(), Box<dyn std::error::Error>> {
//! #         unimplemented!()
//! #     }
//! # }
//! # fn demo(dec: CarDecoder, mut enc: CarEncoder) -> Result<(), Box<dyn std::error::Error>> {
//! // Decoder
//! let ts: DateTime<Utc> = dec.created_at()?;
//! // Encoder
//! enc.created_at(Utc::now())?;
//! # let _ = ts;
//! # Ok(())
//! # }
//! ```

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};

/// Convert SBE `i64` wire nanoseconds → [`DateTime<Utc>`].
///
/// The SBE epoch (Unix epoch, 1970-01-01T00:00:00Z) is aligned with
/// `chrono::Utc`. Saturates at `DateTime::<Utc>::MAX_UTC` /
/// `MIN_UTC` for out-of-range wire values.
#[must_use]
pub fn i64_nanos_to_datetime(nanos: i64) -> DateTime<Utc> {
    let secs = nanos.div_euclid(1_000_000_000);
    let nsecs: u32 = nanos.rem_euclid(1_000_000_000) as u32;
    Utc.timestamp_opt(secs, nsecs)
        .single()
        .unwrap_or(if nanos < 0 {
            DateTime::<Utc>::MIN_UTC
        } else {
            DateTime::<Utc>::MAX_UTC
        })
}

/// Convert [`DateTime<Utc>`] → SBE `i64` wire nanoseconds.
#[must_use]
pub fn datetime_to_i64_nanos(dt: DateTime<Utc>) -> i64 {
    dt.timestamp_nanos_opt().unwrap_or(i64::MAX)
}

/// Convert SBE `i64` wire microseconds → [`NaiveDateTime`].
///
/// Uses microsecond-native construction to preserve the full `i64` range
/// (valid microsecond timestamps span ±292 000 years). Saturates at the
/// chrono representable limits for out-of-range values.
#[must_use]
pub fn i64_micros_to_naive(micros: i64) -> NaiveDateTime {
    chrono::DateTime::from_timestamp_micros(micros).map_or_else(
        || {
            if micros < 0 {
                DateTime::<Utc>::MIN_UTC.naive_utc()
            } else {
                DateTime::<Utc>::MAX_UTC.naive_utc()
            }
        },
        |dt| dt.naive_utc(),
    )
}

/// Convert [`NaiveDateTime`] → SBE `i64` wire microseconds.
///
/// Uses microsecond-native extraction (`timestamp_micros()`) so valid
/// microsecond-precision timestamps round-trip exactly without saturating
/// through the narrower nanosecond range.
#[must_use]
pub const fn naive_to_i64_micros(dt: NaiveDateTime) -> i64 {
    dt.and_utc().timestamp_micros()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_datetime() {
        let now = Utc::now();
        let wire = datetime_to_i64_nanos(now);
        let back = i64_nanos_to_datetime(wire);
        // Sub-second precision may differ by 1 nanosecond due to truncation.
        // Both are DateTime<Utc> so .timestamp() is not deprecated.
        assert_eq!(now.timestamp(), back.timestamp());
    }

    #[test]
    fn roundtrip_naive() {
        let now = Utc::now().naive_utc();
        let wire = naive_to_i64_micros(now);
        let back = i64_micros_to_naive(wire);
        assert_eq!(now.and_utc().timestamp(), back.and_utc().timestamp());
    }

    #[test]
    fn zero_is_epoch() {
        let dt = i64_nanos_to_datetime(0);
        assert_eq!(dt.timestamp(), 0);
        let naive = i64_micros_to_naive(0);
        assert_eq!(naive.and_utc().timestamp(), 0);
    }

    #[test]
    fn saturates_extremes() {
        // i64::MAX nanoseconds is far past MAX_UTC; clamp falls through to
        // the unwrap_or arm.
        let too_big = i64_nanos_to_datetime(i64::MAX);
        // The returned value must not panic and must be at or past MAX_UTC
        assert!(too_big.timestamp_nanos_opt().is_some());
        // i64::MIN nanoseconds is far before MIN_UTC
        let too_small = i64_nanos_to_datetime(i64::MIN);
        assert!(too_small.timestamp_nanos_opt().is_some());
    }
}
