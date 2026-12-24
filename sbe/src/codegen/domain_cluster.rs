//! Domain-object (DTO) code generation.
//!
//! Owned domain structs + `From<Decoder>` conversions for messages and group
//! entries, bulk-encode helpers, and schema min/max range checks. Depends on
//! [`super::conversion_helpers`], [`super::runtime`], and `structured_ir` types.

use super::conversion_helpers::{
    DECODER_RESERVED, ENCODER_RESERVED, domain_accessor_ident, domain_encode_setter_name,
    dto_domain_type, encoder_helper_ident, enum_uses_null_as_option, field_has_conversion_free,
    message_field_infos, resolve_field_ident,
};
use super::runtime::{to_pascal_case, to_snake_case};
use crate::ir::{ByteOrder, Extensions, Presence, PrimitiveType};
use crate::structured_ir::{
    FieldType, MessageField, MessageGroup, MessageStructure, MessageVarData, SchemaElements,
    get_dim_num_layout, get_dimension_info, get_vardata_info, rust_type,
};
/// Generate owned domain structs + From<Decoder> impls for a message and all
/// its group entries. Groups are `Vec<…EntryDomain>`; var-data follows
/// [`crate::config::DomainVarData`].
pub(crate) fn generate_domain_objects(
    msg: &MessageStructure,
    elements: &SchemaElements,
    msg_name: &str,
    _parent_scope: &str,
    multi_message: bool,
    byte_order: ByteOrder,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    generated_bools: &[String],
    domain_var_data: crate::config::DomainVarData,
    hooks: &crate::config::Hooks,
    schema: &crate::Schema,
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> Result<proc_macro2::TokenStream, super::GenerateError> {
    let span = proc_macro2::Span::call_site();
    let mut ts = proc_macro2::TokenStream::new();
    let _has_conversion = domain_has_conversion(&msg.fields, &msg.groups, &conversions);
    generate_domain_recursive(
        msg_name,
        msg_name,
        &msg.fields,
        &msg.groups,
        &msg.var_data,
        elements,
        byte_order,
        multi_message,
        msg_name,
        msg.block_length,
        conversions,
        domain_types,
        generated_bools,
        domain_var_data,
        false, // is_entry: this is a message, not a group entry
        "",    // path_prefix: message fields' paths are their names
        hooks,
        schema,
        &msg.extensions,
        null_as_option,
        all_enums_as_option,
        &mut ts,
        span,
    )?;
    Ok(ts)
}

pub(crate) fn domain_entry_can_bulk_encode(
    fields: &[MessageField],
    groups: &[MessageGroup],
    var_data: &[MessageVarData],
    elements: &SchemaElements,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
) -> bool {
    groups.is_empty()
        && var_data.is_empty()
        && fields.iter().all(|f| {
            f.presence == Presence::Constant
                || (f.presence != Presence::Optional
                    && f.since_version == 0
                    && !field_has_conversion_free(f, conversions)
                    && dto_domain_type(f, domain_types, elements).is_none()
                    && !matches!(
                        &f.field_type,
                        FieldType::Enum { name, .. } if crate::structured_ir::is_bool_enum(elements, name)
                    ))
        })
}

pub(crate) fn domain_bulk_slot_write_tokens(
    fields: &[MessageField],
    byte_order: ByteOrder,
    span: proc_macro2::Span,
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> proc_macro2::TokenStream {
    let to_endian = match byte_order {
        ByteOrder::LittleEndian => syn::Ident::new("to_le_bytes", span),
        ByteOrder::BigEndian => syn::Ident::new("to_be_bytes", span),
    };
    let mut writes = proc_macro2::TokenStream::new();
    for f in fields {
        if f.presence == Presence::Constant {
            continue;
        }
        let f_name = syn::Ident::new(&to_snake_case(&f.name), span);
        let f_offset = syn::Index::from(f.offset);
        let f_size = syn::LitInt::new(&f.field_type.size().to_string(), span);
        match &f.field_type {
            FieldType::Composite { .. } => {
                writes.extend(quote::quote! {
                    slot[#f_offset..#f_offset + #f_size]
                        .copy_from_slice(&entry.#f_name.0);
                });
            }
            FieldType::Enum {
                name: enum_name,
                encoding_type,
                ..
            } => {
                let r_ty = syn::Ident::new(rust_type(*encoding_type), span);
                let type_ident = syn::Ident::new(&to_pascal_case(enum_name), span);
                let value =
                    if enum_uses_null_as_option(enum_name, null_as_option, all_enums_as_option) {
                        dto_enum_or_null(&quote::quote! { entry }, &f_name, &type_ident)
                    } else {
                        quote::quote! { entry.#f_name }
                    };
                writes.extend(quote::quote! {
                    slot[#f_offset..#f_offset + #f_size]
                        .copy_from_slice(&(#r_ty::from(#value)).#to_endian());
                });
            }
            FieldType::Set { encoding_type, .. } => {
                let r_ty = syn::Ident::new(rust_type(*encoding_type), span);
                writes.extend(quote::quote! {
                    slot[#f_offset..#f_offset + #f_size]
                        .copy_from_slice(&(#r_ty::from(entry.#f_name)).#to_endian());
                });
            }
            FieldType::Primitive(pt, Some(len)) => {
                let len_lit = syn::LitInt::new(&len.to_string(), span);
                let prim_size_lit = syn::LitInt::new(&pt.size().to_string(), span);
                writes.extend(quote::quote! {
                    let mut idx = 0usize;
                    while idx < #len_lit {
                        let offset = #f_offset + idx * #prim_size_lit;
                        slot[offset..offset + #prim_size_lit]
                            .copy_from_slice(&entry.#f_name[idx].#to_endian());
                        idx += 1;
                    }
                });
            }
            FieldType::Primitive(_, None) => {
                writes.extend(quote::quote! {
                    slot[#f_offset..#f_offset + #f_size]
                        .copy_from_slice(&entry.#f_name.#to_endian());
                });
            }
        }
    }
    writes
}

/// Check whether any field, group entry, or nested group under these
/// fields/groups uses a registered decimal composite.
pub(crate) fn domain_has_conversion(
    fields: &[MessageField],
    groups: &[MessageGroup],
    conversions: &[crate::ConversionSelector],
) -> bool {
    for f in fields {
        if let FieldType::Composite { name, .. } = &f.field_type {
            if conversions
                .iter()
                .any(|sel| matches!(sel, crate::ConversionSelector::NamedType(n) if n == name))
            {
                return true;
            }
        }
    }
    for g in groups {
        if domain_has_conversion(&g.fields, &g.groups, conversions) {
            return true;
        }
    }
    false
}

/// Wire image for a DTO `Option<Enum>`: `Some(v)` writes `v`, `None` writes
/// [`NullVal`]. Shared by encode, bulk slot write, and `to_wire_entry` so
/// those three cannot drift.
fn dto_enum_or_null(
    owner: &proc_macro2::TokenStream,
    field: &syn::Ident,
    type_ident: &syn::Ident,
) -> proc_macro2::TokenStream {
    quote::quote! { #owner.#field.unwrap_or(#type_ident::NullVal) }
}

/// `read` for a group or var-data field added in `since`, `absent` before it.
///
/// A frame from an older version carries no such tail, so its DTO field is
/// empty, as sbe-tool's DTOs gate the same reads on `actingVersion`; the
/// random-access accessor would return `FieldNotInVersion` instead.
fn present_since(
    since: u16,
    read: proc_macro2::TokenStream,
    absent: &proc_macro2::TokenStream,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    if since == 0 {
        return read;
    }
    let since = syn::LitInt::new(&since.to_string(), span);
    quote::quote! {
        if dec.acting_version >= #since { #read } else { #absent }
    }
}

/// The `map_err` closure for a domain setter on the DTO and `encode_from`
/// paths: the refusal keeps where it happened (`path`, the field's schema
/// path from the message; each enclosing group adds its entry index) and
/// the conversion's own error.
fn conversion_refusal(path: &str, span: proc_macro2::Span) -> proc_macro2::TokenStream {
    let path = syn::LitStr::new(path, span);
    quote::quote! {
        |error| sbe_rt::EncodeError::Conversion {
            at: Some(sbe_rt::FieldPath::new(#path)),
            error: sbe_rt::ConversionError::of(error),
        }
    }
}

/// Refuse `Some(value)` for an optional scalar whose `value` is the field's
/// null value, by the decoder's own null test: written, it would read back
/// as `None`. For a float that is NaN, unless the schema's `nullValue` is
/// another value.
fn some_null_refusal(
    f: &MessageField,
    prim: PrimitiveType,
    value: &proc_macro2::TokenStream,
    path: &str,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    let is_null = super::runtime::composite_member_null_check(prim, f.null_value);
    let path = syn::LitStr::new(path, span);
    quote::quote! {
        {
            let val = #value;
            if #is_null {
                sbe_rt::cold();
                return Err(sbe_rt::EncodeError::SomeNullValue { at: sbe_rt::FieldPath::new(#path) });
            }
        }
    }
}

/// Push the DTO field, `from_decoder` expression, and encode statement for a
/// field whose wire type is a generated named type (non-boolean enum, set).
///
/// With a domain type configured these go through the fallible domain
/// accessors, as composites do; without one they use the generated type
/// directly. The domain getter on a `sinceVersion > 0` field already returns
/// `Result<Option<T>, E>`, so the versioned domain arm must not re-wrap in
/// `Some(..)`, which would build `Option<Option<T>>`.
#[allow(clippy::too_many_arguments)]
fn push_named_type_cell(
    f: &MessageField,
    f_ident: &syn::Ident,
    f_snake: &str,
    // The getter and setter to call: the domain accessors with a domain
    // type, else the raw ones.
    (dom_get, dom_set): (&syn::Ident, &syn::Ident),
    type_ident: &syn::Ident,
    domain_ty: Option<&str>,
    // The raw accessor already returns `Option<T>` independently of version
    // (`null_as_option`), so the DTO field must be optional even at v0.
    accessor_optional: bool,
    // The field's schema path from the message, for a refusal.
    path: &str,
    // `None` writes `NullVal`: an enum, unless the field refuses `None`. A set
    // has no null.
    none_writes_null: bool,
    span: proc_macro2::Span,
    struct_fields: &mut Vec<proc_macro2::TokenStream>,
    from_exprs: &mut Vec<proc_macro2::TokenStream>,
    encode_stmts: &mut Vec<proc_macro2::TokenStream>,
) {
    // No domain type: the caller passes the raw accessors, named as the
    // codecs name them (`_wire` under a conversion, else `_field` past a
    // reserved name).
    let Some(dt) = domain_ty else {
        if f.since_version > 0 || accessor_optional {
            struct_fields.push(quote::quote! { pub #f_ident: Option<#type_ident> });
            from_exprs.push(quote::quote! { #f_ident: dec.#dom_get() });
            // Versioned required fields are `Option` on the DTO because an old
            // wire may omit them; the encoder still writes the compiled block,
            // so `None` must write `NullVal` rather than skip (a reused buffer
            // would keep the previous `Some` image). Same write as
            // `null_as_option` / `all_enums_as_option`.
            let value = dto_enum_or_null(&quote::quote! { self }, f_ident, type_ident);
            encode_stmts.push(quote::quote! {
                enc.#dom_set(#value);
            });
        } else {
            struct_fields.push(quote::quote! { pub #f_ident: #type_ident });
            from_exprs.push(quote::quote! { #f_ident: dec.#dom_get() });
            encode_stmts.push(quote::quote! { enc.#dom_set(self.#f_ident); });
        }
        return;
    };

    let dt_ty: syn::Type = syn::parse_str(dt).unwrap();
    let field_lit = syn::LitStr::new(f_snake, span);
    let decode = quote::quote! {
        #f_ident: dec.#dom_get().map_err(|_| {
            sbe_rt::DecodeError::DomainConversionFailed {
                field: #field_lit,
                reason: "domain conversion rejected wire value",
            }
        })?
    };
    let refusal = conversion_refusal(path, span);
    let encode_one = quote::quote! {
        enc.#dom_set(v).map_err(#refusal)?;
    };
    if f.since_version > 0 || accessor_optional {
        struct_fields.push(quote::quote! { pub #f_ident: Option<#dt_ty> });
        from_exprs.push(decode);
        if none_writes_null {
            // As in the plain enum cell, write `NullVal` through the raw setter.
            let wire_setter = syn::Ident::new(&format!("{f_snake}_wire"), span);
            encode_stmts.push(quote::quote! {
                if let Some(v) = self.#f_ident {
                    #encode_one
                } else {
                    enc.#wire_setter(#type_ident::NullVal);
                }
            });
        } else {
            encode_stmts.push(encode_versioned_dto_field(f, f_ident, path, encode_one));
        }
    } else {
        struct_fields.push(quote::quote! { pub #f_ident: #dt_ty });
        from_exprs.push(decode);
        encode_stmts.push(quote::quote! { { let v = self.#f_ident; #encode_one } });
    }
}

/// Emit the encode-side range check of an integer or `char` scalar: only the
/// `minValue` / `maxValue` the schema declares, as `validate()` checks.
/// An undeclared side (where resolve filled the SBE default) and a declared
/// bound equal to the Rust type's own limit check nothing, so any value the
/// type holds is written, as sbe-tool's flyweight setters write it.
/// Floats/doubles are skipped (IEEE null sentinels are not simple min/max
/// ranges). The error reports the effective bounds, as `ValidateError` does.
pub(crate) fn dto_range_check_tokens(
    f: &MessageField,
    prim: PrimitiveType,
    value_expr: proc_macro2::TokenStream,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    if matches!(prim, PrimitiveType::Float | PrimitiveType::Double) {
        return quote::quote! {};
    }
    let (Some(min), Some(max)) = (f.min_value, f.max_value) else {
        return quote::quote! {};
    };
    let (type_min, type_max) = super::validate::type_range(prim);
    let min_i = super::validate::to_i128(prim, min);
    let max_i = super::validate::to_i128(prim, max);
    let check_min = f.min_value_declared && min_i > type_min;
    let check_max = f.max_value_declared && max_i < type_max;
    let min_lit = syn::LitInt::new(&format!("{min_i}"), span);
    let max_lit = syn::LitInt::new(&format!("{max_i}"), span);
    let out_of_range = match (check_min, check_max) {
        (true, true) => quote::quote! { __v < #min_lit || __v > #max_lit },
        (true, false) => quote::quote! { __v < #min_lit },
        (false, true) => quote::quote! { __v > #max_lit },
        (false, false) => return quote::quote! {},
    };
    let field_lit = syn::LitStr::new(&f.name, span);
    quote::quote! {
        {
            let __v = #value_expr as i128;
            if #out_of_range {
                sbe_rt::cold();
                return Err(sbe_rt::EncodeError::ValueOutOfRange {
                    field: #field_lit,
                    min: #min_lit,
                    max: #max_lit,
                    actual: __v,
                });
            }
        }
    }
}

fn encode_versioned_dto_field(
    field: &MessageField,
    ident: &syn::Ident,
    path: &str,
    write: proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    if field.presence == Presence::Required {
        // An older decoder can yield None, but DTO encoding uses the current version.
        quote::quote! {
            let Some(v) = self.#ident else {
                sbe_rt::cold();
                return Err(sbe_rt::EncodeError::MissingRequiredField {
                    at: sbe_rt::FieldPath::new(#path),
                });
            };
            #write
        }
    } else {
        quote::quote! {
            if let Some(v) = self.#ident {
                #write
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_domain_recursive(
    struct_prefix: &str,
    decoder_name: &str,
    fields: &[MessageField],
    groups: &[MessageGroup],
    var_data: &[MessageVarData],
    elements: &SchemaElements,
    byte_order: ByteOrder,
    multi_message: bool,
    msg_name: &str,
    message_block_length: usize,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    // The enums whose `bool` conversion is generated, not hand-written.
    generated_bools: &[String],
    domain_var_data: crate::config::DomainVarData,
    is_entry: bool,
    // `group.` per enclosing group, in schema names: a refusal's path.
    path_prefix: &str,
    hooks: &crate::config::Hooks,
    schema: &crate::Schema,
    // Extension content of the owning element: the `<message>` for a message
    // DTO, the `<group>` for a group-entry DTO.
    extensions: &Extensions,
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
    ts: &mut proc_macro2::TokenStream,
    span: proc_macro2::Span,
) -> Result<(), super::GenerateError> {
    let domain_ident = syn::Ident::new(&format!("{struct_prefix}Domain"), span);
    let decoder_ident = syn::Ident::new(&format!("{decoder_name}Decoder"), span);

    // Message DTOs call the message decoder/encoder, which rename against
    // their reserved lists; group entries never rename.
    let (get_reserved, set_reserved): (&[&str], &[&str]) = if is_entry {
        (&[], &[])
    } else {
        (DECODER_RESERVED, ENCODER_RESERVED)
    };
    let mut struct_fields: Vec<proc_macro2::TokenStream> = Vec::new();
    let mut from_exprs: Vec<proc_macro2::TokenStream> = Vec::new();
    let mut encode_stmts: Vec<proc_macro2::TokenStream> = Vec::new();
    let mut group_encode_stmts: Vec<proc_macro2::TokenStream> = Vec::new();
    let mut vardata_encode_stmts: Vec<proc_macro2::TokenStream> = Vec::new();

    for f in fields {
        if f.presence == Presence::Constant {
            continue;
        }
        let f_snake = to_snake_case(&f.name);
        let f_ident = syn::Ident::new(&f_snake, span);
        let dom_get = domain_accessor_ident(&f_snake, get_reserved);
        let dom_set = domain_accessor_ident(&f_snake, set_reserved);
        // The raw accessors, named as the codecs name them: `<field>_wire`
        // under a conversion, else stepped past a reserved name (`_field`).
        let wire_name =
            field_has_conversion_free(f, conversions).then(|| format!("{f_snake}_wire"));
        let raw_get = resolve_field_ident(&f_snake, &wire_name, get_reserved);
        let raw_set = resolve_field_ident(&f_snake, &wire_name, set_reserved);
        let path = format!("{path_prefix}{}", f.name);
        match &f.field_type {
            FieldType::Primitive(prim, length) => {
                let r_type_str = rust_type(*prim);
                let r_type: syn::Type = syn::parse_str(r_type_str).unwrap();
                // `dto_domain_type` is shared with the encode setter, so
                // the two cannot disagree.
                let scalar_domain = dto_domain_type(f, domain_types, elements);
                let scalar_ty: syn::Type = match scalar_domain {
                    Some(dt) => syn::parse_str(dt).unwrap(),
                    None => r_type.clone(),
                };
                let enc_setter = syn::Ident::new(
                    &domain_encode_setter_name(
                        f,
                        conversions,
                        domain_types,
                        &f_snake,
                        elements,
                        set_reserved,
                    ),
                    span,
                );
                // Arrays and optional scalars keep the wire type: every raw
                // read uses the name the decoder emits.
                let raw_getter = &raw_get;
                if let Some(len) = length {
                    let len_lit = syn::LitInt::new(&len.to_string(), span);
                    // A versioned array stays `[T; N]`: unlike scalars and
                    // composites, its accessor returns a zero-filled array
                    // rather than `Option` when the field predates the acting
                    // version, at both message and group-entry level.
                    struct_fields.push(quote::quote! { pub #f_ident: [#r_type; #len_lit] });
                    from_exprs.push(quote::quote! { #f_ident: dec.#raw_getter() });
                    encode_stmts.push(quote::quote! { enc.#enc_setter(self.#f_ident); });
                } else if f.presence == Presence::Optional {
                    struct_fields.push(quote::quote! { pub #f_ident: Option<#r_type> });
                    from_exprs.push(quote::quote! { #f_ident: dec.#raw_getter() });
                    let refusal = some_null_refusal(f, *prim, &quote::quote! { v }, &path, span);
                    let range_check = dto_range_check_tokens(f, *prim, quote::quote! { v }, span);
                    // `None` writes nothing here: a message DTO applied every
                    // null image first (`apply_nulls`), and a group's `add`
                    // writes an entry's optional null images before its
                    // closure runs.
                    encode_stmts.push(quote::quote! {
                        if let Some(v) = self.#f_ident {
                            #refusal
                            #range_check
                            enc.#enc_setter(v);
                        }
                    });
                } else {
                    // Domain-typed scalars use the fallible domain accessors.
                    // Conversion-only renames the raw flyweight getter to *_wire.
                    if f.since_version > 0 {
                        struct_fields.push(quote::quote! { pub #f_ident: Option<#scalar_ty> });
                        if scalar_domain.is_some() {
                            let field_lit = syn::LitStr::new(&f_snake, span);
                            // The domain getter on a versioned field already yields
                            // `Option<T>` (see `is_optional_domain_field`), so
                            // do not wrap it in `Some(..)`: that would build
                            // `Option<Option<T>>` for an `Option<T>` field.
                            from_exprs.push(quote::quote! {
                                #f_ident: dec.#dom_get().map_err(|_| {
                                    sbe_rt::DecodeError::DomainConversionFailed {
                                        field: #field_lit,
                                        reason: "domain conversion rejected wire value",
                                    }
                                })?
                            });
                            let refusal = conversion_refusal(&path, span);
                            encode_stmts.push(encode_versioned_dto_field(
                                f,
                                &f_ident,
                                &path,
                                quote::quote! {
                                    enc.#enc_setter(v).map_err(#refusal)?;
                                },
                            ));
                        } else {
                            from_exprs.push(quote::quote! { #f_ident: dec.#raw_get() });
                            let range_check =
                                dto_range_check_tokens(f, *prim, quote::quote! { v }, span);
                            encode_stmts.push(encode_versioned_dto_field(
                                f,
                                &f_ident,
                                &path,
                                quote::quote! {
                                    #range_check
                                    enc.#enc_setter(v);
                                },
                            ));
                        }
                    } else {
                        struct_fields.push(quote::quote! { pub #f_ident: #scalar_ty });
                        if scalar_domain.is_some() {
                            let field_lit = syn::LitStr::new(&f_snake, span);
                            from_exprs.push(quote::quote! {
                                #f_ident: dec.#dom_get().map_err(|_| {
                                    sbe_rt::DecodeError::DomainConversionFailed {
                                        field: #field_lit,
                                        reason: "domain conversion rejected wire value",
                                    }
                                })?
                            });
                            let refusal = conversion_refusal(&path, span);
                            encode_stmts.push(quote::quote! {
                                enc.#enc_setter(self.#f_ident).map_err(#refusal)?;
                            });
                        } else {
                            from_exprs.push(quote::quote! { #f_ident: dec.#raw_get() });
                            let range_check = dto_range_check_tokens(
                                f,
                                *prim,
                                quote::quote! { self.#f_ident },
                                span,
                            );
                            encode_stmts.push(quote::quote! {
                                #range_check
                                enc.#enc_setter(self.#f_ident);
                            });
                        }
                    }
                }
            }
            FieldType::Composite {
                name: comp_name, ..
            } => {
                let comp_pascal = to_pascal_case(comp_name);
                let comp_ident = syn::Ident::new(&comp_pascal, span);
                let as_struct_ident = syn::Ident::new(&format!("{f_snake}_value"), span);
                // If a domain type is configured for this composite (e.g.
                // Decimal → rust_decimal::Decimal), the DTO field uses the
                // domain type and reads/writes via the domain accessors.
                let domain_ty = dto_domain_type(f, domain_types, elements);
                let enc_setter = syn::Ident::new(
                    &domain_encode_setter_name(
                        f,
                        conversions,
                        domain_types,
                        &f_snake,
                        elements,
                        set_reserved,
                    ),
                    span,
                );
                let field_ty: proc_macro2::TokenStream = match domain_ty {
                    Some(dt) => {
                        let parsed: syn::Type = syn::parse_str(dt).unwrap();
                        quote::quote! { #parsed }
                    }
                    None => quote::quote! { #comp_ident },
                };
                // Drive-by fix: versioned composites return Option<T> on decoders,
                // so the DTO field must also be optional.
                if f.since_version > 0 {
                    struct_fields.push(quote::quote! { pub #f_ident: Option<#field_ty> });
                    if domain_ty.is_some() {
                        let field_lit = syn::LitStr::new(&f_snake, span);
                        // The domain getter on a versioned field already yields
                        // `Option<T>` (see `is_optional_domain_field`), so do
                        // not wrap it in `Some(..)`: that would build
                        // `Option<Option<T>>` for an `Option<T>` field.
                        from_exprs.push(quote::quote! {
                            #f_ident: dec.#dom_get().map_err(|_| {
                                sbe_rt::DecodeError::DomainConversionFailed {
                                        field: #field_lit,
                                        reason: "domain conversion rejected wire value",
                                    }
                            })?
                        });
                        let refusal = conversion_refusal(&path, span);
                        encode_stmts.push(encode_versioned_dto_field(
                            f,
                            &f_ident,
                            &path,
                            quote::quote! {
                                enc.#enc_setter(v).map_err(#refusal)?;
                            },
                        ));
                    } else {
                        from_exprs.push(quote::quote! { #f_ident: dec.#as_struct_ident() });
                        encode_stmts.push(encode_versioned_dto_field(
                            f,
                            &f_ident,
                            &path,
                            quote::quote! { enc.#enc_setter(v); },
                        ));
                    }
                } else {
                    struct_fields.push(quote::quote! { pub #f_ident: #field_ty });
                    if domain_ty.is_some() {
                        let field_lit = syn::LitStr::new(&f_snake, span);
                        from_exprs.push(quote::quote! {
                            #f_ident: dec.#dom_get().map_err(|_| {
                                sbe_rt::DecodeError::DomainConversionFailed {
                                        field: #field_lit,
                                        reason: "domain conversion rejected wire value",
                                    }
                            })?
                        });
                        let refusal = conversion_refusal(&path, span);
                        encode_stmts.push(quote::quote! {
                            enc.#enc_setter(self.#f_ident).map_err(#refusal)?;
                        });
                    } else {
                        from_exprs.push(quote::quote! { #f_ident: dec.#as_struct_ident() });
                        encode_stmts.push(quote::quote! { enc.#enc_setter(self.#f_ident); });
                    }
                }
            }
            FieldType::Enum {
                name: enum_name, ..
            } => {
                if crate::structured_ir::is_bool_enum(elements, enum_name) {
                    // bool enums → plain bool in DTO, or `Option<bool>` when
                    // version-gated. `{field}_bool` names the decoder getter and the
                    // encoder setter at every shape and location.
                    let get_bool = syn::Ident::new(&format!("{f_snake}_bool"), span);
                    let set_bool = syn::Ident::new(&format!("{f_snake}_bool"), span);
                    // Only version-gating makes the getter `Option`-returning.
                    // `presence="optional"` does not (an optional enum carries
                    // `NullVal` as a variant) and neither does `null_as_option`:
                    // the plain boolean getter rejects `NullVal` either way.
                    if f.since_version > 0 {
                        struct_fields.push(quote::quote! { pub #f_ident: Option<bool> });
                        from_exprs.push(quote::quote! { #f_ident: dec.#get_bool()? });
                        encode_stmts.push(encode_versioned_dto_field(
                            f,
                            &f_ident,
                            &path,
                            quote::quote! { enc.#set_bool(v); },
                        ));
                    } else {
                        struct_fields.push(quote::quote! { pub #f_ident: bool });
                        from_exprs.push(quote::quote! { #f_ident: dec.#get_bool()? });
                        encode_stmts.push(quote::quote! { enc.#set_bool(self.#f_ident); });
                    }
                } else {
                    let type_ident = syn::Ident::new(&to_pascal_case(enum_name), span);
                    // `null_as_option` makes the raw enum accessor return
                    // `Option<T>` regardless of version, so the DTO field must
                    // be optional too, or `from_decoder` would assign
                    // `Option<Model>` to a `Model` field.
                    let accessor_optional =
                        crate::codegen::conversion_helpers::enum_uses_null_as_option(
                            enum_name,
                            null_as_option,
                            all_enums_as_option,
                        );
                    let domain = dto_domain_type(f, domain_types, elements);
                    // The generated `bool` cannot read `NullVal` back, so a
                    // required one refuses `None`, as the `BooleanType` cell
                    // does. `null_as_option` asks for the null.
                    let refuse_none = domain == Some("bool")
                        && generated_bools.contains(enum_name)
                        && f.presence == Presence::Required
                        && !accessor_optional;
                    push_named_type_cell(
                        f,
                        &f_ident,
                        &f_snake,
                        if domain.is_some() {
                            (&dom_get, &dom_set)
                        } else {
                            (&raw_get, &raw_set)
                        },
                        &type_ident,
                        domain,
                        accessor_optional,
                        &path,
                        !refuse_none,
                        span,
                        &mut struct_fields,
                        &mut from_exprs,
                        &mut encode_stmts,
                    );
                }
            }
            FieldType::Set {
                name: enum_name, ..
            } => {
                let type_ident = syn::Ident::new(&to_pascal_case(enum_name), span);
                if let Some(dt) = dto_domain_type(f, domain_types, elements) {
                    push_named_type_cell(
                        f,
                        &f_ident,
                        &f_snake,
                        (&dom_get, &dom_set),
                        &type_ident,
                        Some(dt),
                        false,
                        &path,
                        false,
                        span,
                        &mut struct_fields,
                        &mut from_exprs,
                        &mut encode_stmts,
                    );
                    continue;
                }
                if f.since_version > 0 {
                    struct_fields.push(quote::quote! { pub #f_ident: Option<#type_ident> });
                    encode_stmts.push(encode_versioned_dto_field(
                        f,
                        &f_ident,
                        &path,
                        quote::quote! { enc.#raw_set(v); },
                    ));
                } else {
                    struct_fields.push(quote::quote! { pub #f_ident: #type_ident });
                    encode_stmts.push(quote::quote! { enc.#raw_set(self.#f_ident); });
                }
                from_exprs.push(quote::quote! { #f_ident: dec.#raw_get() });
            }
        }
    }

    for g in groups {
        let g_snake = to_snake_case(&g.name);
        let g_pascal = to_pascal_case(&g.name);
        let g_field_ident = syn::Ident::new(&g_snake, span);
        let entry_domain_ident =
            syn::Ident::new(&format!("{struct_prefix}{g_pascal}EntryDomain"), span);

        let g_scoped = if decoder_name.ends_with("Entry") {
            // Nested group: prefix with parent group's scoped name
            let parent_scoped = decoder_name.trim_end_matches("Entry");
            format!("{parent_scoped}{g_pascal}")
        } else if multi_message {
            format!("{msg_name}{g_pascal}")
        } else {
            g_pascal.clone()
        };

        struct_fields.push(quote::quote! { pub #g_field_ident: Vec<#entry_domain_ident> });
        // Fixed-entry groups (no tail) yield entries directly;
        // tailed-entry groups yield Result<EntryDecoder, _>.
        let has_tail = g.has_dynamic_entries();
        let read = if has_tail {
            quote::quote! {
                dec.#g_field_ident()
                    .map(|g| {
                        g.map(|r| {
                            r.and_then(|entry| #entry_domain_ident::try_from_decoder(entry))
                        })
                        .collect::<Result<Vec<_>, _>>()
                    })
                    .unwrap_or_else(|e| Err(e))?
            }
        } else {
            quote::quote! {
                dec.#g_field_ident()
                    .map(|g| {
                        g.map(#entry_domain_ident::try_from_decoder)
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .unwrap_or_else(|e| Err(e))?
            }
        };
        let read = present_since(g.since_version, read, &quote::quote! { Vec::new() }, span);
        from_exprs.push(quote::quote! { #g_field_ident: #read });

        let (_, _, count_prim) = get_dim_num_layout(elements, &g.dimension_type);
        let count_ty: syn::Type = syn::parse_str(rust_type(count_prim)).unwrap();
        let can_bulk_encode = domain_entry_can_bulk_encode(
            &g.fields,
            &g.groups,
            &g.var_data,
            elements,
            conversions,
            domain_types,
        );
        if can_bulk_encode {
            group_encode_stmts.push(quote::quote! {
                let count = <#count_ty>::try_from(self.#g_field_ident.len()).map_err(|_| {
                    sbe_rt::EncodeError::ValueOutOfRange {
                        field: "group count",
                        min: 0,
                        max: #count_ty::MAX as i128,
                        actual: self.#g_field_ident.len() as i128,
                    }
                })?;
                let enc = enc.#g_field_ident(
                    count,
                    |g| g.bulk_add_domain(&self.#g_field_ident),
                )?;
            });
        } else {
            group_encode_stmts.push(quote::quote! {
                let count = <#count_ty>::try_from(self.#g_field_ident.len()).map_err(|_| {
                    sbe_rt::EncodeError::ValueOutOfRange {
                        field: "group count",
                        min: 0,
                        max: #count_ty::MAX as i128,
                        actual: self.#g_field_ident.len() as i128,
                    }
                })?;
                let enc = enc.#g_field_ident(
                    count,
                    |g| -> Result<(), sbe_rt::EncodeError> {
                        for (index, e) in self.#g_field_ident.iter().enumerate() {
                            g.add(|entry| e.encode_into(entry)).map_err(|error| error.in_entry(index))?;
                        }
                        Ok(())
                    }
                )?;
            });
        }

        let entry_prefix = format!("{struct_prefix}{g_pascal}Entry");
        let entry_decoder_name = format!("{g_scoped}Entry");
        generate_domain_recursive(
            &entry_prefix,
            &entry_decoder_name,
            &g.fields,
            &g.groups,
            &g.var_data,
            elements,
            byte_order,
            multi_message,
            msg_name,
            g.effective_block_length(),
            &conversions,
            domain_types,
            generated_bools,
            domain_var_data,
            true,
            &format!("{path_prefix}{}.", g.name),
            hooks,
            schema,
            &g.extensions,
            null_as_option,
            all_enums_as_option,
            ts,
            span,
        )?;
        if can_bulk_encode {
            let g_encoder_ident = syn::Ident::new(&format!("{g_scoped}Encoder"), span);
            let mut range_checks = proc_macro2::TokenStream::new();
            for f in &g.fields {
                if let FieldType::Primitive(prim, None) = f.field_type {
                    if f.presence != Presence::Constant {
                        let f_ident = syn::Ident::new(&to_snake_case(&f.name), span);
                        range_checks.extend(dto_range_check_tokens(
                            f,
                            prim,
                            quote::quote! { entry.#f_ident },
                            span,
                        ));
                    }
                }
            }
            let slot_writes = domain_bulk_slot_write_tokens(
                &g.fields,
                byte_order,
                span,
                null_as_option,
                all_enums_as_option,
            );
            ts.extend(quote::quote! {
                impl<'a> #g_encoder_ident<'a> {
                    /// Encode flat domain entries with one complete-region bounds check
                    /// and no temporary wire-entry allocation.
                    #[inline]
                    pub fn bulk_add_domain(
                        &mut self,
                        entries: &[#entry_domain_ident],
                    ) -> Result<(), sbe_rt::EncodeError> {
                        self.bulk_add_with(entries, |entry, slot| {
                            #range_checks
                            #slot_writes
                            Ok(())
                        })
                    }
                }
            });
        }
    }

    // Var-data shape from DomainVarData (with_domain_objects argument).
    for vd in var_data {
        let vd_snake = to_snake_case(&vd.name);
        let vd_ident = syn::Ident::new(&vd_snake, span);
        // An absent versioned var-data field reads as empty bytes, so every
        // shape below builds its empty value.
        let vd_read = present_since(
            vd.since_version,
            quote::quote! { dec.#vd_ident() },
            &quote::quote! { Ok(&[][..]) },
            span,
        );
        match domain_var_data {
            crate::config::DomainVarData::Strings => {
                // never manufacture empty/default for invalid UTF-8.
                let field_name_lit = syn::LitStr::new(&vd_snake, span);
                // A schema type `String` would hide this: refused in `gen_schema`.
                struct_fields.push(quote::quote! { pub #vd_ident: String });
                from_exprs.push(quote::quote! {
                    #vd_ident: match #vd_read {
                        Ok(data) => match core::str::from_utf8(data) {
                            Ok(s) => s.to_owned(),
                            Err(error) => {
                                sbe_rt::cold();
                                return Err(sbe_rt::DecodeError::InvalidUtf8 {
                                    field: #field_name_lit,
                                    error,
                                });
                            }
                        },
                        Err(e) => return Err(e),
                    }
                });
                vardata_encode_stmts.push(quote::quote! {
                    let enc = enc.#vd_ident(self.#vd_ident.as_bytes())?;
                });
            }
            crate::config::DomainVarData::Bytes => {
                struct_fields.push(quote::quote! { pub #vd_ident: Vec<u8> });
                from_exprs.push(quote::quote! {
                    #vd_ident: match #vd_read {
                        Ok(data) => data.to_vec(),
                        Err(e) => return Err(e),
                    }
                });
                vardata_encode_stmts.push(quote::quote! {
                    let enc = enc.#vd_ident(&self.#vd_ident)?;
                });
            }
            #[cfg(feature = "compact_str")]
            crate::config::DomainVarData::CompactStrings => {
                let field_name_lit = syn::LitStr::new(&vd_snake, span);
                struct_fields
                    .push(quote::quote! { pub #vd_ident: ergo_sbe::compact_str::CompactString });
                from_exprs.push(quote::quote! {
                    #vd_ident: match #vd_read {
                        Ok(data) => match core::str::from_utf8(data) {
                            Ok(s) => ergo_sbe::compact_str::CompactString::new(s),
                            Err(error) => {
                                sbe_rt::cold();
                                return Err(sbe_rt::DecodeError::InvalidUtf8 {
                                    field: #field_name_lit,
                                    error,
                                });
                            }
                        },
                        Err(e) => return Err(e),
                    }
                });
                vardata_encode_stmts.push(quote::quote! {
                    let enc = enc.#vd_ident(self.#vd_ident.as_bytes())?;
                });
            }
            #[cfg(feature = "smol_str")]
            crate::config::DomainVarData::SmolStrings => {
                let field_name_lit = syn::LitStr::new(&vd_snake, span);
                struct_fields.push(quote::quote! { pub #vd_ident: ergo_sbe::smol_str::SmolStr });
                from_exprs.push(quote::quote! {
                    #vd_ident: match #vd_read {
                        Ok(data) => match core::str::from_utf8(data) {
                            Ok(s) => ergo_sbe::smol_str::SmolStr::new(s),
                            Err(error) => {
                                sbe_rt::cold();
                                return Err(sbe_rt::DecodeError::InvalidUtf8 {
                                    field: #field_name_lit,
                                    error,
                                });
                            }
                        },
                        Err(e) => return Err(e),
                    }
                });
                vardata_encode_stmts.push(quote::quote! {
                    let enc = enc.#vd_ident(self.#vd_ident.as_bytes())?;
                });
            }
            #[cfg(feature = "bytes")]
            crate::config::DomainVarData::BytesCrate => {
                struct_fields.push(quote::quote! { pub #vd_ident: ergo_sbe::bytes::Bytes });
                from_exprs.push(quote::quote! {
                    #vd_ident: match #vd_read {
                        Ok(data) => ergo_sbe::bytes::Bytes::copy_from_slice(data),
                        Err(e) => return Err(e),
                    }
                });
                vardata_encode_stmts.push(quote::quote! {
                    let enc = enc.#vd_ident(&self.#vd_ident)?;
                });
            }
        }
    }

    let encoder_ident = syn::Ident::new(&format!("{decoder_name}Encoder"), span);

    // Only message-level decoders have decode;
    // entry decoders use wrap() and don't get try_from_slice_with_header.
    //
    // Naming: inherent `try_from_decoder` / `try_from_slice_with_header` instead of
    // `TryFrom`/`From`: two distinct fallible sources (flyweight decoder vs
    // framed byte slice + offset). Std `TryFrom` would collapse both into
    // `try_from` and hide which path validates the message header. No infallible
    // `From`/`from`: materialisation can fail on groups, var-data, and converters.
    let try_from_slice_method: proc_macro2::TokenStream = if !is_entry {
        quote::quote! {
            /// Decode from a framed byte slice: validate the message header, then
            /// materialise the full domain object.
            ///
            /// Distinct from [`Self::try_from_decoder`]: this path owns header
            /// validation + offset; that path starts from an already-wrapped decoder.
            /// Named methods (not `TryFrom`/`From`) keep the two sources obvious.
            #[inline]
            pub fn try_from_slice_with_header(
                buf: &[u8],
                message_offset: usize,
            ) -> Result<Self, sbe_rt::DecodeError> {
                Self::try_from_decoder(
                    #decoder_ident::try_decode(buf, message_offset)?,
                )
            }
        }
    } else {
        proc_macro2::TokenStream::new()
    };

    let domain_doc: proc_macro2::TokenStream = if is_entry {
        quote::quote! {
            /// Owned domain object — application-layer counterpart to the flyweight decoder.
            ///
            /// Materialise with [`Self::try_from_decoder`] (from a decoder).
            /// This is an inherent method, not `TryFrom`/`From`: conversion is never
            /// infallible (groups, var-data, converters).
        }
    } else {
        quote::quote! {
            /// Materialise with [`Self::try_from_decoder`] (from a decoder) or
            /// [`Self::try_from_slice_with_header`] (from framed bytes).
            /// These are inherent methods, not `TryFrom`/`From`: there are two fallible
            /// sources, and conversion is never infallible (groups, var-data, converters).
        }
    };

    let try_from_decoder_doc: proc_macro2::TokenStream = if is_entry {
        quote::quote! {
            /// Fallible conversion from a flyweight decoder.
            ///
            /// Propagates decode errors from malformed group entries and var-data
            /// instead of panicking. Prefer this over `From`/`TryFrom`.
        }
    } else {
        quote::quote! {
            /// Fallible conversion from a flyweight decoder.
            ///
            /// Propagates decode errors from malformed group entries and var-data
            /// instead of panicking. Prefer this over `From`/`TryFrom`: the companion
            /// entry point is [`Self::try_from_slice_with_header`] (when generated),
            /// and named methods make the two sources unambiguous.
        }
    };

    ts.extend(quote::quote! {
        /// Owned domain object — application-layer counterpart to the flyweight decoder.
        ///
        #domain_doc
        #[derive(Debug, Clone, PartialEq)]
        pub struct #domain_ident {
            #(#struct_fields),*
        }

        impl #domain_ident {
            #try_from_decoder_doc
            #[inline]
            pub fn try_from_decoder(
                dec: #decoder_ident<'_>,
            ) -> Result<Self, sbe_rt::DecodeError> {
                Ok(Self {
                    #(#from_exprs),*
                })
            }

            #try_from_slice_method
        }
    });

    // Fire hooks for this domain struct (message DTO or entry DTO).
    // Build context including group and var-data field info.
    if !hooks.is_empty() {
        let mut ctx_fields = message_field_infos(fields, domain_types, Some(elements), false);
        // Append synthetic field entries for groups (Vec<EntryDomain>).
        // The generated entry-DTO struct is `{struct_prefix}{Group}EntryDomain`
        // (see the recursion below), so the reported type must carry the same
        // prefix; a bare `Vec<{Group}EntryDomain>` names a type that does not
        // exist.
        for g in groups {
            ctx_fields.push(crate::FieldInfo {
                name: to_snake_case(&g.name),
                rust_type: format!("Vec<{struct_prefix}{}EntryDomain>", to_pascal_case(&g.name)),
                kind: crate::FieldKind::Group,
                offset: None,
                since_version: g.since_version,
                semantic_type: None,
                presence: "required",
                null_value: None,
                deprecated: g.deprecated,
                description: g.description.clone(),
                extensions: g.extensions.clone(),
                schema_name: g.name.clone(),
                accessor: None,
                accessor_type: None,
            });
        }
        // Append synthetic field entries for var-data
        for vd in var_data {
            let vd_ty = match domain_var_data {
                crate::config::DomainVarData::Bytes => "Vec<u8>",
                crate::config::DomainVarData::Strings => "String",
                #[cfg(feature = "compact_str")]
                crate::config::DomainVarData::CompactStrings => {
                    "ergo_sbe::compact_str::CompactString"
                }
                #[cfg(feature = "smol_str")]
                crate::config::DomainVarData::SmolStrings => "ergo_sbe::smol_str::SmolStr",
                #[cfg(feature = "bytes")]
                crate::config::DomainVarData::BytesCrate => "ergo_sbe::bytes::Bytes",
            };
            ctx_fields.push(crate::FieldInfo {
                name: to_snake_case(&vd.name),
                rust_type: vd_ty.to_string(),
                kind: crate::FieldKind::Data,
                offset: None,
                since_version: vd.since_version,
                semantic_type: None,
                presence: "required",
                null_value: None,
                deprecated: vd.deprecated,
                description: vd.description.clone(),
                extensions: vd.extensions.clone(),
                schema_name: vd.name.clone(),
                accessor: None,
                accessor_type: None,
            });
        }
        let ctx = crate::ItemContext::DomainStruct {
            schema,
            extensions: extensions.clone(),
            name: struct_prefix.to_string() + "Domain",
            fields: ctx_fields,
        };
        hooks.run(&ctx, ts)?;
    }

    if is_entry {
        // Entry domains: encode_into for use inside group closures.
        // Dynamic entries (var-data / nested groups) return EntryComplete so
        // group `add` can require a completeness proof (T-19).
        let entry_encoder_ident = syn::Ident::new(&format!("{decoder_name}Encoder"), span);
        let entry_complete_ident = syn::Ident::new(&format!("{decoder_name}Complete"), span);
        let has_entry_tails = !vardata_encode_stmts.is_empty() || !group_encode_stmts.is_empty();
        let encode_body = if has_entry_tails {
            // Fixed fields on &mut EntryEncoder, then consuming tails → Complete.
            quote::quote! {
                #(#encode_stmts)*
                #(#group_encode_stmts)*
                #(#vardata_encode_stmts)*
                Ok(enc)
            }
        } else {
            quote::quote! {
                #(#encode_stmts)*
                Ok(())
            }
        };

        // The caller passes the group's `effective_block_length()`, the stride
        // the entry encoder writes; nested entries are counted below.
        let entry_bl_lit = syn::LitInt::new(&message_block_length.to_string(), span);
        let len_mut = super::runtime::mut_if(!groups.is_empty() || !var_data.is_empty());
        let mut len_stmts = quote::quote! {
            let #len_mut len: usize = #entry_bl_lit;
        };
        let enc_mut = super::runtime::mut_if(!encode_stmts.is_empty());
        for ng in groups {
            let ng_snake = syn::Ident::new(&to_snake_case(&ng.name), span);
            let (_, dim_size, _, _) = get_dimension_info(elements, &ng.dimension_type);
            let ds_lit = syn::LitInt::new(&dim_size.to_string(), span);
            let refuse = domain_count_over_max(elements, &ng.dimension_type, &ng_snake);
            len_stmts.extend(quote::quote! {
                #refuse
                len = len.checked_add(#ds_lit).ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
                for entry in &self.#ng_snake {
                    len = len.checked_add(entry.length_contribution()?).ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
                }
            });
        }
        for vd in var_data {
            let vd_snake = syn::Ident::new(&to_snake_case(&vd.name), span);
            let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
            let ps_lit = syn::LitInt::new(&prefix_size.to_string(), span);
            if let Some(max) = vd.max_length {
                let max_lit = syn::LitInt::new(&max.to_string(), span);
                let vd_name = &vd.name;
                len_stmts.extend(quote::quote! {
                    if self.#vd_snake.len() > #max_lit {
                        sbe_rt::cold();
                        return Err(sbe_rt::EncodeError::VarDataTooLong {
                            field: #vd_name,
                            max_length: #max_lit,
                            actual: self.#vd_snake.len(),
                        });
                    }
                });
            }
            len_stmts.extend(quote::quote! {
                len = len.checked_add(#ps_lit).ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
                len = len.checked_add(self.#vd_snake.len()).ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
            });
        }
        len_stmts.extend(quote::quote! { Ok(len) });

        if has_entry_tails {
            ts.extend(quote::quote! {
                impl #domain_ident {
                    /// Encode this domain entry into a by-value entry encoder,
                    /// returning the completeness proof required by dynamic
                    /// group [`add`](crate).
                    #[inline]
                    pub fn encode_into<'a>(
                        &self,
                        #enc_mut enc: #entry_encoder_ident<'a>,
                    ) -> Result<#entry_complete_ident<'a>, sbe_rt::EncodeError> {
                        #encode_body
                    }

                    /// Compute this entry's contribution to the total encoded length
                    /// (entry block + nested groups + entry var-data).
                    #[inline]
                    pub fn length_contribution(&self) -> Result<usize, sbe_rt::EncodeError> {
                        #len_stmts
                    }
                }
            });
        } else {
            ts.extend(quote::quote! {
                impl #domain_ident {
                    #[inline]
                    pub fn encode_into<'a>(
                        &self,
                        enc: &mut #entry_encoder_ident<'a>,
                    ) -> Result<(), sbe_rt::EncodeError> {
                        #encode_body
                    }

                    /// Compute this entry's contribution to the total encoded length
                    /// (entry block + nested groups + entry var-data).
                    #[inline]
                    pub fn length_contribution(&self) -> Result<usize, sbe_rt::EncodeError> {
                        #len_stmts
                    }
                }
            });
        }

        // Preserve the explicit domain-to-wire conversion helper for callers
        // that build their own wire-entry slices.
        if domain_entry_can_bulk_encode(
            fields,
            groups,
            var_data,
            elements,
            conversions,
            domain_types,
        ) {
            let wire_entry_ident = syn::Ident::new(decoder_name, span);
            let mut wire_fields = proc_macro2::TokenStream::new();
            for f in fields {
                if f.presence == Presence::Constant {
                    continue;
                }
                let f_ident = syn::Ident::new(&to_snake_case(&f.name), span);
                let value = match &f.field_type {
                    FieldType::Enum {
                        name: enum_name, ..
                    } if enum_uses_null_as_option(
                        enum_name,
                        null_as_option,
                        all_enums_as_option,
                    ) =>
                    {
                        let type_ident = syn::Ident::new(&to_pascal_case(enum_name), span);
                        dto_enum_or_null(&quote::quote! { self }, &f_ident, &type_ident)
                    }
                    _ => quote::quote! { self.#f_ident },
                };
                wire_fields.extend(quote::quote! {
                    #f_ident: #value,
                });
            }
            ts.extend(quote::quote! {
                impl #domain_ident {
                    /// Convert to the wire entry struct for bulk encoding.
                    #[must_use = "the converted wire entry is unused; ignoring it skips encoding"]
                    #[inline]
                    pub fn to_wire_entry(&self) -> #wire_entry_ident {
                        #wire_entry_ident {
                            #wire_fields
                        }
                    }
                }
            });
        }
    } else {
        // Only a scalar with a null and a versioned field are skipped on
        // `None`; an enum, set or composite has its null on its type.
        let has_optional = fields.iter().any(|f| {
            f.presence == Presence::Optional && (f.null_value.is_some() || f.since_version > 0)
        });
        let nullify = if has_optional {
            quote::quote! { enc.apply_nulls(); }
        } else {
            quote::quote! {}
        };
        // Use the schema-declared padded block length, not the last field's
        // extent: the schema may include trailing padding or future-version
        // reservation beyond the last field's offset + size.
        let block_len = message_block_length;
        let bl_lit = syn::LitInt::new(&block_len.to_string(), span);
        let len_mut = super::runtime::mut_if(!groups.is_empty() || !var_data.is_empty());
        let mut msg_len_stmts = quote::quote! {
            let #len_mut len: usize = #bl_lit;
        };
        let enc_mut = super::runtime::mut_if(!encode_stmts.is_empty() || !nullify.is_empty());
        for g in groups {
            let g_snake = syn::Ident::new(&to_snake_case(&g.name), span);
            let (_, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
            let ds_lit = syn::LitInt::new(&dim_size.to_string(), span);
            let refuse = domain_count_over_max(elements, &g.dimension_type, &g_snake);
            msg_len_stmts.extend(quote::quote! {
                #refuse
                len = len.checked_add(#ds_lit).ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
                for entry in &self.#g_snake {
                    len = len.checked_add(entry.length_contribution()?).ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
                }
            });
        }
        for vd in var_data {
            let vd_snake = syn::Ident::new(&to_snake_case(&vd.name), span);
            let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
            let ps_lit = syn::LitInt::new(&prefix_size.to_string(), span);
            if let Some(max) = vd.max_length {
                let max_lit = syn::LitInt::new(&max.to_string(), span);
                let vd_name = &vd.name;
                msg_len_stmts.extend(quote::quote! {
                    if self.#vd_snake.len() > #max_lit {
                        sbe_rt::cold();
                        return Err(sbe_rt::EncodeError::VarDataTooLong {
                            field: #vd_name,
                            max_length: #max_lit,
                            actual: self.#vd_snake.len(),
                        });
                    }
                });
            }
            msg_len_stmts.extend(quote::quote! {
                len = len.checked_add(#ps_lit).ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
                len = len.checked_add(self.#vd_snake.len()).ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
            });
        }
        msg_len_stmts.extend(quote::quote! { Ok(len) });
        let has_tail = !group_encode_stmts.is_empty() || !vardata_encode_stmts.is_empty();
        let encode_body = if has_tail {
            // Domain encode writes fixed fields via individual setters, then
            // seals FieldsUnfixed → FieldsFixed so ordered group/var-data tails
            // unlock (same typestate gate as the public `fixed()` path).
            quote::quote! {
                let #enc_mut enc = #encoder_ident::try_wrap_and_apply_header(buf, 0)?;
                #nullify
                #(#encode_stmts)*
                let enc: #encoder_ident<'_, sbe_rt::HeaderPresent, sbe_rt::FieldsFixed, true> = #encoder_ident {
                    buf: enc.buf,
                    msg_offset: enc.msg_offset,
                    offset: enc.offset,
                    _header: core::marker::PhantomData,
                    _fields: core::marker::PhantomData,
                };
                #(#group_encode_stmts)*
                #(#vardata_encode_stmts)*
                Ok(enc.encoded_length() + #encoder_ident::HEADER_LENGTH)
            }
        } else {
            // Fixed-only: setters stay on FieldsUnfixed. Length is the const
            // frame size, because `encoded_length*` is only on FieldsFixed.
            quote::quote! {
                let #enc_mut enc = #encoder_ident::try_wrap_and_apply_header(buf, 0)?;
                #nullify
                #(#encode_stmts)*
                let _ = enc;
                Ok(#encoder_ident::ENCODED_LENGTH)
            }
        };
        ts.extend(quote::quote! {
            impl #domain_ident {
                #[inline]
                pub fn encode(&self, buf: &mut [u8]) -> Result<usize, sbe_rt::EncodeError> {
                    #encode_body
                }

                /// Compute the exact SBE message **body** length (no header)
                /// from this domain object. [`Self::encode`] always writes
                /// the header too, so its return value is
                /// [`Self::encoded_length_with_header`], not this — sizing a
                /// buffer from `encoded_length()` alone under-allocates by
                /// the message header size.
                #[inline]
                pub fn encoded_length(&self) -> Result<usize, sbe_rt::EncodeError> {
                    #msg_len_stmts
                }

                /// Compute the exact buffer size [`Self::encode`] needs and
                /// exactly what it returns on success, for both fixed and
                /// dynamic (group/var-data-bearing) messages.
                #[inline]
                pub fn encoded_length_with_header(&self) -> Result<usize, sbe_rt::EncodeError> {
                    Ok(self.encoded_length()? + #encoder_ident::HEADER_LENGTH)
                }
            }
        });
    }
    Ok(())
}

// ── Source traits (`with_source_traits`) ─────────────────────────────────
//
// A `{Message}Source` trait per message and an `{Group}EntrySource` per
// repeating group: getters an application type implements so the encoder
// can write it with `encode_from`, through the same setters and tail stages a
// hand-written encode uses. Fixed getters return what the field's
// `*FixedFields` entry holds (or its domain type), groups return an
// `ExactSizeIterator` of entry sources, var-data returns `&[u8]`; nothing is
// collected, so encoding allocates nothing.

/// Names of every source trait generated for `msg`, message first.
pub(crate) fn source_trait_names(msg: &MessageStructure, multi_message: bool) -> Vec<String> {
    fn entries(scope: &str, groups: &[MessageGroup], out: &mut Vec<String>) {
        for g in groups {
            let scoped = format!("{scope}{}", to_pascal_case(&g.name));
            out.push(format!("{scoped}EntrySource"));
            entries(&scoped, &g.groups, out);
        }
    }
    let name = to_pascal_case(&msg.name);
    let mut out = vec![format!("{name}Source")];
    entries(
        if multi_message { &name } else { "" },
        &msg.groups,
        &mut out,
    );
    out
}

/// The type a fixed-field getter returns: the field's `*FixedFields` type
/// (`Option` when `presence="optional"`), or its domain type.
///
/// The domain decision is [`dto_domain_type`], the same predicate the DTO
/// field type and the encode setter use. `find_domain_type` would type an
/// optional scalar's getter with the domain type while `source_fixed_writes`
/// writes it through the raw setter, and the Source impl would not compile.
fn source_getter_type(
    f: &MessageField,
    domain_types: &[(crate::ConversionSelector, String)],
    elements: &SchemaElements,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    let inner = match dto_domain_type(f, domain_types, elements) {
        Some(dt) => {
            let ty: syn::Type = syn::parse_str(dt).expect("validated domain type path");
            quote::quote! { #ty }
        }
        None => {
            let ty = super::field_type::field_type_ident(&f.field_type, span);
            quote::quote! { #ty }
        }
    };
    if f.presence == Presence::Optional {
        quote::quote! { Option<#inner> }
    } else {
        inner
    }
}

/// Write every non-constant fixed field from `src` on `receiver` (an encoder
/// or entry encoder). Domain-typed fields go through their domain setter,
/// primitive scalars get the schema range check the DTO applies, and an
/// absent optional writes its null image, as `fixed()` does.
fn source_fixed_writes(
    fields: &[MessageField],
    receiver: &proc_macro2::TokenStream,
    buf_expr: &syn::Expr,
    base_offset: &proc_macro2::TokenStream,
    reserved: &[&str],
    owner: &str,
    path_prefix: &str,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    byte_order: ByteOrder,
    elements: &SchemaElements,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    let mut writes = proc_macro2::TokenStream::new();
    for f in fields {
        if f.presence == Presence::Constant {
            continue;
        }
        let snake = to_snake_case(&f.name);
        let getter = syn::Ident::new(&snake, span);
        let path = format!("{path_prefix}{}", f.name);
        let write_some =
            if super::conversion_helpers::dto_domain_type(f, domain_types, elements).is_some() {
                let setter = domain_accessor_ident(&snake, reserved);
                let refusal = conversion_refusal(&path, span);
                quote::quote! {
                    #receiver.#setter(v).map_err(#refusal)?;
                }
            } else {
                let wire_name =
                    field_has_conversion_free(f, conversions).then(|| format!("{snake}_wire"));
                let setter =
                    super::conversion_helpers::resolve_field_ident(&snake, &wire_name, reserved);
                let checks = match f.field_type {
                    FieldType::Primitive(prim, None) => {
                        let value = quote::quote! { v };
                        let refusal = (f.presence == Presence::Optional)
                            .then(|| some_null_refusal(f, prim, &value, &path, span));
                        let range_check = dto_range_check_tokens(f, prim, value, span);
                        quote::quote! { #refusal #range_check }
                    }
                    _ => proc_macro2::TokenStream::new(),
                };
                quote::quote! {
                    #checks
                    #receiver.#setter(v);
                }
            };
        if f.presence == Presence::Optional {
            let off = syn::LitInt::new(&f.offset.to_string(), span);
            let abs = quote::quote! { #base_offset + #off };
            let null_write = match super::nullification::null_image_stmts_for_field(
                f, abs, buf_expr, byte_order, elements,
            ) {
                Ok(Some(ts)) => ts,
                Ok(None) => proc_macro2::TokenStream::new(),
                Err(reason) => {
                    let msg = syn::LitStr::new(
                        &format!(
                            "cannot derive null image for optional field '{}' on '{owner}': {reason}",
                            f.name
                        ),
                        span,
                    );
                    quote::quote! { compile_error!(#msg); }
                }
            };
            writes.extend(quote::quote! {
                match src.#getter() {
                    Some(v) => { #write_some }
                    None => { #null_write }
                }
            });
        } else {
            writes.extend(quote::quote! {
                {
                    let v = src.#getter();
                    #write_some
                }
            });
        }
    }
    writes
}

/// Whether any field takes a write, so the writer must be bound `mut`.
fn has_fixed_writes(fields: &[MessageField]) -> bool {
    fields.iter().any(|f| f.presence != Presence::Constant)
}

/// Private helpers for one group's entries, named after its scoped name.
fn source_entry_fn_idents(scoped: &str, span: proc_macro2::Span) -> (syn::Ident, syn::Ident) {
    let snake = to_snake_case(scoped);
    (
        syn::Ident::new(&format!("__encode_{snake}_entry_from"), span),
        syn::Ident::new(&format!("__{snake}_entry_length_from"), span),
    )
}

/// A DTO's `encoded_length` refuses a group the encoder refuses: more entries
/// in `self.<field>` than the declared `numInGroup` `maxValue`.
fn domain_count_over_max(
    elements: &SchemaElements,
    dim_type: &str,
    field: &syn::Ident,
) -> proc_macro2::TokenStream {
    let count = quote::quote! { self.#field.len() };
    match super::group_encoder::declared_count_overflow(elements, dim_type, &count) {
        Some((over, error)) => quote::quote! {
            if #over {
                sbe_rt::cold();
                return Err(#error);
            }
        },
        None => proc_macro2::TokenStream::new(),
    }
}

/// The `numInGroup` a source's iterator length becomes, or the typed error
/// when it does not fit.
fn source_group_count(
    g: &MessageGroup,
    entries: &syn::Ident,
    elements: &SchemaElements,
    span: proc_macro2::Span,
) -> (syn::Type, proc_macro2::TokenStream) {
    let (_, _, count_prim) = get_dim_num_layout(elements, &g.dimension_type);
    let count_ty: syn::Type = syn::parse_str(rust_type(count_prim)).expect("primitive type");
    let name_lit = syn::LitStr::new(&g.name, span);
    let checked = quote::quote! {
        <#count_ty>::try_from(#entries.len()).map_err(|_| sbe_rt::EncodeError::ValueOutOfRange {
            field: #name_lit,
            min: 0,
            max: #count_ty::MAX as i128,
            actual: #entries.len() as i128,
        })?
    };
    // The length and the encode from a source refuse a count the encoder refuses.
    let count = match super::group_encoder::declared_count_overflow(
        elements,
        &g.dimension_type,
        &quote::quote! { __count },
    ) {
        Some((over, error)) => quote::quote! {{
            let __count = #checked;
            if #over {
                sbe_rt::cold();
                return Err(#error);
            }
            __count
        }},
        None => checked,
    };
    (count_ty, count)
}

/// Group and var-data writes on the consuming stage `enc`, in wire order.
/// A refusal inside an entry gains that entry's index.
fn source_tail_writes(
    scope: &str,
    groups: &[MessageGroup],
    var_data: &[MessageVarData],
    elements: &SchemaElements,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    let mut writes = proc_macro2::TokenStream::new();
    let entries = syn::Ident::new("__entries", span);
    for g in groups {
        let scoped = format!("{scope}{}", to_pascal_case(&g.name));
        let g_ident = syn::Ident::new(&to_snake_case(&g.name), span);
        let (entry_fn, _) = source_entry_fn_idents(&scoped, span);
        let (_, count) = source_group_count(g, &entries, elements, span);
        writes.extend(quote::quote! {
            let #entries = src.#g_ident();
            let __count = #count;
            let enc = enc.#g_ident(__count, |__group| {
                for (__index, __entry) in #entries.enumerate() {
                    __group
                        .add(|__enc| #entry_fn(__enc, &__entry))
                        .map_err(|__error| __error.in_entry(__index))?;
                }
                Ok(())
            })?;
        });
    }
    for vd in var_data {
        let vd_ident = syn::Ident::new(&to_snake_case(&vd.name), span);
        writes.extend(quote::quote! {
            let enc = enc.#vd_ident(src.#vd_ident())?;
        });
    }
    writes
}

/// Length of the groups and var-data `src` would write, added to `len`,
/// with the same count and var-data limits the encoder enforces.
fn source_tail_lengths(
    scope: &str,
    groups: &[MessageGroup],
    var_data: &[MessageVarData],
    elements: &SchemaElements,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    let mut stmts = proc_macro2::TokenStream::new();
    let overflow = quote::quote! { .ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)? };
    let entries = syn::Ident::new("__entries", span);
    for g in groups {
        let scoped = format!("{scope}{}", to_pascal_case(&g.name));
        let g_ident = syn::Ident::new(&to_snake_case(&g.name), span);
        let (_, length_fn) = source_entry_fn_idents(&scoped, span);
        let (_, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
        let dim_lit = syn::LitInt::new(&dim_size.to_string(), span);
        let (_, count) = source_group_count(g, &entries, elements, span);
        stmts.extend(quote::quote! {
            let #entries = src.#g_ident();
            let _ = #count;
            len = len.checked_add(#dim_lit)#overflow;
            for __entry in #entries {
                len = len.checked_add(#length_fn(&__entry)?)#overflow;
            }
        });
    }
    for vd in var_data {
        let vd_ident = syn::Ident::new(&to_snake_case(&vd.name), span);
        let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
        let prefix_lit = syn::LitInt::new(&prefix_size.to_string(), span);
        let max_check = vd.max_length.map(|max| {
            let max_lit = syn::LitInt::new(&max.to_string(), span);
            let name_lit = syn::LitStr::new(&vd.name, span);
            quote::quote! {
                if __data.len() > #max_lit {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::VarDataTooLong {
                        field: #name_lit,
                        max_length: #max_lit,
                        actual: __data.len(),
                    });
                }
            }
        });
        stmts.extend(quote::quote! {
            let __data = src.#vd_ident();
            #max_check
            len = len.checked_add(#prefix_lit)#overflow;
            len = len.checked_add(__data.len())#overflow;
        });
    }
    stmts
}

/// Getter declarations for a field list plus its groups and var-data.
fn source_trait_methods(
    scope: &str,
    fields: &[MessageField],
    groups: &[MessageGroup],
    var_data: &[MessageVarData],
    domain_types: &[(crate::ConversionSelector, String)],
    elements: &SchemaElements,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    let mut methods = proc_macro2::TokenStream::new();
    for f in fields {
        if f.presence == Presence::Constant {
            continue;
        }
        let getter = syn::Ident::new(&to_snake_case(&f.name), span);
        let ty = source_getter_type(f, domain_types, elements, span);
        let doc = super::runtime::doc_lines_tokens(&match &f.description {
            Some(d) => format!(" `{}`: {}", f.name, d.trim()),
            None => format!(" The `{}` field.", f.name),
        });
        methods.extend(quote::quote! {
            #doc
            fn #getter(&self) -> #ty;
        });
    }
    for g in groups {
        let scoped = format!("{scope}{}", to_pascal_case(&g.name));
        let entry_trait = syn::Ident::new(&format!("{scoped}EntrySource"), span);
        let getter = syn::Ident::new(&to_snake_case(&g.name), span);
        let doc = super::runtime::doc_lines_tokens(&format!(
            " The `{}` entries, in wire order. `len()` is the count the group \
             header carries: an iterator that yields another number of entries \
             is an encode error.",
            g.name
        ));
        methods.extend(quote::quote! {
            #doc
            fn #getter(&self) -> impl ExactSizeIterator<Item = impl #entry_trait>;
        });
    }
    for vd in var_data {
        let getter = syn::Ident::new(&to_snake_case(&vd.name), span);
        let doc = super::runtime::doc_lines_tokens(&format!(" The `{}` bytes.", vd.name));
        methods.extend(quote::quote! {
            #doc
            fn #getter(&self) -> &[u8];
        });
    }
    methods
}

/// Entry traits, their reference blanket impls and the private encode /
/// length helpers, for `groups` and everything nested in them.
fn source_entry_items(
    scope: &str,
    path_prefix: &str,
    // Which private helpers the message's `encode_from` and sizing helper
    // call: none for one this message left out.
    (emit_encode, emit_length): (bool, bool),
    groups: &[MessageGroup],
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    byte_order: ByteOrder,
    elements: &SchemaElements,
    span: proc_macro2::Span,
    ts: &mut proc_macro2::TokenStream,
) {
    for g in groups {
        let scoped = format!("{scope}{}", to_pascal_case(&g.name));
        let entry_path = format!("{path_prefix}{}.", g.name);
        let entry_trait = syn::Ident::new(&format!("{scoped}EntrySource"), span);
        let entry_enc = syn::Ident::new(&format!("{scoped}EntryEncoder"), span);
        let entry_complete = syn::Ident::new(&format!("{scoped}EntryComplete"), span);
        let (encode_fn, length_fn) = source_entry_fn_idents(&scoped, span);
        let methods = source_trait_methods(
            &scoped,
            &g.fields,
            &g.groups,
            &g.var_data,
            domain_types,
            elements,
            span,
        );

        // `&T` forwards, so `self.items.iter()` is a valid group getter.
        let mut forwards = proc_macro2::TokenStream::new();
        for f in &g.fields {
            if f.presence == Presence::Constant {
                continue;
            }
            let getter = syn::Ident::new(&to_snake_case(&f.name), span);
            let ty = source_getter_type(f, domain_types, elements, span);
            forwards.extend(quote::quote! {
                #[inline]
                fn #getter(&self) -> #ty { (**self).#getter() }
            });
        }
        for ng in &g.groups {
            let nested_trait = syn::Ident::new(
                &format!("{scoped}{}EntrySource", to_pascal_case(&ng.name)),
                span,
            );
            let getter = syn::Ident::new(&to_snake_case(&ng.name), span);
            forwards.extend(quote::quote! {
                #[inline]
                fn #getter(&self) -> impl ExactSizeIterator<Item = impl #nested_trait> {
                    (**self).#getter()
                }
            });
        }
        for vd in &g.var_data {
            let getter = syn::Ident::new(&to_snake_case(&vd.name), span);
            forwards.extend(quote::quote! {
                #[inline]
                fn #getter(&self) -> &[u8] { (**self).#getter() }
            });
        }

        let trait_doc = super::runtime::doc_lines_tokens(&format!(
            " One `{}` entry read by getters, which `encode_from` writes \
             through [`{entry_enc}`].",
            g.name
        ));
        ts.extend(quote::quote! {
            #trait_doc
            pub trait #entry_trait {
                #methods
            }

            impl<T: #entry_trait + ?Sized> #entry_trait for &T {
                #forwards
            }
        });

        let receiver = quote::quote! { enc };
        // A fixed-stride entry encoder owns exactly its block; a dynamic one
        // walks the group buffer from `entry_start`.
        let (buf_expr, base): (syn::Expr, proc_macro2::TokenStream) = if g.has_fixed_stride() {
            (syn::parse_quote!(enc.block), quote::quote! { 0 })
        } else {
            (
                syn::parse_quote!(enc.buf),
                quote::quote! { enc.entry_start },
            )
        };
        let fixed = source_fixed_writes(
            &g.fields,
            &receiver,
            &buf_expr,
            &base,
            &[],
            &scoped,
            &entry_path,
            conversions,
            domain_types,
            byte_order,
            elements,
            span,
        );
        let block_lit = syn::LitInt::new(&g.effective_block_length().to_string(), span);
        if g.has_fixed_stride() {
            if emit_encode {
                ts.extend(quote::quote! {
                    #[inline]
                    fn #encode_fn<S: #entry_trait + ?Sized>(
                        enc: &mut #entry_enc<'_>,
                        src: &S,
                    ) -> Result<(), sbe_rt::EncodeError> {
                        #fixed
                        Ok(())
                    }
                });
            }
            if emit_length {
                ts.extend(quote::quote! {
                    #[inline]
                    fn #length_fn<S: #entry_trait + ?Sized>(
                        _src: &S,
                    ) -> Result<usize, sbe_rt::EncodeError> {
                        Ok(#block_lit)
                    }
                });
            }
        } else {
            let tails = source_tail_writes(&scoped, &g.groups, &g.var_data, elements, span);
            let lengths = source_tail_lengths(&scoped, &g.groups, &g.var_data, elements, span);
            let enc_binding = if has_fixed_writes(&g.fields) {
                quote::quote! { mut enc }
            } else {
                quote::quote! { enc }
            };
            if emit_encode {
                ts.extend(quote::quote! {
                    #[inline]
                    fn #encode_fn<'b, S: #entry_trait + ?Sized>(
                        #enc_binding: #entry_enc<'b>,
                        src: &S,
                    ) -> Result<#entry_complete<'b>, sbe_rt::EncodeError> {
                        #fixed
                        #tails
                        Ok(enc)
                    }
                });
            }
            if emit_length {
                ts.extend(quote::quote! {
                    #[inline]
                    fn #length_fn<S: #entry_trait + ?Sized>(
                        src: &S,
                    ) -> Result<usize, sbe_rt::EncodeError> {
                        let mut len: usize = #block_lit;
                        #lengths
                        Ok(len)
                    }
                });
            }
        }
        source_entry_items(
            &scoped,
            &entry_path,
            (emit_encode, emit_length),
            &g.groups,
            conversions,
            domain_types,
            byte_order,
            elements,
            span,
            ts,
        );
    }
}

/// `{Message}Source`, its entry traits, and the encoder's `encode_from` /
/// `encoded_length_with_header_from`.
pub(crate) fn generate_source_traits(
    msg: &MessageStructure,
    elements: &SchemaElements,
    byte_order: ByteOrder,
    multi_message: bool,
    header_type: &str,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let name = to_pascal_case(&msg.name);
    let scope = if multi_message { name.as_str() } else { "" };
    let trait_ident = syn::Ident::new(&format!("{name}Source"), span);
    let enc = syn::Ident::new(&format!("{name}Encoder"), span);
    let header_size = elements
        .composites
        .iter()
        .find(|c| c[0].name == header_type)
        .and_then(|c| c[0].encoding.offset)
        .unwrap_or(8);
    let header_lit = syn::LitInt::new(&header_size.to_string(), span);

    // A field or first tail that owns a helper's name keeps it, and the
    // helper is left out of this message (`encoder_helper_ident`).
    let encode_from_ident = encoder_helper_ident("encode_from", msg, conversions, domain_types);
    let length_ident = encoder_helper_ident(
        "encoded_length_with_header_from",
        msg,
        conversions,
        domain_types,
    );

    let mut ts = proc_macro2::TokenStream::new();
    let methods = source_trait_methods(
        scope,
        &msg.fields,
        &msg.groups,
        &msg.var_data,
        domain_types,
        elements,
        span,
    );
    // Without the helper, the docs say why instead of naming it.
    let no_helper = format!(
        "`{enc}` has no `encode_from` helper: this message's own field or first \
         tail is named `encode_from` and keeps that name."
    );
    let summary = if encode_from_ident.is_some() {
        format!(
            " A `{name}` message read by getters, so an application type can be \
             encoded with [`{enc}::encode_from`]: no DTO, no allocation."
        )
    } else {
        format!(" A `{name}` message read by getters. {no_helper}")
    };
    let trait_doc = super::runtime::doc_lines_tokens(&format!(
        "{summary}\n\
         \n\
         One getter per field in wire order. A schema that gains a field gains \
         a getter, so every implementation stops compiling until it provides one."
    ));
    ts.extend(quote::quote! {
        #trait_doc
        pub trait #trait_ident {
            #methods
        }
    });
    source_entry_items(
        scope,
        "",
        (encode_from_ident.is_some(), length_ident.is_some()),
        &msg.groups,
        conversions,
        domain_types,
        byte_order,
        elements,
        span,
        &mut ts,
    );

    let receiver = quote::quote! { self };
    let buf_expr: syn::Expr = syn::parse_quote!(self.buf);
    let base = quote::quote! { self.msg_offset + #header_lit };
    let fixed = source_fixed_writes(
        &msg.fields,
        &receiver,
        &buf_expr,
        &base,
        ENCODER_RESERVED,
        &name,
        "",
        conversions,
        domain_types,
        byte_order,
        elements,
        span,
    );
    let has_tails = !msg.groups.is_empty() || !msg.var_data.is_empty();
    let terminal = if has_tails {
        let complete = syn::Ident::new(&format!("{name}Complete"), span);
        quote::quote! { #complete<'a, H, CHECKED> }
    } else {
        quote::quote! { #enc<'a, H, sbe_rt::FieldsFixed, CHECKED> }
    };
    let tails = source_tail_writes(scope, &msg.groups, &msg.var_data, elements, span);
    let lengths = source_tail_lengths(scope, &msg.groups, &msg.var_data, elements, span);
    let len_binding = if has_tails {
        quote::quote! { let mut len: usize = Self::HEADER_LENGTH + Self::BLOCK_LENGTH; }
    } else {
        quote::quote! { let len: usize = Self::HEADER_LENGTH + Self::BLOCK_LENGTH; let _ = src; }
    };
    let self_binding = if has_fixed_writes(&msg.fields) {
        quote::quote! { mut self }
    } else {
        quote::quote! { self }
    };
    let encode_doc = super::runtime::doc_lines_tokens(
        " Write every field of `src` in wire order — fixed block, groups, \
         var-data — and return the finished stage.\n\
         \n\
         An absent optional field writes its null value, as `fixed()` does. \
         Errors are the encoder's own, plus `SomeNullValue` for `Some` of a \
         field's null value (NaN for a float), `Conversion` for a value its \
         domain conversion refused (with the field's path and the \
         conversion's error), and `ValueOutOfRange` for a group longer than \
         its count type or a value outside a `minValue` / `maxValue` the schema declares.",
    );
    let length_doc = super::runtime::doc_lines_tokens(&if encode_from_ident.is_some() {
        format!(
            " The exact frame length, header included, that [`{enc}::encode_from`] \
             writes for `src`: the size of the claim or buffer to encode it into."
        )
    } else {
        format!(
            " The exact frame length, header included, of `src` as one `{name}` \
             frame: the size of the claim or buffer to encode it into. {no_helper}"
        )
    });
    if let Some(encode_from) = encode_from_ident {
        ts.extend(quote::quote! {
            impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #enc<'a, H, sbe_rt::FieldsUnfixed, CHECKED> {
                #encode_doc
                #[inline]
                pub fn #encode_from<S: #trait_ident + ?Sized>(
                    #self_binding,
                    src: &S,
                ) -> Result<#terminal, sbe_rt::EncodeError> {
                    #fixed
                    let enc = #enc {
                        buf: self.buf,
                        msg_offset: self.msg_offset,
                        offset: self.offset,
                        _header: core::marker::PhantomData,
                        _fields: core::marker::PhantomData::<sbe_rt::FieldsFixed>,
                    };
                    #tails
                    Ok(enc)
                }
            }
        });
    }
    if let Some(length) = length_ident {
        ts.extend(quote::quote! {
            impl<'a> #enc<'a> {
                #length_doc
                #[inline]
                pub fn #length<S: #trait_ident + ?Sized>(
                    src: &S,
                ) -> Result<usize, sbe_rt::EncodeError> {
                    #len_binding
                    #lengths
                    Ok(len)
                }
            }
        });
    }
    ts
}
