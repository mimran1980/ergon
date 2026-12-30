//! Random-access tail-offset emission.
//!
//! One kernel, two lanes. The per-tail `walk_tail_k::<CHECK_MAX>(start)`
//! walkers and the `walk_dynamic_tail(k, start)` dispatch over them are pure:
//! given a start offset they validate and return that tail's end, consulting
//! no cache. They are emitted once, on the base decoder.
//!
//! `CHECK_MAX` decides whether a var-data length above the schema `maxValue`
//! is rejected on the way past. Whole-message paths (`encoded_length`,
//! `as_*_bytes`, `skip`, `verify`, the memoized lane) pass `true`; a
//! random-access read that only passes over earlier tails to locate its own,
//! and group iteration, pass `false` and check bounds only. The read of the
//! field itself always checks the maximum.
//!
//! * Base lane: `tail_offset_k` chains back through `tail_offset_0`,
//!   re-walking on every access. No cache field, so the decoder stays `Sync`
//!   and small. This is what `Decoder::try_decode` gives you.
//! * Memoized lane: [`emit_cached_tail_offsets`] emits a progressive `Cell`
//!   cache over the same walkers, on the `{Name}MemoizedDecoder` wrapper
//!   produced by `Decoder::memoized(self)`. Walked forward from the frontier
//!   only, so repeated and out-of-order access walks each boundary at most
//!   once.
//!
//! Group *entry* decoders keep the start and length of every tail in both lanes
//! (see `group_decoder.rs`): the group iterator walks them to find the next
//! entry, and each accessor reuses its own.

use crate::structured_ir::{
    MessageGroup, MessageVarData, SchemaElements, get_dimension_info, get_vardata_info,
    vardata_header_expr,
};

pub(crate) fn cache_type_tokens(n: usize) -> proc_macro2::TokenStream {
    let n_lit = syn::LitInt::new(&n.to_string(), proc_macro2::Span::call_site());
    quote::quote! { sbe_rt::TailBoundaryCache<#n_lit> }
}

/// The unchecked read of tail `k`'s length prefix, at `start`.
///
/// The first tail starts at `offset + acting_block_length`. There the block
/// length is added to the pointer first: it is constant over a group, so the
/// compiler adds it once outside the loop and the length load does not wait
/// for that sum. The caller proves the prefix is within `buf`.
pub(crate) fn read_prefix(
    k: usize,
    prefix_size: &syn::LitInt,
    start: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    if k == 0 {
        quote::quote! {
            core::ptr::read_unaligned(
                self.buf.as_ptr().add(self.acting_block_length).add(self.offset)
                    as *const [u8; #prefix_size],
            )
        }
    } else {
        quote::quote! { read_bytes_unchecked::<#prefix_size>(self.buf, #start) }
    }
}

/// `header`: a group's dimension header at `at`, read where it lies. The caller
/// proves it is within `buf`. A `[u8; 6]` copy would make the compiler load the
/// header as one 48-bit number and shift the block length and the count out of it.
///
/// `wire_stride` is whether a loop then steps by the block length read here. A 4- or
/// 8-byte header is copied for it: that is one load, and LLVM interleaves such a loop
/// only when the stride is not itself a load.
pub(crate) fn read_dimensions(
    dimension: &syn::Ident,
    size: usize,
    wire_stride: bool,
    buf: &proc_macro2::TokenStream,
    at: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    if wire_stride && matches!(size, 4 | 8) {
        let size = syn::LitInt::new(&size.to_string(), proc_macro2::Span::call_site());
        return quote::quote! {
            // SAFETY: the caller proved `at + size <= buf.len()`.
            let header = #dimension(unsafe { read_bytes_unchecked::<#size>(#buf, #at) });
        };
    }
    quote::quote! {
        // SAFETY: the caller proved `at + size <= buf.len()`, and a composite is a
        // `repr(transparent)` byte array: any bytes are valid and its alignment is 1.
        let header: &#dimension = unsafe { &*#buf.as_ptr().add(#at).cast::<#dimension>() };
    }
}

/// Emit the per-tail walkers and `tail_offset_*` accessors for an owner with
/// `groups` then `var_data`, in whichever mode the config selected.
#[expect(
    unused_variables,
    reason = "callers in message_decoder and group_decoder still pass cache_base"
)]
pub(crate) fn emit_tail_offsets(
    groups: &[MessageGroup],
    var_data: &[MessageVarData],
    elements: &SchemaElements,
    entry_skip: &[syn::Ident],
    tail0: proc_macro2::TokenStream,
    cache_base: proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let total_tail = groups.len() + var_data.len();
    let mut ts = proc_macro2::TokenStream::new();
    ts.extend(quote::quote! {
        #[inline]
        const fn tail_offset_0(&self) -> Result<usize, sbe_rt::DecodeError> {
            #tail0
        }
    });
    if total_tail == 0 {
        return ts;
    }

    let mut walk_arms = proc_macro2::TokenStream::new();
    let mut walk_fns = proc_macro2::TokenStream::new();
    let mut k = 0usize;
    for (gi, g) in groups.iter().enumerate() {
        let k_lit = syn::LitInt::new(&k.to_string(), proc_macro2::Span::call_site());
        let walk_ident = quote::format_ident!("walk_tail_{k}");
        let (dim_name, dim_size, bl_field, count_field) =
            get_dimension_info(elements, &g.dimension_type);
        let dim_size_lit = syn::LitInt::new(&dim_size.to_string(), proc_macro2::Span::call_site());
        let dn_ident: syn::Ident = syn::parse_str(&dim_name).unwrap();
        let cf_ident = syn::Ident::new(&count_field, proc_macro2::Span::call_site());
        let bf_ident = syn::Ident::new(&bl_field, proc_macro2::Span::call_site());
        let gn_lit = g.name.as_str();
        let entry_decoder_ident = &entry_skip[gi];
        let group_dec_ident = syn::Ident::new(
            &format!(
                "{}Decoder",
                entry_decoder_ident
                    .to_string()
                    .strip_suffix("EntryDecoder")
                    .expect("group entry skip type is named *EntryDecoder")
            ),
            proc_macro2::Span::call_site(),
        );
        let version_skip = if g.since_version > 0 {
            let since_lit =
                syn::LitInt::new(&g.since_version.to_string(), proc_macro2::Span::call_site());
            quote::quote! {
                if self.acting_version < #since_lit {
                    return Ok(start);
                }
            }
        } else {
            proc_macro2::TokenStream::new()
        };
        let entries = if g.has_fixed_stride() {
            // Constant stride: one extent check instead of one per entry. The
            // cold arm reports what the per-entry walk would have: the first
            // entry that does not fit, with the bytes left at its offset.
            quote::quote! {
                let offset = start + #dim_size_lit;
                let available = self.buf.len() - offset;
                match count.checked_mul(block_len) {
                    Some(len) if len <= available => Ok(offset + len),
                    _ => {
                        sbe_rt::cold();
                        Err(sbe_rt::DecodeError::BufferTooShort {
                            field: "group entry",
                            needed: block_len,
                            available: available.checked_rem(block_len).unwrap_or(available),
                        })
                    }
                }
            }
        } else {
            quote::quote! {
                let mut offset = start + #dim_size_lit;
                let mut idx = 0;
                while idx < count {
                    offset = #entry_decoder_ident::skip_with::<CHECK_MAX>(
                        self.buf,
                        offset,
                        block_len,
                        self.acting_version,
                    )?;
                    idx += 1;
                }
                Ok(offset)
            }
        };
        let header = read_dimensions(
            &dn_ident,
            dim_size,
            g.has_fixed_stride() && !super::group_decoder::numbers_only(g),
            &quote::quote! { self.buf },
            &quote::quote! { start },
        );
        walk_fns.extend(quote::quote! {
            #[inline]
            fn #walk_ident<const CHECK_MAX: bool>(&self, start: usize) -> Result<usize, sbe_rt::DecodeError> {
                #version_skip
                if start + #dim_size_lit > self.buf.len() {
                    sbe_rt::cold();
                    return Err(sbe_rt::DecodeError::BufferTooShort {
                        field: #gn_lit,
                        needed: #dim_size_lit,
                        available: self.buf.len().saturating_sub(start),
                    });
                }
                #header
                // Same short-block rule as the group constructors. `verify`
                // reaches nested groups through this walk, and a wire
                // block length of 0 with a positive count would otherwise
                // skip the entry bytes the getters still read.
                let (count, block_len) = sbe_rt::checked_group_dimensions(
                    #gn_lit,
                    header.#cf_ident() as u64,
                    header.#bf_ident() as u64,
                    #group_dec_ident::min_readable_fixed_extent(self.acting_version),
                )?;
                #entries
            }
        });
        walk_arms.extend(quote::quote! { #k_lit => self.#walk_ident::<true>(start), });
        k += 1;
    }
    for vd in var_data {
        let k_lit = syn::LitInt::new(&k.to_string(), proc_macro2::Span::call_site());
        let walk_ident = quote::format_ident!("walk_tail_{k}");
        let (type_pascal, prefix_size, len_field, _) = get_vardata_info(elements, &vd.type_name);
        let prefix_size_lit =
            syn::LitInt::new(&prefix_size.to_string(), proc_macro2::Span::call_site());
        let vd_type_ident = syn::Ident::new(&type_pascal, proc_macro2::Span::call_site());
        let header_expr = vardata_header_expr(elements, &vd.type_name, &vd_type_ident);
        let vd_len_field_ident = syn::Ident::new(&len_field, proc_macro2::Span::call_site());
        let vd_name_lit = syn::LitStr::new(&vd.name, proc_macro2::Span::call_site());
        let read_prefix = read_prefix(k, &prefix_size_lit, &quote::quote! { start });
        let first_tail_start = (k == 0).then(|| {
            quote::quote! {
                debug_assert!(
                    start == self.offset + self.acting_block_length,
                    "the first tail starts after the acting block"
                );
            }
        });
        let max_lit = super::runtime::var_data_max_lit(vd.max_length);
        let version_skip = if vd.since_version > 0 {
            let since_lit = syn::LitInt::new(
                &vd.since_version.to_string(),
                proc_macro2::Span::call_site(),
            );
            quote::quote! {
                if self.acting_version < #since_lit {
                    return Ok((start, 0));
                }
            }
        } else {
            proc_macro2::TokenStream::new()
        };
        walk_fns.extend(quote::quote! {
            /// Where this field's bytes start and how many there are, proven
            /// within `buf`. `(start, 0)` where the acting version lacks it.
            #[inline]
            fn #walk_ident<const CHECK_MAX: bool>(&self, start: usize) -> Result<(usize, usize), sbe_rt::DecodeError> {
                #version_skip
                // No overflow: `start <= buf.len()` for every walk (the owner's
                // block and each earlier tail were proven to end within `buf`),
                // and a slice is never longer than `isize::MAX` bytes.
                if start + #prefix_size_lit > self.buf.len() {
                    sbe_rt::cold();
                    return Err(sbe_rt::DecodeError::BufferTooShort {
                        field: #vd_name_lit,
                        needed: #prefix_size_lit,
                        available: self.buf.len().saturating_sub(start),
                    });
                }
                #first_tail_start
                // SAFETY: the typed check above proves
                // `start + prefix_size <= buf.len()` without overflow.
                let bytes: [u8; #prefix_size_lit] = unsafe { #read_prefix };
                let header = #header_expr;
                let wire_length = header.#vd_len_field_ident() as u64;
                let (data_start, _) = sbe_rt::checked_var_data_bounds::<CHECK_MAX, #max_lit>(
                    #vd_name_lit,
                    start,
                    #prefix_size_lit,
                    wire_length,
                    self.buf.len(),
                )?;
                Ok((data_start, wire_length as usize))
            }
        });
        walk_arms.extend(quote::quote! {
            #k_lit => self.#walk_ident::<true>(start).map(|(at, len)| at + len),
        });
        k += 1;
    }

    ts.extend(walk_fns);

    if total_tail > 0 {
        // Pure dispatch over the walkers. Emitted on the base decoder in every
        // lane; the memoized wrapper drives it through the inner decoder. It
        // checks the maximum, so every boundary the memoized cache publishes
        // is proven against it and a cache hit needs no second check.
        ts.extend(quote::quote! {
            #[inline]
            pub(crate) fn walk_dynamic_tail(
                &self,
                k: usize,
                start: usize,
            ) -> Result<usize, sbe_rt::DecodeError> {
                match k {
                    #walk_arms
                    _ => Ok(start),
                }
            }
        });
    }

    // Base lane: each tail chains back through its predecessor, re-walking the
    // wire on every access. No cache field exists to consult.
    for i in 1..=total_tail {
        let ident = quote::format_ident!("tail_offset_{i}");
        let walk = quote::format_ident!("walk_tail_{}", i - 1);
        let prev_call = tail_offset_call(i - 1, &quote::quote! { CHECK_MAX });
        // A group's walk gives its end, a var-data field's its start and length.
        let end = if i <= groups.len() {
            quote::quote! { self.#walk::<CHECK_MAX>(start) }
        } else {
            quote::quote! {
                let (at, len) = self.#walk::<CHECK_MAX>(start)?;
                Ok(at + len)
            }
        };
        ts.extend(quote::quote! {
            #[inline]
            fn #ident<const CHECK_MAX: bool>(&self) -> Result<usize, sbe_rt::DecodeError> {
                let start = self.#prev_call?;
                #end
            }
        });
    }

    ts
}

/// The base-lane call `tail_offset_k::<check_max>()`, or `tail_offset_0()`,
/// which walks nothing and so takes no `CHECK_MAX`. `check_max` is `true`,
/// `false`, or a forwarded `CHECK_MAX` parameter.
pub(crate) fn tail_offset_call(
    k: usize,
    check_max: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let ident = quote::format_ident!("tail_offset_{k}");
    if k == 0 {
        quote::quote! { #ident() }
    } else {
        quote::quote! { #ident::<#check_max>() }
    }
}

/// Cache-consulting `tail_offset_*` for the memoized wrapper.
///
/// `core` names the inner base decoder (`self.inner`), which owns the pure
/// walkers; the cache and its `tail_offset_*` live on the wrapper. A boundary
/// is published only after its walk succeeded, so a decode error can never
/// leave a bogus offset in the cache.
pub(crate) fn emit_cached_tail_offsets(
    total_tail: usize,
    core: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let mut ts = proc_macro2::TokenStream::new();
    if total_tail == 0 {
        return ts;
    }
    ts.extend(quote::quote! {
        #[inline]
        fn ensure_tail_start(&self, idx: usize) -> Result<usize, sbe_rt::DecodeError> {
            if idx == 0 {
                return #core.tail_offset_0();
            }
            let need_slot = idx - 1;
            if let Some(abs) = self.cache.end_of(need_slot) {
                #[cfg(debug_assertions)]
                self.cache.record_hit();
                return Ok(abs);
            }
            self.walk_to_tail(idx)
        }
        /// The miss of [`Self::ensure_tail_start`], out of line: inlined, the
        /// walk's registers are saved and restored on every hit too.
        #[inline(never)]
        fn walk_to_tail(&self, idx: usize) -> Result<usize, sbe_rt::DecodeError> {
            #[cfg(debug_assertions)]
            self.cache.record_miss();
            let mut k = self.cache.known_through();
            let mut pos = if k == 0 {
                #core.tail_offset_0()?
            } else {
                match self.cache.end_of(k - 1) {
                    Some(abs) => abs,
                    None => #core.tail_offset_0()?,
                }
            };
            while k < idx {
                #[cfg(debug_assertions)]
                self.cache.record_boundary();
                // A failed walk returns here, so the boundary is never
                // published: the frontier only ever advances over validated
                // offsets.
                pos = #core.walk_dynamic_tail(k, pos)?;
                self.cache.publish(k, pos);
                k += 1;
            }
            Ok(pos)
        }
    });

    for i in 0..=total_tail {
        let ident = quote::format_ident!("tail_offset_{i}");
        let i_lit = syn::LitInt::new(&i.to_string(), proc_macro2::Span::call_site());
        ts.extend(quote::quote! {
            #[inline]
            fn #ident(&self) -> Result<usize, sbe_rt::DecodeError> {
                self.ensure_tail_start(#i_lit)
            }
        });
    }

    ts.extend(quote::quote! {
        /// Debug-build cache counters: hits, misses, boundary walks, frontier.
        #[cfg(debug_assertions)]
        #[must_use = "discarding cache stats is almost always a mistake"]
        #[inline]
        pub const fn decode_cache_stats(&self) -> sbe_rt::DecodeCacheStats {
            self.cache.stats()
        }
    });

    ts
}
