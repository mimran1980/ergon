//! RFQ protocol codecs, generated from protocol-codecs.xml (schema 101), and
//! the client loop the examples share.
//!
//! **Build-dep only:** codecs in `src/generated/rfq_codec.rs` (gitignored).

// rustfmt skips the generated module: the build script rewrites it on every
// regeneration.
#[allow(
    dead_code,
    unused_imports,
    unused_variables,
    unused_mut,
    unused_assignments,
    unused_must_use,
    unused_comparisons,
    non_camel_case_types,
    non_snake_case,
    unexpected_cfgs,
    clippy::all,
    warnings
)]
#[path = "generated/rfq_codec.rs"]
#[rustfmt::skip]
pub mod rfq_codec;

/// The cluster tutorial's client loop, from its own source file.
#[path = "../../cluster-tutorial/src/lib.rs"]
pub mod tutorial;

/// The schema's 36-character id, which a reply repeats, padded with spaces.
///
/// # Panics
///
/// When `id` is longer than that.
#[must_use]
pub fn correlation(id: &str) -> [u8; 36] {
    let mut padded = [b' '; 36];
    padded[..id.len()].copy_from_slice(id.as_bytes());
    padded
}
