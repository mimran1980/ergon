//! Message/entry consuming tail-stage codegen.
//!
//! `generate_owner_consuming_stages` emits the type-state tail stages that own
//! sequential access to an owner's (message or entry) tail groups + var-data.
//! `generate_decoder_consuming_stages` / `generate_entry_consuming_stages`
//! resolve message- and entry-level tail components and delegate to it.

use crate::ir::ByteOrder;
use crate::structured_ir::{
    MessageGroup, MessageStructure, OwnerTailGroup, OwnerTailVarData, SchemaElements,
    decoder_stage_after_ident, get_vardata_info, rust_type, var_data_after_short_block,
};

use super::conversion_helpers::{DECODER_RESERVED, acting_accessors, owner_accessor_names};
use super::ordered_lane::{OrderedFixedFields, generate_ordered_lane};
use super::runtime::{deprecated_attr_tokens, to_pascal_case, to_snake_case};

/// Absent tails occupy no bytes and contain no entries at older wire versions.
///
/// `acting_version` is how the generated type reaches the wire version: most
/// decoders read `self.acting_version`, the memoized wrapper reads
/// `self.inner.acting_version`. One function so the four locations that emit
/// `<group>_count` / `<field>_len` cannot drift on what "absent" means.
pub(crate) fn absent_tail_length(
    since_version: u16,
    acting_version: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    if since_version > 0 {
        quote::quote! {
            if #acting_version < #since_version { return Ok(0); }
        }
    } else {
        proc_macro2::TokenStream::new()
    }
}

/// `self.acting_version`: the reader for every decoder except the memoized
/// wrapper.
pub(crate) fn own_acting_version() -> proc_macro2::TokenStream {
    quote::quote! { self.acting_version }
}

pub(crate) fn generate_owner_consuming_stages(
    initial_ident: syn::Ident,
    stage_prefix: &str,
    header_size: usize,
    byte_order: ByteOrder,
    groups: &[OwnerTailGroup],
    vardata: &[OwnerTailVarData],
    enable_dispatch: bool,
    // True when the initial owner stage is a message decoder (keeps `offset`,
    // exposes `byte_offset()`); false for entry decoders, which also keep `offset`.
    initial_has_byte_offset: bool,
) -> proc_macro2::TokenStream {
    let total_tail = groups.len() + vardata.len();
    if total_tail == 0 {
        return proc_macro2::TokenStream::new();
    }
    let span = proc_macro2::Span::call_site();
    let header_size_lit = syn::LitInt::new(&header_size.to_string(), span);

    let field_pascals: Vec<String> = groups
        .iter()
        .map(|g| g.field_pascal.clone())
        .chain(vardata.iter().map(|v| v.field_pascal.clone()))
        .collect();

    let stage_after_ident =
        |i: usize| decoder_stage_after_ident(stage_prefix, &field_pascals[i], i, total_tail, span);

    let mut ts = proc_macro2::TokenStream::new();

    // 1. Stage struct definitions (After + Complete). Identical 5-field layout,
    //    non-Copy: a stage carries the tail cursor, so consuming it prevents reuse.
    for i in 0..total_tail {
        let stage = stage_after_ident(i);
        ts.extend(quote::quote! {
            /// Consuming decoder stage — drop without `into_*` / `skip_*`
            /// skips remaining wire tails.
            #[must_use = "decoder stage must be advanced with into_*/skip_* or tails are skipped"]
            pub struct #stage<'a> {
                buf: &'a [u8],
                offset: usize,
                tail_start: usize,
                acting_version: u16,
                acting_block_length: usize,
            }
        });
    }

    // acting_version() / acting_block_length() on every stage. A stage carries
    // no fields, and its tail accessors are `into_*` / `skip_*` / `<tail>_count`
    // / `<tail>_len`, none of which can spell `acting_*`, so nothing is taken.
    let acting = acting_accessors(
        &[],
        &quote::quote! { self },
        &proc_macro2::TokenStream::new(),
    );
    for i in 0..total_tail {
        let stage = stage_after_ident(i);
        ts.extend(quote::quote! {
            impl<'a> #stage<'a> {
                #acting
            }
        });
    }

    // The initial stage is the message decoder itself (message tails), which
    // keeps `offset` and exposes `byte_offset()`. For entry tails the initial stage
    // is the entry decoder, which also keeps `offset` and has no `byte_offset()`.
    // Later stages all carry `offset` directly.
    let parent_pos_expr = |i: usize| -> syn::Expr {
        if i == 0 && initial_has_byte_offset {
            syn::parse_str("self.byte_offset()").unwrap()
        } else {
            syn::parse_str("self.offset").unwrap()
        }
    };
    let start_expr = |i: usize| -> syn::Expr {
        if i == 0 && initial_has_byte_offset {
            syn::parse_str("self.byte_offset() + self.acting_block_length").unwrap()
        } else if i == 0 {
            syn::parse_str("self.offset + self.acting_block_length").unwrap()
        } else {
            syn::parse_str("self.tail_start").unwrap()
        }
    };

    // 2a. Group into_<g>() / skip_<g>() live on the stage that precedes each
    // group. The iterator *is* the stage: finish() or a following into_*/skip_*
    // yields the next parent stage. Generated together with skip_all.

    // 2b. Var-data into_<vd>(): read the field and advance.
    for (vi, vd) in vardata.iter().enumerate() {
        let i = groups.len() + vi;
        let current_stage = if i == 0 {
            initial_ident.clone()
        } else {
            stage_after_ident(i - 1)
        };
        let next_stage = stage_after_ident(i);
        let into_ident = syn::Ident::new(&format!("into_{}", vd.accessor_snake), span);
        let slice_ident = syn::Ident::new(&format!("{}_slice", vd.accessor_snake), span);
        let len_ident = quote::format_ident!("{}_len", vd.accessor_snake);
        let absent_len = absent_tail_length(vd.since_version, &own_acting_version());
        let deprecated = deprecated_attr_tokens(vd.deprecated);
        // Initial owners also have random-access lengths; subsequent stages
        // expose only the next tail, using the same wire-order offset.
        let stage_len = (i > 0).then(|| {
            quote::quote! {
                /// Byte length without advancing this decoder stage.
                #deprecated
                #[inline]
                pub fn #len_ident(&self) -> Result<usize, sbe_rt::DecodeError> {
                    #absent_len
                    Ok(self.#slice_ident()?.len())
                }
            }
        });
        let slice_doc = format!(
            "Non-consuming variant: read this var-data field as `&[u8]` without \
             advancing or constructing the next stage.\n\n\
             Cheaper than [`Self::{into_ident}`] when only the bytes are needed."
        );
        let slice_doc_tokens = crate::codegen::runtime::doc_lines_tokens(&slice_doc);
        let prefix_size_lit = syn::LitInt::new(&vd.prefix_size.to_string(), span);
        // True when the length prefix does not fit at `offset`. A one-byte
        // prefix needs only `offset < len`: identical for every offset,
        // including `usize::MAX`, and two instructions cheaper.
        let prefix_out_of_bounds = if vd.prefix_size == 1 {
            quote::quote! { offset >= self.buf.len() }
        } else {
            // No overflow: a stage starts at a proven end within `buf`, and a
            // slice is never longer than `isize::MAX` bytes.
            quote::quote! { offset + #prefix_size_lit > self.buf.len() }
        };
        let len_type_ident = syn::Ident::new(rust_type(vd.len_type), span);
        let len_from_endian = syn::Ident::new(
            match byte_order {
                ByteOrder::LittleEndian => "from_le_bytes",
                ByteOrder::BigEndian => "from_be_bytes",
            },
            span,
        );
        let vd_name_lit = syn::LitStr::new(&vd.name, span);
        let se = start_expr(i);
        let pp = parent_pos_expr(i);
        // `se` as a pointer. On the first tail the block length is added to the
        // pointer first: it is constant over a group, so the compiler adds it
        // once outside the loop and the length load does not wait for that sum.
        let prefix_ptr = if i == 0 {
            quote::quote! { self.buf.as_ptr().add(self.acting_block_length).add(#pp) }
        } else {
            quote::quote! { self.buf.as_ptr().add(offset) }
        };
        // Only the entry decoder carries the `tail_end` one-shot cache, and it
        // holds the end of the *last* tail component. So the non-consuming
        // slice accessor can reuse it exactly when this var-data is both the
        // first and the last tail of a group entry, the common
        // "group of records, one string each" shape. Mirrors the flat entry
        // accessor in `group_decoder.rs`; without it the two same-signature
        // methods on the same type differ only in that this one re-reads and
        // re-validates a length header the iterator already resolved.
        // The message-level cache lives on the opt-in memoized lane, not here.
        let slice_cached_tail = proc_macro2::TokenStream::new();
        let max_lit = super::runtime::var_data_max_lit(vd.max_length);
        let since_lit = syn::LitInt::new(&vd.since_version.to_string(), span);
        // The bytes at `offset` belong to whatever follows this owner.
        let absent_slice = (vd.since_version > 0).then(|| {
            quote::quote! {
                if self.acting_version < #since_lit {
                    return Ok(&[]);
                }
            }
        });
        let absent_vardata = if vd.since_version > 0 {
            quote::quote! {
                if self.acting_version < #since_lit {
                    let next = #next_stage {
                        buf: self.buf,
                        offset: #pp,
                        tail_start: #se,
                        acting_version: self.acting_version,
                        acting_block_length: self.acting_block_length,
                    };
                    return Ok((&[][..], next));
                }
            }
        } else {
            proc_macro2::TokenStream::new()
        };
        let checked_bounds = quote::quote! {
            sbe_rt::checked_var_data_bounds::<true, #max_lit>(
                #vd_name_lit,
                offset,
                #prefix_size_lit,
                len,
                self.buf.len(),
            )?
        };
        // When another var-data follows, one test covers this payload's end and
        // the next length prefix, written as the next stage writes its prefix
        // test, so the compiler drops that one. If it fails, the full checks
        // decide: this payload may still fit.
        let next_prefix = vardata
            .get(vi + 1)
            .filter(|next| next.since_version == 0 && vd.len_type.size() <= 2)
            .map(|next| syn::LitInt::new(&next.prefix_size.to_string(), span));
        let payload = if let Some(next_prefix) = next_prefix {
            quote::quote! {
                let ahead = offset + #prefix_size_lit + len as usize;
                let (data_start, data_end) =
                    if len <= #max_lit && ahead + #next_prefix <= self.buf.len() {
                        (offset + #prefix_size_lit, ahead)
                    } else {
                        sbe_rt::cold();
                        #checked_bounds
                    };
                // SAFETY: either test proves
                // `data_start <= data_end <= buf.len()`.
                let data = unsafe { self.buf.get_unchecked(data_start..data_end) };
            }
        } else {
            quote::quote! {
                let (data_start, data_end) = #checked_bounds;
                let data = &self.buf[data_start..data_end];
            }
        };
        ts.extend(quote::quote! {
            impl<'a> #current_stage<'a> {
                #stage_len
                /// Consume this stage, read the next var-data field, and advance
                /// to the following stage. Wire order is enforced by consumption.
                #[inline]
                pub fn #into_ident(self) -> Result<(&'a [u8], #next_stage<'a>), sbe_rt::DecodeError> {
                    #absent_vardata
                    let offset = #se;
                    if #prefix_out_of_bounds {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #vd_name_lit,
                            needed: #prefix_size_lit,
                            available: self.buf.len().saturating_sub(offset),
                        });
                    }
                    // SAFETY: bounds verified by the preceding overflow-checked
                    // test (offset + prefix_size <= buf.len()).
                    let bytes: [u8; #prefix_size_lit] = unsafe {
                        core::ptr::read_unaligned(
                            #prefix_ptr as *const [u8; #prefix_size_lit],
                        )
                    };
                    // Direct integer read: no var-data encoding struct, same
                    // width and schema byte order.
                    let len = #len_type_ident::#len_from_endian(bytes) as u64;
                    #payload
                    let next = #next_stage {
                        buf: self.buf,
                        offset: #pp,
                        tail_start: data_end,
                        acting_version: self.acting_version,
                        acting_block_length: self.acting_block_length,
                    };
                    Ok((data, next))
                }

                #slice_doc_tokens
                #deprecated
                #[inline]
                pub fn #slice_ident(&self) -> Result<&'a [u8], sbe_rt::DecodeError> {
                    #slice_cached_tail
                    #absent_slice
                    let offset = #se;
                    if #prefix_out_of_bounds {
                        sbe_rt::cold();
                        return Err(sbe_rt::DecodeError::BufferTooShort {
                            field: #vd_name_lit,
                            needed: #prefix_size_lit,
                            available: self.buf.len().saturating_sub(offset),
                        });
                    }
                    let bytes: [u8; #prefix_size_lit] = unsafe {
                        core::ptr::read_unaligned(
                            #prefix_ptr as *const [u8; #prefix_size_lit],
                        )
                    };
                    // Direct integer read: no var-data encoding struct, same
                    // width and schema byte order.
                    let len = #len_type_ident::#len_from_endian(bytes) as u64;
                    let (data_start, data_end) = sbe_rt::checked_var_data_bounds::<true, #max_lit>(
                        #vd_name_lit,
                        offset,
                        #prefix_size_lit,
                        len,
                        self.buf.len(),
                    )?;
                    Ok(&self.buf[data_start..data_end])
                }
            }
        });

        // Text var-data: into_<field>_as_str() for schema-declared characterEncoding.
        {
            if let Some(kind) = super::runtime::text_encoding_kind(vd.character_encoding.as_deref())
            {
                let as_str_ident =
                    syn::Ident::new(&format!("into_{}_as_str", vd.accessor_snake), span);
                let into_ident = syn::Ident::new(&format!("into_{}", vd.accessor_snake), span);
                if matches!(kind, super::runtime::TextEncoding::Ascii) {
                    ts.extend(quote::quote! {
                        impl<'a> #current_stage<'a> {
                            /// Consume this stage, read the next ASCII var-data
                            /// field as a validated `&str`, and advance.
                            #[inline]
                            pub fn #as_str_ident(self) -> Result<(&'a str, #next_stage<'a>), sbe_rt::DecodeError> {
                                let (bytes, next) = self.#into_ident()?;
                                if !bytes.is_ascii() {
                                    sbe_rt::cold();
                                    return Err(sbe_rt::DecodeError::InvalidAscii { field: #vd_name_lit });
                                }
                                let s = unsafe { core::str::from_utf8_unchecked(bytes) };
                                Ok((s, next))
                            }
                        }
                    });
                } else {
                    ts.extend(quote::quote! {
                        impl<'a> #current_stage<'a> {
                            /// Consume this stage, read the next UTF-8 var-data
                            /// field as a validated `&str`, and advance.
                            #[inline]
                            pub fn #as_str_ident(self) -> Result<(&'a str, #next_stage<'a>), sbe_rt::DecodeError> {
                                let (bytes, next) = self.#into_ident()?;
                                let s = core::str::from_utf8(bytes).map_err(|e| {
                                    sbe_rt::DecodeError::InvalidUtf8 { field: #vd_name_lit, error: e }
                                })?;
                                Ok((s, next))
                            }
                        }
                    });
                }

                let as_str_unchecked = syn::Ident::new(
                    &format!("into_{}_as_str_unchecked", vd.accessor_snake),
                    span,
                );
                ts.extend(quote::quote! {
                    impl<'a> #current_stage<'a> {
                        /// Consume this stage, read the next text var-data field as
                        /// a `&str` without encoding validation, and advance.
                        ///
                        /// Structural bounds (truncated payload, overflowing length)
                        /// remain fallible — only character validation is skipped.
                        ///
                        /// # Safety
                        /// The wire bytes must be valid for the schema-declared
                        /// character encoding (UTF-8 or ASCII).
                        #[inline]
                        pub unsafe fn #as_str_unchecked(
                            self,
                        ) -> Result<(&'a str, #next_stage<'a>), sbe_rt::DecodeError> {
                            let (bytes, next) = self.#into_ident()?;
                            let s = unsafe { core::str::from_utf8_unchecked(bytes) };
                            Ok((s, next))
                        }
                    }
                });
            }
        }

        // Optional-crate accessors. Emitted only when the *generator* was built
        // with the matching feature, so a consumer who did not ask for
        // `compact_str` gets no `compact_str` code at all. A
        // `#[cfg(feature = ...)]` gate in the output would test the consumer
        // crate's own features, which never match.
        {
            #[cfg(any(feature = "compact_str", feature = "smol_str", feature = "bytes"))]
            let into_ident = syn::Ident::new(&format!("into_{}", vd.accessor_snake), span);
            #[cfg(feature = "compact_str")]
            {
                let as_compact_ident =
                    syn::Ident::new(&format!("into_{}_as_compact_str", vd.accessor_snake), span);
                ts.extend(quote::quote! {
                    impl<'a> #current_stage<'a> {
                        /// Consume this stage, read the next var-data field as a
                        /// [`ergo_sbe::compact_str::CompactString`] (≤24 bytes inline), and advance.
                        #[inline]
                        pub fn #as_compact_ident(self) -> Result<(ergo_sbe::compact_str::CompactString, #next_stage<'a>), sbe_rt::DecodeError> {
                            let (bytes, next) = self.#into_ident()?;
                            let s = core::str::from_utf8(bytes).map_err(|e| {
                                sbe_rt::DecodeError::InvalidUtf8 { field: #vd_name_lit, error: e }
                            })?;
                            Ok((ergo_sbe::compact_str::CompactString::new(s), next))
                        }
                    }
                });
            }
            #[cfg(feature = "smol_str")]
            {
                let as_smol_ident =
                    syn::Ident::new(&format!("into_{}_as_smol_str", vd.accessor_snake), span);
                ts.extend(quote::quote! {
                    impl<'a> #current_stage<'a> {
                        /// Consume this stage, read the next var-data field as a
                        /// [`ergo_sbe::smol_str::SmolStr`] (O(1) clone), and advance.
                        #[inline]
                        pub fn #as_smol_ident(self) -> Result<(ergo_sbe::smol_str::SmolStr, #next_stage<'a>), sbe_rt::DecodeError> {
                            let (bytes, next) = self.#into_ident()?;
                            let s = core::str::from_utf8(bytes).map_err(|e| {
                                sbe_rt::DecodeError::InvalidUtf8 { field: #vd_name_lit, error: e }
                            })?;
                            Ok((ergo_sbe::smol_str::SmolStr::new(s), next))
                        }
                    }
                });
            }
            #[cfg(feature = "bytes")]
            {
                let as_bytes_ident =
                    syn::Ident::new(&format!("into_{}_as_bytes", vd.accessor_snake), span);
                ts.extend(quote::quote! {
                    impl<'a> #current_stage<'a> {
                        /// Consume this stage, read the next var-data field as
                        /// [`ergo_sbe::bytes::Bytes`] (one copy from wire, then shared ownership), and advance.
                        #[inline]
                        pub fn #as_bytes_ident(self) -> Result<(ergo_sbe::bytes::Bytes, #next_stage<'a>), sbe_rt::DecodeError> {
                            let (data, next) = self.#into_ident()?;
                            Ok((ergo_sbe::bytes::Bytes::copy_from_slice(data), next))
                        }
                    }
                });
            }
        }

        // Nested-message helpers need AnyMessage/DecodedFrame (dispatch surface).
        if enable_dispatch {
            let as_msg_ident =
                syn::Ident::new(&format!("into_{}_as_message", vd.accessor_snake), span);
            ts.extend(quote::quote! {
                impl<'a> #current_stage<'a> {
                    /// Consume this stage, decode the var-data field as a nested
                    /// SBE message via `AnyMessage::decode_frame`, and advance
                    /// to the next stage.
                    #[inline]
                    pub fn #as_msg_ident(self) -> Result<(DecodedFrame<'a>, #next_stage<'a>), sbe_rt::DecodeError> {
                        let (data, next) = self.#into_ident()?;
                        let frame = AnyMessage::decode_frame(data, 0, data.len())?;
                        Ok((frame, next))
                    }
                }
            });
        }
    }

    // Group tails come in two shapes, and the shape decides the API.
    //
    // Entries with no tails of their own have a fixed stride, so the next entry
    // is `offset + acting_block_length`; knowing where an entry ends costs
    // nothing, and the group is a real `Iterator`.
    //
    // Entries that carry their own groups or var-data have no stride. The only
    // way to find entry N+1 is to measure entry N, and `Iterator::next` cannot
    // learn that from the entry it already handed away: `Item` does not borrow
    // from the `&mut self` that produced it. An iterator would therefore have to
    // measure every entry before yielding it, and the caller's own walk of that
    // entry would repeat the traversal. So these keep the fused visit closure:
    // the callback returns the entry's completion stage, and *that* is the next
    // cursor. One pass, proven by the type rather than re-derived.
    for (gi, tg) in groups.iter().enumerate() {
        let i = gi;
        let current_stage = if i == 0 {
            initial_ident.clone()
        } else {
            stage_after_ident(i - 1)
        };
        let next_stage = stage_after_ident(i);
        let into_ident = syn::Ident::new(&format!("into_{}", tg.accessor_snake), span);
        let into_with_info =
            syn::Ident::new(&format!("into_{}_with_info", tg.accessor_snake), span);
        let skip_ident = syn::Ident::new(&format!("skip_{}", tg.accessor_snake), span);
        let g_decoder_ident = syn::Ident::new(&tg.group_decoder_ident, span);
        let entry_decoder_ident = syn::Ident::new(&tg.entry_decoder_ident, span);
        let iter_type = quote::format_ident!("{}Iter", tg.group_decoder_ident);
        let count_method = quote::format_ident!("{}_count", tg.accessor_snake);
        let g_name_lit = syn::LitStr::new(&tg.name, span);
        let since_version = tg.since_version;
        let se = start_expr(i);
        let pp = parent_pos_expr(i);
        // The group is not on the wire at this version: it occupies zero bytes
        // at `group_start`, which is therefore already the next tail cursor.
        // Used by the methods that return the following stage: `skip_*` and
        // the dynamic-entry `into_*(visit)`. The iterator `into_*` returns an
        // iterator instead, so it takes `versioned_wrap` below.
        let absent_stage_guard = (since_version > 0).then(|| {
            let since_lit =
                syn::LitInt::new(&since_version.to_string(), proc_macro2::Span::call_site());
            quote::quote! {
                if self.acting_version < #since_lit {
                    // SAFETY: this stage was reached in wire order, so `#pp`
                    // and `self.acting_block_length` describe the real parent
                    // body.
                    let attached = unsafe {
                        <#g_decoder_ident<'a, sbe_rt::Attached>>::wrap_absent_parent(
                            self.buf,
                            group_start,
                            self.acting_version,
                            #pp,
                            self.acting_block_length,
                        )
                    };
                    return Ok(attached.into_parent_stage(group_start));
                }
            }
        });
        let wrap_attached = quote::quote! {
            <#g_decoder_ident<'a, sbe_rt::Attached>>::wrap_with_parent(
                self.buf, group_start, self.acting_version, #pp, self.acting_block_length,
            )
        };
        // Version-aware wrap producing the group decoder itself: an absent
        // tail yields an empty group rather than returning a stage. Used by the
        // non-advancing count and by the iterator `into_*`.
        let versioned_wrap = if since_version > 0 {
            quote::quote! {
                if self.acting_version < #since_version {
                    <#g_decoder_ident<'a, sbe_rt::Attached>>::wrap_absent_parent(
                        self.buf, group_start, self.acting_version, #pp, self.acting_block_length,
                    )
                } else { #wrap_attached? }
            }
        } else {
            quote::quote! { #wrap_attached? }
        };
        let deprecated = deprecated_attr_tokens(tg.deprecated);
        let stage_count = (i > 0).then(|| {
            quote::quote! {
                /// Wire-declared entry count without advancing this decoder stage.
                #deprecated
                #[inline]
                pub fn #count_method(&self) -> Result<usize, sbe_rt::DecodeError> {
                    let group_start = #se;
                    // SAFETY: this stage owns the genuine parent and next-tail
                    // offset; the header and extent are validated inside.
                    let inner = unsafe { #versioned_wrap };
                    Ok(inner.remaining_entries())
                }
            }
        });
        if tg.entries_have_tails {
            // No underflow: the cursor starts at a proven dimension header end
            // and moves only to a completion's `tail_start`, which its stage
            // proved within `buf`.
            let block_test = quote::quote! {
                let available = self.buf.len() - self.offset;
                if block_length > available {
                    return Err(E::from(sbe_rt::DecodeError::BufferTooShort {
                        field: #g_name_lit,
                        needed: block_length,
                        available,
                    }));
                }
            };
            // One test for the block and the length prefix after it, written as
            // the entry's first `into_*` writes the prefix test, so the
            // compiler drops that one. If it fails, the block may still fit,
            // and the entry's own test reports the prefix.
            let entry_block_test = if let Some(prefix_size) = tg.first_prefix_size {
                let prefix_size_lit = syn::LitInt::new(&prefix_size.to_string(), span);
                quote::quote! {
                    if self.offset + self.acting_block_length + #prefix_size_lit > self.buf.len() {
                        sbe_rt::cold();
                        #block_test
                    }
                }
            } else {
                block_test
            };
            let entry_complete_ident =
                syn::Ident::new(&format!("{entry_decoder_ident}Complete"), span);
            ts.extend(quote::quote! {
                impl<'a> #g_decoder_ident<'a, sbe_rt::Attached> {
                    // Internal implementation detail of the fused `into_*`
                    // method on the preceding stage, not part of the public
                    // API. Consumes every remaining entry in one pass and
                    // returns the next parent stage.
                    //
                    // The callback must return this entry's generated
                    // completion stage; the next cursor comes from that
                    // completion, not a pre-scan of `encoded_length()`. Empty
                    // groups invoke the callback zero times. A callback or
                    // decoding error consumes this stage and returns no
                    // continuation. Returning a completion that does not belong
                    // to the supplied entry panics.
                    #[inline]
                    fn walk<E, F>(mut self, mut visit: F) -> Result<#next_stage<'a>, E>
                    where
                        E: From<sbe_rt::DecodeError>,
                        F: FnMut(
                            #entry_decoder_ident<'a>,
                            sbe_rt::EntryInfo,
                        ) -> Result<#entry_complete_ident<'a>, E>,
                    {
                        // No `sbe_rt::cold()` on this loop's checks: it changed the
                        // loop's layout and measured slower on the group parity bench.
                        if let Some(error) = self.poisoned {
                            return Err(E::from(error));
                        }
                        let count = self.total;
                        let block_length = self.acting_block_length;
                        while self.count > 0 {
                            #entry_block_test
                            // SAFETY: the cursor is within the slice and the acting
                            // fixed block fits after it (both checked above).
                            // The callback walks the dynamic tail; the next
                            // cursor is the returned completion's `tail_start`.
                            let entry = unsafe {
                                #entry_decoder_ident::wrap(
                                    self.buf,
                                    self.offset,
                                    self.acting_block_length,
                                    self.acting_version,
                                )
                            };
                            let info = sbe_rt::EntryInfo {
                                index: count - self.count,
                                count,
                                block_length,
                            };
                            let complete = visit(entry, info)?;
                            if !core::ptr::eq(complete.buf.as_ptr(), self.buf.as_ptr())
                                || complete.buf.len() != self.buf.len()
                                || complete.offset != self.offset
                                || complete.acting_version != self.acting_version
                                || complete.acting_block_length != self.acting_block_length
                            {
                                panic!(
                                    "group visit callback returned a completion that does not belong to the supplied entry"
                                );
                            }
                            self.offset = complete.tail_start;
                            self.count -= 1;
                        }
                        let tail_start = self.offset;
                        Ok(self.into_parent_stage(tail_start))
                    }
                }
                impl<'a> #current_stage<'a> {
                    /// Consume this stage, visit every entry of the next group
                    /// in wire order, and return the following stage.
                    ///
                    /// These entries carry tails of their own, so they have no
                    /// stride. The callback returns the entry's completion
                    /// stage and that *is* the next cursor — the group is
                    /// walked exactly once. A callback error consumes this
                    /// stage and returns no continuation; there is nothing to
                    /// retry from a consuming lane.
                    #[inline]
                    pub fn #into_ident<E, F>(self, mut visit: F) -> Result<#next_stage<'a>, E>
                    where
                        E: From<sbe_rt::DecodeError>,
                        F: FnMut(#entry_decoder_ident<'a>) -> Result<#entry_complete_ident<'a>, E>,
                    {
                        self.#into_with_info(|entry, _info| visit(entry))
                    }
                    // Ordered-lane sibling: the attached decoder already
                    // holds `total`, remaining `count`, and acting block
                    // length from the one wrap `into_*` would do, so
                    // `EntryInfo` costs no second dimension-header read.
                    #[inline]
                    fn #into_with_info<E, F>(self, visit: F) -> Result<#next_stage<'a>, E>
                    where
                        E: From<sbe_rt::DecodeError>,
                        F: FnMut(
                            #entry_decoder_ident<'a>,
                            sbe_rt::EntryInfo,
                        ) -> Result<#entry_complete_ident<'a>, E>,
                    {
                        let group_start = #se;
                        #absent_stage_guard
                        // SAFETY: this stage was reached by consuming the
                        // message in wire order, so `#pp` and
                        // `self.acting_block_length` describe the real parent
                        // body and `group_start` is this group's genuine
                        // dimension-header offset. The header, block length,
                        // and extent are still validated inside.
                        let attached = unsafe { #wrap_attached }?;
                        attached.walk(visit)
                    }
                }
            });
        } else {
            let into_doc = format!(
                " Consume this stage into a group iterator. These entries have a \
                 fixed stride, so the iterator *is* this tail at no cost: unread \
                 entries are skipped when you [`{iter}::finish`] or call a \
                 following `into_*` / `skip_*`. Iterate with \
                 `for entry in &mut iter`. `for entry in iter` does not compile, \
                 so the rest of the message cannot be dropped by a loop.",
                iter = iter_type
            );
            let into_doc = super::runtime::doc_lines_tokens(&into_doc);
            ts.extend(quote::quote! {
                /// Fixed-stride group iterator — this type *is* the decoder
                /// stage for the group. Call [`Self::finish`] or a following
                /// `into_*` / `skip_*` to reach the next tail.
                #[must_use = "call finish() or a following into_*/skip_* or remaining tails are skipped"]
                pub struct #iter_type<'a> {
                    inner: #g_decoder_ident<'a, sbe_rt::Attached>,
                }
                impl<'a> #iter_type<'a> {
                    /// Entries not yet yielded. Exact: a fixed-stride group's
                    /// extent was proven when this stage was constructed.
                    #[inline]
                    pub const fn remaining_entries(&self) -> usize {
                        self.inner.remaining_entries()
                    }
                    /// Acting block length of one entry, from the group's
                    /// dimension header.
                    #[inline]
                    #[must_use]
                    pub const fn entry_block_length(&self) -> usize {
                        self.inner.acting_block_length
                    }
                    /// Skip any unread entries and return the following decoder stage.
                    #[inline]
                    pub fn finish(self) -> Result<#next_stage<'a>, sbe_rt::DecodeError> {
                        self.inner.skip_all()
                    }
                }
                impl<'a> Iterator for &mut #iter_type<'a> {
                    type Item = #entry_decoder_ident<'a>;
                    #[inline]
                    fn next(&mut self) -> Option<Self::Item> { self.inner.next() }
                    #[inline]
                    fn size_hint(&self) -> (usize, Option<usize>) { self.inner.size_hint() }
                }
                impl<'a> ExactSizeIterator for &mut #iter_type<'a> {
                    #[inline]
                    fn len(&self) -> usize { self.inner.remaining_entries() }
                }
                impl<'a> core::iter::FusedIterator for &mut #iter_type<'a> {}
                impl<'a> #current_stage<'a> {
                    #into_doc
                    #[inline]
                    pub fn #into_ident(self) -> Result<#iter_type<'a>, sbe_rt::DecodeError> {
                        let group_start = #se;
                        // SAFETY: this stage owns the genuine parent and
                        // next-tail offset; header and extent validated inside.
                        // A tail absent at this version wraps as an empty
                        // group, so the iterator yields nothing and `finish()`
                        // hands back the stage at `group_start`.
                        let inner = unsafe { #versioned_wrap };
                        Ok(#iter_type { inner })
                    }
                }
            });
        }

        let poisoned_finish_guard = tg.entries_have_tails.then(|| {
            quote::quote! {
                if let Some(error) = self.poisoned {
                    sbe_rt::cold();
                    return Err(error);
                }
            }
        });
        // Entries with tails have no stride, so the end of the group is only
        // knowable by walking them. Fixed-stride entries all occupy the acting
        // block length, so the end is `offset + count * block_length`, with no
        // check: only `wrap_with_parent` (which proved `count * block_length`
        // fits after the entries start) and `wrap_absent_parent` (count 0)
        // build an attached group, and every cursor step (`next`, `skip_n`,
        // `bulk_decode_into`, `rewind`) keeps that sum within the buffer.
        let skip_all_body = if tg.entries_have_tails {
            quote::quote! {
                let mut offset = self.offset;
                let mut remaining = self.count;
                let block_len = self.acting_block_length;
                while remaining > 0 {
                    offset = #entry_decoder_ident::skip(self.buf, offset, block_len, self.acting_version)?;
                    remaining -= 1;
                }
                Ok(self.into_parent_stage(offset))
            }
        } else {
            quote::quote! {
                let end = self.offset + self.count * self.acting_block_length;
                debug_assert!(end <= self.buf.len(), "fixed-stride group extent was proven at wrap");
                Ok(self.into_parent_stage(end))
            }
        };
        ts.extend(quote::quote! {
            impl<'a> #g_decoder_ident<'a, sbe_rt::Attached> {
                #[inline]
                const fn into_parent_stage(self, tail_start: usize) -> #next_stage<'a> {
                    #next_stage {
                        buf: self.buf,
                        offset: self.parent_pos,
                        tail_start,
                        acting_version: self.acting_version,
                        acting_block_length: self.parent_block_length,
                    }
                }
                // Internal implementation detail of `skip_*` / `Iter::finish`
                // on the preceding stage, not part of the public API. Scans
                // past any unread entries (including nested tails) in wire
                // order and returns the next decoder stage.
                //
                // Only an attached group (one reached through its
                // message's tail) can complete into a message stage. A
                // standalone [`Self::wrap`] has no parent to return to.
                #[inline]
                fn skip_all(self) -> Result<#next_stage<'a>, sbe_rt::DecodeError> {
                    // A poisoned group's position came from an entry that
                    // failed to decode, so the next stage would be built at a
                    // meaningless offset. Return the stored error instead.
                    #poisoned_finish_guard
                    #skip_all_body
                }
            }
            impl<'a> #current_stage<'a> {
                #stage_count
                /// Consume this stage, advance past the next group without
                /// visiting any entry, and return the following stage.
                #[inline]
                pub fn #skip_ident(self) -> Result<#next_stage<'a>, sbe_rt::DecodeError> {
                    let group_start = #se;
                    #absent_stage_guard
                    // SAFETY: same wrap as into_*, same parent-position proof.
                    let attached = unsafe { #wrap_attached }?;
                    attached.skip_all()
                }
            }
        });
    }

    // Following-tail methods on each fixed-stride group iterator: skip unread
    // entries, then delegate, so callers rarely name `finish()`. Dynamic groups
    // have no iterator; their `into_*(visit)` already returns the next stage.
    for (gi, tg) in groups.iter().enumerate() {
        if tg.entries_have_tails {
            continue;
        }
        let iter_type = quote::format_ident!("{}Iter", tg.group_decoder_ident);
        let mut next_tail = proc_macro2::TokenStream::new();
        if gi + 1 < groups.len() {
            let ng = &groups[gi + 1];
            let into_next = syn::Ident::new(&format!("into_{}", ng.accessor_snake), span);
            let skip_next = syn::Ident::new(&format!("skip_{}", ng.accessor_snake), span);
            let after_next = stage_after_ident(gi + 1);
            let into_doc = format!(
                " Skip any unread `{}` entries and consume `{}`.",
                tg.accessor_snake, ng.accessor_snake
            );
            let into_doc = super::runtime::doc_lines_tokens(&into_doc);
            let skip_doc = format!(
                " Skip any unread `{}` entries and skip `{}`.",
                tg.accessor_snake, ng.accessor_snake
            );
            let skip_doc = super::runtime::doc_lines_tokens(&skip_doc);
            if ng.entries_have_tails {
                let next_entry = syn::Ident::new(&ng.entry_decoder_ident, span);
                let next_complete =
                    syn::Ident::new(&format!("{}Complete", ng.entry_decoder_ident), span);
                next_tail.extend(quote::quote! {
                    #into_doc
                    #[inline]
                    pub fn #into_next<E, F>(self, visit: F) -> Result<#after_next<'a>, E>
                    where
                        E: From<sbe_rt::DecodeError>,
                        F: FnMut(#next_entry<'a>) -> Result<#next_complete<'a>, E>,
                    {
                        self.finish()?.#into_next(visit)
                    }
                });
            } else {
                let next_iter = quote::format_ident!("{}Iter", ng.group_decoder_ident);
                next_tail.extend(quote::quote! {
                    #into_doc
                    #[inline]
                    pub fn #into_next(self) -> Result<#next_iter<'a>, sbe_rt::DecodeError> {
                        self.finish()?.#into_next()
                    }
                });
            }
            next_tail.extend(quote::quote! {
                #skip_doc
                #[inline]
                pub fn #skip_next(self) -> Result<#after_next<'a>, sbe_rt::DecodeError> {
                    self.finish()?.#skip_next()
                }
            });
        } else if let Some(vd) = vardata.first() {
            let into_vd = syn::Ident::new(&format!("into_{}", vd.accessor_snake), span);
            let after_vd = stage_after_ident(groups.len());
            let into_doc = format!(
                " Skip any unread `{}` entries and read `{}`.",
                tg.accessor_snake, vd.accessor_snake
            );
            let into_doc = super::runtime::doc_lines_tokens(&into_doc);
            next_tail.extend(quote::quote! {
                #into_doc
                #[inline]
                pub fn #into_vd(self) -> Result<(&'a [u8], #after_vd<'a>), sbe_rt::DecodeError> {
                    self.finish()?.#into_vd()
                }
            });
            if super::runtime::text_encoding_kind(vd.character_encoding.as_deref()).is_some() {
                let as_str = syn::Ident::new(&format!("into_{}_as_str", vd.accessor_snake), span);
                let as_str_doc = format!(
                    " Skip any unread `{}` entries and read `{}` as `&str`.",
                    tg.accessor_snake, vd.accessor_snake
                );
                let as_str_doc = super::runtime::doc_lines_tokens(&as_str_doc);
                next_tail.extend(quote::quote! {
                    #as_str_doc
                    #[inline]
                    pub fn #as_str(self) -> Result<(&'a str, #after_vd<'a>), sbe_rt::DecodeError> {
                        self.finish()?.#as_str()
                    }
                });
            }
        }
        if !next_tail.is_empty() {
            ts.extend(quote::quote! {
                impl<'a> #iter_type<'a> {
                    #next_tail
                }
            });
        }
    }

    let complete_ident = stage_after_ident(total_tail - 1);
    // Message complete stages: `offset` is body start; header is `header_size`
    // bytes before. Entry complete stages pass `header_size == 0`, so the
    // header-inclusive view equals the body view.
    ts.extend(quote::quote! {
        impl<'a> #complete_ident<'a> {
            /// Body bytes (excluding the message header; for entries this is the
            /// complete entry bytes).
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub fn as_body_bytes(&self) -> &'a [u8] {
                &self.buf[self.offset..self.tail_start]
            }
            /// Complete SBE frame (header + body) for message stages.
            /// For entry stages (`HEADER_LENGTH == 0`) this equals [`Self::as_body_bytes`].
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub fn as_bytes_with_header(&self) -> &'a [u8] {
                &self.buf[self.offset - #header_size_lit..self.tail_start]
            }
            /// Body length (excluding header).
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn encoded_length(&self) -> usize {
                self.tail_start - self.offset
            }
            /// Total message length including the schema-declared header.
            /// Pure arithmetic: body length + `HEADER_LENGTH`.
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn encoded_length_with_header(&self) -> usize {
                self.tail_start - self.offset + #header_size_lit
            }
            /// Bytes after this message/entry.
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub fn remaining(&self) -> &'a [u8] {
                &self.buf[self.tail_start..]
            }
        }
    });

    ts
}

fn first_prefix_size(g: &MessageGroup, elements: &SchemaElements) -> Option<usize> {
    let vd = var_data_after_short_block(g, elements)?;
    let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
    Some(prefix_size)
}

/// Message-level consuming tail stages: thin wrapper that resolves the
/// message's tail groups + var-data into descriptors and delegates to
/// `generate_owner_consuming_stages`.
pub(crate) fn generate_decoder_consuming_stages(
    msg: &MessageStructure,
    elements: &SchemaElements,
    name: &str,
    header_size: usize,
    byte_order: ByteOrder,
    _multi_message: bool,
    group_unique_names: &[String],
    enable_dispatch: bool,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    null_as_option: &[crate::ConversionSelector],
    all_enums_as_option: bool,
) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let stage_prefix = format!("{name}Decoder");
    let initial_ident = syn::Ident::new(&stage_prefix, span);
    let groups: Vec<OwnerTailGroup> = msg
        .groups
        .iter()
        .enumerate()
        .map(|(gi, g)| OwnerTailGroup {
            name: g.name.clone(),
            accessor_snake: to_snake_case(&g.name),
            field_pascal: to_pascal_case(&g.name),
            group_decoder_ident: format!("{}Decoder", group_unique_names[gi]),
            entry_decoder_ident: format!("{}EntryDecoder", group_unique_names[gi]),
            entries_have_tails: g.has_dynamic_entries(),
            first_prefix_size: first_prefix_size(g, elements),
            since_version: g.since_version,
            deprecated: g.deprecated,
        })
        .collect();
    let vardata: Vec<OwnerTailVarData> = msg
        .var_data
        .iter()
        .map(|vd| {
            let (_, prefix_size, _, len_type) = get_vardata_info(elements, &vd.type_name);
            OwnerTailVarData {
                accessor_snake: to_snake_case(&vd.name),
                field_pascal: to_pascal_case(&vd.name),
                prefix_size,
                len_type,
                max_length: vd.max_length,
                name: vd.name.clone(),
                character_encoding: vd.character_encoding.clone(),
                since_version: vd.since_version,
                deprecated: vd.deprecated,
            }
        })
        .collect();
    let mut ts = generate_owner_consuming_stages(
        initial_ident.clone(),
        &stage_prefix,
        header_size,
        byte_order,
        &groups,
        &vardata,
        enable_dispatch,
        true,
    );
    // Message level only: entries reach their nested tails through the staged
    // entry stages, which already give one callback per tail.
    // Same taken set as the message decoder: peeks for `<group>_count` /
    // `<field>_len` must yield when a field already owns that name, and a
    // field named `ordered` is already `ordered_field` via DECODER_RESERVED.
    let taken = owner_accessor_names(
        &msg.fields,
        conversions,
        domain_types,
        DECODER_RESERVED,
        msg.groups
            .iter()
            .map(|g| g.name.as_str())
            .chain(msg.var_data.iter().map(|v| v.name.as_str())),
    );
    ts.extend(generate_ordered_lane(
        &initial_ident,
        &stage_prefix,
        &groups,
        &vardata,
        true,
        &taken,
        Some(OrderedFixedFields {
            fields: &msg.fields,
            conversions,
            domain_types,
            null_as_option,
            all_enums_as_option,
        }),
    ));
    ts
}

/// Entry-level consuming tail stages for a group whose entries have nested
/// groups and/or var-data. `name` is the group's scoped name; nested group
/// decoder names are `{name}{Ng}Decoder`.
pub(crate) fn generate_entry_consuming_stages(
    g: &MessageGroup,
    elements: &SchemaElements,
    name: &str,
    byte_order: ByteOrder,
    enable_dispatch: bool,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
) -> proc_macro2::TokenStream {
    let span = proc_macro2::Span::call_site();
    let entry_prefix = format!("{name}EntryDecoder");
    let initial_ident = syn::Ident::new(&entry_prefix, span);
    let groups: Vec<OwnerTailGroup> = g
        .groups
        .iter()
        .map(|ng| {
            let ng_pascal = format!("{}{}", name, to_pascal_case(&ng.name));
            OwnerTailGroup {
                name: ng.name.clone(),
                accessor_snake: to_snake_case(&ng.name),
                field_pascal: to_pascal_case(&ng.name),
                group_decoder_ident: format!("{ng_pascal}Decoder"),
                entries_have_tails: ng.has_dynamic_entries(),
                first_prefix_size: first_prefix_size(ng, elements),
                entry_decoder_ident: format!("{ng_pascal}EntryDecoder"),
                since_version: ng.since_version,
                deprecated: ng.deprecated,
            }
        })
        .collect();
    let vardata: Vec<OwnerTailVarData> = g
        .var_data
        .iter()
        .map(|vd| {
            let (_, prefix_size, _, len_type) = get_vardata_info(elements, &vd.type_name);
            OwnerTailVarData {
                accessor_snake: to_snake_case(&vd.name),
                field_pascal: to_pascal_case(&vd.name),
                prefix_size,
                len_type,
                max_length: vd.max_length,
                name: vd.name.clone(),
                character_encoding: vd.character_encoding.clone(),
                since_version: vd.since_version,
                deprecated: vd.deprecated,
            }
        })
        .collect();
    let mut ts = generate_owner_consuming_stages(
        initial_ident.clone(),
        &entry_prefix,
        0,
        byte_order,
        &groups,
        &vardata,
        enable_dispatch,
        false,
    );
    // Entries with nested tails get the ordered lane too, so a walk stays in
    // one spelling all the way down instead of switching at the entry
    // boundary. It sits *beside* the staged `into_*` / `skip_*` methods; a
    // fixed-stride nested group keeps its iterator, which is strictly more
    // capable than a callback (`ExactSizeIterator`, early `break`).
    //
    // Entry fields are not renamed against `DECODER_RESERVED`, so an entry
    // field literally named `ordered` already owns the name. Pass the entry's
    // own accessor names so the lane yields to it rather than colliding.
    let taken = crate::codegen::conversion_helpers::owner_accessor_names(
        &g.fields,
        conversions,
        domain_types,
        &[],
        g.groups
            .iter()
            .map(|ng| ng.name.as_str())
            .chain(g.var_data.iter().map(|v| v.name.as_str())),
    );
    ts.extend(generate_ordered_lane(
        &initial_ident,
        &entry_prefix,
        &groups,
        &vardata,
        false,
        &taken,
        None,
    ));
    ts
}
