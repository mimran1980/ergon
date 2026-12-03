//! `Display` / `Debug` impl codegen for message and group entry decoders.

use super::conversion_helpers::{
    DECODER_RESERVED, domain_accessor_ident, field_has_conversion_free, find_domain_type,
    resolve_field_ident,
};
use super::runtime::{to_pascal_case, to_snake_case};
use crate::ir::Presence;
use crate::structured_ir::{FieldType, MessageGroup, MessageStructure, MessageVarData};

/// `Debug` from `debug_body` (statements adding fields to the `DebugStruct`
/// `d`), and `Display` delegating to it: `{}` and `{:?}` print the same text,
/// `{:#?}` indents it.
pub(crate) fn display_via_debug_impls(
    decoder_ident: &syn::Ident,
    debug_body: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let type_name_lit =
        syn::LitStr::new(&decoder_ident.to_string(), proc_macro2::Span::call_site());
    quote::quote! {
        impl<'a> core::fmt::Display for #decoder_ident<'a> {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                core::fmt::Debug::fmt(self, f)
            }
        }

        impl<'a> core::fmt::Debug for #decoder_ident<'a> {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                let mut d = f.debug_struct(#type_name_lit);
                #debug_body
                d.finish()
            }
        }
    }
}

/// The groups and then the var data of a message or group entry (wire order):
/// a group is a list of its entry structures, var data a quoted string.
///
/// An entry that fails to decode shows as its error.
pub(crate) fn tail_debug_stmts(
    groups: &[MessageGroup],
    var_data: &[MessageVarData],
) -> proc_macro2::TokenStream {
    let mut stmts = proc_macro2::TokenStream::new();
    for g in groups {
        let g_ident = syn::Ident::new(&to_snake_case(&g.name), proc_macro2::Span::call_site());
        let name_lit = syn::LitStr::new(&g.name, proc_macro2::Span::call_site());
        if g.has_fixed_stride() {
            stmts.extend(quote::quote! {
                if let Ok(group) = self.#g_ident() {
                    d.field(#name_lit, &group.collect::<Vec<_>>());
                }
            });
        } else {
            // Entries with tails are `Result`s.
            stmts.extend(quote::quote! {
                if let Ok(group) = self.#g_ident() {
                    let entries: Vec<_> = group.collect();
                    let shown: Vec<_> = entries
                        .iter()
                        .map(|e| e.as_ref().map_or_else(|e| e as &dyn core::fmt::Debug, |e| e))
                        .collect();
                    d.field(#name_lit, &shown);
                }
            });
        }
    }
    for vd in var_data {
        let vd_ident = syn::Ident::new(&to_snake_case(&vd.name), proc_macro2::Span::call_site());
        let name_lit = syn::LitStr::new(&vd.name, proc_macro2::Span::call_site());
        stmts.extend(quote::quote! {
            if let Ok(data) = self.#vd_ident() {
                match std::str::from_utf8(data) {
                    Ok(s) => d.field(#name_lit, &s),
                    Err(_) => d.field(#name_lit, &format!("<{} bytes>", data.len())),
                };
            }
        });
    }
    stmts
}

/// Generate `Display` (via `Debug`) impls for a message decoder.
pub(crate) fn generate_decoder_display(
    msg: &MessageStructure,
    domain_types: &[(crate::ConversionSelector, String)],
    conversions: &[crate::ConversionSelector],
) -> proc_macro2::TokenStream {
    let name = to_pascal_case(&msg.name);
    let decoder_ident =
        syn::Ident::new(&format!("{}Decoder", name), proc_macro2::Span::call_site());
    let mut debug_body = proc_macro2::TokenStream::new();
    for f in &msg.fields {
        let snake = to_snake_case(&f.name);
        // Domain-converted fields use the fallible domain getter for Display.
        // Any conversion, not only a domain type, renames the raw getter to
        // `*_wire`, so this keys off `field_has_conversion_free`, not
        // `find_domain_type`.
        let wire_name = field_has_conversion_free(f, conversions).then(|| format!("{snake}_wire"));
        // Shared list: inherent decoder methods only (not get_metadata placement).
        let f_ident = resolve_field_ident(&snake, &wire_name, DECODER_RESERVED);
        let domain_try = find_domain_type(f, domain_types)
            .map(|_| domain_accessor_ident(&snake, DECODER_RESERVED));
        let end_off = f.offset + f.field_type.size();
        let end_off_lit = syn::LitInt::new(&end_off.to_string(), proc_macro2::Span::call_site());
        // Only touch wire when the field's full range is in-buffer: Display must
        // not panic on truncated / invalid SBE.
        let in_bounds = quote::quote! {
            self.byte_offset().saturating_add(#end_off_lit) <= self.buf.len()
                && #end_off_lit <= self.acting_block_length
        };
        match &f.field_type {
            FieldType::Primitive(_prim, length) => {
                if f.presence == Presence::Constant || length.is_some() {
                    continue;
                }
                let name_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());
                if let Some(try_ident) = &domain_try {
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            if let Ok(v) = self.#try_ident() {
                                d.field(#name_lit, &v);
                            }
                        }
                    });
                } else {
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            let v = self.#f_ident();
                            d.field(#name_lit, &v);
                        }
                    });
                }
            }
            FieldType::Enum { .. } => {
                if f.presence == Presence::Constant {
                    continue;
                }
                let name_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());
                if let Some(try_ident) = &domain_try {
                    // Domain enum (e.g. bool): fallible domain getter; show value only on Ok.
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            if let Ok(v) = self.#try_ident() {
                                d.field(#name_lit, &v);
                            }
                        }
                    });
                } else {
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            let v = self.#f_ident();
                            d.field(#name_lit, &v);
                        }
                    });
                }
            }
            FieldType::Set { .. } => {
                // Bitset's own Display is pipe-separated flag names (A|B|C).
                // Reuse it via format_args! (Arguments: Debug delegates to
                // Display) so the message-level Debug shows readable flags
                // instead of raw bits.
                // Domain-mapped sets use the fallible domain getter and `{:?}`.
                if f.presence == Presence::Constant {
                    continue;
                }
                let name_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());
                if let Some(try_ident) = &domain_try {
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            if let Ok(v) = self.#try_ident() {
                                d.field(#name_lit, &v);
                            }
                        }
                    });
                } else if f.since_version > 0 {
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            if let Some(v) = self.#f_ident() {
                                d.field(#name_lit, &format_args!("{}", v));
                            }
                        }
                    });
                } else {
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            let v = self.#f_ident();
                            d.field(#name_lit, &format_args!("{}", v));
                        }
                    });
                }
            }
            FieldType::Composite { .. } => {
                if f.presence == Presence::Constant {
                    continue;
                }
                let name_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());
                // Domain-converted composites use the fallible domain getter.
                // Wire-only composites use the *_value() accessor.
                if find_domain_type(f, domain_types).is_some() {
                    let try_ident = domain_accessor_ident(&snake, DECODER_RESERVED);
                    // A caller's domain type is only required to be `Debug`,
                    // so never assume `Display`.
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            if let Ok(v) = self.#try_ident() {
                                d.field(#name_lit, &v);
                            }
                        }
                    });
                } else {
                    let f_value = syn::Ident::new(
                        &format!("{}_value", snake),
                        proc_macro2::Span::call_site(),
                    );
                    debug_body.extend(quote::quote! {
                        if #in_bounds {
                            let v = self.#f_value();
                            d.field(#name_lit, &v);
                        }
                    });
                }
            }
        }
    }
    debug_body.extend(tail_debug_stmts(&msg.groups, &msg.var_data));
    display_via_debug_impls(&decoder_ident, &debug_body)
}
