//! Inline sbe_rt emission, name helpers, composite/enum/set generation,
//! preamble, AnyMessage, FrameCursor, schema hash, and field metadata.

use crate::ir::{ByteOrder, Ir, Presence, PrimitiveType, Signal, Token};
use crate::structured_ir::*;
use proc_macro2::TokenStream;
use quote::format_ident;
use sha2::{Digest, Sha256};
use std::fmt::Write;

use super::message_header_template::{header_member, header_member_is_constant};

/// The progressive tail-boundary cache runtime, used by every generated
/// `{Name}MemoizedDecoder`. Emitted unconditionally: `Decoder::memoized()` is
/// always available on a tail-bearing message, so the type is always reachable.
fn tail_boundary_cache_tokens() -> proc_macro2::TokenStream {
    let entry_info = entry_info_tokens();
    let ordered = ordered_wrapper_tokens();
    quote::quote! {
            /// Progressive cache of dynamic-tail *end* offsets.
            ///
            /// Slot `i` is the absolute (or compact-relative) end of tail `i`
            /// — the start of tail `i + 1`. `known_through` is the count of
            /// published slots. Construction is O(1): unpublished slots stay
            /// uninitialized and are never read.
            ///
            /// Decoding errors are never published. A compact encode failure
            /// leaves the frontier at the representable prefix so the suffix
            /// is walked uncached without rejecting the message.
            pub struct TailBoundaryCache<const N: usize> {
                known_through: core::cell::Cell<usize>,
                ends: [core::cell::Cell<core::mem::MaybeUninit<usize>>; N],
                #[cfg(debug_assertions)]
                hits: core::cell::Cell<u32>,
                #[cfg(debug_assertions)]
                misses: core::cell::Cell<u32>,
                #[cfg(debug_assertions)]
                boundary_calcs: core::cell::Cell<u32>,
            }

            #entry_info
            #ordered

            /// Debug-only counters for the memoized random-access prototype.
            #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
            pub struct DecodeCacheStats {
                /// Cached tail-start lookups.
                pub hits: u32,
                /// Lookups that walked from the frontier.
                pub misses: u32,
                /// Individual tail walks (group skip or var-data length read).
                pub boundary_calcs: u32,
                /// How far the contiguous frontier has advanced.
                pub known_through: usize,
            }

            impl<const N: usize> TailBoundaryCache<N> {
                /// Empty cache. Slots past the frontier are uninitialized.
                #[inline]
                pub const fn new() -> Self {
                    Self {
                        known_through: core::cell::Cell::new(0),
                        ends: [const { core::cell::Cell::new(core::mem::MaybeUninit::uninit()) }; N],
                        #[cfg(debug_assertions)]
                        hits: core::cell::Cell::new(0),
                        #[cfg(debug_assertions)]
                        misses: core::cell::Cell::new(0),
                        #[cfg(debug_assertions)]
                        boundary_calcs: core::cell::Cell::new(0),
                    }
                }

                /// Count of published tail ends (`0..=N`).
                #[inline]
                pub const fn known_through(&self) -> usize {
                    self.known_through.get()
                }

                /// True when every dynamic tail end has been published.
                #[inline]
                pub const fn is_complete(&self) -> bool {
                    self.known_through.get() == N
                }

                /// Absolute end of tail `idx` if the contiguous frontier covers it.
                #[inline]
                pub const fn end_of(&self, idx: usize) -> Option<usize> {
                    if idx >= N || idx >= self.known_through.get() {
                        return None;
                    }
                    // SAFETY: `idx < known_through`, so this slot was published.
                    Some(unsafe { self.ends[idx].get().assume_init() })
                }

                /// Publish the end of tail `idx`. Ignored unless `idx` is the
                /// next frontier slot, so a boundary can never be published out
                /// of order — and errors, which never reach here, never land in
                /// the cache.
                #[inline]
                pub fn publish(&self, idx: usize, abs_end: usize) {
                    if idx >= N || idx != self.known_through.get() {
                        return;
                    }
                    self.ends[idx].set(core::mem::MaybeUninit::new(abs_end));
                    self.known_through.set(idx + 1);
                }

                #[cfg(debug_assertions)]
                #[inline]
                pub fn record_hit(&self) {
                    self.hits.set(self.hits.get().saturating_add(1));
                }
                #[cfg(debug_assertions)]
                #[inline]
                pub fn record_miss(&self) {
                    self.misses.set(self.misses.get().saturating_add(1));
                }
                #[cfg(debug_assertions)]
                #[inline]
                pub fn record_boundary(&self) {
                    self.boundary_calcs
                        .set(self.boundary_calcs.get().saturating_add(1));
                }
                #[cfg(debug_assertions)]
                #[inline]
                pub const fn stats(&self) -> DecodeCacheStats {
                    DecodeCacheStats {
                        hits: self.hits.get(),
                        misses: self.misses.get(),
                        boundary_calcs: self.boundary_calcs.get(),
                        known_through: self.known_through.get(),
                    }
                }
            }
    }
}

/// `EntryInfo` is reachable through the ordered lane's group callbacks, and on
/// a group-less schema through no path at all. It is emitted regardless: a
/// module's `sbe_rt` is also the runtime its `with_external_sbe_rt` consumers
/// share, and the owner cannot see their schemas. Sizing it to the owner's own
/// schema (0.1.27) made those consumers uncompilable.
fn entry_info_tokens() -> proc_macro2::TokenStream {
    quote::quote! {
        /// Position of a group entry within its group, handed to every
        /// ordered-lane entry callback.
        ///
        /// `count` is the wire-declared `numInGroup` and `block_length`
        /// the group's acting block length. Both come from the attached
        /// group decoder that the staged walk already opened — the ordered
        /// lane does not re-parse the dimension header. A group's total
        /// *byte* length is not: for entries carrying their own tails it
        /// is only settled by traversing them.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct EntryInfo {
            /// Zero-based position of this entry within the group.
            pub index: usize,
            /// Wire-declared number of entries in this group.
            pub count: usize,
            /// Acting block length of one entry's fixed block.
            pub block_length: usize,
        }

        impl EntryInfo {
            /// True for the first entry of the group.
            #[inline]
            #[must_use]
            pub const fn is_first(&self) -> bool { self.index == 0 }
            /// True for the last entry the wire declares.
            #[inline]
            #[must_use]
            pub const fn is_last(&self) -> bool { self.index + 1 == self.count }
            /// Entries after this one, per the wire-declared count.
            ///
            /// Saturating: `EntryInfo` is a public struct, so an
            /// independently constructed value must not panic here.
            #[inline]
            #[must_use]
            pub const fn remaining(&self) -> usize {
                self.count.saturating_sub(self.index + 1)
            }
        }
    }
}

/// Emitted on the same terms as [`entry_info_tokens`]: whole runtime, so a
/// consumer sharing it never has to define a second `Ordered`.
fn ordered_wrapper_tokens() -> proc_macro2::TokenStream {
    quote::quote! {
        /// Sequential decode façade: one callback per tail, in wire order.
        ///
        /// Produced by a decoder's `ordered()`. Each method consumes this
        /// wrapper and returns the next, so tail order is a type. The inner
        /// staged stage holds the cursor; this type adds no second one.
        #[must_use = "ordered stage must be advanced or remaining tails are skipped"]
        pub struct Ordered<S> {
            pub(crate) inner: S,
        }

        /// Message decoder after the ordered `fixed` callback, before the first tail.
        ///
        /// Distinct from the base decoder so the fixed block cannot be read a
        /// second time once the walk has moved on, and so the callback receives
        /// a fixed-fields-only view rather than the full decoder. A first tail
        /// named `fixed` or `tryFixed` is handled by not generating the
        /// callback at all, not by this type.
        #[must_use = "ordered stage must be advanced or remaining tails are skipped"]
        pub struct OrderedFixed<S> {
            pub(crate) inner: S,
        }

        /// Convert a nested `ordered()` walk, or a staged completion, into the
        /// completion a parent visit callback owes.
        ///
        /// The identity impl covers `Ok(entry.into_tag()?.1)` and `done()`.
        /// The [`Ordered`] impl covers `Ok(entry.ordered().tag(|_| Ok(()))?)`
        /// without an extra `.done()`.
        pub trait IntoEntryComplete<C> {
            fn into_entry_complete(self) -> C;
        }

        impl<C> IntoEntryComplete<C> for C {
            #[inline]
            fn into_entry_complete(self) -> C {
                self
            }
        }

        impl<C> IntoEntryComplete<C> for Ordered<C> {
            #[inline]
            fn into_entry_complete(self) -> C {
                self.inner
            }
        }
    }
}

pub(crate) fn generate_sbe_rt_src() -> String {
    let tail_boundary_cache = tail_boundary_cache_tokens();
    let module = quote::quote! {
        pub mod sbe_rt {
            /// Marks the branch it is called in as unlikely: error and refusal
            /// paths. A short spelling of `core::hint::cold_path`, which it inlines to.
            #[inline(always)]
            pub(crate) const fn cold() {
                core::hint::cold_path();
            }

            /// Whether a field that ends at `end` is missing from a block of `acting`
            /// bytes. `extent` is the end of its version's last field: all of them
            /// test it, so one branch serves every getter. `black_box` stops the
            /// compiler folding this into a test per field; only a cut block reaches it.
            #[inline(always)]
            pub(crate) const fn past_block(end: usize, extent: usize, acting: usize) -> bool {
                if acting >= extent {
                    return false;
                }
                cold();
                core::hint::black_box(());
                end > acting
            }


            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub enum DecodeError {
                /// Buffer shorter than needed for `field` (`needed` vs `available` bytes).
                BufferTooShort { field: &'static str, needed: usize, available: usize },
                /// Wire `schemaId` does not match this codec (`expected` name/id vs `actual`).
                WrongSchema { expected: u16, actual: u16, expected_name: &'static str },
                /// Wire `templateId` does not match this message (`expected` name/id vs `actual`).
                WrongTemplate { expected: u16, actual: u16, expected_name: &'static str },
                /// Multi-template stream saw an id with no registered length/decoder.
                UnknownTemplateLength { template_id: u16 },
                /// Header field value exceeds the supported maximum for this platform.
                InvalidHeaderValue { field: &'static str, value: u64, maximum: u64 },
                /// Length-prefix for var-data exceeds schema max or platform size.
                InvalidVarDataLength { field: &'static str, length: u64, max_length: u64 },
                /// Field/group/data was added in a schema version later than the wire message.
                FieldNotInVersion { field: &'static str, wire_version: u16, since_version: u16 },
                /// Text var-data is not valid UTF-8.
                InvalidUtf8 { field: &'static str, error: core::str::Utf8Error },
                /// Text var-data is not valid ASCII.
                InvalidAscii { field: &'static str },
                /// Boolean wire enum was `NullVal` or an unknown discriminant.
                InvalidBoolean { field: &'static str, discriminant: u64 },
                /// A domain-type conversion failed.
                DomainConversionFailed { field: &'static str, reason: &'static str },
            }

            impl core::fmt::Display for DecodeError {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    match self {
                        Self::BufferTooShort { field, needed, available } => write!(f, "field '{}': needed {} bytes, {} available", field, needed, available),
                        Self::WrongSchema { expected, actual, expected_name } => write!(f, "wrong schema: expected id {} ({}), got id {}", expected, expected_name, actual),
                        Self::WrongTemplate { expected, actual, expected_name } => write!(f, "wrong template: expected id {} ({}), got id {}", expected, expected_name, actual),
                        Self::UnknownTemplateLength { template_id } => write!(f, "unknown template id {}: SBE messages do not carry length. Use decode_frame() with an external frame length.", template_id),
                        Self::InvalidHeaderValue { field, value, maximum } => write!(f, "message header field '{}': value {} exceeds supported maximum {}", field, value, maximum),
                        Self::InvalidVarDataLength { field, length, max_length } => write!(f, "var data field '{}': length {} exceeds max {}", field, length, max_length),
                        Self::FieldNotInVersion { field, wire_version, since_version } => write!(f, "field '{}' not in wire version {} (added in version {})", field, wire_version, since_version),
                        Self::InvalidUtf8 { field, error } => write!(f, "field '{}': invalid UTF-8: {}", field, error),
                        Self::InvalidAscii { field } => write!(f, "field '{}': invalid ASCII", field),
                        Self::InvalidBoolean { field, discriminant } => write!(f, "field '{}': invalid boolean (discriminant {discriminant:#x})", field),
                        Self::DomainConversionFailed { field, reason } => write!(f, "field '{}': domain conversion failed: {}", field, reason),
                    }
                }
            }

            impl core::error::Error for DecodeError {
                fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
                    match self {
                        Self::InvalidUtf8 { error, .. } => Some(error),
                        _ => None,
                    }
                }
            }

            /// Why an opt-in `validate()` refused a bounds-valid frame
            /// (`GenerationConfig::with_validate`). Kept apart from
            /// [`DecodeError`] so the decode path's error stays small.
            /// `field` is the schema path, e.g. `"Order.legs.qty"`.
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub enum ValidateError {
                /// Value outside the schema's declared `minValue` / `maxValue`.
                /// `min` / `max` are the effective bounds; an undeclared one is
                /// the SBE default and was not checked.
                ValueOutOfRange { field: &'static str, min: i128, max: i128, actual: i128 },
                /// Enum discriminant that is neither a `validValue` nor the enum's null.
                UnknownEnum { field: &'static str, discriminant: u64 },
                /// Set bits that no `choice` declares (`bits` holds only those).
                UnknownSetBits { field: &'static str, bits: u64 },
                /// `AnyMessage::Unknown`: no schema message to check against.
                UnknownTemplate { template_id: u16 },
                /// Walking a group or var-data tail failed.
                Decode(DecodeError),
            }

            impl core::fmt::Display for ValidateError {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    match self {
                        Self::ValueOutOfRange { field, min, max, actual } => write!(f, "field '{}': value {} outside schema range [{}, {}]", field, actual, min, max),
                        Self::UnknownEnum { field, discriminant } => write!(f, "field '{}': undeclared enum discriminant {discriminant:#x}", field),
                        Self::UnknownSetBits { field, bits } => write!(f, "field '{}': undeclared set bits {bits:#x}", field),
                        Self::UnknownTemplate { template_id } => write!(f, "template id {} is not in this schema", template_id),
                        Self::Decode(e) => write!(f, "decode error during validation: {e}"),
                    }
                }
            }

            impl From<DecodeError> for ValidateError {
                #[inline]
                fn from(e: DecodeError) -> Self {
                    ValidateError::Decode(e)
                }
            }

            impl core::error::Error for ValidateError {
                fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
                    match self {
                        Self::Decode(e) => Some(e),
                        _ => None,
                    }
                }
            }

            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub enum EncodeError {
                /// Encode buffer shorter than needed for `field` (`needed` vs `available`).
                BufferTooShort { field: &'static str, needed: usize, available: usize },
                /// Claim buffer length does not match ENCODED_LENGTH.
                ClaimLengthMismatch { expected: usize, actual: usize },
                /// Var-data payload longer than the schema max for `field`.
                VarDataTooLong { field: &'static str, max_length: usize, actual: usize },
                /// Fixed char/byte array source longer than the schema length.
                FixedArrayTooLong { field: &'static str, max_length: usize, actual: usize },
                /// ASCII fixed-array `*_str` received a non-ASCII `&str`.
                InvalidAscii { field: &'static str },
                /// Value outside the schema's declared `minValue` / `maxValue`.
                /// `min` / `max` are the effective bounds; an undeclared one is the
                /// SBE default and was not checked.
                ValueOutOfRange { field: &'static str, min: i128, max: i128, actual: i128 },
                /// Tried to write more group entries than the declared count.
                GroupFull { declared: u32, attempted: u32 },
                /// Known-size group closure returned without adding enough entries.
                GroupCountMismatch { declared: u32, actual: u32 },
                /// More entries than `numInGroup` holds in the group with this schema name.
                GroupCountOverflow { group: &'static str, maximum: u32, actual: u32 },
                /// Checked arithmetic overflow in encoded length computation.
                EncodedLengthOverflow,
                /// A domain-type conversion failed, as hand-written encode code
                /// reports it. Generated encoders report `Conversion`.
                DomainConversionFailed { field: &'static str, reason: &'static str },
                /// Nested decode failure during encode/verify paths.
                Decode(DecodeError),
                /// `Some` of an optional field's null value (NaN for a float
                /// without another `nullValue`), which reads back as `None`.
                SomeNullValue { at: FieldPath },
                /// A DTO has no value for a field required by the encoded schema version.
                MissingRequiredField {
                    /// Path to the absent field, including any enclosing group entries.
                    at: FieldPath,
                },
                /// A domain conversion refused the value at `at` (`None` from
                /// a domain setter's `?`).
                Conversion { at: Option<FieldPath>, error: ConversionError },
            }

            impl EncodeError {
                /// Add entry `index` of the group being encoded to the path.
                #[cold]
                #[must_use]
                pub(crate) fn in_entry(self, index: usize) -> Self {
                    match self {
                        Self::SomeNullValue { at } => Self::SomeNullValue { at: at.in_entry(index) },
                        Self::MissingRequiredField { at } => Self::MissingRequiredField { at: at.in_entry(index) },
                        Self::Conversion { at: Some(at), error } => Self::Conversion { at: Some(at.in_entry(index)), error },
                        other => other,
                    }
                }
            }

            impl From<MappingError> for EncodeError {
                /// A mapped setter's refusal, so `?` works in an encode closure.
                #[inline]
                fn from(error: MappingError) -> Self {
                    Self::Conversion { at: None, error: ConversionError::Mapping(error) }
                }
            }

            impl From<&'static str> for EncodeError {
                /// The refusal of a built-in conversion, or of your own with this error type.
                #[inline]
                fn from(reason: &'static str) -> Self {
                    Self::Conversion { at: None, error: ConversionError::Reason(reason) }
                }
            }

            impl core::fmt::Display for EncodeError {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    match self {
                        Self::BufferTooShort { field, needed, available } => write!(f, "buffer too short for {field}: needed {needed}, available {available}"),
                        Self::ClaimLengthMismatch { expected, actual } => write!(f, "claim buffer length mismatch: expected {}, got {}", expected, actual),
                        Self::VarDataTooLong { field, max_length, actual } => write!(f, "var data too long for field {}: max {}, actual {}", field, max_length, actual),
                        Self::FixedArrayTooLong { field, max_length, actual } => write!(f, "fixed array too long for field {}: max {}, actual {}", field, max_length, actual),
                        Self::InvalidAscii { field } => write!(f, "field '{}': invalid ASCII", field),
                        Self::ValueOutOfRange { field, min, max, actual } => write!(f, "value out of range for field {}: min {}, max {}, actual {}", field, min, max, actual),
                        Self::GroupFull { declared, attempted } => write!(f, "group full: declared count {}, attempted to write {}", declared, attempted),
                        Self::GroupCountMismatch { declared, actual } => write!(f, "group count mismatch: declared {declared}, wrote {actual}"),
                        Self::GroupCountOverflow { group, maximum, actual } => write!(f, "group count overflow for {group}: max {maximum}, actual {actual}"),
                        Self::EncodedLengthOverflow => write!(f, "encoded length computation overflowed"),
                        Self::DomainConversionFailed { field, reason } => write!(f, "domain conversion failed for field {field}: {reason}"),
                        Self::Decode(e) => write!(f, "decode error: {e}"),
                        Self::SomeNullValue { at } => write!(f, "field {at}: Some(null value) reads back as None"),
                        Self::MissingRequiredField { at } => write!(f, "field {at} is required for the encoded version"),
                        Self::Conversion { at: Some(at), error } => write!(f, "domain conversion failed for field {at}: {error}"),
                        Self::Conversion { at: None, error } => write!(f, "domain conversion failed: {error}"),
                    }
                }
            }

            impl core::error::Error for EncodeError {
                fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
                    match self {
                        Self::Decode(e) => Some(e),
                        Self::Conversion { error, .. } => Some(error),
                        _ => None,
                    }
                }
            }

            /// Where an encoder refused a value: the field's schema path
            /// (`fills.allocs.qty`) and its entry index in each group on the
            /// way. `Display`: `fills[1].allocs[0].qty`.
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub struct FieldPath {
                field: &'static str,
                entries: [u32; FieldPath::MAX_ENTRIES],
                depth: u8,
            }

            impl FieldPath {
                /// Entry indices kept, outermost first; deeper ones show as `[?]`.
                pub const MAX_ENTRIES: usize = 3;

                pub(crate) const fn new(field: &'static str) -> Self {
                    Self { field, entries: [0; Self::MAX_ENTRIES], depth: 0 }
                }

                /// The groups and the field, in schema names joined by `.`.
                #[must_use]
                pub const fn field(&self) -> &'static str {
                    self.field
                }

                /// The entry index in each group on the path, outermost first.
                #[must_use]
                pub fn entries(&self) -> &[u32] {
                    &self.entries[..Self::MAX_ENTRIES.min(self.depth.into())]
                }

                fn in_entry(mut self, index: usize) -> Self {
                    self.entries.rotate_right(1);
                    self.entries[0] = u32::try_from(index).unwrap_or(u32::MAX);
                    self.depth = self.depth.saturating_add(1);
                    self
                }
            }

            impl core::fmt::Display for FieldPath {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    let mut entries = self.entries().iter();
                    let mut segments = self.field.split('.').peekable();
                    while let Some(segment) = segments.next() {
                        f.write_str(segment)?;
                        if segments.peek().is_some() {
                            match entries.next() {
                                Some(index) => write!(f, "[{index}].")?,
                                None => f.write_str("[?].")?,
                            }
                        }
                    }
                    Ok(())
                }
            }

            /// A domain conversion's refusal, `Copy` so `EncodeError` stays `Copy`.
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub enum ConversionError {
                /// A generated enum or composite mapping refused it.
                Mapping(MappingError),
                /// The conversion's `&'static str` error.
                Reason(&'static str),
                /// Any other error type, named; the domain setter returns it whole.
                Custom { error_type: &'static str },
            }

            impl ConversionError {
                #[cold]
                #[inline(never)]
                pub(crate) fn of<E: core::any::Any>(error: E) -> Self {
                    let any: &dyn core::any::Any = &error;
                    if let Some(mapping) = any.downcast_ref::<MappingError>() {
                        Self::Mapping(*mapping)
                    } else if let Some(reason) = any.downcast_ref::<&'static str>() {
                        Self::Reason(reason)
                    } else {
                        Self::Custom { error_type: core::any::type_name::<E>() }
                    }
                }
            }

            impl core::fmt::Display for ConversionError {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    match self {
                        Self::Mapping(e) => write!(f, "{e}"),
                        Self::Reason(reason) => f.write_str(reason),
                        Self::Custom { error_type } => write!(f, "refused with a `{error_type}`"),
                    }
                }
            }

            impl core::error::Error for ConversionError {
                fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
                    match self {
                        Self::Mapping(e) => Some(e),
                        _ => None,
                    }
                }
            }

            impl From<DecodeError> for EncodeError {
                #[inline]
                fn from(e: DecodeError) -> Self {
                    Self::Decode(e)
                }
            }

            /// Why a generated enum or composite mapping refused a value; it
            /// never substitutes a default.
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub enum MappingError {
                /// `NullVal` (the null value, or an undeclared discriminant the
                /// decoder folds into it) has no application value.
                NullEnum { enum_name: &'static str },
                /// `Some` of an optional member's null value, which reads back
                /// as `None`.
                SomeNullValue { composite: &'static str, member: &'static str },
            }

            impl core::fmt::Display for MappingError {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    match self {
                        Self::NullEnum { enum_name } => write!(f, "{enum_name}::NullVal has no application value"),
                        Self::SomeNullValue { composite, member } => write!(f, "{composite}.{member}: Some(null value) reads back as None"),
                    }
                }
            }

            impl core::error::Error for MappingError {}

            /// A wire discriminant that is neither a declared enum value nor the
            /// enum's null value: what `Enum::try_from_raw` refuses.
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub struct UnknownEnum {
                /// The raw discriminant, widened so every encoding type fits.
                pub discriminant: i128,
            }

            impl core::fmt::Display for UnknownEnum {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    write!(f, "undeclared enum discriminant {}", self.discriminant)
                }
            }

            impl core::error::Error for UnknownEnum {}

            /// Bytes for a var-data field whose length is known before any byte is
            /// written, so a caller can size a claim first. Implemented for `&[u8]`,
            /// `&str`, [`Lazy`] and every generated message holder.
            pub trait VarData {
                /// The exact number of bytes [`Self::write`] fills.
                fn len(&self) -> usize;

                /// Whether [`Self::len`] is zero.
                fn is_empty(&self) -> bool {
                    self.len() == 0
                }

                /// Fill `dst`, which is exactly `self.len()` bytes long: the
                /// field's own region, so nothing outside it can be written.
                ///
                /// # Errors
                ///
                /// Whatever the source cannot produce, as an [`EncodeError`].
                fn write(self, dst: &mut [u8]) -> Result<(), EncodeError>;
            }

            impl VarData for &[u8] {
                #[inline]
                fn len(&self) -> usize {
                    <[u8]>::len(self)
                }

                #[inline]
                fn write(self, dst: &mut [u8]) -> Result<(), EncodeError> {
                    copy_payload(dst, self);
                    Ok(())
                }
            }

            /// The text's bytes as they are. The generated `<field>_from` checks a
            /// US-ASCII field's bytes after they are written, on the checked tier.
            impl VarData for &str {
                #[inline]
                fn len(&self) -> usize {
                    str::len(self)
                }

                #[inline]
                fn write(self, dst: &mut [u8]) -> Result<(), EncodeError> {
                    copy_payload(dst, self.as_bytes());
                    Ok(())
                }
            }

            /// A var-data source made of a length and a writer that fills that many
            /// bytes in place: a custom encoder, bytes produced straight into the
            /// frame.
            #[derive(Debug, Clone, Copy)]
            pub struct Lazy<F> {
                len: usize,
                f: F,
            }

            impl<F> Lazy<F> {
                /// A source of exactly `len` bytes, written by `f`.
                #[must_use]
                pub const fn new(len: usize, f: F) -> Self {
                    Self { len, f }
                }
            }

            impl<F: FnOnce(&mut [u8]) -> Result<(), EncodeError>> VarData for Lazy<F> {
                #[inline]
                fn len(&self) -> usize {
                    self.len
                }

                #[inline]
                fn write(self, dst: &mut [u8]) -> Result<(), EncodeError> {
                    (self.f)(dst)
                }
            }

            /// A region reserved for one frame (an Aeron `try_claim`, a ring
            /// slot, an [`OfferClaim`]). [`send_frame`] encodes into it, then
            /// commits it or, on any error or panic, aborts it.
            pub trait Claim {
                /// What the transport reports when it cannot publish.
                type Error;
                /// The claimed bytes, which the frame must fill exactly. Hand
                /// them out zeroed: no encoder writes a block's padding.
                fn frame_mut(&mut self) -> &mut [u8];
                /// Publish the frame.
                fn commit(self) -> Result<(), Self::Error>;
                /// Give the region back unpublished.
                fn abort(self);
            }

            /// Why [`send_frame`] published nothing; the claim was aborted
            /// unless the transport refused the commit.
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub enum SendError<E> {
                /// The encoder refused the frame.
                Encode(EncodeError),
                /// The frame's length is not the claim's.
                LengthMismatch { claimed: usize, frame: usize },
                /// The frame does not start with the message's header.
                HeaderMismatch,
                /// The transport refused to publish.
                Commit(E),
            }

            impl<E> From<EncodeError> for SendError<E> {
                #[inline]
                fn from(e: EncodeError) -> Self {
                    Self::Encode(e)
                }
            }

            impl<E: core::fmt::Display> core::fmt::Display for SendError<E> {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    match self {
                        Self::Encode(e) => write!(f, "frame not sent: {e}"),
                        Self::LengthMismatch { claimed, frame } => write!(f, "frame not sent: {frame} bytes for a {claimed}-byte claim"),
                        Self::HeaderMismatch => f.write_str("frame not sent: wrong message header"),
                        Self::Commit(e) => write!(f, "frame not committed: {e}"),
                    }
                }
            }

            impl<E: core::fmt::Debug + core::fmt::Display> core::error::Error for SendError<E> {
                fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
                    match self {
                        Self::Encode(e) => Some(e),
                        _ => None,
                    }
                }
            }

            /// Aborts the claim on drop unless committed: an early return or
            /// a panic gives the region back.
            struct AbortOnDrop<C: Claim>(Option<C>);

            impl<C: Claim> Drop for AbortOnDrop<C> {
                #[inline]
                fn drop(&mut self) {
                    if let Some(claim) = self.0.take() {
                        claim.abort();
                    }
                }
            }

            /// Encode one frame into `claim` with `encode` (which returns its
            /// length) and commit it, unless the length is not the claim's or
            /// the frame does not start with `header` (the message's
            /// `HEADER_TEMPLATE`): then, and if `encode` fails or panics, the
            /// claim is aborted. The generated `send` and `send_fixed` use it.
            ///
            /// # Errors
            ///
            /// [`SendError`], one variant per reason nothing was sent.
            #[inline]
            pub fn send_frame<C, W>(claim: C, header: &[u8], encode: W) -> Result<(), SendError<C::Error>>
            where
                C: Claim,
                W: FnOnce(&mut [u8]) -> Result<usize, EncodeError>,
            {
                let mut guard = AbortOnDrop(Some(claim));
                if let Some(claim) = guard.0.as_mut() {
                    let buf = claim.frame_mut();
                    let claimed = buf.len();
                    let frame = encode(&mut *buf)?;
                    if frame != claimed {
                        cold();
                        return Err(SendError::LengthMismatch { claimed, frame });
                    }
                    if buf.get(..header.len()) != Some(header) {
                        cold();
                        return Err(SendError::HeaderMismatch);
                    }
                }
                match guard.0.take() {
                    Some(claim) => claim.commit().map_err(SendError::Commit),
                    None => Ok(()),
                }
            }

            /// [`Claim`] for a transport that copies a finished frame (Aeron
            /// `offer`): `commit` hands `buf` to `offer`; `abort` never calls it.
            pub struct OfferClaim<'a, F> {
                buf: &'a mut [u8],
                offer: F,
            }

            impl<'a, F> OfferClaim<'a, F> {
                /// Claim `buf`, exactly the frame's length, for `offer`. It is
                /// zeroed, so a reused buffer never leaks an earlier frame into
                /// the padding.
                #[inline]
                pub fn new(buf: &'a mut [u8], offer: F) -> Self {
                    buf.fill(0);
                    Self { buf, offer }
                }
            }

            impl<F, E> Claim for OfferClaim<'_, F>
            where
                F: FnOnce(&[u8]) -> Result<(), E>,
            {
                type Error = E;
                #[inline]
                fn frame_mut(&mut self) -> &mut [u8] {
                    &mut *self.buf
                }
                #[inline]
                fn commit(self) -> Result<(), E> {
                    (self.offer)(self.buf)
                }
                #[inline]
                fn abort(self) {}
            }

            /// Zero-pad `src` into a fixed text field. `ascii` rejects a
            /// non-ASCII string before any byte is written.
            #[inline]
            pub fn encode_fixed_text<const N: usize>(
                field: &'static str,
                src: &str,
                ascii: bool,
            ) -> Result<[u8; N], EncodeError> {
                if ascii && !src.is_ascii() {
                    cold();
                    return Err(EncodeError::InvalidAscii { field });
                }
                if src.len() > N {
                    cold();
                    return Err(EncodeError::FixedArrayTooLong {
                        field,
                        max_length: N,
                        actual: src.len(),
                    });
                }
                let mut out = [0u8; N];
                out[..src.len()].copy_from_slice(src.as_bytes());
                Ok(out)
            }

            /// `copy_from_slice` with no `memcpy` call for 4 to 64 bytes (names, ids):
            /// four chunks, which overlap to cover any length from `N` to `4 * N`, so
            /// the length costs one branch.
            #[inline]
            pub(crate) fn copy_payload(slot: &mut [u8], data: &[u8]) {
                assert!(slot.len() == data.len());
                // SAFETY: `slot` is as long as `data`, asserted above, and `&mut` keeps
                // the two apart.
                unsafe { copy_bytes(slot.as_mut_ptr(), data) }
            }

            /// Writes a length prefix and its bytes; returns the address after them.
            ///
            /// # Safety
            /// `at` is valid for writes of `P + data.len()` bytes, none in `data`.
            #[inline]
            pub(crate) unsafe fn put_var_data<const P: usize>(
                at: *mut u8,
                prefix: [u8; P],
                data: &[u8],
            ) -> *mut u8 {
                // SAFETY: the caller promises room for the prefix and the data after it.
                unsafe {
                    at.cast::<[u8; P]>().write_unaligned(prefix);
                    copy_bytes(at.add(P), data);
                    at.add(P + data.len())
                }
            }

            /// # Safety
            /// `to` is valid for writes of `data.len()` bytes, none in `data`.
            #[inline]
            unsafe fn copy_bytes(to: *mut u8, data: &[u8]) {
                /// # Safety
                /// As for [`copy_bytes`], and `data` is `N` to `4 * N` bytes, as the match
                /// arms below select. Then `inner <= last`, so the four offsets are in
                /// `0..=last` and every chunk ends inside.
                #[inline]
                unsafe fn chunks<const N: usize>(to: *mut u8, data: &[u8]) {
                    let last = data.len() - N;
                    let inner = data.len() / (2 * N) * N;
                    let from = data.as_ptr();
                    // SAFETY: the caller promises a length of `N..=4 * N`. `inner` is
                    // 0 below `2 * N`, `2 * N` at `4 * N` and `N` between, so `inner` and
                    // `last - inner` are both within `0..=last` and every chunk ends inside.
                    unsafe {
                        from.copy_to_nonoverlapping(to, N);
                        from.add(inner).copy_to_nonoverlapping(to.add(inner), N);
                        from.add(last - inner).copy_to_nonoverlapping(to.add(last - inner), N);
                        from.add(last).copy_to_nonoverlapping(to.add(last), N);
                    }
                }
                // SAFETY: the caller's promise, with a length in the range of the chunk size.
                unsafe {
                    match data.len() {
                        4..=15 => chunks::<4>(to, data),
                        16..=64 => chunks::<16>(to, data),
                        n => data.as_ptr().copy_to_nonoverlapping(to, n),
                    }
                }
            }

            /// Fixed text with trailing NUL padding removed. `ascii` rejects
            /// a byte above 127. ASCII bytes and any prefix of them are valid
            /// UTF-8, so only other text is validated.
            #[inline]
            pub fn decode_fixed_text<'a>(
                field: &'static str,
                bytes: &'a [u8],
                ascii: bool,
            ) -> Result<&'a str, DecodeError> {
                let text = trim_nul_padding(bytes);
                // The padding is ASCII too, so test the whole field: its length is a
                // constant in a generated getter.
                if bytes.is_ascii() {
                    // SAFETY: `text` is a prefix of `bytes`, which is ASCII, so it is UTF-8.
                    return Ok(unsafe { core::str::from_utf8_unchecked(text) });
                }
                if ascii {
                    cold();
                    return Err(DecodeError::InvalidAscii { field });
                }
                core::str::from_utf8(text)
                    .map_err(|error| DecodeError::InvalidUtf8 { field, error })
            }

            /// `bytes` up to its last non-zero byte, found eight bytes at a time.
            #[inline]
            fn trim_nul_padding(bytes: &[u8]) -> &[u8] {
                let mut text = bytes;
                while let Some((rest, word)) = text.split_last_chunk::<8>() {
                    let padding = u64::from_le_bytes(*word).leading_zeros() as usize / 8;
                    if padding < 8 {
                        return &text[..text.len() - padding];
                    }
                    text = rest;
                }
                let end = text.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
                &text[..end]
            }

            /// Meta attribute selector (Java `MetaAttribute` parity).
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            pub enum MetaAttribute {
                /// Epoch / start of time (e.g. `"unix"`).
                Epoch,
                /// Time unit applied to the epoch (e.g. `"nanosecond"`).
                TimeUnit,
                /// SBE semantic type / FIX-tag relationship.
                SemanticType,
                /// Field presence: `"required"`, `"optional"`, or `"constant"`.
                Presence,
            }

            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub enum VerifyError {
                /// Buffer shorter than the message header.
                HeaderTooShort,
                /// Wire block length below the minimum readable for this version.
                InvalidBlockLength { expected_min: usize, actual: usize },
                /// Group dimension header for `field` lies past the buffer end.
                GroupDimOutOfBounds { field: &'static str, offset: usize },
                /// Var-data region for `field` lies past the buffer end.
                VarDataOutOfBounds { field: &'static str, offset: usize, length: u64 },
                /// Full message (header + tails) longer than available bytes.
                MessageTooShort { needed: usize, available: usize },
                /// Nested decode error while verifying.
                DecodeError(DecodeError),
            }

            impl core::fmt::Display for VerifyError {
                #[cold]
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    match self {
                        Self::HeaderTooShort => write!(f, "buffer too short to contain message header"),
                        Self::InvalidBlockLength { expected_min, actual } => write!(f, "invalid block length: expected at least {}, actual {}", expected_min, actual),
                        Self::GroupDimOutOfBounds { field, offset } => write!(f, "group dimension header for '{}' out of bounds at offset {}", field, offset),
                        Self::VarDataOutOfBounds { field, offset, length } => write!(f, "var-data for '{}' out of bounds at offset {} with length {}", field, offset, length),
                        Self::MessageTooShort { needed, available } => write!(f, "message too short: needed {} bytes, {} available", needed, available),
                        Self::DecodeError(e) => write!(f, "decode error during verification: {e}"),
                    }
                }
            }

            impl From<DecodeError> for VerifyError {
                #[inline]
                fn from(e: DecodeError) -> Self {
                    VerifyError::DecodeError(e)
                }
            }

            impl core::error::Error for VerifyError {
                fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
                    match self {
                        Self::DecodeError(e) => Some(e),
                        _ => None,
                    }
                }
            }

            /// Reject a wire var-data length above the schema maximum `MAX`.
            /// The only place that test is made: [`checked_var_data_bounds`]
            /// calls it, and getters call it directly on a length an
            /// iterator's bounds-only extent already proved in the buffer.
            #[inline]
            pub(crate) fn check_var_data_max<const MAX: u64>(
                field: &'static str,
                wire_length: u64,
            ) -> Result<(), DecodeError> {
                if wire_length > MAX {
                    cold();
                    return Err(DecodeError::InvalidVarDataLength {
                        field,
                        length: wire_length,
                        max_length: MAX,
                    });
                }
                Ok(())
            }

            /// Convert a wire var-data length without truncation and validate
            /// the complete region with overflow-safe offset arithmetic. With
            /// `CHECK_MAX`, first reject a length above the schema maximum
            /// `MAX`, so a huge length in a short buffer reports the schema
            /// bound. Every read of the field it returns, `verify`,
            /// `encoded_length`, staged reads and skips pass `true`; a
            /// random-access walk that only passes over the field to reach a
            /// later one, and group iteration, pass `false`. `field` is the
            /// schema name on walks and staged reads, the `snake_case` name
            /// on getters and message-level `verify`.
            #[inline]
            pub(crate) fn checked_var_data_bounds<const CHECK_MAX: bool, const MAX: u64>(
                field: &'static str,
                offset: usize,
                prefix_size: usize,
                wire_length: u64,
                buffer_length: usize,
            ) -> Result<(usize, usize), DecodeError> {
                if CHECK_MAX {
                    check_var_data_max::<MAX>(field, wire_length)?;
                }
                let length = usize::try_from(wire_length).map_err(|_| {
                    DecodeError::InvalidVarDataLength {
                        field,
                        length: wire_length,
                        max_length: usize::MAX as u64,
                    }
                })?;
                // No overflow arm for `offset + prefix_size`: every caller
                // proves that sum fits the buffer first (the typed prefix
                // check before its read, or a successful `read_bytes`), so
                // the sum neither overflows nor exceeds `buffer_length`.
                let data_start = offset + prefix_size;
                // A length of at most 32 bits cannot overflow a 64-bit sum: a
                // slice is never longer than `isize::MAX` bytes. The range test
                // is known from the prefix type, so it leaves no code.
                let data_end = if usize::BITS >= 64 && wire_length <= u32::MAX as u64 {
                    data_start + length
                } else {
                    // `match`, not `ok_or`: `ok_or` would build the error —
                    // including its `saturating_sub` — on every call, not only
                    // on the cold overflow arm.
                    match data_start.checked_add(length) {
                        Some(end) => end,
                        None => {
                            cold();
                            return Err(DecodeError::BufferTooShort {
                                field,
                                needed: usize::MAX,
                                available: buffer_length.saturating_sub(offset),
                            });
                        }
                    }
                };
                if data_end > buffer_length {
                    cold();
                    return Err(DecodeError::BufferTooShort {
                        field,
                        needed: prefix_size.saturating_add(length),
                        available: buffer_length.saturating_sub(offset),
                    });
                }
                Ok((data_start, data_end))
            }

            #[inline]
            pub(crate) fn checked_header_u16(
                field: &'static str,
                value: u64,
            ) -> Result<u16, DecodeError> {
                u16::try_from(value).map_err(|_| DecodeError::InvalidHeaderValue {
                    field,
                    value,
                    maximum: u16::MAX as u64,
                })
            }

            #[inline]
            pub(crate) fn checked_header_usize(
                field: &'static str,
                value: u64,
            ) -> Result<usize, DecodeError> {
                usize::try_from(value).map_err(|_| DecodeError::InvalidHeaderValue {
                    field,
                    value,
                    maximum: usize::MAX as u64,
                })
            }

            /// Group `numInGroup` must fit both `usize` and the implementation
            /// iteration ceiling (`u32::MAX`). Never truncate a parser-accepted
            /// unsigned dimension into a narrower diagnostic or loop count.
            #[inline]
            pub(crate) fn checked_group_count(
                field: &'static str,
                value: u64,
            ) -> Result<usize, DecodeError> {
                if value > u32::MAX as u64 {
                    cold();
                    return Err(DecodeError::InvalidHeaderValue {
                        field,
                        value,
                        maximum: u32::MAX as u64,
                    });
                }
                checked_header_usize(field, value)
            }

            /// Validate a group's wire dimensions before any entry can be read.
            #[inline]
            pub(crate) fn checked_group_dimensions(
                field: &'static str,
                wire_count: u64,
                wire_block_length: u64,
                min_fixed: usize,
            ) -> Result<(usize, usize), DecodeError> {
                let count = checked_group_count("numInGroup", wire_count)?;
                let block_length = checked_header_usize("blockLength", wire_block_length)?;
                // Stride first: a short stride is rare even when the group is
                // empty, so the count test leaves the hot path. Any group with
                // an entry therefore has `block_length >= min_fixed`, which is
                // what lets entry readers use the acting block length as the
                // per-entry extent.
                if block_length < min_fixed {
                    cold();
                    if count > 0 {
                        return Err(DecodeError::BufferTooShort {
                            field,
                            needed: min_fixed,
                            available: block_length,
                        });
                    }
                }
                Ok((count, block_length))
            }

            #tail_boundary_cache


            /// Narrow a group count for `GroupFull` / mismatch diagnostics.
            /// Errors instead of truncating when the count exceeds `u32::MAX`.
            #[inline]
            pub(crate) const fn group_diag_count(count: u64) -> Result<u32, EncodeError> {
                if count > u32::MAX as u64 {
                    cold();
                    Err(EncodeError::GroupCountOverflow {
                        group: "group",
                        maximum: u32::MAX,
                        actual: u32::MAX,
                    })
                } else {
                    Ok(count as u32)
                }
            }

            /// Refuse a var-data length over the field's maximum.
            #[inline(always)]
            pub(crate) const fn check_var_data(
                field: &'static str,
                max_length: usize,
                actual: usize,
            ) -> Result<(), EncodeError> {
                if actual > max_length {
                    cold();
                    return Err(EncodeError::VarDataTooLong { field, max_length, actual });
                }
                Ok(())
            }

            /// `GroupFull` for one entry past `count`, or `GroupCountOverflow` where the
            /// counts do not fit that error.
            #[inline(always)]
            pub(crate) fn group_full(count: u64, written: u64) -> EncodeError {
                match (u32::try_from(count), u32::try_from(written.saturating_add(1))) {
                    (Ok(declared), Ok(attempted)) => EncodeError::GroupFull { declared, attempted },
                    _ => EncodeError::GroupCountOverflow {
                        group: "group",
                        maximum: u32::MAX,
                        actual: u32::MAX,
                    },
                }
            }

            /// Convert a wire/user group count to `usize` without truncation.
            #[inline]
            pub(crate) const fn count_to_usize(count: u64) -> Result<usize, EncodeError> {
                if count > usize::MAX as u64 {
                    cold();
                    Err(EncodeError::EncodedLengthOverflow)
                } else {
                    Ok(count as usize)
                }
            }

            /// Whether a buffer of `buf_len` bytes holds `count` entries of `block`
            /// bytes from `offset`.
            ///
            /// Every fixed-stride group encoder calls this once, before the first
            /// entry, so entries are carved from a region already known to fit.
            #[inline]
            pub(crate) const fn group_extent(
                buf_len: usize,
                offset: usize,
                count: usize,
                block: usize,
            ) -> Result<(), EncodeError> {
                let Some(needed) = count.checked_mul(block) else {
                    cold();
                    return Err(EncodeError::EncodedLengthOverflow);
                };
                let Some(end) = offset.checked_add(needed) else {
                    cold();
                    return Err(EncodeError::EncodedLengthOverflow);
                };
                if end > buf_len {
                    cold();
                    return Err(EncodeError::BufferTooShort {
                        field: "group entry",
                        needed,
                        available: buf_len.saturating_sub(offset),
                    });
                }
                Ok(())
            }

            /// End of a var-data field of `len` bytes behind a `prefix`-byte length at
            /// `offset`: `EncodedLengthOverflow` when that end does not fit in `usize`
            /// (a source may state any length), `BufferTooShort` past `buf_len`.
            #[inline]
            pub(crate) const fn var_data_extent(
                buf_len: usize,
                offset: usize,
                prefix: usize,
                len: usize,
                field: &'static str,
            ) -> Result<usize, EncodeError> {
                let Some(needed) = len.checked_add(prefix) else {
                    cold();
                    return Err(EncodeError::EncodedLengthOverflow);
                };
                let Some(end) = offset.checked_add(needed) else {
                    cold();
                    return Err(EncodeError::EncodedLengthOverflow);
                };
                if end > buf_len {
                    cold();
                    return Err(EncodeError::BufferTooShort {
                        field,
                        needed,
                        available: buf_len.saturating_sub(offset),
                    });
                }
                Ok(end)
            }

            /// Whether a list of `len` items fits `group`, which holds at most `max` entries: the
            /// declared `numInGroup` `maxValue`, else the count type's maximum. A plain
            /// comparison, not `try_from`: the compiler then still knows the count is `len`.
            #[inline]
            pub(crate) const fn check_count(
                group: &'static str,
                len: usize,
                max: u64,
            ) -> Result<(), EncodeError> {
                if len as u64 > max {
                    cold();
                    return Err(EncodeError::GroupCountOverflow {
                        group,
                        maximum: if max > u32::MAX as u64 { u32::MAX } else { max as u32 },
                        actual: if len as u64 > u32::MAX as u64 { u32::MAX } else { len as u32 },
                    });
                }
                Ok(())
            }

            /// `a * b` for encoded-length / verify arithmetic, never wrapping.
            #[inline]
            pub(crate) const fn checked_len_mul(a: usize, b: usize) -> Result<usize, EncodeError> {
                match a.checked_mul(b) {
                    Some(v) => Ok(v),
                    None => {
                        cold();
                        Err(EncodeError::EncodedLengthOverflow)
                    }
                }
            }

            /// `a + b` for encoded-length / verify arithmetic, never wrapping.
            #[inline]
            pub(crate) const fn checked_len_add(a: usize, b: usize) -> Result<usize, EncodeError> {
                match a.checked_add(b) {
                    Some(v) => Ok(v),
                    None => {
                        cold();
                        Err(EncodeError::EncodedLengthOverflow)
                    }
                }
            }

            /// Compile-time metadata for a generated SBE message.
            ///
            /// Sealed: the supertrait lives in a private child of the generated
            /// module, so only code generated alongside these types can name
            /// it. Generic framing code can therefore trust that a
            /// `T: SbeMessage` carries this schema's real template id, block
            /// length, schema id, and version.
            #[diagnostic::on_unimplemented(
                message = "`{Self}` is not a generated SBE message type",
                note = "SbeMessage is a sealed trait — only types generated by `ergo_sbe::Generator` can implement it. Import the generated module and use the provided decoder/encoder types directly."
            )]
            pub trait SbeMessage: super::__sbe_message_sealed::Sealed {
                const TEMPLATE_ID: u16;
                const BLOCK_LENGTH: usize;
                const SCHEMA_ID: u16;
                const SCHEMA_VERSION: u16;
            }

            mod private {
                pub trait Sealed {}
            }

            /// How a group decoder was obtained.
            ///
            /// A group reached through its message's tail is **attached**: the
            /// decoder knows the real parent body, so completing it can hand
            /// back the next message stage. A group wrapped standalone is
            /// **detached**: it iterates, random-accesses, and rewinds, but has
            /// no parent to return to, so it exposes no message-stage
            /// completion. The distinction is a zero-sized type parameter —
            /// no runtime field, branch, or allocation.
            pub trait GroupContext: private::Sealed {}

            /// Standalone group: no parent message stage. Default context.
            #[doc(hidden)]
            pub struct Detached(());
            impl private::Sealed for Detached {}
            impl GroupContext for Detached {}

            /// Group reached through a message tail; completion is available.
            ///
            /// There is deliberately no safe public constructor: attachment is
            /// a proof, not a claim a consumer can make.
            #[doc(hidden)]
            pub struct Attached(());
            impl private::Sealed for Attached {}
            impl GroupContext for Attached {}

            // Zero-sized header-state markers (defined per-module to avoid
            // forcing a runtime dependency on ergo_sbe).
            pub trait HeaderState: private::Sealed {}
            pub struct HeaderPresent;
            impl private::Sealed for HeaderPresent {}
            impl HeaderState for HeaderPresent {}
            pub struct HeaderAbsent;
            impl private::Sealed for HeaderAbsent {}
            impl HeaderState for HeaderAbsent {}

            /// Typestate for whether fixed fields have been committed via
            /// `fixed(&FixedFields)`. Tail (group/var-data) methods are only
            /// available on [`FieldsFixed`].
            pub trait FieldsState: private::Sealed {}
            /// Initial encoder stage — fixed fields / `fixed()` / `raw_fixed()` only.
            pub struct FieldsUnfixed;
            impl private::Sealed for FieldsUnfixed {}
            impl FieldsState for FieldsUnfixed {}
            /// After `fixed(&FixedFields)` — ordered group/var-data tails only.
            pub struct FieldsFixed;
            impl private::Sealed for FieldsFixed {}
            impl FieldsState for FieldsFixed {}

            /// Return type for group closures (`add`, `bids`, …).
            /// Closures return `Result<(), EncodeError>`; `?` just works.
            pub type GroupResult = Result<(), EncodeError>;

            pub trait IntoGroupResult {
                fn into_group_result(self) -> GroupResult;
            }
            impl IntoGroupResult for () {
                #[inline]
                fn into_group_result(self) -> GroupResult { Ok(()) }
            }
            impl IntoGroupResult for GroupResult {
                #[inline]
                fn into_group_result(self) -> GroupResult { self }
            }

        }
    };

    syn::parse_str::<syn::File>(&module.to_string())
        .map(|file| prettyplease::unparse(&file))
        .expect("generated SBE runtime must be valid Rust syntax")
}

/// Token appended when a generated identifier collides with a Rust keyword.
/// Set for the duration of a codegen pass via [`with_keyword_append`].
thread_local! {
    static KEYWORD_APPEND: std::cell::RefCell<String> = std::cell::RefCell::new("_".into());
}

/// Run `f` with a custom keyword-append token (Java `sbe.keyword.append.token`).
pub(crate) fn with_keyword_append<R>(token: &str, f: impl FnOnce() -> R) -> R {
    KEYWORD_APPEND.with(|cell| {
        let prev = cell.replace(token.to_string());
        let out = f();
        *cell.borrow_mut() = prev;
        out
    })
}

fn keyword_append_token() -> String {
    KEYWORD_APPEND.with(|c| c.borrow().clone())
}

/// Name of the generated module's private sealing child.
pub(crate) const SEALED_MODULE: &str = "__sbe_message_sealed";

/// Per-schema state that travels explicitly through one generation pass,
/// rather than living in ambient global/thread-local state a re-entrant hook
/// (one that invokes a nested `Generator`) could observe or clobber.
///
/// `sealed_path` is the module holding the
/// `SbeMessage` sealing trait, as seen from the generated module currently
/// being emitted. A module that emits its own `sbe_rt` owns the sealing
/// module outright, so the path is the bare private child
/// ([`SEALED_MODULE`]). A module importing a shared runtime has to name the
/// owner's copy instead — otherwise its message types could not satisfy the
/// shared `SbeMessage` supertrait at all.
pub(crate) struct GenerationContext {
    pub(crate) sealed_path: syn::Path,
    /// The built-in conversions this module emits or imports.
    pub(crate) built_ins: Vec<super::BuiltInImpl>,
}

/// The sealing module declaration for a generated module that owns the
/// runtime. Always `pub(crate)`: sibling generated modules in the same crate
/// (multi-schema shared runtime) can name `super::shared::__sbe_message_sealed`,
/// but no other crate can implement `SbeMessage`. A `pub mod` would let
/// consumers forge message metadata when the shared module itself is public.
pub(crate) fn generate_sealed_module_src() -> String {
    format!(
        "/// Sealing marker for [`sbe_rt::SbeMessage`]. Private to this generated\n\
         /// module: no consumer can name it, so no consumer can forge message\n\
         /// metadata by implementing `SbeMessage` for its own type.\n\
         pub(crate) mod {SEALED_MODULE} {{\n    \
         pub trait Sealed {{}}\n\
         }}\n\n"
    )
}

thread_local! {
    static DEPRECATED_ATTRS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Highest `sinceVersion` the generated *encoder* still emits.
    /// `Some(u16::MAX)` (the default) means every version in the schema is
    /// encodable; `None` means the enclosing subtree has no encoder at all.
    static ENCODE_VERSION_CAP: std::cell::Cell<Option<u16>> =
        const { std::cell::Cell::new(Some(u16::MAX)) };
}

/// Run `f` with `#[deprecated]` emission enabled (`with_deprecated_attrs()`).
/// When off (default), no `#[deprecated]` is emitted anywhere — avoiding the
/// Rust cascade where deprecating a generated type warns at every `impl` on it.
pub(crate) fn with_deprecated_attrs<R>(enabled: bool, f: impl FnOnce() -> R) -> R {
    DEPRECATED_ATTRS.with(|cell| {
        let prev = cell.get();
        cell.set(enabled);
        let out = f();
        cell.set(prev);
        out
    })
}

fn deprecated_attrs_enabled() -> bool {
    DEPRECATED_ATTRS.with(|c| c.get())
}

/// Run `f` with the encoder's acting-version cap in scope. Decoder codegen
/// reads it to avoid naming encoder-owned items that `for_encode` dropped.
pub(crate) fn with_encode_version_cap<R>(cap: Option<u16>, f: impl FnOnce() -> R) -> R {
    ENCODE_VERSION_CAP.with(|cell| {
        let prev = cell.get();
        cell.set(cap);
        let out = f();
        cell.set(prev);
        out
    })
}

pub(crate) fn encode_version_cap() -> Option<u16> {
    ENCODE_VERSION_CAP.with(|c| c.get())
}

/// True when `for_encode(cap)` keeps a member introduced at `since_version`,
/// i.e. the encoder-owned items naming it are generated.
pub(crate) fn encodable_at(since_version: u16) -> bool {
    matches!(encode_version_cap(), Some(cap) if since_version <= cap)
}

/// Rust keywords that cannot be used as bare identifiers.
pub(crate) fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "abstract"
            | "become"
            | "box"
            | "do"
            | "final"
            | "macro"
            | "override"
            | "priv"
            | "try"
            | "typeof"
            | "unsized"
            | "virtual"
            | "yield"
            | "gen"
            | "union"
    )
}

fn avoid_keyword(mut name: String) -> String {
    // `_` is a reserved identifier in Rust — can't be used as a raw ident (`r#_` also fails).
    // Rename it explicitly so field/getter names don't break compilation.
    if name == "_" {
        return "underscore".to_string();
    }
    if is_rust_keyword(&name) {
        name.push_str(&keyword_append_token());
    }
    name
}

pub(crate) fn to_pascal_case(s: &str) -> String {
    let mut res = String::new();
    let mut capitalize_next = true;
    let mut prev_is_lower = false;
    for c in s.chars() {
        if c == '_' || c == '-' || c == ' ' {
            capitalize_next = true;
            prev_is_lower = false;
        } else if c.is_uppercase() {
            if prev_is_lower {
                capitalize_next = true;
            }
            if capitalize_next {
                res.extend(c.to_uppercase());
                capitalize_next = false;
            } else {
                res.push(c);
            }
            prev_is_lower = false;
        } else {
            if capitalize_next {
                res.extend(c.to_uppercase());
                capitalize_next = false;
            } else {
                res.push(c);
            }
            prev_is_lower = true;
        }
    }
    avoid_keyword(res)
}

/// Names already claimed by enums, sets, and composites in a schema module.
/// Used to disambiguate `{Message}Schema` constant markers.
pub(crate) fn occupied_type_names(elements: &SchemaElements) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    for e in &elements.enums {
        names.insert(to_pascal_case(&e[0].name));
    }
    for s in &elements.sets {
        names.insert(to_pascal_case(&s[0].name));
    }
    for c in &elements.composites {
        names.insert(to_pascal_case(&c[0].name));
    }
    names
}

/// Marker type holding schema constants for a message (`CarSchema::TEMPLATE_ID`).
///
/// When a composite/enum/set is already named `{Msg}Schema`, use
/// `{Msg}MessageSchema` (then numbered suffixes) so the module still compiles.
pub(crate) fn schema_marker_ident(
    msg_pascal: &str,
    occupied: &std::collections::HashSet<String>,
) -> syn::Ident {
    let primary = format!("{msg_pascal}Schema");
    if !occupied.contains(&primary) {
        return syn::Ident::new(&primary, proc_macro2::Span::call_site());
    }
    let alt = format!("{msg_pascal}MessageSchema");
    if !occupied.contains(&alt) {
        return syn::Ident::new(&alt, proc_macro2::Span::call_site());
    }
    let mut n = 2usize;
    loop {
        let name = format!("{msg_pascal}MessageSchema{n}");
        if !occupied.contains(&name) {
            return syn::Ident::new(&name, proc_macro2::Span::call_site());
        }
        n += 1;
    }
}

/// Which flavour of text a schema-declared `characterEncoding` names, or
/// `None` for binary/unspecified var-data.
pub(crate) enum TextEncoding {
    Utf8,
    Ascii,
}

/// Classifies a `characterEncoding` value for `*_as_str` accessor generation.
///
/// `characterEncoding` is free text in the SBE spec, not a closed enum —
/// schemas legally spell UTF-8 as `UTF-8` or `UTF8`, and ASCII as `ASCII` or
/// `US-ASCII` (case-insensitively). Every location that emits a `*_as_str`
/// accessor — message decode, group-entry decode, memoized decode,
/// message/entry encode — must agree on what counts
/// as text through this one function. A narrower match in only some of those
/// locations doesn't error; it silently drops the accessor there while
/// leaving it present elsewhere, which is worse than an error and exactly
/// the defect class this generator has shipped before.
pub(crate) fn text_encoding_kind(character_encoding: Option<&str>) -> Option<TextEncoding> {
    let enc = character_encoding?;
    if enc.eq_ignore_ascii_case("UTF-8") || enc.eq_ignore_ascii_case("UTF8") {
        Some(TextEncoding::Utf8)
    } else if enc.eq_ignore_ascii_case("ASCII") || enc.eq_ignore_ascii_case("US-ASCII") {
        Some(TextEncoding::Ascii)
    } else {
        None
    }
}

/// The `MAX` argument of `sbe_rt::checked_var_data_bounds` for a var-data
/// field: its length type's `maxValue`, or no limit when the schema gives none.
/// Every decode location takes it from here so the lanes cannot disagree.
pub(crate) fn var_data_max_lit(max_length: Option<usize>) -> syn::LitInt {
    let max = max_length.map_or(u64::MAX, |m| m as u64);
    syn::LitInt::new(&max.to_string(), proc_macro2::Span::call_site())
}

pub(crate) fn to_snake_case(s: &str) -> String {
    let mut res = String::new();
    let mut prev_is_lower = false;
    let mut _prev_is_upper = false;
    for c in s.chars() {
        if c == '_' || c == '-' || c == ' ' {
            res.push('_');
            prev_is_lower = false;
            _prev_is_upper = false;
        } else if c.is_uppercase() {
            if prev_is_lower {
                res.push('_');
            }
            res.extend(c.to_lowercase());
            prev_is_lower = false;
            _prev_is_upper = true;
        } else {
            res.push(c);
            prev_is_lower = true;
            _prev_is_upper = false;
        }
    }
    let mut clean = String::new();
    for c in res.chars() {
        if c == '_' && clean.ends_with('_') {
            continue;
        }
        clean.push(c);
    }
    avoid_keyword(clean)
}

pub(crate) fn to_upper_snake_case(s: &str) -> String {
    // Uppercase after snake conversion; re-apply keyword rule on the upper form
    // only if the snake form itself was not already rewritten (keywords are lowercase).
    to_snake_case(s).to_uppercase()
}

pub(crate) fn constant_value_expr(prim: PrimitiveType, val: &str) -> String {
    // Before the valueRef check: `-1.5` splits on '.' like `Enum.variant`, and
    // an enum can never be float-encoded, so a float constant is never a valueRef.
    match prim {
        PrimitiveType::Float => {
            if let Some(v) = crate::xml::parse_sbe_float::<f32>(val) {
                return float_literal(
                    v.is_nan(),
                    v.is_infinite(),
                    v.is_sign_negative(),
                    "f32",
                    &format!("{v:?}"),
                );
            }
        }
        PrimitiveType::Double => {
            if let Some(v) = crate::xml::parse_sbe_float::<f64>(val) {
                return float_literal(
                    v.is_nan(),
                    v.is_infinite(),
                    v.is_sign_negative(),
                    "f64",
                    &format!("{v:?}"),
                );
            }
        }
        _ => {}
    }
    // Convert dotted valueRef like "TimeUnit.nanosecond" → "TimeUnit::Nanosecond".
    // Only if the prefix is non-numeric — float constants like "1.5" must not
    // be mistaken for enum references.
    if let Some((enum_name, variant)) = val.split_once('.')
        && enum_name.chars().any(|c| !c.is_ascii_digit())
    {
        let enum_ref = format!("{}::{}", to_pascal_case(enum_name), to_pascal_case(variant));
        return match prim {
            PrimitiveType::UInt8 => format!("{enum_ref} as u8"),
            PrimitiveType::UInt16 => format!("{enum_ref} as u16"),
            PrimitiveType::UInt32 => format!("{enum_ref} as u32"),
            PrimitiveType::UInt64 => format!("{enum_ref} as u64"),
            PrimitiveType::Int8 => format!("{enum_ref} as i8"),
            PrimitiveType::Int16 => format!("{enum_ref} as i16"),
            PrimitiveType::Int32 => format!("{enum_ref} as i32"),
            PrimitiveType::Int64 => format!("{enum_ref} as i64"),
            _ => enum_ref,
        };
    }
    match prim {
        // The parser checks a single-char constant is one ASCII character; a
        // byte literal cannot hold `'`, `\` or a line break unescaped.
        PrimitiveType::Char => format!("b'{}'", val.as_bytes().escape_ascii()),
        _ => val.to_string(),
    }
}

/// A Rust expression for a parsed float: the named constants for NaN and the
/// infinities (no literal spells them), otherwise the exact `Debug` digits.
fn float_literal(nan: bool, infinite: bool, negative: bool, ty: &str, digits: &str) -> String {
    let sign = if negative { "-" } else { "" };
    if nan {
        format!("{ty}::NAN")
    } else if infinite {
        format!("{sign}{ty}::INFINITY")
    } else {
        format!("{digits}_{ty}")
    }
}

/// Null test for an optional float/double read into `val`. A NaN null matches
/// any NaN (`is_nan()`), as sbe-tool does; any other null compares with `==`
/// against the schema value, as sbe-tool does, so `-0.0` also matches `0.0`.
pub(crate) fn float_null_check(prim: PrimitiveType, null_value: Option<u64>) -> String {
    let is_nan = match (prim, null_value) {
        (_, None) => true,
        (PrimitiveType::Float, Some(bits)) => f32::from_bits(bits as u32).is_nan(),
        (_, Some(bits)) => f64::from_bits(bits).is_nan(),
    };
    match null_value {
        Some(bits) if !is_nan => format!("val == {}", field_const_value_expr(bits, prim)),
        _ => "val.is_nan()".to_string(),
    }
}

/// Format a `u64` stored value as a valid Rust literal expression for the given type.
pub(crate) fn field_const_value_expr(val: u64, prim: PrimitiveType) -> String {
    match prim {
        PrimitiveType::Char | PrimitiveType::UInt8 => format!("{val}_u8"),
        PrimitiveType::UInt16 => format!("{val}_u16"),
        PrimitiveType::UInt32 => format!("{val}_u32"),
        PrimitiveType::UInt64 => format!("{val}_u64"),
        PrimitiveType::Int8 => format!("{}_i8", val as i8),
        PrimitiveType::Int16 => format!("{}_i16", val as i16),
        PrimitiveType::Int32 => format!("{}_i32", val as i32),
        PrimitiveType::Int64 => format!("{}_i64", val as i64),
        PrimitiveType::Float => format!("f32::from_bits({}u32)", val as u32),
        PrimitiveType::Double => format!("f64::from_bits({val})"),
    }
}

/// Emit field metadata + `*_NULL`/`*_MIN`/`*_MAX` constants (Java field statics parity).
pub(crate) fn emit_field_consts(f: &MessageField) -> proc_macro2::TokenStream {
    let upper_name = to_upper_snake_case(&f.name);
    let snake_name = to_snake_case(&f.name);
    let span = proc_macro2::Span::call_site();
    let mut tokens = proc_macro2::TokenStream::new();

    // Structural metadata (id / sinceVersion / offset / length) — always emitted.
    if let Some(id) = f.id {
        let id_ident = syn::Ident::new(&format!("{upper_name}_ID"), span);
        let id_lit = syn::LitInt::new(&id.to_string(), span);
        tokens.extend(quote::quote! {
            pub const #id_ident: u16 = #id_lit;
        });
    }
    {
        let since_ident = syn::Ident::new(&format!("{upper_name}_SINCE_VERSION"), span);
        let since_lit = syn::LitInt::new(&f.since_version.to_string(), span);
        let off_ident = syn::Ident::new(&format!("{upper_name}_ENCODING_OFFSET"), span);
        let off_lit = syn::LitInt::new(&f.offset.to_string(), span);
        let len_ident = syn::Ident::new(&format!("{upper_name}_ENCODING_LENGTH"), span);
        let enc_len = f.field_type.size();
        let len_lit = syn::LitInt::new(&enc_len.to_string(), span);
        tokens.extend(quote::quote! {
            pub const #since_ident: u16 = #since_lit;
            pub const #off_ident: usize = #off_lit;
            pub const #len_ident: usize = #len_lit;
        });
    }

    // MetaAttribute lookup (epoch / timeUnit / semanticType / presence).
    {
        let meta_fn = syn::Ident::new(&format!("{snake_name}_meta_attribute"), span);
        let presence = match f.presence {
            crate::Presence::Required => "required",
            crate::Presence::Optional => "optional",
            crate::Presence::Constant => "constant",
        };
        let presence_lit = syn::LitStr::new(presence, span);
        let epoch_arm = match f.epoch.as_deref() {
            Some(e) => {
                let lit = syn::LitStr::new(e, span);
                quote::quote! { Some(#lit) }
            }
            None => quote::quote! { None },
        };
        let time_arm = match f.time_unit.as_deref() {
            Some(t) => {
                let lit = syn::LitStr::new(t, span);
                quote::quote! { Some(#lit) }
            }
            None => quote::quote! { None },
        };
        let sem_arm = match f.semantic_type.as_deref() {
            Some(s) => {
                let lit = syn::LitStr::new(s, span);
                quote::quote! { Some(#lit) }
            }
            None => quote::quote! { None },
        };
        tokens.extend(quote::quote! {
            #[inline]
            pub const fn #meta_fn(attr: sbe_rt::MetaAttribute) -> Option<&'static str> {
                match attr {
                    sbe_rt::MetaAttribute::Epoch => #epoch_arm,
                    sbe_rt::MetaAttribute::TimeUnit => #time_arm,
                    sbe_rt::MetaAttribute::SemanticType => #sem_arm,
                    sbe_rt::MetaAttribute::Presence => Some(#presence_lit),
                }
            }
        });
    }

    match &f.field_type {
        FieldType::Primitive(prim, _) => {
            let r_type = rust_type(*prim);
            let r_type_ty: syn::Type = syn::parse_str(r_type).unwrap();
            if let Some(val) = f.null_value {
                let name_ident = syn::Ident::new(&format!("{upper_name}_NULL"), span);
                let expr = field_const_value_expr(val, *prim);
                let expr_parsed: syn::Expr = syn::parse_str(&expr).unwrap();
                tokens.extend(quote::quote! {
                    pub const #name_ident: #r_type_ty = #expr_parsed;
                });
            }
            if let Some(val) = f.min_value {
                let name_ident = syn::Ident::new(&format!("{upper_name}_MIN"), span);
                let expr = field_const_value_expr(val, *prim);
                let expr_parsed: syn::Expr = syn::parse_str(&expr).unwrap();
                tokens.extend(quote::quote! {
                    pub const #name_ident: #r_type_ty = #expr_parsed;
                });
            }
            if let Some(val) = f.max_value {
                let name_ident = syn::Ident::new(&format!("{upper_name}_MAX"), span);
                let expr = field_const_value_expr(val, *prim);
                let expr_parsed: syn::Expr = syn::parse_str(&expr).unwrap();
                tokens.extend(quote::quote! {
                    pub const #name_ident: #r_type_ty = #expr_parsed;
                });
            }
        }
        FieldType::Enum {
            name,
            encoding_type: _,
        } => {
            let target_name = to_pascal_case(name);
            let name_ident = syn::Ident::new(&format!("{upper_name}_NULL"), span);
            let target_ident = syn::Ident::new(&target_name, span);
            tokens.extend(quote::quote! {
                pub const #name_ident: #target_ident = #target_ident::NullVal;
            });
        }
        FieldType::Composite { .. } | FieldType::Set { .. } => {}
    }
    tokens
}

/// Whether `f` lies outside the extent [`emit_readable_extent_body`] proves.
///
/// Such a field may end past a valid frame's block. Unless a required field of
/// its version ends later in a group entry, every getter that reads it must
/// compare its end with `acting_block_length` first and return the absent value
/// instead: `None`, `NullVal`, the empty set or the null image. The extent,
/// [`absent_guard`] and [`message_absent_guard`] all key on this one predicate.
pub(crate) fn outside_readable_extent(f: &MessageField) -> bool {
    f.presence == Presence::Optional
}

/// Where the last of `fields` that a writer of `version` has ends, of those `keep` picks.
fn extent_of(fields: &[MessageField], version: u16, keep: impl Fn(&MessageField) -> bool) -> usize {
    fields
        .iter()
        .filter(|f| f.presence != Presence::Constant && f.since_version <= version && keep(f))
        .map(|f| f.offset.saturating_add(f.field_type.size()))
        .max()
        .unwrap_or(0)
}

/// `if ABSENT { return VALUE; }`, the first lines of the getter of field `f` of
/// a group entry with these `fields`; empty when every entry holds `f`.
///
/// A field is absent when the frame's version is older, or when the block is cut
/// before the field's end. A field that ends within the extent
/// [`emit_readable_extent_body`] proves needs no test for the cut: a group's
/// constructors refuse a shorter block. The others of one `sinceVersion` share
/// one test, so the compiler keeps one branch for all their getters
/// (`sbe_rt::past_block`).
pub(crate) fn absent_guard(
    f: &MessageField,
    fields: &[MessageField],
    value: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    guard(f, fields, value, false)
}

/// [`absent_guard`] for a message. Its bare `wrap` and `wrap_unchecked` take a
/// block length shorter than the extent, so a field within the extent has a test
/// of its own, which the compiler drops after `try_wrap`. A required field of
/// version 0 that is not an array goes without.
pub(crate) fn message_absent_guard(
    f: &MessageField,
    fields: &[MessageField],
    value: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let is_array = matches!(f.field_type, FieldType::Primitive(_, Some(_)));
    let tested = f.since_version > 0 || outside_readable_extent(f) || is_array;
    guard(f, fields, value, tested)
}

/// What the getter of the array field `f` returns when the frame does not have
/// it, and the line of its documentation that says so: the null of its type in
/// each element, as in sbe-tool. Text reads as empty, a `uint8` one too. A
/// required field of version 0 is in every frame that is not cut short.
pub(crate) fn absent_array(
    f: &MessageField,
    prim: PrimitiveType,
    len: &syn::LitInt,
) -> (proc_macro2::TokenStream, proc_macro2::TokenStream) {
    let is_text = prim == PrimitiveType::Char || f.character_encoding.is_some();
    if is_text || (f.since_version == 0 && !outside_readable_extent(f)) {
        let element = format_ident!("{}", rust_type(prim));
        return (
            quote::quote! { [0 as #element; #len] },
            proc_macro2::TokenStream::new(),
        );
    }
    let null = composite_member_null_value(prim, f.null_value);
    let doc =
        "Each element is the null value of its type when the message does not have the field.";
    (
        quote::quote! { [#null; #len] },
        quote::quote! { #[doc = #doc] },
    )
}

/// The guard of `f`; `tested_in_extent` is whether a field that ends within the
/// proven extent is tested too.
fn guard(
    f: &MessageField,
    fields: &[MessageField],
    value: &proc_macro2::TokenStream,
    tested_in_extent: bool,
) -> proc_macro2::TokenStream {
    let lit = |n: usize| syn::LitInt::new(&n.to_string(), proc_macro2::Span::call_site());
    let since = f.since_version;
    let end = f.offset.saturating_add(f.field_type.size());
    let proven = extent_of(fields, since, |f| !outside_readable_extent(f));
    let extent = extent_of(fields, since, |_| true);
    let mut tests = Vec::new();
    if since > 0 {
        let since = lit(usize::from(since));
        tests.push(quote::quote! { self.acting_version < #since });
    }
    let (end_lit, extent_lit) = (lit(end), lit(extent));
    if end > proven && extent > end {
        tests.push(quote::quote! {
            sbe_rt::past_block(#end_lit, #extent_lit, self.acting_block_length)
        });
    } else if end > proven || tested_in_extent {
        tests.push(quote::quote! { #end_lit > self.acting_block_length });
    }
    if tests.is_empty() {
        return proc_macro2::TokenStream::new();
    }
    quote::quote! {
        if #(#tests)||* {
            return #value;
        }
    }
}

/// The body of the `*_bool` getter of a `sinceVersion > 0` field, whose enum
/// getter `getter` and raw getter `raw_getter` both return `Option`. The null of
/// an optional field, or of any under `null_as_option`, is `Ok(None)`; any other
/// non-boolean value is `InvalidBoolean`, with the value on the wire.
pub(crate) fn versioned_bool_body(
    f: &MessageField,
    enum_ident: &syn::Ident,
    getter: &syn::Ident,
    raw_getter: &syn::Ident,
    field_name: &proc_macro2::TokenStream,
    null_as_option: bool,
) -> proc_macro2::TokenStream {
    let unless_null = (null_as_option || f.presence == Presence::Optional)
        .then(|| quote::quote! { if raw != #enum_ident::NullVal.raw() });
    // Under `null_as_option` the getter is `None` for an undeclared value too.
    let not_a_bool = if null_as_option {
        quote::quote! { None | Some(None) }
    } else {
        quote::quote! { Some(None) }
    };
    quote::quote! {
        match (self.#getter().map(#enum_ident::as_bool), self.#raw_getter()) {
            (#not_a_bool, Some(raw)) #unless_null => Err(sbe_rt::DecodeError::InvalidBoolean {
                field: #field_name,
                discriminant: raw as u64,
            }),
            (value, _) => Ok(value.flatten()),
        }
    }
}

/// The `[u8; size]` null image a `sinceVersion == 0` getter of composite field
/// `f` returns past the block; empty when `f` is in the readable extent, where
/// [`absent_guard`] emits nothing to use it.
pub(crate) fn absent_composite_image(
    f: &MessageField,
    comp_name: &str,
    size: usize,
    byte_order: ByteOrder,
    elements: &SchemaElements,
) -> proc_macro2::TokenStream {
    if !outside_readable_extent(f) {
        return proc_macro2::TokenStream::new();
    }
    super::nullification::composite_null_image(comp_name, size, byte_order, elements)
        .unwrap_or_else(|reason| {
            let msg = syn::LitStr::new(
                &format!(
                    "cannot derive null image for optional field '{}': {reason}",
                    f.name
                ),
                proc_macro2::Span::call_site(),
            );
            quote::quote! { compile_error!(#msg) }
        })
}

/// `mut` for a generated binding that the generated body writes to, else
/// nothing: an unused `mut` warns in a consumer that includes the code with a
/// plain `mod` or `include!`, without `sbe_mod!`'s allows.
pub(crate) fn mut_if(written: bool) -> Option<proc_macro2::TokenStream> {
    written.then(|| quote::quote!(mut))
}

/// Emit the version-aware `min_readable_fixed_extent` body:
/// `let mut m = N; if acting_version >= V { m = M; } … m`.
///
/// Required, non-constant fields that are active at `max_version` must fit.
/// Constant fields occupy no wire bytes, and fields
/// [`outside_readable_extent`] are read only behind a block-length guard.
///
/// This is NOT purely a safety bound — it doubles as a frame validity check.
/// Including a since-versioned required field in the extent rejects a
/// malformed frame *before* the decoder is constructed, rather than letting
/// the getter silently return `None`.
pub(crate) fn emit_readable_extent_body(fields: &[MessageField]) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let in_extent =
        |f: &&MessageField| f.presence != Presence::Constant && !outside_readable_extent(f);
    let extent_at = |version| extent_of(fields, version, |f| !outside_readable_extent(f));

    let mut versions: Vec<u16> = fields
        .iter()
        .filter(in_extent)
        .map(|f| f.since_version)
        .collect();
    versions.sort_unstable();
    versions.dedup();

    let m0 = extent_at(0);
    let m0_lit = syn::LitInt::new(&m0.to_string(), span);

    // Build one TokenStream per version guard branch so we can splice them
    // into one quote! block.
    let mut version_arms = proc_macro2::TokenStream::new();
    for &v in &versions {
        if v == 0 {
            continue;
        }
        let v_lit = syn::LitInt::new(&v.to_string(), span);
        let m = extent_at(v);
        let m_lit = syn::LitInt::new(&m.to_string(), span);
        version_arms.extend(quote::quote! {
            if acting_version >= #v_lit {
                m = #m_lit;
            }
        });
    }

    let mutability = mut_if(!version_arms.is_empty());
    quote::quote! {
        let #mutability m = #m0_lit;
        #version_arms
        m
    }
}

pub(crate) fn find_matching_end(
    tokens: &[Token],
    start: usize,
    begin: Signal,
    end: Signal,
) -> usize {
    let mut depth = 1;
    for j in (start + 1)..tokens.len() {
        if tokens[j].signal == begin {
            depth += 1;
        } else if tokens[j].signal == end {
            depth -= 1;
            if depth == 0 {
                return j;
            }
        }
    }
    tokens.len() - 1
}

/// Emit the enum type and its inherent impls.
pub(crate) fn generate_enum(src: &mut String, tokens: &[Token]) {
    let raw_name = &tokens[0].name;
    let name = to_pascal_case(raw_name);
    let encoding_type = tokens[0]
        .encoding
        .primitive_type
        .unwrap_or(PrimitiveType::UInt8);
    let r_type = rust_type(encoding_type);
    let is_char = encoding_type == PrimitiveType::Char;

    let name_ident = syn::Ident::new(&name, proc_macro2::Span::call_site());
    let r_type_ty: syn::Type = syn::parse_str(&r_type).unwrap();

    struct Variant {
        variant_ident: syn::Ident,
        disc: proc_macro2::TokenStream,
        description: Option<String>,
    }

    let variants: Vec<Variant> = tokens
        .iter()
        .filter(|t| t.signal == Signal::Encoding)
        .filter_map(|t| {
            let val = t.encoding.constant_value.as_ref()?;
            let variant_ident =
                syn::Ident::new(&to_pascal_case(&t.name), proc_macro2::Span::call_site());
            let variant_desc = t.encoding.description.clone();
            let disc: proc_macro2::TokenStream = if is_char {
                let byte = val.as_bytes().first().copied().unwrap_or(0);
                let lit = syn::LitByte::new(byte, proc_macro2::Span::call_site());
                quote::quote! { #lit }
            } else {
                let lit = val
                    .parse::<u64>()
                    .ok()
                    .map(|v| syn::LitInt::new(&v.to_string(), proc_macro2::Span::call_site()))
                    .or_else(|| {
                        val.parse::<i64>().ok().map(|v| {
                            syn::LitInt::new(&v.to_string(), proc_macro2::Span::call_site())
                        })
                    })
                    .unwrap_or_else(|| syn::LitInt::new(val, proc_macro2::Span::call_site()));
                quote::quote! { #lit }
            };
            Some(Variant {
                variant_ident,
                disc,
                description: variant_desc,
            })
        })
        .collect();

    let variant_names: Vec<_> = variants.iter().map(|v| &v.variant_ident).collect();
    let variant_discs: Vec<_> = variants.iter().map(|v| &v.disc).collect();

    let from_raw_arms: Vec<_> = variants
        .iter()
        .map(|v| {
            let disc = &v.disc;
            let vname = &v.variant_ident;
            quote::quote! { #disc => Self::#vname }
        })
        .collect();

    // An enum of exactly 0 and 1 (a side, a flag): one range test and a copy,
    // which is one compare and one select. LLVM finds that itself from three
    // values up; for two it tests each value, and a safe range test in front of
    // the match leaves a one-bit mask that costs every later comparison.
    // SAFETY (in the output): the enum is `repr` of this integer type and
    // declares both 0 and 1, the only values that pass the test.
    let zero_one_guard = (variants.len() == 2
        && !is_char
        && ["0", "1"]
            .iter()
            .all(|d| variants.iter().any(|v| v.disc.to_string() == *d)))
    .then(|| {
        quote::quote! {
            if matches!(val, 0..=1) {
                return unsafe { core::mem::transmute::<#r_type_ty, Self>(val) };
            }
        }
    });

    let try_from_raw_arms: Vec<_> = variants
        .iter()
        .map(|v| {
            let disc = &v.disc;
            let vname = &v.variant_ident;
            quote::quote! { #disc => Ok(Self::#vname) }
        })
        .collect();

    let bool_variants = crate::structured_ir::bool_enum(tokens).map(|b| {
        [b.no, b.yes]
            .map(|name| syn::Ident::new(&to_pascal_case(name), proc_macro2::Span::call_site()))
    });

    // From<bool> / From<Name> for bool impls for boolean types
    let from_bool_impl = if let Some([fv, tv]) = &bool_variants {
        quote::quote! {
            impl From<bool> for #name_ident {
                #[inline]
                fn from(val: bool) -> Self {
                    if val { Self::#tv } else { Self::#fv }
                }
            }

            impl TryFrom<#name_ident> for bool {
                type Error = ();
                #[inline]
                fn try_from(val: #name_ident) -> Result<Self, Self::Error> {
                    val.as_bool().ok_or(())
                }
            }
        }
    } else {
        quote::quote! {}
    };

    // as_bool() merged into the main impl block to avoid a separate impl
    // block that shifts code layout (LTO alignment regression).
    let as_bool_method = if let Some([fv, tv]) = &bool_variants {
        quote::quote! {
            /// Returns `Some(true)` / `Some(false)` for the valid boolean
            /// values. Returns `None` for `NullVal` or any unknown raw
            /// discriminant — the SBE boolean wire type is tri-state
            /// (F, T, null). Prefer this (or `TryFrom`) over treating the
            /// raw discriminant as a Rust `bool`.
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn as_bool(self) -> Option<bool> {
                match self {
                    Self::#fv => Some(false),
                    Self::#tv => Some(true),
                    _ => None,
                }
            }
        }
    } else {
        quote::quote! {}
    };

    let as_str_method = quote::quote! {
        /// Variant name as a `&'static str` — no allocation, unlike
        /// `.to_string()` through [`core::fmt::Display`].
        #[must_use = "discarding this value is almost always a mistake"]
        #[inline]
        pub const fn as_str(self) -> &'static str {
            match self {
                #(Self::#variant_names => stringify!(#variant_names),)*
                Self::NullVal => "NullVal",
            }
        }
    };

    // NullVal discriminant: use the schema's nullValue if set.
    // null_value is stored as u64 — reinterpret for signed encoding types.
    let null_disc: syn::LitInt = tokens[0]
        .encoding
        .null_value
        .map(|nv| {
            let val_str: String = match encoding_type {
                PrimitiveType::Int8 => (nv as i8 as i64).to_string(),
                PrimitiveType::Int16 => (nv as i16 as i64).to_string(),
                PrimitiveType::Int32 => (nv as i32 as i64).to_string(),
                PrimitiveType::Int64 => (nv as i64).to_string(),
                _ => nv.to_string(),
            };
            syn::LitInt::new(&val_str, proc_macro2::Span::call_site())
        })
        .unwrap_or_else(|| {
            let nv: i64 = match encoding_type {
                PrimitiveType::UInt8 => 255,
                PrimitiveType::UInt16 => 65535,
                PrimitiveType::UInt32 => 4_294_967_295_i64,
                PrimitiveType::UInt64 => i64::MAX,
                PrimitiveType::Int8 => -128,
                PrimitiveType::Int16 => -32768,
                PrimitiveType::Int32 => -2_147_483_648,
                PrimitiveType::Int64 => i64::MIN,
                PrimitiveType::Char => 0,
                _ => 255,
            };
            syn::LitInt::new(&nv.to_string(), proc_macro2::Span::call_site())
        });
    let null_disc_ts: proc_macro2::TokenStream = quote::quote! { #null_disc };

    if let Some(ref desc) = tokens[0].encoding.description {
        push_description_doc(src, desc);
    } else {
        src.push_str("/// SBE enum `");
        src.push_str(&tokens[0].name);
        src.push_str("` — wire discriminant ");
        src.push_str(&r_type);
        src.push_str(".\n");
    }

    // Build variant declarations with doc comments
    let variant_decls: Vec<proc_macro2::TokenStream> = variants
        .iter()
        .map(|v| {
            let name = &v.variant_ident;
            let disc = &v.disc;
            if let Some(ref desc) = v.description {
                let doc = doc_attr_tokens(desc);
                quote::quote! {
                    #doc
                    #name = #disc,
                }
            } else {
                quote::quote! { #name = #disc, }
            }
        })
        .collect();

    let tokens = quote::quote! {
        #[repr(#r_type_ty)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum #name_ident {
            #(#variant_decls)*
            /// The schema's null value. [`Self::from_raw`] also maps an undeclared
            /// discriminant here; use [`Self::try_from_raw`] to tell them apart.
            NullVal = #null_disc_ts,
        }

        impl #name_ident {
            /// Wire discriminant.
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn raw(self) -> #r_type_ty {
                self as #r_type_ty
            }

            /// Reconstruct from a wire discriminant. `NullVal` for the null value
            /// and for any undeclared one; [`Self::try_from_raw`] tells them apart.
            #[inline]
            pub const fn from_raw(val: #r_type_ty) -> Self {
                #zero_one_guard
                match val {
                    #(#from_raw_arms,)*
                    _ => Self::NullVal,
                }
            }

            /// Reconstruct from a wire discriminant, refusing an undeclared one.
            /// Only the schema's own null value is `Ok(NullVal)`.
            ///
            /// # Errors
            ///
            /// [`sbe_rt::UnknownEnum`], carrying the raw discriminant, when `val` is
            /// neither a declared value nor the null value.
            #[inline]
            pub const fn try_from_raw(val: #r_type_ty) -> Result<Self, sbe_rt::UnknownEnum> {
                match val {
                    #(#try_from_raw_arms,)*
                    #null_disc_ts => Ok(Self::NullVal),
                    _ => Err(sbe_rt::UnknownEnum { discriminant: val as i128 }),
                }
            }

            /// Map [`Self::NullVal`] → [`None`], any other variant → [`Some`].
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn as_option(self) -> Option<Self> {
                if matches!(self, Self::NullVal) { None } else { Some(self) }
            }

            #as_str_method

            #as_bool_method
        }

        impl From<#name_ident> for #r_type_ty {
            #[inline]
            fn from(val: #name_ident) -> Self {
                val as #r_type_ty
            }
        }

        impl From<#r_type_ty> for #name_ident {
            #[inline]
            fn from(val: #r_type_ty) -> Self {
                Self::from_raw(val)
            }
        }

        impl core::fmt::Display for #name_ident {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl core::str::FromStr for #name_ident {
            type Err = ();

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    #(stringify!(#variant_names) => Ok(Self::#variant_names),)*
                    "NullVal" => Ok(Self::NullVal),
                    _ => Err(()),
                }
            }
        }

        #from_bool_impl
    };

    let formatted = syn::parse_str::<syn::File>(&tokens.to_string())
        .map(|file| prettyplease::unparse(&file))
        .unwrap_or_else(|_| tokens.to_string());
    src.push_str(&formatted);
    src.push('\n');
}

/// Clear bits of set choices whose `sinceVersion` is newer than
/// `self.acting_version`, then return that word.
///
/// Java and C++ do this inside the set's instance getter
/// (`actingVersion < sinceVersion` returns false; `sinceVersion` 0 emits
/// no check). ergo-sbe sets are plain words, so the message and group
/// decoders apply the mask when they build the value. The buffer is left
/// as it arrived. A group `raw_<field>()` accessor stays the wire word.
/// A set nested in a composite is not masked: Java passes no acting
/// version into a composite's set, so those getters keep the current
/// schema version and still report the bit.
///
/// Returns `raw_word` unchanged when every choice is `sinceVersion` 0.
pub(crate) fn apply_set_choice_version_mask(
    elements: &SchemaElements,
    set_name: &str,
    word_ty: &syn::Type,
    raw_word: TokenStream,
) -> TokenStream {
    let Some(set) = elements
        .sets
        .iter()
        .find(|tokens| tokens.first().is_some_and(|token| token.name == set_name))
    else {
        return raw_word;
    };

    let mut clears = Vec::new();
    for token in set.iter().filter(|token| token.signal == Signal::Encoding) {
        if token.encoding.since_version == 0 {
            continue;
        }
        let Some(bit_text) = token.encoding.constant_value.as_deref() else {
            continue;
        };
        let Ok(bit) = bit_text.parse::<u8>() else {
            continue;
        };
        let since_lit = syn::LitInt::new(
            &token.encoding.since_version.to_string(),
            proc_macro2::Span::call_site(),
        );
        let bit_lit = syn::LitInt::new(&bit.to_string(), proc_macro2::Span::call_site());
        // `(1 as T)` so bit 63 of a `u64` is a typed shift, not an `i32` overflow.
        clears.push(quote::quote! {
            if self.acting_version < #since_lit {
                clear |= (1 as #word_ty) << #bit_lit;
            }
        });
    }

    if clears.is_empty() {
        return raw_word;
    }

    quote::quote! {
        (#raw_word) & !{
            let mut clear: #word_ty = 0;
            #(#clears)*
            clear
        }
    }
}

pub(crate) fn generate_set(src: &mut String, tokens: &[Token]) {
    let raw_name = &tokens[0].name;
    let name = to_pascal_case(raw_name);
    let encoding_type = tokens[0]
        .encoding
        .primitive_type
        .unwrap_or(PrimitiveType::UInt8);
    let r_type = rust_type(encoding_type);

    let name_ident = syn::Ident::new(&name, proc_macro2::Span::call_site());
    let r_type_ty: syn::Type = syn::parse_str(&r_type).unwrap();

    let mut bits: Vec<proc_macro2::TokenStream> = Vec::new();
    let mut choice_getters: Vec<syn::Ident> = Vec::new();
    let mut choice_setters: Vec<syn::Ident> = Vec::new();
    let mut choice_name_strs: Vec<syn::LitStr> = Vec::new();
    for t in tokens.iter().filter(|t| t.signal == Signal::Encoding) {
        let Some(val) = t.encoding.constant_value.as_ref() else {
            continue;
        };
        let bit_index: u8 = val.parse().unwrap_or(0);
        let snake = to_snake_case(&t.name);
        let is_bit_name = quote::format_ident!("is_{}", snake);
        let set_bit_name = syn::Ident::new(&snake, proc_macro2::Span::call_site());
        let bit_lit = syn::LitInt::new(&bit_index.to_string(), proc_macro2::Span::call_site());
        choice_getters.push(is_bit_name.clone());
        choice_setters.push(set_bit_name.clone());
        choice_name_strs.push(syn::LitStr::new(&t.name, proc_macro2::Span::call_site()));
        bits.push(quote::quote! {
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn #is_bit_name(self) -> bool {
                (self.0 & (1 << #bit_lit)) != 0
            }

            #[inline]
            pub const fn #set_bit_name(&mut self, val: bool) -> &mut Self {
                if val {
                    self.0 |= 1 << #bit_lit;
                } else {
                    self.0 &= !(1 << #bit_lit);
                }
                self
            }
        });
    }

    // Emit set doc from the type's XML description.
    if let Some(ref desc) = tokens[0].encoding.description {
        push_description_doc(src, desc);
    } else {
        src.push_str("/// SBE bitset `");
        src.push_str(&tokens[0].name);
        src.push_str("` — wire type ");
        src.push_str(&r_type);
        src.push_str(".\n");
    }

    let tokens = quote::quote! {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
        #[repr(transparent)]
        pub struct #name_ident(pub #r_type_ty);

        impl #name_ident {
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn raw(self) -> #r_type_ty {
                self.0
            }

            #[inline]
            pub const fn default() -> Self {
                Self(0)
            }

            #(#bits)*
        }

        impl From<#r_type_ty> for #name_ident {
            #[inline]
            fn from(val: #r_type_ty) -> Self {
                Self(val)
            }
        }

        impl From<#name_ident> for #r_type_ty {
            #[inline]
            fn from(val: #name_ident) -> Self {
                val.0
            }
        }

        impl core::fmt::Display for #name_ident {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                let mut first = true;
                #(
                    if self.#choice_getters() {
                        if !first {
                            f.write_str("|")?;
                        }
                        f.write_str(#choice_name_strs)?;
                        first = false;
                    }
                )*
                Ok(())
            }
        }

        impl core::str::FromStr for #name_ident {
            type Err = ();

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let mut v = Self::default();
                if s.is_empty() {
                    return Ok(v);
                }
                for part in s.split('|') {
                    let part = part.trim();
                    let mut matched = false;
                    #(
                        if part == #choice_name_strs {
                            v.#choice_setters(true);
                            matched = true;
                        }
                    )*
                    if !matched {
                        sbe_rt::cold();
                        return Err(());
                    }
                }
                Ok(v)
            }
        }
    };

    let formatted = syn::parse_str::<syn::File>(&tokens.to_string())
        .map(|file| prettyplease::unparse(&file))
        .unwrap_or_else(|_| tokens.to_string());
    src.push_str(&formatted);
    src.push('\n');
}

/// Emit a composite as a **wire image** plus flyweight decoder.
///
/// Layout contract (do not “simplify” to `#[repr(C)]` native fields):
/// - `#[repr(transparent)] pub struct Name(pub [u8; N])` — value == on-wire bytes
/// - getters/setters use `from_{le,be}_bytes` / `to_{le,be}_bytes` at schema offsets
/// - flyweight `NameDecoder { buf, offset }` for zero-copy reads from a message buffer
/// - `const _: () = assert!(size_of::<Name>() == N)`
///
/// On little-endian hosts, `from_le_bytes` is effectively a plain load; this is
/// the safe equivalent of “overlay a struct on the buffer” without padding or
/// unaligned UB. See README “Composite layout & little-endian”.
/// Null-sentinel comparison for a `presence="optional"` composite member
/// (e.g. a Decimal composite's `mantissa`). Mirrors the top-level optional
/// primitive field check in `message_decoder.rs`: [`float_null_check`] for
/// float/double, otherwise wire equality against the schema `nullValue`
/// (default 0, matching top-level optionals).
pub(crate) fn composite_member_null_check(
    prim: PrimitiveType,
    null_value: Option<u64>,
) -> proc_macro2::TokenStream {
    if prim == PrimitiveType::Float || prim == PrimitiveType::Double {
        let check: syn::Expr = syn::parse_str(&float_null_check(prim, null_value))
            .expect("float null check is a valid expression");
        quote::quote! { #check }
    } else {
        let null_val = null_value.unwrap_or(0);
        let null_lit = syn::LitInt::new(&format!("{null_val}_u64"), proc_macro2::Span::call_site());
        let r_type_ty: syn::Type = syn::parse_str(rust_type(prim)).unwrap();
        quote::quote! { val == #null_lit as #r_type_ty }
    }
}

/// The expression for the value an absent optional composite member writes:
/// the schema `nullValue` (default 0; a float's default is the quiet NaN), the
/// same value [`composite_member_null_check`] reads back as `None`.
fn composite_member_null_value(
    prim: PrimitiveType,
    null_value: Option<u64>,
) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let r_type_ty = format_ident!("{}", rust_type(prim));
    match (prim, null_value) {
        (PrimitiveType::Float, Some(bits)) => {
            let bits = syn::LitInt::new(&format!("{}u32", bits as u32), span);
            quote::quote! { f32::from_bits(#bits) }
        }
        (PrimitiveType::Double, Some(bits)) => {
            let bits = syn::LitInt::new(&bits.to_string(), span);
            quote::quote! { f64::from_bits(#bits) }
        }
        (PrimitiveType::Float | PrimitiveType::Double, None) => {
            quote::quote! { #r_type_ty::NAN }
        }
        (_, null_value) => {
            let null_lit = syn::LitInt::new(&format!("{}_u64", null_value.unwrap_or(0)), span);
            quote::quote! { #null_lit as #r_type_ty }
        }
    }
}

/// A composite decoder's constructor `ctor` (`try_wrap` or `wrap_unchecked`).
///
/// The member getters keep the names they had before the constructors
/// existed, so the allocator appends `_flyweight` to a constructor's name
/// until no member getter holds it. The decoder emits it
/// and every parent getter calls it through [`composite_decoder_ctor_of`].
pub(crate) fn composite_decoder_ctor(members: &[CompositeMember], ctor: &str) -> syn::Ident {
    let name = super::conversion_helpers::free_name(ctor, "_flyweight", |n| {
        members.iter().any(|m| to_snake_case(&m.name) == n)
    });
    syn::Ident::new(&name, proc_macro2::Span::call_site())
}

/// [`composite_decoder_ctor`] for the composite type `comp_name` of `elements`.
pub(crate) fn composite_decoder_ctor_of(
    elements: &SchemaElements,
    comp_name: &str,
    ctor: &str,
) -> syn::Ident {
    let members = elements
        .composites
        .iter()
        .find(|c| c.first().is_some_and(|t| t.name == comp_name))
        .map(|c| parse_composite_members(c))
        .unwrap_or_default();
    composite_decoder_ctor(&members, ctor)
}

/// What a composite is to the message headers of a schema set.
#[derive(Clone, Copy)]
pub(crate) struct HeaderRole {
    /// The header of the schema that declares it.
    pub(crate) own: bool,
    /// The header of any schema in the set, so it gets the peek helpers.
    pub(crate) peeked: bool,
}

/// `MESSAGE_HEADER_ENCODED_LENGTH` for a header of `size` bytes.
pub(crate) fn header_length_const(size: usize) -> proc_macro2::TokenStream {
    let size = syn::LitInt::new(&size.to_string(), proc_macro2::Span::call_site());
    quote::quote! {
        /// Canonical wire size of the SBE message header.
        pub const MESSAGE_HEADER_ENCODED_LENGTH: usize = #size;
    }
}

pub(crate) fn generate_composite(
    src: &mut String,
    tokens: &[Token],
    byte_order: ByteOrder,
    header: HeaderRole,
) {
    let raw_name = &tokens[0].name;
    let name = to_pascal_case(raw_name);
    let size = tokens[0].encoding.offset.unwrap_or(0);

    let members = parse_composite_members(tokens);

    let has_float = members.iter().any(|m| {
        matches!(
            &m.member_type,
            MemberType::Primitive {
                prim: PrimitiveType::Float | PrimitiveType::Double,
                ..
            }
        )
    });

    let name_ident = syn::Ident::new(&name, proc_macro2::Span::call_site());
    let size_lit = syn::LitInt::new(&size.to_string(), proc_macro2::Span::call_site());

    let derives = if has_float {
        quote::quote! { Clone, Copy, PartialEq, PartialOrd }
    } else {
        quote::quote! { Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash }
    };

    let order_suffix = match byte_order {
        ByteOrder::LittleEndian => "le",
        ByteOrder::BigEndian => "be",
    };
    let from_method = syn::Ident::new(
        &format!("from_{order_suffix}_bytes"),
        proc_macro2::Span::call_site(),
    );
    let to_method = syn::Ident::new(
        &format!("to_{order_suffix}_bytes"),
        proc_macro2::Span::call_site(),
    );

    let mut getters = proc_macro2::TokenStream::new();
    let mut ctor_params = Vec::new();
    let mut ctor_body = proc_macro2::TokenStream::new();

    for m in &members {
        let field_name = to_snake_case(&m.name);
        let field_ident = syn::Ident::new(&field_name, proc_macro2::Span::call_site());
        let offset_lit = syn::LitInt::new(&m.offset.to_string(), proc_macro2::Span::call_site());

        if let Some(ref desc) = m.description {
            getters.extend(doc_attr_tokens(desc));
        }

        match &m.member_type {
            MemberType::Primitive {
                prim,
                length,
                presence,
                constant_value,
                null_value,
            } => {
                let r_type_str = rust_type(*prim);
                let r_type_ty: syn::Type = syn::parse_str(r_type_str).unwrap();
                let prim_size = prim.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());

                if *presence == Presence::Constant {
                    if let Some(val) = constant_value {
                        if *prim == PrimitiveType::Char && val.len() > 1 {
                            let val_lit = syn::LitStr::new(val, proc_macro2::Span::call_site());
                            getters.extend(quote::quote! {
                                #[must_use = "discarding this value is almost always a mistake"]
                                #[inline]
                                pub const fn #field_ident(&self) -> &'static str {
                                    #val_lit
                                }
                            });
                        } else {
                            let expr_str = constant_value_expr(*prim, val);
                            let expr: syn::Expr = syn::parse_str(&expr_str).unwrap();
                            getters.extend(quote::quote! {
                                #[must_use = "discarding this value is almost always a mistake"]
                                #[inline]
                                pub const fn #field_ident(&self) -> #r_type_ty {
                                    #expr
                                }
                            });
                        }
                    }
                    continue; // no ctor param for constants
                }

                if let Some(len) = length {
                    let len_lit =
                        syn::LitInt::new(&len.to_string(), proc_macro2::Span::call_site());
                    let array_ty: syn::Type =
                        syn::parse_str(&format!("[{}; {}]", r_type_str, len)).unwrap();
                    ctor_params.push(quote::quote! { #field_ident: #array_ty });

                    if *len > 0 {
                        getters.extend(quote::quote! {
                            #[must_use = "discarding this value is almost always a mistake"]
                            #[inline]
                            pub fn #field_ident(&self) -> [#r_type_ty; #len_lit] {
                                let mut res = [0 as #r_type_ty; #len_lit];
                                let mut idx = 0;
                                while idx < #len_lit {
                                    let offset = #offset_lit + idx * #prim_size_lit;
                                    res[idx] = #r_type_ty::#from_method(
                                        read_bytes::<#prim_size_lit>(&self.0, offset)
                                    );
                                    idx += 1;
                                }
                                res
                            }
                        });

                        ctor_body.extend(quote::quote! {
                            let mut idx = 0;
                            while idx < #len_lit {
                                let val_bytes = #field_ident[idx].#to_method();
                                write_bytes::<#prim_size_lit>(&mut bytes, #offset_lit + idx * #prim_size_lit, &val_bytes);
                                idx += 1;
                            }
                        });
                    } else {
                        // zero-length array: return empty array immediately
                        let zero_ty: syn::Type =
                            syn::parse_str(&format!("[{}; 0]", r_type_str)).unwrap();
                        getters.extend(quote::quote! {
                            #[must_use = "discarding this value is almost always a mistake"]
                            #[inline]
                            pub fn #field_ident(&self) -> #zero_ty {
                                []
                            }
                        });
                    }
                } else {
                    if *presence == Presence::Optional {
                        // `None` writes the schema's null, the value the getter below reads
                        // back as `None`.
                        let null_expr = composite_member_null_value(*prim, *null_value);
                        ctor_params.push(quote::quote! { #field_ident: Option<#r_type_ty> });
                        ctor_body.extend(quote::quote! {
                            let #field_ident: #r_type_ty = match #field_ident {
                                Some(value) => value,
                                None => #null_expr,
                            };
                        });
                    } else {
                        ctor_params.push(quote::quote! { #field_ident: #r_type_ty });
                    }

                    if *presence == Presence::Optional {
                        let null_check = composite_member_null_check(*prim, *null_value);
                        getters.extend(quote::quote! {
                            #[must_use = "discarding this value is almost always a mistake"]
                            #[inline]
                            pub fn #field_ident(&self) -> Option<#r_type_ty> {
                                let val = #r_type_ty::#from_method(read_bytes::<#prim_size_lit>(&self.0, #offset_lit));
                                if #null_check { None } else { Some(val) }
                            }
                        });
                    } else {
                        getters.extend(quote::quote! {
                            #[must_use = "discarding this value is almost always a mistake"]
                            #[inline]
                            pub fn #field_ident(&self) -> #r_type_ty {
                                #r_type_ty::#from_method(read_bytes::<#prim_size_lit>(&self.0, #offset_lit))
                            }
                        });
                    }

                    ctor_body.extend(quote::quote! {
                        let val_bytes = #field_ident.#to_method();
                        write_bytes::<#prim_size_lit>(&mut bytes, #offset_lit, &val_bytes);
                    });
                }
            }
            MemberType::Composite {
                name: comp_name,
                size: comp_size,
            } => {
                let target_name = to_pascal_case(comp_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let comp_size_lit =
                    syn::LitInt::new(&comp_size.to_string(), proc_macro2::Span::call_site());

                ctor_params.push(quote::quote! { #field_ident: #target_ident });

                getters.extend(quote::quote! {
                    #[must_use = "discarding this value is almost always a mistake"]
                    #[inline]
                    pub fn #field_ident(&self) -> #target_ident {
                        #target_ident(read_bytes::<#comp_size_lit>(&self.0, #offset_lit))
                    }
                });

                ctor_body.extend(quote::quote! {
                    write_bytes::<#comp_size_lit>(&mut bytes, #offset_lit, &#field_ident.0);
                });
            }
            MemberType::Enum {
                name: enum_name,
                encoding_type,
            } => {
                let target_name = to_pascal_case(enum_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let r_type = rust_type(*encoding_type);
                let r_type_ty: syn::Type = syn::parse_str(&r_type).unwrap();
                let prim_size = encoding_type.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());
                let raw_ident = syn::Ident::new(
                    &format!("raw_{}", field_name),
                    proc_macro2::Span::call_site(),
                );

                ctor_params.push(quote::quote! { #field_ident: #target_ident });

                getters.extend(quote::quote! {
                    #[must_use = "discarding this value is almost always a mistake"]
                    #[inline]
                    pub fn #field_ident(&self) -> #target_ident {
                        #target_ident::from_raw(#r_type_ty::#from_method(
                            read_bytes::<#prim_size_lit>(&self.0, #offset_lit)
                        ))
                    }
                    /// Raw wire discriminant — bypasses enum mapping.
                    #[must_use = "discarding this value is almost always a mistake"]
                    #[inline]
                    pub fn #raw_ident(&self) -> #r_type_ty {
                        #r_type_ty::#from_method(
                            read_bytes::<#prim_size_lit>(&self.0, #offset_lit)
                        )
                    }
                });

                ctor_body.extend(quote::quote! {
                    let val_bytes = (#field_ident as #r_type_ty).#to_method();
                    write_bytes::<#prim_size_lit>(&mut bytes, #offset_lit, &val_bytes);
                });
            }
            MemberType::Set {
                name: set_name,
                encoding_type,
            } => {
                let target_name = to_pascal_case(set_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let r_type = rust_type(*encoding_type);
                let r_type_ty: syn::Type = syn::parse_str(&r_type).unwrap();
                let prim_size = encoding_type.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());

                ctor_params.push(quote::quote! { #field_ident: #target_ident });

                getters.extend(quote::quote! {
                    #[must_use = "discarding this value is almost always a mistake"]
                    #[inline]
                    pub fn #field_ident(&self) -> #target_ident {
                        #target_ident(#r_type_ty::#from_method(
                            read_bytes::<#prim_size_lit>(&self.0, #offset_lit)
                        ))
                    }
                });

                ctor_body.extend(quote::quote! {
                    let val_bytes = #field_ident.0.#to_method();
                    write_bytes::<#prim_size_lit>(&mut bytes, #offset_lit, &val_bytes);
                });
            }
        }
    }

    if let Some(ref desc) = tokens[0].encoding.description {
        push_description_doc(src, desc);
    } else {
        src.push_str("/// SBE composite `");
        src.push_str(&tokens[0].name);
        src.push_str("` — ");
        src.push_str(&size_lit.to_string());
        src.push_str(" byte wire image.\n");
    }

    let debug_impl = {
        let s = proc_macro2::Span::call_site();
        let mut fields_fmt = proc_macro2::TokenStream::new();
        for m in &members {
            let fn_name = syn::Ident::new(&to_snake_case(&m.name), s);
            let name_str = m.name.as_str();
            fields_fmt.extend(quote::quote! {
                .field(#name_str, &self.#fn_name())
            });
        }
        quote::quote! {
            impl core::fmt::Debug for #name_ident {
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    f.debug_struct(stringify!(#name_ident))
                        #fields_fmt
                        .finish()
                }
            }
        }
    };

    let mutability = mut_if(!ctor_body.is_empty());
    let ts = quote::quote! {
        #[derive(#derives)]
        #[repr(transparent)]
        pub struct #name_ident(pub [u8; #size_lit]);

        #debug_impl

        impl #name_ident {
            #getters

            #[inline]
            pub fn new(#(#ctor_params),*) -> Self {
                let #mutability bytes = [0u8; #size_lit];
                #ctor_body
                Self(bytes)
            }
        }

        // Compile-time proof that the Rust struct matches the wire size.
        const _: () = assert!(core::mem::size_of::<#name_ident>() == #size_lit);
    };

    src.push_str(&ts.to_string());

    // MessageHeader convenience: peek methods + ENCODED_LENGTH so callers
    // do not duplicate the schema-declared header layout for dispatch.
    if header.own {
        src.push_str(&header_length_const(size).to_string());
        let peeked = quote::quote! {
            /// Parsed `(template_id, schema_id)` from [`MessageHeader::peek_header`].
            /// Named fields prevent silent transposition of the two `u16` values.
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct PeekedHeader {
                pub template_id: u16,
                pub schema_id: u16,
            }
        };
        src.push_str(&peeked.to_string());
    }
    if header.peeked {
        let hs_lit = size_lit.clone();
        let extras = quote::quote! {
            impl #name_ident {
                /// Read the header fields from a buffer without constructing a
                /// full `MessageHeader`. Returns `None` when the buffer is
                /// shorter than the header.
                #[must_use = "the peeked header identity is unused; ignoring it skips dispatch"]
                #[inline]
                pub fn peek_header(data: &[u8]) -> Option<PeekedHeader> {
                    if data.len() < #hs_lit {
                        return None;
                    }
                    let mut hdr = [0u8; #hs_lit];
                    hdr.copy_from_slice(&data[..#hs_lit]);
                    let this = Self(hdr);
                    let template_id =
                        u16::try_from(this.template_id() as u64).ok()?;
                    let schema_id =
                        u16::try_from(this.schema_id() as u64).ok()?;
                    Some(PeekedHeader { template_id, schema_id })
                }

                /// Read `template_id` from a frame without constructing a full
                /// `MessageHeader`. Returns `None` when the buffer is shorter
                /// than the header. For correct multi-schema dispatch,
                /// prefer [`Self::peek_header`] which also returns `schema_id`.
                #[must_use = "the peeked template id is unused; ignoring it skips dispatch"]
                #[inline]
                pub fn peek_template_id(data: &[u8]) -> Option<u16> {
                    if data.len() < #hs_lit {
                        return None;
                    }
                    let mut hdr = [0u8; #hs_lit];
                    hdr.copy_from_slice(&data[..#hs_lit]);
                    u16::try_from(Self(hdr).template_id() as u64).ok()
                }

                /// Validate `schema_id` and return `template_id`. Returns
                /// `None` when the buffer is too short or the schema doesn't
                /// match. Use this for correct multi-schema dispatch.
                #[must_use = "the schema-matched template id is unused; ignoring it skips dispatch"]
                #[inline]
                pub fn peek_for_schema(data: &[u8], expected_schema_id: u16) -> Option<u16> {
                    let header = Self::peek_header(data)?;
                    if header.schema_id == expected_schema_id { Some(header.template_id) } else { None }
                }
            }
        };
        src.push_str(&extras.to_string());
    }
    src.push('\n');

    // SAFETY (every `read_bytes_unchecked` in the getters below): the decoder's
    // fields are private to the generated module. `try_wrap` checks that
    // `offset + size <= buf.len()`. Callers of `wrap_unchecked` must prove
    // the same. Each member lies within `size`. Hook output shares this
    // module and must use the generated types through their public API.
    let mut decoder_getters = proc_macro2::TokenStream::new();
    for m in &members {
        // The getters keep the member names; the constructors step aside.
        let field_ident = syn::Ident::new(&to_snake_case(&m.name), proc_macro2::Span::call_site());
        let offset_lit = syn::LitInt::new(&m.offset.to_string(), proc_macro2::Span::call_site());

        if let Some(ref desc) = m.description {
            getters.extend(doc_attr_tokens(desc));
        }

        match &m.member_type {
            MemberType::Primitive {
                prim,
                length,
                presence,
                constant_value,
                null_value,
            } => {
                let r_type_str = rust_type(*prim);
                let r_type_ty: syn::Type = syn::parse_str(r_type_str).unwrap();
                let prim_size = prim.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());

                if *presence == Presence::Constant {
                    if let Some(val) = constant_value {
                        if *prim == PrimitiveType::Char && val.len() > 1 {
                            let val_lit = syn::LitStr::new(val, proc_macro2::Span::call_site());
                            decoder_getters.extend(quote::quote! {
                                #[must_use = "discarding this value is almost always a mistake"]
                                #[inline]
                                pub const fn #field_ident(&self) -> &'static str {
                                    #val_lit
                                }
                            });
                        } else {
                            let expr_str = constant_value_expr(*prim, val);
                            let expr: syn::Expr = syn::parse_str(&expr_str).unwrap();
                            decoder_getters.extend(quote::quote! {
                                #[must_use = "discarding this value is almost always a mistake"]
                                #[inline]
                                pub const fn #field_ident(&self) -> #r_type_ty {
                                    #expr
                                }
                            });
                        }
                    }
                    continue;
                }

                if let Some(len) = length {
                    let len_lit =
                        syn::LitInt::new(&len.to_string(), proc_macro2::Span::call_site());
                    if *len > 0 {
                        decoder_getters.extend(quote::quote! {
                            #[must_use = "discarding this value is almost always a mistake"]
                            #[inline]
                            pub fn #field_ident(&self) -> [#r_type_ty; #len_lit] {
                                let mut res = [0 as #r_type_ty; #len_lit];
                                let mut idx = 0;
                                while idx < #len_lit {
                                    res[idx] = #r_type_ty::#from_method(
                                        unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, self.offset + #offset_lit + idx * #prim_size_lit) }
                                    );
                                    idx += 1;
                                }
                                res
                            }
                        });
                    } else {
                        let zero_ty: syn::Type =
                            syn::parse_str(&format!("[{}; 0]", r_type_str)).unwrap();
                        decoder_getters.extend(quote::quote! {
                            #[must_use = "discarding this value is almost always a mistake"]
                            #[inline]
                            pub fn #field_ident(&self) -> #zero_ty {
                                []
                            }
                        });
                    }
                } else if *presence == Presence::Optional {
                    let null_check = composite_member_null_check(*prim, *null_value);
                    decoder_getters.extend(quote::quote! {
                        #[must_use = "discarding this value is almost always a mistake"]
                        #[inline]
                        pub fn #field_ident(&self) -> Option<#r_type_ty> {
                            let val = #r_type_ty::#from_method(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, self.offset + #offset_lit) });
                            if #null_check { None } else { Some(val) }
                        }
                    });
                } else {
                    decoder_getters.extend(quote::quote! {
                        #[must_use = "discarding this value is almost always a mistake"]
                        #[inline]
                        pub fn #field_ident(&self) -> #r_type_ty {
                            #r_type_ty::#from_method(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, self.offset + #offset_lit) })
                        }
                    });
                }
            }
            MemberType::Composite {
                name: comp_name,
                size: comp_size,
            } => {
                let target_name = to_pascal_case(comp_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let comp_size_lit =
                    syn::LitInt::new(&comp_size.to_string(), proc_macro2::Span::call_site());

                decoder_getters.extend(quote::quote! {
                    #[must_use = "discarding this value is almost always a mistake"]
                    #[inline]
                    pub fn #field_ident(&self) -> #target_ident {
                        #target_ident(unsafe { read_bytes_unchecked::<#comp_size_lit>(self.buf, self.offset + #offset_lit) })
                    }
                });
            }
            MemberType::Enum {
                name: enum_name,
                encoding_type,
            } => {
                let target_name = to_pascal_case(enum_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let r_type = rust_type(*encoding_type);
                let r_type_ty: syn::Type = syn::parse_str(&r_type).unwrap();
                let prim_size = encoding_type.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());

                decoder_getters.extend(quote::quote! {
                    #[must_use = "discarding this value is almost always a mistake"]
                    #[inline]
                    pub fn #field_ident(&self) -> #target_ident {
                        #target_ident::from_raw(#r_type_ty::#from_method(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, self.offset + #offset_lit) }))
                    }
                });
            }
            MemberType::Set {
                name: set_name,
                encoding_type,
            } => {
                let target_name = to_pascal_case(set_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let r_type = rust_type(*encoding_type);
                let r_type_ty: syn::Type = syn::parse_str(&r_type).unwrap();
                let prim_size = encoding_type.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());

                decoder_getters.extend(quote::quote! {
                    #[must_use = "discarding this value is almost always a mistake"]
                    #[inline]
                    pub fn #field_ident(&self) -> #target_ident {
                        #target_ident(#r_type_ty::#from_method(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, self.offset + #offset_lit) }))
                    }
                });
            }
        }
    }

    let decoder_name = syn::Ident::new(&format!("{}Decoder", name), proc_macro2::Span::call_site());
    let field_name = tokens[0].name.as_str();
    src.push_str("/// Flyweight decoder for the `");
    src.push_str(&tokens[0].name);
    src.push_str("` composite.\n");
    // Private fields: the getters read without bounds checks, so the only ways
    // in are `try_wrap`, which proves the extent, and `unsafe wrap_unchecked`.
    let exceeds = super::region_exceeds_buffer(size, "offset");
    let try_wrap = composite_decoder_ctor(&members, "try_wrap");
    let wrap_unchecked = composite_decoder_ctor(&members, "wrap_unchecked");
    let decoder_ts = quote::quote! {
        #[derive(Clone, Copy)]
        pub struct #decoder_name<'a> {
            buf: &'a [u8],
            /// Byte offset of the composite body within `self.buf`.
            offset: usize,
        }

        impl<'a> #decoder_name<'a> {
            /// Wrap the composite at `offset`, proving its whole encoded
            /// length lies within `buf`.
            ///
            /// # Errors
            /// [`sbe_rt::DecodeError::BufferTooShort`] when fewer than the
            /// composite's encoded length of bytes remain at `offset`.
            #[inline]
            pub const fn #try_wrap(buf: &'a [u8], offset: usize) -> Result<Self, sbe_rt::DecodeError> {
                if #exceeds {
                    sbe_rt::cold();
                    return Err(sbe_rt::DecodeError::BufferTooShort {
                        field: #field_name,
                        needed: #size_lit,
                        available: buf.len().saturating_sub(offset),
                    });
                }
                Ok(Self { buf, offset })
            }

            /// Wrap the composite at `offset` with no check, for a parent
            /// getter that has already proven the extent.
            ///
            /// # Safety
            /// `offset` plus the composite's encoded length must not overflow
            /// and must be at most `buf.len()`.
            #[inline]
            pub const unsafe fn #wrap_unchecked(buf: &'a [u8], offset: usize) -> Self {
                Self { buf, offset }
            }

            #decoder_getters
        }
    };
    src.push_str(&decoder_ts.to_string());
    src.push('\n');
}

/// Core generator for consuming tail stages, shared by message-level and
/// entry-level tails. Emits non-`Copy` stage structs plus `into_*` and
/// `skip_*`. Does not remove random-access `&self` accessors.
///
/// `initial_ident` is the existing decoder (e.g. `CarDecoder`, `BidsEntryDecoder`);
/// `stage_prefix` is its string form, used to name the `After*`/`Complete` stages.
/// `header_size` is the message header size for messages (0 for entries).
pub(crate) fn generate_prelude(
    src: &mut String,
    elements: &SchemaElements,
    messages: &[MessageStructure],
    schema_id: u16,
    schema_version: u16,
    enable_dispatch: bool,
) {
    writeln!(src, "pub const SCHEMA_ID: u16 = {schema_id};").unwrap();
    writeln!(src, "pub const SCHEMA_VERSION: u16 = {schema_version};").unwrap();

    let mut gen_types: Vec<String> = Vec::new();

    for ct in &elements.composites {
        let name = to_pascal_case(&ct[0].name);
        gen_types.push(name.clone());
        gen_types.push(format!("{name}Decoder"));
    }

    for et in &elements.enums {
        gen_types.push(to_pascal_case(&et[0].name));
    }

    for st in &elements.sets {
        gen_types.push(to_pascal_case(&st[0].name));
    }

    for msg in messages {
        gen_types.push(format!("{}Decoder", to_pascal_case(&msg.name)));
        gen_types.push(format!("{}Encoder", to_pascal_case(&msg.name)));
    }

    // sbe_rt types (exported from super::sbe_rt)
    src.push_str("pub mod prelude {\n");
    src.push_str(
        "    pub use super::sbe_rt::{DecodeError, EncodeError, VerifyError, MetaAttribute, SbeMessage};\n",
    );

    // Module-level types (exported from super)
    src.push_str("    pub use super::{\n");
    if enable_dispatch {
        for ty in &[
            "AnyMessage",
            "DecodedFrame",
            "FrameCursor",
            "FramingPolicy",
            "MessageVisitor",
        ] {
            writeln!(src, "        {ty},").unwrap();
        }
    }
    // Generated types (composites, enums, sets, messages)
    for ty in &gen_types {
        writeln!(src, "        {ty},").unwrap();
    }
    src.push_str("    };\n");
    src.push_str("}\n\n");
}

pub(crate) fn generate_schema_id_from_header(
    src: &mut String,
    elements: &SchemaElements,
    header_type: &str,
    byte_order: ByteOrder,
) {
    let order_suffix = match byte_order {
        ByteOrder::LittleEndian => "le",
        ByteOrder::BigEndian => "be",
    };

    let schema_id = elements
        .composites
        .iter()
        .find(|c| c[0].name == header_type)
        .and_then(|comp| {
            let members = parse_composite_members(comp);
            header_member(&members, "schemaId").map(|member| {
                let (primitive, presence, constant_value) = match &member.member_type {
                    MemberType::Primitive {
                        prim,
                        presence,
                        constant_value,
                        ..
                    } => (*prim, *presence, constant_value.clone()),
                    _ => unreachable!("validated schemaId must be primitive"),
                };
                let header_size = comp[0].encoding.offset.unwrap_or(0);
                (
                    member.offset,
                    primitive,
                    presence,
                    constant_value,
                    header_size,
                )
            })
        });
    let Some((
        schema_id_offset,
        schema_id_primitive,
        schema_id_presence,
        schema_id_constant,
        header_size,
    )) = schema_id
    else {
        src.push_str(
            "/// Read `schemaId` from a message header at the start of `buf`.\n\
             /// Returns [`None`] when the header composite has no `schemaId` field\n\
             /// or `buf` is shorter than the header.\n\
             #[must_use = \"the header schema id is unused; ignoring it skips dispatch\"]\n\
             #[inline]\npub const fn schema_id_from_header(_buf: &[u8]) -> Option<u16> { None }\n",
        );
        return;
    };

    if schema_id_presence == Presence::Constant {
        let Some(value) = schema_id_constant else {
            src.push_str(
                "/// Read `schemaId` from a message header at the start of `buf`.\n\
                 /// Returns [`None`] when `schemaId` is constant but has no value,\n\
                 /// or `buf` is shorter than the header.\n\
                 #[must_use = \"the header schema id is unused; ignoring it skips dispatch\"]\n\
                 #[inline]\npub const fn schema_id_from_header(_buf: &[u8]) -> Option<u16> { None }\n",
            );
            return;
        };
        let value_expr = constant_value_expr(schema_id_primitive, &value);
        let value_expr: syn::Expr = syn::parse_str(&value_expr)
            .expect("validated constant schemaId must be a Rust expression");
        let header_size =
            syn::LitInt::new(&header_size.to_string(), proc_macro2::Span::call_site());
        let ts = quote::quote! {
            /// Read `schemaId` from a standard 8-byte SBE message header at
            /// the start of `buf`. Returns [`None`] if the buffer is shorter
            /// than the header.
            #[must_use = "the header schema id is unused; ignoring it skips dispatch"]
            #[inline]
            pub fn schema_id_from_header(buf: &[u8]) -> Option<u16> {
                if buf.len() < #header_size {
                    return None;
                }
                u16::try_from((#value_expr) as u64).ok()
            }
        };
        src.push_str(&ts.to_string());
        src.push('\n');
        return;
    }

    let sid = syn::Index::from(schema_id_offset);
    let sid_size = syn::LitInt::new(
        &schema_id_primitive.size().to_string(),
        proc_macro2::Span::call_site(),
    );
    let sid_type = syn::Ident::new(
        rust_type(schema_id_primitive),
        proc_macro2::Span::call_site(),
    );
    let order_fn = syn::Ident::new(
        &format!("from_{order_suffix}_bytes"),
        proc_macro2::Span::call_site(),
    );
    let ts = quote::quote! {
        /// Read `schemaId` from a message header at the start of `buf`.
        /// Returns [`None`] if `buf` is shorter than the header field.
        #[must_use = "the header schema id is unused; ignoring it skips dispatch"]
        #[inline]
        pub fn schema_id_from_header(buf: &[u8]) -> Option<u16> {
            if buf.len() < #sid + #sid_size {
                return None;
            }
            let bytes = read_bytes::<#sid_size>(buf, #sid);
            let value = #sid_type::#order_fn(bytes) as u64;
            u16::try_from(value).ok()
        }
    };
    src.push_str(&ts.to_string());
    src.push('\n');
}

pub(crate) fn generate_any_message(
    messages: &[MessageStructure],
    elements: &SchemaElements,
    schema_id: u16,
    header_type: &str,
    schema_name: &str,
    message_markers: &[(String, String)],
) -> proc_macro2::TokenStream {
    let header = elements
        .composites
        .iter()
        .find(|c| c[0].name == header_type);
    let header_size = header.and_then(|c| c[0].encoding.offset).unwrap_or(8);
    let header_si_constant = header
        .is_some_and(|comp| header_member_is_constant(&parse_composite_members(comp), "schemaId"));

    let span = proc_macro2::Span::call_site();
    let header_type_ident = syn::Ident::new(&to_pascal_case(header_type), span);
    let header_size_lit = syn::LitInt::new(&header_size.to_string(), span);
    let header_short = super::region_exceeds_buffer(header_size, "offset");
    let schema_id_lit = syn::LitInt::new(&schema_id.to_string(), span);
    let schema_id_validation = if header_si_constant {
        quote::quote! {}
    } else {
        quote::quote! {
            if schema_id != #schema_id_lit {
                sbe_rt::cold();
                return Err(sbe_rt::DecodeError::WrongSchema {
                    expected: #schema_id_lit,
                    actual: schema_id,
                    expected_name: #schema_name,
                });
            }
        }
    };

    let mut out = proc_macro2::TokenStream::new();

    {
        let mut enum_variants = proc_macro2::TokenStream::new();
        for m in messages {
            let name = quote::format_ident!("{}", to_pascal_case(&m.name));
            let decoder = quote::format_ident!("{}Decoder", to_pascal_case(&m.name));
            enum_variants.extend(quote::quote! {
                #name(#decoder<'a>),
            });
        }
        out.extend(quote::quote! {
            /// Tagged union of every message type in the schema — decode once,
            /// then `match` to access the typed decoder.
            #[non_exhaustive]
            pub enum AnyMessage<'a> {
                #enum_variants
                Unknown {
                    header: #header_type_ident,
                    /// The complete frame: schema-declared message header
                    /// followed by the unparsed body. Not the body alone.
                    frame: &'a [u8],
                },
            }
        });

        // Per-variant lane accessors. `match` still works; these save the
        // caller writing one when they already know which template they want,
        // and let them land directly in the lane they intend to decode with
        // instead of taking the base decoder and converting at the call site.
        let mut lane_accessors = proc_macro2::TokenStream::new();
        for m in messages {
            let pascal = to_pascal_case(&m.name);
            let variant = quote::format_ident!("{pascal}");
            let decoder = quote::format_ident!("{pascal}Decoder");
            let snake = to_snake_case(&m.name);
            let into_base = quote::format_ident!("into_{snake}");
            let doc_base = if m.has_tails() {
                format!(
                    "Take the `{pascal}` decoder, or `None` if this frame is a different template."
                )
            } else {
                format!(
                    "Take the `{pascal}` decoder, or `None` if this frame is a different template.\n\nThis message is fixed-block, so there is no memoized lane to take: every field is random-access off the block and this decoder reads them all."
                )
            };
            let doc_base = doc_lines_tokens(&doc_base);
            lane_accessors.extend(quote::quote! {
                #doc_base
                #[inline]
                #[must_use]
                pub const fn #into_base(self) -> Option<#decoder<'a>> {
                    match self {
                        Self::#variant(d) => Some(d),
                        _ => None,
                    }
                }
            });
            if m.has_tails() {
                let memo = quote::format_ident!("{pascal}MemoizedDecoder");
                let into_memo = quote::format_ident!("into_{snake}_memoized");
                let doc_memo = format!(
                    "Take the `{pascal}` decoder straight into the memoized lane (repeated or out-of-order tail reads), or `None` if this frame is a different template."
                );
                let doc_memo = doc_lines_tokens(&doc_memo);
                lane_accessors.extend(quote::quote! {
                    #doc_memo
                    #[inline]
                    #[must_use]
                    pub const fn #into_memo(self) -> Option<#memo<'a>> {
                        match self {
                            Self::#variant(d) => Some(d.memoized()),
                            _ => None,
                        }
                    }
                });
            }
        }
        out.extend(quote::quote! {
            impl<'a> AnyMessage<'a> {
                #lane_accessors
            }
        });
    }

    out.extend(quote::quote! {
        /// One decoded message with its buffer range and length.
        pub struct DecodedFrame<'a> {
            pub message: AnyMessage<'a>,
            pub range: core::ops::Range<usize>,
            pub len: usize,
        }
    });

    out.extend(quote::quote! {
        /// How frames are delimited in a stream: length-prefixed or fixed-size.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum FramingPolicy {
            LengthPrefixU32Le,
            LengthPrefixU16Le,
            Fixed(usize),
        }
    });

    out.extend(quote::quote! {
        /// Iterator that yields [`DecodedFrame`]s from a byte buffer according
        /// to a [`FramingPolicy`].
        pub struct FrameCursor<'a> {
            buf: &'a [u8],
            offset: usize,
            framing: FramingPolicy,
        }

        impl<'a> FrameCursor<'a> {
            #[inline]
            pub const fn new(buf: &'a [u8], framing: FramingPolicy) -> Self {
                Self { buf, offset: 0, framing }
            }
        }

        impl<'a> core::iter::FusedIterator for FrameCursor<'a> {}

        impl<'a> Iterator for FrameCursor<'a> {
            type Item = Result<DecodedFrame<'a>, sbe_rt::DecodeError>;

            /// Fused after the first error.
            ///
            /// A framing error means the boundary between this frame and the
            /// next is no longer known, so every later offset would be a guess.
            /// The cursor moves to the terminal boundary instead: one `Err`,
            /// then permanent `None`. Re-polling a broken stream used to return
            /// the same error forever.
            #[inline]
            fn next(&mut self) -> Option<Self::Item> {
                if self.offset >= self.buf.len() {
                    return None;
                }
                // Any error below is terminal; parking `offset` at the end is what
                // fuses the iterator without adding a success-path state field.
                let terminal = self.buf.len();
                let (header_len, frame_len) = match self.framing {
                    FramingPolicy::LengthPrefixU32Le => {
                        if 4 > self.buf.len().saturating_sub(self.offset) {
                            let available = self.buf.len().saturating_sub(self.offset);
                            self.offset = terminal;
                            sbe_rt::cold();
                            return Some(Err(sbe_rt::DecodeError::BufferTooShort {
                                field: "length prefix",
                                needed: 4,
                                available,
                            }));
                        }
                        let bytes: [u8; 4] = read_bytes::<4>(self.buf, self.offset);
                        let len = u32::from_le_bytes(bytes) as usize;
                        (4, len)
                    }
                    FramingPolicy::LengthPrefixU16Le => {
                        if 2 > self.buf.len().saturating_sub(self.offset) {
                            let available = self.buf.len().saturating_sub(self.offset);
                            self.offset = terminal;
                            sbe_rt::cold();
                            return Some(Err(sbe_rt::DecodeError::BufferTooShort {
                                field: "length prefix",
                                needed: 2,
                                available,
                            }));
                        }
                        let bytes: [u8; 2] = read_bytes::<2>(self.buf, self.offset);
                        let len = u16::from_le_bytes(bytes) as usize;
                        (2, len)
                    }
                    FramingPolicy::Fixed(len) => (0, len),
                };

                let available = self.buf.len().saturating_sub(self.offset);
                let frame_start = match self.offset.checked_add(header_len) {
                    Some(value) => value,
                    None => {
                        self.offset = terminal;
                        sbe_rt::cold();
                        return Some(Err(sbe_rt::DecodeError::BufferTooShort {
                            field: "frame bounds",
                            needed: usize::MAX,
                            available,
                        }));
                    }
                };
                let frame_end = match frame_start.checked_add(frame_len) {
                    Some(value) => value,
                    None => {
                        self.offset = terminal;
                        sbe_rt::cold();
                        return Some(Err(sbe_rt::DecodeError::BufferTooShort {
                            field: "frame bounds",
                            needed: usize::MAX,
                            available,
                        }));
                    }
                };
                if frame_end > self.buf.len() {
                    self.offset = terminal;
                    sbe_rt::cold();
                    return Some(Err(sbe_rt::DecodeError::BufferTooShort {
                        field: "frame bounds",
                        needed: header_len.saturating_add(frame_len),
                        available,
                    }));
                }
                match AnyMessage::decode_frame(self.buf, frame_start, frame_len) {
                    Ok(frame) => {
                        self.offset = frame_end;
                        Some(Ok(frame))
                    }
                    Err(e) => {
                        self.offset = terminal;
                        Some(Err(e))
                    }
                }
            }
        }
    });

    {
        let marker_by_msg: std::collections::HashMap<&str, &str> = message_markers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let mut decode_arms = proc_macro2::TokenStream::new();
        let mut decode_arms_unchecked = proc_macro2::TokenStream::new();
        for m in messages {
            let name = quote::format_ident!("{}", to_pascal_case(&m.name));
            let decoder = quote::format_ident!("{}Decoder", to_pascal_case(&m.name));
            let schema = syn::Ident::new(
                marker_by_msg[to_pascal_case(&m.name).as_str()],
                proc_macro2::Span::call_site(),
            );
            decode_arms.extend(quote::quote! {
                #schema::TEMPLATE_ID => {
                    // try_wrap enforces version-aware fixed extent.
                    Ok(Self::#name(#decoder::try_wrap(buf, offset, block_length, version)?))
                }
            });
            decode_arms_unchecked.extend(quote::quote! {
                #schema::TEMPLATE_ID => {
                    Ok(Self::#name(unsafe { #decoder::wrap_unchecked(buf, offset, block_length, version) }))
                }
            });
        }

        out.extend(quote::quote! {
            impl<'a> AnyMessage<'a> {
                /// Dispatch a framed message with header + version-aware fixed-extent checks.
                #[inline]
                pub fn try_decode(buf: &'a [u8], offset: usize) -> Result<Self, sbe_rt::DecodeError> {
                    if #header_short {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: "message header",
                            needed: #header_size_lit,
                            available: buf.len().saturating_sub(offset),
                        });
                    }
                    let header_bytes = read_bytes::<#header_size_lit>(buf, offset);
                    let header = #header_type_ident(header_bytes);
                    let template_id = sbe_rt::checked_header_u16(
                        "templateId",
                        header.template_id() as u64,
                    )?;
                    let schema_id = sbe_rt::checked_header_u16(
                        "schemaId",
                        header.schema_id() as u64,
                    )?;
                    let version = sbe_rt::checked_header_u16(
                        "version",
                        header.version() as u64,
                    )?;
                    let block_length = sbe_rt::checked_header_usize(
                        "blockLength",
                        header.block_length() as u64,
                    )?;

                    #schema_id_validation

                    match template_id {
                        #decode_arms
                        _ => Err(sbe_rt::DecodeError::UnknownTemplateLength { template_id }),
                    }
                }

                /// Trusted multi-template dispatch. Same checks as
                /// [`Self::try_decode`]; prefer `try_decode` at untrusted
                /// boundaries. Dynamic tails remain checked on consume.
                #[inline]
                pub fn decode(
                    buf: &'a [u8],
                    offset: usize,
                ) -> Result<Self, sbe_rt::DecodeError> {
                    Self::try_decode(buf, offset)
                }
            }
        });
    }

    {
        let marker_by_msg: std::collections::HashMap<&str, &str> = message_markers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let mut decode_frame_arms = proc_macro2::TokenStream::new();
        for m in messages {
            let name = quote::format_ident!("{}", to_pascal_case(&m.name));
            let decoder = quote::format_ident!("{}Decoder", to_pascal_case(&m.name));
            let schema = syn::Ident::new(
                marker_by_msg[to_pascal_case(&m.name).as_str()],
                proc_macro2::Span::call_site(),
            );
            let field_name = &m.name;
            decode_frame_arms.extend(quote::quote! {
                #schema::TEMPLATE_ID => {
                    let frame_end = offset.checked_add(frame_len).ok_or(
                        sbe_rt::DecodeError::BufferTooShort {
                            field: #field_name,
                            needed: frame_len,
                            available: buf.len().saturating_sub(offset),
                        }
                    )?;
                    if frame_end > buf.len() {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #field_name,
                            needed: frame_len,
                            available: buf.len().saturating_sub(offset),
                        });
                    }
                    let decoder = #decoder::try_decode(&buf[..frame_end], offset)?;
                    Ok(DecodedFrame {
                        message: Self::#name(decoder),
                        range: offset .. frame_end,
                        len: frame_len,
                    })
                }
            });
        }

        out.extend(quote::quote! {
            impl<'a> AnyMessage<'a> {
                /// Decode one externally framed message.
                ///
                /// `frame_len` is header-inclusive: it is the size of the whole
                /// SBE frame starting at `offset` (message header plus body),
                /// not a body-only length. The declared range
                /// `offset .. offset + frame_len` must fit in `buf`, and
                /// `frame_len` must be at least the schema message-header size,
                /// **before** any header field is read. A shorter declared
                /// length returns [`sbe_rt::DecodeError::BufferTooShort`] with
                /// `field: "message header"` so one frame cannot source
                /// identity bytes from the next framing unit.
                #[inline]
                pub fn decode_frame(buf: &'a [u8], offset: usize, frame_len: usize) -> Result<DecodedFrame<'a>, sbe_rt::DecodeError> {
                    let available = buf.len().saturating_sub(offset);
                    let frame_end = match offset.checked_add(frame_len) {
                        Some(end) => end,
                        None => {
                            sbe_rt::cold();
                            return Err(sbe_rt::DecodeError::BufferTooShort {
                                field: "message header",
                                needed: #header_size_lit,
                                available,
                            });
                        }
                    };
                    if frame_end > buf.len() {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: "message header",
                            needed: frame_len,
                            available,
                        });
                    }
                    if frame_len < #header_size_lit {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: "message header",
                            needed: #header_size_lit,
                            available: frame_len,
                        });
                    }
                    let frame = &buf[offset..frame_end];
                    let header_bytes: [u8; #header_size_lit] = read_bytes::<#header_size_lit>(frame, 0);
                    let header = #header_type_ident(header_bytes);
                    let template_id = sbe_rt::checked_header_u16(
                        "templateId",
                        header.template_id() as u64,
                    )?;
                    let schema_id = sbe_rt::checked_header_u16(
                        "schemaId",
                        header.schema_id() as u64,
                    )?;
                    let version = sbe_rt::checked_header_u16(
                        "version",
                        header.version() as u64,
                    )?;
                    let block_length = sbe_rt::checked_header_usize(
                        "blockLength",
                        header.block_length() as u64,
                    )?;
                    let body_offset = offset + #header_size_lit;

                    #schema_id_validation

                    match template_id {
                        #decode_frame_arms
                        _ => {
                            Ok(DecodedFrame {
                                message: Self::Unknown {
                                    header,
                                    frame,
                                },
                                range: offset .. frame_end,
                                len: frame_len,
                            })
                        }
                    }
                }
            }
        });
    }

    {
        let mut encoded_arms = proc_macro2::TokenStream::new();
        for m in messages {
            let name = quote::format_ident!("{}", to_pascal_case(&m.name));
            encoded_arms.extend(quote::quote! {
                Self::#name(d) => d.encoded_length_with_header(),
            });
        }

        out.extend(quote::quote! {
            impl<'a> AnyMessage<'a> {
                /// Header-inclusive encoded length of this variant.
                /// [`Self::Unknown`] reports the matched frame length.
                #[inline]
                pub fn encoded_length_with_header(&self) -> Result<usize, sbe_rt::DecodeError> {
                    match self {
                        #encoded_arms
                        Self::Unknown { frame, .. } => Ok(frame.len()),
                    }
                }
            }
        });
    }

    {
        let mut as_bytes_arms = proc_macro2::TokenStream::new();
        let mut frame_arms = proc_macro2::TokenStream::new();
        for m in messages {
            let name = quote::format_ident!("{}", to_pascal_case(&m.name));
            // From the header to the end of the decoder's buffer, which is the end of
            // the frame only after `decode_frame`: `as_bytes` cuts at `len`.
            frame_arms.extend(quote::quote! {
                AnyMessage::#name(d) => &d.buf[d.offset - #header_size_lit..],
            });
            // Header-inclusive view for known variants — matches Unknown's full frame
            // and historical AnyMessage::as_bytes semantics.
            as_bytes_arms.extend(quote::quote! {
                Self::#name(d) => d.as_bytes_with_header(),
            });
        }

        out.extend(quote::quote! {
            impl<'a> AnyMessage<'a> {
                /// The SBE frame (message header + body) as far as this schema
                /// describes it: groups and var-data a newer version appended
                /// are not included. To forward a frame unchanged use
                /// [`DecodedFrame::as_bytes`]. For [`Self::Unknown`] this is the
                /// same header-plus-body range the cursor matched.
                #[inline]
                pub fn as_bytes(&self) -> Result<&'a [u8], sbe_rt::DecodeError> {
                    match self {
                        #as_bytes_arms
                        Self::Unknown { frame, .. } => Ok(frame),
                    }
                }
            }

            impl<'a> DecodedFrame<'a> {
                /// The whole frame as received, `len` bytes from the header
                /// on (fewer if the buffer ends first). Forward these bytes:
                /// they keep what a newer schema version appended, which
                /// [`AnyMessage::as_bytes`] cannot see.
                #[inline]
                pub fn as_bytes(&self) -> &'a [u8] {
                    let bytes = match &self.message {
                        #frame_arms
                        AnyMessage::Unknown { frame, .. } => frame,
                    };
                    &bytes[..self.len.min(bytes.len())]
                }
            }
        });
    }

    {
        let mut encode_arms = proc_macro2::TokenStream::new();
        for m in messages {
            let name = quote::format_ident!("{}", to_pascal_case(&m.name));
            encode_arms.extend(quote::quote! {
                Self::#name(d) => {
                    let len = d.encoded_length_with_header()?;
                    // `len` is header-inclusive; copy the full frame, not body-only.
                    if len > buf.len() {
                        sbe_rt::cold();
                        return Err(sbe_rt::EncodeError::BufferTooShort {
                                field: "AnyMessage::encode",
                                needed: len,
                            available: buf.len(),
                        });
                    }
                    let bytes = d.as_bytes_with_header()?;
                    buf[..len].copy_from_slice(bytes);
                    Ok(len)
                }
            });
        }

        out.extend(quote::quote! {
            impl<'a> AnyMessage<'a> {
                /// Copy the bytes [`Self::as_bytes`] returns into `buf`.
                /// Unknown templates copy the matched frame bytes.
                #[inline]
                pub fn encode(&self, buf: &mut [u8]) -> Result<usize, sbe_rt::EncodeError> {
                    match self {
                        #encode_arms
                        Self::Unknown { frame, .. } => {
                            if frame.len() > buf.len() {
                                sbe_rt::cold();
                                return Err(sbe_rt::EncodeError::BufferTooShort {
                                    field: "AnyMessage::encode",
                                    needed: frame.len(),
                                    available: buf.len(),
                                });
                            }
                            buf[..frame.len()].copy_from_slice(frame);
                            Ok(frame.len())
                        }
                    }
                }
            }
        });
    }

    {
        let mut visitor_methods = Vec::new();
        let mut visit_arms = Vec::new();
        for m in messages {
            let name_pascal = to_pascal_case(&m.name);
            let name_snake = to_snake_case(&m.name);
            let method_name = syn::Ident::new(
                &format!("visit_{name_snake}"),
                proc_macro2::Span::call_site(),
            );
            let decoder_ty: syn::Type =
                syn::parse_str(&format!("{name_pascal}Decoder<'_>")).unwrap();
            let variant = syn::Ident::new(&name_pascal, proc_macro2::Span::call_site());
            visitor_methods.push(quote::quote! {
                fn #method_name(&mut self, decoder: &#decoder_ty) -> Self::Output;
            });
            visit_arms.push(quote::quote! {
                Self::#variant(d) => visitor.#method_name(d),
            });
        }

        out.extend(quote::quote! {
            pub trait MessageVisitor {
                type Output;

                #(#visitor_methods)*

                /// Called for unknown template IDs (not in this schema).
                ///
                /// `header` is the parsed schema-declared MessageHeader.
                /// `frame` is the complete frame — message header followed by
                /// the unparsed body — not the body alone. Must be implemented;
                /// there is no panicking default, because an unknown template
                /// is application policy rather than a crash.
                fn visit_unknown(
                    &mut self,
                    header: &#header_type_ident,
                    frame: &[u8],
                ) -> Self::Output;
            }

            impl<'a> AnyMessage<'a> {
                #[inline]
                pub fn visit<V: MessageVisitor>(&self, visitor: &mut V) -> V::Output {
                    match self {
                        #(#visit_arms)*
                        Self::Unknown { header, frame } => visitor.visit_unknown(header, frame),
                    }
                }
            }
        });
    }

    out
}

/// Compute a canonical wire fingerprint for a token slice representing an
/// enum, set, or composite.
///
/// Includes schema [`ByteOrder`] so little-endian and big-endian declarations
/// of the same type name cannot be treated as interchangeable shared types.
/// Also compares offsets, lengths, presence, constants, null/min/max,
/// discriminants, and related encoding fields. Returns a deterministic string
/// suitable for equality comparison only (not a cryptographic hash).
pub(crate) fn canonical_token_fingerprint(
    tokens: &[crate::ir::Token],
    byte_order: crate::ir::ByteOrder,
) -> String {
    use std::fmt::Write;
    let mut fp = String::new();
    let _ = write!(fp, "bo{:?}:", byte_order);
    for t in tokens {
        let _ = write!(fp, "{}:{:?}:", t.name, t.signal);
        let e = &t.encoding;
        let _ = write!(fp, "sv{}:", e.since_version);
        if let Some(p) = e.primitive_type {
            let _ = write!(fp, "p{:?}:", p);
        }
        if let Some(o) = e.offset {
            let _ = write!(fp, "o{}:", o);
        }
        if let Some(l) = e.length {
            let _ = write!(fp, "l{}:", l);
        }
        if e.presence != crate::ir::Presence::Required {
            let _ = write!(fp, "pr{:?}:", e.presence);
        }
        if let Some(ref cv) = e.constant_value {
            let _ = write!(fp, "cv{}:", cv);
        }
        if let Some(nv) = e.null_value {
            let _ = write!(fp, "nv{}:", nv);
        }
        if let Some(mi) = e.min_value {
            let _ = write!(fp, "mi{}:", mi);
        }
        if let Some(mx) = e.max_value {
            let _ = write!(fp, "mx{}:", mx);
        }
        if let Some(ref st) = e.semantic_type {
            let _ = write!(fp, "st{}:", st);
        }
        if e.deprecated.is_some() {
            let _ = write!(fp, "dep:");
        }
    }
    fp
}

/// [`canonical_token_fingerprint`] plus every token's extension marks.
///
/// Used for types shared across schemas: a consumer skips its own definition
/// and reuses the owner's, so marks that differ would be silently replaced
/// (labels, hook output). Kept apart so the message-header layout check, which
/// compares wire layout only, is unaffected.
pub(crate) fn canonical_shared_type_fingerprint(
    tokens: &[crate::ir::Token],
    byte_order: crate::ir::ByteOrder,
) -> String {
    use std::fmt::Write;
    let mut fp = canonical_token_fingerprint(tokens, byte_order);
    for t in tokens {
        if !t.extensions.is_empty() {
            let _ = write!(fp, "|{}:{:?}", t.name, t.extensions);
        }
    }
    fp
}

/// XML-comment prose (e.g. cluster protocol codecs). Rustdoc treats 4-space
/// indented blocks as Rust doctests, which then fail `cargo test --doc`.
/// Fence multi-line content as `text` so it stays documentation only.
pub(crate) fn sanitize_description_for_doc(desc: &str) -> String {
    let desc = desc.trim_end_matches(['\r', '\n']);
    if !desc.contains('\n') {
        // A schema description is external XML data, not trusted rustdoc
        // markdown/HTML. Rendered `#[doc]` text interprets a bare `<...>` as
        // an HTML tag, so prose like `Option<u32>` fails
        // `rustdoc::invalid_html_tags` under `-D warnings`. Escape it to
        // literal entities so it always renders as written. The multiline
        // branch below doesn't need this: its ``` fence already makes the
        // content literal, and escaping there would show `&amp;` verbatim.
        return escape_doc_html(desc);
    }
    let fence = if desc.contains("```") { "````" } else { "```" };
    format!("{fence}text\n{desc}\n{fence}")
}

/// Escape characters markdown/rustdoc would otherwise interpret as HTML.
fn escape_doc_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `#[doc = "..."]` token for a schema description (doctest-safe).
pub(crate) fn doc_attr_tokens(desc: &str) -> proc_macro2::TokenStream {
    doc_lines_tokens(&sanitize_description_for_doc(desc))
}

/// One `#[doc]` attribute per line of `text`.
///
/// A single `#[doc]` holding embedded newlines is rendered by `prettyplease`
/// as a `/** … */` block whose continuation lines carry the item's
/// indentation. Markdown reads a 4-space-indented line after a blank line as
/// an indented **code block**, so rustdoc then tries to compile the prose as a
/// doctest and fails. Emitting one attribute per line renders as `///`, which
/// cannot form an indented code block.
///
/// When the first line starts with a space (`/// Text`), continuation lines
/// get one too, so every rendered line reads alike; rustdoc strips the common
/// indent either way.
pub(crate) fn doc_lines_tokens(text: &str) -> proc_macro2::TokenStream {
    let pad = text.starts_with(' ');
    let mut out = proc_macro2::TokenStream::new();
    for (i, line) in text.split('\n').enumerate() {
        let line = if pad && i > 0 && !line.is_empty() && !line.starts_with(' ') {
            std::borrow::Cow::Owned(format!(" {line}"))
        } else {
            std::borrow::Cow::Borrowed(line)
        };
        let lit = syn::LitStr::new(&line, proc_macro2::Span::call_site());
        out.extend(quote::quote! { #[doc = #lit] });
    }
    out
}

/// `#[deprecated(note = "deprecated since schema version N")]` when the item
/// is schema-deprecated (in version `N`) AND `with_deprecated_attrs()` is
/// active.
pub(crate) fn deprecated_attr_tokens(deprecated: Option<u16>) -> proc_macro2::TokenStream {
    match deprecated {
        Some(version) if deprecated_attrs_enabled() => {
            let note = format!("deprecated since schema version {version}");
            quote::quote! { #[deprecated(note = #note)] }
        }
        _ => quote::quote! {},
    }
}

/// `earlier`, then `getters`: the methods that read one schema member, each
/// marked `#[deprecated]` when the schema deprecates the member. Marking them
/// here, not where each is emitted, covers every type a member can have.
pub(crate) fn append_getters(
    mut earlier: proc_macro2::TokenStream,
    getters: proc_macro2::TokenStream,
    deprecated: Option<u16>,
) -> proc_macro2::TokenStream {
    let mark = deprecated_attr_tokens(deprecated);
    if mark.is_empty() {
        earlier.extend(getters);
        return earlier;
    }
    for token in getters {
        // At this level `pub` starts a method: a body is one nested token.
        if matches!(&token, proc_macro2::TokenTree::Ident(ident) if ident == "pub") {
            earlier.extend(mark.clone());
        }
        earlier.extend([token]);
    }
    earlier
}

/// Append `///` rustdoc lines for a schema description (doctest-safe).
///
/// Single-line style is `///Text` (no forced space). Multi-line content is
/// first fenced as `text` by [`sanitize_description_for_doc`].
pub(crate) fn push_description_doc(src: &mut String, desc: &str) {
    for line in sanitize_description_for_doc(desc).lines() {
        src.push_str("///");
        src.push_str(line);
        src.push('\n');
    }
}

/// Compute a deterministic 64-bit hash of the schema identity.
///
/// Uses FNV-1a over `package` bytes, `id` (LE), and `version` (LE).
/// This is a simple compile-time-expressible hash for schema identity
/// verification — not a cryptographic hash.
pub(crate) fn compute_schema_hash(package: &str, id: u16, version: u16) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    let mut hash = FNV_OFFSET;
    for &b in package.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    for &b in &id.to_le_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    for &b in &version.to_le_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Compute SHA-256 hash of the canonical schema IR.
pub(crate) fn compute_schema_sha256(ir: &Ir) -> [u8; 32] {
    let canonical = canonical_schema_bytes(ir);
    let mut hasher = Sha256::new();
    hasher.update(&canonical);
    let result = hasher.finalize();
    result.into()
}

/// Serialize the schema IR to a canonical byte sequence for hashing.
/// The output is deterministic for the same IR content.
pub(crate) fn canonical_schema_bytes(ir: &Ir) -> Vec<u8> {
    let mut buf = Vec::new();

    // Schema identity
    extend_str(&mut buf, &ir.package);
    buf.extend_from_slice(&ir.id.to_le_bytes());
    buf.extend_from_slice(&ir.version.to_le_bytes());
    buf.push(match ir.byte_order {
        ByteOrder::LittleEndian => 0,
        ByteOrder::BigEndian => 1,
    });
    extend_opt_str(&mut buf, ir.description.as_deref());
    extend_opt_str(&mut buf, ir.semantic_version.as_deref());
    extend_str(&mut buf, &ir.header_type);

    for token in &ir.tokens {
        buf.push(token.signal as u8);
        extend_str(&mut buf, &token.name);
        match token.id {
            Some(id) => {
                buf.push(1);
                buf.extend_from_slice(&id.to_le_bytes());
            }
            None => buf.push(0),
        }

        match token.encoding.primitive_type {
            Some(pt) => {
                buf.push(1);
                buf.push(pt as u8);
            }
            None => buf.push(0),
        }
        buf.push(token.encoding.presence as u8);
        buf.extend_from_slice(&token.encoding.since_version.to_le_bytes());
        match token.encoding.null_value {
            Some(nv) => {
                buf.push(1);
                buf.extend_from_slice(&nv.to_le_bytes());
            }
            None => buf.push(0),
        }
        extend_opt_str(&mut buf, token.encoding.character_encoding.as_deref());
        extend_opt_str(&mut buf, token.encoding.semantic_type.as_deref());
        match token.encoding.min_value {
            Some(mv) => {
                buf.push(1);
                buf.extend_from_slice(&mv.to_le_bytes());
            }
            None => buf.push(0),
        }
        match token.encoding.max_value {
            Some(mv) => {
                buf.push(1);
                buf.extend_from_slice(&mv.to_le_bytes());
            }
            None => buf.push(0),
        }
        extend_opt_str(&mut buf, token.encoding.description.as_deref());
        extend_opt_str(&mut buf, token.encoding.constant_value.as_deref());
        match token.encoding.length {
            Some(len) => {
                buf.push(1);
                buf.extend_from_slice(&(len as u64).to_le_bytes());
            }
            None => buf.push(0),
        }
        match token.encoding.offset {
            Some(off) => {
                buf.push(1);
                buf.extend_from_slice(&(off as u64).to_le_bytes());
            }
            None => buf.push(0),
        }
    }

    buf
}

/// Append a null-terminated string to the canonical hash input.
pub(crate) fn extend_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

/// Append an optional null-terminated string (presence-tagged).
pub(crate) fn extend_opt_str(buf: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(s) => {
            buf.push(1);
            extend_str(buf, s);
        }
        None => buf.push(0),
    }
}

/// Generate a `field_meta` module for a message, exposing field metadata
/// as a compile-time constant slice.
///
/// Emits:
/// Emitted module layout:
///
/// ```
/// pub mod car_field_meta {
///     pub struct FieldInfo {
///         pub name: &'static str,
///         pub id: u16,
///         pub offset: usize,
///         pub since_version: u16,
///         pub field_type: &'static str,
///     }
///     pub const FIELDS: &[FieldInfo] = &[
///         FieldInfo { name: "serialNumber", id: 1, offset: 0, since_version: 0, field_type: "uint64" },
///         FieldInfo { name: "modelYear", id: 2, offset: 8, since_version: 0, field_type: "uint16" },
///     ];
/// }
/// ```
pub(crate) fn generate_message_field_meta(src: &mut String, msg: &MessageStructure) {
    let mod_name = syn::Ident::new(
        &format!("{}_field_meta", to_snake_case(&msg.name)),
        proc_macro2::Span::call_site(),
    );

    let fields: Vec<proc_macro2::TokenStream> = msg
        .fields
        .iter()
        .map(|f| {
            let name_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());
            let id = f.id.unwrap_or(0);
            let id_lit = syn::LitInt::new(&id.to_string(), proc_macro2::Span::call_site());
            let offset_lit =
                syn::LitInt::new(&f.offset.to_string(), proc_macro2::Span::call_site());
            let sv_lit = syn::LitInt::new(
                &f.since_version.to_string(),
                proc_macro2::Span::call_site(),
            );
            let field_type_str = match &f.field_type {
                FieldType::Primitive(prim, _) => rust_type(*prim).to_string(),
                FieldType::Composite { name, .. } => to_pascal_case(name),
                FieldType::Enum { name, .. } => to_pascal_case(name),
                FieldType::Set { name, .. } => to_pascal_case(name),
            };
            let field_type_lit =
                syn::LitStr::new(&field_type_str, proc_macro2::Span::call_site());
            let presence_str = match f.presence {
                Presence::Required => "required",
                Presence::Optional => "optional",
                Presence::Constant => "constant",
            };
            let presence_lit =
                syn::LitStr::new(presence_str, proc_macro2::Span::call_site());
            let null_val = f.null_value.map(|v| {
                let s = v.to_string();
                let lit = syn::LitStr::new(&s, proc_macro2::Span::call_site());
                quote::quote! { Some(#lit) }
            }).unwrap_or(quote::quote! { None });
            let sem_type = f
                .semantic_type
                .as_deref()
                .map(|v| {
                    let lit = syn::LitStr::new(v, proc_macro2::Span::call_site());
                    quote::quote! { Some(#lit) }
                })
                .unwrap_or(quote::quote! { None });
            let desc = f
                .description
                .as_deref()
                .map(|v| {
                    let lit = syn::LitStr::new(v, proc_macro2::Span::call_site());
                    quote::quote! { Some(#lit) }
                })
                .unwrap_or(quote::quote! { None });

            quote::quote! {
                FieldInfo { name: #name_lit, id: #id_lit, offset: #offset_lit, since_version: #sv_lit, field_type: #field_type_lit, presence: #presence_lit, null_value: #null_val, semantic_type: #sem_type, description: #desc },
            }
        })
        .collect();

    let tokens = quote::quote! {
        pub mod #mod_name {
            pub struct FieldInfo {
                pub name: &'static str,
                pub id: u16,
                pub offset: usize,
                pub since_version: u16,
                pub field_type: &'static str,
                pub presence: &'static str,
                pub null_value: Option<&'static str>,
                pub semantic_type: Option<&'static str>,
                pub description: Option<&'static str>,
            }
            pub const FIELDS: &[FieldInfo] = &[
                #(#fields)*
            ];
        }
    };

    let formatted = syn::parse_str::<syn::File>(&tokens.to_string())
        .map(|file| prettyplease::unparse(&file))
        .unwrap_or_else(|_| tokens.to_string());
    src.push_str(&formatted);
    src.push('\n');
}
