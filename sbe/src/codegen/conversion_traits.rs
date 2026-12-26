//! `TryFromSbe` / `TryToSbe` trait emission and built-in domain-type impls.

use super::conversion_helpers::{best_match, find_domain_type};
use super::converter_impls::ns_per_tick;
use super::runtime::{to_pascal_case, to_snake_case};
use crate::ConversionSelector;
use crate::ir::{Presence, PrimitiveType};
use crate::structured_ir::{FieldType, MessageField, SchemaElements, rust_type};
use proc_macro2::TokenStream;

/// Emit `TryFromSbe` / `TryToSbe` traits into the generated sbe_rt module.
///
/// `#[diagnostic::on_unimplemented]` (stable since 1.78) replaces the default
/// "the trait bound `T: TryFromSbe<Wire>` is not satisfied" with a message
/// naming the exact missing impl. It fires for both causes: a
/// `with_conversion` caller who forgot the impl for their chosen `T`, and a
/// `with_manual_domain_type` field. The generated accessor's own doc comment
/// (see `converter_impls.rs`) carries a ready-to-paste snippet for the
/// latter, which the note below points at.
pub(crate) fn emit_conversion_traits(src: &mut String) {
    src.push_str(
        "/// Convert from a wire type to an application type.\n\
         #[diagnostic::on_unimplemented(\n\
             message = \"`{Self}` has no `TryFromSbe<{Wire}>` impl\",\n\
             label = \"missing `impl TryFromSbe<{Wire}> for {Self}`\",\n\
             note = \"write this impl in your crate: ergo-sbe has one only for a built-in \
type given to with_domain_type\",\n\
             note = \"for a built-in type given to with_manual_domain_type, the field \
accessor's doc comment has an impl to paste\"\n\
         )]\n\
         pub trait TryFromSbe<Wire>: Sized {\n\
             type Error: core::fmt::Debug + core::fmt::Display;\n\
             fn try_from_sbe(wire: Wire) -> Result<Self, Self::Error>;\n\
         }\n\n\
         /// Convert from an application type to a wire type.\n\
         #[diagnostic::on_unimplemented(\n\
             message = \"`{Self}` has no `TryToSbe<{Wire}>` impl\",\n\
             label = \"missing `impl TryToSbe<{Wire}> for {Self}`\",\n\
             note = \"write this impl in your crate: ergo-sbe has one only for a built-in \
type given to with_domain_type\",\n\
             note = \"for a built-in type given to with_manual_domain_type, the field \
accessor's doc comment has an impl to paste\"\n\
         )]\n\
         pub trait TryToSbe<Wire> {\n\
             type Error: core::fmt::Debug + core::fmt::Display;\n\
             fn try_to_sbe(&self) -> Result<Wire, Self::Error>;\n\
         }\n\n",
    );
}

/// `impl TryFromSbe<BoolEnum> for bool` / `impl TryToSbe<BoolEnum> for bool`
/// for one boolean-mapped enum. Shared by the real Generated-mode emission
/// and the Manual-mode doc-comment snippet (same tokens, different sink).
fn bool_impl_tokens(bt_ident: &syn::Ident) -> proc_macro2::TokenStream {
    quote::quote! {
        impl TryFromSbe<#bt_ident> for bool {
            type Error = &'static str;
            #[inline]
            fn try_from_sbe(wire: #bt_ident) -> Result<Self, Self::Error> {
                wire.as_bool().ok_or("null or unknown boolean discriminant")
            }
        }
        impl TryToSbe<#bt_ident> for bool {
            type Error = &'static str;
            #[inline]
            fn try_to_sbe(&self) -> Result<#bt_ident, Self::Error> {
                Ok(#bt_ident::from(*self))
            }
        }
    }
}

/// `impl TryFromSbe<DecComposite> for rust_decimal::Decimal` / `TryToSbe`
/// for one Decimal-shaped composite, or with `as_option` those for an `Option`
/// of it, whose `None` is the null mantissa. Shared by the real Generated-mode
/// emission and the Manual-mode doc-comment snippet.
fn decimal_impl_tokens(
    dec_ident: &syn::Ident,
    DecimalShape {
        exponent_is_constant,
        mantissa_is_optional,
        mantissa_null,
    }: DecimalShape,
    as_option: bool,
) -> proc_macro2::TokenStream {
    let (rust_type, value, write_none, read_some) = if as_option {
        let null = if exponent_is_constant {
            quote::quote! { #dec_ident::new(None) }
        } else {
            quote::quote! { #dec_ident::new(None, 0) }
        };
        (
            quote::quote! { Option<rust_decimal::Decimal> },
            quote::quote! { value },
            quote::quote! { let Some(value) = self else { return Ok(#null) }; },
            quote::quote! { .map(Some) },
        )
    } else {
        (
            quote::quote! { rust_decimal::Decimal },
            quote::quote! { self },
            TokenStream::new(),
            TokenStream::new(),
        )
    };
    // A constant exponent is not on the wire, so the mantissa must be
    // rescaled to it: value = m × 10^-scale = M × 10^exponent. Exact or an
    // error, never rounded. scale == -exponent (the usual case) is a no-op.
    // Kept inline: moving the rescale out of line measured slower.
    // An optional mantissa is an `Option` argument of the composite constructor.
    // A value that is its null would read back as absent, so it is refused.
    let (zero_arg, mantissa_arg, refuse_null) = if mantissa_is_optional {
        let is_null =
            super::runtime::composite_member_null_check(PrimitiveType::Int64, mantissa_null);
        (
            quote::quote! { Some(0) },
            quote::quote! { Some(mantissa) },
            quote::quote! {
                let val = mantissa;
                if #is_null {
                    sbe_rt::cold();
                    return Err("the price is the null value of its mantissa");
                }
            },
        )
    } else {
        (
            quote::quote! { 0 },
            quote::quote! { mantissa },
            TokenStream::new(),
        )
    };
    let to_sbe_body: proc_macro2::TokenStream = if exponent_is_constant {
        quote::quote! {
            let shift = -(#value.scale() as i32) - i32::from(#dec_ident::new(#zero_arg).exponent());
            let mantissa = #value.mantissa();
            let mantissa = if shift == 0 {
                mantissa
            } else if shift > 0 {
                10i128.checked_pow(shift as u32)
                    .and_then(|pow| mantissa.checked_mul(pow))
                    .ok_or("Decimal mantissa overflow")?
            } else {
                let pow = 10i128.checked_pow(shift.unsigned_abs())
                    .ok_or("Decimal exponent overflow")?;
                if mantissa % pow != 0 {
                    sbe_rt::cold();
                    return Err("Decimal has more digits than the constant exponent allows");
                }
                mantissa / pow
            };
            let mantissa: i64 = mantissa
                .try_into()
                .map_err(|_| "Decimal mantissa overflow i64")?;
            #refuse_null
            Ok(#dec_ident::new(#mantissa_arg))
        }
    } else {
        quote::quote! {
            let mantissa: i64 = #value.mantissa()
                .try_into()
                .map_err(|_| "Decimal mantissa overflow i64")?;
            #refuse_null
            Ok(#dec_ident::new(#mantissa_arg, -(#value.scale() as i8)))
        }
    };
    // A mantissa with presence="optional" (and a schema nullValue) has a
    // genuine null image: `mantissa()` decodes it as `Option<i64>`. The
    // wire null sentinel is not a valid Decimal, so it is a typed error
    // rather than a huge, wrong number. An `Option` has room for it.
    let mantissa_expr: proc_macro2::TokenStream = if as_option {
        quote::quote! {
            match wire.mantissa() {
                Some(mantissa) => mantissa as i128,
                None => return Ok(None),
            }
        }
    } else if mantissa_is_optional {
        quote::quote! { wire.mantissa().ok_or("null Decimal mantissa")? as i128 }
    } else {
        quote::quote! { wire.mantissa() as i128 }
    };
    quote::quote! {
        impl TryFromSbe<#dec_ident> for #rust_type {
            type Error = &'static str;
            #[inline]
            fn try_from_sbe(wire: #dec_ident) -> Result<Self, Self::Error> {
                let mantissa = #mantissa_expr;
                let exponent = wire.exponent() as i32;
                // SBE Decimal: negative exponent = fractional places (e.g.
                // -2 → scale 2). Positive exponent = magnitude (mantissa ×
                // 10^exp). rust_decimal scale must be a positive u32 ≤ 28.
                let (mantissa, scale) = if exponent < 0 {
                    let scale = exponent.unsigned_abs();
                    (mantissa, scale)
                } else {
                    let pow = 10i128.checked_pow(exponent as u32)
                        .ok_or("Decimal exponent overflow")?;
                    let scaled = mantissa.checked_mul(pow)
                        .ok_or("Decimal mantissa overflow")?;
                    (scaled, 0)
                };
                rust_decimal::Decimal::try_from_i128_with_scale(mantissa, scale)
                    .map_err(|_| "Decimal overflow")
                    #read_some
            }
        }
        impl TryToSbe<#dec_ident> for #rust_type {
            type Error = &'static str;
            #[inline]
            fn try_to_sbe(&self) -> Result<#dec_ident, Self::Error> {
                #write_none
                #to_sbe_body
            }
        }
    }
}

/// `impl TryFromSbe<wire> for jiff::Timestamp` / `TryToSbe`: ticks of
/// `ns_per_tick` nanoseconds (one, if `None`) since the Unix epoch in a `u64`
/// or an `i64`. The generated impl counts nanoseconds and the accessors around
/// it rescale; the one to paste gets the raw value.
fn jiff_impl_tokens(wire: PrimitiveType, ns_per_tick: Option<u32>) -> proc_macro2::TokenStream {
    let (wire_ty, out_of_wire) = if wire == PrimitiveType::Int64 {
        (quote::quote!(i64), "timestamp out of i64 range")
    } else {
        (quote::quote!(u64), "timestamp out of u64 range")
    };
    let decode = match ns_per_tick {
        Some(ns) => {
            let ns = proc_macro2::Literal::u32_unsuffixed(ns);
            quote::quote! {
                jiff::Timestamp::from_nanosecond(i128::from(wire) * #ns)
                    .map_err(|_| "timestamp out of range for Timestamp")
            }
        }
        None if wire == PrimitiveType::Int64 => quote::quote! {
            jiff::Timestamp::from_nanosecond(i128::from(wire))
                .map_err(|_| "timestamp out of range for Timestamp")
        },
        None => quote::quote! {
            let secs = (wire / 1_000_000_000) as i64;
            let nsec = (wire % 1_000_000_000) as i32;
            jiff::Timestamp::new(secs, nsec)
                .map_err(|_| "timestamp out of range for Timestamp")
        },
    };
    let encode = if let Some(ns) = ns_per_tick {
        let ns = proc_macro2::Literal::u32_unsuffixed(ns);
        quote::quote! {
            let nanos = self.as_nanosecond();
            if nanos % #ns != 0 {
                return Err("timestamp is finer than the field's timeUnit");
            }
            #wire_ty::try_from(nanos / #ns)
        }
    } else {
        quote::quote! { #wire_ty::try_from(self.as_nanosecond()) }
    };
    quote::quote! {
        impl TryFromSbe<#wire_ty> for jiff::Timestamp {
            type Error = &'static str;
            #[inline]
            fn try_from_sbe(wire: #wire_ty) -> Result<Self, Self::Error> {
                #decode
            }
        }
        impl TryToSbe<#wire_ty> for jiff::Timestamp {
            type Error = &'static str;
            #[inline]
            fn try_to_sbe(&self) -> Result<#wire_ty, Self::Error> {
                #encode.map_err(|_| #out_of_wire)
            }
        }
    }
}

/// Pretty-print a token stream of one or more items as standalone Rust
/// source, for embedding in a doc comment. Falls back to the raw
/// (unformatted) token text if it fails to parse as a file: still correct
/// Rust, only unformatted, and not worth failing codegen over.
fn pretty_print(ts: &proc_macro2::TokenStream) -> String {
    syn::parse_str::<syn::File>(&ts.to_string())
        .map(|file| prettyplease::unparse(&file))
        .unwrap_or_else(|_| ts.to_string())
}

/// An application type ergo-sbe writes conversions for. Its path, the fields it
/// serves and its conversions are described here and nowhere else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BuiltInType {
    Bool,
    Decimal,
    OptionalDecimal,
    Timestamp,
}

impl BuiltInType {
    const ALL: [Self; 4] = [
        Self::Bool,
        Self::Decimal,
        Self::OptionalDecimal,
        Self::Timestamp,
    ];

    pub(crate) const fn path(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Decimal => "rust_decimal::Decimal",
            Self::OptionalDecimal => "Option<rust_decimal::Decimal>",
            Self::Timestamp => "jiff::Timestamp",
        }
    }

    /// The built-in type `rust_type` names. A leading `::` names the same one,
    /// also inside the `Option`: generated code cannot shadow a crate.
    pub(crate) fn from_path(rust_type: &str) -> Option<Self> {
        let path = rust_type.replacen("Option<::", "Option<", 1);
        let path = path.strip_prefix("::").unwrap_or(&path);
        Self::ALL.into_iter().find(|ty| ty.path() == path)
    }

    /// What this type converts, for an error message.
    const fn serves(self) -> &'static str {
        match self {
            Self::Bool => "an enum whose value 0 means false and value 1 means true",
            Self::Decimal => "a composite of an `int64` mantissa and an `int8` exponent",
            Self::OptionalDecimal => {
                "a composite of an optional `int64` mantissa and an `int8` exponent"
            }
            Self::Timestamp => "a `uint64` or `int64` field with `semanticType=\"UTCTimestamp\"`",
        }
    }

    /// Whether `field` says it holds this type. The shape of an enum or a
    /// composite does; an integer needs its `semanticType` to be a time.
    fn is_marked(self, field: &MessageField) -> bool {
        self != Self::Timestamp || field.semantic_type.as_deref() == Some("UTCTimestamp")
    }

    /// Whether mapping one field brings the conversion of its enum or composite.
    /// For `bool` and `Decimal` only a mapping by the type's name does:
    /// applications map fields to them with impls of their own.
    fn comes_with_a_field(self) -> bool {
        self == Self::OptionalDecimal
    }

    /// This type's `TryFromSbe` / `TryToSbe` for `wire`, a type `schema` declares or
    /// a scalar, or `None` when it has no conversion for it.
    fn implement(self, wire: &WireType, schema: &SchemaElements) -> Option<TokenStream> {
        match (self, wire) {
            (Self::Bool, WireType::Named(name)) => {
                schema.bool_enum(name)?;
                Some(bool_impl_tokens(&type_ident(name)))
            }
            (Self::Decimal | Self::OptionalDecimal, WireType::Named(name)) => {
                let composite = schema.composites.iter().find(|c| c[0].name == *name)?;
                let shape = DecimalShape::of(composite)?;
                let as_option = self == Self::OptionalDecimal;
                (!as_option || shape.mantissa_is_optional)
                    .then(|| decimal_impl_tokens(&type_ident(name), shape, as_option))
            }
            (
                Self::Timestamp,
                WireType::Scalar(prim @ (PrimitiveType::UInt64 | PrimitiveType::Int64)),
            ) => Some(jiff_impl_tokens(*prim, None)),
            _ => None,
        }
    }

    /// Refuse `field`, mapped to this type with `with_domain_type`, when this type
    /// has no conversion for it. The error says what to do instead.
    pub(crate) fn check(self, field: &MessageField, schema: &SchemaElements) -> Result<(), String> {
        let converts =
            WireType::of(field).is_some_and(|wire| self.implement(&wire, schema).is_some());
        let path = self.path();
        if converts && self.is_marked(field) {
            return match ns_per_tick(field) {
                Err(unit) if self == Self::Timestamp => Err(format!(
                    "field `{}` has the `timeUnit` `{unit}`, and `{path}` knows only `second`, \
                     `millisecond`, `microsecond` or `nanosecond`: write one of these in the \
                     schema, or map the field to a type of your own and write that type's impls",
                    field.path
                )),
                _ => Ok(()),
            };
        }
        // Your own impl for a wire type the built-in converts could clash with it.
        let way_out = if converts {
            "add the semanticType in the schema".to_owned()
        } else {
            // Beside it, a mapping left with no field is refused too.
            format!(
                "use `with_manual_domain_type(field_path(\"{}\"), \"{path}\")`, in place of this \
                 mapping unless it has other fields, and write its `TryFromSbe` / `TryToSbe`",
                field.path
            )
        };
        Err(format!(
            "field `{}` is a `{}`, and `{path}` has a built-in conversion only for {}: {way_out}, \
             or map the field to a type of your own and write that type's impls",
            field.path,
            field.field_type.rust_type_name(),
            self.serves()
        ))
    }
}

/// What a conversion reads and writes: a type the schema names, or a scalar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WireType {
    Named(String),
    Scalar(PrimitiveType),
}

impl WireType {
    /// `None` for a fixed array: no built-in type converts one.
    fn of(field: &MessageField) -> Option<Self> {
        match &field.field_type {
            FieldType::Composite { name, .. }
            | FieldType::Enum { name, .. }
            | FieldType::Set { name, .. } => Some(Self::Named(name.clone())),
            FieldType::Primitive(prim, None) => Some(Self::Scalar(*prim)),
            FieldType::Primitive(_, Some(_)) => None,
        }
    }
}

/// The schema's spelling of a named type, the Rust name of a scalar.
impl core::fmt::Display for WireType {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Named(name) => name,
            Self::Scalar(prim) => rust_type(*prim),
        })
    }
}

/// One conversion a generated module holds: the `TryFromSbe` / `TryToSbe` pair
/// between a built-in type and a wire type.
#[derive(Clone, Debug)]
pub(crate) struct BuiltInImpl {
    pub(crate) ty: BuiltInType,
    pub(crate) wire: WireType,
    pub(crate) tokens: TokenStream,
}

/// The built-in conversions that the `asked` selectors of `domain_types` bring
/// to the module of `schema`: those of the types mapped by name, and those of the
/// fields mapped in any schema of `scope` that are scalars or
/// [`BuiltInType::comes_with_a_field`].
pub(crate) fn built_in_impls(
    schema: &SchemaElements,
    scope: &[&SchemaElements],
    domain_types: &[(ConversionSelector, String)],
    asked: impl Fn(&ConversionSelector) -> bool,
) -> Vec<BuiltInImpl> {
    let fields = super::selector_fields(scope);
    let mut impls: Vec<BuiltInImpl> = Vec::new();
    for ty in BuiltInType::ALL {
        let asks = |(sel, path): &(ConversionSelector, String)| {
            asked(sel) && BuiltInType::from_path(path) == Some(ty)
        };
        let named = domain_types
            .iter()
            .filter(|mapping| asks(mapping))
            .filter_map(|(sel, _)| match sel {
                ConversionSelector::NamedType(name) => Some(WireType::Named(name.clone())),
                _ => None,
            });
        let by_field = fields
            .iter()
            .filter(|f| ty.is_marked(f) && best_match(f, domain_types).is_some_and(asks))
            .filter_map(WireType::of)
            .filter(|wire| matches!(wire, WireType::Scalar(_)) || ty.comes_with_a_field());
        for wire in named.chain(by_field) {
            if impls.iter().any(|i| i.ty == ty && i.wire == wire) {
                continue;
            }
            if let Some(tokens) = ty.implement(&wire, schema) {
                impls.push(BuiltInImpl { ty, wire, tokens });
            }
        }
    }
    impls
}

/// The conversion in `impls` that serves `field`. `None` leaves the conversion,
/// and what a null means, to the caller's own impl.
pub(crate) fn built_in_for<'i>(
    field: &MessageField,
    domain_types: &[(ConversionSelector, String)],
    impls: &'i [BuiltInImpl],
) -> Option<&'i BuiltInImpl> {
    let ty = BuiltInType::from_path(find_domain_type(field, domain_types)?)?;
    let wire = WireType::of(field)?;
    impls.iter().find(|i| i.ty == ty && i.wire == wire)
}

/// A compile error for each type in `domain_types` that is `jiff::Timestamp` under
/// a path the generator does not know, such as a re-export. Its `fields` would
/// find the built-in conversion in `impls`, which reads nanoseconds, where the
/// generator emitted no `timeUnit` rescale and checked no `semanticType`. Two
/// impls of one trait conflict only when the two types are one, so a type of your
/// own passes.
pub(crate) fn jiff_alias_guards(
    fields: &[MessageField],
    impls: &[BuiltInImpl],
    domain_types: &[(ConversionSelector, String)],
) -> String {
    let timestamp = BuiltInType::Timestamp;
    let mut paths: Vec<&str> = fields
        .iter()
        .filter(|f| {
            WireType::of(f)
                .is_some_and(|wire| impls.iter().any(|i| i.ty == timestamp && i.wire == wire))
        })
        .filter(|f| ns_per_tick(f) != Ok(1) || !timestamp.is_marked(f))
        .filter_map(|f| find_domain_type(f, domain_types))
        .filter(|path| BuiltInType::from_path(path).is_none())
        .collect();
    paths.sort_unstable();
    paths.dedup();
    let guard = |path: &str| {
        let ty: syn::Type = syn::parse_str(path).expect("validated by validate_selectors");
        quote::quote! {
            const _: () = {
                #[allow(dead_code)]
                trait MapToJiffTimestampByItsOwnPath {}
                impl MapToJiffTimestampByItsOwnPath for jiff::Timestamp {}
                impl MapToJiffTimestampByItsOwnPath for #ty {}
            };
        }
        .to_string()
    };
    paths.into_iter().map(guard).collect()
}

fn type_ident(schema_name: &str) -> syn::Ident {
    syn::Ident::new(&to_pascal_case(schema_name), proc_macro2::Span::call_site())
}

/// A composite the `Decimal` conversion can read, and build with
/// `new(mantissa, exponent)`, or `new(mantissa)` when the exponent is constant.
#[derive(Clone, Copy)]
struct DecimalShape {
    exponent_is_constant: bool,
    mantissa_is_optional: bool,
    /// The mantissa's null, when it is optional.
    mantissa_null: Option<u64>,
}

impl DecimalShape {
    fn of(composite: &[crate::ir::Token]) -> Option<Self> {
        let members = crate::structured_ir::parse_composite_members(composite);
        let scalar = |name: &str| {
            members.iter().find_map(|m| match m.member_type {
                crate::structured_ir::MemberType::Primitive {
                    prim,
                    length: None,
                    presence,
                    null_value,
                    ..
                } if to_snake_case(&m.name) == name => Some((prim, presence, null_value)),
                _ => None,
            })
        };
        let (PrimitiveType::Int64, mantissa, mantissa_null) = scalar("mantissa")? else {
            return None;
        };
        let (exponent_type, exponent, _) = scalar("exponent")?;
        let arguments: Vec<String> = members
            .iter()
            .filter(|m| !is_constant_member(m))
            .map(|m| to_snake_case(&m.name))
            .collect();
        let fits = match exponent {
            // Not on the wire: only read, as an `i32`.
            Presence::Constant => {
                arguments == ["mantissa"]
                    && matches!(
                        exponent_type,
                        PrimitiveType::Int8
                            | PrimitiveType::UInt8
                            | PrimitiveType::Int16
                            | PrimitiveType::UInt16
                            | PrimitiveType::Int32
                    )
            }
            Presence::Required => {
                arguments == ["mantissa", "exponent"] && exponent_type == PrimitiveType::Int8
            }
            Presence::Optional => false,
        };
        fits.then_some(Self {
            exponent_is_constant: exponent == Presence::Constant,
            mantissa_is_optional: mantissa == Presence::Optional,
            mantissa_null,
        })
    }
}

/// The impl to paste for `f`, a field under `with_manual_domain_type` to a
/// built-in type, as Rust source for the doc comment on its accessor. It counts
/// in the field's own `timeUnit`, because a manual impl gets the raw value.
pub(crate) fn manual_impl_snippet(
    f: &MessageField,
    elements: &SchemaElements,
    domain_types: &[(ConversionSelector, String)],
    manual_impl_selectors: &[ConversionSelector],
) -> Option<String> {
    let (sel, path) = best_match(f, domain_types)?;
    let ty = BuiltInType::from_path(path)?;
    if !manual_impl_selectors.contains(sel) || !ty.is_marked(f) {
        return None;
    }
    let tokens = match (ty, WireType::of(f)?) {
        (
            BuiltInType::Timestamp,
            WireType::Scalar(prim @ (PrimitiveType::UInt64 | PrimitiveType::Int64)),
        ) => {
            let ns = ns_per_tick(f).ok()?;
            jiff_impl_tokens(prim, (ns != 1).then_some(ns))
        }
        (_, wire) => ty.implement(&wire, elements)?,
    };
    Some(pretty_print(&tokens))
}

// ── Generated application-type mappings ─────────────────────────────────
//
// `with_enum_mapping` / `with_composite_mapping`: `TryFromSbe` / `TryToSbe`
// impls written as an exhaustive `match` / struct literal, so the compiler
// checks both types against each other. Both use `sbe_rt::MappingError` and
// neither touches the wire layout: they sit on top of the generated enum's
// variants and the composite's getters and `new`.

fn mapping_error(option: &str, value: &str, reason: String) -> crate::GenerateError {
    crate::GenerateError::InvalidConfiguration {
        option: option.to_string(),
        value: value.to_string(),
        reason,
    }
}

/// The application type of a mapping: a plain path without generic
/// arguments, so it can name variants (`app::Side::Bid`) and build struct
/// literals (`app::Leg { .. }`).
fn mapping_path(rust_type: &str) -> Result<syn::Path, String> {
    let path: syn::Path = syn::parse_str(rust_type)
        .map_err(|e| format!("`{rust_type}` is not a valid Rust type path: {e}"))?;
    if path
        .segments
        .iter()
        .any(|segment| !segment.arguments.is_none())
    {
        return Err(format!(
            "`{rust_type}` is not a valid Rust type path: generic arguments are not supported"
        ));
    }
    Ok(path)
}

fn mapping_ident(name: &str) -> Result<syn::Ident, String> {
    syn::parse_str::<syn::Ident>(name).map_err(|_| format!("`{name}` is not a Rust identifier"))
}

/// `(schema name, generated variant)` for every declared variant, in schema
/// order. `NullVal` is not among them: it is never mapped.
fn enum_variants(tokens: &[crate::ir::Token]) -> Vec<(String, String)> {
    tokens
        .iter()
        .filter(|t| t.signal == crate::ir::Signal::Encoding && t.encoding.constant_value.is_some())
        .map(|t| (t.name.clone(), to_pascal_case(&t.name)))
        .collect()
}

/// Application variant for each schema variant, renames applied. A rename
/// may name the variant by its schema or its generated name; the last one
/// given for it wins, whichever spelling it used.
fn enum_targets(
    tokens: &[crate::ir::Token],
    mapping: &crate::EnumMapping,
) -> Vec<(String, String, String)> {
    enum_variants(tokens)
        .into_iter()
        .map(|(schema, generated)| {
            let target = mapping
                .renames
                .iter()
                .rev()
                .find(|(from, _)| *from == schema || *from == generated)
                .map_or_else(|| generated.clone(), |(_, to)| to.clone());
            (schema, generated, target)
        })
        .collect()
}

/// Struct field for each non-constant member, renames applied (the last
/// one given for a member wins, by schema or snake-case name):
/// `(member, field)`.
fn composite_targets(
    members: &[crate::structured_ir::CompositeMember],
    mapping: &crate::CompositeMapping,
) -> Vec<(String, String)> {
    members
        .iter()
        .filter(|m| !is_constant_member(m))
        .map(|m| {
            let snake = to_snake_case(&m.name);
            let field = mapping
                .renames
                .iter()
                .rev()
                .find(|(from, _)| *from == m.name || *from == snake)
                .map_or(snake, |(_, to)| to.clone());
            (m.name.clone(), field)
        })
        .collect()
}

const fn is_constant_member(m: &crate::structured_ir::CompositeMember) -> bool {
    matches!(
        m.member_type,
        crate::structured_ir::MemberType::Primitive {
            presence: crate::ir::Presence::Constant,
            ..
        }
    )
}

/// Reject the first `(name, target)` pair whose target repeats an earlier
/// one's.
fn unique_targets<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>) -> Result<(), String> {
    let mut seen: Vec<(&str, &str)> = Vec::new();
    for (name, target) in pairs {
        if let Some((first, _)) = seen.iter().find(|(_, t)| *t == target) {
            return Err(format!("`{first}` and `{name}` both map to `{target}`"));
        }
        seen.push((name, target));
    }
    Ok(())
}

/// The first `presence="optional"` field of enum `enum_name` in any message
/// or group, as `Message.group.field` in schema names.
fn optional_field_of_enum(elements: &SchemaElements, enum_name: &str) -> Option<String> {
    fn search(
        path: &str,
        fields: &[crate::structured_ir::MessageField],
        groups: &[crate::structured_ir::MessageGroup],
        enum_name: &str,
    ) -> Option<String> {
        fields
            .iter()
            .find(|f| {
                f.presence == crate::ir::Presence::Optional
                    && matches!(&f.field_type,
                        crate::structured_ir::FieldType::Enum { name, .. } if name == enum_name)
            })
            .map(|f| format!("{path}.{}", f.name))
            .or_else(|| {
                groups.iter().find_map(|g| {
                    search(
                        &format!("{path}.{}", g.name),
                        &g.fields,
                        &g.groups,
                        enum_name,
                    )
                })
            })
    }
    elements.messages.iter().find_map(|tokens| {
        let msg = crate::structured_ir::parse_message_structure(tokens, elements);
        search(&msg.name, &msg.fields, &msg.groups, enum_name)
    })
}

/// Check every configured mapping against the schemas it will be generated
/// for (the union, for multi-schema generation) before any code is emitted.
pub(crate) fn validate_type_mappings(
    config: &crate::GenerationConfig,
    schemas: &[&SchemaElements],
) -> Result<(), crate::GenerateError> {
    let domain_type_of = |name: &str| {
        let selector = crate::ConversionSelector::named_type(name);
        config
            .domain_types
            .iter()
            .find(|(s, _)| *s == selector)
            .map(|(_, ty)| ty.as_str())
    };
    let check_target = |kind: &str, name: &str, rust_type: &str| -> Result<(), String> {
        mapping_path(rust_type)?;
        // A mapping onto one would emit a second, conflicting impl.
        if BuiltInType::from_path(rust_type).is_some() {
            return Err(format!(
                "`{rust_type}` has a built-in conversion and is not an application {kind}; \
                 use with_domain_type for it"
            ));
        }
        match domain_type_of(name) {
            Some(ty) if ty == rust_type => Ok(()),
            Some(ty) => Err(format!(
                "`{name}` is mapped to `{rust_type}` but its domain type is `{ty}`; \
                 a later with_domain_type replaced the mapping's"
            )),
            None => Err(format!("`{name}` has no domain type for its mapping")),
        }
    };

    for mapping in &config.enum_mappings {
        let name = mapping.sbe_enum.as_str();
        let fail = |reason: String| mapping_error("enum_mapping", name, reason);
        let tokens = schemas
            .iter()
            .find_map(|e| e.enums.iter().find(|t| t[0].name == name))
            .ok_or_else(|| fail(format!("no enum named `{name}` in the schema")))?;
        check_target("enum", name, &mapping.rust_type).map_err(fail)?;
        let variants = enum_variants(tokens);
        for (from, to) in &mapping.renames {
            if !variants.iter().any(|(s, g)| s == from || g == from) {
                let known: Vec<&str> = variants.iter().map(|(s, _)| s.as_str()).collect();
                return Err(fail(format!(
                    "`{name}` has no variant `{from}` (variants: {})",
                    known.join(", ")
                )));
            }
            mapping_ident(to).map_err(fail)?;
        }
        let targets = enum_targets(tokens, mapping);
        unique_targets(targets.iter().map(|(s, _, t)| (s.as_str(), t.as_str()))).map_err(fail)?;
        if !super::conversion_helpers::enum_uses_null_as_option(
            name,
            &config.null_as_option,
            config.all_enums_as_option,
        ) {
            if let Some(field) = schemas
                .iter()
                .find_map(|elements| optional_field_of_enum(elements, name))
            {
                return Err(fail(format!(
                    "`{field}` is optional, so its `NullVal` means absent, which `{name}` \
                     has no application variant for; add \
                     with_null_as_option(ConversionSelector::named_type(\"{name}\")) to \
                     decode it as None"
                )));
            }
        }
    }

    for mapping in &config.composite_mappings {
        let name = mapping.composite.as_str();
        let fail = |reason: String| mapping_error("composite_mapping", name, reason);
        let tokens = schemas
            .iter()
            .find_map(|e| e.composites.iter().find(|t| t[0].name == name))
            .ok_or_else(|| fail(format!("no composite named `{name}` in the schema")))?;
        check_target("struct", name, &mapping.rust_type).map_err(fail)?;
        let members = crate::structured_ir::parse_composite_members(tokens);
        for (from, to) in &mapping.renames {
            let member = members
                .iter()
                .find(|m| m.name == *from || to_snake_case(&m.name) == *from)
                .ok_or_else(|| {
                    let known: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
                    fail(format!(
                        "`{name}` has no member `{from}` (members: {})",
                        known.join(", ")
                    ))
                })?;
            if is_constant_member(member) {
                return Err(fail(format!(
                    "`{from}` is constant and has no field: it is not on the wire"
                )));
            }
            mapping_ident(to).map_err(fail)?;
        }
        let targets = composite_targets(&members, mapping);
        unique_targets(targets.iter().map(|(m, f)| (m.as_str(), f.as_str()))).map_err(fail)?;
    }
    Ok(())
}

/// `TryFromSbe` / `TryToSbe` between a generated enum and its mapped
/// application enum: an exhaustive `match` each way. `NullVal`, which is
/// also what the decoder makes of an undeclared discriminant, is `NullEnum`.
pub(crate) fn enum_mapping_impl_tokens(
    tokens: &[crate::ir::Token],
    mapping: &crate::EnumMapping,
) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let wire_name = to_pascal_case(&tokens[0].name);
    let wire = syn::Ident::new(&wire_name, span);
    let app = mapping_path(&mapping.rust_type).expect("validated by validate_type_mappings");
    let mut from_arms = proc_macro2::TokenStream::new();
    let mut to_arms = proc_macro2::TokenStream::new();
    for (_, generated, target) in enum_targets(tokens, mapping) {
        let wire_variant = syn::Ident::new(&generated, span);
        let app_variant = mapping_ident(&target).expect("validated by validate_type_mappings");
        from_arms.extend(quote::quote! { #wire::#wire_variant => Ok(#app::#app_variant), });
        to_arms.extend(quote::quote! { #app::#app_variant => #wire::#wire_variant, });
    }
    let wire_lit = syn::LitStr::new(&wire_name, span);
    quote::quote! {
        impl TryFromSbe<#wire> for #app {
            type Error = sbe_rt::MappingError;
            #[inline]
            fn try_from_sbe(wire: #wire) -> Result<Self, Self::Error> {
                match wire {
                    #from_arms
                    #wire::NullVal => Err(sbe_rt::MappingError::NullEnum { enum_name: #wire_lit }),
                }
            }
        }
        impl TryToSbe<#wire> for #app {
            type Error = sbe_rt::MappingError;
            #[inline]
            fn try_to_sbe(&self) -> Result<#wire, Self::Error> {
                Ok(match self {
                    #to_arms
                })
            }
        }
    }
}

/// `TryFromSbe` / `TryToSbe` between a generated composite and its mapped
/// application struct: a struct literal from the getters, and the
/// composite's `new` from the fields. Constant members have no field;
/// optional scalars are `Option`, and `Some(null value)` is refused rather
/// than written; members of a mapped enum or composite go through that
/// mapping.
pub(crate) fn composite_mapping_impl_tokens(
    tokens: &[crate::ir::Token],
    mapping: &crate::CompositeMapping,
    enum_mappings: &[crate::EnumMapping],
    composite_mappings: &[crate::CompositeMapping],
) -> proc_macro2::TokenStream {
    use crate::structured_ir::MemberType;
    let span = proc_macro2::Span::call_site();
    let wire_name = to_pascal_case(&tokens[0].name);
    let wire = syn::Ident::new(&wire_name, span);
    let wire_lit = syn::LitStr::new(&wire_name, span);
    let app = mapping_path(&mapping.rust_type).expect("validated by validate_type_mappings");
    let members = crate::structured_ir::parse_composite_members(tokens);
    let targets = composite_targets(&members, mapping);
    // Application path of a nested enum / composite that has its own mapping.
    let mapped = |name: &str, is_enum: bool| -> Option<syn::Path> {
        let rust_type = if is_enum {
            enum_mappings
                .iter()
                .find(|m| m.sbe_enum == name)
                .map(|m| m.rust_type.as_str())
        } else {
            composite_mappings
                .iter()
                .find(|m| m.composite == name)
                .map(|m| m.rust_type.as_str())
        }?;
        mapping_path(rust_type).ok()
    };

    let mut fields = proc_macro2::TokenStream::new();
    let mut args = proc_macro2::TokenStream::new();
    for member in members.iter().filter(|m| !is_constant_member(m)) {
        let Some((_, field)) = targets.iter().find(|(name, _)| *name == member.name) else {
            continue;
        };
        let field = mapping_ident(field).expect("validated by validate_type_mappings");
        let getter = syn::Ident::new(&to_snake_case(&member.name), span);
        let nested = match &member.member_type {
            MemberType::Enum { name, .. } => mapped(name, true).map(|path| (name, path)),
            MemberType::Composite { name, .. } => mapped(name, false).map(|path| (name, path)),
            MemberType::Primitive { .. } | MemberType::Set { .. } => None,
        };
        if let Some((name, path)) = nested {
            let nested_wire = syn::Ident::new(&to_pascal_case(name), span);
            fields.extend(quote::quote! {
                #field: <#path as TryFromSbe<#nested_wire>>::try_from_sbe(wire.#getter())?,
            });
            args.extend(quote::quote! {
                <#path as TryToSbe<#nested_wire>>::try_to_sbe(&self.#field)?,
            });
            continue;
        }
        fields.extend(quote::quote! { #field: wire.#getter(), });
        match &member.member_type {
            MemberType::Primitive {
                prim,
                length: None,
                presence: crate::ir::Presence::Optional,
                null_value,
                ..
            } => {
                let is_null = super::runtime::composite_member_null_check(*prim, *null_value);
                let member_lit = syn::LitStr::new(&member.name, span);
                // `None` is the composite constructor's own null; a `Some` that
                // equals the null value would read back as `None`, so it is refused.
                args.extend(quote::quote! {
                    match self.#field {
                        None => None,
                        Some(val) => {
                            if #is_null {
                                sbe_rt::cold();
                                return Err(sbe_rt::MappingError::SomeNullValue {
                                    composite: #wire_lit,
                                    member: #member_lit,
                                });
                            }
                            Some(val)
                        }
                    },
                });
            }
            _ => args.extend(quote::quote! { self.#field, }),
        }
    }
    quote::quote! {
        impl TryFromSbe<#wire> for #app {
            type Error = sbe_rt::MappingError;
            #[inline]
            fn try_from_sbe(wire: #wire) -> Result<Self, Self::Error> {
                Ok(#app { #fields })
            }
        }
        impl TryToSbe<#wire> for #app {
            type Error = sbe_rt::MappingError;
            #[inline]
            fn try_to_sbe(&self) -> Result<#wire, Self::Error> {
                Ok(#wire::new(#args))
            }
        }
    }
}
