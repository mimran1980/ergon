//! Encoded-length classification and code generation.
//!
//! Three strategies:
//! - `Fixed`: no groups, no varData → use existing encoder constants.
//! - `Direct`: flat groups + message varData → checked const-fn helpers.
//! - `Staged`: nested groups or entry varData → staged builder types.

use crate::structured_ir::{
    MessageStructure, SchemaElements, get_dim_num_layout, get_dimension_info, get_vardata_info,
    rust_type,
};
use proc_macro2::TokenStream;

/// A length helper refuses what the encoder refuses: `count` over the declared
/// `numInGroup` `maxValue` returns `GroupCountOverflow`, or with `state`
/// records it in that accumulator. Empty when the schema declares no such maximum.
fn count_over_max(
    elements: &SchemaElements,
    dim_type: &str,
    count: &TokenStream,
    state: Option<TokenStream>,
) -> TokenStream {
    let Some((over, error)) =
        super::group_encoder::declared_count_overflow(elements, dim_type, count)
    else {
        return TokenStream::new();
    };
    match state {
        None => quote::quote! {
            if #over {
                sbe_rt::cold();
                return Err(#error);
            }
        },
        Some(state) => quote::quote! {
            if #over {
                #state.fail(#error);
            }
        },
    }
}

/// How the encoded length of a message should be computed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LengthStrategy {
    Fixed,
    Direct,
    Staged,
}

/// Output of encoded-length code generation for one message.
pub(super) struct GeneratedEncodedLength {
    /// Methods on the initial encoder (`impl {Msg}Encoder`).
    pub(super) encoder_impl: TokenStream,
    /// Standalone types appended after encoder stage generation.
    pub(super) standalone: TokenStream,
}

/// Classify a message into one of the three length strategies.
pub(super) fn strategy(message: &MessageStructure) -> LengthStrategy {
    if message.is_fixed() {
        return LengthStrategy::Fixed;
    }
    let has_dynamic_entry = message
        .groups
        .iter()
        .any(|group| group.has_dynamic_entries());
    if has_dynamic_entry {
        LengthStrategy::Staged
    } else {
        LengthStrategy::Direct
    }
}

/// The doc of `MAX_ENCODED_LENGTH`, naming the exact sizing helper this message has.
pub(super) fn max_encoded_length_doc(message: &MessageStructure) -> TokenStream {
    let exact = match strategy(message) {
        LengthStrategy::Staged => "compute_length()",
        LengthStrategy::Fixed | LengthStrategy::Direct => "try_compute_length_with_header(..)",
    };
    super::runtime::doc_lines_tokens(&format!(
        " The header, the fixed block, one entry block with its dimension header for \
         each top-level group, and each message var-data field at the `maxValue` of its \
         length member (its type's maximum when the schema declares none). Groups and var-data \
         inside an entry are not counted. An upper bound only when the message has no groups. \
         Otherwise size exactly with `{}Encoder::{exact}`; a \
         stack `[0u8; Self::MAX_ENCODED_LENGTH]` is then too small.",
        crate::codegen::to_pascal_case(&message.name),
    ))
}

pub(super) fn generate(
    message: &MessageStructure,
    block_length: usize,
    header_size: usize,
    elements: &SchemaElements,
) -> GeneratedEncodedLength {
    let s = strategy(message);
    match s {
        LengthStrategy::Fixed => GeneratedEncodedLength {
            encoder_impl: TokenStream::new(),
            standalone: TokenStream::new(),
        },
        LengthStrategy::Direct => generate_direct(message, block_length, header_size, elements),
        LengthStrategy::Staged => generate_staged(message, block_length, header_size, elements),
    }
}

fn generate_staged(
    msg: &MessageStructure,
    block_length: usize,
    header_size: usize,
    elements: &SchemaElements,
) -> GeneratedEncodedLength {
    let span = proc_macro2::Span::call_site();
    let msg_name = crate::codegen::to_pascal_case(&msg.name);
    let bl_lit = syn::LitInt::new(&block_length.to_string(), span);
    let hs_lit = syn::LitInt::new(&header_size.to_string(), span);
    let entry_ident = syn::Ident::new(&format!("{msg_name}EncodedLength"), span);

    let mut standalone = TokenStream::new();

    standalone.extend(quote::quote! {
        /// Exact-length calculator for this message.
        #[must_use = "length builder must be consumed"]
        pub struct #entry_ident {
            state: EncodedLengthAccumulator,
        }

        impl #entry_ident {
            pub const BLOCK_LENGTH: usize = #bl_lit;
            pub const HEADER_LENGTH: usize = #hs_lit;

            /// Start computing the encoded length.
            #[inline]
            pub const fn new() -> Self {
                Self { state: EncodedLengthAccumulator::new(Self::BLOCK_LENGTH) }
            }
        }
    });

    {
        let mut layout_consts: Vec<proc_macro2::TokenStream> = Vec::new();
        for g in &msg.groups {
            let g_upper = crate::codegen::to_pascal_case(&g.name).to_uppercase();
            for ng in &g.groups {
                let ng_upper = crate::codegen::to_pascal_case(&ng.name).to_uppercase();
                let (_, ng_dim, _, _) = get_dimension_info(elements, &ng.dimension_type);
                let dim_ident = syn::Ident::new(&format!("{g_upper}_{ng_upper}_GROUP_DIM"), span);
                let block_ident =
                    syn::Ident::new(&format!("{g_upper}_{ng_upper}_ENTRY_BLOCK"), span);
                let ng_dim_lit = syn::LitInt::new(&ng_dim.to_string(), span);
                let ng_bl_lit = syn::LitInt::new(&ng.block_length.to_string(), span);
                layout_consts.push(quote::quote! {
                    pub const #dim_ident: usize = #ng_dim_lit;
                    pub const #block_ident: usize = #ng_bl_lit;
                });
                // Var-data in nested group entries
                for vd in &ng.var_data {
                    let vd_upper = crate::codegen::to_pascal_case(&vd.name).to_uppercase();
                    let prefix_ident =
                        syn::Ident::new(&format!("{g_upper}_{ng_upper}_{vd_upper}_PREFIX"), span);
                    let (_, vd_prefix, _, _) = get_vardata_info(elements, &vd.type_name);
                    let vd_prefix_lit = syn::LitInt::new(&vd_prefix.to_string(), span);
                    layout_consts.push(quote::quote! {
                        pub const #prefix_ident: usize = #vd_prefix_lit;
                    });
                }
            }
            // Var-data in group entries
            for vd in &g.var_data {
                let vd_upper = crate::codegen::to_pascal_case(&vd.name).to_uppercase();
                let prefix_ident = syn::Ident::new(&format!("{g_upper}_{vd_upper}_PREFIX"), span);
                let (_, vd_prefix, _, _) = get_vardata_info(elements, &vd.type_name);
                let vd_prefix_lit = syn::LitInt::new(&vd_prefix.to_string(), span);
                layout_consts.push(quote::quote! {
                    pub const #prefix_ident: usize = #vd_prefix_lit;
                });
            }
        }
        // Message-level var-data
        for vd in &msg.var_data {
            let vd_upper = crate::codegen::to_pascal_case(&vd.name).to_uppercase();
            let prefix_ident = syn::Ident::new(&format!("{vd_upper}_PREFIX"), span);
            let (_, vd_prefix, _, _) = get_vardata_info(elements, &vd.type_name);
            let vd_prefix_lit = syn::LitInt::new(&vd_prefix.to_string(), span);
            layout_consts.push(quote::quote! {
                pub const #prefix_ident: usize = #vd_prefix_lit;
            });
        }
        if !layout_consts.is_empty() {
            standalone.extend(quote::quote! {
                impl #entry_ident {
                    #(#layout_consts)*
                }
            });
        }
    }

    for g in &msg.groups {
        generate_ragged_wrappers(&msg_name, "", g, elements, &mut standalone);
    }

    // Stage reached *after* a tail element is recorded, named for the element
    // just consumed, the same convention as the encoder's `{Msg}After{Element}`
    // stages. The final element yields `…Complete` instead.
    let tail_pascal: Vec<String> = msg
        .groups
        .iter()
        .map(|g| crate::codegen::to_pascal_case(&g.name))
        .chain(
            msg.var_data
                .iter()
                .map(|vd| crate::codegen::to_pascal_case(&vd.name)),
        )
        .collect();
    let total_tail = tail_pascal.len();
    let stage_after = |tail_idx: usize| -> syn::Ident {
        if tail_idx + 1 < total_tail {
            syn::Ident::new(
                &format!("{msg_name}EncodedLengthAfter{}", tail_pascal[tail_idx]),
                span,
            )
        } else {
            syn::Ident::new(&format!("{msg_name}EncodedLengthComplete"), span)
        }
    };

    for idx in 0..total_tail {
        let sid = stage_after(idx);
        standalone.extend(quote::quote! {
            #[doc(hidden)]
            #[must_use = "length builder must be completed"]
            pub struct #sid {
                state: EncodedLengthAccumulator,
            }
        });
    }

    let mut pending_name = entry_ident.clone();
    let mut tail_idx: usize = 0;

    for g in &msg.groups {
        let g_snake = syn::Ident::new(&crate::codegen::to_snake_case(&g.name), span);
        let (_, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
        let (_, _, num_prim) = get_dim_num_layout(elements, &g.dimension_type);
        let count_ty: syn::Type = syn::parse_str(rust_type(num_prim)).unwrap();
        let count_max =
            super::group_encoder::count_max_tokens(elements, &g.dimension_type, &count_ty);
        let count_ident = quote::quote! { count };
        let g_refuse = count_over_max(elements, &g.dimension_type, &count_ident, None);
        let g_fail = count_over_max(
            elements,
            &g.dimension_type,
            &count_ident,
            Some(quote::quote! { state }),
        );
        let ds = syn::LitInt::new(&dim_size.to_string(), span);
        let g_bl = syn::LitInt::new(&g.block_length.to_string(), span);

        let has_dynamic_entry = g.has_dynamic_entries();
        let next_name = stage_after(tail_idx);

        if has_dynamic_entry {
            let pending_ident = syn::Ident::new(
                &format!(
                    "{msg_name}{}UniformEncodedLength",
                    crate::codegen::to_pascal_case(&g.name)
                ),
                span,
            );
            generate_uniform_stages(
                &format!("{msg_name}{}", crate::codegen::to_pascal_case(&g.name)),
                g,
                1,
                &UniformStage {
                    ident: next_name.clone(),
                    depth: 0,
                },
                elements,
                &mut standalone,
            );

            // A zero-count pending stage has no shorthand to the next tail: a
            // forwarder taking the next tail's `count`/`byte_len` here could
            // drop the argument and under-size that tail. The explicit chain
            // `pending.finish_empty()?.next_tail(argument)` applies every
            // supplied value at its own named transition.

            // Uniform group method + ragged + unknown_size on the previous stage
            let g_ragged = syn::Ident::new(
                &format!("{}_ragged", crate::codegen::to_snake_case(&g.name)),
                span,
            );
            let g_unknown = syn::Ident::new(
                &format!("{}_unknown_size", crate::codegen::to_snake_case(&g.name)),
                span,
            );
            let g_pascal_ragged = crate::codegen::to_pascal_case(&g.name);
            let wrapper_ident = syn::Ident::new(
                &format!("{}{}RaggedBuilder", msg_name, g_pascal_ragged),
                span,
            );
            let unknown_size_doc = format!(
                "**Unknown-size** group — the entry count is discovered from the \
                 data (e.g. draining an iterator), not known up front.\n\n\
                 Like the ragged path but without a declared `count`: call \
                 `builder.add()` once per entry (or `builder.uniform(n)` for `n` \
                 identical ones); the builder counts entries and rejects overflow of the \
                 wire count type (`{}`). Each `add()` contributes the entry's \
                 fixed block, plus whatever the methods named after its nested \
                 groups and var-data fields record.",
                rust_type(num_prim)
            );
            let unknown_size_doc_tokens =
                crate::codegen::runtime::doc_lines_tokens(&unknown_size_doc);
            standalone.extend(quote::quote! {
                impl #pending_name {
                    /// **Uniform** group — every one of the `count` entries shares
                    /// exactly the same wire shape (same fixed block AND the same
                    /// nested-group counts / var-data lengths). The length is the
                    /// single entry shape multiplied by `count`, so no per-entry
                    /// description is needed. This is the fastest path; prefer it
                    /// whenever all entries are identical.
                    #[inline]
                    pub const fn #g_snake(
                        self, count: #count_ty,
                    ) -> #pending_ident {
                        let mut state = self.state;
                        #g_fail
                        let count_usize = match sbe_rt::count_to_usize(count as u64) {
                            Ok(c) => c,
                            Err(e) => {
                                state.fail(e);
                                0
                            }
                        };
                        let declared_count = match sbe_rt::group_diag_count(count as u64) {
                            Ok(c) => c,
                            Err(e) => {
                                state.fail(e);
                                0
                            }
                        };
                        let pm = state.enter_group(
                            count_usize, #ds as usize, #g_bl as usize,
                        );
                        #pending_ident {
                            state,
                            parents: [pm],
                            declared_count,
                        }
                    }

                    /// **Ragged** group (known count) — entries may have *different*
                    /// shapes: e.g. each bid has a different number of orders, or
                    /// each entry carries var-data of a different length. The total
                    /// entry count is known up-front (`count`); the closure describes
                    /// each entry's *variable* contribution, calling `builder.add()`
                    /// once per entry. The builder verifies `add()` was called exactly
                    /// `count` times. Each entry's fixed block is pre-counted, so
                    /// `add()` only registers the entry — describe its variable tail
                    /// with the methods named after its nested groups (a closure) and
                    /// var-data fields (a length).
                    #[inline]
                    pub fn #g_ragged<F>(
                        mut self, count: #count_ty, f: F,
                    ) -> Result<#next_name, sbe_rt::EncodeError>
                    where
                        F: FnOnce(&mut #wrapper_ident<'_>) -> Result<(), sbe_rt::EncodeError>,
                    {
                        #g_refuse
                        let count_usize = sbe_rt::count_to_usize(count as u64)?;
                        let declared = sbe_rt::group_diag_count(count as u64)?;
                        let pm = self.state.enter_group(
                            count_usize, #ds as usize, #g_bl as usize,
                        );
                        self.state.leave_group(pm);
                        let mut builder = RaggedEntryBuilder::new(self.state, pm, 0);
                        let mut wrapper = #wrapper_ident { b: &mut builder };
                        f(&mut wrapper)?;
                        let actual = sbe_rt::group_diag_count(builder.written as u64)?;
                        if actual != declared {
                            sbe_rt::cold();
                            return Err(sbe_rt::EncodeError::GroupCountMismatch {
                                declared,
                                actual,
                            });
                        }
                        self.state = builder.state;
                        self.state.leave_group(pm);
                        match self.state.check() {
                            Ok(()) => Ok(#next_name { state: self.state }),
                            Err(e) => Err(e),
                        }
                    }

                    #unknown_size_doc_tokens
                    #[inline]
                    pub fn #g_unknown<F>(
                        mut self, f: F,
                    ) -> Result<#next_name, sbe_rt::EncodeError>
                    where
                        F: FnOnce(&mut #wrapper_ident<'_>) -> Result<(), sbe_rt::EncodeError>,
                    {
                        let pm = self.state.multiplier();
                        self.state.add_scaled(#ds as usize, pm);
                        let mut builder = RaggedEntryBuilder::new(self.state, pm, #g_bl as usize);
                        let mut wrapper = #wrapper_ident { b: &mut builder };
                        f(&mut wrapper)?;
                        // In u64: a limit past a 32-bit usize is not an overflow.
                        if builder.written as u64 > #count_max as u64 {
                            sbe_rt::cold();
                            return Err(sbe_rt::EncodeError::GroupCountOverflow {
                                maximum: sbe_rt::group_diag_count(#count_max as u64)?,
                                actual: sbe_rt::group_diag_count(builder.written as u64)?,
                            });
                        }
                        self.state = builder.state;
                        match self.state.check() {
                            Ok(()) => Ok(#next_name { state: self.state }),
                            Err(e) => Err(e),
                        }
                    }
                }
            });
        } else {
            // Flat group: no pending stage.
            standalone.extend(quote::quote! {
                impl #pending_name {
                    #[inline]
                    pub const fn #g_snake(
                        self, count: #count_ty,
                    ) -> Result<#next_name, sbe_rt::EncodeError> {
                        #g_refuse
                        let count = match sbe_rt::count_to_usize(count as u64) {
                            Ok(c) => c,
                            Err(e) => return Err(e),
                        };
                        let entries_len = match sbe_rt::checked_len_mul(#g_bl as usize, count) {
                            Ok(v) => v,
                            Err(e) => return Err(e),
                        };
                        let len = match sbe_rt::checked_len_add(self.state.len, #ds as usize) {
                            Ok(v) => v,
                            Err(e) => return Err(e),
                        };
                        let len = match sbe_rt::checked_len_add(len, entries_len) {
                            Ok(v) => v,
                            Err(e) => return Err(e),
                        };
                        Ok(#next_name { state: EncodedLengthAccumulator { len, multiplier: 1, error: None } })
                    }
                }
            });
        }

        pending_name = next_name;
        tail_idx += 1;
    }

    // VarData at message level
    for vd in &msg.var_data {
        let vd_snake = syn::Ident::new(&crate::codegen::to_snake_case(&vd.name), span);
        let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
        let ps_lit = syn::LitInt::new(&prefix_size.to_string(), span);
        let field_name = &vd.name;

        let next_name = stage_after(tail_idx);

        let mut max_chk = TokenStream::new();
        if let Some(max) = vd.max_length {
            let max_lit = syn::LitInt::new(&max.to_string(), span);
            max_chk.extend(quote::quote! {
                if byte_len > #max_lit {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::VarDataTooLong {
                        field: #field_name, max_length: #max_lit, actual: byte_len,
                    });
                }
            });
        }

        standalone.extend(quote::quote! {
            impl #pending_name {
                #[inline]
                pub const fn #vd_snake(
                    self, byte_len: usize,
                ) -> Result<#next_name, sbe_rt::EncodeError> {
                    #max_chk
                    let len = match self.state.len.checked_add(#ps_lit as usize) {
                        Some(v) => v,
                        None => {
                            sbe_rt::cold();
                            return Err(sbe_rt::EncodeError::EncodedLengthOverflow);
                        }
                    };
                    let len = match len.checked_add(byte_len) {
                        Some(v) => v,
                        None => {
                            sbe_rt::cold();
                            return Err(sbe_rt::EncodeError::EncodedLengthOverflow);
                        }
                    };
                    Ok(#next_name { state: EncodedLengthAccumulator { len, multiplier: 1, error: None } })
                }
            }
        });

        pending_name = next_name;
        tail_idx += 1;
    }

    let complete_ident = syn::Ident::new(&format!("{msg_name}EncodedLengthComplete"), span);
    standalone.extend(quote::quote! {
        impl #complete_ident {
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn encoded_length(&self) -> usize { self.state.len }
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub const fn encoded_length_with_header(&self) -> usize {
                self.state.len + #hs_lit as usize
            }
        }
    });

    GeneratedEncodedLength {
        encoder_impl: TokenStream::new(),
        standalone,
    }
}

/// A stage of the uniform sizing chain. `depth` counts the groups around it: a
/// message stage is 0, and an entry stage keeps the multiplier outside each
/// group in `parents`.
#[derive(Clone)]
struct UniformStage {
    ident: syn::Ident,
    depth: usize,
}

impl UniformStage {
    /// The end of a method on a stage at depth `from`: leave the groups that
    /// close, then return this stage.
    fn advance(&self, from: usize) -> TokenStream {
        let ident = &self.ident;
        let leave = (self.depth < from).then(|| {
            let outside = syn::Index::from(self.depth);
            quote::quote! { self.state.leave_group(self.parents[#outside]); }
        });
        let parents = (self.depth > 0).then(|| {
            let kept = (0..self.depth).map(syn::Index::from);
            quote::quote! { parents: [#(self.parents[#kept]),*], }
        });
        quote::quote! {
            #leave
            match self.state.check() {
                Ok(()) => Ok(#ident { state: self.state, #parents }),
                Err(e) => Err(e),
            }
        }
    }
}

/// Emit the uniform sizing stages of `group`'s entries, `depth` groups deep: one
/// per nested group and var-data field, in wire order, so `after` is reached
/// only when every one of them has been sized.
fn generate_uniform_stages(
    prefix: &str,
    group: &crate::structured_ir::MessageGroup,
    depth: usize,
    after: &UniformStage,
    elements: &SchemaElements,
    ts: &mut TokenStream,
) {
    let span = proc_macro2::Span::call_site();
    let depth_lit = syn::Index::from(depth);
    let first = syn::Ident::new(&format!("{prefix}UniformEncodedLength"), span);
    let tails: Vec<String> = group
        .groups
        .iter()
        .map(|ng| crate::codegen::to_pascal_case(&ng.name))
        .chain(
            group
                .var_data
                .iter()
                .map(|vd| crate::codegen::to_pascal_case(&vd.name)),
        )
        .collect();
    let stages: Vec<UniformStage> = tails
        .iter()
        .enumerate()
        .map(|(idx, tail)| {
            if idx + 1 == tails.len() {
                after.clone()
            } else {
                UniformStage {
                    ident: syn::Ident::new(
                        &format!("{prefix}UniformEncodedLengthAfter{tail}"),
                        span,
                    ),
                    depth,
                }
            }
        })
        .collect();

    let finish = after.advance(depth);
    let after_ident = &after.ident;
    ts.extend(quote::quote! {
        #[doc(hidden)]
        #[must_use = "complete the nested shape or call finish_empty()"]
        pub struct #first {
            state: EncodedLengthAccumulator,
            parents: [usize; #depth_lit],
            declared_count: u32,
        }

        impl #first {
            /// Complete this group when the entry count is zero.
            /// Returns an error if the declared count is non-zero.
            #[inline]
            pub const fn finish_empty(mut self)
                -> Result<#after_ident, sbe_rt::EncodeError>
            {
                if self.declared_count != 0 {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::GroupCountMismatch {
                        declared: self.declared_count,
                        actual: 0,
                    });
                }
                #finish
            }
        }
    });
    for stage in stages.iter().take(tails.len() - 1) {
        let ident = &stage.ident;
        ts.extend(quote::quote! {
            #[doc(hidden)]
            #[must_use = "length builder must be completed"]
            pub struct #ident {
                state: EncodedLengthAccumulator,
                parents: [usize; #depth_lit],
            }
        });
    }

    let mut owner = &first;
    let (group_stages, data_stages) = stages.split_at(group.groups.len());
    for (ng, next) in group.groups.iter().zip(group_stages) {
        let name = syn::Ident::new(&crate::codegen::to_snake_case(&ng.name), span);
        let (_, dim_size, _, _) = get_dimension_info(elements, &ng.dimension_type);
        let (_, _, num_prim) = get_dim_num_layout(elements, &ng.dimension_type);
        let count_ty: syn::Type = syn::parse_str(rust_type(num_prim)).unwrap();
        let ds = syn::LitInt::new(&dim_size.to_string(), span);
        let bl = syn::LitInt::new(&ng.block_length.to_string(), span);
        let count = quote::quote! { count };
        if ng.has_fixed_stride() {
            let refuse = count_over_max(elements, &ng.dimension_type, &count, None);
            let next_ident = &next.ident;
            let advance = next.advance(depth);
            ts.extend(quote::quote! {
                impl #owner {
                    #[inline]
                    pub const fn #name(
                        mut self, count: #count_ty,
                    ) -> Result<#next_ident, sbe_rt::EncodeError> {
                        #refuse
                        let count = match sbe_rt::count_to_usize(count as u64) {
                            Ok(c) => c,
                            Err(e) => return Err(e),
                        };
                        let pm = self.state.enter_group(count, #ds as usize, #bl as usize);
                        self.state.leave_group(pm);
                        #advance
                    }
                }
            });
        } else {
            let fail = count_over_max(
                elements,
                &ng.dimension_type,
                &count,
                Some(quote::quote! { self.state }),
            );
            let nested_prefix = format!("{prefix}{}", crate::codegen::to_pascal_case(&ng.name));
            let nested = syn::Ident::new(&format!("{nested_prefix}UniformEncodedLength"), span);
            let outer = (0..depth).map(syn::Index::from);
            ts.extend(quote::quote! {
                impl #owner {
                    #[inline]
                    pub const fn #name(
                        mut self, count: #count_ty,
                    ) -> #nested {
                        #fail
                        let count_usize = match sbe_rt::count_to_usize(count as u64) {
                            Ok(c) => c,
                            Err(e) => {
                                self.state.fail(e);
                                0
                            }
                        };
                        let declared_count = match sbe_rt::group_diag_count(count as u64) {
                            Ok(c) => c,
                            Err(e) => {
                                self.state.fail(e);
                                0
                            }
                        };
                        let pm = self.state.enter_group(
                            count_usize, #ds as usize, #bl as usize,
                        );
                        #nested {
                            state: self.state,
                            parents: [#(self.parents[#outer],)* pm],
                            declared_count,
                        }
                    }
                }
            });
            generate_uniform_stages(&nested_prefix, ng, depth + 1, next, elements, ts);
        }
        owner = &next.ident;
    }

    for (vd, next) in group.var_data.iter().zip(data_stages) {
        let name = syn::Ident::new(&crate::codegen::to_snake_case(&vd.name), span);
        let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
        let ps_lit = syn::LitInt::new(&prefix_size.to_string(), span);
        let field_name = &vd.name;
        let max_check = vd.max_length.map(|max| {
            let max_lit = syn::LitInt::new(&max.to_string(), span);
            quote::quote! {
                if byte_len > #max_lit {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::VarDataTooLong {
                        field: #field_name, max_length: #max_lit, actual: byte_len,
                    });
                }
            }
        });
        let next_ident = &next.ident;
        let advance = next.advance(depth);
        ts.extend(quote::quote! {
            impl #owner {
                #[inline]
                pub const fn #name(
                    mut self, byte_len: usize,
                ) -> Result<#next_ident, sbe_rt::EncodeError> {
                    #max_check
                    let m = self.state.multiplier();
                    self.state.add_scaled(#ps_lit as usize, m);
                    self.state.add_scaled(byte_len, m);
                    #advance
                }
            }
        });
        owner = &next.ident;
    }
}

fn generate_direct(
    msg: &MessageStructure,
    block_length: usize,
    header_size: usize,
    elements: &SchemaElements,
) -> GeneratedEncodedLength {
    let span = proc_macro2::Span::call_site();
    let block_len_lit = syn::LitInt::new(&block_length.to_string(), span);

    let mut compat_param_decls = Vec::new();
    let mut compat_param_names = Vec::new();
    let mut compat_body = Vec::new();

    for g in &msg.groups {
        let g_snake = crate::codegen::to_snake_case(&g.name);
        let param_ident = syn::Ident::new(&format!("{g_snake}_count"), span);
        let (_, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
        let dim_size_lit = syn::LitInt::new(&dim_size.to_string(), span);
        let g_bl = syn::LitInt::new(&g.block_length.to_string(), span);
        compat_body.push(quote::quote! {
            len += #dim_size_lit + #param_ident * #g_bl;
        });
        compat_param_decls.push(quote::quote! { #param_ident: usize });
        compat_param_names.push(param_ident);
    }
    for vd in &msg.var_data {
        let vd_snake = crate::codegen::to_snake_case(&vd.name);
        let param_ident = syn::Ident::new(&format!("{vd_snake}_len"), span);
        let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
        let ps = syn::LitInt::new(&prefix_size.to_string(), span);
        compat_body.push(quote::quote! { len += #ps + #param_ident; });
        compat_param_decls.push(quote::quote! { #param_ident: usize });
        compat_param_names.push(param_ident);
    }

    let compat = quote::quote! {
        /// Compute the exact SBE message body length before encoding.
        /// Parameters: one `usize` per group (entry count) and one `usize`
        /// per var-data field (byte length).
        #[inline]
        pub const fn compute_encoded_length(#(#compat_param_decls),*) -> usize {
            let mut len = #block_len_lit;
            #(#compat_body)*
            len
        }

        /// Compute the exact SBE message length including the schema-declared
        /// message header.
        #[inline]
        pub const fn compute_encoded_length_with_message_header(
            #(#compat_param_decls),*
        ) -> usize {
            #header_size + Self::compute_encoded_length(#(#compat_param_names),*)
        }

        /// Short alias for [`Self::compute_encoded_length_with_message_header`].
        #[inline]
        pub const fn compute_length_with_header(#(#compat_param_decls),*) -> usize {
            Self::compute_encoded_length_with_message_header(#(#compat_param_names),*)
        }
    };

    let mut checked_param_decls = Vec::new();
    let mut checked_param_names = Vec::new();
    let mut checked_body = Vec::new();

    for g in &msg.groups {
        let g_snake = crate::codegen::to_snake_case(&g.name);
        let param_ident = syn::Ident::new(&format!("{g_snake}_count"), span);
        let (_, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
        let (_, _, num_prim) = get_dim_num_layout(elements, &g.dimension_type);
        let count_ty: syn::Type = syn::parse_str(rust_type(num_prim)).unwrap();
        let ds = syn::LitInt::new(&dim_size.to_string(), span);
        let g_bl = syn::LitInt::new(&g.block_length.to_string(), span);

        checked_param_decls.push(quote::quote! { #param_ident: #count_ty });
        checked_param_names.push(param_ident.clone());

        let refuse = count_over_max(
            elements,
            &g.dimension_type,
            &quote::quote! { #param_ident },
            None,
        );
        checked_body.push(quote::quote! {
            #refuse
            let count = match sbe_rt::count_to_usize(#param_ident as u64) {
                Ok(c) => c,
                Err(e) => return Err(e),
            };
            let entries_len = match sbe_rt::checked_len_mul(#g_bl as usize, count) {
                Ok(v) => v,
                Err(e) => return Err(e),
            };
            len = match sbe_rt::checked_len_add(len, #ds as usize) {
                Ok(v) => v,
                Err(e) => return Err(e),
            };
            len = match sbe_rt::checked_len_add(len, entries_len) {
                Ok(v) => v,
                Err(e) => return Err(e),
            };
        });
    }

    for vd in &msg.var_data {
        let vd_snake = crate::codegen::to_snake_case(&vd.name);
        let param_ident = syn::Ident::new(&format!("{vd_snake}_len"), span);
        let vd_name = &vd.name;
        let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
        let ps = syn::LitInt::new(&prefix_size.to_string(), span);

        let mut max_check = TokenStream::new();
        if let Some(max) = vd.max_length {
            let max_lit = syn::LitInt::new(&max.to_string(), span);
            let pi = param_ident.clone();
            max_check.extend(quote::quote! {
                if #pi > #max_lit {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::VarDataTooLong {
                        field: #vd_name,
                        max_length: #max_lit,
                        actual: #pi,
                    });
                }
            });
        }

        let pi_decl = param_ident.clone();
        checked_param_decls.push(quote::quote! { #pi_decl: usize });
        let pi_name = param_ident.clone();
        checked_param_names.push(pi_name);
        let pi_body = param_ident.clone();

        checked_body.push(quote::quote! {
            #max_check
            len = match len.checked_add(#ps as usize) {
                Some(v) => v,
                None => {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::EncodedLengthOverflow);
                }
            };
            len = match len.checked_add(#pi_body) {
                Some(v) => v,
                None => {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::EncodedLengthOverflow);
                }
            };
        });
    }

    let checked = quote::quote! {
        /// Compute the exact SBE message body length with checked arithmetic.
        /// Group counts use the wire type (`u16` or `u8`); var-data lengths
        /// use `usize`.
        #[inline]
        pub const fn try_compute_encoded_length(
            #(#checked_param_decls),*
        ) -> Result<usize, sbe_rt::EncodeError> {
            let mut len: usize = #block_len_lit;
            #(#checked_body)*
            Ok(len)
        }

        /// Compute the exact SBE message length including the header, with
        /// checked arithmetic.
        #[inline]
        pub fn try_compute_encoded_length_with_header(
            #(#checked_param_decls),*
        ) -> Result<usize, sbe_rt::EncodeError> {
            let body = Self::try_compute_encoded_length(#(#checked_param_names),*)?;
            body.checked_add(#header_size)
                .ok_or(sbe_rt::EncodeError::EncodedLengthOverflow)
        }

        /// Short alias for [`Self::try_compute_encoded_length_with_header`].
        #[inline]
        pub fn try_compute_length_with_header(
            #(#checked_param_decls),*
        ) -> Result<usize, sbe_rt::EncodeError> {
            Self::try_compute_encoded_length_with_header(#(#checked_param_names),*)
        }
    };

    let mut encoder_impl = TokenStream::new();
    encoder_impl.extend(compat);
    encoder_impl.extend(checked);

    GeneratedEncodedLength {
        encoder_impl,
        standalone: TokenStream::new(),
    }
}

/// Emit the `EncodedLengthAccumulator` + `RaggedEntryBuilder` helpers for staged messages.
pub(super) fn generate_support() -> TokenStream {
    quote::quote! {
        #[doc(hidden)]
        pub(crate) struct EncodedLengthAccumulator {
            len: usize,
            multiplier: usize,
            error: Option<sbe_rt::EncodeError>,
        }

        impl EncodedLengthAccumulator {
            #[inline]
            pub(crate) const fn new(block_length: usize) -> Self {
                Self { len: block_length, multiplier: 1, error: None }
            }

            #[inline]
            pub(crate) const fn multiplier(&self) -> usize {
                self.multiplier
            }

            /// Add `unit_len * repetitions * times` in one checked step.
            ///
            /// Identical fixed-width entries contribute the same amount each,
            /// so `times` repetitions of `add_scaled` are one multiplication.
            /// The overflow boundary is unchanged: every term is non-negative,
            /// so the single checked add overflows exactly when some partial
            /// sum of the loop would have.
            #[inline]
            pub(crate) const fn add_scaled_repeated(
                &mut self,
                unit_len: usize,
                repetitions: usize,
                times: usize,
            ) {
                if self.error.is_some() { return; }
                let Some(scaled) = repetitions.checked_mul(times) else {
                    sbe_rt::cold();
                    self.error = Some(sbe_rt::EncodeError::EncodedLengthOverflow);
                    return;
                };
                self.add_scaled(unit_len, scaled);
            }

            #[inline]
            pub(crate) const fn add_scaled(&mut self, unit_len: usize, repetitions: usize) {
                if self.error.is_some() { return; }
                let contribution = match unit_len.checked_mul(repetitions) {
                    Some(c) => c,
                    None => { sbe_rt::cold(); self.error = Some(sbe_rt::EncodeError::EncodedLengthOverflow); return; }
                };
                self.len = match self.len.checked_add(contribution) {
                    Some(l) => l,
                    None => { sbe_rt::cold(); self.error = Some(sbe_rt::EncodeError::EncodedLengthOverflow); self.len }
                };
            }

            #[inline]
            pub(crate) const fn enter_group(
                &mut self, count: usize, dimension_length: usize, entry_block_length: usize,
            ) -> usize {
                let parent_multiplier = self.multiplier;
                self.add_scaled(dimension_length, parent_multiplier);
                self.multiplier = match parent_multiplier.checked_mul(count) {
                    Some(m) => m,
                    None => { sbe_rt::cold(); self.error = Some(sbe_rt::EncodeError::EncodedLengthOverflow); 0 }
                };
                self.add_scaled(entry_block_length, self.multiplier);
                parent_multiplier
            }

            #[inline]
            pub(crate) const fn leave_group(&mut self, parent_multiplier: usize) {
                self.multiplier = parent_multiplier;
            }

            #[cold]
            pub(crate) const fn fail(&mut self, error: sbe_rt::EncodeError) {
                if self.error.is_none() { self.error = Some(error); }
            }

            #[inline]
            pub(crate) const fn check(&self) -> Result<(), sbe_rt::EncodeError> {
                match self.error { Some(e) => Err(e), None => Ok(()) }
            }

            #[inline]
            pub(crate) const fn finish(self, header_length: usize)
                -> Result<(usize, usize), sbe_rt::EncodeError>
            {
                if let Err(e) = self.check() { return Err(e); }
                match self.len.checked_add(header_length) {
                    Some(full) => Ok((self.len, full)),
                    None => Err(sbe_rt::EncodeError::EncodedLengthOverflow),
                }
            }
        }

        /// Builder for ragged/unknown-size entries.
        /// `entry_block_length` is 0 for known-size ragged (blocks already
        /// counted by `enter_group`) and the actual block length for
        /// unknown-size (blocks added per-entry via `add()`/`entries()`).
        #[doc(hidden)]
        pub struct RaggedEntryBuilder {
            state: EncodedLengthAccumulator,
            parent_multiplier: usize,
            entry_block_length: usize,
            pub written: usize,
        }

        impl RaggedEntryBuilder {
            const fn new(state: EncodedLengthAccumulator, parent_multiplier: usize, entry_block_length: usize) -> Self {
                Self { state, parent_multiplier, entry_block_length, written: 0 }
            }

            /// Register one entry (adds entry block for unknown-size groups).
            #[inline]
            pub const fn add(&mut self) -> sbe_rt::GroupResult {
                self.state.add_scaled(self.entry_block_length, self.parent_multiplier);
                self.bump_written(1)
            }

            /// Register N flat entries at once (for fixed-width unknown-size groups).
            ///
            /// Equivalent to `n` successful [`Self::add`] calls, including the
            /// boundary at which the entry count overflows.
            #[inline]
            pub const fn entries(&mut self, n: usize) -> sbe_rt::GroupResult {
                // One scaled contribution, not `n` identical ones: the entries
                // are the same fixed width by definition, so the loop only ever
                // recomputed the same product. Constant-time, no new branch, no
                // allocation, and the same typed overflow boundary.
                self.state
                    .add_scaled_repeated(self.entry_block_length, self.parent_multiplier, n);
                self.bump_written(n)
            }

            /// Checked entry-count update. An unchecked `written += n` could
            /// wrap and report a count the caller never asked for, which the
            /// group's declared-count check would then silently accept.
            #[inline]
            const fn bump_written(&mut self, n: usize) -> sbe_rt::GroupResult {
                match self.written.checked_add(n) {
                    Some(total) => {
                        self.written = total;
                        Ok(())
                    }
                    None => {
                        let error = sbe_rt::EncodeError::GroupCountOverflow {
                            maximum: u32::MAX,
                            actual: u32::MAX,
                        };
                        self.state.fail(error);
                        Err(error)
                    }
                }
            }

            /// Add a nested group dimension + entries.
            #[inline]
            pub fn group(&mut self, dim: usize, block: usize, count: usize) -> sbe_rt::GroupResult {
                let pm = self.state.enter_group(count, dim, block);
                self.state.leave_group(pm);
                self.state.check()?;
                Ok(())
            }

            /// Add a nested **ragged** group — entries may differ (e.g. var-data
            /// of differing length per entry). Adds the group dimension once,
            /// then the closure describes each entry (`sub.add()` for the entry
            /// block, `sub.var_data(...)` for per-entry var-data). The closure
            /// receives a sub-builder scoped to this group's parent multiplier.
            #[inline]
            pub fn group_ragged<F>(
                &mut self, dim: usize, entry_block: usize, f: F,
            ) -> sbe_rt::GroupResult
            where
                F: FnOnce(&mut RaggedEntryBuilder) -> sbe_rt::GroupResult,
            {
                let pm = self.state.multiplier();
                self.state.add_scaled(dim, pm);
                let state = core::mem::replace(&mut self.state, EncodedLengthAccumulator::new(0));
                let mut sub = RaggedEntryBuilder::new(state, pm, entry_block);
                let result = f(&mut sub);
                // Take the state back on failure too, and keep it failed: a caller
                // that swallows the error cannot then get a length missing its bytes.
                self.state = sub.state;
                if let Err(error) = result {
                    self.state.fail(error);
                    return Err(error);
                }
                self.state.check()?;
                Ok(())
            }

            /// Add a varData field for the current entry.
            #[inline]
            pub fn var_data(&mut self, prefix: usize, byte_len: usize) -> sbe_rt::GroupResult {
                self.state.add_scaled(prefix, self.parent_multiplier);
                self.state.add_scaled(byte_len, self.parent_multiplier);
                self.state.check()?;
                Ok(())
            }
        }
    }
}

/// Generate schema-specific ragged entry builder wrapper types for a group
/// and its nested groups. Each wrapper has field-named methods that bake in
/// dim/block/prefix, so users never need to pass layout constants.
#[allow(clippy::too_many_arguments, clippy::only_used_in_recursion)]
fn generate_ragged_wrappers(
    msg_name: &str,
    parent_chain: &str,
    group: &crate::structured_ir::MessageGroup,
    elements: &crate::structured_ir::SchemaElements,
    ts: &mut TokenStream,
) {
    let span = proc_macro2::Span::call_site();
    let group_pascal = crate::codegen::to_pascal_case(&group.name);
    let wrapper_name = format!("{}{}{}RaggedBuilder", msg_name, parent_chain, group_pascal);
    let wrapper_ident = syn::Ident::new(&wrapper_name, span);

    ts.extend(quote::quote! {
        /// Schema-specific ragged entry builder — field-named methods bake in
        /// the wire layout (dim/block/prefix). Chain: `b.add()?.field(len)?`.
        #[must_use = "ragged builder must be consumed to advance the length"]
        pub struct #wrapper_ident<'a> {
            b: &'a mut RaggedEntryBuilder,
        }
    });

    let mut methods: Vec<proc_macro2::TokenStream> = Vec::new();

    methods.push(quote::quote! {
        /// Register one entry. Returns `&mut Self` for chaining.
        #[inline]
        pub fn add(&mut self) -> Result<&mut Self, sbe_rt::EncodeError> {
            self.b.add()?;
            Ok(self)
        }
        /// Register `count` identical entries at once (uniform shape — no
        /// per-entry var-data or nested-group differences). Shortcut for
        /// calling `add()` in a loop.
        #[inline]
        pub fn uniform(&mut self, count: usize) -> Result<&mut Self, sbe_rt::EncodeError> {
            self.b.entries(count)?;
            Ok(self)
        }
    });

    // Nested groups: a field-named method that enters the nested ragged group.
    for ng in &group.groups {
        let ng_pascal = crate::codegen::to_pascal_case(&ng.name);
        let ng_snake = crate::codegen::to_snake_case(&ng.name);
        let ng_ident = syn::Ident::new(&ng_snake, span);
        let (_, ng_dim, _, _) = get_dimension_info(elements, &ng.dimension_type);
        let ng_dim_lit = syn::LitInt::new(&ng_dim.to_string(), span);
        let ng_bl_lit = syn::LitInt::new(&ng.block_length.to_string(), span);

        // Recurse: generate sub-wrapper for the nested group
        let sub_chain = format!("{}{}", parent_chain, group_pascal);
        generate_ragged_wrappers(msg_name, &sub_chain, ng, elements, ts);

        let sub_name = format!("{}{}{}RaggedBuilder", msg_name, sub_chain, ng_pascal);
        let sub_ident = syn::Ident::new(&sub_name, span);
        let refuse = count_over_max(
            elements,
            &ng.dimension_type,
            &quote::quote! { inner.written },
            None,
        );
        // The nested encoder refuses more entries than a declared maximum; so does this.
        let enter = if refuse.is_empty() {
            quote::quote! {
                |inner| {
                    let mut sub = #sub_ident { b: inner };
                    f(&mut sub)
                }
            }
        } else {
            quote::quote! {
                |inner| {
                    f(&mut #sub_ident { b: &mut *inner })?;
                    #refuse
                    Ok(())
                }
            }
        };

        methods.push(quote::quote! {
            /// Enter a nested ragged group. The closure receives a sub-builder
            /// with field-named methods for the nested entries.
            #[inline]
            pub fn #ng_ident<F>(&mut self, f: F) -> Result<&mut Self, sbe_rt::EncodeError>
            where
                F: FnOnce(&mut #sub_ident<'_>) -> Result<(), sbe_rt::EncodeError>,
            {
                self.b.group_ragged(#ng_dim_lit, #ng_bl_lit, #enter)?;
                Ok(self)
            }
        });
    }

    // Var-data: a field-named method that bakes in the prefix.
    for vd in &group.var_data {
        let vd_snake = crate::codegen::to_snake_case(&vd.name);
        let vd_ident = syn::Ident::new(&vd_snake, span);
        let (_, vd_prefix, _, _) = get_vardata_info(elements, &vd.type_name);
        let vd_prefix_lit = syn::LitInt::new(&vd_prefix.to_string(), span);

        methods.push(quote::quote! {
            /// Record a var-data field's length for the current entry.
            /// The prefix size is baked in — just pass the data length.
            #[inline]
            pub fn #vd_ident(&mut self, len: usize) -> Result<&mut Self, sbe_rt::EncodeError> {
                self.b.var_data(#vd_prefix_lit, len)?;
                Ok(self)
            }
        });
    }

    ts.extend(quote::quote! {
        impl<'a> #wrapper_ident<'a> {
            #(#methods)*
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{LengthStrategy, strategy};
    use crate::structured_ir::{parse_message_structure, partition_tokens};
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("schemas")
            .join(name)
    }

    fn strategy_for(
        path: &std::path::Path,
        message_name: &str,
    ) -> Result<LengthStrategy, Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::file(path))?;
        let elements = partition_tokens(&ir.tokens);
        let message_tokens = elements
            .messages
            .iter()
            .find(|tokens| tokens[0].name == message_name)
            .ok_or_else(|| format!("missing message {message_name}"))?;
        let message = parse_message_structure(message_tokens, &elements);
        Ok(strategy(&message))
    }

    #[test]
    fn classifies_repository_message_shapes() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            strategy_for(&fixture("basic-schema.xml"), "TestMessage50001")?,
            LengthStrategy::Fixed,
        );
        assert_eq!(
            strategy_for(&fixture("basic-variable-length-schema.xml"), "TestMessage1")?,
            LengthStrategy::Direct,
        );
        assert_eq!(
            strategy_for(&fixture("basic-group-schema.xml"), "TestMessage1")?,
            LengthStrategy::Direct,
        );
        assert_eq!(
            strategy_for(&fixture("group-with-data-schema.xml"), "TestMessage1")?,
            LengthStrategy::Staged,
        );
        assert_eq!(
            strategy_for(&fixture("nested-group-schema.xml"), "Top")?,
            LengthStrategy::Staged,
        );
        assert_eq!(
            strategy_for(&fixture("l3-orderbook-schema.xml"), "L3Book")?,
            LengthStrategy::Staged,
        );
        Ok(())
    }
}
