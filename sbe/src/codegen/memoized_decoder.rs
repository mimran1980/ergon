//! `{Name}MemoizedDecoder`: the opt-in progressive tail cache.
//!
//! Produced by consuming `{Name}Decoder::memoized(self)`. It wraps the base
//! decoder and adds a progressive `Cell` cache of discovered dynamic-tail
//! ends, so reading tails out of order, or reading one twice, walks the
//! wire at most once. Construction is O(1) and allocates nothing;
//! undiscovered slots are never read.
//!
//! The walkers themselves stay on the base decoder (see `tail_cache.rs`);
//! this lane only changes how a tail *start* is reached. Getter names are the
//! same as the base decoder's, so swapping lanes is a one-line change.
//!
//! The cache uses `Cell`, so the wrapper is `Send` but not `Sync`. Build it
//! once and pass `&{Name}MemoizedDecoder` around: calling `.memoized()` again
//! produces a second, empty cache and re-walks everything.

use crate::ir::{Presence, PrimitiveType};
use crate::structured_ir::{
    FieldType, MessageField, MessageStructure, SchemaElements, get_vardata_info, rust_type,
    vardata_header_expr,
};

use super::conversion_helpers::{
    DECODER_RESERVED, acting_accessors, constant_converts, domain_accessor_ident,
    field_has_conversion_free, find_domain_type, owner_accessor_names, resolve_field_ident,
    tail_accessor_ident,
};
use super::converter_impls::is_optional_domain_field;
use super::{append_getters, doc_attr_tokens, to_pascal_case, to_snake_case};

/// Emit `memoized()` plus the `{Name}MemoizedDecoder` wrapper.
///
/// Fixed-block messages have no dynamic tails to memoize, so nothing is
/// emitted for them.
#[allow(clippy::too_many_lines)]
pub(crate) fn generate_memoized_decoder(
    msg: &MessageStructure,
    elements: &SchemaElements,
    name: &str,
    group_unique_names: &[String],
    enable_display_debug: bool,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let total_tail = msg.groups.len() + msg.var_data.len();
    if total_tail == 0 {
        return proc_macro2::TokenStream::new();
    }

    let decoder_ident = syn::Ident::new(&format!("{name}Decoder"), span);
    let memo_ident = syn::Ident::new(&format!("{name}MemoizedDecoder"), span);
    let cache_ty = super::tail_cache::cache_type_tokens(total_tail);

    let core = quote::quote! { self.inner };

    let mut ts = quote::quote! {
        impl<'a> #decoder_ident<'a> {
            /// Consume this decoder and return one that memoizes dynamic-tail
            /// boundaries.
            ///
            /// Use it when you read more than one or two dynamic tails
            /// through the same decoder — in any order, including schema
            /// order. The base lane's tail offsets are defined recursively and
            /// remember nothing between calls, so reading `n` tails re-walks
            /// quadratically; this lane makes the same sweep linear.
            ///
            /// Reading exactly one tail and stopping is the case that gains
            /// nothing: there is no second access to amortise against, and
            /// reaching a late tail publishes every boundary it passes. If you
            /// are decoding the whole message in wire order, the staged
            /// `into_*` / `skip_*` chain carries the cursor without a
            /// cache and is faster still.
            ///
            /// The cache covers this message's own groups and var-data. Group
            /// entries are decoded by ordinary entry decoders and are not
            /// memoized.
            ///
            /// Construction is O(1) and allocates nothing. Decoded values and
            /// wire bytes are identical to the base lane.
            ///
            /// Build it **once** and share `&`-references: each call creates a
            /// separate empty cache.
            #[inline]
            #[must_use = "memoized() returns a new decoder; the original is consumed"]
            pub const fn memoized(self) -> #memo_ident<'a> {
                #memo_ident {
                    inner: self,
                    cache: sbe_rt::TailBoundaryCache::new(),
                }
            }
        }

        /// Random-access decoder with a progressive dynamic-tail cache.
        ///
        /// Same getter names as the base decoder. `Send` but not `Sync` — the
        /// cache uses `Cell`, so use one instance per thread over shareable
        /// immutable bytes.
        #[must_use = "decoder must be read; dropping it discards the cache"]
        pub struct #memo_ident<'a> {
            inner: #decoder_ident<'a>,
            cache: #cache_ty,
        }
    };

    let mut impl_body = proc_macro2::TokenStream::new();

    // Header/state accessors and an escape hatch back to the base lane.
    impl_body.extend(quote::quote! {
        /// Borrow the underlying uncached decoder (fixed fields, metadata).
        #[inline]
        pub const fn inner(&self) -> &#decoder_ident<'a> {
            &self.inner
        }

        /// Discard the cache and return the base decoder.
        #[inline]
        #[must_use = "discarding the returned decoder discards the message"]
        pub const fn into_inner(self) -> #decoder_ident<'a> {
            self.inner
        }
    });

    // Fixed fields are random-access and never touch the cache, so they
    // forward straight to the inner decoder under the same names.
    impl_body.extend(forward_fixed_fields(
        &msg.fields,
        conversions,
        domain_types,
        null_as_option,
        all_enums_as_option,
    ));

    // Cache-consulting tail starts over the base decoder's pure walkers.
    impl_body.extend(super::tail_cache::emit_cached_tail_offsets(
        total_tail, &core,
    ));

    // The memoized wrapper forwards fixed fields under the same names the base
    // decoder gives them, so it inherits the same taken-accessor set.
    let taken_accessor_names = owner_accessor_names(
        &msg.fields,
        conversions,
        domain_types,
        DECODER_RESERVED,
        msg.groups
            .iter()
            .map(|g| g.name.as_str())
            .chain(msg.var_data.iter().map(|v| v.name.as_str())),
    );
    impl_body.extend(acting_accessors(
        &taken_accessor_names,
        &quote::quote! { self.inner },
        &proc_macro2::TokenStream::new(),
    ));
    let inner_acting_version = quote::quote! { self.inner.acting_version };

    // Group getters: identical names, cached tail starts.
    for (gi, g) in msg.groups.iter().enumerate() {
        let earlier = std::mem::take(&mut impl_body);
        let scoped = &group_unique_names[gi];
        let g_snake = to_snake_case(&g.name);
        let g_snake_ident = syn::Ident::new(&g_snake, span);
        let g_decoder_ident = syn::Ident::new(&format!("{scoped}Decoder"), span);
        let tail_ident = quote::format_ident!("tail_offset_{gi}");
        let version_check = version_guard(g.since_version, &g_snake, span);
        if let Some(ref desc) = g.description {
            impl_body.extend(doc_attr_tokens(desc));
        }
        let absent_count =
            super::tail_stages::absent_tail_length(g.since_version, &inner_acting_version);
        if let Some(count_ident) = tail_accessor_ident(&g_snake, "count", &taken_accessor_names) {
            impl_body.extend(quote::quote! {
                /// Wire-declared entry count without advancing this decoder.
                #[inline]
                pub fn #count_ident(&self) -> Result<usize, sbe_rt::DecodeError> {
                    #absent_count
                    Ok(self.#g_snake_ident()?.remaining_entries())
                }
            });
        }
        impl_body.extend(quote::quote! {
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub fn #g_snake_ident(&self) -> Result<#g_decoder_ident<'a>, sbe_rt::DecodeError> {
                #version_check
                let offset = self.#tail_ident()?;
                #g_decoder_ident::wrap(
                    self.inner.buf,
                    offset,
                    self.inner.acting_version,
                )
            }
        });
        impl_body = append_getters(earlier, impl_body, g.deprecated);
    }

    // Var-data getters: a warm slot gives the end directly, so the length
    // header is not re-read. Publishing happens only after validation.
    let mut vd_idx = msg.groups.len();
    for vd in &msg.var_data {
        let earlier = std::mem::take(&mut impl_body);
        let (type_pascal, prefix_size, len_field, _) = get_vardata_info(elements, &vd.type_name);
        let vd_snake = to_snake_case(&vd.name);
        let vd_ident = syn::Ident::new(&vd_snake, span);
        let type_pascal_ident = syn::Ident::new(&type_pascal, span);
        let header_expr = vardata_header_expr(elements, &vd.type_name, &type_pascal_ident);
        let len_field_ident = syn::Ident::new(&len_field, span);
        let prefix_lit = syn::LitInt::new(&prefix_size.to_string(), span);
        let slot_lit = syn::LitInt::new(&vd_idx.to_string(), span);
        let tail_ident = quote::format_ident!("tail_offset_{vd_idx}");
        let max_lit = super::runtime::var_data_max_lit(vd.max_length);
        let version_check = version_guard(vd.since_version, &vd_snake, span);
        if let Some(ref desc) = vd.description {
            impl_body.extend(doc_attr_tokens(desc));
        }
        let absent_len =
            super::tail_stages::absent_tail_length(vd.since_version, &inner_acting_version);
        if let Some(len_ident) = tail_accessor_ident(&vd_snake, "len", &taken_accessor_names) {
            impl_body.extend(quote::quote! {
                /// Byte length without advancing this decoder.
                #[inline]
                pub fn #len_ident(&self) -> Result<usize, sbe_rt::DecodeError> {
                    #absent_len
                    Ok(self.#vd_ident()?.len())
                }
            });
        }
        impl_body.extend(quote::quote! {
            #[inline]
            pub fn #vd_ident(&self) -> Result<&'a [u8], sbe_rt::DecodeError> {
                #version_check
                let offset = self.#tail_ident()?;
                let buf = self.inner.buf;
                // A slot is published only after a walk or a read that
                // checked the bounds and the schema maximum.
                if let Some(end) = self.cache.end_of(#slot_lit) {
                    return Ok(&buf[offset + #prefix_lit..end]);
                }
                if #prefix_lit > buf.len().saturating_sub(offset) {
                    sbe_rt::cold();
                    return Err(sbe_rt::DecodeError::BufferTooShort {
                        field: stringify!(#vd_ident),
                        needed: #prefix_lit,
                        available: buf.len().saturating_sub(offset),
                    });
                }
                // SAFETY: the saturating check above proves
                // `offset + prefix <= buf.len()` without an overflowing add.
                let bytes: [u8; #prefix_lit] =
                    unsafe { read_bytes_unchecked::<#prefix_lit>(buf, offset) };
                let header = #header_expr;
                let wire_length = header.#len_field_ident() as u64;
                let (data_start, data_end) = sbe_rt::checked_var_data_bounds::<true, #max_lit>(
                    stringify!(#vd_ident),
                    offset,
                    #prefix_lit,
                    wire_length,
                    buf.len(),
                )?;
                self.cache.publish(#slot_lit, data_end);
                Ok(&buf[data_start..data_end])
            }
        });

        // Same generator (and collision guard) as the base decoder, so the
        // text surface cannot diverge between lanes.
        impl_body.extend(super::message_decoder::vardata_text_helpers(
            &vd_snake,
            vd.character_encoding.as_deref(),
            &taken_accessor_names,
        ));
        impl_body = append_getters(earlier, impl_body, vd.deprecated);
        vd_idx += 1;
    }

    // Complete-message length: the last tail's end relative to the body start.
    let total_tail_ident = quote::format_ident!("tail_offset_{total_tail}");
    impl_body.extend(quote::quote! {
        /// Total body length, walking (and caching) every remaining tail.
        #[must_use = "discarding this value is almost always a mistake"]
        #[inline]
        pub fn encoded_length(&self) -> Result<usize, sbe_rt::DecodeError> {
            let end = self.#total_tail_ident()?;
            Ok(end - self.inner.offset)
        }
    });

    ts.extend(quote::quote! {
        impl<'a> #memo_ident<'a> {
            #impl_body
        }
    });

    if enable_display_debug {
        let memo_name_lit = syn::LitStr::new(&format!("{name}MemoizedDecoder"), span);
        ts.extend(quote::quote! {
            impl<'a> core::fmt::Debug for #memo_ident<'a> {
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    f.debug_struct(#memo_name_lit)
                        .field("inner", &self.inner)
                        .finish_non_exhaustive()
                }
            }
        });
    }

    ts
}

/// `FieldNotInVersion` guard for a member introduced after version 0.
fn version_guard(
    since_version: u16,
    field: &str,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    if since_version == 0 {
        return proc_macro2::TokenStream::new();
    }
    let since_lit = syn::LitInt::new(&since_version.to_string(), span);
    let field_lit = syn::LitStr::new(field, span);
    quote::quote! {
        if self.inner.acting_version < #since_lit {
            return Err(sbe_rt::DecodeError::FieldNotInVersion {
                field: #field_lit,
                wire_version: self.inner.acting_version,
                since_version: #since_lit,
            });
        }
    }
}

/// Forward each fixed field onto `{Name}MemoizedDecoder` under the same name
/// the base decoder uses, including conversion / domain-type variants.
pub(crate) fn forward_fixed_fields(
    fields: &[MessageField],
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> proc_macro2::TokenStream {
    let mut out = proc_macro2::TokenStream::new();
    for f in fields {
        let getters = forward_one_field(
            f,
            conversions,
            domain_types,
            null_as_option,
            all_enums_as_option,
        );
        out = append_getters(out, getters, f.deprecated);
    }
    out
}

fn field_wire_type(f: &MessageField) -> syn::Type {
    let span = proc_macro2::Span::call_site();
    match &f.field_type {
        FieldType::Primitive(prim, Some(len)) => {
            let r = syn::Ident::new(rust_type(*prim), span);
            let n = syn::LitInt::new(&len.to_string(), span);
            syn::parse_quote!([#r; #n])
        }
        FieldType::Primitive(prim, None) => {
            let r = syn::Ident::new(rust_type(*prim), span);
            syn::parse_quote!(#r)
        }
        FieldType::Composite { name, .. }
        | FieldType::Enum { name, .. }
        | FieldType::Set { name, .. } => {
            let t = syn::Ident::new(&to_pascal_case(name), span);
            syn::parse_quote!(#t)
        }
    }
}

fn forward_one_field(
    f: &MessageField,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let snake = to_snake_case(&f.name);
    let wire_name = field_has_conversion_free(f, conversions).then(|| format!("{snake}_wire"));
    let ident = resolve_field_ident(&snake, &wire_name, DECODER_RESERVED);

    let wire_ty = field_wire_type(f);
    let optional = f.presence != Presence::Constant
        && is_optional_domain_field(f, null_as_option, all_enums_as_option);

    let ret: syn::Type = if f.presence == Presence::Constant {
        match &f.field_type {
            FieldType::Primitive(PrimitiveType::Char, _)
                if f.constant_value.as_ref().is_some_and(|v| v.len() > 1) =>
            {
                syn::parse_quote!(&'static str)
            }
            // The base getter returns one value, whatever `length` the type declares.
            FieldType::Primitive(prim, _) => {
                let scalar = syn::Ident::new(rust_type(*prim), span);
                syn::parse_quote!(#scalar)
            }
            _ => wire_ty.clone(),
        }
    } else if let FieldType::Composite { name, .. } = &f.field_type {
        let dec = syn::Ident::new(&format!("{}Decoder", to_pascal_case(name)), span);
        if optional {
            syn::parse_quote!(Option<#dec<'_>>)
        } else {
            syn::parse_quote!(#dec<'_>)
        }
    } else if optional {
        syn::parse_quote!(Option<#wire_ty>)
    } else {
        wire_ty.clone()
    };

    let mut ts = quote::quote! {
        #[inline]
        pub fn #ident(&self) -> #ret {
            self.inner.#ident()
        }
    };
    if f.presence != Presence::Constant {
        if let FieldType::Composite { name, .. } = &f.field_type {
            let value_ident = syn::Ident::new(&format!("{snake}_value"), span);
            let value_ty = syn::Ident::new(&to_pascal_case(name), span);
            if optional {
                ts.extend(quote::quote! {
                    #[inline]
                    pub fn #value_ident(&self) -> Option<#value_ty> {
                        self.inner.#value_ident()
                    }
                });
            } else {
                ts.extend(quote::quote! {
                    #[inline]
                    pub fn #value_ident(&self) -> #value_ty {
                        self.inner.#value_ident()
                    }
                });
            }
        }
    }

    // A constant forwards the same decoder-side conversion accessors the
    // base decoder gives it (`constant_converts`), never `Option`.
    if f.presence == Presence::Constant && !constant_converts(f) {
        return ts;
    }

    if let Some(dt) = find_domain_type(f, domain_types) {
        if let Ok(dt_ty) = syn::parse_str::<syn::Type>(dt) {
            let get_ident = domain_accessor_ident(&snake, DECODER_RESERVED);
            if optional {
                ts.extend(quote::quote! {
                    #[inline]
                    pub fn #get_ident(
                        &self,
                    ) -> Result<Option<#dt_ty>, <#dt_ty as TryFromSbe<#wire_ty>>::Error> {
                        self.inner.#get_ident()
                    }
                });
            } else {
                ts.extend(quote::quote! {
                    #[inline]
                    pub fn #get_ident(
                        &self,
                    ) -> Result<#dt_ty, <#dt_ty as TryFromSbe<#wire_ty>>::Error> {
                        self.inner.#get_ident()
                    }
                });
            }
        }
    } else if field_has_conversion_free(f, conversions) {
        let as_ident = syn::Ident::new(&format!("{snake}_as"), span);
        if optional {
            ts.extend(quote::quote! {
                #[inline]
                pub fn #as_ident<T: TryFromSbe<#wire_ty>>(
                    &self,
                ) -> Result<Option<T>, T::Error> {
                    self.inner.#as_ident()
                }
            });
        } else {
            ts.extend(quote::quote! {
                #[inline]
                pub fn #as_ident<T: TryFromSbe<#wire_ty>>(&self) -> Result<T, T::Error> {
                    self.inner.#as_ident()
                }
            });
        }
    }
    ts
}
