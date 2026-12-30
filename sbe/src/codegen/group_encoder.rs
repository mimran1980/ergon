//! Group encoder codegen.
//!
//! `generate_group_encoder` emits the repeating-group encoder and its entry
//! encoder (recursively, for nested groups) for one `MessageGroup`.

use crate::ir::{ByteOrder, Presence, PrimitiveType};
use crate::structured_ir::{
    FieldType, MessageGroup, SchemaElements, get_dim_block_layout, get_dim_num_declared_max,
    get_dim_num_layout, get_dimension_info, get_vardata_info, rust_type,
};

use super::conversion_helpers::{
    FixedArrayTextKind, bool_accessor_ident, field_has_conversion_free, fixed_array_text_kind,
    owner_accessor_names,
};
use super::field_type::field_type_ident;
use super::message_encoder::vardata_encode_str_setter;
use super::runtime::{to_pascal_case, to_snake_case};

/// The rustdoc line for the `CHECKED` parameter of an encoder or group encoder.
pub(crate) const CHECKED_DOC: &str = "`CHECKED` is `true` on every encoder safe code can build. `false` is the unchecked tier, reached only from `unsafe` `wrap_*_unchecked`: its fixed-size groups trust the group's extent in the buffer, but every entry is still carved from that extent with a length check.";

/// The most entries a group may hold, as a typed constant: the dimension's
/// declared `numInGroup` `maxValue`, else the count type's `MAX`.
pub(crate) fn count_max_tokens(
    elements: &SchemaElements,
    dim_type: &str,
    count_ty: &syn::Type,
) -> proc_macro2::TokenStream {
    let (_, _, prim) = get_dim_num_layout(elements, dim_type);
    match get_dim_num_declared_max(elements, dim_type) {
        Some(max) => {
            let lit = syn::LitInt::new(
                &format!("{max}{}", rust_type(prim)),
                proc_macro2::Span::call_site(),
            );
            quote::quote! { #lit }
        }
        None => quote::quote! { #count_ty::MAX },
    }
}

/// For a dimension that declares a `numInGroup` `maxValue` below its count
/// type's maximum: `(over, error)`, the test that the integer expression `count`
/// is over it and the `GroupCountOverflow` that reports it, both usable in a
/// `const fn`. `None` otherwise, so a schema without one pays nothing. Every
/// encoder and length helper that takes a count uses this one rule.
pub(crate) fn declared_count_overflow(
    elements: &SchemaElements,
    g: &MessageGroup,
    count: &proc_macro2::TokenStream,
) -> Option<(proc_macro2::TokenStream, proc_macro2::TokenStream)> {
    let max = get_dim_num_declared_max(elements, &g.dimension_type)?;
    let maximum = u32::try_from(max).unwrap_or(u32::MAX);
    let group = &g.name;
    Some((
        quote::quote! { (#count as u64) > #max },
        quote::quote! {
            sbe_rt::EncodeError::GroupCountOverflow {
                group: #group,
                maximum: #maximum,
                actual: if (#count as u64) > u32::MAX as u64 { u32::MAX } else { #count as u32 },
            }
        },
    ))
}

/// `GroupCountOverflow` for an encoder method's `count` over the declared
/// `numInGroup` `maxValue`. `checked_only`: the unchecked tier trusts the count
/// (its safety contract), asserted in debug builds only. Empty when no maximum
/// below the count type's own is declared.
pub(crate) fn count_max_check(
    elements: &SchemaElements,
    g: &MessageGroup,
    checked_only: bool,
) -> proc_macro2::TokenStream {
    let Some((over, error)) = declared_count_overflow(elements, g, &quote::quote! { count }) else {
        return proc_macro2::TokenStream::new();
    };
    let refuse = quote::quote! {
        if #over {
            sbe_rt::cold();
            return Err(#error.into());
        }
    };
    if checked_only {
        quote::quote! {
            if CHECKED {
                #refuse
            } else {
                debug_assert!(!(#over), "unchecked group: count over the numInGroup maxValue");
            }
        }
    } else {
        refuse
    }
}

/// The entry count a fixed-stride group's extent check multiplies by its block,
/// as a `usize` expression over the generated `count`. A zero-width entry takes
/// no bytes at any count, so it passes `0`: a `uint64` count past a 32-bit
/// `usize` is valid there and must not be refused by the conversion.
pub(crate) fn extent_count(g: &MessageGroup) -> proc_macro2::TokenStream {
    if g.effective_block_length() == 0 {
        quote::quote! { 0 }
    } else {
        quote::quote! { sbe_rt::count_to_usize(count as u64)? }
    }
}

/// What [`group_from_method`] needs to name one group's types.
pub(crate) struct GroupFromSpec {
    /// The group's name in the schema, for errors.
    pub name: String,
    /// The group's snake-case method name (`levels`); `_from` is added to it.
    pub snake: String,
    /// The group's scoped PascalCase name: `{scoped}Entry`, `{scoped}EntryEncoder`, `{scoped}EntryComplete`.
    pub scoped: String,
    /// The most entries the group may hold, from [`count_max_tokens`].
    pub count_max: proc_macro2::TokenStream,
    /// The stage `<group>_from` returns, with its generic arguments.
    pub next_stage: proc_macro2::TokenStream,
    /// Whether the group's entries are fixed-stride (a value struct per entry).
    pub fixed: bool,
}

/// `<group>_from`: the whole group from an exact-size iterator, on the stage that has `<group>(count, f)`.
pub(crate) fn group_from_method(spec: &GroupFromSpec) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let ident = |s: String| syn::Ident::new(&s, span);
    let snake = ident(spec.snake.clone());
    let from = ident(format!("{}_from", spec.snake));
    let (name, count_max, next) = (&spec.name, &spec.count_max, &spec.next_stage);
    let (what, closure_doc) = if spec.fixed {
        (
            "one entry value per item",
            "\n\nMore items than `len()` are `GroupFull`, fewer are `GroupCountMismatch`. \
             The unchecked tier trusts `len()`: items past it are not written.",
        )
    } else {
        (
            "`f` writes one entry from each item",
            "\n\nThe closure takes the entry encoder by value and must return the entry-complete proof, as for `add`.",
        )
    };
    let doc = crate::codegen::runtime::doc_lines_tokens(&format!(
        "Write this group from an exact-size iterator ({what}).\n\n\
         The count is the iterator's `len()`. A count over the `numInGroup` maximum \
         is `GroupCountOverflow`.{closure_doc}\n\n\
         For an iterator without an exact length, use [`Self::{}_unknown_size`].",
        spec.snake
    ));
    if spec.fixed {
        let entry = ident(format!("{}Entry", spec.scoped));
        return quote::quote! {
            #doc
            #[inline]
            #[must_use]
            pub fn #from<I>(self, iter: I) -> Result<#next, sbe_rt::EncodeError>
            where
                I: ::core::iter::IntoIterator<Item = #entry>,
                I::IntoIter: ::core::iter::ExactSizeIterator,
            {
                let it = iter.into_iter();
                let n = it.len();
                sbe_rt::check_count(#name, n, #count_max as u64)?;
                self.#snake(n as _, |g| g.add_all(it))
            }
        };
    }
    let enc = ident(format!("{}EntryEncoder", spec.scoped));
    let done = ident(format!("{}EntryComplete", spec.scoped));
    quote::quote! {
        #doc
        #[inline]
        #[must_use]
        pub fn #from<I, F>(self, iter: I, mut f: F) -> Result<#next, sbe_rt::EncodeError>
        where
            I: ::core::iter::IntoIterator,
            I::IntoIter: ::core::iter::ExactSizeIterator,
            F: for<'b> ::core::ops::FnMut(#enc<'b>, I::Item) -> Result<#done<'b>, sbe_rt::EncodeError>,
        {
            let mut it = iter.into_iter();
            let n = it.len();
            sbe_rt::check_count(#name, n, #count_max as u64)?;
            self.#snake(n as _, |g| it.try_for_each(|x| g.add(|e| f(e, x))))
        }
    }
}

/// Whether a schema composite, enum, set or message has the Rust name `name`.
fn schema_type_named(elements: &SchemaElements, name: &str) -> bool {
    [
        &elements.composites,
        &elements.enums,
        &elements.sets,
        &elements.messages,
    ]
    .into_iter()
    .flatten()
    .filter_map(|tokens| tokens.first())
    .any(|token| to_pascal_case(&token.name) == name)
}

/// The value struct of an entry with var-data, borrowing its texts, and the
/// `add_struct` that writes it: every length is known before the first byte, so
/// one test covers the whole entry.
fn text_entry_writer(
    g: &MessageGroup,
    elements: &SchemaElements,
    group_enc: &syn::Ident,
    entry_struct: &syn::Ident,
    block_fields: &proc_macro2::TokenStream,
    write_block: &proc_macro2::TokenStream,
    to_endian: &syn::Ident,
) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let lit = |n: usize| syn::LitInt::new(&n.to_string(), span);
    let block = lit(g.effective_block_length());
    let (mut fields, mut limits, mut needed, mut writes) = (vec![], vec![], vec![], vec![]);
    let mut longest = g.effective_block_length();
    for vd in &g.var_data {
        let ident = syn::Ident::new(&to_snake_case(&vd.name), span);
        let (_, prefix_size, _, len_type) = get_vardata_info(elements, &vd.type_name);
        let len_ty = syn::Ident::new(rust_type(len_type), span);
        let name = syn::LitStr::new(&vd.name, span);
        let type_max = match prefix_size {
            1 => usize::from(u8::MAX),
            2 => usize::from(u16::MAX),
            4 => u32::MAX as usize,
            _ => usize::MAX,
        };
        let max = vd.max_length.map_or(type_max, |max| max.min(type_max));
        longest = longest.saturating_add(prefix_size).saturating_add(max);
        let (prefix, max) = (lit(prefix_size), lit(max));
        fields.push(quote::quote! { pub #ident: &'a [u8], });
        limits.push(quote::quote! {
            sbe_rt::check_var_data(#name, #max, entry.#ident.len())?;
        });
        needed.push(quote::quote! { #prefix + entry.#ident.len() });
        writes.push(quote::quote! {
            let at = unsafe {
                sbe_rt::put_var_data(at, (entry.#ident.len() as #len_ty).#to_endian(), entry.#ident)
            };
        });
    }
    // Lengths that fit 32 bits together need no overflow test on any target.
    let needed = if u32::try_from(longest).is_ok() {
        quote::quote! { #block #(+ #needed)* }
    } else {
        quote::quote! { (#block as usize)#(.saturating_add(#needed))* }
    };
    quote::quote! {
        /// Value struct for this group's entries: the block, then each var-data field.
        #[derive(Debug, Clone, PartialEq)]
        pub struct #entry_struct<'a> {
            #block_fields
            #(#fields)*
        }

        impl<'a, C, const CHECKED: bool> #group_enc<'a, C, CHECKED> {
            /// Write one whole entry from a struct. Faster than [`Self::add`]: one
            /// buffer test covers the block and every var-data field.
            ///
            /// # Errors
            ///
            /// `GroupFull`, `VarDataTooLong` or `BufferTooShort`. A refused entry
            /// writes nothing and leaves the group as it was.
            #[inline]
            pub fn add_struct(&mut self, entry: &#entry_struct<'_>) -> Result<(), sbe_rt::EncodeError> {
                if self.written >= self.count {
                    sbe_rt::cold();
                    return Err(sbe_rt::group_full(self.count as u64, self.written as u64));
                }
                #(#limits)*
                let needed = #needed;
                let rest = self.buf.get_mut(self.offset..).unwrap_or_default();
                let available = rest.len();
                let Some(slot) = rest.get_mut(..needed) else {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::BufferTooShort {
                        field: "group entry",
                        needed,
                        available,
                    });
                };
                let at = slot.as_mut_ptr();
                // SAFETY: `slot` is `needed` bytes, which starts with the block. The block's
                // borrow ends before the first write below.
                let slot = unsafe { &mut *at.cast::<[u8; #block]>() };
                #write_block
                // SAFETY: `at` moves over the block, then over each prefix and its data in
                // turn; `needed` is the sum of exactly these, so every write is in `slot`.
                let at = unsafe { at.add(#block) };
                #(#writes)*
                let _ = at;
                self.offset += needed;
                self.written += 1;
                Ok(())
            }
        }
    }
}

pub(crate) fn generate_group_encoder(
    src: &mut String,
    g: &MessageGroup,
    elements: &SchemaElements,
    byte_order: ByteOrder,
    scoped_name: &str,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
) {
    let name = scoped_name.to_string();
    let order_suffix = match byte_order {
        ByteOrder::LittleEndian => "le",
        ByteOrder::BigEndian => "be",
    };
    let (_, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
    let (block_offset, block_size, block_prim) = get_dim_block_layout(elements, &g.dimension_type);
    let (_, _, num_prim) = get_dim_num_layout(elements, &g.dimension_type);
    let count_ty: syn::Type = syn::parse_str(rust_type(num_prim)).unwrap();

    let group_block_length = g.effective_block_length();

    assert!(
        block_offset
            .checked_add(block_size)
            .is_some_and(|end| end <= dim_size),
        "group dimension blockLength is outside its composite"
    );
    let mut dim_storage = vec![0u8; dim_size];
    let dim_tpl = dim_storage.as_mut_slice();
    match block_prim {
        PrimitiveType::UInt8 => {
            dim_tpl[block_offset] = u8::try_from(group_block_length)
                .expect("group blockLength exceeds uint8 dimension field");
        }
        PrimitiveType::UInt16 => {
            let value = u16::try_from(group_block_length)
                .expect("group blockLength exceeds uint16 dimension field");
            let bytes = match byte_order {
                ByteOrder::LittleEndian => value.to_le_bytes(),
                ByteOrder::BigEndian => value.to_be_bytes(),
            };
            dim_tpl[block_offset..block_offset + 2].copy_from_slice(&bytes);
        }
        PrimitiveType::UInt32 => {
            let value = u32::try_from(group_block_length)
                .expect("group blockLength exceeds uint32 dimension field");
            let bytes = match byte_order {
                ByteOrder::LittleEndian => value.to_le_bytes(),
                ByteOrder::BigEndian => value.to_be_bytes(),
            };
            dim_tpl[block_offset..block_offset + 4].copy_from_slice(&bytes);
        }
        PrimitiveType::UInt64 => {
            let value = u64::try_from(group_block_length)
                .expect("group blockLength exceeds uint64 dimension field");
            let bytes = match byte_order {
                ByteOrder::LittleEndian => value.to_le_bytes(),
                ByteOrder::BigEndian => value.to_be_bytes(),
            };
            dim_tpl[block_offset..block_offset + 8].copy_from_slice(&bytes);
        }
        _ => panic!("group dimension blockLength must use an unsigned integer type"),
    }

    let span = proc_macro2::Span::call_site();
    let group_enc_ident = syn::Ident::new(&format!("{}Encoder", name), span);
    let entry_enc_ident = syn::Ident::new(&format!("{}EntryEncoder", name), span);
    let entry_complete_ident = syn::Ident::new(&format!("{}EntryComplete", name), span);
    // Built with `format!` rather than `///`: a doc comment inside `quote!` is
    // already a string literal by the time interpolation runs, so `#ident`
    // inside one would be emitted verbatim instead of the type's real name.
    let add_checked_doc = format!(
        "Write one group entry, proving completeness in the type system.\n\n\
         The closure takes the entry encoder **by value** and must return \
         `{entry_complete_ident}` — reachable only by writing every required \
         tail in wire order. An entry that skips, reorders, or repeats a tail \
         cannot produce that type, so it fails to compile rather than \
         producing a short entry at run time.\n\n\
         [`Self::add`] stays available for entries whose tails are already \
         checked elsewhere.",
    );
    let add_checked_doc_tokens = crate::codegen::runtime::doc_lines_tokens(&add_checked_doc);
    // `add_checked` lives on the *group* encoder, so `Self::` would not resolve
    // from the entry encoder this doc is attached to.
    let complete_doc = format!(
        "Finish a flat entry, producing the `{entry_complete_ident}` that \
         [`{group_enc_ident}::add_checked`] requires.\n\n\
         Only for entries with no required tails — an entry that has them \
         reaches this type through its last tail method instead."
    );
    let complete_doc_tokens = crate::codegen::runtime::doc_lines_tokens(&complete_doc);
    let block_len_lit = syn::LitInt::new(&group_block_length.to_string(), span);
    let dim_size_lit = syn::LitInt::new(&dim_size.to_string(), span);
    let dim_bytes: Vec<syn::LitInt> = dim_tpl
        .iter()
        .map(|b| syn::LitInt::new(&b.to_string(), span))
        .collect();
    let to_endian = syn::Ident::new(&format!("to_{order_suffix}_bytes"), span);

    let is_dynamic = !g.has_fixed_stride();

    // The same null image `fixed()` writes for a `None` message field, so an
    // entry over a reused buffer cannot leak a previous optional value. Every
    // field lies inside `ENTRY_BLOCK_LENGTH`, which each caller bounds-checks
    // before these run. A fixed-stride entry is exactly its block (`slot`, a
    // `&mut [u8; ENTRY_BLOCK_LENGTH]`), so its offsets are the field offsets.
    let mut null_stmts = proc_macro2::TokenStream::new();
    let buf_expr: syn::Expr = if is_dynamic {
        syn::parse_quote!(self.buf)
    } else {
        syn::parse_quote!(slot)
    };
    for f in &g.fields {
        let f_offset = syn::Index::from(f.offset);
        let null_at = if is_dynamic {
            quote::quote! { self.offset + #f_offset }
        } else {
            quote::quote! { #f_offset }
        };
        match super::nullification::null_image_stmts_for_field(
            f, null_at, &buf_expr, byte_order, elements,
        ) {
            Ok(Some(stmts)) => null_stmts.extend(stmts),
            Ok(None) => {}
            Err(reason) => {
                let msg_lit = syn::LitStr::new(
                    &format!(
                        "cannot derive null image for optional field '{}' in group '{name}': {reason}",
                        f.name
                    ),
                    span,
                );
                null_stmts.extend(quote::quote! { compile_error!(#msg_lit); });
            }
        }
    }

    // Dynamic entries only: capacity / null-init prelude of `add`. A
    // fixed-stride group carves its blocks from a pre-sized region instead.
    let mut capacity_body = quote::quote! {
        if self.written >= self.count {
            sbe_rt::cold();
            return Err(sbe_rt::group_full(self.count as u64, self.written as u64));
        }
        let block_len = #block_len_lit;
        if self.offset.checked_add(block_len).is_none_or(|end| end > self.buf.len()) {
            sbe_rt::cold();
            return Err(sbe_rt::EncodeError::BufferTooShort {
                field: "group entry",
                needed: block_len,
                available: self.buf.len().saturating_sub(self.offset),
            }
            .into());
        }
    };
    if !null_stmts.is_empty() {
        capacity_body.extend(null_stmts.clone());
    }

    // Dynamic: add commits only from EntryComplete.
    // Fixed-stride: add still accepts &mut + GroupResult; add_checked needs Complete.
    // A failed entry has consumed its block but is not counted, and the region
    // stays empty (`next_block`), so the group takes no more entries on either tier.
    let add_fn: proc_macro2::TokenStream = if is_dynamic {
        let mut body = capacity_body.clone();
        body.extend(quote::quote! {
            // SAFETY: borrow split; the closure only uses __entry, never self.buf.
            {
                let __buf: &'a mut [u8] = unsafe { &mut *(self.buf as *mut [u8]) };
                let __entry = unsafe { #entry_enc_ident::wrap(__buf, self.offset) };
                let __complete = f(__entry)?;
                self.offset = __complete.into_cursor();
            }
            self.written += 1;
            Ok(())
        });
        quote::quote! {
            /// Write one group entry, proving required tails are complete.
            ///
            /// The closure takes the entry encoder **by value** and must return
            /// the entry-complete proof — reachable only by writing every
            /// required nested group and var-data field in wire order.
            #[inline]
            #[must_use]
            pub fn add<F>(&mut self, f: F) -> Result<(), sbe_rt::EncodeError>
            where
                // `for<'b>`: a proof made in another group's `add` closure
                // cannot leave it, so the one returned here is this entry's.
                F: for<'b> FnOnce(#entry_enc_ident<'b>) -> Result<#entry_complete_ident<'b>, sbe_rt::EncodeError>,
            {
                #body
            }
        }
    } else {
        quote::quote! {
            /// Write one group entry. The closure returns
            /// [`sbe_rt::GroupResult`], so `?` works inside it; end it with
            /// `Ok(())`.
            ///
            /// An entry is exactly one block, whatever the closure returns
            /// or swaps in. A closure that fails ends the group: its block is
            /// not counted, and every later `add` returns an error, so the
            /// entries before it stay a well-formed group.
            #[inline]
            #[must_use]
            pub fn add<'b, F>(&'b mut self, f: F) -> Result<(), sbe_rt::EncodeError>
            where
                F: FnOnce(&mut #entry_enc_ident<'b>) -> sbe_rt::GroupResult,
            {
                let (slot, rest) = self.next_block()?;
                #null_stmts
                f(&mut #entry_enc_ident { block: slot })?;
                self.commit(rest);
                Ok(())
            }
        }
    };

    let fixed_stride_methods: proc_macro2::TokenStream = if g.has_fixed_stride() {
        let next_block_doc = "The next entry's block, or `GroupFull` / `BufferTooShort`.\n\n\
             The region holds one block for each declared entry (or as many as fit \
             the buffer tail when the count is unknown), so whether a block is left \
             is both the count check and the extent check.";
        let next_block_doc_tokens = crate::codegen::runtime::doc_lines_tokens(next_block_doc);
        quote::quote! {
            #add_checked_doc_tokens
            #[inline]
            pub fn add_checked<'b, F>(&'b mut self, f: F) -> Result<(), sbe_rt::EncodeError>
            where
                F: FnOnce(#entry_enc_ident<'b>) -> Result<#entry_complete_ident<'b>, sbe_rt::EncodeError>,
            {
                // One block, never the cursor of a proof from another group.
                let (slot, rest) = self.next_block()?;
                #null_stmts
                f(#entry_enc_ident { block: slot })?;
                self.commit(rest);
                Ok(())
            }

            /// Manual entry creation: returns a borrowed entry encoder.
            /// The entry writes fixed fields directly into the group buffer.
            /// Drop the entry or let it go out of scope to commit it.
            #[must_use]
            #[inline]
            pub fn start_entry(&mut self) -> Result<#entry_enc_ident<'_>, sbe_rt::EncodeError> {
                let (slot, rest) = self.next_block()?;
                self.commit(rest);
                #null_stmts
                Ok(#entry_enc_ident { block: slot })
            }

            #next_block_doc_tokens
            #[inline]
            fn next_block(&mut self) -> Result<(&'a mut [u8; #block_len_lit], &'a mut [[u8; #block_len_lit]]), sbe_rt::EncodeError> {
                // The caller commits the rest once the entry is written: until then no
                // block is left, so an entry closure that fails or panics ends the group.
                let Some((block, rest)) = core::mem::take(&mut self.region).split_first_mut() else {
                    return Err(self.block_error());
                };
                self.room -= rest.len() + 1;
                Ok((block, rest))
            }

            /// Count the entry that [`Self::next_block`] handed out.
            #[inline]
            fn commit(&mut self, rest: &'a mut [[u8; #block_len_lit]]) {
                self.room += rest.len() + 1;
                self.region = rest;
            }

            /// Why [`Self::next_block`] failed. Inline, though it is the cold path: the
            /// compiler cannot tell an error returned by a call from `Ok`, so the
            /// failure would branch back into the caller's entry loop.
            #[inline(always)]
            fn block_error(&self) -> sbe_rt::EncodeError {
                sbe_rt::cold();
                let error = || -> Result<sbe_rt::EncodeError, sbe_rt::EncodeError> {
                    if self.written() < self.count {
                        return Ok(sbe_rt::EncodeError::BufferTooShort {
                            field: "group entry",
                            needed: #block_len_lit,
                            available: self.spare,
                        });
                    }
                    Ok(sbe_rt::EncodeError::GroupFull {
                        declared: sbe_rt::group_diag_count(self.count as u64)?,
                        attempted: sbe_rt::group_diag_count((self.written() as u64).saturating_add(1))?,
                    })
                };
                match error() {
                    Ok(e) | Err(e) => e,
                }
            }

            /// Absolute offset just past the entries written so far.
            #[inline]
            pub(crate) const fn cursor(&self) -> usize {
                self.start + (self.room - self.region.len()) * #block_len_lit
            }

            /// Number of entries written so far (for `_unknown_size` back-patch).
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn written(&self) -> #count_ty {
                (self.room - self.region.len()) as #count_ty
            }
        }
    } else {
        quote::quote! {
            /// Number of entries written so far (for `_unknown_size` back-patch).
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn written(&self) -> #count_ty {
                self.written
            }

            /// Absolute offset just past the entries written so far.
            #[inline]
            pub(crate) const fn cursor(&self) -> usize {
                self.offset
            }
        }
    };

    // Only a u64 count can pass a 32-bit usize: saturate it there, never truncate.
    let count_to_usize = if matches!(num_prim, PrimitiveType::UInt64) {
        quote::quote! {
            let count = if count > usize::MAX as u64 { usize::MAX } else { count as usize };
        }
    } else {
        quote::quote! { let count = count as usize; }
    };

    // The standalone `wrap` cannot return an error, so a count over the declared
    // `numInGroup` maximum is capped: `add` is then `GroupFull` past it.
    let wrap_count_clamp = match declared_count_overflow(elements, g, &quote::quote! { count }) {
        Some((over, _)) => {
            let max = count_max_tokens(elements, &g.dimension_type, &count_ty);
            quote::quote! { let count = if #over { #max } else { count }; }
        }
        None => proc_macro2::TokenStream::new(),
    };

    // A dynamic group walks its buffer by offset (entries carry tails). A
    // fixed-stride group holds only the bytes its entries may use, so the
    // block carve is the one check per entry.
    let (group_fields, wrap_fn, wrap_body, attach_fns) = if is_dynamic {
        (
            quote::quote! { buf: &'a mut [u8], offset: usize, written: #count_ty, },
            quote::quote! { pub const fn },
            quote::quote! {
                #group_enc_ident { buf, offset, count, written: 0, _c: core::marker::PhantomData }
            },
            quote::quote! {
                // Private: only the group built over the frame's own buffer can
                // be the one a closure holds, so none can be assigned in its place.
                #[inline]
                const fn attach(buf: &'a mut [u8], offset: usize, count: #count_ty) -> Self {
                    Self { buf, offset, count, written: 0, _c: core::marker::PhantomData }
                }
            },
        )
    } else {
        let clipped = if group_block_length == 0 {
            // A block of no bytes fits any number of times where the group is in bounds.
            quote::quote! {
                if offset > buf.len() {
                    return Self { region: &mut [], room: 0, spare: 0, start: offset, count, _c: core::marker::PhantomData };
                }
                // SAFETY: `offset` is in bounds, and any number of empty blocks is no bytes.
                unsafe { Self::attach_to(buf, offset, count) }
            }
        } else {
            quote::quote! {
                let entries = Self::entries(count);
                let (blocks, spare) = buf.get_mut(offset..).unwrap_or_default().as_chunks_mut();
                let entries = if entries < blocks.len() { entries } else { blocks.len() };
                let region = blocks.get_mut(..entries).unwrap_or_default();
                Self {
                    room: region.len(),
                    region,
                    spare: spare.len(),
                    start: offset,
                    count,
                    _c: core::marker::PhantomData,
                }
            }
        };
        (
            quote::quote! {
                /// The blocks not yet written.
                region: &'a mut [[u8; #block_len_lit]],
                /// The entries written and the blocks left. No count of its own for the entries
                /// written: the compiler would carry it through every entry loop, beside
                /// the length of `region`.
                room: usize,
                /// Bytes after the last whole block, where the buffer cut the group short.
                spare: usize,
                start: usize,
            },
            quote::quote! { pub fn },
            quote::quote! { #group_enc_ident::attach(buf, offset, count) },
            quote::quote! {
                #[inline]
                const fn entries(count: #count_ty) -> usize {
                    #count_to_usize
                    count
                }

                // Private, as `attach_to`: only the group built over the frame's own buffer
                // can be the one a closure holds, so none can be assigned in its place.
                /// A group whose count is not proven against the buffer: it takes the
                /// entries that fit.
                #[inline]
                fn attach(buf: &'a mut [u8], offset: usize, count: #count_ty) -> Self {
                    #clipped
                }

                /// A group whose entries are known to fit.
                ///
                /// # Safety
                /// `count` entries from `offset` must end within `buf`: `sbe_rt::group_extent`
                /// proved it, or the caller of `wrap_*_unchecked` promised it.
                #[inline]
                unsafe fn attach_to(buf: &'a mut [u8], offset: usize, count: #count_ty) -> Self {
                    let room = Self::entries(count);
                    // SAFETY: the caller's contract. A byte array has alignment 1, and
                    // the blocks take over the whole borrow of `buf`.
                    let region = unsafe {
                        core::slice::from_raw_parts_mut(buf.as_mut_ptr().add(offset).cast(), room)
                    };
                    Self { region, room, spare: 0, start: offset, count, _c: core::marker::PhantomData }
                }
            },
        )
    };

    let mut ts = proc_macro2::TokenStream::new();
    let checked_doc = syn::LitStr::new(CHECKED_DOC, span);
    ts.extend(quote::quote! {
        #[doc = concat!("Encoder for the `", stringify!(#group_enc_ident), "` group — call `add()` to write entries.")]
        #[doc = ""]
        #[doc = #checked_doc]
        #[must_use = "group encoder must call add() to write entries"]
        pub struct #group_enc_ident<'a, C = sbe_rt::Attached, const CHECKED: bool = true> {
            #group_fields
            count: #count_ty,
            _c: core::marker::PhantomData<C>,
        }

        impl<'a> #group_enc_ident<'a> {
            /// Wire size in bytes of one entry's fixed block — every entry
            /// `add()` writes advances `offset` by exactly this much before
            /// any entry-level var-data or nested groups.
            pub const ENTRY_BLOCK_LENGTH: usize = #block_len_lit;
            /// The dimension header this group's entries expect, as raw
            /// wire bytes (block length + count fields, group-header byte
            /// order). `wrap()` does not write this — a caller assembling a
            /// standalone group writes it at `offset - GROUP_DIM_TEMPLATE.len()`
            /// before calling `wrap()`, with the count field set to the
            /// declared entry count. `add()` calls must write exactly that
            /// many entries; the parent message stage rejects a mismatch as
            /// [`sbe_rt::EncodeError::GroupCountMismatch`].
            pub const GROUP_DIM_TEMPLATE: [u8; #dim_size_lit] = [#(#dim_bytes),*];
            const _GROUP_DIM_TEMPLATE_LEN: () = assert!(Self::GROUP_DIM_TEMPLATE.len() == #dim_size_lit);

            /// Low-level entries-only constructor for a standalone group.
            ///
            /// `offset` is the position of the **first entry**, immediately
            /// after a dimension header the caller has already written —
            /// this constructor neither writes nor back-patches that header.
            /// `count` bounds how many entries `add()` accepts before it
            /// returns [`sbe_rt::EncodeError::GroupFull`].
            ///
            /// A group-writing method (e.g. `fuel_figures(count, |g| { .. })`)
            /// writes the header and hands its closure an attached group,
            /// which this detached one cannot replace. Use this only for a
            /// standalone group; wrong framing gives a malformed group image.
            #[inline]
            #wrap_fn wrap(buf: &'a mut [u8], offset: usize, count: #count_ty) -> #group_enc_ident<'a, sbe_rt::Detached> {
                #wrap_count_clamp
                #wrap_body
            }
        }

        // `CHECKED = false` is the unchecked tier, reached only from an encoder
        // built by an `unsafe` `wrap_*_unchecked`; its groups trust the group's
        // extent (see `attach_to`), and `next_block` and `bulk_add_with` carve
        // every entry from it with a length check, as on the checked tier.
        impl<'a, C, const CHECKED: bool> #group_enc_ident<'a, C, CHECKED> {
            #attach_fns
            #add_fn
            #fixed_stride_methods
        }
    });

    let entry_struct_ident = syn::Ident::new(&format!("{}Entry", name), span);
    // An entry of a block and var-data is one value too, unless a schema type
    // already has the name: that schema generated before this type existed.
    let text_entry = g.groups.is_empty()
        && !g.var_data.is_empty()
        && !schema_type_named(elements, &format!("{name}Entry"));
    if g.has_fixed_stride() || text_entry {
        let mut struct_fields = proc_macro2::TokenStream::new();
        let mut bulk_struct_write = proc_macro2::TokenStream::new();
        for f in &g.fields {
            if f.presence == Presence::Constant {
                continue;
            }
            let f_name = syn::Ident::new(&to_snake_case(&f.name), span);
            let f_ty = field_type_ident(&f.field_type, span);
            let f_offset = syn::Index::from(f.offset);
            let f_size = syn::LitInt::new(&f.field_type.size().to_string(), span);
            struct_fields.extend(quote::quote! { pub #f_name: #f_ty, });
            match &f.field_type {
                FieldType::Composite { .. } => {
                    bulk_struct_write.extend(quote::quote! {
                        slot[#f_offset..#f_offset + #f_size].copy_from_slice(&entry.#f_name.0);
                    });
                }
                FieldType::Enum { encoding_type, .. } | FieldType::Set { encoding_type, .. } => {
                    let r_ty = syn::Ident::new(&rust_type(*encoding_type), span);
                    bulk_struct_write.extend(quote::quote! {
                        slot[#f_offset..#f_offset + #f_size]
                            .copy_from_slice(&(#r_ty::from(entry.#f_name)).#to_endian());
                    });
                }
                FieldType::Primitive(pt, Some(len)) => {
                    let len_lit = syn::LitInt::new(&len.to_string(), span);
                    let prim_size_lit = syn::LitInt::new(&pt.size().to_string(), span);
                    bulk_struct_write.extend(quote::quote! {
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
                    bulk_struct_write.extend(quote::quote! {
                        slot[#f_offset..#f_offset + #f_size]
                            .copy_from_slice(&entry.#f_name.#to_endian());
                    });
                }
            }
        }
        if text_entry {
            ts.extend(text_entry_writer(
                g,
                elements,
                &group_enc_ident,
                &entry_struct_ident,
                &struct_fields,
                &bulk_struct_write,
                &to_endian,
            ));
        }
        if g.has_fixed_stride() {
            ts.extend(quote::quote! {
                /// Value struct for this group's entries.
                #[derive(Debug, Clone, PartialEq)]
                pub struct #entry_struct_ident {
                    #struct_fields
                }
            });
            ts.extend(quote::quote! {
            impl<'a, C, const CHECKED: bool> #group_enc_ident<'a, C, CHECKED> {
                /// `<group>_from`: every item of `iter`, one block each, from a region
                /// split into blocks once.
                #[inline]
                fn add_all<I>(&mut self, iter: I) -> Result<(), sbe_rt::EncodeError>
                where
                    I: ::core::iter::Iterator<Item = #entry_struct_ident>,
                {
                    let blocks = core::mem::take(&mut self.region);
                    let room = blocks.len();
                    self.room -= room;
                    // `zip` steps a std iterator and the blocks with one counter; a loop over
                    // `add_struct` keeps two. It asks `iter` first, so an item too many is taken.
                    let mut taken = 0usize;
                    let items = iter.map(|entry| {
                        taken += 1;
                        entry
                    });
                    for (entry, slot) in items.zip(blocks) {
                        #bulk_struct_write
                    }
                    self.room += taken.min(room);
                    if CHECKED && taken > room {
                        return Err(self.block_error());
                    }
                    Ok(())
                }

                /// Write one entry from a struct. Faster than [`Self::add`] when
                /// the entry has no nested groups or var-data.
                #[inline]
                pub fn add_struct(&mut self, entry: &#entry_struct_ident) -> Result<(), sbe_rt::EncodeError> {
                    let (slot, rest) = self.next_block()?;
                    self.commit(rest);
                    #bulk_struct_write
                    Ok(())
                }

                #[inline]
                fn bulk_add_with<T, F>(
                    &mut self,
                    entries: &[T],
                    mut write_entry: F,
                ) -> Result<(), sbe_rt::EncodeError>
                where
                    F: FnMut(&T, &mut [u8; #block_len_lit]) -> Result<(), sbe_rt::EncodeError>,
                {
                    let count = entries.len();
                    let available = self.region.len();
                    let Some((head, _)) = self.region.split_at_mut_checked(count) else {
                        sbe_rt::cold();
                        // In u64: the count limit may be past a 32-bit usize.
                        let attempted = (self.written() as u64)
                            .checked_add(count as u64)
                            .ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?;
                        if attempted > self.count as u64 {
                            return Err(sbe_rt::EncodeError::GroupFull {
                                declared: sbe_rt::group_diag_count(self.count as u64)?,
                                attempted: sbe_rt::group_diag_count(attempted)?,
                            });
                        }
                        return Err(sbe_rt::EncodeError::BufferTooShort {
                            field: "group entry",
                            needed: count
                                .checked_mul(#block_len_lit)
                                .ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)?,
                            available: available * #block_len_lit + self.spare,
                        });
                    };
                    for (entry, slot) in entries.iter().zip(head) {
                        write_entry(entry, slot)?;
                    }
                    // Only now is the region consumed: a failed entry leaves the group as it was.
                    self.region = core::mem::take(&mut self.region).split_at_mut(count).1;
                    Ok(())
                }

                /// Encode a slice of fixed-size entries after validating the
                /// complete destination region once.
                #[inline]
                pub fn bulk_add(&mut self, entries: &[#entry_struct_ident]) -> Result<(), sbe_rt::EncodeError> {
                    self.bulk_add_with(entries, |entry, slot| {
                        #bulk_struct_write
                        Ok(())
                    })
                }
            }
        });
        }
    }

    // Tail order: nested groups then var-data (wire order).
    #[derive(Clone, Copy)]
    enum TailRef {
        Nested(usize),
        Var(usize),
    }
    let mut tails: Vec<TailRef> = Vec::new();
    for i in 0..g.groups.len() {
        tails.push(TailRef::Nested(i));
    }
    for i in 0..g.var_data.len() {
        tails.push(TailRef::Var(i));
    }

    // stage_idents: [EntryEncoder, AfterT0, ..., EntryComplete] for dynamic
    let mut stage_idents: Vec<syn::Ident> = vec![entry_enc_ident.clone()];
    if is_dynamic {
        for (i, t) in tails.iter().enumerate() {
            if i + 1 == tails.len() {
                stage_idents.push(entry_complete_ident.clone());
            } else {
                let tail_pascal = match t {
                    TailRef::Nested(j) => to_pascal_case(&g.groups[*j].name),
                    TailRef::Var(j) => to_pascal_case(&g.var_data[*j].name),
                };
                stage_idents.push(syn::Ident::new(
                    &format!("{}After{}", name, tail_pascal),
                    span,
                ));
            }
        }
    }

    // Fixed-field methods on EntryEncoder.
    let mut entry_methods = proc_macro2::TokenStream::new();
    entry_methods.extend(quote::quote! {
        pub const ENTRY_BLOCK_LENGTH: usize = #block_len_lit;
    });

    // Where a setter writes, and the offset of the entry's first byte. A
    // fixed-stride entry owns its block, so its offsets are the field offsets
    // and the compiler sees every index against the block's constant length.
    let (buf_field, entry_base) = if is_dynamic {
        (
            quote::quote! { self.buf },
            quote::quote! { self.entry_start + },
        )
    } else {
        (quote::quote! { self.block }, quote::quote! {})
    };

    if is_dynamic {
        entry_methods.extend(quote::quote! {
            /// Private entry wrap after the group encoder proved the fixed block
            /// region fits (via `add` / `start_entry` capacity checks).
            ///
            /// # Safety
            /// `offset + ENTRY_BLOCK_LENGTH` must not overflow and must be ≤ `buf.len()`
            /// for the lifetime of the returned encoder.
            #[inline]
            const unsafe fn wrap(buf: &'a mut [u8], offset: usize) -> Self {
                Self {
                    buf,
                    entry_start: offset,
                    offset: offset + Self::ENTRY_BLOCK_LENGTH,
                }
            }
        });
    } else {
        entry_methods.extend(quote::quote! {
            #complete_doc_tokens
            #[inline]
            pub const fn complete(self) -> #entry_complete_ident<'a> {
                #entry_complete_ident { _entry: core::marker::PhantomData }
            }
        });
    }

    let first_tail = g.groups.first().map(|ng| ng.name.as_str());
    let first_tail = first_tail.or_else(|| g.var_data.first().map(|vd| vd.name.as_str()));
    let taken_entry_setters =
        owner_accessor_names(&g.fields, conversions, domain_types, &[], first_tail);
    for f in &g.fields {
        // A constant takes no wire space, so it has no setter.
        if f.presence == Presence::Constant {
            continue;
        }
        let f_snake = to_snake_case(&f.name);
        let wire_name =
            field_has_conversion_free(f, conversions).then(|| format!("{f_snake}_wire"));
        let setter_name = wire_name.as_deref().unwrap_or(&f_snake);
        let f_ident = syn::Ident::new(&setter_name, span);
        let f_offset = syn::Index::from(f.offset);

        match &f.field_type {
            FieldType::Primitive(prim, length) => {
                let r_ty = syn::Ident::new(&rust_type(*prim), span);
                let prim_size = prim.size();
                if let Some(len) = length {
                    let len_lit = syn::LitInt::new(&len.to_string(), span);
                    let sz = syn::LitInt::new(&prim_size.to_string(), span);
                    entry_methods.extend(quote::quote! {
                        #[inline]
                        pub fn #f_ident(&mut self, val: [#r_ty; #len_lit]) -> &mut Self {
                            let offset = #entry_base #f_offset;
                            let mut idx = 0;
                            while idx < #len_lit {
                                #buf_field[offset + idx * #sz..][..#sz]
                                    .copy_from_slice(&val[idx].#to_endian());
                                idx += 1;
                            }
                            self
                        }
                    });
                    if prim_size == 1
                        && let Some(kind) =
                            fixed_array_text_kind(*prim, f.character_encoding.as_deref())
                    {
                        let str_ident = syn::Ident::new(&format!("{setter_name}_str"), span);
                        let field_lit = syn::LitStr::new(&f.name, span);
                        let ascii = matches!(kind, FixedArrayTextKind::Ascii);
                        entry_methods.extend(quote::quote! {
                            /// Write `src` into this fixed text field, zero-padded.
                            #[inline]
                            pub fn #str_ident(
                                &mut self,
                                src: &str,
                            ) -> Result<&mut Self, sbe_rt::EncodeError> {
                                Ok(self.#f_ident(sbe_rt::encode_fixed_text(#field_lit, src, #ascii)?))
                            }
                        });
                    }
                } else if prim_size == 1 {
                    entry_methods.extend(quote::quote! {
                        #[inline]
                        pub const fn #f_ident(&mut self, val: #r_ty) -> &mut Self {
                            #buf_field[#entry_base #f_offset] = val as u8;
                            self
                        }
                    });
                } else {
                    let sz = syn::LitInt::new(&prim_size.to_string(), span);
                    entry_methods.extend(quote::quote! {
                        #[inline]
                        pub fn #f_ident(&mut self, val: #r_ty) -> &mut Self {
                            let offset = #entry_base #f_offset;
                            #buf_field[offset..offset + #sz].copy_from_slice(&val.#to_endian());
                            self
                        }
                    });
                }
            }
            FieldType::Composite {
                name: comp_name,
                size: comp_size,
            } => {
                let target = syn::Ident::new(&to_pascal_case(comp_name), span);
                let sz = syn::LitInt::new(&comp_size.to_string(), span);
                entry_methods.extend(quote::quote! {
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target) -> &mut Self {
                        let offset = #entry_base #f_offset;
                        #buf_field[offset..offset + #sz].copy_from_slice(&val.0);
                        self
                    }
                });
            }
            FieldType::Enum {
                name: enum_name,
                encoding_type,
            } => {
                let target = syn::Ident::new(&to_pascal_case(enum_name), span);
                let r_ty = syn::Ident::new(&rust_type(*encoding_type), span);
                let sz = syn::LitInt::new(&encoding_type.size().to_string(), span);
                entry_methods.extend(quote::quote! {
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target) -> &mut Self {
                        let offset = #entry_base #f_offset;
                        #buf_field[offset..offset + #sz]
                            .copy_from_slice(&(val as #r_ty).#to_endian());
                        self
                    }
                });
                if let Some(f_name_bool) = elements
                    .bool_enum(enum_name)
                    .and_then(|b| bool_accessor_ident(&b, &f_snake, &taken_entry_setters))
                {
                    entry_methods.extend(quote::quote! {
                        #[inline]
                        pub fn #f_name_bool(&mut self, val: bool) -> &mut Self {
                            self.#f_ident(#target::from(val))
                        }
                    });
                }
            }
            FieldType::Set {
                name: set_name,
                encoding_type,
            } => {
                let target = syn::Ident::new(&to_pascal_case(set_name), span);
                let sz = syn::LitInt::new(&encoding_type.size().to_string(), span);
                entry_methods.extend(quote::quote! {
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target) -> &mut Self {
                        let offset = #entry_base #f_offset;
                        #buf_field[offset..offset + #sz]
                            .copy_from_slice(&val.0.#to_endian());
                        self
                    }
                });
            }
        }
    }

    // The entry encoder's setters: a field owning its first tail's `_from` keeps it.
    let entry_setters =
        super::conversion_helpers::setter_names(&g.fields, conversions, domain_types, &[]);
    // Emit one consuming nested-group method pair for a stage → next_stage.
    let emit_nested = |ng: &MessageGroup,
                       next_stage: &syn::Ident,
                       first: bool|
     -> proc_macro2::TokenStream {
        let ng_pascal_scoped = format!("{}{}", name, to_pascal_case(&ng.name));
        let ng_snake = syn::Ident::new(&to_snake_case(&ng.name), span);
        let ng_snake_unknown =
            syn::Ident::new(&format!("{}_unknown_size", to_snake_case(&ng.name)), span);
        let ng_enc = syn::Ident::new(&format!("{ng_pascal_scoped}Encoder"), span);
        let (_dim_name, ng_dim_size, _, _) = get_dimension_info(elements, &ng.dimension_type);
        let (num_off, num_sz, ng_num_prim) = get_dim_num_layout(elements, &ng.dimension_type);
        let ng_dim = syn::LitInt::new(&ng_dim_size.to_string(), span);
        let num_off_idx = syn::Index::from(num_off);
        let num_sz_lit = syn::LitInt::new(&num_sz.to_string(), span);
        let ng_count_ty: syn::Type = syn::parse_str(rust_type(ng_num_prim)).unwrap();
        // A fixed-stride group's whole extent is known from its count: check it
        // once, before anything is written, then hand the group exactly that region.
        let ng_extent_count = extent_count(ng);
        let (ng_extent, ng_attach) = if ng.has_fixed_stride() {
            (
                quote::quote! {
                    sbe_rt::group_extent(
                        self.buf.len(),
                        self.offset + #ng_dim,
                        #ng_extent_count,
                        #ng_enc::ENTRY_BLOCK_LENGTH,
                    )?;
                },
                // SAFETY (in the output): `group_extent` above proved the entries fit.
                quote::quote! { unsafe { #ng_enc::attach_to(&mut *self.buf, self.offset + #ng_dim, count) } },
            )
        } else {
            (
                quote::quote! {},
                quote::quote! { #ng_enc::attach(&mut *self.buf, self.offset + #ng_dim, count) },
            )
        };
        let ng_count_max = count_max_tokens(elements, &ng.dimension_type, &ng_count_ty);
        let ng_count_check = count_max_check(elements, ng, false);
        let ng_from = if first
            && super::conversion_helpers::tail_accessor_ident(
                &to_snake_case(&ng.name),
                "from",
                &entry_setters,
            )
            .is_none()
        {
            proc_macro2::TokenStream::new()
        } else {
            group_from_method(&GroupFromSpec {
                name: ng.name.clone(),
                snake: to_snake_case(&ng.name),
                scoped: ng_pascal_scoped.clone(),
                count_max: ng_count_max.clone(),
                next_stage: quote::quote! { #next_stage<'a> },
                fixed: ng.has_fixed_stride(),
            })
        };
        quote::quote! {
            #ng_from

            #[inline]
            #[must_use]
            pub fn #ng_snake<F>(self, count: #ng_count_ty, f: F) -> Result<#next_stage<'a>, sbe_rt::EncodeError>
            where
                F: for<'b> FnOnce(&mut #ng_enc<'b>) -> sbe_rt::GroupResult,
            {
                if self.offset + #ng_dim > self.buf.len() {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::BufferTooShort {
                        field: "group entry",
                        needed: #ng_dim,
                        available: self.buf.len().saturating_sub(self.offset),
                    }
                    .into());
                }
                #ng_count_check
                #ng_extent
                self.buf[self.offset..self.offset + #ng_dim]
                    .copy_from_slice(&#ng_enc::GROUP_DIM_TEMPLATE);
                self.buf[self.offset + #num_off_idx..self.offset + #num_off_idx + #num_sz_lit]
                    .copy_from_slice(&count.#to_endian());
                let __offset;
                {
                    let mut group = #ng_attach;
                    f(&mut group)?;
                    let written = group.written();
                    if written != count {
                        sbe_rt::cold();
                        return Err(sbe_rt::EncodeError::GroupCountMismatch {
                            declared: sbe_rt::group_diag_count(count as u64)?,
                            actual: sbe_rt::group_diag_count(written as u64)?,
                        });
                    }
                    __offset = group.cursor();
                }
                Ok(#next_stage {
                    buf: self.buf,
                    entry_start: self.entry_start,
                    offset: __offset,
                })
            }

            /// Nested-group `_unknown_size` variant — back-patches count.
            #[inline]
            pub fn #ng_snake_unknown<F>(self, f: F) -> Result<#next_stage<'a>, sbe_rt::EncodeError>
            where
                F: for<'b> FnOnce(&mut #ng_enc<'b>) -> sbe_rt::GroupResult,
            {
                if self.offset + #ng_dim > self.buf.len() {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::BufferTooShort {
                        field: "group entry",
                        needed: #ng_dim,
                        available: self.buf.len().saturating_sub(self.offset),
                    }
                    .into());
                }
                self.buf[self.offset..self.offset + #ng_dim]
                    .copy_from_slice(&#ng_enc::GROUP_DIM_TEMPLATE);
                let count_offset = self.offset + #num_off_idx;
                self.buf[count_offset..count_offset + #num_sz_lit].fill(0);
                let __offset;
                let actual: #ng_count_ty;
                {
                    let mut group = #ng_enc::attach(&mut *self.buf, self.offset + #ng_dim, #ng_count_max);
                    f(&mut group)?;
                    actual = group.written();
                    __offset = group.cursor();
                }
                self.buf[count_offset..count_offset + #num_sz_lit]
                    .copy_from_slice(&actual.#to_endian());
                Ok(#next_stage {
                    buf: self.buf,
                    entry_start: self.entry_start,
                    offset: __offset,
                })
            }
        }
    };

    let emit_var = |vd: &crate::structured_ir::MessageVarData,
                    next_stage: &syn::Ident|
     -> proc_macro2::TokenStream {
        let vd_snake = syn::Ident::new(&to_snake_case(&vd.name), span);
        let (_, prefix_sz, _, len_type) = get_vardata_info(elements, &vd.type_name);
        let pfx = syn::LitInt::new(&prefix_sz.to_string(), span);
        let len_ty = syn::Ident::new(&rust_type(len_type), span);
        let vd_name_lit = syn::LitStr::new(&vd.name, span);
        let schema_max_check = if let Some(max) = vd.max_length {
            let max_lit = syn::LitInt::new(&max.to_string(), span);
            quote::quote! { sbe_rt::check_var_data(#vd_name_lit, #max_lit, data.len())?; }
        } else {
            quote::quote! {}
        };
        let taken = owner_accessor_names(
            &g.fields,
            conversions,
            domain_types,
            &[],
            core::iter::empty(),
        );
        let str_setter = vardata_encode_str_setter(
            &vd_snake,
            &vd.name,
            vd.character_encoding.as_deref(),
            &quote::quote! { #next_stage<'a> },
            &taken,
        );
        quote::quote! {
            #[inline]
            #[must_use]
            pub fn #vd_snake(mut self, data: &[u8]) -> Result<#next_stage<'a>, sbe_rt::EncodeError> {
                #schema_max_check
                let needed = #pfx + data.len();
                if self.offset + needed > self.buf.len() {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::BufferTooShort {
                        field: "group entry",
                        needed,
                        available: self.buf.len().saturating_sub(self.offset),
                    });
                }
                sbe_rt::check_var_data(#vd_name_lit, #len_ty::MAX as usize, data.len())?;
                let len_bytes = (data.len() as #len_ty).#to_endian();
                self.buf[self.offset..self.offset + #pfx].copy_from_slice(&len_bytes);
                let start = self.offset + #pfx;
                sbe_rt::copy_payload(&mut self.buf[start..start + data.len()], data);
                self.offset = start + data.len();
                Ok(#next_stage {
                    buf: self.buf,
                    entry_start: self.entry_start,
                    offset: self.offset,
                })
            }

            #str_setter
        }
    };

    // Attach first tail to EntryEncoder when dynamic.
    if is_dynamic {
        if let Some(first) = tails.first() {
            let next = &stage_idents[1];
            match *first {
                TailRef::Nested(j) => {
                    entry_methods.extend(emit_nested(&g.groups[j], next, true));
                }
                TailRef::Var(j) => {
                    entry_methods.extend(emit_var(&g.var_data[j], next));
                }
            }
        }
    }

    // EntryComplete always generated (fixed-stride complete() + dynamic tails).
    if is_dynamic {
        ts.extend(quote::quote! {
            #[doc = concat!("Proven-complete entry for the `", stringify!(#entry_complete_ident), "` group.")]
            pub struct #entry_complete_ident<'a> {
                buf: &'a mut [u8],
                entry_start: usize,
                offset: usize,
            }
            impl<'a> #entry_complete_ident<'a> {
                #[inline]
                pub(crate) const fn into_cursor(self) -> usize {
                    self.offset
                }
            }
        });
    } else {
        // An entry is exactly one block, so the proof carries no cursor: the
        // group advances by `ENTRY_BLOCK_LENGTH` whatever proof comes back.
        ts.extend(quote::quote! {
            #[doc = concat!("Proven-complete entry for the `", stringify!(#entry_complete_ident), "` group.")]
            pub struct #entry_complete_ident<'a> {
                _entry: core::marker::PhantomData<&'a mut ()>,
            }
        });
    }

    let entry_complete_note: &str = if is_dynamic {
        " — write required tails in wire order to reach EntryComplete"
    } else {
        " — set fields then call `complete()`"
    };

    let entry_fields = if is_dynamic {
        quote::quote! {
            buf: &'a mut [u8],
            entry_start: usize,
            offset: usize,
        }
    } else {
        quote::quote! { block: &'a mut [u8; #block_len_lit], }
    };
    ts.extend(quote::quote! {
        #[doc = concat!("Entry encoder for the `", stringify!(#entry_enc_ident), "` group", #entry_complete_note, ".")]
        #[must_use = "entry encoder fields must be set before the next entry"]
        pub struct #entry_enc_ident<'a> {
            #entry_fields
        }

        impl<'a> #entry_enc_ident<'a> {
            #entry_methods
        }
    });

    // Intermediate stages: stage_idents[k] for k in 1..tails.len() has method for tails[k].
    if is_dynamic {
        for k in 1..tails.len() {
            let cur = &stage_idents[k];
            let next = &stage_idents[k + 1];
            let methods = match tails[k] {
                TailRef::Nested(j) => emit_nested(&g.groups[j], next, false),
                TailRef::Var(j) => emit_var(&g.var_data[j], next),
            };
            ts.extend(quote::quote! {
                /// Intermediate entry stage after a required tail — continue in wire order.
                #[must_use = "entry stage must continue writing required tails"]
                pub struct #cur<'a> {
                    buf: &'a mut [u8],
                    entry_start: usize,
                    offset: usize,
                }
                impl<'a> #cur<'a> {
                    #methods
                }
            });
        }
    }

    src.push_str(&ts.to_string());
    src.push('\n');
    src.push('\n');

    // Recursively generate nested Repeating Groups encoders
    for ng in &g.groups {
        let nested_name = format!("{}{}", name, to_pascal_case(&ng.name));
        generate_group_encoder(
            src,
            ng,
            elements,
            byte_order,
            &nested_name,
            &conversions,
            domain_types,
        );
    }
}
