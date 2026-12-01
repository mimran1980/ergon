//! ergo-sbe-inspect over (schema, bytes): any schema that parses and any
//! bytes never panic, never loop without bound and always render.
//!
//! Input: a little-endian `u16` length, that many bytes of schema XML, then
//! the bytes to inspect. When the XML does not load, the car schema is used.
#![no_main]

use std::sync::OnceLock;

use ergo_sbe_inspect::{Catalogue, Inspector, Limits};
use libfuzzer_sys::fuzz_target;

const CAR: &str = include_str!("../../tests/fixtures/schemas/car.xml");

fn car() -> Option<&'static Catalogue> {
    static CATALOGUE: OnceLock<Option<Catalogue>> = OnceLock::new();
    CATALOGUE
        .get_or_init(|| Catalogue::builder().xml("car", CAR).ok()?.build().ok())
        .as_ref()
}

fuzz_target!(|data: &[u8]| {
    let (length, rest) = match data {
        [a, b, rest @ ..] => (usize::from(u16::from_le_bytes([*a, *b])), rest),
        _ => (0, data),
    };
    let (xml, bytes) = rest.split_at(length.min(rest.len()));
    let own = core::str::from_utf8(xml)
        .ok()
        .and_then(|xml| Catalogue::builder().xml("fuzz", xml).ok())
        .and_then(|builder| builder.build().ok());
    let Some(catalogue) = own.as_ref().or_else(|| car()) else {
        return;
    };
    let limits = Limits {
        max_walks: 2_000,
        ..Limits::default()
    };
    let mut inspector = Inspector::new(catalogue).with_limits(limits);
    let reading = inspector.inspect(bytes);
    assert!(inspector.work().walks <= limits.max_walks);
    let _ = (
        reading.compact().to_string(),
        reading.pretty().to_string(),
        reading.json().to_string(),
    );
});
