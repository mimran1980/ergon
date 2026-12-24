//! Timestamp conversion patterns: build.rs config for UTCTimestamp fields,
//! the same conversion by hand, and the domain getter on a decoded frame.
//! Compiled against the tour_codec by the book-fence test.

// ANCHOR: timestamp_config
use ergo_sbe::{GenerationConfig, ConversionSelector};
// build.rs: the built-in conversion, for every UTCTimestamp field.
let config = GenerationConfig::new("msgs")
    .with_domain_type(
        ConversionSelector::semantic_type("UTCTimestamp"),
        "jiff::Timestamp");
// ANCHOR_END: timestamp_config

// ANCHOR: timestamp_adapter_nanos
use jiff::Timestamp;
// The same conversion by hand, from raw nanoseconds:
fn _nanos_to_timestamp(wire_nanos: u64) -> Option<Timestamp> {
    Timestamp::from_nanosecond(i128::from(wire_nanos)).ok()
}
// ANCHOR_END: timestamp_adapter_nanos

// ANCHOR: timestamp_encode_decode
// Encode a timestamp (field configured with UTCTimestamp domain type):
let mut buf = [0u8; HeartbeatEncoder::compute_length_with_header()];
let len = HeartbeatEncoder::try_wrap_and_apply_header(&mut buf, 0)?
    .fixed(&HeartbeatFixedFields { sequence: 7, timestamp: 1_720_000_000_000_000_000 })
    .encoded_length_with_header();
// Decode. The domain getter is fallible:
let dec = HeartbeatDecoder::try_from(&buf[..len])?;
let ts: Timestamp = dec.timestamp()?;
assert_eq!(ts.as_nanosecond(), 1_720_000_000_000_000_000);
// ANCHOR_END: timestamp_encode_decode
