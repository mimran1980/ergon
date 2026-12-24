//! Keep chrono: your own `TryFromSbe` / `TryToSbe` impls for
//! `chrono::DateTime<Utc>`. They write the same bytes as the built-in
//! conversion of ergo-sbe 0.1.46 did.

// ANCHOR: chrono_config
// build.rs: `manual`, because you write the impls.
use ergo_sbe::{ConversionSelector, GenerationConfig};

let config = GenerationConfig::new("msgs").with_manual_domain_type(
    ConversionSelector::semantic_type("UTCTimestamp"),
    "chrono::DateTime<chrono::Utc>",
);
// ANCHOR_END: chrono_config

// ANCHOR: chrono_impls
// In your crate, next to the generated module. `TryFromSbe` and `TryToSbe` are
// that module's own traits: `use msgs::{TryFromSbe, TryToSbe};`
use chrono::{DateTime, Utc};

impl TryFromSbe<u64> for DateTime<Utc> {
    type Error = &'static str;
    fn try_from_sbe(wire: u64) -> Result<Self, Self::Error> {
        let secs = (wire / 1_000_000_000) as i64;
        let nanos = (wire % 1_000_000_000) as u32;
        DateTime::from_timestamp(secs, nanos).ok_or("timestamp out of range for DateTime<Utc>")
    }
}

impl TryToSbe<u64> for DateTime<Utc> {
    type Error = &'static str;
    fn try_to_sbe(&self) -> Result<u64, Self::Error> {
        let nanos = self.timestamp_nanos_opt().ok_or("timestamp_nanos overflow")?;
        u64::try_from(nanos).map_err(|_| "timestamp before 1970")
    }
}
// ANCHOR_END: chrono_impls
