//! Repeating-group decoder codegen.
//!
//! `generate_group_decoder` emits the group decoder flyweight, its random-access
//! `&self` accessors, nested group decoders (recursively), domain-object entry
//! builders, and the concrete consuming entry-level tail stages.

use crate::ir::{ByteOrder, Presence, PrimitiveType};
use crate::structured_ir::{
    FieldType, MessageGroup, SchemaElements, get_dimension_info, get_vardata_info, is_bool_enum,
    rust_type, var_data_after_short_block, vardata_header_expr,
};

use super::conversion_helpers::{
    FixedArrayTextKind, acting_accessors, domain_accessor_ident, enum_uses_null_as_option,
    field_has_conversion_free, find_domain_type, fixed_array_from_bulk_bytes,
    fixed_array_text_kind, named_accessor_ident, owner_accessor_names, tail_accessor_ident,
};
use super::field_type::field_type_ident;
use super::generate_entry_consuming_stages;
use super::runtime::{
    absent_composite_image, apply_set_choice_version_mask, block_length_guard, constant_value_expr,
    doc_attr_tokens, emit_field_consts, float_null_check, to_pascal_case, to_snake_case,
    versioned_bool_body,
};

/// Pure flyweight observers — discarding the return is almost always a mistake.
fn must_use_observer() -> proc_macro2::TokenStream {
    quote::quote! {
        #[must_use = "discarding this value is almost always a mistake"]
    }
}

pub(crate) fn generate_group_decoder(
    g: &MessageGroup,
    elements: &SchemaElements,
    byte_order: ByteOrder,
    scoped_name: &str,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    enable_meta_attributes: bool,
    enable_dispatch: bool,
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
    enable_display_debug: bool,
) -> proc_macro2::TokenStream {
    let mut ts = proc_macro2::TokenStream::new();
    let mu = must_use_observer();
    let span = proc_macro2::Span::call_site();
    let name = scoped_name.to_string();
    let decoder_ident = quote::format_ident!("{}Decoder", name);
    let entry_decoder_ident = quote::format_ident!("{}EntryDecoder", name);
    let (dim_name, dim_size, bl_field, count_field) =
        get_dimension_info(elements, &g.dimension_type);
    let order_suffix = match byte_order {
        ByteOrder::LittleEndian => "le",
        ByteOrder::BigEndian => "be",
    };
    let order_fn = quote::format_ident!("from_{}_bytes", order_suffix);
    let dim_name_ident = syn::Ident::new(&dim_name, proc_macro2::Span::call_site());
    let dim_size_lit = syn::LitInt::new(&dim_size.to_string(), proc_macro2::Span::call_site());
    let block_len_lit = syn::LitInt::new(
        &g.effective_block_length().to_string(),
        proc_macro2::Span::call_site(),
    );
    let bl_field_ident = syn::Ident::new(&bl_field, proc_macro2::Span::call_site());
    let count_field_ident = syn::Ident::new(&count_field, proc_macro2::Span::call_site());
    let g_name_lit = syn::LitStr::new(&g.name, proc_macro2::Span::call_site());
    let total_tail = g.groups.len() + g.var_data.len();
    // Entry field/tail names. Group entries do not rename against the static
    // reserved list, so the empty slice matches how their fixed accessors are
    // emitted. Convenience methods (acting_*, count/len) yield to these.
    let taken_entry_accessors = owner_accessor_names(
        &g.fields,
        conversions,
        domain_types,
        &[],
        g.groups
            .iter()
            .map(|ng| ng.name.as_str())
            .chain(g.var_data.iter().map(|v| v.name.as_str())),
    );
    // Bulk decode is only safe when every non-constant entry field is
    // present in all supported versions (sinceVersion == 0) and required.
    let bulk_decode_eligible = g.has_fixed_stride()
        && super::runtime::encodable_at(g.since_version)
        && g.fields.iter().all(|f| {
            f.presence == Presence::Constant
                || (f.presence != Presence::Optional && f.since_version == 0)
        });
    // Unified extent rule: see `emit_readable_extent_body` in runtime.rs.
    let min_extent_arms = crate::codegen::runtime::emit_readable_extent_body(&g.fields);

    let fixed_extent_validation = if g.has_fixed_stride() {
        quote::quote! {
            // The dimension-header check above proves
            // `entries_start <= buf.len()`, so the plain subtraction cannot
            // wrap and equals the saturating form.
            let available = buf.len() - entries_start;
            match count.checked_mul(block_length) {
                Some(entries_length) if entries_length <= available => {}
                entries_length => {
                    sbe_rt::cold();
                    return Err(sbe_rt::DecodeError::BufferTooShort {
                        field: #g_name_lit,
                        needed: entries_length.unwrap_or(usize::MAX),
                        available,
                    });
                }
            }
        }
    } else {
        quote::quote! {}
    };
    // One decision for every constructor. `wrap_with_parent` and
    // `wrap_trusted` both used to decide "is this stride readable?" on their
    // own, and the trusted path dropped the check. A parent entry's warm
    // extent proves the nested dimension header is in-bounds; it does not
    // prove this group's wire block length can hold the fields its getters
    // then read unchecked.
    let dimensions = quote::quote! {
        let min_fixed = #decoder_ident::min_readable_fixed_extent(acting_version);
        let (count, block_length) = sbe_rt::checked_group_dimensions(
            #g_name_lit,
            header.#count_field_ident() as u64,
            header.#bl_field_ident() as u64,
            min_fixed,
        )?;
    };

    // Dynamic groups have no constant stride, so the whole region cannot be
    // proven once at wrap time. Each private entry construction is instead
    // preceded by a proof of the acting fixed block at that position.
    //
    // That block is `acting_block_length`: `checked_group_dimensions` rejects a
    // stride below the acting-version minimum whenever the group has an entry,
    // and every proof below runs only for an entry (count or index in range).
    // So the per-entry cost is one subtraction and one comparison.
    //
    // The subtraction cannot wrap: `self.offset <= self.buf.len()` is an
    // invariant of the private fields whenever `count > 0`. The four
    // constructors are all here: `wrap_with_parent` (and the detached `wrap`
    // built from it) checks the dimension header end, `wrap_trusted`'s
    // contract requires it, and `wrap_absent_parent` has no entries. `rewind`
    // returns to that start. Here the cursor only advances by an entry extent,
    // whose tail walk returns an end within `buf` (each walker checks its own
    // extent). The one other writer, the consuming walk in `tail_stages.rs`,
    // takes the decoder by value and keeps its own cursor test, so no iterator
    // runs after it. Offsets that enter from outside (`skip`) keep their test.
    let dynamic_entry_extent_proof = quote::quote! {
        let __available = self.buf.len() - self.offset;
        if self.acting_block_length > __available {
            sbe_rt::cold();
            return Err(sbe_rt::DecodeError::BufferTooShort {
                field: #g_name_lit,
                needed: self.acting_block_length,
                available: __available,
            });
        }
    };

    // What `next()` tests before it hands out an entry, and the error it stores.
    let block_error = quote::quote! {
        sbe_rt::DecodeError::BufferTooShort {
            field: #g_name_lit,
            needed: self.acting_block_length,
            available,
        }
    };
    let (next_entry_too_short, next_entry_error) =
        if let Some(vd) = var_data_after_short_block(g, elements) {
            // One test for the block and the first length prefix after it. It is
            // written as the entry's own walk writes the prefix test, so the
            // compiler drops that one. The cold arm reports what the two would.
            let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
            let prefix_size_lit = syn::LitInt::new(&prefix_size.to_string(), span);
            let vd_name_lit = syn::LitStr::new(&vd.name, span);
            (
                quote::quote! {
                    self.offset + self.acting_block_length + #prefix_size_lit > self.buf.len()
                },
                quote::quote! {
                    if self.acting_block_length > available {
                        #block_error
                    } else {
                        sbe_rt::DecodeError::BufferTooShort {
                            field: #vd_name_lit,
                            needed: #prefix_size_lit,
                            available: available - self.acting_block_length,
                        }
                    }
                },
            )
        } else {
            (
                quote::quote! { self.acting_block_length > self.buf.len() - self.offset },
                block_error,
            )
        };

    // A dynamic group whose entry fails to decode has lost its framing: every
    // later offset in the group is derived from the failed entry's length. The
    // first error is stored, yielded once, and then the group is finished —
    // it can neither yield another entry nor construct a later message stage.
    // Fixed-stride groups have a constant, already-proven stride, so they carry
    // no poison state and no extra field.
    let clear_poison = if g.has_dynamic_entries() {
        quote::quote! { self.poisoned = None; }
    } else {
        proc_macro2::TokenStream::new()
    };
    let (poison_field, poison_init) = if g.has_dynamic_entries() {
        (
            quote::quote! { poisoned: Option<sbe_rt::DecodeError>, },
            quote::quote! { poisoned: None, },
        )
    } else {
        (
            proc_macro2::TokenStream::new(),
            proc_macro2::TokenStream::new(),
        )
    };

    // Struct definition + wrap() + wrap_with_parent() + is_empty()
    if let Some(ref desc) = g.description {
        ts.extend(doc_attr_tokens(desc));
    } else {
        ts.extend(quote::quote! {
            #[doc = concat!("Group `", stringify!(#decoder_ident), "` decoder — iterate entries in wire order.")]
        });
    }
    // When entries have nested groups or var-data, there is no constant stride,
    // so O(1) random access is not available — use the iterator or skip_n().
    if g.has_dynamic_entries() {
        ts.extend(quote::quote! {
            #[doc = " This group has entries with nested groups or var-data —"]
            #[doc = " there is no constant stride, so `entry_at` (O(1) random"]
            #[doc = " access) is **not** available. Use the [`Iterator`]"]
            #[doc = " implementation, [`Self::scan_entry_at`], or"]
            #[doc = " [`Self::skip_n`] to advance positionally instead."]
        });
    }
    ts.extend(quote::quote! {
        pub struct #decoder_ident<'a, C: sbe_rt::GroupContext = sbe_rt::Detached> {
            buf: &'a [u8],
            offset: usize,
            count: usize,
            start: usize,
            total: usize,
            acting_version: u16,
            acting_block_length: usize,
            // Parent message body position + acting block length, so
            // `skip_all` / the staged iterator's `finish()` can reconstruct
            // the next message decoder stage. Unused by random-access entry
            // accessors.
            parent_pos: usize,
            parent_block_length: usize,
            #poison_field
            // Zero-sized: attachment is a type-level fact, not a runtime flag.
            _context: core::marker::PhantomData<C>,
        }

        impl<'a, C: sbe_rt::GroupContext> #decoder_ident<'a, C> {
            /// Proof-dependent constructor: like `wrap()` but remembers the
            /// parent message body position and acting block length so
            /// `skip_all` / the staged iterator's `finish()` can rebuild the
            /// next stage.
            ///
            /// Private to the generated module — a caller outside it cannot
            /// invent parent state and then `finish()` into a message stage
            /// that never existed.
            ///
            /// # Safety
            /// `parent_pos` and `parent_block_length` must describe the message
            /// body this group is genuinely nested in, and `offset` must be that
            /// message's real dimension-header offset for this group. The
            /// dimension header, the acting block length, and the group extent
            /// are still validated here and may be untrusted.
            #[inline]
            unsafe fn wrap_with_parent(
                buf: &'a [u8],
                offset: usize,
                acting_version: u16,
                parent_pos: usize,
                parent_block_length: usize,
            ) -> Result<#decoder_ident<'a, sbe_rt::Attached>, sbe_rt::DecodeError> {
                // Trust boundary: always validate dimension header fits in buffer
                if offset.checked_add(#dim_size_lit).is_none_or(|end| end > buf.len()) {
                    sbe_rt::cold();
                    return Err(sbe_rt::DecodeError::BufferTooShort {
                        field: #g_name_lit,
                        needed: #dim_size_lit,
                        available: buf.len().saturating_sub(offset),
                    });
                }
                let bytes: [u8; #dim_size_lit] = read_bytes::<#dim_size_lit>(buf, offset);
                let header = #dim_name_ident(bytes);
                #dimensions
                let entries_start = offset + #dim_size_lit;
                #fixed_extent_validation
                Ok(#decoder_ident {
                    buf,
                    offset: entries_start,
                    count,
                    start: entries_start,
                    total: count,
                    acting_version,
                    acting_block_length: block_length,
                    parent_pos,
                    parent_block_length,
                    #poison_init
                    _context: core::marker::PhantomData,
                })
            }

            /// Attached decoder for a group that is not in the acting version:
            /// zero entries, zero bytes, immediately complete.
            ///
            /// # Safety
            /// `parent_pos` and `parent_block_length` must describe the message
            /// body this group is nested in, and `offset` must be the byte
            /// position where this group would have started had it been present.
            #[inline]
            const unsafe fn wrap_absent_parent(
                buf: &'a [u8],
                offset: usize,
                acting_version: u16,
                parent_pos: usize,
                parent_block_length: usize,
            ) -> #decoder_ident<'a, sbe_rt::Attached> {
                #decoder_ident {
                    buf,
                    offset,
                    count: 0,
                    start: offset,
                    total: 0,
                    acting_version,
                    acting_block_length: 0,
                    parent_pos,
                    parent_block_length,
                    #poison_init
                    _context: core::marker::PhantomData,
                }
            }

            #mu
            #[inline]
            pub const fn is_empty(&self) -> bool {
                self.count == 0
            }

            /// Wire-declared entries not yet consumed.
            ///
            /// O(1): `into_*` already read the SBE dimension header containing
            /// `numInGroup`. This does not promise that remaining entries will
            /// decode, so dynamic groups are not [`core::iter::ExactSizeIterator`].
            #mu
            #[inline]
            pub const fn remaining_entries(&self) -> usize {
                self.count
            }
        }

        impl<'a> #decoder_ident<'a, sbe_rt::Detached> {
            pub const ENTRY_BLOCK_LENGTH: usize = #block_len_lit;

            /// Minimum entry bytes needed to safely read every **required**
            /// fixed field present at `acting_version`.
            ///
            /// Version-aware, and not always the compiled
            /// `ENTRY_BLOCK_LENGTH`: a forward-compatible reader accepts a
            /// wire block length it does not recognise, but never one too
            /// small for the fields it will actually read.
            #[must_use = "this extent is the minimum readable body size; ignoring it skips a bounds check"]
            #[inline]
            pub const fn min_readable_fixed_extent(acting_version: u16) -> usize {
                #min_extent_arms
            }

            /// Wrap a standalone group at its dimension header, with bounds
            /// checks.
            ///
            /// This is the only public constructor. It validates the dimension
            /// header, rejects a wire block length too small to hold the
            /// required fixed fields active at `acting_version`, and — for
            /// fixed-stride groups — proves the whole entry region at once.
            ///
            /// The result is *detached*: it iterates, random-accesses, and
            /// rewinds, but has no parent message to complete into, so it has
            /// no `finish` / `skip_remaining`.
            #[inline]
            pub fn wrap(
                buf: &'a [u8],
                offset: usize,
                acting_version: u16,
            ) -> Result<#decoder_ident<'a, sbe_rt::Detached>, sbe_rt::DecodeError> {
                // SAFETY: a standalone group has no parent to prove; the zero
                // parent position can never be observed, because a detached
                // decoder cannot reach a message stage.
                let attached = unsafe {
                    <#decoder_ident<'a, sbe_rt::Attached>>::wrap_with_parent(
                        buf, offset, acting_version, 0, 0,
                    )?
                };
                Ok(#decoder_ident {
                    buf: attached.buf,
                    offset: attached.offset,
                    count: attached.count,
                    start: attached.start,
                    total: attached.total,
                    acting_version: attached.acting_version,
                    acting_block_length: attached.acting_block_length,
                    parent_pos: attached.parent_pos,
                    parent_block_length: attached.parent_block_length,
                    #poison_init
                    _context: core::marker::PhantomData,
                })
            }
        }
    });

    // remaining(), rewind()
    ts.extend(quote::quote! {
        impl<'a, C: sbe_rt::GroupContext> #decoder_ident<'a, C> {
            /// Entries not yet advanced (count), not a byte slice.
            /// For message-level byte tails use `get_metadata().remaining()`.
            /// Prefer [`Self::remaining_entries`] at call sites that mean
            /// group cardinality rather than a byte tail.
            #mu
            #[inline]
            pub const fn remaining(&self) -> usize {
                self.remaining_entries()
            }

            /// Wrap a proven dimension header and fixed-stride entry region.
            /// Still rejects strides too short for the acting-version fields.
            /// Prefer [`Self::wrap`] / [`Self::wrap_with_parent`].
            ///
            /// # Safety
            /// `offset + dimension_header_size` must not overflow and must be
            /// ≤ `buf.len()`. For fixed-block groups (no nested tail),
            /// `offset + dim + count * acting_block_length` must also fit. Entry
            /// accessors then use unchecked fixed-field reads under that proof.
            #[inline]
            pub(crate) unsafe fn wrap_trusted(
                buf: &'a [u8], offset: usize, acting_version: u16,
                parent_pos: usize, parent_block_length: usize,
            ) -> Result<Self, sbe_rt::DecodeError> {
                let bytes: [u8; #dim_size_lit] = unsafe { read_bytes_unchecked::<#dim_size_lit>(buf, offset) };
                let header = #dim_name_ident(bytes);
                #dimensions
                Ok(Self {
                    buf, offset: offset + #dim_size_lit, count, start: offset + #dim_size_lit,
                    total: count, acting_version, acting_block_length: block_length,
                    parent_pos, parent_block_length,
                    #poison_init
                    _context: core::marker::PhantomData,
                })
            }

            /// Restart iteration from the group's proven start.
            ///
            /// This is the one operation that clears a poisoned group: the
            /// start offset was validated at wrap time, so retrying from there
            /// is sound even after an entry failed.
            #[inline]
            pub const fn rewind(&mut self) -> &mut Self {
                self.offset = self.start;
                self.count = self.total;
                #clear_poison
                self
            }
        }
    });

    // skip_n()
    if g.has_fixed_stride() {
        // no tails: tail_offset_0 is a no-op
        // (count-based total_tail remains for index use below)
        // Build field read expressions for bulk_decode (reverse of
        // add_struct's struct_write in generate_group_encoder).
        let entry_struct_ident = syn::Ident::new(&format!("{}Entry", name), span);
        let mut field_reads = proc_macro2::TokenStream::new();
        for f in &g.fields {
            if f.presence == Presence::Constant {
                continue;
            }
            let f_name = syn::Ident::new(&to_snake_case(&f.name), span);
            let f_offset = syn::Index::from(f.offset);
            let f_size = syn::LitInt::new(&f.field_type.size().to_string(), span);
            match &f.field_type {
                // A composite of constants takes no wire space: there is nothing to read.
                FieldType::Composite { size: 0, .. } => {
                    let f_ty = field_type_ident(&f.field_type, span);
                    field_reads.extend(quote::quote! { #f_name: #f_ty([]), });
                }
                FieldType::Composite { .. } => {
                    let f_ty = field_type_ident(&f.field_type, span);
                    field_reads.extend(quote::quote! {
                        #f_name: {
                            let mut bytes = [0u8; #f_size];
                            bytes.copy_from_slice(&block[#f_offset..#f_offset + #f_size]);
                            #f_ty(bytes)
                        },
                    });
                }
                FieldType::Enum { encoding_type, .. } => {
                    let r_ty = syn::Ident::new(&rust_type(*encoding_type), span);
                    field_reads.extend(quote::quote! {
                        #f_name: {
                            let raw = #r_ty::#order_fn(
                                block[#f_offset..#f_offset + #f_size].try_into().unwrap()
                            );
                            raw.into()
                        },
                    });
                }
                FieldType::Set {
                    name: set_name,
                    encoding_type,
                } => {
                    let r_ty: syn::Type = syn::parse_str(rust_type(*encoding_type)).unwrap();
                    // The getter's version mask, so both ways of reading agree.
                    let word = apply_set_choice_version_mask(
                        elements,
                        set_name,
                        &r_ty,
                        quote::quote! {
                            #r_ty::#order_fn(
                                block[#f_offset..#f_offset + #f_size].try_into().unwrap()
                            )
                        },
                    );
                    field_reads.extend(quote::quote! {
                        #f_name: {
                            let raw = #word;
                            raw.into()
                        },
                    });
                }
                FieldType::Primitive(pt, Some(len)) => {
                    let len_lit = syn::LitInt::new(&len.to_string(), span);
                    let r_ty = syn::Ident::new(&rust_type(*pt), span);
                    field_reads.extend(quote::quote! {
                        #f_name: {
                            let mut arr = [0 as #r_ty; #len_lit];
                            let mut i = 0usize;
                            while i < #len_lit {
                                let elem_offset = #f_offset + i * core::mem::size_of::<#r_ty>();
                                arr[i] = #r_ty::#order_fn(
                                    block[elem_offset..][..core::mem::size_of::<#r_ty>()].try_into().unwrap()
                                );
                                i += 1;
                            }
                            arr
                        },
                    });
                }
                FieldType::Primitive(pt, None) => {
                    let r_ty = syn::Ident::new(&rust_type(*pt), span);
                    field_reads.extend(quote::quote! {
                        #f_name: #r_ty::#order_fn(
                            block[#f_offset..#f_offset + #f_size].try_into().unwrap()
                        ),
                    });
                }
            }
        }

        // Eager owned rows can only be emitted when the row type can represent
        // every valid acting version: flat, required, since-v0 fields. An
        // optional or versioned field has no representation in a plain struct,
        // so a bulk row would have to fabricate a value for something absent.
        // Groups the configured `encode_version` drops are excluded: their
        // encoder is not generated, and it owns the `{Group}Entry` struct that
        // `bulk_decode` names. Under default generation every group qualifies.
        let bulk_methods = if bulk_decode_eligible {
            let zero_width = g
                .fields
                .iter()
                .all(|f| f.presence == Presence::Constant || f.field_type.size() == 0);
            let copy_entries = if zero_width {
                // No entry has a byte to read, whatever the strides say: the count decides.
                quote::quote! { dst.extend((0..cap).map(|_| #entry_struct_ident { #field_reads })); }
            } else {
                quote::quote! {
                    let read = |block: &[u8]| #entry_struct_ident { #field_reads };
                    if self.acting_block_length == #block_len_lit {
                        // Entries of this schema's own size: with a constant length the
                        // field reads need no bounds check.
                        let (blocks, _) = region.as_chunks::<#block_len_lit>();
                        dst.extend(blocks.iter().map(|block| read(block)));
                    } else {
                        // `max(1)`: only an empty group may declare a zero stride.
                        dst.extend(region.chunks_exact(self.acting_block_length.max(1)).map(read));
                    }
                }
            };
            quote::quote! {
                /// Bulk-decode all remaining entries into a caller-owned `Vec`.
                /// Zero-allocation after warm-up — the caller reuses the
                /// destination buffer across messages.
                #[inline]
                pub fn bulk_decode_into(
                    &mut self,
                    dst: &mut Vec<#entry_struct_ident>,
                ) -> Result<usize, sbe_rt::DecodeError> {
                    let needed = self.count.saturating_mul(self.acting_block_length);
                    let region = self.buf.get(self.offset..).and_then(|rest| rest.get(..needed));
                    let Some(region) = region else {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #g_name_lit,
                            needed,
                            available: self.buf.len().saturating_sub(self.offset),
                        });
                    };
                    let cap = self.count;
                    dst.clear();
                    #copy_entries
                    self.offset += needed;
                    self.count = 0;
                    Ok(cap)
                }

                /// [`Self::bulk_decode_into`] for a caller with no `Vec` to reuse.
                #[inline]
                pub fn bulk_decode(&mut self) -> Result<Vec<#entry_struct_ident>, sbe_rt::DecodeError> {
                    let mut out = Vec::new();
                    self.bulk_decode_into(&mut out)?;
                    Ok(out)
                }
            }
        } else {
            proc_macro2::TokenStream::new()
        };

        ts.extend(quote::quote! {
            impl<'a, C: sbe_rt::GroupContext> #decoder_ident<'a, C> {
                #[inline]
                pub const fn skip_n(&mut self, n: usize) -> Result<(), sbe_rt::DecodeError> {
                    if n > self.count {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #g_name_lit,
                            needed: n.saturating_mul(self.acting_block_length),
                            available: self.count.saturating_mul(self.acting_block_length),
                        });
                    }
                    self.offset += n.saturating_mul(self.acting_block_length);
                    self.count -= n;
                    Ok(())
                }
                #bulk_methods

            }
        });
    } else {
        ts.extend(quote::quote! {
            impl<'a, C: sbe_rt::GroupContext> #decoder_ident<'a, C> {
                #[inline]
                pub fn skip_n(&mut self, n: usize) -> Result<(), sbe_rt::DecodeError> {
                    if n > self.count {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #g_name_lit,
                            needed: n.saturating_mul(<#decoder_ident<'_, sbe_rt::Detached>>::ENTRY_BLOCK_LENGTH),
                            available: self.count.saturating_mul(<#decoder_ident<'_, sbe_rt::Detached>>::ENTRY_BLOCK_LENGTH),
                        });
                    }
                    for _ in 0..n {
                        #dynamic_entry_extent_proof
                        // SAFETY: `self.offset <= buf.len()` by the cursor
                        // invariant (`dynamic_entry_extent_proof`) and the
                        // acting fixed block after it is checked directly above;
                        // encoded_length re-validates the dynamic tail, var-data
                        // maxima included.
                        let entry = unsafe {
                            #entry_decoder_ident::wrap(
                                self.buf,
                                self.offset,
                                self.acting_block_length,
                                self.acting_version,
                            )
                        };
                        self.offset += entry.encoded_length()?;
                        self.count -= 1;
                    }
                    Ok(())
                }
            }
        });
    }

    // Random access is direct for fixed entries. Entries with nested tails
    // must be walked because their encoded lengths are not a constant stride.
    if g.has_fixed_stride() {
        ts.extend(quote::quote! {
            impl<'a, C: sbe_rt::GroupContext> #decoder_ident<'a, C> {
                #[inline]
                pub fn entry_at(&self, idx: usize) -> Result<#entry_decoder_ident<'a>, sbe_rt::DecodeError> {
                    if idx >= self.total {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #g_name_lit,
                            needed: idx.saturating_add(1).saturating_mul(self.acting_block_length),
                            available: self.total.saturating_mul(self.acting_block_length),
                        });
                    }
                    let offset = self.start + idx * self.acting_block_length;
                    debug_assert!(
                        self.acting_block_length <= self.buf.len() - offset,
                        "fixed-stride group extent was proven at wrap"
                    );
                    // SAFETY: every constructor proves that `total` blocks fit
                    // after `start` (`next` walks the same region), and
                    // `idx < total`, so this block is within the slice and
                    // neither the product nor the sum overflows.
                    Ok(unsafe {
                        #entry_decoder_ident::wrap(
                            self.buf,
                            offset,
                            self.acting_block_length,
                            self.acting_version,
                        )
                    })
                }
            }
        });
    } else {
        ts.extend(quote::quote! {
            impl<'a, C: sbe_rt::GroupContext> #decoder_ident<'a, C> {
                #[inline]
                pub fn scan_entry_at(&self, idx: usize) -> Result<#entry_decoder_ident<'a>, sbe_rt::DecodeError> {
                    if idx >= self.total {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #g_name_lit,
                            needed: idx.saturating_add(1).saturating_mul(<#decoder_ident<'_, sbe_rt::Detached>>::ENTRY_BLOCK_LENGTH),
                            available: self.total.saturating_mul(<#decoder_ident<'_, sbe_rt::Detached>>::ENTRY_BLOCK_LENGTH),
                        });
                    }
                    // Random access, like iteration: earlier entries and this
                    // one are bounds-checked only; getters check their maxima.
                    let mut offset = self.start;
                    for _ in 0..idx {
                        offset = #entry_decoder_ident::skip_with::<false>(
                            self.buf,
                            offset,
                            self.acting_block_length,
                            self.acting_version,
                        )?;
                    }
                    let available = self.buf.len().saturating_sub(offset);
                    if offset > self.buf.len() || self.acting_block_length > available {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #g_name_lit,
                            needed: self.acting_block_length,
                            available,
                        });
                    }
                    // SAFETY: skip walked prior entries and the acting fixed
                    // block at `offset` is proven above; iter_extent
                    // validates the dynamic tail's bounds.
                    let entry = unsafe {
                        #entry_decoder_ident::wrap(
                            self.buf,
                            offset,
                            self.acting_block_length,
                            self.acting_version,
                        )
                    };
                    entry.iter_extent()?;
                    Ok(entry)
                }
            }
        });
    }

    if g.has_fixed_stride() {
        ts.extend(quote::quote! {
            impl<'a, C: sbe_rt::GroupContext> Iterator for #decoder_ident<'a, C> {
                type Item = #entry_decoder_ident<'a>;

                #[inline]
                fn next(&mut self) -> Option<Self::Item> {
                    if self.count == 0 {
                        return None;
                    }
                    // SAFETY: wrap_with_parent validated dim + count*block_length
                    // for fixed groups; offset walks that region one block at a time.
                    let entry = unsafe {
                        #entry_decoder_ident::wrap(
                            self.buf,
                            self.offset,
                            self.acting_block_length,
                            self.acting_version,
                        )
                    };
                    self.offset += self.acting_block_length;
                    self.count -= 1;
                    Some(entry)
                }

                #[inline]
                fn size_hint(&self) -> (usize, Option<usize>) {
                    (self.count, Some(self.count))
                }
            }

            impl<'a, C: sbe_rt::GroupContext> ExactSizeIterator for #decoder_ident<'a, C> {
                #[inline]
                fn len(&self) -> usize {
                    self.count
                }
            }
        });
    } else {
        ts.extend(quote::quote! {
            impl<'a, C: sbe_rt::GroupContext> Iterator for #decoder_ident<'a, C> {
                type Item = Result<#entry_decoder_ident<'a>, sbe_rt::DecodeError>;

                #[inline]
                fn next(&mut self) -> Option<Self::Item> {
                    // Finished: count is zero, either because iteration is
                    // done or because a failure zeroed it with the poison (the
                    // error was already yielded once; every later offset in
                    // this group came from the entry that failed, so there is
                    // nothing truthful left to produce).
                    if self.count == 0 {
                        return None;
                    }
                    // `count > 0`, so the wrap proved the acting block holds
                    // every required field: the hot path is one test. No cursor
                    // test: `self.offset <= buf.len()` is a field invariant (see
                    // `dynamic_entry_extent_proof`).
                    if #next_entry_too_short {
                        let available = self.buf.len() - self.offset;
                        let error = #next_entry_error;
                        // Zero the count with the poison so `remaining()`,
                        // `is_empty()`, and `size_hint()` all agree with what
                        // iteration will actually yield. `rewind()` restores it
                        // from `total`, so nothing is lost.
                        self.poisoned = Some(error);
                        self.count = 0;
                        sbe_rt::cold();
                        return Some(Err(error));
                    }
                    // SAFETY: `self.offset <= buf.len()` by the cursor invariant
                    // (`dynamic_entry_extent_proof`) and the acting fixed block
                    // after it is checked directly above; iter_extent()
                    // re-validates the dynamic tail's bounds before advancing.
                    // Getters check their own maxima.
                    let entry = unsafe {
                        #entry_decoder_ident::wrap(
                            self.buf,
                            self.offset,
                            self.acting_block_length,
                            self.acting_version,
                        )
                    };
                    let size = match entry.iter_extent() {
                        Ok(s) => s,
                        Err(e) => {
                            self.poisoned = Some(e);
                            self.count = 0;
                            sbe_rt::cold();
                            return Some(Err(e));
                        }
                    };
                    self.offset += size;
                    self.count -= 1;
                    Some(Ok(entry))
                }

                /// Conservative: the declared count is an upper bound, but a
                /// malformed entry can end iteration early, so the lower bound
                /// is zero. This group is deliberately **not**
                /// `ExactSizeIterator` — a size-based allocation must not trust
                /// a count the wire has not yet justified.
                ///
                /// Poisoning zeroes the count, so this collapses to `(0, Some(0))`
                /// on a broken group without a separate branch.
                #[inline]
                fn size_hint(&self) -> (usize, Option<usize>) {
                    (0, Some(self.count))
                }
            }

            /// Exhausted by count or by poison, `next()` keeps returning `None`.
            ///
            /// [`Self::rewind`] is the documented exception: it is not `next`,
            /// and it deliberately restarts a *new* iteration from the start
            /// offset proven at wrap time. Do not call it partway through an
            /// adaptor that has cached this fuse.
            impl<'a, C: sbe_rt::GroupContext> core::iter::FusedIterator for #decoder_ident<'a, C> {}
        });
    }

    let mut entry_body = proc_macro2::TokenStream::new();
    entry_body.extend(acting_accessors(
        &taken_entry_accessors,
        &quote::quote! { self },
        &mu,
    ));
    // Entry decoders keep a one-shot extent cache in every lane: the group
    // iterator computes each entry's end to advance, and the last var-data
    // accessor reuses it instead of re-reading its length header. Dropping it
    // makes full-message decode lose to sbe-tool, which the
    // `decode_full_message` gate measures. The message-level progressive cache
    // is a separate, opt-in lane (`memoized_decoder.rs`).
    let entry_cache_init = quote::quote! { tail_end: core::cell::Cell::new(None), };
    let entry_cache_field = quote::quote! {
        /// One-shot entry-extent cache: filled by iteration's bounds-only
        /// `iter_extent` or by `encoded_length`, reused by the last var-data
        /// accessor, which checks its own maximum. `Cell` keeps `&self`
        /// getters and makes the entry `Send` + `!Sync`.
        tail_end: core::cell::Cell<Option<usize>>,
    };

    // wrap() method header. Entries with tail components carry a one-shot
    // tail-end cache: the group iterator computes the entry extent to
    // advance, and var-data accessors reuse it instead of re-reading the
    // length header.
    if total_tail == 0 {
        entry_body.extend(quote::quote! {
            pub const ENTRY_BLOCK_LENGTH: usize = #block_len_lit;

            /// Private entry wrap after the group iterator (or equivalent)
            /// has proven the acting fixed block is in-bounds at `offset`.
            ///
            /// # Safety
            /// `offset <= buf.len()` and `acting_block_length <= buf.len() - offset`,
            /// and `acting_block_length` covers the minimum readable fixed extent
            /// at `acting_version` (the group's dimension check proves this for
            /// every entry it hands out). Fixed-field getters read unchecked only
            /// within the proven acting block: required fields lie within the
            /// minimum readable extent, and any other field is read only behind
            /// its version and block-length guards.
            #[inline]
            const unsafe fn wrap(
                buf: &'a [u8],
                offset: usize,
                acting_block_length: usize,
                acting_version: u16,
            ) -> Self {
                Self {
                    buf,
                    offset,
                    acting_version,
                    acting_block_length,
                }
            }
        });
    } else {
        entry_body.extend(quote::quote! {
            pub const ENTRY_BLOCK_LENGTH: usize = #block_len_lit;

            /// Private entry wrap after the group iterator has proven extents.
            ///
            /// # Safety
            /// `offset <= buf.len()` and `acting_block_length <= buf.len() - offset`.
            /// Before any fixed-field getter runs, `acting_block_length` must also
            /// cover the minimum readable fixed extent at `acting_version` (the
            /// group's dimension check proves this for every entry it hands out;
            /// `skip_with` uses the entry only for its tail walk). Fixed-field
            /// getters then read unchecked only within the proven acting block,
            /// any field past the minimum behind its version and block-length
            /// guards. The tail walk starts at `offset + acting_block_length`
            /// unchecked on the strength of this contract. The dynamic tails need
            /// no proof here: they are read with checked bounds when traversed,
            /// and only then cached.
            #[inline]
            const unsafe fn wrap(
                buf: &'a [u8],
                offset: usize,
                acting_block_length: usize,
                acting_version: u16,
            ) -> Self {
                Self {
                    buf,
                    offset,
                    acting_version,
                    acting_block_length,
                    #entry_cache_init
                }
            }
        });
    }

    for f in &g.fields {
        let f_name = to_snake_case(&f.name);
        // In converter mode, Decimal-composite-backed raw entry accessors are
        // suffixed _wire when a conversion is configured (same rule as
        // message-level fields).
        let wire_name = field_has_conversion_free(f, conversions).then(|| format!("{f_name}_wire"));
        let accessor_name = wire_name.as_deref().unwrap_or(&f_name);
        let f_name_ident = syn::Ident::new(accessor_name, proc_macro2::Span::call_site());
        let raw_ident = syn::Ident::new(&format!("raw_{}", f_name), proc_macro2::Span::call_site());
        let offset_lit = syn::LitInt::new(&f.offset.to_string(), proc_macro2::Span::call_site());
        let f_name_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());

        if let Some(ref desc) = f.description {
            entry_body.extend(doc_attr_tokens(desc));
        }

        match &f.field_type {
            FieldType::Primitive(prim, length) => {
                let r_type = rust_type(*prim);
                let r_type_ty: syn::Type = syn::parse_str(r_type).unwrap();
                let prim_size = prim.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());

                if f.presence == Presence::Constant {
                    if let Some(ref val) = f.constant_value {
                        if *prim == PrimitiveType::Char && val.len() > 1 {
                            let val_lit = syn::LitStr::new(val, proc_macro2::Span::call_site());
                            entry_body.extend(quote::quote! {
                                #mu
                                #[inline]
                                pub const fn #f_name_ident(&self) -> &'static str {
                                    #val_lit
                                }
                            });
                        } else {
                            let expr = constant_value_expr(*prim, val);
                            let expr_parsed: syn::Expr = syn::parse_str(&expr).unwrap();
                            entry_body.extend(quote::quote! {
                                #mu
                                #[inline]
                                pub const fn #f_name_ident(&self) -> #r_type_ty {
                                    #expr_parsed
                                }
                            });
                        }
                    }
                } else if let Some(len) = length {
                    let len_lit =
                        syn::LitInt::new(&len.to_string(), proc_macro2::Span::call_site());

                    // Build unrolled element parses via direct constant indexing of a
                    // bulk-read local `all` array. One bulk read (single bounds check
                    // via read_bytes) + direct constant indexing (no per-element
                    // bounds check). Matching the message-level decoder pattern.
                    let total_size_lit = syn::LitInt::new(
                        &(prim_size * len).to_string(),
                        proc_macro2::Span::call_site(),
                    );
                    let offset_end_lit = syn::LitInt::new(
                        &(f.offset + prim_size * len).to_string(),
                        proc_macro2::Span::call_site(),
                    );
                    let since_lit = syn::LitInt::new(
                        &f.since_version.to_string(),
                        proc_macro2::Span::call_site(),
                    );
                    let elements =
                        fixed_array_from_bulk_bytes(&r_type_ty, *prim, prim_size, *len, &order_fn);
                    // Skip `acting_version < 0` (always false for u16).
                    let version_guard = if f.since_version > 0 {
                        quote::quote! {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return [0 as #r_type_ty; #len_lit];
                            }
                        }
                    } else {
                        quote::quote! {
                            if #offset_end_lit > self.acting_block_length {
                                return [0 as #r_type_ty; #len_lit];
                            }
                        }
                    };
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #f_name_ident(&self) -> [#r_type_ty; #len_lit] {
                            #version_guard
                            let offset = self.offset + #offset_lit;
                            let all: [u8; #total_size_lit] = unsafe { read_bytes_unchecked::<#total_size_lit>(self.buf, offset) };
                            #elements
                        }
                    });
                    if prim_size == 1
                        && let Some(kind) =
                            fixed_array_text_kind(*prim, f.character_encoding.as_deref())
                        && let Some(as_str) = named_accessor_ident(
                            &format!("{}_as_str", to_snake_case(&f.name)),
                            &taken_entry_accessors,
                        )
                    {
                        let field_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());
                        let ascii = matches!(kind, FixedArrayTextKind::Ascii);
                        let since_check = if f.since_version > 0 {
                            quote::quote! {
                                if self.acting_version < #since_lit
                                    || #offset_end_lit > self.acting_block_length
                                {
                                    return Ok("");
                                }
                            }
                        } else {
                            quote::quote! {
                                if #offset_end_lit > self.acting_block_length {
                                    return Ok("");
                                }
                            }
                        };
                        entry_body.extend(quote::quote! {
                            /// This fixed text field with trailing NUL padding removed.
                            #[inline]
                            pub fn #as_str(&self) -> Result<&str, sbe_rt::DecodeError> {
                                #since_check
                                let offset = self.offset + #offset_lit;
                                let bytes = &self.buf[offset..offset + #len_lit];
                                sbe_rt::decode_fixed_text(#field_lit, bytes, #ascii)
                            }
                        });
                    }
                } else if f.presence == Presence::Optional {
                    let null_val = f.null_value.unwrap_or(0);
                    let null_check =
                        if *prim == PrimitiveType::Float || *prim == PrimitiveType::Double {
                            float_null_check(*prim, f.null_value)
                        } else {
                            format!("val == {}_u64 as {}", null_val, r_type)
                        };
                    let null_check_expr: syn::Expr = syn::parse_str(&null_check).unwrap();
                    let offset_end_lit = syn::LitInt::new(
                        &(f.offset + prim_size).to_string(),
                        proc_macro2::Span::call_site(),
                    );
                    let since_lit = syn::LitInt::new(
                        &f.since_version.to_string(),
                        proc_macro2::Span::call_site(),
                    );

                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #f_name_ident(&self) -> Option<#r_type_ty> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            let val = #r_type_ty::#order_fn(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) });
                            if #null_check_expr {
                                None
                            } else {
                                Some(val)
                            }
                        }
                    });
                } else if f.since_version > 0 {
                    let offset_end_lit = syn::LitInt::new(
                        &(f.offset + prim_size).to_string(),
                        proc_macro2::Span::call_site(),
                    );
                    let since_lit = syn::LitInt::new(
                        &f.since_version.to_string(),
                        proc_macro2::Span::call_site(),
                    );
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #f_name_ident(&self) -> Option<#r_type_ty> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            Some(#r_type_ty::#order_fn(
                                unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) }
                            ))
                        }
                    });
                } else {
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #f_name_ident(&self) -> #r_type_ty {
                            let offset = self.offset + #offset_lit;
                            #r_type_ty::#order_fn(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) })
                        }
                    });
                }
            }
            FieldType::Composite {
                name: comp_name,
                size: comp_size,
            } => {
                let target_name = to_pascal_case(comp_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let comp_size_lit =
                    syn::LitInt::new(&comp_size.to_string(), proc_macro2::Span::call_site());
                let target_decoder_name = syn::Ident::new(
                    &format!("{}Decoder", target_name),
                    proc_macro2::Span::call_site(),
                );

                let offset_end_lit = syn::LitInt::new(
                    &(f.offset + comp_size).to_string(),
                    proc_macro2::Span::call_site(),
                );
                let since_lit =
                    syn::LitInt::new(&f.since_version.to_string(), proc_macro2::Span::call_site());
                // Past the block, the flyweight reads the encoder's null image.
                // SAFETY (the three `wrap_unchecked` calls below): the null image
                // is exactly the composite's size. The entry's acting block is
                // proven in bounds, and a group whose `blockLength` is below the
                // entry's minimum fixed extent is rejected when it has entries. A
                // `sinceVersion` composite is read only when the version test and
                // `end <= acting_block_length` pass; an optional one only past the
                // block-length guard; a required since-0 one lies within the
                // minimum fixed extent.
                let null_image =
                    absent_composite_image(f, comp_name, *comp_size, byte_order, elements);
                let wrap_ctor = super::runtime::composite_decoder_ctor_of(
                    elements,
                    comp_name,
                    "wrap_unchecked",
                );
                let flyweight_guard = block_length_guard(
                    f,
                    f.offset + comp_size,
                    &quote::quote! { unsafe { #target_decoder_name::#wrap_ctor(&#null_image, 0) } },
                );
                let value_guard = block_length_guard(
                    f,
                    f.offset + comp_size,
                    &quote::quote! { #target_ident(#null_image) },
                );

                // Default: flyweight (zero-copy).
                if f.since_version > 0 {
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #f_name_ident(&self) -> Option<#target_decoder_name<'_>> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            Some(unsafe { #target_decoder_name::#wrap_ctor(self.buf, offset) })
                        }
                    });
                } else {
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub const fn #f_name_ident(&self) -> #target_decoder_name<'_> {
                            #flyweight_guard
                            let offset = self.offset + #offset_lit;
                            unsafe { #target_decoder_name::#wrap_ctor(self.buf, offset) }
                        }
                    });
                }

                let as_struct_ident =
                    syn::Ident::new(&format!("{}_value", f_name), proc_macro2::Span::call_site());
                if f.since_version > 0 {
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #as_struct_ident(&self) -> Option<#target_ident> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            Some(#target_ident(
                                unsafe { read_bytes_unchecked::<#comp_size_lit>(self.buf, offset) }
                            ))
                        }

                        #mu
                        #[inline]
                        pub fn #raw_ident(&self) -> Option<#target_ident> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            Some(#target_ident(
                                unsafe { read_bytes_unchecked::<#comp_size_lit>(self.buf, offset) }
                            ))
                        }
                    });
                } else {
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #as_struct_ident(&self) -> #target_ident {
                            #value_guard
                            let offset = self.offset + #offset_lit;
                            #target_ident(unsafe { read_bytes_unchecked::<#comp_size_lit>(self.buf, offset) })
                        }

                        #mu
                        #[inline]
                        pub const fn #raw_ident(&self) -> #target_ident {
                            #value_guard
                            let offset = self.offset + #offset_lit;
                            let mut bytes = [0u8; #comp_size_lit];
                            bytes.copy_from_slice(unsafe { core::slice::from_raw_parts(self.buf.as_ptr().add(offset), #comp_size_lit) });
                            #target_ident(bytes)
                        }
                    });
                }

                // no lazy alias, base accessor is canonical; delete branch if lazy aliases never return
            }
            FieldType::Enum {
                name: enum_name,
                encoding_type,
            } => {
                let target_name = to_pascal_case(enum_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let r_type = rust_type(*encoding_type);
                let r_type_ty: syn::Type = syn::parse_str(r_type).unwrap();
                let prim_size = encoding_type.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());

                let offset_end_lit = syn::LitInt::new(
                    &(f.offset + prim_size).to_string(),
                    proc_macro2::Span::call_site(),
                );
                let since_lit =
                    syn::LitInt::new(&f.since_version.to_string(), proc_macro2::Span::call_site());
                // A constant takes no wire space: return the schema value, as
                // message level does, never a read past the entry block.
                if f.presence == Presence::Constant {
                    if let Some(ref val) = f.constant_value {
                        let variant = val.rsplit('.').next().unwrap_or(val);
                        let variant_ident = syn::Ident::new(
                            &to_pascal_case(variant),
                            proc_macro2::Span::call_site(),
                        );
                        entry_body.extend(quote::quote! {
                            #mu
                            #[inline]
                            pub const fn #f_name_ident(&self) -> #target_ident {
                                #target_ident::#variant_ident
                            }
                        });
                    }
                } else if f.since_version > 0 {
                    let value = quote::quote! {
                        #target_ident::from_raw(#r_type_ty::#order_fn(
                            unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) }
                        ))
                    };
                    let value =
                        if enum_uses_null_as_option(enum_name, null_as_option, all_enums_as_option)
                        {
                            quote::quote! { #value.as_option() }
                        } else {
                            quote::quote! { Some(#value) }
                        };
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #f_name_ident(&self) -> Option<#target_ident> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            #value
                        }

                        #mu
                        #[inline]
                        pub fn #raw_ident(&self) -> Option<#r_type_ty> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            Some(#r_type_ty::#order_fn(
                                unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) }
                            ))
                        }
                    });
                } else {
                    let end = f.offset + prim_size;
                    let raw_guard =
                        block_length_guard(f, end, &quote::quote! { #target_ident::NullVal.raw() });
                    let raw_getter = quote::quote! {
                        #mu
                        #[inline]
                        pub const fn #raw_ident(&self) -> #r_type_ty {
                            #raw_guard
                            let offset = self.offset + #offset_lit;
                            let mut bytes = [0u8; #prim_size_lit];
                            bytes.copy_from_slice(unsafe { core::slice::from_raw_parts(self.buf.as_ptr().add(offset), #prim_size_lit) });
                            #r_type_ty::#order_fn(bytes)
                        }
                    };
                    if enum_uses_null_as_option(enum_name, null_as_option, all_enums_as_option) {
                        let guard = block_length_guard(f, end, &quote::quote! { None });
                        entry_body.extend(quote::quote! {
                            /// Returns [`None`] when the wire discriminant equals
                            /// [`#target_ident::NullVal`]; [`Some`] otherwise.
                            #mu
                            #[inline]
                            pub fn #f_name_ident(&self) -> Option<#target_ident> {
                                #guard
                                let offset = self.offset + #offset_lit;
                                let raw = #r_type_ty::#order_fn(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) });
                                #target_ident::from_raw(raw).as_option()
                            }
                        });
                        entry_body.extend(raw_getter);
                    } else {
                        let guard =
                            block_length_guard(f, end, &quote::quote! { #target_ident::NullVal });
                        entry_body.extend(quote::quote! {
                            #mu
                            #[inline]
                            pub fn #f_name_ident(&self) -> #target_ident {
                                #guard
                                let offset = self.offset + #offset_lit;
                                #target_ident::from_raw(#r_type_ty::#order_fn(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) }))
                            }
                        });
                        entry_body.extend(raw_getter);
                    }
                }

                // A constant has no wire discriminant to reject, so no `*_bool`
                // (message level emits none either).
                if f.presence != Presence::Constant
                    && crate::structured_ir::is_bool_enum(elements, enum_name)
                {
                    // Same name as the message-level getter and the entry's
                    // `{field}_bool` setter; only the return type varies.
                    let bool_ident = quote::format_ident!("{}_bool", f_name);
                    let f_name_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());
                    // `null_as_option` makes the raw enum accessor return
                    // `Option<T>`; `.as_bool()` cannot be called on that
                    // directly. `NullVal` stays rejected either way.
                    let plain_bool_read =
                        if enum_uses_null_as_option(enum_name, null_as_option, all_enums_as_option)
                        {
                            quote::quote! { self.#f_name_ident().and_then(|v| v.as_bool()) }
                        } else {
                            quote::quote! { self.#f_name_ident().as_bool() }
                        };
                    // Only version-gating makes the boolean accessor
                    // `Option`-returning, as at message level:
                    // `presence="optional"` does not (an optional enum carries
                    // `NullVal` as a variant) and neither does `null_as_option`,
                    // whose `Option<T>` raw accessor `plain_bool_read` unwraps.
                    if f.since_version > 0 {
                        // None means absent from the acting version, or the
                        // null of an optional field.
                        let body = versioned_bool_body(
                            f,
                            &target_ident,
                            &f_name_ident,
                            &raw_ident,
                            &quote::quote! { #f_name_lit },
                        );
                        entry_body.extend(quote::quote! {
                            #[inline]
                            pub fn #bool_ident(&self) -> Result<Option<bool>, sbe_rt::DecodeError> {
                                #body
                            }
                        });
                    } else {
                        // Required since-v0: the raw value always
                        // returns a discriminant; NullVal and unknown
                        // are InvalidBoolean.
                        entry_body.extend(quote::quote! {
                            #[inline]
                            pub fn #bool_ident(&self) -> Result<bool, sbe_rt::DecodeError> {
                                #plain_bool_read.ok_or(
                                    sbe_rt::DecodeError::InvalidBoolean {
                                        field: #f_name_lit,
                                        discriminant: self.#raw_ident() as u64,
                                    }
                                )
                            }
                        });
                    }
                }
            }
            FieldType::Set {
                name: set_name,
                encoding_type,
            } => {
                let target_name = to_pascal_case(set_name);
                let target_ident = syn::Ident::new(&target_name, proc_macro2::Span::call_site());
                let r_type = rust_type(*encoding_type);
                let r_type_ty: syn::Type = syn::parse_str(r_type).unwrap();
                let prim_size = encoding_type.size();
                let prim_size_lit =
                    syn::LitInt::new(&prim_size.to_string(), proc_macro2::Span::call_site());

                let offset_end_lit = syn::LitInt::new(
                    &(f.offset + prim_size).to_string(),
                    proc_macro2::Span::call_site(),
                );
                let since_lit =
                    syn::LitInt::new(&f.since_version.to_string(), proc_macro2::Span::call_site());
                let raw_word = quote::quote! {
                    #r_type_ty::#order_fn(unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) })
                };
                let word = apply_set_choice_version_mask(elements, set_name, &r_type_ty, raw_word);
                if f.since_version > 0 {
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #f_name_ident(&self) -> Option<#target_ident> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            Some(#target_ident(#word))
                        }

                        #mu
                        #[inline]
                        pub fn #raw_ident(&self) -> Option<#r_type_ty> {
                            if self.acting_version < #since_lit
                                || #offset_end_lit > self.acting_block_length
                            {
                                return None;
                            }
                            let offset = self.offset + #offset_lit;
                            Some(#r_type_ty::#order_fn(
                                unsafe { read_bytes_unchecked::<#prim_size_lit>(self.buf, offset) }
                            ))
                        }
                    });
                } else {
                    let end = f.offset + prim_size;
                    let guard = block_length_guard(f, end, &quote::quote! { #target_ident(0) });
                    let raw_guard = block_length_guard(f, end, &quote::quote! { 0 });
                    entry_body.extend(quote::quote! {
                        #mu
                        #[inline]
                        pub fn #f_name_ident(&self) -> #target_ident {
                            #guard
                            let offset = self.offset + #offset_lit;
                            #target_ident(#word)
                        }

                        #mu
                        #[inline]
                        pub const fn #raw_ident(&self) -> #r_type_ty {
                            #raw_guard
                            let offset = self.offset + #offset_lit;
                            let mut bytes = [0u8; #prim_size_lit];
                            bytes.copy_from_slice(unsafe { core::slice::from_raw_parts(self.buf.as_ptr().add(offset), #prim_size_lit) });
                            #target_ident(#r_type_ty::#order_fn(bytes)).0
                        }
                    });
                }
            }
        }
        if enable_meta_attributes {
            entry_body.extend(emit_field_consts(f));
        }
    }

    let nested_entry_skip: Vec<syn::Ident> = g
        .groups
        .iter()
        .map(|ng| {
            let ng_pascal = format!("{}{}", name, to_pascal_case(&ng.name));
            quote::format_ident!("{}EntryDecoder", ng_pascal)
        })
        .collect();
    entry_body.extend(super::tail_cache::emit_tail_offsets(
        &g.groups,
        &g.var_data,
        elements,
        &nested_entry_skip,
        // No check: entry `wrap`'s contract (`offset <= buf.len()` and
        // `acting_block_length <= buf.len() - offset`) is proven at every
        // call site: here `skip_n`, `entry_at`, `scan_entry_at`, both
        // iterators and `skip_with`, and the consuming walk in
        // `tail_stages.rs`. So the fixed block's end is within `buf` and the
        // sum cannot overflow.
        quote::quote! {
            Ok(self.offset + self.acting_block_length)
        },
        quote::quote! { self.offset },
    ));

    // Nested group accessors — scope under parent group name
    let mut ng_idx = 0usize;
    for ng in &g.groups {
        let ng_pascal = format!("{}{}", name, to_pascal_case(&ng.name));
        let ng_decoder_ident = quote::format_ident!("{}Decoder", ng_pascal);
        let ng_snake = to_snake_case(&ng.name);
        let ng_snake_ident = syn::Ident::new(&ng_snake, proc_macro2::Span::call_site());
        let ng_idx_lit = syn::LitInt::new(&ng_idx.to_string(), proc_macro2::Span::call_site());

        // Locating the nested group only passes over earlier tails: bounds only.
        let tail_ng_call = super::tail_cache::tail_offset_call(ng_idx, &quote::quote! { false });
        let ng_snake_str = ng_snake.clone();
        let version_check = if ng.since_version > 0 {
            let since_lit = syn::LitInt::new(
                &ng.since_version.to_string(),
                proc_macro2::Span::call_site(),
            );
            quote::quote! {
                if self.acting_version < #since_lit {
                    return Err(sbe_rt::DecodeError::FieldNotInVersion {
                        field: #ng_snake_str,
                        wire_version: self.acting_version,
                        since_version: #since_lit,
                    });
                }
            }
        } else {
            proc_macro2::TokenStream::new()
        };
        // A warm entry cache proves the nested dimension header is in-bounds,
        // which is what makes `wrap_trusted`'s unchecked header read sound.
        // It does not prove the nested stride. `wrap_trusted` applies the
        // same short-block rejection as `wrap_with_parent`.
        let entry_extent_known = quote::quote! { self.tail_end.get().is_some() };
        let cached_first_tail = if ng_idx == 0 {
            quote::quote! {
                // `Iterator::next` cached the entry extent, so this first-tail
                // offset cannot overflow or exceed `buf`.
                if #entry_extent_known {
                    let offset = self.offset + self.acting_block_length;
                    // SAFETY: a warm entry cache proves the nested dimension
                    // header is in-bounds. Short strides are rejected inside.
                    return unsafe {
                        #ng_decoder_ident::wrap_trusted(
                            self.buf, offset, self.acting_version, 0, 0,
                        )
                    };
                }
            }
        } else {
            quote::quote! {}
        };
        let trusted_ng_wrap = quote::quote! {
            if #entry_extent_known {
                // SAFETY: tail_offset_* validated the nested dimension header.
                // Short strides are rejected inside `wrap_trusted`.
                return unsafe {
                    #ng_decoder_ident::wrap_trusted(
                        self.buf, offset, self.acting_version, 0, 0,
                    )
                };
            }
        };
        let absent_len = super::tail_stages::absent_tail_length(
            ng.since_version,
            &super::tail_stages::own_acting_version(),
        );
        if let Some(count_ident) =
            tail_accessor_ident(&ng_snake_ident.to_string(), "count", &taken_entry_accessors)
        {
            entry_body.extend(quote::quote! {
                /// Wire-declared entry count without advancing this decoder.
                #[inline]
                pub fn #count_ident(&self) -> Result<usize, sbe_rt::DecodeError> {
                    #absent_len
                    Ok(self.#ng_snake_ident()?.remaining_entries())
                }
            });
        }
        entry_body.extend(quote::quote! {
            #[inline]
            pub fn #ng_snake_ident(&self) -> Result<#ng_decoder_ident<'a>, sbe_rt::DecodeError> {
                #version_check
                #cached_first_tail
                let offset = self.#tail_ng_call?;
                #trusted_ng_wrap
                #ng_decoder_ident::wrap(self.buf, offset, self.acting_version)
            }
        });
        ng_idx += 1;
    }

    let mut nvd_idx = g.groups.len();
    for vd in &g.var_data {
        let accessor = quote::format_ident!("{}", to_snake_case(&vd.name));
        let absent_len = super::tail_stages::absent_tail_length(
            vd.since_version,
            &super::tail_stages::own_acting_version(),
        );
        if let Some(len_ident) =
            tail_accessor_ident(&to_snake_case(&vd.name), "len", &taken_entry_accessors)
        {
            entry_body.extend(quote::quote! {
                /// Byte length without advancing this decoder.
                #[inline]
                pub fn #len_ident(&self) -> Result<usize, sbe_rt::DecodeError> {
                    #absent_len
                    Ok(self.#accessor()?.len())
                }
            });
        }
        let (type_pascal, prefix_size, len_field, _) = get_vardata_info(elements, &vd.type_name);
        let type_pascal_ident = syn::Ident::new(&type_pascal, proc_macro2::Span::call_site());
        let header_expr = vardata_header_expr(elements, &vd.type_name, &type_pascal_ident);
        let len_field_ident = syn::Ident::new(&len_field, proc_macro2::Span::call_site());
        let prefix_size_lit =
            syn::LitInt::new(&prefix_size.to_string(), proc_macro2::Span::call_site());
        let vd_snake = to_snake_case(&vd.name);
        let vd_snake_ident = syn::Ident::new(&vd_snake, proc_macro2::Span::call_site());
        // Locating the field only passes over earlier tails: bounds only. The
        // field's own length is checked against its maximum on every path.
        let tail_nvd_call = super::tail_cache::tail_offset_call(nvd_idx, &quote::quote! { false });
        let vd_snake_str = vd_snake.clone();
        let max_lit = super::runtime::var_data_max_lit(vd.max_length);
        let read_prefix =
            super::tail_cache::read_prefix(nvd_idx, &prefix_size_lit, &quote::quote! { offset });
        let version_check = if vd.since_version > 0 {
            let since_lit = syn::LitInt::new(
                &vd.since_version.to_string(),
                proc_macro2::Span::call_site(),
            );
            quote::quote! {
                if self.acting_version < #since_lit {
                    return Err(sbe_rt::DecodeError::FieldNotInVersion {
                        field: #vd_snake_str,
                        wire_version: self.acting_version,
                        since_version: #since_lit,
                    });
                }
            }
        } else {
            proc_macro2::TokenStream::new()
        };
        if nvd_idx + 1 == total_tail {
            let last_slot = syn::LitInt::new(
                &(total_tail.saturating_sub(1)).to_string(),
                proc_macro2::Span::call_site(),
            );
            let warm_entry_end = quote::quote! { self.tail_end.get() };
            let cached_first_tail = if nvd_idx == 0 {
                quote::quote! {
                    // `Iterator::next` cached the complete bounds-validated
                    // entry extent, including this prefix and payload. Its
                    // walk checks bounds only, so this read checks the maximum.
                    if let Some(end) = #warm_entry_end {
                        let data_offset =
                            self.offset + self.acting_block_length + #prefix_size_lit;
                        sbe_rt::check_var_data_max::<#max_lit>(
                            stringify!(#vd_snake_ident),
                            (end - data_offset) as u64,
                        )?;
                        return Ok(unsafe { self.buf.get_unchecked(data_offset..end) });
                    }
                }
            } else {
                quote::quote! {}
            };
            // Last tail component: a warm cache (filled by the iterator's
            // `iter_extent` or by `encoded_length`) gives the slice end
            // directly — no second length-header read, bounds already
            // validated; the maximum is checked here.
            let nvd_cache_hit_last = quote::quote! {
                if let Some(end) = self.tail_end.get() {
                    // The same sum as the walk that set `end`, so the compiler
                    // sees that `end - data_offset` is the length it loaded.
                    let data_offset = offset + #prefix_size_lit;
                    // The extent walk checked bounds only.
                    sbe_rt::check_var_data_max::<#max_lit>(
                        stringify!(#vd_snake_ident),
                        (end - data_offset) as u64,
                    )?;
                    // SAFETY: a warm `tail_end` proves this entry's extent was
                    // bounds-validated when the iterator computed it.
                    return Ok(unsafe { self.buf.get_unchecked(data_offset..end) });
                }
            };
            let nvd_cache_publish = proc_macro2::TokenStream::new();
            entry_body.extend(quote::quote! {
                #[inline]
                pub fn #vd_snake_ident(&self) -> Result<&'a [u8], sbe_rt::DecodeError> {
                    #version_check
                    #cached_first_tail
                    let offset = self.#tail_nvd_call?;
                    #nvd_cache_hit_last
                    // First local proof of this field's prefix: a typed error,
                    // not a slice panic. `offset` is within `buf`, so no overflow.
                    if offset + #prefix_size_lit > self.buf.len() {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: stringify!(#vd_snake_ident),
                            needed: #prefix_size_lit,
                            available: self.buf.len().saturating_sub(offset),
                        });
                    }
                    // SAFETY: the typed check above proves
                    // `offset + prefix_size <= buf.len()` (no overflow
                    // possible).
                    let bytes: [u8; #prefix_size_lit] = unsafe { #read_prefix };
                    let header = #header_expr;
                    let wire_length = header.#len_field_ident() as u64;
                    let (data_start, data_end) = sbe_rt::checked_var_data_bounds::<true, #max_lit>(
                        stringify!(#vd_snake_ident),
                        offset,
                        #prefix_size_lit,
                        wire_length,
                        self.buf.len(),
                    )?;
                    #nvd_cache_publish
                    Ok(&self.buf[data_start..data_end])
                }
            });
        } else {
            // Only the LAST tail's end coincides with the entry extent, so a
            // mid-entry var-data field has no one-shot cache to consult.
            let nvd_cache_hit_mid = proc_macro2::TokenStream::new();
            let nvd_cache_publish = proc_macro2::TokenStream::new();
            entry_body.extend(quote::quote! {
                #[inline]
                pub fn #vd_snake_ident(&self) -> Result<&'a [u8], sbe_rt::DecodeError> {
                    #version_check
                    let offset = self.#tail_nvd_call?;
                    #nvd_cache_hit_mid
                    // First local proof of this field's prefix: a typed error,
                    // not a slice panic. `offset` is within `buf`, so no overflow.
                    if offset + #prefix_size_lit > self.buf.len() {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: stringify!(#vd_snake_ident),
                            needed: #prefix_size_lit,
                            available: self.buf.len().saturating_sub(offset),
                        });
                    }
                    // SAFETY: the typed check above proves
                    // `offset + prefix_size <= buf.len()` (no overflow
                    // possible).
                    let bytes: [u8; #prefix_size_lit] = unsafe { #read_prefix };
                    let header = #header_expr;
                    let wire_length = header.#len_field_ident() as u64;
                    let (data_start, data_end) = sbe_rt::checked_var_data_bounds::<true, #max_lit>(
                        stringify!(#vd_snake_ident),
                        offset,
                        #prefix_size_lit,
                        wire_length,
                        self.buf.len(),
                    )?;
                    #nvd_cache_publish
                    Ok(&self.buf[data_start..data_end])
                }
            });
        }
        // Same text helpers as the message-level accessor. A group entry's
        // var-data is text or binary for exactly the same reason the message's
        // is — the schema says so — so it gets the same `*_as_str` /
        // `*_as_str_unchecked` surface under the same names. Emitting them only
        // at message level forced callers to drop to `&[u8]` inside a group and
        // re-validate by hand.
        entry_body.extend(crate::codegen::message_decoder::vardata_text_helpers(
            &vd_snake,
            vd.character_encoding.as_deref(),
            &taken_entry_accessors,
        ));
        nvd_idx += 1;
    }

    // encoded_length, skip — tail shape is a compile-time constant;
    // emit only the live path (no dead branch in the generated source).
    let strict_total = super::tail_cache::tail_offset_call(total_tail, &quote::quote! { true });
    let lax_total = super::tail_cache::tail_offset_call(total_tail, &quote::quote! { false });
    let forwarded_total =
        super::tail_cache::tail_offset_call(total_tail, &quote::quote! { CHECK_MAX });
    if total_tail == 0 {
        entry_body.extend(quote::quote! {
            #mu
            #[inline]
            pub const fn encoded_length(&self) -> usize {
                self.acting_block_length
            }
            #[inline]
            pub const fn skip(buf: &'a [u8], offset: usize, block_len: usize, _acting_version: u16) -> Result<usize, sbe_rt::DecodeError> {
                if offset > buf.len() || block_len > buf.len() - offset {
                    sbe_rt::cold();
                    return Err(sbe_rt::DecodeError::BufferTooShort {
                        field: "group entry",
                        needed: block_len,
                        available: buf.len().saturating_sub(offset),
                    });
                }
                Ok(offset + block_len)
            }
        });
    } else {
        entry_body.extend(quote::quote! {
            /// Walks every tail and rejects a var-data length above its
            /// schema maximum anywhere in the entry, whatever iteration
            /// cached.
            #[inline]
            pub fn encoded_length(&self) -> Result<usize, sbe_rt::DecodeError> {
                let end = self.#strict_total?;
                self.tail_end.set(Some(end));
                Ok(end - self.offset)
            }
            /// The extent iteration advances by: bounds only, cached in
            /// `tail_end` for the last tail's getter, which checks its own
            /// maximum.
            #[inline]
            pub(crate) fn iter_extent(&self) -> Result<usize, sbe_rt::DecodeError> {
                if let Some(end) = self.tail_end.get() {
                    return Ok(end - self.offset);
                }
                let end = self.#lax_total?;
                self.tail_end.set(Some(end));
                Ok(end - self.offset)
            }
            #[inline]
            pub fn skip(
                buf: &'a [u8],
                offset: usize,
                block_len: usize,
                acting_version: u16,
            ) -> Result<usize, sbe_rt::DecodeError> {
                Self::skip_with::<true>(buf, offset, block_len, acting_version)
            }
            /// [`Self::skip`] that rejects an over-max var-data length only
            /// with `CHECK_MAX`; a parent's tail walk forwards its own.
            #[inline]
            pub(crate) fn skip_with<const CHECK_MAX: bool>(
                buf: &'a [u8],
                offset: usize,
                block_len: usize,
                acting_version: u16,
            ) -> Result<usize, sbe_rt::DecodeError> {
                if offset > buf.len() || block_len > buf.len() - offset {
                    sbe_rt::cold();
                    return Err(sbe_rt::DecodeError::BufferTooShort {
                        field: "group entry",
                        needed: block_len,
                        available: buf.len().saturating_sub(offset),
                    });
                }
                // SAFETY: the cursor and the block after it are within the
                // slice (checked above); the tail walk validates nested groups
                // and var-data extents before returning the end.
                let entry = unsafe { Self::wrap(buf, offset, block_len, acting_version) };
                entry.#forwarded_total
            }
        });
    }

    // A domain-typed primitive/enum/set field uses the fallible domain
    // getter for Display — the plain accessor is renamed to `*_wire` (or
    // removed) once a domain type is registered, so it no longer exists
    // under that name. Shared by the Primitive, Enum, and Set branches.
    fn domain_debug_field(f_name: &str, field_name: &str) -> proc_macro2::TokenStream {
        let try_ident = domain_accessor_ident(f_name, &[]);
        quote::quote! {
            if let Ok(v) = self.#try_ident() { d.field(#field_name, &v); }
        }
    }

    let mut entry_debug_body = proc_macro2::TokenStream::new();
    for f in &g.fields {
        let f_name = to_snake_case(&f.name);
        // The raw getter, named as the entry decoder names it: a conversion
        // renames it to `*_wire` even without a domain type (entries step
        // past no reserved names).
        let wire_name = field_has_conversion_free(f, conversions).then(|| format!("{f_name}_wire"));
        let f_ident = super::conversion_helpers::resolve_field_ident(&f_name, &wire_name, &[]);
        let name_lit = syn::LitStr::new(&f.name, proc_macro2::Span::call_site());
        match &f.field_type {
            FieldType::Primitive(prim, length) => {
                if f.presence == Presence::Constant || length.is_some() {
                    continue;
                }
                // Domain-converted primitives use the fallible domain getter
                // (the plain accessor is renamed to *_wire and no longer
                // exists under that name once a domain type is registered —
                // matches the message-level Primitive branch's handling).
                if find_domain_type(f, domain_types).is_some() {
                    entry_debug_body.extend(domain_debug_field(&f_name, &f.name));
                } else {
                    entry_debug_body.extend(quote::quote! {
                        d.field(#name_lit, &self.#f_ident());
                    });
                }
            }
            FieldType::Enum {
                name: enum_name, ..
            } => {
                if f.presence == Presence::Constant {
                    continue;
                }
                // Same rationale as the Primitive branch above: a domain
                // enum (e.g. bool) uses the fallible domain getter; the
                // plain accessor no longer exists under that name.
                if find_domain_type(f, domain_types).is_some() {
                    entry_debug_body.extend(domain_debug_field(&f_name, &f.name));
                } else if f.since_version > 0
                    || enum_uses_null_as_option(enum_name, null_as_option, all_enums_as_option)
                {
                    // The accessor is an `Option`: print it bare, as a message does.
                    entry_debug_body.extend(quote::quote! {
                        d.field(#name_lit, &self.#f_ident());
                    });
                } else {
                    let fmt_str = format!("{enum_name}::{{:?}}");
                    entry_debug_body.extend(quote::quote! {
                        d.field(#name_lit, &format_args!(#fmt_str, self.#f_ident()));
                    });
                }
            }
            FieldType::Set { .. } => {
                if f.presence == Presence::Constant {
                    continue;
                }
                // Domain-mapped sets rename the raw accessor to `*_wire` and
                // only require Debug on the domain type — same rule as
                // Primitive/Enum. The bitset's own Display is used otherwise.
                if find_domain_type(f, domain_types).is_some() {
                    entry_debug_body.extend(domain_debug_field(&f_name, &f.name));
                } else if f.since_version > 0 {
                    entry_debug_body.extend(quote::quote! {
                        if let Some(v) = self.#f_ident() {
                            d.field(#name_lit, &format_args!("{}", v));
                        }
                    });
                } else {
                    entry_debug_body.extend(quote::quote! {
                        d.field(#name_lit, &format_args!("{}", self.#f_ident()));
                    });
                }
            }
            FieldType::Composite { .. } => {
                if f.presence == Presence::Constant {
                    continue;
                }
                let f_value =
                    syn::Ident::new(&format!("{}_value", f_name), proc_macro2::Span::call_site());
                if find_domain_type(f, domain_types).is_some() {
                    // A caller's domain type is only ever required to be
                    // `Debug` — never assume `Display`.
                    // Go through the generated domain getter rather than
                    // re-deriving the conversion here. Re-deriving fed it the
                    // raw `*_value()`, which is `Option<T>` for a
                    // `sinceVersion > 0` composite — no `TryFromSbe<Option<T>>`
                    // impl exists and the entry would not compile.
                    let try_ident = domain_accessor_ident(&f_name, &[]);
                    if f.since_version > 0 {
                        entry_debug_body.extend(quote::quote! {
                            match self.#try_ident() {
                                Ok(Some(v)) => { d.field(#name_lit, &v); }
                                Ok(None) => {}
                                Err(_) => { d.field(#name_lit, &format_args!("<?>")); }
                            }
                        });
                    } else {
                        entry_debug_body.extend(quote::quote! {
                            match self.#try_ident() {
                                Ok(v) => d.field(#name_lit, &v),
                                Err(_) => d.field(#name_lit, &format_args!("<?>")),
                            };
                        });
                    }
                } else {
                    entry_debug_body.extend(quote::quote! {
                        d.field(#name_lit, &self.#f_value());
                    });
                }
            }
        }
    }
    entry_debug_body.extend(super::decoder_display::tail_debug_stmts(
        &g.groups,
        &g.var_data,
    ));

    if let Some(ref desc) = g.description {
        ts.extend(doc_attr_tokens(desc));
    } else {
        ts.extend(quote::quote! {
            #[doc = concat!("Entry decoder for the `", stringify!(#entry_decoder_ident), "` group — access fixed fields and var-data for one entry.")]
        });
    }
    if total_tail == 0 {
        ts.extend(quote::quote! {
            pub struct #entry_decoder_ident<'a> {
                buf: &'a [u8],
                offset: usize,
                acting_version: u16,
                acting_block_length: usize,
            }
        });
    } else {
        ts.extend(quote::quote! {
            pub struct #entry_decoder_ident<'a> {
                buf: &'a [u8],
                offset: usize,
                acting_version: u16,
                acting_block_length: usize,
                #entry_cache_field
            }
        });
    }
    ts.extend(quote::quote! {
        impl<'a> #entry_decoder_ident<'a> {
            #entry_body
        }
    });
    // Same gate as the message decoder's Display: `with_display_debug(false)`
    // must not emit formatting code anywhere, entries included.
    if enable_display_debug {
        ts.extend(super::decoder_display::display_via_debug_impls(
            &entry_decoder_ident,
            &entry_debug_body,
        ));
    }

    // Recursively generate nested group decoders — scope under parent group name
    // to avoid collisions when different parent groups have same-named children
    // A group the encoder dropped drops its whole subtree, so nested decoders
    // generated underneath it must not name encoder-owned entry structs either.
    let nested_cap = if super::runtime::encodable_at(g.since_version) {
        super::runtime::encode_version_cap()
    } else {
        None
    };
    for ng in &g.groups {
        let nested_name = format!("{}{}", name, to_pascal_case(&ng.name));
        ts.extend(super::runtime::with_encode_version_cap(nested_cap, || {
            generate_group_decoder(
                ng,
                elements,
                byte_order,
                &nested_name,
                &conversions,
                domain_types,
                enable_meta_attributes,
                enable_dispatch,
                null_as_option,
                all_enums_as_option,
                enable_display_debug,
            )
        }));
    }

    // Consuming entry-level tail stages for entries with nested groups and/or
    // var-data. Random-access `&self` entry accessors remain. Emitted after the
    // nested group decoders above so `finish()` can name them.
    ts.extend(generate_entry_consuming_stages(
        g,
        elements,
        &name,
        byte_order,
        enable_dispatch,
        conversions,
        domain_types,
    ));

    ts
}
