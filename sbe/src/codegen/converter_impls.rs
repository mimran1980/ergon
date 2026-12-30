//! `*_as` / `*_from` / domain-type conversion method codegen for message
//! decoders and encoders (including nested group entries).

use super::conversion_helpers::{
    DECODER_RESERVED, ENCODER_RESERVED, constant_converts, domain_accessor_ident,
    field_has_conversion_free, find_domain_type,
};
use super::conversion_traits::{
    BuiltInImpl, BuiltInType, WireType, built_in_for, manual_impl_snippet,
};
use super::runtime::{
    append_getters, encodable_at, encode_version_cap, to_pascal_case, to_snake_case,
    with_member_encode_cap,
};
use crate::ir::PrimitiveType;
use crate::structured_ir::{
    FieldType, MessageField, MessageGroup, MessageStructure, SchemaElements, rust_type,
};

/// Nanoseconds per wire tick, one without a `timeUnit`. That is free text in a
/// schema, so an unknown spelling is an `Err` that holds it.
pub(super) fn ns_per_tick(f: &MessageField) -> Result<u32, &str> {
    match f.time_unit.as_deref() {
        Some("second") => Ok(1_000_000_000),
        Some("millisecond") => Ok(1_000_000),
        Some("microsecond") => Ok(1_000),
        Some("nanosecond") | None => Ok(1),
        Some(unknown) => Err(unknown),
    }
}

/// [`ns_per_tick`], as a literal of the wire type, of a field the
/// built-in jiff conversion serves ([`built_in_for`]) whose `timeUnit` is
/// coarser than the nanoseconds that conversion works in. `None` passes the
/// wire value through unchanged: every other field, a manual impl included, gets
/// its own unit. Shared by the message-level and group-entry paths so the rescale
/// decision cannot drift between them.
fn jiff_ns_per_tick(
    f: &MessageField,
    built_in: Option<&BuiltInImpl>,
) -> Option<proc_macro2::Literal> {
    let wire = built_in
        .filter(|b| b.ty == BuiltInType::Timestamp)
        .map(|b| &b.wire)?;
    let ns = ns_per_tick(f).ok().filter(|ns| *ns != 1)?;
    Some(if *wire == WireType::Scalar(PrimitiveType::Int64) {
        proc_macro2::Literal::i64_suffixed(ns.into())
    } else {
        proc_macro2::Literal::u64_suffixed(ns.into())
    })
}

/// The token pieces of a domain accessor pair around `TryFromSbe` /
/// `TryToSbe`: for a rescaled timestamp, wire → nanoseconds before decoding,
/// and nanoseconds → wire (exactly, or an error) after encoding. Without a
/// rescale the pieces reproduce the plain accessors token for token.
struct DomainBodies {
    /// Body of the non-`Option` decoder accessor.
    decode: proc_macro2::TokenStream,
    /// Expression for the `Some(wire)` arm of the `Option` decoder accessor.
    decode_some: proc_macro2::TokenStream,
    /// Statements between `try_to_sbe` and the wire setter.
    encode_rescale: proc_macro2::TokenStream,
}

fn domain_bodies(
    dt_ty: &syn::Type,
    wire_ty: &syn::Type,
    raw_decoder_getter: &syn::Ident,
    ns_per_tick: Option<proc_macro2::Literal>,
) -> DomainBodies {
    let convert = quote::quote! { <#dt_ty as TryFromSbe<#wire_ty>>::try_from_sbe };
    let Some(ns) = ns_per_tick else {
        return DomainBodies {
            decode: quote::quote! { #convert(self.#raw_decoder_getter()) },
            decode_some: quote::quote! { #convert(wire).map(Some) },
            encode_rescale: proc_macro2::TokenStream::new(),
        };
    };
    let to_ns = quote::quote! {
        let wire = wire
            .checked_mul(#ns)
            .ok_or("timestamp out of range in nanoseconds")?;
    };
    DomainBodies {
        decode: quote::quote! {
            let wire = self.#raw_decoder_getter();
            #to_ns
            #convert(wire)
        },
        decode_some: quote::quote! {{
            #to_ns
            #convert(wire).map(Some)
        }},
        encode_rescale: quote::quote! {
            if wire % #ns != 0 {
                sbe_rt::cold();
                return Err("timestamp is more precise than the field's timeUnit");
            }
            let wire = wire / #ns;
        },
    }
}

/// A domain accessor is `Option`-wrapped exactly when the raw accessor it
/// delegates to is: a field gated by `sinceVersion` returns `Option` (absent
/// before its version), and a primitive/enum with `presence="optional"`
/// null-maps to `Option`. A composite with `presence="optional"` does not:
/// there is no null image for a composite, so the raw `_value()` accessor
/// stays plain and wrapping it here would produce a type mismatch
/// (`Some`/`None` on a non-`Option`). Shared by the message-level and
/// group-entry codegen paths so the rule can't drift between them.
pub(crate) fn is_optional_domain_field(
    f: &MessageField,
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> bool {
    match &f.field_type {
        // A fixed array accessor is never `Option`: when the field predates the
        // acting version it returns nulls (`absent_array`), not `None`.
        FieldType::Primitive(_, Some(_)) => false,
        // A scalar primitive null-maps to `Option` when declared optional.
        FieldType::Primitive(_, None) => {
            f.since_version > 0 || f.presence == crate::ir::Presence::Optional
        }
        // An enum carries absence in band: an optional enum has a
        // `NullVal` variant, so its accessor stays plain unless
        // `null_as_option` maps that variant to `None`.
        FieldType::Enum { name, .. } => {
            f.since_version > 0
                || super::conversion_helpers::enum_uses_null_as_option(
                    name,
                    null_as_option,
                    all_enums_as_option,
                )
        }
        // A composite has no null image; a set has no null variant.
        FieldType::Composite { .. } | FieldType::Set { .. } => f.since_version > 0,
    }
}

/// The arm of an optional `sinceVersion` getter that reads the null of an enum
/// mapped to the generated `bool` as `None`, as `versioned_bool_body` does. A
/// hand-written conversion gets the null and decides. The raw value tells the
/// null from an undeclared one, which the enum getter folds into `NullVal` and
/// the conversion refuses.
fn bool_null_arm(f: &MessageField, built_in: Option<&BuiltInImpl>) -> proc_macro2::TokenStream {
    let FieldType::Enum { name, .. } = &f.field_type else {
        return proc_macro2::TokenStream::new();
    };
    if built_in.is_none_or(|b| b.ty != BuiltInType::Bool)
        || f.presence != crate::ir::Presence::Optional
        || f.since_version == 0
    {
        return proc_macro2::TokenStream::new();
    }
    let span = proc_macro2::Span::call_site();
    let enum_ident = syn::Ident::new(&to_pascal_case(name), span);
    let raw_getter = syn::Ident::new(&format!("raw_{}", to_snake_case(&f.name)), span);
    quote::quote! {
        Some(#enum_ident::NullVal) if self.#raw_getter() == Some(#enum_ident::NullVal.raw()) => Ok(None),
    }
}

/// A generated named type (composite/enum/set) as a `syn::Type`.
fn pascal_type(name: &str, span: proc_macro2::Span) -> syn::Type {
    let ident = syn::Ident::new(&to_pascal_case(name), span);
    syn::parse_quote!(#ident)
}

/// The wire type a converter converts from/to. A fixed array field's wire type
/// is `[T; N]`, not the element type; converters generated against `T` for an
/// array field would not compile.
fn primitive_wire_type(rust_name: &str, length: Option<usize>) -> syn::Type {
    let elem = syn::Ident::new(rust_name, proc_macro2::Span::call_site());
    match length {
        Some(n) => {
            let n = syn::LitInt::new(&n.to_string(), proc_macro2::Span::call_site());
            syn::parse_quote!([#elem; #n])
        }
        None => syn::parse_quote!(#elem),
    }
}

/// Generate `*_as`/`*_from` conversion methods for fields matching the
/// configured conversion selectors. Also emits raw `*_wire` aliases if the
/// field would otherwise shadow them.
pub(crate) fn generate_converter_impls(
    msg: &MessageStructure,
    elements: &SchemaElements,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    manual_impl_selectors: &[crate::ConversionSelector],
    built_ins: &[BuiltInImpl],
    _multi_message: bool,
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> String {
    let span = proc_macro2::Span::call_site();
    let msg_name = to_pascal_case(&msg.name);
    let decoder_ident = syn::Ident::new(&format!("{msg_name}Decoder"), span);
    let encoder_ident = syn::Ident::new(&format!("{msg_name}Encoder"), span);

    let mut decoder_methods = proc_macro2::TokenStream::new();
    let mut encoder_methods = proc_macro2::TokenStream::new();

    for f in &msg.fields {
        // A constant field has no wire storage and no setter, and it is
        // excluded from the DTO, so it gets only the decoder side: the same
        // domain getter (or `*_as`) a non-constant field has, converting what
        // its constant `*_wire` getter returns.
        let is_constant = f.presence == crate::ir::Presence::Constant;
        if is_constant && !constant_converts(f) {
            continue;
        }
        let has_setter = !is_constant && encodable_at(f.since_version);
        let wire_type_ident: syn::Type = match &f.field_type {
            FieldType::Composite { name, .. }
            | FieldType::Enum { name, .. }
            | FieldType::Set { name, .. } => pascal_type(name, span),
            FieldType::Primitive(pt, length) => primitive_wire_type(rust_type(*pt), *length),
        };
        let has_conversion = field_has_conversion_free(f, conversions);
        if !has_conversion {
            continue;
        }

        let earlier = std::mem::take(&mut decoder_methods);
        let field_snake = to_snake_case(&f.name);
        let domain_type_path = find_domain_type(f, domain_types);

        // Determine which raw accessor to call. Composites have _value()
        // for the owned wire value; everything else uses the _wire getter.
        let raw_decoder_getter = if matches!(f.field_type, FieldType::Composite { .. }) {
            syn::Ident::new(&format!("{field_snake}_value"), span)
        } else {
            syn::Ident::new(&format!("{field_snake}_wire"), span)
        };
        let wire_setter = syn::Ident::new(&format!("{field_snake}_wire"), span);

        if let Some(dt) = domain_type_path {
            let dt_ty: syn::Type =
                syn::parse_str(dt).unwrap_or_else(|_| panic!("invalid domain type path: {dt}"));
            // The domain accessors take the plain field name; the raw ones moved
            // to `*_wire`. Getter and setter resolve against their own type's
            // reserved list, exactly as raw accessors do.
            let get_ident = domain_accessor_ident(&field_snake, DECODER_RESERVED);
            let set_ident = domain_accessor_ident(&field_snake, ENCODER_RESERVED);
            let is_optional =
                !is_constant && is_optional_domain_field(f, null_as_option, all_enums_as_option);
            // `with_manual_domain_type` doc comment: a ready-to-paste starting point,
            // shown on both the decoder and encoder accessor (IDE hover /
            // `cargo doc`) so a missing-impl compile error has somewhere to
            // point the caller.
            let manual_impl_doc =
                manual_impl_snippet(f, elements, domain_types, manual_impl_selectors)
                    .map(|snippet| {
                        let doc = format!(
                            "This field is mapped with `with_manual_domain_type`: provide \
                         these impls yourself (starting point, copy-paste and adjust):\n\n\
                         ```text\n{snippet}```"
                        );
                        super::runtime::doc_lines_tokens(&doc)
                    })
                    .unwrap_or_default();
            let built_in = built_in_for(f, domain_types, built_ins);
            let DomainBodies {
                decode,
                decode_some,
                encode_rescale,
            } = domain_bodies(
                &dt_ty,
                &wire_type_ident,
                &raw_decoder_getter,
                jiff_ns_per_tick(f, built_in),
            );
            if is_optional {
                let null_arm = bool_null_arm(f, built_in);
                decoder_methods.extend(quote::quote! {
                    #manual_impl_doc
                    #[inline]
                    pub fn #get_ident(
                        &self,
                    ) -> Result<Option<#dt_ty>, <#dt_ty as TryFromSbe<#wire_type_ident>>::Error> {
                        match self.#raw_decoder_getter() {
                            #null_arm
                            Some(wire) => #decode_some,
                            None => Ok(None),
                        }
                    }
                });
            } else {
                decoder_methods.extend(quote::quote! {
                    #manual_impl_doc
                    #[inline]
                    pub fn #get_ident(
                        &self,
                    ) -> Result<#dt_ty, <#dt_ty as TryFromSbe<#wire_type_ident>>::Error> {
                        #decode
                    }
                });
            }

            // The encoder setter always takes the domain value directly. The
            // raw `*_wire` setter it delegates to takes the plain wire type;
            // `Option`/null handling lives in `fixed(&FixedFields)`, which
            // writes the schema null image for `None`. Wrapping the domain
            // value in `Option` here would not type-check on optional
            // primitives (`self.ts_wire(Option<u64>)` against `ts_wire(u64)`).
            if has_setter {
                encoder_methods.extend(quote::quote! {
                    #manual_impl_doc
                    #[inline]
                    pub fn #set_ident(
                        &mut self,
                        value: #dt_ty,
                    ) -> Result<&mut Self, <#dt_ty as TryToSbe<#wire_type_ident>>::Error> {
                        let wire = <#dt_ty as TryToSbe<#wire_type_ident>>::try_to_sbe(&value)?;
                        #encode_rescale
                        self.#wire_setter(wire);
                        Ok(self)
                    }
                });
            }
        } else {
            let as_ident = syn::Ident::new(&format!("{field_snake}_as"), span);
            let from_ident = syn::Ident::new(&format!("{field_snake}_from"), span);

            // Same `Option` rule as the domain accessor path: when the raw
            // getter yields `Option<W>` the converter must unwrap it, or the
            // generated body feeds `Option<W>` to `TryFromSbe<W>`.
            decoder_methods.extend(if !is_constant && is_optional_domain_field(f, null_as_option, all_enums_as_option) {
                quote::quote! {
                    #[inline]
                    #[must_use]
                    pub fn #as_ident<T: TryFromSbe<#wire_type_ident>>(&self) -> Result<Option<T>, T::Error> {
                        match self.#raw_decoder_getter() {
                            Some(wire) => T::try_from_sbe(wire).map(Some),
                            None => Ok(None),
                        }
                    }
                }
            } else {
                quote::quote! {
                    #[inline]
                    #[must_use]
                    pub fn #as_ident<T: TryFromSbe<#wire_type_ident>>(&self) -> Result<T, T::Error> {
                        T::try_from_sbe(self.#raw_decoder_getter())
                    }
                }
            });

            if has_setter {
                encoder_methods.extend(quote::quote! {
                    #[inline]
                    #[must_use]
                    pub fn #from_ident<T: TryToSbe<#wire_type_ident>>(&mut self, value: &T) -> Result<&mut Self, T::Error> {
                        let wire = value.try_to_sbe()?;
                        self.#wire_setter(wire);
                        Ok(self)
                    }
                });
            }
        }
        decoder_methods = append_getters(earlier, decoder_methods, f.deprecated);
    }

    // Group entries (recursively): concrete methods when domain type is
    // configured, generic *_as/*_from otherwise.
    fn emit_group_entry_impls(
        scope: &str,
        g: &MessageGroup,
        conversions: &[crate::ConversionSelector],
        domain_types: &[(crate::ConversionSelector, String)],
        built_ins: &[BuiltInImpl],
        null_as_option: &[crate::ConversionSelector],
        all_enums_as_option: bool,
        out: &mut String,
    ) {
        let span = proc_macro2::Span::call_site();
        let scoped = format!("{scope}{}", to_pascal_case(&g.name));
        let entry_dec_ident = syn::Ident::new(&format!("{scoped}EntryDecoder"), span);
        let entry_enc_ident = syn::Ident::new(&format!("{scoped}EntryEncoder"), span);
        let mut dec_methods = proc_macro2::TokenStream::new();
        let mut enc_methods = proc_macro2::TokenStream::new();
        for f in &g.fields {
            // A constant field gets only the decoder side, as at message
            // level: it has no wire storage and no setter.
            let is_constant = f.presence == crate::ir::Presence::Constant;
            if is_constant && !constant_converts(f) {
                continue;
            }
            let has_setter = !is_constant && encodable_at(f.since_version);
            if !field_has_conversion_free(f, conversions) {
                continue;
            }
            let earlier = std::mem::take(&mut dec_methods);
            let field_snake = to_snake_case(&f.name);
            let wire_type_ident: syn::Type = match &f.field_type {
                FieldType::Composite { name, .. } => pascal_type(name, span),
                FieldType::Enum { name, .. } => pascal_type(name, span),
                FieldType::Set { name, .. } => pascal_type(name, span),
                FieldType::Primitive(pt, length) => primitive_wire_type(rust_type(*pt), *length),
            };
            let raw_decoder_getter = if matches!(f.field_type, FieldType::Composite { .. }) {
                syn::Ident::new(&format!("{field_snake}_value"), span)
            } else {
                syn::Ident::new(&format!("{field_snake}_wire"), span)
            };
            let wire_setter = syn::Ident::new(&format!("{field_snake}_wire"), span);

            if let Some(dt) = find_domain_type(f, domain_types) {
                let dt_ty: syn::Type =
                    syn::parse_str(dt).unwrap_or_else(|_| panic!("invalid domain type path: {dt}"));
                // Group entries do not rename against a reserved list.
                let get_ident = domain_accessor_ident(&field_snake, &[]);
                let set_ident = get_ident.clone();
                let is_optional = !is_constant
                    && is_optional_domain_field(f, null_as_option, all_enums_as_option);
                let built_in = built_in_for(f, domain_types, built_ins);
                let DomainBodies {
                    decode,
                    decode_some,
                    encode_rescale,
                } = domain_bodies(
                    &dt_ty,
                    &wire_type_ident,
                    &raw_decoder_getter,
                    jiff_ns_per_tick(f, built_in),
                );
                if is_optional {
                    let null_arm = bool_null_arm(f, built_in);
                    dec_methods.extend(quote::quote! {
                        #[inline]
                        pub fn #get_ident(
                            &self,
                        ) -> Result<Option<#dt_ty>, <#dt_ty as TryFromSbe<#wire_type_ident>>::Error> {
                            match self.#raw_decoder_getter() {
                                #null_arm
                                Some(wire) => #decode_some,
                                None => Ok(None),
                            }
                        }
                    });
                } else {
                    dec_methods.extend(quote::quote! {
                        #[inline]
                        pub fn #get_ident(
                            &self,
                        ) -> Result<#dt_ty, <#dt_ty as TryFromSbe<#wire_type_ident>>::Error> {
                            #decode
                        }
                    });
                }
                if has_setter {
                    enc_methods.extend(quote::quote! {
                        #[inline]
                        pub fn #set_ident(
                            &mut self,
                            value: #dt_ty,
                        ) -> Result<&mut Self, <#dt_ty as TryToSbe<#wire_type_ident>>::Error> {
                            let wire = <#dt_ty as TryToSbe<#wire_type_ident>>::try_to_sbe(&value)?;
                            #encode_rescale
                            self.#wire_setter(wire);
                            Ok(self)
                        }
                    });
                }
            } else {
                let as_ident = syn::Ident::new(&format!("{field_snake}_as"), span);
                let from_ident = syn::Ident::new(&format!("{field_snake}_from"), span);
                dec_methods.extend(if !is_constant && is_optional_domain_field(f, null_as_option, all_enums_as_option) {
                    quote::quote! {
                        #[inline]
                        #[must_use]
                        pub fn #as_ident<T: TryFromSbe<#wire_type_ident>>(&self) -> Result<Option<T>, T::Error> {
                            match self.#raw_decoder_getter() {
                                Some(wire) => T::try_from_sbe(wire).map(Some),
                                None => Ok(None),
                            }
                        }
                    }
                } else {
                    quote::quote! {
                        #[inline]
                        #[must_use]
                        pub fn #as_ident<T: TryFromSbe<#wire_type_ident>>(&self) -> Result<T, T::Error> {
                            T::try_from_sbe(self.#raw_decoder_getter())
                        }
                    }
                });
                if has_setter {
                    enc_methods.extend(quote::quote! {
                        #[inline]
                        #[must_use]
                        pub fn #from_ident<T: TryToSbe<#wire_type_ident>>(&mut self, value: &T) -> Result<&mut Self, T::Error> {
                            let wire = value.try_to_sbe()?;
                            let _ = self.#wire_setter(wire);
                            Ok(self)
                        }
                    });
                }
            }
            dec_methods = append_getters(earlier, dec_methods, f.deprecated);
        }
        if !dec_methods.is_empty() {
            // An encoder that drops the group has no entry type to extend.
            let encoder_impl = encode_version_cap().map(|_| {
                quote::quote! {
                    impl<'a> #entry_enc_ident<'a> {
                        #enc_methods
                    }
                }
            });
            let ts = quote::quote! {
                impl<'a> #entry_dec_ident<'a> {
                    #dec_methods
                }
                #encoder_impl
            };
            out.push_str(&ts.to_string());
        }
        for ng in &g.groups {
            with_member_encode_cap(ng.since_version, || {
                emit_group_entry_impls(
                    &scoped,
                    ng,
                    &conversions,
                    domain_types,
                    built_ins,
                    null_as_option,
                    all_enums_as_option,
                    out,
                );
            });
        }
    }

    let mut entry_impls = String::new();
    let group_scope = if _multi_message {
        msg_name.clone()
    } else {
        String::new()
    };
    for g in &msg.groups {
        with_member_encode_cap(g.since_version, || {
            emit_group_entry_impls(
                &group_scope,
                g,
                &conversions,
                domain_types,
                built_ins,
                null_as_option,
                all_enums_as_option,
                &mut entry_impls,
            );
        });
    }

    if decoder_methods.is_empty() && entry_impls.is_empty() {
        return String::new();
    }

    let mut out = if decoder_methods.is_empty() {
        String::new()
    } else {
        // Generic over H so body-only wrap (`HeaderAbsent`) gets conversion
        // setters. Emitted once per *concrete* fields phase, mirroring the
        // ordinary field setters: these methods delegate to the raw `*_wire`
        // setters, which live on concrete impls (a generic `impl<H, F>` cannot
        // resolve them), and the fixed-phase copy is what gives a domain-typed
        // field a route to a terminal method: `fixed()` accepts wire values
        // only, so conversions cannot go through it.
        let encoder_impls = encode_version_cap().map(|_| {
            quote::quote! {
                impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #encoder_ident<'a, H, sbe_rt::FieldsUnfixed, CHECKED> {
                    #encoder_methods
                }
                impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #encoder_ident<'a, H, sbe_rt::FieldsFixed, CHECKED> {
                    #encoder_methods
                }
            }
        });
        quote::quote! {
            impl<'a> #decoder_ident<'a> {
                #decoder_methods
            }
            #encoder_impls
        }
        .to_string()
    };
    out.push_str(&entry_impls);
    out
}
