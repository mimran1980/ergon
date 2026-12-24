//! Conversion and DTO helper functions shared by codegen paths.

use super::runtime::to_snake_case;
use crate::Schema;
use crate::ir::{Presence, PrimitiveType};
use crate::structured_ir::{FieldType, MessageField, SchemaElements};

/// Semantic text kind for a 1-byte fixed array. `None` means no `*_str`.
///
/// sbe-tool emits `*_zero_padded(&[u8])` for every 1-byte array, including
/// unencoded `uint8`/`int8` and GB18030. Ergon's `*_str` is the text
/// convenience: only default-ASCII `char` and explicit ASCII/UTF-8 encodings.
/// Explicit ASCII/UTF-8 on `uint8` is text (sbe-tool also emits a padded
/// helper for those); unencoded numeric arrays and GB18030 stay raw-only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FixedArrayTextKind {
    Ascii,
    Utf8,
}

pub(crate) fn fixed_array_text_kind(
    prim: PrimitiveType,
    character_encoding: Option<&str>,
) -> Option<FixedArrayTextKind> {
    if prim.size() != 1 {
        return None;
    }
    let normalized = character_encoding.map(|s| s.trim().to_ascii_lowercase());
    match (prim, normalized.as_deref()) {
        (PrimitiveType::Char, None) => Some(FixedArrayTextKind::Ascii),
        (PrimitiveType::Char | PrimitiveType::UInt8, Some("ascii" | "us-ascii")) => {
            Some(FixedArrayTextKind::Ascii)
        }
        (PrimitiveType::Char | PrimitiveType::UInt8, Some("utf-8" | "utf8")) => {
            Some(FixedArrayTextKind::Utf8)
        }
        _ => None,
    }
}

/// Reconstruct `[T; N]` from a bulk-read `[u8; N * size_of::<T>()]` named `all`.
///
/// One-byte primitives have no endianness: return `all` for `u8`/`char` and
/// a byte cast for `i8`. Wider types keep unrolled `from_{le,be}_bytes`.
pub(crate) fn fixed_array_from_bulk_bytes(
    rust_ty: &syn::Type,
    prim: PrimitiveType,
    prim_size: usize,
    len: usize,
    order_fn: &syn::Ident,
) -> proc_macro2::TokenStream {
    if prim_size == 1 {
        match prim {
            PrimitiveType::Char | PrimitiveType::UInt8 => return quote::quote! { all },
            PrimitiveType::Int8 => {
                let casts: Vec<proc_macro2::TokenStream> =
                    (0..len).map(|i| quote::quote! { all[#i] as i8 }).collect();
                return quote::quote! { [#(#casts),*] };
            }
            _ => {}
        }
    }
    let mut elements = Vec::with_capacity(len);
    for i in 0..len {
        let start = i * prim_size;
        let end = start + prim_size;
        let byte_indices: Vec<proc_macro2::TokenStream> = (start..end)
            .map(|idx| quote::quote! { all[#idx] })
            .collect();
        elements.push(quote::quote! {
            #rust_ty::#order_fn([#(#byte_indices),*])
        });
    }
    quote::quote! { [#(#elements),*] }
}

#[cfg(test)]
mod fixed_array_from_bulk_bytes_tests {
    use super::*;

    #[test]
    fn one_byte_unsigned_is_the_bulk_array() {
        let ty: syn::Type = syn::parse_str("u8").unwrap();
        let order = quote::format_ident!("from_le_bytes");
        let tokens = fixed_array_from_bulk_bytes(&ty, PrimitiveType::Char, 1, 9, &order);
        assert_eq!(tokens.to_string().replace(' ', ""), "all");
    }

    #[test]
    fn wider_primitives_keep_endian_conversion() {
        let ty: syn::Type = syn::parse_str("u32").unwrap();
        let order = quote::format_ident!("from_le_bytes");
        let tokens = fixed_array_from_bulk_bytes(&ty, PrimitiveType::UInt32, 4, 2, &order);
        let rendered = tokens.to_string();
        assert!(rendered.contains("from_le_bytes"));
        assert!(rendered.contains("all [0usize]"));
    }
}

#[cfg(test)]
mod fixed_array_text_kind_tests {
    use super::*;

    #[test]
    fn classifies_char_and_encoded_uint8_only() {
        use PrimitiveType::{Char, Int8, UInt8};
        assert_eq!(
            fixed_array_text_kind(Char, None),
            Some(FixedArrayTextKind::Ascii)
        );
        assert_eq!(
            fixed_array_text_kind(Char, Some("ASCII")),
            Some(FixedArrayTextKind::Ascii)
        );
        assert_eq!(
            fixed_array_text_kind(Char, Some("us-ascii")),
            Some(FixedArrayTextKind::Ascii)
        );
        assert_eq!(
            fixed_array_text_kind(Char, Some("UTF-8")),
            Some(FixedArrayTextKind::Utf8)
        );
        assert_eq!(
            fixed_array_text_kind(Char, Some("utf8")),
            Some(FixedArrayTextKind::Utf8)
        );
        assert_eq!(fixed_array_text_kind(Char, Some("GB18030")), None);
        assert_eq!(fixed_array_text_kind(UInt8, None), None);
        assert_eq!(
            fixed_array_text_kind(UInt8, Some("US-ASCII")),
            Some(FixedArrayTextKind::Ascii)
        );
        assert_eq!(
            fixed_array_text_kind(UInt8, Some("UTF-8")),
            Some(FixedArrayTextKind::Utf8)
        );
        assert_eq!(fixed_array_text_kind(UInt8, Some("GB18030")), None);
        assert_eq!(fixed_array_text_kind(Int8, None), None);
        assert_eq!(fixed_array_text_kind(Int8, Some("UTF-8")), None);
    }
}

/// Extract [`crate::FieldInfo`] entries from message fields (constant fields
/// excluded). Used by context builders and hook dispatch.
pub(crate) fn message_field_infos(
    fields: &[MessageField],
    domain_types: &[(crate::ConversionSelector, String)],
    elements: Option<&SchemaElements>,
    with_constants: bool,
) -> Vec<crate::FieldInfo> {
    fields
        .iter()
        .filter(|f| with_constants || f.presence != Presence::Constant)
        .map(|f| {
            // Report the type the DTO actually materialises. This must go
            // through `dto_domain_type` rather than re-deriving the rule: a
            // fourth independent copy of "is the domain type applied here?" is
            // a fourth chance to drift. Boolean enums are the one addition:
            // the DTO emits `bool` for them unconditionally, which
            // `dto_domain_type` deliberately reports as "no domain type".
            let domain_ty = match &f.field_type {
                FieldType::Enum {
                    name: enum_name, ..
                } if elements
                    .is_some_and(|el| crate::structured_ir::is_bool_enum(el, enum_name)) =>
                {
                    Some("bool")
                }
                _ => elements.and_then(|el| dto_domain_type(f, domain_types, el)),
            };
            let rust_type = match domain_ty {
                Some(dt) => dt.to_string(),
                None => f.field_type.rust_type_name(),
            };
            crate::FieldInfo {
                name: to_snake_case(&f.name),
                rust_type,
                offset: Some(f.offset),
                kind: crate::FieldKind::Fixed,
                since_version: f.since_version,
                semantic_type: f.semantic_type.clone(),
                presence: presence_str(f.presence),
                null_value: f.null_value,
                deprecated: f.deprecated,
                description: f.description.clone(),
                extensions: f.extensions.clone(),
                schema_name: f.name.clone(),
                accessor: None,
                accessor_type: None,
            }
        })
        .collect()
}

pub(crate) const fn presence_str(p: Presence) -> &'static str {
    match p {
        Presence::Required => "required",
        Presence::Optional => "optional",
        Presence::Constant => "constant",
    }
}

/// Inherent methods on the message decoder that force a `_field` rename.
///
/// Placement utilities (`remaining`, `buffer`, `limit`, `message_offset`, and
/// metadata-only byte views such as `as_fixed_*`) live only on
/// `{Name}DecoderMetadata` via `get_metadata()` and are not in this list, so
/// schema fields may use those names without a rename.
///
/// Keep in sync with emitted inherent methods in `message_decoder.rs`.
/// Single source of truth for decoder field rename + Display accessor naming.
pub(crate) const DECODER_RESERVED: &[&str] = &[
    "get_metadata",
    "wrap",
    "try_wrap",
    "wrap_unchecked",
    "decode",
    "try_decode",
    "decode_unchecked",
    "min_readable_fixed_extent",
    "encoded_length",
    "encoded_length_with_header",
    // Full-frame inherent rescan (not the fixed-block-only metadata views).
    "as_body_bytes",
    "as_bytes_with_header",
    "verify",
    "after_this_message",
    "acting_version",
    "acting_block_length",
    // Consuming stage transition (self → Self) when the message has tails.
    "rewind",
    // Lane conversions on the base decoder.
    "memoized",
    "ordered",
    // Inherent methods on `{Name}MemoizedDecoder`. Fixed fields are forwarded
    // onto that type by `forward_fixed_fields` under the same names they have
    // on the base decoder, so a field colliding with any of these breaks the
    // wrapper even though the name is free on the base decoder itself. One
    // list keeps the rename identical in both places: a field named `inner`
    // must not be `inner` on one type and `inner_field` on the other.
    "inner",
    "into_inner",
    "decode_cache_stats",
];

/// Inherent methods on the **message encoder** that force a `_field` rename.
///
/// Placement utilities (`message_offset` / `limit` / `buffer` / metadata byte
/// views) live **only** on `{Name}EncoderMetadata` via `get_metadata()` and are
/// intentionally **absent** from this list.
///
/// Keep in sync with emitted inherent methods in `message_encoder.rs`.
pub(crate) const ENCODER_RESERVED: &[&str] = &[
    "get_metadata",
    "wrap",
    "try_wrap",
    "wrap_unchecked",
    "wrap_and_apply_header",
    "try_wrap_and_apply_header",
    "wrap_and_apply_header_unchecked",
    "wrap_into_claim",
    "compute_length",
    "compute_length_with_header",
    // Complete-stage inherent methods emitted on the encoder struct.
    "as_body_bytes",
    "as_bytes_with_header",
    "into_remaining_mut",
    "encoded_length",
    "encoded_length_with_header",
    // Emitted when the message has optional fields.
    "apply_nulls",
    // Stage transitions taking `self`.
    "fixed",
    "raw_fixed",
    // Associated cold error helper (inherent namespace collision).
    "buffer_too_short",
];

/// The one way a generated name steps aside: the first of `name`,
/// `name + suffix`, `name + suffix + suffix`, … that `taken` does not hold.
///
/// Every step is checked, so the result meets no name in `taken` however many
/// schema names spell the earlier steps (`tryWrap`, `tryWrapField`,
/// `tryWrapFieldField`, …). `taken` must hold finitely many names.
///
/// The rule for what moves: a name the base release already emitted keeps it,
/// so a name added since (a composite decoder's constructors, the encoder's
/// private tier conversion, a message holder) is the one that steps aside.
pub(crate) fn free_name(name: &str, suffix: &str, taken: impl Fn(&str) -> bool) -> String {
    debug_assert!(!suffix.is_empty(), "an empty suffix never frees a name");
    let mut candidate = name.to_owned();
    while taken(&candidate) {
        candidate.push_str(suffix);
    }
    candidate
}

/// Inherent method names a message's encoder type gets from the message
/// itself: every non-constant field's setters (raw, domain, `*_from`,
/// `*_str`, `*_bool`) and the method its first group, else its first
/// var-data, becomes. Later tails sit on later stage types.
///
/// These are what an encoder helper added beside them (`send`,
/// `send_fixed`, `encode_from`, `encoded_length_with_header_from`) must not
/// take, because a field setter and the helper would be duplicate
/// definitions, and a first tail and the helper would make every
/// `XEncoder::name` path ambiguous. The rule is [`tail_accessor_ident`]'s:
/// the field or tail keeps the name it had before the helper existed and
/// nothing is renamed; the helper is left out of that message (see
/// [`encoder_helper_ident`]).
pub(crate) fn encoder_inherent_names(
    msg: &crate::structured_ir::MessageStructure,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
) -> Vec<String> {
    let mut names = setter_names(&msg.fields, conversions, domain_types, ENCODER_RESERVED);
    names.extend(
        msg.groups
            .first()
            .map(|g| to_snake_case(&g.name))
            .or_else(|| msg.var_data.first().map(|vd| to_snake_case(&vd.name))),
    );
    names
}

/// Every setter name the non-constant `fields` give an encoder (raw, domain,
/// `*_from`, `*_str`, `*_bool`), renamed against `reserved` as the setters
/// are: [`ENCODER_RESERVED`] for a message, empty for a group entry.
pub(crate) fn setter_names(
    fields: &[MessageField],
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    reserved: &[&str],
) -> Vec<String> {
    let mut names = Vec::new();
    for f in fields.iter().filter(|f| f.presence != Presence::Constant) {
        let snake = to_snake_case(&f.name);
        let converted = field_has_conversion_free(f, conversions);
        let wire_name = converted.then(|| format!("{snake}_wire"));
        let raw = resolve_field_ident(&snake, &wire_name, reserved).to_string();
        let method_name = wire_name.clone().unwrap_or_else(|| snake.clone());
        names.push(format!("{method_name}_str"));
        names.push(format!("{snake}_bool"));
        names.push(raw);
        if converted {
            if find_domain_type(f, domain_types).is_some() {
                names.push(domain_accessor_ident(&snake, reserved).to_string());
            } else {
                names.push(format!("{snake}_from"));
            }
        }
    }
    names
}

/// The encoder helper `name`, or `None` when the message's own fields or
/// first tail already own it ([`encoder_inherent_names`]): the helper is
/// left out, the field or tail keeps its name.
pub(crate) fn encoder_helper_ident(
    name: &str,
    msg: &crate::structured_ir::MessageStructure,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
) -> Option<syn::Ident> {
    named_accessor_ident(
        name,
        &encoder_inherent_names(msg, conversions, domain_types),
    )
}

/// Placement utility names that live only on `get_metadata()` facets.
/// Must never appear in [`DECODER_RESERVED`] / [`ENCODER_RESERVED`].
#[cfg(test)]
pub(crate) const PLACEMENT_NOT_RESERVED: &[&str] = &[
    "remaining",
    "buffer",
    "limit",
    "message_offset",
    "as_fixed_body_bytes",
    "as_fixed_region_with_header",
];

/// Resolve a field accessor name: the `_wire` name when the field converts,
/// else the field name stepped past `reserved` by [`free_name`] (`_field`).
///
/// Only `reserved` is checked, not the owner's other fields, so this is the
/// base release's one-step `_field` rename: a field `wrap` beside a field
/// `wrapField` still meets it (a gap the base release already has).
pub(crate) fn resolve_field_ident(
    snake_name: &str,
    wire_name: &Option<String>,
    reserved: &[&str],
) -> syn::Ident {
    let resolved = match wire_name {
        Some(wire) => wire.clone(),
        None => free_name(snake_name, "_field", |n| reserved.contains(&n)),
    };
    syn::Ident::new(&resolved, proc_macro2::Span::call_site())
}

/// Accessor names an owner already occupies: its fixed fields (after `_wire`
/// and `_field` resolution), its groups, and its var-data.
///
/// Sibling tails belong in this set, not only fields. A group named
/// `ordersCount` spells exactly the method that the count accessor for a group
/// named `orders` wants, so checking fields alone still lets two definitions
/// of `orders_count` reach the same `impl`.
///
/// A domain-typed field owns its plain name too: the raw accessor moves to
/// `*_wire` and the domain getter/setter takes the field name. That holds
/// for a constant field's domain getter as well ([`constant_converts`]).
///
/// Pass `reserved` exactly as the owner's own emission site passes it:
/// [`DECODER_RESERVED`] for message decoders and the memoized wrapper, and an
/// empty slice for group entries, which do not rename.
pub(crate) fn owner_accessor_names<'n>(
    fields: &[MessageField],
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    reserved: &[&str],
    tail_names: impl IntoIterator<Item = &'n str>,
) -> Vec<String> {
    fields
        .iter()
        .flat_map(|f| {
            let snake = crate::codegen::runtime::to_snake_case(&f.name);
            let wire_name =
                field_has_conversion_free(f, conversions).then(|| format!("{snake}_wire"));
            let raw = resolve_field_ident(&snake, &wire_name, reserved).to_string();
            let domain = (find_domain_type(f, domain_types).is_some()
                && (f.presence != Presence::Constant || constant_converts(f)))
            .then(|| domain_accessor_ident(&snake, reserved).to_string());
            core::iter::once(raw).chain(domain)
        })
        .chain(
            tail_names
                .into_iter()
                .map(crate::codegen::runtime::to_snake_case),
        )
        .collect()
}

/// Whether a constant field gets the decoder-side conversion accessors (the
/// domain getter, or `*_as`) a non-constant one has. They convert what the
/// constant's `*_wire` getter returns, so a field whose constant getter does
/// not return its wire type (a multi-character `char` constant, which is a
/// `&'static str`) gets none. Nor does a `char` of a type with a declared
/// `length`, read as one char: its selectors convert `[u8; N]`. A constant
/// never has a setter.
pub(crate) fn constant_converts(f: &MessageField) -> bool {
    f.presence == Presence::Constant
        && match &f.field_type {
            FieldType::Primitive(PrimitiveType::Char, None) => {
                !f.char_length_dropped
                    && f.constant_value
                        .as_ref()
                        .is_some_and(|value| value.len() <= 1)
            }
            FieldType::Primitive(_, None) | FieldType::Enum { .. } | FieldType::Set { .. } => {
                f.constant_value.is_some()
            }
            FieldType::Primitive(_, Some(_)) | FieldType::Composite { .. } => false,
        }
}

/// The domain-typed getter or setter for a field: the plain field name, renamed
/// against `reserved` like any raw accessor. Every emitter and caller of a
/// domain accessor resolves the name here, so they cannot disagree.
pub(crate) fn domain_accessor_ident(field_snake: &str, reserved: &[&str]) -> syn::Ident {
    resolve_field_ident(field_snake, &None, reserved)
}

/// Name for a tail-derived convenience accessor (`<group>_count`,
/// `<field>_len`), or `None` when a fixed field already defines that method.
///
/// These names are schema-derived, so they cannot live in [`DECODER_RESERVED`]:
/// `orders_count` is only reserved because the schema happens to declare a
/// group called `orders`. When a field named `ordersCount` sits beside it, both
/// would define `orders_count` on the same type and the generated module would
/// not compile.
///
/// The field wins, and nothing is renamed. Renaming the field to
/// `orders_count_field` would change a schema-named accessor; omitting the
/// convenience method costs that one schema a shorthand and leaves every
/// other accessor where it was. `orders_count()` still resolves, to the field
/// the schema asked for.
pub(crate) fn tail_accessor_ident(
    base_snake: &str,
    suffix: &str,
    taken: &[String],
) -> Option<syn::Ident> {
    named_accessor_ident(&format!("{base_snake}_{suffix}"), taken)
}

/// Emit this inherent method name, or `None` when a field or sibling tail
/// already owns it. The existing accessor keeps its name; the convenience
/// method is omitted. Used for `acting_version` / `acting_block_length`
/// the same way [`tail_accessor_ident`] is used for count/len.
pub(crate) fn named_accessor_ident(name: &str, taken: &[String]) -> Option<syn::Ident> {
    (!taken.iter().any(|n| n == name))
        .then(|| syn::Ident::new(name, proc_macro2::Span::call_site()))
}

/// `acting_version()` / `acting_block_length()` for one type, each omitted when
/// `taken` (the names that type already defines) owns it.
///
/// Every decoder, stage, and ordered wrapper emits these through this one
/// helper, so the yield decision cannot drift between locations. `owner` is an
/// expression reaching the struct carrying the `acting_version` /
/// `acting_block_length` *fields*: reading the fields rather than calling the
/// methods keeps the body valid when an inner type yielded the name to a
/// non-`const` field getter or tail accessor.
pub(crate) fn acting_accessors(
    taken: &[String],
    owner: &proc_macro2::TokenStream,
    attrs: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let version = named_accessor_ident("acting_version", taken).map(|ident| {
        quote::quote! {
            /// Schema version from the header or wrap args, which `sinceVersion` fields follow.
            #attrs
            #[inline]
            pub const fn #ident(&self) -> u16 {
                #owner.acting_version
            }
        }
    });
    let block_length = named_accessor_ident("acting_block_length", taken).map(|ident| {
        quote::quote! {
            /// Block length from the header or wrap args, which tail offsets use.
            #attrs
            #[inline]
            pub const fn #ident(&self) -> usize {
                #owner.acting_block_length
            }
        }
    });
    quote::quote! { #version #block_length }
}

/// Warn if a shared type has version-gated members (`sinceVersion > 0`).
///
/// Version numbers are per-schema. A shared type with members added in a later
/// version is ambiguous when imported by a schema at a different version: the
/// importer's `acting_version` may not match the type's evolution timeline.
/// Returns `Some(warning_string)` if the type carries version-gated members.
pub(crate) fn warn_version_gated(
    type_name: &str,
    tokens: &[crate::ir::Token],
    schema: &Schema,
) -> Option<String> {
    let max_since = tokens
        .iter()
        .filter_map(|t| {
            if t.signal == crate::ir::Signal::Encoding || t.signal == crate::ir::Signal::BeginField
            {
                if t.encoding.since_version > 0 {
                    Some(t.encoding.since_version)
                } else {
                    None
                }
            } else {
                None
            }
        })
        .max()?;
    Some(format!(
        "warning: shared type `{}` (schema {} id {}) has members at sinceVersion={max_since}. \
         Version numbers are per-schema, so schemas at different versions may decode \
         these members incorrectly. Consider keeping shared types at version 0.",
        type_name, schema.ir.package, schema.ir.id
    ))
}

/// The type name a [`ConversionSelector::NamedType`] compares against: the
/// composite, enum or set name, or a primitive field's `<type>` alias. A
/// field of a bare built-in primitive has none, so `named_type("uint64")`
/// selects nothing.
fn selector_type_name(field: &MessageField) -> Option<&str> {
    match &field.field_type {
        FieldType::Composite { name, .. }
        | FieldType::Enum { name, .. }
        | FieldType::Set { name, .. } => Some(name),
        FieldType::Primitive(..) => field.type_alias.as_deref(),
    }
}

/// Does `sel` match `field`? One predicate, so every resolver agrees on what
/// a selector means.
pub(crate) fn selector_matches(sel: &crate::ConversionSelector, field: &MessageField) -> bool {
    match sel {
        crate::ConversionSelector::FieldPath(p) => p == &field.path,
        crate::ConversionSelector::SemanticType(st) => {
            field.semantic_type.as_deref() == Some(st.as_str())
        }
        crate::ConversionSelector::NamedType(n) => selector_type_name(field) == Some(n.as_str()),
        crate::ConversionSelector::ExtensionAttr { local_name, value } => {
            field.extensions.attributes.iter().any(|a| {
                a.local_name == *local_name && value.as_ref().is_none_or(|v| a.value == *v)
            })
        }
    }
}

/// Documented precedence when several selectors match one field
/// (see [`ConversionSelector`](crate::ConversionSelector)): exact `FieldPath`,
/// then `SemanticType`, then `ExtensionAttr`, then `NamedType`. Resolution
/// used to be "first match in registration order", so precedence silently
/// depended on call order.
pub(crate) const fn selector_rank(sel: &crate::ConversionSelector) -> u8 {
    match sel {
        crate::ConversionSelector::FieldPath(_) => 0,
        crate::ConversionSelector::SemanticType(_) => 1,
        crate::ConversionSelector::ExtensionAttr { .. } => 2,
        crate::ConversionSelector::NamedType(_) => 3,
    }
}

/// Highest-precedence entry whose selector matches `field`.
fn best_match<'a, T>(
    field: &MessageField,
    entries: &'a [(crate::ConversionSelector, T)],
) -> Option<&'a (crate::ConversionSelector, T)> {
    entries
        .iter()
        .filter(|(sel, _)| selector_matches(sel, field))
        .min_by_key(|(sel, _)| selector_rank(sel))
}

pub(crate) fn field_has_conversion_free(
    field: &MessageField,
    conversions: &[crate::ConversionSelector],
) -> bool {
    conversions.iter().any(|sel| selector_matches(sel, field))
}

pub(crate) fn find_domain_type<'a>(
    field: &MessageField,
    domain_types: &'a [(crate::ConversionSelector, String)],
) -> Option<&'a str> {
    best_match(field, domain_types).map(|(_, ty)| ty.as_str())
}

/// The wire type the built-in jiff conversion serves `field` with: a scalar
/// `uint64` or `int64` whose winning selector maps to `jiff::Timestamp`, not
/// through a manual impl. Validation (which rejects such a field that is no
/// `UTCTimestamp`), impl emission and the `timeUnit` rescale all ask here, so
/// a 64-bit accessor never lacks its impl.
pub(crate) fn builtin_timestamp_wire(
    field: &MessageField,
    domain_types: &[(crate::ConversionSelector, String)],
    manual_selectors: &[crate::ConversionSelector],
) -> Option<PrimitiveType> {
    let FieldType::Primitive(wire @ (PrimitiveType::UInt64 | PrimitiveType::Int64), None) =
        field.field_type
    else {
        return None;
    };
    best_match(field, domain_types)
        .filter(|(sel, ty)| ty == "jiff::Timestamp" && !manual_selectors.contains(sel))
        .map(|_| wire)
}

/// Same match as [`find_domain_type`], but returns the matched selector
/// itself (to look up a per-selector value, e.g. a manual-impl snippet)
/// rather than the mapped type path.
pub(crate) fn find_domain_selector<'a>(
    field: &MessageField,
    domain_types: &'a [(crate::ConversionSelector, String)],
) -> Option<&'a crate::ConversionSelector> {
    best_match(field, domain_types).map(|(sel, _)| sel)
}

/// The domain type a **DTO field** actually materialises as, or `None` when the
/// DTO keeps the wire type despite a matching selector.
///
/// This is the single source of truth for "is the domain type applied here?".
/// It must stay the one predicate. If the DTO field type, the `from_decoder`
/// expression and the encode setter decide it separately, they drift apart
/// into modules that do not compile, such as an array field typed `[u8; 4]`
/// written through a domain setter that takes the domain type.
///
/// Arrays and optional scalars deliberately keep the wire type. Composites,
/// non-boolean enums, and sets use the domain type.
///
/// Boolean enums are excluded: they already materialise as `bool` through
/// `*_bool` accessors, and `with_bool_domain_type` registers `bool` as their
/// domain type. Routing them here would send the DTO down the domain-setter
/// path while the field branch still emits `*_bool`, the drift this predicate
/// exists to prevent.
pub(crate) fn dto_domain_type<'a>(
    field: &MessageField,
    domain_types: &'a [(crate::ConversionSelector, String)],
    elements: &crate::structured_ir::SchemaElements,
) -> Option<&'a str> {
    match &field.field_type {
        FieldType::Primitive(_, length) => {
            if length.is_none() && field.presence != Presence::Optional {
                find_domain_type(field, domain_types)
            } else {
                None
            }
        }
        FieldType::Composite { .. } | FieldType::Set { .. } => {
            find_domain_type(field, domain_types)
        }
        FieldType::Enum { name, .. } => {
            if crate::structured_ir::is_bool_enum(elements, name) {
                None
            } else {
                find_domain_type(field, domain_types)
            }
        }
    }
}

/// Encoder setter name used by domain DTOs.
///
/// - Conversion-only (no domain type): flyweight is `*_wire`.
/// - Concrete domain type: the fallible domain setter, resolved against
///   `reserved` ([`ENCODER_RESERVED`] for messages, empty for group entries).
/// - Otherwise: bare field name.
pub(crate) fn domain_encode_setter_name(
    field: &MessageField,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    field_snake: &str,
    elements: &crate::structured_ir::SchemaElements,
    reserved: &[&str],
) -> String {
    if dto_domain_type(field, domain_types, elements).is_some() {
        domain_accessor_ident(field_snake, reserved).to_string()
    } else if field_has_conversion_free(field, conversions) {
        format!("{field_snake}_wire")
    } else {
        // The raw setter, `_field` past a reserved name as the encoder emits it.
        domain_accessor_ident(field_snake, reserved).to_string()
    }
}

/// Whether `null_as_option` applies to an enum type, through the
/// `all_enums_as_option` blanket or a `NamedType` selector.
pub(crate) fn enum_uses_null_as_option(
    enum_name: &str,
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> bool {
    all_enums_as_option
        || null_as_option
            .iter()
            .any(|sel| matches!(sel, crate::ConversionSelector::NamedType(n) if n == enum_name))
}

#[cfg(test)]
mod reserved_list_tests {
    use super::*;

    #[test]
    fn placement_names_are_not_reserved() {
        for name in PLACEMENT_NOT_RESERVED {
            assert!(
                !DECODER_RESERVED.contains(name),
                "placement util `{name}` must not be in DECODER_RESERVED: it lives on get_metadata()"
            );
            assert!(
                !ENCODER_RESERVED.contains(name),
                "placement util `{name}` must not be in ENCODER_RESERVED: it lives on get_metadata()"
            );
        }
    }

    #[test]
    fn reserved_lists_have_no_duplicates() {
        for (label, list) in [
            ("DECODER_RESERVED", DECODER_RESERVED),
            ("ENCODER_RESERVED", ENCODER_RESERVED),
        ] {
            let mut seen = std::collections::BTreeSet::new();
            let mut dups = Vec::new();
            for n in list {
                if !seen.insert(*n) {
                    dups.push(*n);
                }
            }
            assert!(dups.is_empty(), "{label} has duplicates: {dups:?}");
        }
    }

    /// A reserved name that ended in `_field` would be one a displaced field
    /// steps onto, so two displaced fields could meet there.
    #[test]
    fn no_reserved_name_ends_in_the_rename_suffix() {
        for name in DECODER_RESERVED.iter().chain(ENCODER_RESERVED) {
            assert!(!name.ends_with("_field"), "`{name}` ends in `_field`");
        }
    }

    #[test]
    fn free_name_steps_until_the_name_is_free() {
        let taken = ["try_wrap", "try_wrap_x", "try_wrap_x_x"];
        let is_taken = |n: &str| taken.contains(&n);
        assert_eq!(free_name("try_wrap", "_x", is_taken), "try_wrap_x_x_x");
        assert_eq!(free_name("wrap", "_x", is_taken), "wrap");
        assert_eq!(
            free_name("try_wrap_x_x_x", "_x", is_taken),
            "try_wrap_x_x_x"
        );
    }

    #[test]
    fn resolve_field_ident_keeps_the_base_rename() {
        let reserved = ["wrap"];
        let name = |snake: &str| resolve_field_ident(snake, &None, &reserved).to_string();
        assert_eq!(name("wrap"), "wrap_field");
        assert_eq!(name("into_checked"), "into_checked");
        let wire = Some("wrap_wire".to_owned());
        assert_eq!(
            resolve_field_ident("wrap", &wire, &reserved).to_string(),
            "wrap_wire"
        );
    }
}
