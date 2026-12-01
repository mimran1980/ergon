//! Test support for `ergo-sbe-inspect`: codecs that ergo-sbe generates at
//! build time from public fixture schemas. The inspector's oracle tests encode
//! with these and compare the generated decoder's `Display` with the
//! inspector's output. Never published.
//!
//! # Lint scope
//!
//! `missing_docs` and `unsafe_code` are allowed because the generated codecs
//! carry their own `unsafe` blocks (as in `ergo-aeron-cluster`'s codecs); this
//! crate has no hand-written code besides the includes.
#![allow(unused_unsafe, missing_docs, unsafe_code)]

ergo_sbe::sbe_mod!(pub car);
ergo_sbe::sbe_mod!(pub cluster);
ergo_sbe::sbe_mod!(pub normalized);
ergo_sbe::sbe_mod!(pub be_order);
