//! Message encoder codegen.
//!
//! `generate_message_encoder` emits the encoder flyweight for a message: the
//! schema marker struct, fixed-field setters (primitives, arrays, composites,
//! enums, sets), `wrap`/`wrap_and_apply_header`/`*_unchecked` entry points,
//! encoded-length support, group/var-data tail setters, consuming tail
//! stages, unchecked companions, and optional `apply_nulls`. Depends on
//! [`super::group_encoder`], [`super::message_header_template`],
//! [`super::nullification`], [`super::conversion_helpers`],
//! [`super::field_type`], [`super::encoded_length`], and `structured_ir`.

use crate::ir::{ByteOrder, Presence};
use crate::structured_ir::*;

use super::conversion_helpers::{
    ENCODER_RESERVED, FixedArrayTextKind, encoder_helper_ident, encoder_inherent_names,
    field_has_conversion_free, fixed_array_text_kind, free_name, named_accessor_ident,
    owner_accessor_names, resolve_field_ident, tail_accessor_ident,
};
use super::encoded_length;
use super::field_type::field_type_ident;
use super::group_encoder::generate_group_encoder;
use super::message_header_template::message_header_template;
use super::nullification::{generate_nullification, null_image_stmts_for_field};
use super::runtime::{doc_attr_tokens, emit_field_consts, to_pascal_case, to_snake_case};

/// The message's encoder items, and what its holder needs; the caller emits
/// the holder after the rest of the module.
pub(crate) fn generate_message_encoder(
    msg: &MessageStructure,
    elements: &SchemaElements,
    byte_order: ByteOrder,
    schema_id: u16,
    schema_version: u16,
    header_type: &str,
    multi_message: bool,
    conversions: &[crate::ConversionSelector],
    domain_types: &[(crate::ConversionSelector, String)],
    enable_meta_attributes: bool,
    enable_display_debug: bool,
    gen_ctx: &super::runtime::GenerationContext,
) -> (proc_macro2::TokenStream, super::message_holder::HolderSpec) {
    let raw_name = &msg.name;
    let name = to_pascal_case(raw_name);
    let first_stage_names = encoder_inherent_names(msg, conversions, domain_types);
    // The private tier conversion was added after those names: it steps aside.
    let into_checked = syn::Ident::new(
        &free_name("into_checked", "_tier", |n| {
            ENCODER_RESERVED.contains(&n) || first_stage_names.iter().any(|s| s == n)
        }),
        proc_macro2::Span::call_site(),
    );
    let order_suffix = match byte_order {
        ByteOrder::LittleEndian => "le",
        ByteOrder::BigEndian => "be",
    };

    // Prefer the resolved message block length (includes schema-declared
    // padding via `blockLength="…"`). Fall back to a tight field-span only if
    // resolve left it zero (should not happen for real messages).
    let block_length = msg.block_length.max(fixed_extent(&msg.fields));

    #[expect(unused_variables)]
    let header_pascal = to_pascal_case(header_type);
    let header_size = elements
        .composites
        .iter()
        .find(|c| c[0].name == header_type)
        .and_then(|c| c[0].encoding.offset)
        .unwrap_or(8);

    let total_tail = msg.groups.len() + msg.var_data.len();
    let is_fixed = total_tail == 0;
    // Classify and generate encoded-length support.
    let encoded_len_gen = encoded_length::generate(msg, block_length, header_size, elements);
    let encoded_length = header_size + block_length;
    let mut max_tail = 0usize;
    for g in &msg.groups {
        let (_, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
        max_tail = max_tail.saturating_add(dim_size.saturating_add(g.effective_block_length()));
    }
    for vd in &msg.var_data {
        let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
        max_tail = max_tail.saturating_add(prefix_size.saturating_add(vd.max_length.unwrap_or(0)));
    }
    let max_encoded_length = header_size
        .saturating_add(block_length)
        .saturating_add(max_tail);

    const STACK_LIMIT: usize = 65536;
    let max_encoded_capped = max_encoded_length.min(STACK_LIMIT);
    let is_capped = max_encoded_length > STACK_LIMIT;

    let span = proc_macro2::Span::call_site();
    let name_encoder_ident = syn::Ident::new(&format!("{}Encoder", name), span);
    let unfixed_encoder_ident = syn::Ident::new(&format!("{}UnfixedEncoder", name), span);
    let name_decoder_ident = syn::Ident::new(&format!("{}Decoder", name), span);

    // Pre-compute the exact schema-declared header wire image. Composite
    // offsets may introduce padding and blockLength may use another unsigned
    // primitive width; every multi-octet member follows schema byteOrder.
    let header_tpl = message_header_template(
        elements,
        header_type,
        header_size,
        byte_order,
        block_length,
        msg.id,
        schema_id,
        schema_version,
    );
    let hdr_lits: Vec<syn::LitInt> = header_tpl
        .iter()
        .map(|b| syn::LitInt::new(&b.to_string(), span))
        .collect();

    let header_size_lit = syn::LitInt::new(&header_size.to_string(), span);
    let block_length_lit = syn::LitInt::new(&block_length.to_string(), span);
    let schema_id_lit = syn::LitInt::new(&schema_id.to_string(), span);
    let schema_version_lit = syn::LitInt::new(&schema_version.to_string(), span);
    let msg_id_lit = syn::LitInt::new(&msg.id.to_string(), span);
    let encoded_length_lit = syn::LitInt::new(&encoded_length.to_string(), span);
    let max_encoded_capped_lit = syn::LitInt::new(&max_encoded_capped.to_string(), span);
    let to_endian = syn::Ident::new(&format!("to_{}_bytes", order_suffix), span);

    let mut ts = proc_macro2::TokenStream::new();
    let sealed_path = &gen_ctx.sealed_path;

    let tail_pascal: Vec<String> = msg
        .groups
        .iter()
        .map(|g| to_pascal_case(&g.name))
        .chain(msg.var_data.iter().map(|vd| to_pascal_case(&vd.name)))
        .collect();

    let stage_idents: Vec<syn::Ident> = if total_tail > 0 {
        let mut stages = vec![name_encoder_ident.clone()];
        for (i, field) in tail_pascal.iter().enumerate() {
            if i < total_tail - 1 {
                stages.push(syn::Ident::new(&format!("{}After{}", name, field), span));
            } else {
                stages.push(syn::Ident::new(&format!("{}Complete", name), span));
            }
        }
        stages
    } else {
        vec![name_encoder_ident.clone()]
    };

    if let Some(ref desc) = msg.description {
        ts.extend(doc_attr_tokens(desc));
    }
    for (si, stage) in stage_idents.iter().enumerate() {
        let stage_name = stage.to_string();
        let stage_name_lit = syn::LitStr::new(&stage_name, span);
        // Root encoder always carries FieldsState so `as_bytes*` / tails are
        // unavailable until `fixed(&FixedFields)`. Later stages are already
        // past fixed and only need HeaderState.
        let is_root = si == 0;
        if is_root {
            let root_doc = if total_tail > 0 {
                quote::quote! {
                    #[doc = concat!("Encoder stage `", #stage_name_lit, "` — call `fixed(&FixedFields)` before tails.")]
                }
            } else {
                quote::quote! {
                    #[doc = concat!("Encoder stage `", #stage_name_lit, "` — call `fixed(&FixedFields)` before `as_bytes_with_header` / `as_body_bytes`.")]
                }
            };
            let checked_doc = syn::LitStr::new(super::group_encoder::CHECKED_DOC, span);
            ts.extend(quote::quote! {
                #root_doc
                #[doc = ""]
                #[doc = #checked_doc]
                #[must_use = "encoder must be consumed to write the message"]
                pub struct #stage<'a, H: sbe_rt::HeaderState = sbe_rt::HeaderPresent, F: sbe_rt::FieldsState = sbe_rt::FieldsUnfixed, const CHECKED: bool = true> {
                    buf: &'a mut [u8],
                    msg_offset: usize,
                    offset: usize,
                    _header: core::marker::PhantomData<H>,
                    _fields: core::marker::PhantomData<F>,
                }
            });
        } else {
            ts.extend(quote::quote! {
                #[doc = concat!("Encoder stage `", #stage_name_lit, "` — write tail elements in wire order.")]
                #[must_use = "encoder must be consumed to write the message"]
                pub struct #stage<'a, H: sbe_rt::HeaderState = sbe_rt::HeaderPresent, const CHECKED: bool = true> {
                    buf: &'a mut [u8],
                    msg_offset: usize,
                    offset: usize,
                    _header: core::marker::PhantomData<H>,
                }
            });
        }
        // Encoder Display + Debug: only when the decoder has Display/Debug.
        if enable_display_debug {
            if is_root {
                ts.extend(quote::quote! {
                    impl<'a, H: sbe_rt::HeaderState, F: sbe_rt::FieldsState, const CHECKED: bool> core::fmt::Display for #stage<'a, H, F, CHECKED> {
                        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                            match #name_decoder_ident::decode(self.buf, self.msg_offset) {
                                Ok(dec) => core::fmt::Display::fmt(&dec, f),
                                Err(_) => write!(f, "<partial {}>", #stage_name_lit),
                            }
                        }
                    }
                    impl<'a, H: sbe_rt::HeaderState, F: sbe_rt::FieldsState, const CHECKED: bool> core::fmt::Debug for #stage<'a, H, F, CHECKED> {
                        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                            match #name_decoder_ident::decode(self.buf, self.msg_offset) {
                                Ok(dec) => core::fmt::Debug::fmt(&dec, f),
                                Err(_) => f.debug_struct(#stage_name_lit)
                                    .field("msg_offset", &self.msg_offset)
                                    .field("offset", &self.offset)
                                    .field("buf_len", &self.buf.len())
                                    .finish(),
                            }
                        }
                    }
                });
            } else {
                ts.extend(quote::quote! {
                    impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> core::fmt::Display for #stage<'a, H, CHECKED> {
                        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                            match #name_decoder_ident::decode(self.buf, self.msg_offset) {
                                Ok(dec) => core::fmt::Display::fmt(&dec, f),
                                Err(_) => write!(f, "<partial {}>", #stage_name_lit),
                            }
                        }
                    }
                    impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> core::fmt::Debug for #stage<'a, H, CHECKED> {
                        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                            match #name_decoder_ident::decode(self.buf, self.msg_offset) {
                                Ok(dec) => core::fmt::Debug::fmt(&dec, f),
                                Err(_) => f.debug_struct(#stage_name_lit)
                                    .field("msg_offset", &self.msg_offset)
                                    .field("offset", &self.offset)
                                    .field("buf_len", &self.buf.len())
                                    .finish(),
                            }
                        }
                    }
                });
            }
        }
    }

    // Associated constants live on the *defaulted* concrete impl so
    // `CarEncoder::TEMPLATE_ID` needs no turbofish. Instance methods go on
    // the generic `H` impl so HeaderAbsent and HeaderPresent share setters.
    let mut impl_consts = proc_macro2::TokenStream::new();
    let mut impl_contents = proc_macro2::TokenStream::new();
    // Phase transitions (`fixed()` / `raw_fixed()`) must stay on the
    // unfixed phase, unlike the individual setters, which are safe in either
    // phase. Splitting them is what lets a conversion setter (`*_from`) reach
    // a terminal method: it can run after `fixed()` has proven every required
    // field written, instead of being stranded on an encoder that can never
    // complete.
    let mut phase_contents = proc_macro2::TokenStream::new();
    // Individual setters for `raw_fixed()` writer (body-relative offsets).
    let mut raw_impl_contents = proc_macro2::TokenStream::new();
    // Root encoder always carries FieldsState so completion byte views (and
    // tails) stay locked until `fixed(&FixedFields)` writes required fields.
    let fields_phantom = quote::quote! { _fields: core::marker::PhantomData, };

    if is_fixed {
        impl_consts.extend(quote::quote! {
            pub const SCHEMA_ID: u16 = #schema_id_lit;
            pub const SCHEMA_VERSION: u16 = #schema_version_lit;
            pub const TEMPLATE_ID: u16 = #msg_id_lit;
            pub const BLOCK_LENGTH: usize = #block_length_lit;
            const _BLOCK_LEN: () = assert!(Self::BLOCK_LENGTH == #block_length_lit);
            /// Schema-declared message header size in bytes.
            pub const HEADER_LENGTH: usize = #header_size_lit;
            /// Stack-allocate with `let mut buf = [0u8; Msg::ENCODED_LENGTH];`
            /// Header-inclusive fixed length. Claim/app framing: payload starts
            /// at `frame[Self::ENCODED_LENGTH..]`.
            pub const ENCODED_LENGTH: usize = #encoded_length_lit;
            const _ENCODED_LEN: () = assert!(Self::ENCODED_LENGTH >= Self::BLOCK_LENGTH);
            /// Header-inclusive encoded length. Same as [`Self::ENCODED_LENGTH`];
            /// provided for API consistency with flat and complex message
            /// shapes so every encoder has a `compute_length_with_header` method.
            #[inline]
            pub const fn compute_length_with_header() -> usize {
                Self::ENCODED_LENGTH
            }
            pub const HEADER_TEMPLATE: [u8; #header_size_lit] = [#(#hdr_lits),*];
            const _HEADER_TEMPLATE_LEN: () =
                assert!(Self::HEADER_TEMPLATE.len() == #header_size_lit);
        });
        // Placement utils live only on EncoderMetadata via get_metadata().
    } else {
        let impl_consts_suffix = if is_capped {
            // When the theoretical max exceeds 64KB, emit no MAX_ENCODED_LENGTH:
            // the constant would be wrong. Callers use EncodedLength instead.
            quote::quote! {}
        } else {
            let max_doc = encoded_length::max_encoded_length_doc(msg);
            quote::quote! {
                #max_doc
                pub const MAX_ENCODED_LENGTH: usize = #max_encoded_capped_lit;
                const _MAX_ENCODED_LEN: () = assert!(Self::MAX_ENCODED_LENGTH >= Self::BLOCK_LENGTH);
            }
        };
        impl_consts.extend(quote::quote! {
            pub const SCHEMA_ID: u16 = #schema_id_lit;
            pub const SCHEMA_VERSION: u16 = #schema_version_lit;
            pub const TEMPLATE_ID: u16 = #msg_id_lit;
            pub const BLOCK_LENGTH: usize = #block_length_lit;
            const _BLOCK_LEN: () = assert!(Self::BLOCK_LENGTH == #block_length_lit);
            /// Schema-declared message header size in bytes.
            pub const HEADER_LENGTH: usize = #header_size_lit;
            #impl_consts_suffix
            pub const HEADER_TEMPLATE: [u8; #header_size_lit] = [#(#hdr_lits),*];
            const _HEADER_TEMPLATE_LEN: () =
                assert!(Self::HEADER_TEMPLATE.len() == #header_size_lit);
        });

        // compute_length(): factory for the staged length builder.
        if !encoded_len_gen.standalone.is_empty() {
            let el_ident = syn::Ident::new(&format!("{name}EncodedLength"), span);
            impl_consts.extend(quote::quote! {
                #[inline]
                pub const fn compute_length() -> #el_ident {
                    #el_ident::new()
                }
            });
        }
        // Placement utils live only on EncoderMetadata via get_metadata().
    }

    // ── Hot-path bounds check: one cmp, cold error construction ──
    // The error path is `#[cold] #[inline(never)]` so the hot path is a single
    // `cmp + ja` followed by the same body as the unchecked companion. The
    // compiler keeps the cold `Err` constructor out of the hot icache, and
    // a correctly-sized buffer leaves that branch not-taken on the success path.
    let needed_lit = syn::LitInt::new(&(header_size + block_length).to_string(), span);
    let msg_offset_short = super::region_exceeds_buffer(header_size + block_length, "msg_offset");
    let offset_short = super::region_exceeds_buffer(header_size + block_length, "offset");
    let cold_check = quote::quote! {
        /// Cold error constructor — never inlined into the hot path.
        #[cold]
        #[inline(never)]
        const fn buffer_too_short(buf: &[u8], offset: usize, needed: usize) -> sbe_rt::EncodeError {
            sbe_rt::EncodeError::BufferTooShort {
                field: "message header+body",
                needed,
                available: buf.len().saturating_sub(offset),
            }
        }
    };
    // Constructors + cold helper on the concrete (default-H) impl so
    // `CarEncoder::wrap_and_apply_header` needs no turbofish.
    impl_consts.extend(cold_check);

    // Three-tier constructors:
    //   try_*        safe, returns Result on short buffers
    //   bare name    safe, panics on short buffers (extent proved before
    //                unchecked field setters)
    //   *_unchecked  unsafe, caller proves HEADER + fixed body extent
    let wrap_fn = quote::quote! {
        /// Wrap a mutable buffer for encoding with one bounds/overflow check.
        /// Does **not** write the message header (`HeaderAbsent`).
        ///
        /// `msg_offset` is the **message start** (first byte of the SBE frame),
        /// not the body. sbe-tool Rust `wrap` takes the body offset instead.
        ///
        /// Prefer [`Self::wrap_and_apply_header`] when encoding a full frame.
        #[inline]
        pub const fn try_wrap(
            buf: &'a mut [u8],
            msg_offset: usize,
        ) -> Result<#name_encoder_ident<'a, sbe_rt::HeaderAbsent>, sbe_rt::EncodeError> {
            if #msg_offset_short {
                sbe_rt::cold();
                return Err(Self::buffer_too_short(buf, msg_offset, #needed_lit));
            }
            // SAFETY: extent check above proved header + fixed body fit, which is all
            // the checked tier relies on. `wrap_unchecked`'s stronger whole-frame and
            // exact-count contract is never relied on: `into_checked` returns the
            // checked tier at once, so every group and tail check stays.
            Ok(unsafe { Self::wrap_unchecked(buf, msg_offset) }.#into_checked())
        }

        /// Trusted body-only wrap. Proves header + fixed-body extent then
        /// constructs; **panics** if the buffer is too short. Field setters
        /// use unchecked writes justified by that proof.
        ///
        /// Prefer [`Self::try_wrap`] at untrusted boundaries.
        #[inline]
        pub fn wrap(
            buf: &'a mut [u8],
            msg_offset: usize,
        ) -> #name_encoder_ident<'a, sbe_rt::HeaderAbsent> {
            if #msg_offset_short {
                panic!("{}", Self::buffer_too_short(buf, msg_offset, #needed_lit));
            }
            // SAFETY: extent check above proved header + fixed body fit, which is all
            // the checked tier relies on. `wrap_unchecked`'s stronger whole-frame and
            // exact-count contract is never relied on: `into_checked` returns the
            // checked tier at once, so every group and tail check stays.
            unsafe { Self::wrap_unchecked(buf, msg_offset) }.#into_checked()
        }

        /// Zero-check body-only wrap — raw pointer ops, **UB** on OOB.
        /// Only for proven-tight hot loops where the panic machinery is
        /// measurable in the critical path. Fixed-stride groups skip their
        /// checks (`debug_assert!` only).
        ///
        /// # Safety
        /// `msg_offset + HEADER_LENGTH + BLOCK_LENGTH` must not overflow
        /// and must be ≤ `buf.len()` for the lifetime of the encoder. The
        /// buffer must hold the whole frame and every group must receive
        /// exactly its declared count of entries, at most its `numInGroup` `maxValue`.
        #[inline]
        pub const unsafe fn wrap_unchecked(
            buf: &'a mut [u8],
            msg_offset: usize,
        ) -> #name_encoder_ident<'a, sbe_rt::HeaderAbsent, sbe_rt::FieldsUnfixed, false> {
            let body_offset = msg_offset + #header_size_lit;
            #name_encoder_ident {
                buf,
                msg_offset,
                offset: body_offset + #block_length_lit,
                _header: core::marker::PhantomData,
                #fields_phantom
            }
        }
    };
    impl_consts.extend(wrap_fn);

    let wrap_apply_fn = quote::quote! {
        /// Wrap a mutable buffer, write the header, with one bounds/overflow check.
        /// `offset` is the **message start** (see [`Self::wrap`]).
        ///
        /// Optional-field nullification is **not** applied by default — call
        /// `apply_nulls()` if you want null sentinels.
        #[inline]
        pub const fn try_wrap_and_apply_header(
            buf: &'a mut [u8],
            offset: usize,
        ) -> Result<#name_encoder_ident<'a, sbe_rt::HeaderPresent>, sbe_rt::EncodeError> {
            if #offset_short {
                sbe_rt::cold();
                return Err(Self::buffer_too_short(buf, offset, #needed_lit));
            }
            // SAFETY: extent check above proved header + fixed body fit, which is all
            // the checked tier relies on. `wrap_and_apply_header_unchecked`'s stronger
            // whole-frame and exact-count contract is never relied on: `into_checked`
            // returns the checked tier at once, so every group and tail check stays.
            Ok(unsafe { Self::wrap_and_apply_header_unchecked(buf, offset) }.#into_checked())
        }

        /// Trusted full-frame wrap + header. Proves header + fixed-body extent
        /// then writes the header; **panics** if the buffer is too short.
        /// Field setters use unchecked writes justified by that proof.
        ///
        /// Prefer [`Self::try_wrap_and_apply_header`] at untrusted boundaries.
        /// Call [`Self::wrap_and_apply_header_unchecked`] only with a proven
        /// extent when even panic machinery must be avoided.
        #[inline]
        pub fn wrap_and_apply_header(
            buf: &'a mut [u8],
            offset: usize,
        ) -> #name_encoder_ident<'a, sbe_rt::HeaderPresent> {
            if #offset_short {
                panic!("{}", Self::buffer_too_short(buf, offset, #needed_lit));
            }
            // SAFETY: extent check above proved header + fixed body fit, which is all
            // the checked tier relies on. `wrap_and_apply_header_unchecked`'s stronger
            // whole-frame and exact-count contract is never relied on: `into_checked`
            // returns the checked tier at once, so every group and tail check stays.
            unsafe { Self::wrap_and_apply_header_unchecked(buf, offset) }.#into_checked()
        }

        /// Zero-check full-frame wrap + header — `copy_nonoverlapping`, **UB**
        /// on OOB. Only for proven-tight hot loops. Fixed-stride groups skip
        /// their checks (`debug_assert!` only).
        ///
        /// # Safety
        /// `offset + HEADER_LENGTH + BLOCK_LENGTH` must not overflow and must be
        /// ≤ `buf.len()` for the lifetime of the encoder. The buffer must hold
        /// the whole frame and every group must receive exactly its declared
        /// count of entries, at most its `numInGroup` `maxValue`.
        #[inline]
        pub const unsafe fn wrap_and_apply_header_unchecked(
            buf: &'a mut [u8],
            offset: usize,
        ) -> #name_encoder_ident<'a, sbe_rt::HeaderPresent, sbe_rt::FieldsUnfixed, false> {
            // SAFETY: caller guarantees offset + HEADER_LENGTH ≤ buf.len().
            unsafe {
                core::ptr::copy_nonoverlapping(
                    Self::HEADER_TEMPLATE.as_ptr(),
                    buf.as_mut_ptr().add(offset),
                    #header_size_lit,
                );
            }
            let body_offset = offset + #header_size_lit;
            #name_encoder_ident {
                buf,
                msg_offset: offset,
                offset: body_offset + #block_length_lit,
                _header: core::marker::PhantomData,
                #fields_phantom
            }
        }
    };
    impl_consts.extend(wrap_apply_fn);

    // Claim-compatible wrap: validates buffer is exactly ENCODED_LENGTH bytes.
    // For use with try_claim / pre-sized claim buffers where the buffer is pre-sized to the message.
    if is_fixed {
        impl_consts.extend(quote::quote! {
            /// Wrap a mutable buffer sized exactly to `ENCODED_LENGTH` bytes.
            /// For use with claim buffers (`try_claim`) where the caller has
            /// already allocated exactly the right size.
            #[inline]
            pub fn wrap_into_claim(
                buf: &'a mut [u8],
            ) -> Result<#name_encoder_ident<'a, sbe_rt::HeaderPresent>, sbe_rt::EncodeError> {
                if buf.len() != Self::ENCODED_LENGTH {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::ClaimLengthMismatch {
                        expected: Self::ENCODED_LENGTH,
                        actual: buf.len(),
                    });
                }
                Ok(Self::wrap_and_apply_header(buf, 0))
            }
        });
    }

    // Send helpers: claim → encode → check → commit, over `sbe_rt::Claim`.
    // `send` takes the encoder already wrapped on the claim and must return
    // the terminal stage, so only a finished frame can be committed; the
    // length and header checks live once, in `sbe_rt::send_frame`. A field
    // or first tail that owns `send` / `send_fixed` keeps its name and the
    // helper is omitted (`encoder_helper_ident`): the frame still goes out
    // through `send_frame`.
    let fixed_name = syn::Ident::new(&format!("{name}FixedFields"), span);
    if let Some(send_ident) = encoder_helper_ident("send", msg, conversions, domain_types) {
        let terminal = if is_fixed {
            quote::quote! { #name_encoder_ident<'b, sbe_rt::HeaderPresent, sbe_rt::FieldsFixed> }
        } else {
            let complete_ident = syn::Ident::new(&format!("{name}Complete"), span);
            quote::quote! { #complete_ident<'b> }
        };
        let send_doc = format!(
            "Encode one `{name}` frame into `claim` and commit it, through \
             [`sbe_rt::send_frame`]: `encode` gets the encoder wrapped on the \
             claim and returns the finished frame, which must fill the claim."
        );
        let send_doc = crate::codegen::runtime::doc_lines_tokens(&send_doc);
        impl_consts.extend(quote::quote! {
            #send_doc
            #[inline]
            pub fn #send_ident<C, W>(claim: C, encode: W) -> Result<(), sbe_rt::SendError<C::Error>>
            where
                C: sbe_rt::Claim,
                W: for<'b> FnOnce(#name_encoder_ident<'b>) -> Result<#terminal, sbe_rt::EncodeError>,
            {
                sbe_rt::send_frame(claim, &Self::HEADER_TEMPLATE, |buf| {
                    let enc = #name_encoder_ident::try_wrap_and_apply_header(buf, 0)?;
                    Ok(encode(enc)?.encoded_length_with_header())
                })
            }
        });
    }
    if is_fixed
        && let Some(send_fixed_ident) =
            encoder_helper_ident("send_fixed", msg, conversions, domain_types)
    {
        let send_fixed_doc = format!(
            "Encode `fixed` as one `{name}` frame into `claim`, exactly \
             `ENCODED_LENGTH` bytes, and commit it ([`sbe_rt::send_frame`])."
        );
        let send_fixed_doc = crate::codegen::runtime::doc_lines_tokens(&send_fixed_doc);
        impl_consts.extend(quote::quote! {
            #send_fixed_doc
            #[inline]
            pub fn #send_fixed_ident<C: sbe_rt::Claim>(
                claim: C,
                fixed: &#fixed_name,
            ) -> Result<(), sbe_rt::SendError<C::Error>> {
                sbe_rt::send_frame(claim, &Self::HEADER_TEMPLATE, |buf| {
                    // A fixed-only frame is always ENCODED_LENGTH bytes:
                    // write it only into a claim of that size, and let
                    // `send_frame` report any other as a length mismatch.
                    if buf.len() == Self::ENCODED_LENGTH {
                        let _ = #name_encoder_ident::try_wrap_and_apply_header(buf, 0)?.fixed(fixed);
                    }
                    Ok(Self::ENCODED_LENGTH)
                })
            }
        });
    }

    // Opt-in: write null sentinels for all optional fields. Call this after
    // wrap_and_apply_header if you want unset optional fields to carry their
    // schema-defined null value instead of whatever was in the buffer.
    // Not called by default (sbe-tool does not nullify on wrap).
    {
        let mut null_buf = String::new();
        let offset_base = format!("self.msg_offset + {header_size}");
        generate_nullification(
            &mut null_buf,
            &msg.fields,
            &offset_base,
            "self.buf",
            byte_order,
            elements,
        );
        if !null_buf.is_empty() {
            let null_ts: proc_macro2::TokenStream = null_buf
                .parse()
                .expect("generate_nullification produced invalid token stream");
            let apply_nulls_fn = quote::quote! {
                /// Write the schema-defined null sentinel into every optional field.
                ///
                /// Optional only — `wrap_and_apply_header` does not nullify by default
                /// (matching sbe-tool). Call this if you want unset optional fields to
                /// carry their null value rather than stale buffer contents.
                #[inline]
                pub fn apply_nulls(&mut self) -> &mut Self {
                    #null_ts
                    self
                }
            };
            impl_contents.extend(apply_nulls_fn);
        }
    }

    // Placement utils live only on EncoderMetadata via get_metadata(); see
    // ENCODER_RESERVED in conversion_helpers (inherent methods only).
    for f in &msg.fields {
        let f_name = to_snake_case(&f.name);
        // Offset of this field from the message header start (header + body offset).
        let body_offset = header_size + f.offset;
        let body_offset_lit = syn::LitInt::new(&body_offset.to_string(), span);
        // Absolute buffer index under the truthful coordinate system.
        let abs_offset = quote::quote! { self.msg_offset + #body_offset_lit };
        // RawFixedWriter holds a body-only slice with msg_offset = 0, so field
        // offsets are body-relative (schema field offset), not header-inclusive.
        let field_off_lit = syn::LitInt::new(&f.offset.to_string(), span);
        let raw_abs = quote::quote! { self.msg_offset + #field_off_lit };
        // In converter mode, raw setters are suffixed _wire when a domain
        // Raw setters become *_wire when a conversion is configured so the
        // converted setter takes the original name.
        let wire_name = field_has_conversion_free(f, conversions).then(|| format!("{f_name}_wire"));
        let method_name = wire_name.as_deref().unwrap_or(&f_name);
        let f_ident = resolve_field_ident(&f_name, &wire_name, ENCODER_RESERVED);

        // Field descriptions must attach to the setter method (impl_contents),
        // not the outer token stream, or they float free of the API.
        let field_doc = f.description.as_ref().map(|d| doc_attr_tokens(d));

        match &f.field_type {
            FieldType::Primitive(prim, length) => {
                if f.presence == Presence::Constant {
                    continue;
                }
                let prim_size = prim.size();
                let prim_size_lit = syn::LitInt::new(&prim_size.to_string(), span);
                let r_type: syn::Type = syn::parse_str(rust_type(*prim)).unwrap();
                if let Some(len) = length {
                    let len_lit = syn::LitInt::new(&len.to_string(), span);
                    if prim_size == 1 {
                        // [u8; N] / [i8; N] / char: no multi-byte endian swap; bulk
                        // copy via u8 view (i8 arrays cannot `copy_from_slice` into [u8]).
                        impl_contents.extend(quote::quote! {
                            #field_doc
                            #[inline]
                            pub fn #f_ident(&mut self, val: [#r_type; #len_lit]) -> &mut Self {
                                let offset = #abs_offset;
                                unsafe {
                                    let dst = self.buf.get_unchecked_mut(offset..offset + #len_lit);
                                    let src = core::slice::from_raw_parts(
                                        val.as_ptr() as *const u8,
                                        #len_lit,
                                    );
                                    dst.copy_from_slice(src);
                                }
                                self
                            }
                        });
                        raw_impl_contents.extend(quote::quote! {
                            #field_doc
                            #[inline]
                            pub fn #f_ident(&mut self, val: [#r_type; #len_lit]) -> &mut Self {
                                let offset = #raw_abs;
                                unsafe {
                                    let dst = self.buf.get_unchecked_mut(offset..offset + #len_lit);
                                    let src = core::slice::from_raw_parts(
                                        val.as_ptr() as *const u8,
                                        #len_lit,
                                    );
                                    dst.copy_from_slice(src);
                                }
                                self
                            }
                        });
                        if let Some(kind) =
                            fixed_array_text_kind(*prim, f.character_encoding.as_deref())
                        {
                            let str_ident = syn::Ident::new(&format!("{method_name}_str"), span);
                            let field_lit = syn::LitStr::new(&f.name, span);
                            let ascii = matches!(kind, FixedArrayTextKind::Ascii);
                            let str_fn = quote::quote! {
                                #[inline]
                                pub fn #str_ident(&mut self, src: &str) -> Result<&mut Self, sbe_rt::EncodeError> {
                                    Ok(self.#f_ident(sbe_rt::encode_fixed_text(#field_lit, src, #ascii)?))
                                }
                            };
                            impl_contents.extend(str_fn.clone());
                            raw_impl_contents.extend(str_fn);
                        }
                    } else {
                        impl_contents.extend(quote::quote! {
                            #field_doc
                            #[inline]
                            pub fn #f_ident(&mut self, val: [#r_type; #len_lit]) -> &mut Self {
                                let offset = #abs_offset;
                                let mut idx = 0usize;
                                while idx < #len_lit {
                                    unsafe {
                                        self.buf.get_unchecked_mut(offset + idx * #prim_size_lit..offset + (idx + 1) * #prim_size_lit)
                                            .copy_from_slice(&val[idx].#to_endian());
                                    }
                                    idx += 1;
                                }
                                self
                            }
                        });
                        raw_impl_contents.extend(quote::quote! {
                            #field_doc
                            #[inline]
                            pub fn #f_ident(&mut self, val: [#r_type; #len_lit]) -> &mut Self {
                                let offset = #raw_abs;
                                let mut idx = 0usize;
                                while idx < #len_lit {
                                    unsafe {
                                        self.buf.get_unchecked_mut(offset + idx * #prim_size_lit..offset + (idx + 1) * #prim_size_lit)
                                            .copy_from_slice(&val[idx].#to_endian());
                                    }
                                    idx += 1;
                                }
                                self
                            }
                        });
                    }
                    // Unrolled put_field(v0, v1, …) for small fixed arrays (Java putSomeNumbers).
                    if (2..=8).contains(len) {
                        let put_ident = syn::Ident::new(&format!("put_{method_name}"), span);
                        let params: Vec<syn::Ident> = (0..*len)
                            .map(|i| syn::Ident::new(&format!("v{i}"), span))
                            .collect();
                        impl_contents.extend(quote::quote! {
                            #[inline]
                            pub fn #put_ident(&mut self, #(#params: #r_type),*) -> &mut Self {
                                self.#f_ident([#(#params),*])
                            }
                        });
                        raw_impl_contents.extend(quote::quote! {
                            #[inline]
                            pub fn #put_ident(&mut self, #(#params: #r_type),*) -> &mut Self {
                                self.#f_ident([#(#params),*])
                            }
                        });
                    }
                } else if prim_size == 1 {
                    // Direct byte write for u8/i8/char: one instruction, not three.
                    impl_contents.extend(quote::quote! {
                        #field_doc
                        #[inline]
                        pub fn #f_ident(&mut self, val: #r_type) -> &mut Self {
                            *unsafe { self.buf.get_unchecked_mut(#abs_offset) } = val as u8;
                            self
                        }
                    });
                    raw_impl_contents.extend(quote::quote! {
                        #field_doc
                        #[inline]
                        pub fn #f_ident(&mut self, val: #r_type) -> &mut Self {
                            *unsafe { self.buf.get_unchecked_mut(#raw_abs) } = val as u8;
                            self
                        }
                    });
                } else {
                    impl_contents.extend(quote::quote! {
                        #field_doc
                        #[inline]
                        pub fn #f_ident(&mut self, val: #r_type) -> &mut Self {
                            let offset = #abs_offset;
                            // SAFETY: wrap/wrap_and_apply_header validates buf.len() >= msg_offset + HEADER + BLOCK,
                            // and field extent is within BLOCK_LENGTH by construction.
                            unsafe {
                                self.buf.get_unchecked_mut(offset..offset + #prim_size_lit)
                                    .copy_from_slice(&val.#to_endian());
                            }
                            self
                        }
                    });
                    raw_impl_contents.extend(quote::quote! {
                        #field_doc
                        #[inline]
                        pub fn #f_ident(&mut self, val: #r_type) -> &mut Self {
                            let offset = #raw_abs;
                            unsafe {
                                self.buf.get_unchecked_mut(offset..offset + #prim_size_lit)
                                    .copy_from_slice(&val.#to_endian());
                            }
                            self
                        }
                    });
                }
            }
            FieldType::Composite {
                name: comp_name,
                size: comp_size,
            } => {
                let target_type: syn::Type = syn::parse_str(&to_pascal_case(comp_name)).unwrap();
                let comp_size_lit = syn::LitInt::new(&comp_size.to_string(), span);
                impl_contents.extend(quote::quote! {
                    #field_doc
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target_type) -> &mut Self {
                        let offset = #abs_offset;
                        // SAFETY: wrap/wrap_and_apply_header validates
                        // buf.len() >= msg_offset + HEADER + BLOCK, and the
                        // composite extent is within BLOCK_LENGTH by
                        // construction (same argument as the primitive
                        // setters).
                        unsafe {
                            self.buf
                                .get_unchecked_mut(offset..offset + #comp_size_lit)
                                .copy_from_slice(&val.0);
                        }
                        self
                    }
                });
                raw_impl_contents.extend(quote::quote! {
                    #field_doc
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target_type) -> &mut Self {
                        let offset = #raw_abs;
                        // SAFETY: same wrap proof as the message setter; the
                        // raw offset only drops the header term.
                        unsafe {
                            self.buf
                                .get_unchecked_mut(offset..offset + #comp_size_lit)
                                .copy_from_slice(&val.0);
                        }
                        self
                    }
                });
            }
            FieldType::Enum {
                name: enum_name,
                encoding_type,
            } => {
                if f.presence == Presence::Constant {
                    continue;
                }
                let target_type: syn::Type = syn::parse_str(&to_pascal_case(enum_name)).unwrap();
                let r_type: syn::Type = syn::parse_str(rust_type(*encoding_type)).unwrap();
                let prim_size = encoding_type.size();
                let prim_size_lit = syn::LitInt::new(&prim_size.to_string(), span);
                impl_contents.extend(quote::quote! {
                    #field_doc
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target_type) -> &mut Self {
                        let offset = #abs_offset;
                        // SAFETY: wrap/wrap_and_apply_header validates
                        // buf.len() >= msg_offset + HEADER + BLOCK, and the
                        // enum extent is within BLOCK_LENGTH by construction
                        // (same argument as the primitive setters).
                        unsafe {
                            self.buf
                                .get_unchecked_mut(offset..offset + #prim_size_lit)
                                .copy_from_slice(&(val as #r_type).#to_endian());
                        }
                        self
                    }
                });
                raw_impl_contents.extend(quote::quote! {
                    #field_doc
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target_type) -> &mut Self {
                        let offset = #raw_abs;
                        // SAFETY: same wrap proof as the message setter; the
                        // raw offset only drops the header term.
                        unsafe {
                            self.buf
                                .get_unchecked_mut(offset..offset + #prim_size_lit)
                                .copy_from_slice(&(val as #r_type).#to_endian());
                        }
                        self
                    }
                });
                // Boolean fields get an additional setter that accepts bool directly
                if crate::structured_ir::is_bool_enum(elements, enum_name) {
                    let f_name_bool = syn::Ident::new(&format!("{}_bool", f_name), span);
                    let bool_setter = quote::quote! {
                        #[inline]
                        pub fn #f_name_bool(&mut self, val: bool) -> &mut Self {
                            self.#f_ident(#target_type::from(val))
                        }
                    };
                    impl_contents.extend(bool_setter.clone());
                    raw_impl_contents.extend(bool_setter);
                }
            }
            FieldType::Set {
                name: set_name,
                encoding_type,
            } => {
                let target_type: syn::Type = syn::parse_str(&to_pascal_case(set_name)).unwrap();
                let prim_size = encoding_type.size();
                let prim_size_lit = syn::LitInt::new(&prim_size.to_string(), span);
                impl_contents.extend(quote::quote! {
                    #field_doc
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target_type) -> &mut Self {
                        let offset = #abs_offset;
                        // SAFETY: wrap/wrap_and_apply_header validates
                        // buf.len() >= msg_offset + HEADER + BLOCK, and the
                        // set extent is within BLOCK_LENGTH by construction
                        // (same argument as the primitive setters).
                        unsafe {
                            self.buf
                                .get_unchecked_mut(offset..offset + #prim_size_lit)
                                .copy_from_slice(&val.0.#to_endian());
                        }
                        self
                    }
                });
                raw_impl_contents.extend(quote::quote! {
                    #field_doc
                    #[inline]
                    pub fn #f_ident(&mut self, val: #target_type) -> &mut Self {
                        let offset = #raw_abs;
                        // SAFETY: same wrap proof as the message setter; the
                        // raw offset only drops the header term.
                        unsafe {
                            self.buf
                                .get_unchecked_mut(offset..offset + #prim_size_lit)
                                .copy_from_slice(&val.0.#to_endian());
                        }
                        self
                    }
                });
            }
        }
        // Field id / offset / length / MetaAttribute (also on encoder, Java parity).
        // Field NULL/MIN/MAX consts on the concrete impl, for turbofish-free access.
        if enable_meta_attributes {
            impl_consts.extend(emit_field_consts(f));
        }
    }

    // No partial as_bytes on incomplete stages: complete-message byte/length
    // views exist only on the terminal complete stage.

    // Encoded-length support: strategy-classified (computed above).
    // Length helpers are associated functions, kept on the concrete impl for
    // turbofish-free `CarEncoder::compute_encoded_length_with_message_header(...)`.
    impl_consts.extend(encoded_len_gen.encoder_impl.clone());

    // A complete, owned, latest-version snapshot of every required fixed
    // field. Optional fields are `Option<T>`; constants are excluded.
    // No `Default`: every required field must be explicitly initialised.
    {
        let fixed_name = syn::Ident::new(&format!("{name}FixedFields"), span);
        let mut fixed_fields_ts = proc_macro2::TokenStream::new();
        for f in &msg.fields {
            if f.presence == crate::Presence::Constant {
                continue;
            }
            let fname_snake = to_snake_case(&f.name);
            let f_ident = syn::Ident::new(&fname_snake, span);
            if let Some(ref desc) = f.description {
                fixed_fields_ts.extend(doc_attr_tokens(desc));
            }
            let is_optional = f.presence == crate::Presence::Optional;
            if is_optional {
                let ty = field_type_ident(&f.field_type, span);
                fixed_fields_ts.extend(quote::quote! {
                    pub #f_ident: Option<#ty>,
                });
            } else {
                let ty = field_type_ident(&f.field_type, span);
                fixed_fields_ts.extend(quote::quote! {
                    pub #f_ident: #ty,
                });
            }
        }
        ts.extend(quote::quote! {
            /// Complete set of latest-version fixed fields for this message.
            /// Required fields (including `sinceVersion` fields) are concrete
            /// values; only presence-optional fields are `Option<T>`. Constants
            /// are excluded.
            ///
            /// This struct is **intentionally exhaustive** (not
            /// `#[non_exhaustive]`): when the schema adds a fixed field, every
            /// `fixed(&…)` call site must be updated. That is a feature — schema
            /// changes surface as compile errors rather than silent defaults.
            #[derive(Debug, Clone)]
            pub struct #fixed_name {
                #fixed_fields_ts
            }
        });
    }

    {
        let fixed_name = syn::Ident::new(&format!("{name}FixedFields"), span);
        // Build the write block: for each non-constant field, write from the struct.
        // Use _wire suffixed setters for converter-enabled composite fields.
        let mut write_stmts = proc_macro2::TokenStream::new();
        let buf_expr: syn::Expr = syn::parse_quote!(self.buf);
        for f in &msg.fields {
            if f.presence == crate::Presence::Constant {
                continue;
            }
            let fname_snake = to_snake_case(&f.name);
            // The same resolution the setter's own emission uses: a `*_wire`
            // name is never renamed against the reserved list.
            let wire_name =
                field_has_conversion_free(f, conversions).then(|| format!("{fname_snake}_wire"));
            let setter_ident = resolve_field_ident(&fname_snake, &wire_name, ENCODER_RESERVED);
            let field_ident = syn::Ident::new(&fname_snake, span);
            if f.presence == crate::Presence::Optional {
                // Some → write value; None → write exact schema null image so
                // dirty buffers cannot leak prior optional values.
                let body_off = header_size + f.offset;
                let body_off_lit = syn::LitInt::new(&body_off.to_string(), span);
                let abs_off = quote::quote! { self.msg_offset + #body_off_lit };
                let null_write = match null_image_stmts_for_field(
                    f, abs_off, &buf_expr, byte_order, elements,
                ) {
                    Ok(Some(ts)) => ts,
                    Ok(None) => {
                        // Optional field without a wire image: treat as zero fill
                        // of the declared field size (defensive; should not happen
                        // for resolved optionals).
                        let sz = f.field_type.size();
                        let sz_lit = syn::LitInt::new(&sz.to_string(), span);
                        quote::quote! {
                            {
                                let offset = self.msg_offset + #body_off_lit;
                                self.buf[offset..offset + #sz_lit].fill(0);
                            }
                        }
                    }
                    Err(reason) => {
                        // Surface as a compile_error! so the consumer build fails
                        // with a typed diagnostic rather than panicking the generator.
                        let msg_lit = syn::LitStr::new(
                            &format!(
                                "cannot derive null image for optional field '{}' on message '{}': {reason}",
                                f.name, msg.name
                            ),
                            span,
                        );
                        quote::quote! { compile_error!(#msg_lit); }
                    }
                };
                write_stmts.extend(quote::quote! {
                    if let Some(ref v) = fixed.#field_ident {
                        self.#setter_ident(*v);
                    } else {
                        #null_write
                    }
                });
            } else {
                write_stmts.extend(quote::quote! {
                    self.#setter_ident(fixed.#field_ident);
                });
            }
        }
        // `format!`, not `///`: a doc comment inside `quote!` is already a
        // string literal when interpolation runs, so `#fixed_name` in one would
        // reach the generated docs verbatim.
        let fixed_doc = format!(
            "Set all fixed fields at once from a [`{fixed_name}`] value.\n\n\
             Required fields are always written; optional fields write the \
             schema null wire image when `None` (including nested optional \
             composite members). Returns the encoder ready for ordered tail methods."
        );
        let fixed_doc_tokens = crate::codegen::runtime::doc_lines_tokens(&fixed_doc);
        let self_mut = super::runtime::mut_if(!write_stmts.is_empty());
        phase_contents.extend(quote::quote! {
            #fixed_doc_tokens
            // `inline(always)`, not `inline`: T-13 added a null-image `else`
            // arm per optional field, which pushed this body past LLVM's
            // inline threshold and got the hint declined, which cost more
            // than the baseline. The checkable figure is
            // `ergo_historic/null_option/encode_fixed` in
            // `sbe/benchmarks/ergo-historic-baseline.env` (2.33 ns); the
            // gate is `just bench-historic`. Re-run it before weakening
            // this.
            #[inline(always)]
            #[must_use]
            pub fn fixed(#self_mut self, fixed: &#fixed_name) -> #name_encoder_ident<'a, H, sbe_rt::FieldsFixed, CHECKED> {
                #write_stmts
                #name_encoder_ident {
                    buf: self.buf,
                    msg_offset: self.msg_offset,
                    offset: self.offset,
                    _header: core::marker::PhantomData,
                    _fields: core::marker::PhantomData,
                }
            }
        });
    }

    {
        let raw_name = syn::Ident::new(&format!("{name}RawFixedWriter"), span);
        let fixed_name = syn::Ident::new(&format!("{name}FixedFields"), span);
        let raw_struct_doc = format!(
            "Raw fixed-field writer. Individual field setters are available \
             only on this writer. When done, embed the fields in a \
             [`{fixed_name}`] and call the encoder's `fixed()`."
        );
        let raw_struct_doc_tokens = crate::codegen::runtime::doc_lines_tokens(&raw_struct_doc);
        let raw_fixed_doc = format!(
            "Return a dedicated raw fixed-field writer. All individual field \
             setters are available on the writer. To advance to tail stages, \
             collect the values into a [`{fixed_name}`] and call `fixed()`."
        );
        let raw_fixed_doc_tokens = crate::codegen::runtime::doc_lines_tokens(&raw_fixed_doc);
        ts.extend(quote::quote! {
            #raw_struct_doc_tokens
            #[must_use = "raw fixed writer must be embedded in FixedFields"]
            pub struct #raw_name<'a> {
                buf: &'a mut [u8],
                msg_offset: usize,
                offset: usize,
            }

            impl<'a> #raw_name<'a> {
                #raw_impl_contents
            }
        });
        phase_contents.extend(quote::quote! {
            #raw_fixed_doc_tokens
            #[inline]
            #[must_use]
            pub fn raw_fixed(self) -> #raw_name<'a> {
                let body_start = self.msg_offset + #header_size_lit;
                #raw_name {
                    buf: &mut self.buf[body_start..],
                    msg_offset: 0,
                    offset: self.offset - body_start,
                }
            }
        });
    }

    // Concrete (default H, default F=Unfixed) for associated constants + constructors.
    ts.extend(quote::quote! {
        impl<'a> #name_encoder_ident<'a> {
            #impl_consts
        }
    });
    // Unfixed phase: setters plus the phase transitions, in one concrete
    // impl. These are benchmarked hot paths (`encode_scalar_body_only`,
    // `optional_enum_nullify`), and a generic `impl<H, F>` makes both slower
    // than sbe-tool. Keep this block concrete and unsplit.
    ts.extend(quote::quote! {
        impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #name_encoder_ident<'a, H, sbe_rt::FieldsUnfixed, CHECKED> {
            #impl_contents
            #phase_contents
        }
    });
    // The unchecked tier is entered only through the `unsafe` `wrap_*_unchecked`
    // constructors; this private conversion is the one way back to the checked
    // tier, so no safe path can produce an unchecked encoder.
    ts.extend(quote::quote! {
        impl<'a, H: sbe_rt::HeaderState> #name_encoder_ident<'a, H, sbe_rt::FieldsUnfixed, false> {
            #[inline]
            const fn #into_checked(self) -> #name_encoder_ident<'a, H, sbe_rt::FieldsUnfixed, true> {
                #name_encoder_ident {
                    buf: self.buf,
                    msg_offset: self.msg_offset,
                    offset: self.offset,
                    _header: core::marker::PhantomData,
                    _fields: core::marker::PhantomData,
                }
            }
        }
    });
    // Fixed phase: the same individual setters again, so a conversion setter
    // (`*_from`) can run after `fixed()` and still reach a terminal method;
    // `fixed()` takes wire values, so a domain-typed field has no other route
    // to completion. Phase transitions are deliberately absent: `fixed()`
    // stays one-way, so terminal methods remain locked until every required
    // field is written.
    ts.extend(quote::quote! {
        impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #name_encoder_ident<'a, H, sbe_rt::FieldsFixed, CHECKED> {
            #impl_contents
        }
    });

    // ── Metadata facet ──────────────────────────────────────────────────
    let enc_metadata_ident = syn::Ident::new(&format!("{}EncoderMetadata", name), span);
    // Complete-sounding `as_bytes_with_header` only when there are no tails;
    // otherwise this stage is fixed-block only and must not look like a frame.
    let meta_bytes = if msg.is_fixed() {
        // Complete-sounding byte views live on the FieldsFixed encoder, not
        // on unfixed metadata: wrap + get_metadata().as_bytes_with_header()
        // must not publish an unwritten body.
        quote::quote! {}
    } else {
        quote::quote! {
            /// Fixed-block body bytes only (groups/var-data not yet written).
            /// For a complete frame use the terminal stage's
            /// `as_bytes_with_header`.
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub fn as_fixed_body_bytes(&self) -> &[u8] {
                &self.encoder_buf[self.encoder_msg_offset + #header_size_lit..self.encoder_offset]
            }
            /// Header + fixed block only — **not** a complete SBE message when
            /// groups or var-data remain. Prefer the complete stage's
            /// `as_bytes_with_header`.
            #[must_use = "discarding this value is almost always a mistake"]
            #[inline]
            pub fn as_fixed_region_with_header(&self) -> &[u8] {
                &self.encoder_buf[self.encoder_msg_offset..self.encoder_offset]
            }
        }
    };
    if msg.is_fixed() {
        ts.extend(quote::quote! {
            /// Buffer-placement metadata. Holds a reference to the parent encoder
            /// — zero-copy. Utility methods live here so no schema field can
            /// collide with them.
            #[derive(Clone, Copy)]
            pub struct #enc_metadata_ident<'m, H: sbe_rt::HeaderState = sbe_rt::HeaderPresent, F: sbe_rt::FieldsState = sbe_rt::FieldsUnfixed> {
                encoder_msg_offset: usize,
                encoder_offset: usize,
                encoder_buf: &'m [u8],
                _h: core::marker::PhantomData<H>,
                _f: core::marker::PhantomData<F>,
            }

            impl<'m, H: sbe_rt::HeaderState, F: sbe_rt::FieldsState> #enc_metadata_ident<'m, H, F> {
                /// Absolute offset of this message within the original buffer
                /// (the `msg_offset` argument passed to `wrap`).
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn message_offset(&self) -> usize {
                    self.encoder_msg_offset
                }
                /// Absolute current write cursor within the original buffer.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn limit(&self) -> usize {
                    self.encoder_offset
                }
                /// The complete original buffer this encoder wraps.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn buffer(&self) -> &[u8] {
                    self.encoder_buf
                }
            }

            impl<'m, H: sbe_rt::HeaderState> #enc_metadata_ident<'m, H, sbe_rt::FieldsFixed> {
                /// Message body bytes (header exclusive). Only after `fixed()`.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub fn as_body_bytes(&self) -> &[u8] {
                    &self.encoder_buf[self.encoder_msg_offset + #header_size_lit..self.encoder_offset]
                }
                /// Header-inclusive frame bytes. Only after `fixed()`.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub fn as_bytes_with_header(&self) -> &[u8] {
                    &self.encoder_buf[self.encoder_msg_offset..self.encoder_offset]
                }
            }
        });
        ts.extend(quote::quote! {
            impl<'a, H: sbe_rt::HeaderState, F: sbe_rt::FieldsState, const CHECKED: bool> #name_encoder_ident<'a, H, F, CHECKED> {
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn get_metadata(&self) -> #enc_metadata_ident<'_, H, F> {
                    #enc_metadata_ident {
                        encoder_msg_offset: self.msg_offset,
                        encoder_offset: self.offset,
                        encoder_buf: self.buf,
                        _h: core::marker::PhantomData,
                        _f: core::marker::PhantomData,
                    }
                }
            }
        });
    } else {
        ts.extend(quote::quote! {
            /// Buffer-placement metadata. Holds a reference to the parent encoder
            /// — zero-copy. Utility methods live here so no schema field can
            /// collide with them.
            #[derive(Clone, Copy)]
            pub struct #enc_metadata_ident<'m, H: sbe_rt::HeaderState = sbe_rt::HeaderPresent> {
                encoder_msg_offset: usize,
                encoder_offset: usize,
                encoder_buf: &'m [u8],
                _h: core::marker::PhantomData<H>,
            }

            impl<'m, H: sbe_rt::HeaderState> #enc_metadata_ident<'m, H> {
                #meta_bytes
                /// Absolute offset of this message within the original buffer
                /// (the `msg_offset` argument passed to `wrap`).
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn message_offset(&self) -> usize {
                    self.encoder_msg_offset
                }
                /// Absolute current write cursor within the original buffer.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn limit(&self) -> usize {
                    self.encoder_offset
                }
                /// The complete original buffer this encoder wraps.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn buffer(&self) -> &[u8] {
                    self.encoder_buf
                }
            }
        });
        ts.extend(quote::quote! {
            impl<'a, H: sbe_rt::HeaderState, F: sbe_rt::FieldsState, const CHECKED: bool> #name_encoder_ident<'a, H, F, CHECKED> {
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn get_metadata(&self) -> #enc_metadata_ident<'_, H> {
                    #enc_metadata_ident {
                        encoder_msg_offset: self.msg_offset,
                        encoder_offset: self.offset,
                        encoder_buf: self.buf,
                        _h: core::marker::PhantomData,
                    }
                }
            }
        });
    }

    if total_tail > 0 {
        let mut tail_idx = 0;
        // The first tail's `_from` shares its stage with the field setters: a
        // field that owns the name keeps it and the method is left out.
        let tail_from_ident = |snake: &str, idx: usize| {
            if idx == 0 {
                tail_accessor_ident(snake, "from", &first_stage_names)
            } else {
                Some(syn::Ident::new(&format!("{snake}_from"), span))
            }
        };

        for g in &msg.groups {
            let current_stage = &stage_idents[tail_idx];
            let next_stage = &stage_idents[tail_idx + 1];

            let g_snake = syn::Ident::new(&to_snake_case(&g.name), span);
            let raw_enc_name = to_pascal_case(&g.name);
            let scoped_enc = if multi_message {
                format!("{}{}", name, raw_enc_name)
            } else {
                raw_enc_name
            };
            let g_pascal_enc = syn::Ident::new(&format!("{scoped_enc}Encoder"), span);
            let (_dim_name, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
            let (num_offset, num_size, num_prim) = get_dim_num_layout(elements, &g.dimension_type);
            let dim_size_lit = syn::LitInt::new(&dim_size.to_string(), span);
            let num_offset_lit = syn::LitInt::new(&num_offset.to_string(), span);
            let num_size_lit = syn::LitInt::new(&num_size.to_string(), span);
            let count_ty: syn::Type = syn::parse_str(rust_type(num_prim)).unwrap();
            let count_max =
                super::group_encoder::count_max_tokens(elements, &g.dimension_type, &count_ty);
            // The unchecked tier trusts a fixed-size group's count, as it trusts its extent.
            let count_max_check = super::group_encoder::count_max_check(
                elements,
                &g.dimension_type,
                g.has_fixed_stride(),
            );
            // A fixed-stride group's whole extent is known from its count: check it
            // once, before anything is written, then hand the group exactly that region.
            // Only a fixed-stride group has an unchecked tier; a group whose entries
            // carry tails stays checked even on an encoder from `wrap_*_unchecked`.
            let extent_count = super::group_encoder::extent_count(g);
            let count_mismatch = quote::quote! {
                if written != count {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::GroupCountMismatch {
                        declared: sbe_rt::group_diag_count(count as u64)?,
                        actual: sbe_rt::group_diag_count(written as u64)?,
                    });
                }
            };
            let (extent_check, attach_known, count_check, group_ty) = if g.has_fixed_stride() {
                (
                    quote::quote! {
                        let __end = if CHECKED {
                            sbe_rt::group_extent(
                                self.buf.len(),
                                self.offset + #dim_size_lit,
                                #extent_count,
                                #g_pascal_enc::ENTRY_BLOCK_LENGTH,
                            )?
                        } else {
                            sbe_rt::group_extent_trusted(
                                self.buf.len(),
                                self.offset + #dim_size_lit,
                                count as usize,
                                #g_pascal_enc::ENTRY_BLOCK_LENGTH,
                            )
                        };
                    },
                    quote::quote! {
                        #g_pascal_enc::attach_to(&mut *self.buf, self.offset + #dim_size_lit, __end, count)
                    },
                    quote::quote! {
                        if CHECKED {
                            #count_mismatch
                        } else {
                            debug_assert_eq!(
                                written, count,
                                "unchecked group: fewer entries added than declared"
                            );
                        }
                    },
                    quote::quote! { #g_pascal_enc<'b, sbe_rt::Attached, CHECKED> },
                )
            } else {
                (
                    quote::quote! {},
                    quote::quote! {
                        #g_pascal_enc::attach(&mut *self.buf, self.offset + #dim_size_lit, count)
                    },
                    count_mismatch,
                    quote::quote! { #g_pascal_enc<'b> },
                )
            };

            let g_snake_unknown =
                syn::Ident::new(&format!("{}_unknown_size", to_snake_case(&g.name)), span);
            // `format!`, not `///`: `#g_snake` inside a `quote!` doc comment
            // would be emitted verbatim instead of the sibling method's name.
            let unknown_count_doc = format!(
                "Encode this group without knowing the count up front.\n\n\
                 The dimension header is written with a zero placeholder; after \
                 the closure returns, the actual entry count is back-patched \
                 into the header. An entry past the `numInGroup` maximum \
                 (its declared `maxValue`, else its type's maximum) is \
                 `GroupFull`.\n\n\
                 Prefer [`Self::{g_snake}`] when the count is known at compile \
                 time or from a small input."
            );
            let unknown_count_doc_tokens =
                crate::codegen::runtime::doc_lines_tokens(&unknown_count_doc);

            // Root stage (first group) only available after fixed(&FixedFields).
            let root_impl_header = if tail_idx == 0 {
                quote::quote! {
                    impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #current_stage<'a, H, sbe_rt::FieldsFixed, CHECKED>
                }
            } else {
                quote::quote! {
                    impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #current_stage<'a, H, CHECKED>
                }
            };
            let g_from = if tail_from_ident(&to_snake_case(&g.name), tail_idx).is_some() {
                super::group_encoder::group_from_method(&super::group_encoder::GroupFromSpec {
                    snake: to_snake_case(&g.name),
                    scoped: scoped_enc.clone(),
                    count_max: count_max.clone(),
                    next_stage: quote::quote! { #next_stage<'a, H, CHECKED> },
                    fixed: g.has_fixed_stride(),
                })
            } else {
                proc_macro2::TokenStream::new()
            };
            ts.extend(quote::quote! {
                #root_impl_header {
                    #g_from

                    /// Encode this group with a known count up front.
                    /// Closures return [`sbe_rt::GroupResult`]
                    /// (`Result<(), EncodeError>`); `?` works — there is no
                    /// separate `try_*` method name.
                    #[inline]
                    #[must_use]
                    pub fn #g_snake<F>(
                        self,
                        count: #count_ty,
                        f: F,
                    ) -> Result<#next_stage<'a, H, CHECKED>, sbe_rt::EncodeError>
                    where
                        // `for<'b>`: two encodes in flight cannot trade groups.
                        F: for<'b> FnOnce(&mut #group_ty) -> sbe_rt::GroupResult,
                    {
                        if self.offset + #dim_size_lit > self.buf.len() {
                            sbe_rt::cold();
                            return Err(sbe_rt::EncodeError::BufferTooShort {
                                field: stringify!(#g_snake),
                                needed: #dim_size_lit,
                                available: self.buf.len().saturating_sub(self.offset),
                            }
                            .into());
                        }
                        #count_max_check
                        #extent_check
                        self.buf[self.offset..self.offset + #dim_size_lit]
                            .copy_from_slice(&#g_pascal_enc::GROUP_DIM_TEMPLATE);
                        self.buf
                            [self.offset + #num_offset_lit..self.offset + #num_offset_lit + #num_size_lit]
                            .copy_from_slice(&count.#to_endian());
                        let offset = {
                            let mut group = #attach_known;
                            f(&mut group)?;
                            let written = group.written();
                            #count_check
                            group.cursor()
                        };
                        Ok(#next_stage {
                            buf: self.buf,
                            msg_offset: self.msg_offset,
                            offset,
                            _header: core::marker::PhantomData,
                        })
                    }

                    #unknown_count_doc_tokens
                    #[inline]
                    #[must_use]
                    pub fn #g_snake_unknown<F>(
                        self,
                        f: F,
                    ) -> Result<#next_stage<'a, H, CHECKED>, sbe_rt::EncodeError>
                    where
                        // `for<'b>`: two encodes in flight cannot trade groups.
                        // Always the checked group: its region is only the buffer tail.
                        F: for<'b> FnOnce(&mut #g_pascal_enc<'b>) -> sbe_rt::GroupResult,
                    {
                        if self.offset + #dim_size_lit > self.buf.len() {
                            sbe_rt::cold();
                            return Err(sbe_rt::EncodeError::BufferTooShort {
                                field: stringify!(#g_snake),
                                needed: #dim_size_lit,
                                available: self.buf.len().saturating_sub(self.offset),
                            }
                            .into());
                        }
                        self.buf[self.offset..self.offset + #dim_size_lit]
                            .copy_from_slice(&#g_pascal_enc::GROUP_DIM_TEMPLATE);
                        let count_offset = self.offset + #num_offset_lit;
                        self.buf[count_offset..count_offset + #num_size_lit].fill(0);
                        // The most entries the group may hold: `add` is GroupFull past it.
                        // Run in a block so group's reborrow of self.buf ends
                        // before we back-patch the count.
                        let (offset, actual) = {
                            let mut group = #g_pascal_enc::attach(
                                &mut *self.buf, self.offset + #dim_size_lit, #count_max,
                            );
                            f(&mut group)?;
                            (group.cursor(), group.written())
                        };
                        // Back-patch the actual count.
                        self.buf[count_offset..count_offset + #num_size_lit]
                            .copy_from_slice(&actual.#to_endian());
                        Ok(#next_stage {
                            buf: self.buf,
                            msg_offset: self.msg_offset,
                            offset,
                            _header: core::marker::PhantomData,
                        })
                    }
                }
            });
            tail_idx += 1;
        }

        // VarData methods
        for vd in &msg.var_data {
            let current_stage = &stage_idents[tail_idx];
            let next_stage = &stage_idents[tail_idx + 1];

            let vd_snake = syn::Ident::new(&to_snake_case(&vd.name), span);
            let vd_snake_unchecked =
                syn::Ident::new(&format!("{}_unchecked", to_snake_case(&vd.name)), span);
            let vd_snake_with = syn::Ident::new(&format!("{}_with", to_snake_case(&vd.name)), span);
            // A US-ASCII field's bytes are tested once written, whatever the source was; the
            // unchecked tier trusts the source.
            let from_ascii_check = if matches!(
                super::runtime::text_encoding_kind(vd.character_encoding.as_deref()),
                Some(super::runtime::TextEncoding::Ascii)
            ) {
                let field_lit = syn::LitStr::new(&vd.name, span);
                quote::quote! {
                    if CHECKED && !dst.is_ascii() {
                        sbe_rt::cold();
                        return Err(sbe_rt::EncodeError::InvalidAscii { field: #field_lit });
                    }
                }
            } else {
                proc_macro2::TokenStream::new()
            };
            let vd_from_method = match tail_from_ident(&to_snake_case(&vd.name), tail_idx) {
                Some(vd_snake_from) => quote::quote! {
                    /// Encode this var-data field from any [`sbe_rt::VarData`]
                    /// source: `&[u8]`, `&str`, [`sbe_rt::Lazy`] or a generated
                    /// message holder. The source states its length first, then
                    /// fills exactly that region of the frame. The length prefix
                    /// maximum and `maxValue` are checked before a byte is written;
                    /// a US-ASCII field's bytes are checked once written (on the
                    /// checked tier only).
                    #[inline]
                    #[must_use]
                    pub fn #vd_snake_from<V: sbe_rt::VarData>(
                        self,
                        src: V,
                    ) -> Result<#next_stage<'a, H, CHECKED>, sbe_rt::EncodeError> {
                        let exact_len = src.len();
                        self.#vd_snake_with(exact_len, |dst| {
                            src.write(dst)?;
                            #from_ascii_check
                            Ok(())
                        })
                    }
                },
                None => proc_macro2::TokenStream::new(),
            };
            let taken = owner_accessor_names(
                &msg.fields,
                conversions,
                domain_types,
                &[],
                core::iter::empty(),
            );
            let str_setter = vardata_encode_str_setter(
                &vd_snake,
                &vd.name,
                vd.character_encoding.as_deref(),
                &quote::quote! { #next_stage<'a, H, CHECKED> },
                &taken,
            );
            let (_, prefix_size, _, len_type) = get_vardata_info(elements, &vd.type_name);
            let prefix_size_lit = syn::LitInt::new(&prefix_size.to_string(), span);
            let len_rust_type: syn::Type = syn::parse_str(rust_type(len_type)).unwrap();

            // The schema maximum, which the `_unchecked` setter skips.
            let mut max_check = proc_macro2::TokenStream::new();
            let mut with_checked_body = proc_macro2::TokenStream::new();
            if let Some(max) = vd.max_length {
                let max_lit = syn::LitInt::new(&max.to_string(), span);
                let vd_name_str = &vd.name;
                max_check.extend(quote::quote! {
                    if data.len() > #max_lit {
                        sbe_rt::cold();
                        return Err(sbe_rt::EncodeError::VarDataTooLong {
                            field: #vd_name_str,
                            max_length: #max_lit,
                            actual: data.len(),
                        });
                    }
                });
                with_checked_body.extend(quote::quote! {
                    if exact_len > #max_lit {
                        sbe_rt::cold();
                        return Err(sbe_rt::EncodeError::VarDataTooLong {
                            field: #vd_name_str,
                            max_length: #max_lit,
                            actual: exact_len,
                        }.into());
                    }
                });
            }

            let vd_impl_header = if tail_idx == 0 {
                quote::quote! {
                    impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #current_stage<'a, H, sbe_rt::FieldsFixed, CHECKED>
                }
            } else {
                quote::quote! {
                    impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #current_stage<'a, H, CHECKED>
                }
            };
            ts.extend(quote::quote! {
                #vd_impl_header {
                    #[inline]
                    #[must_use]
                    pub fn #vd_snake(
                        self,
                        data: &[u8],
                    ) -> Result<#next_stage<'a, H, CHECKED>, sbe_rt::EncodeError> {
                        #max_check
                        self.#vd_snake_unchecked(data)
                    }

                    #[inline]
                    #[must_use]
                    pub fn #vd_snake_unchecked(
                        self,
                        data: &[u8],
                    ) -> Result<#next_stage<'a, H, CHECKED>, sbe_rt::EncodeError> {
                        let needed = #prefix_size_lit + data.len();
                        if self.offset + needed > self.buf.len() {
                            sbe_rt::cold();
                            return Err(sbe_rt::EncodeError::BufferTooShort {
                                field: stringify!(#vd_snake),
                                needed,
                                available: self.buf.len().saturating_sub(self.offset),
                            });
                        }
                        let wire_length = <#len_rust_type>::try_from(data.len()).map_err(|_| {
                            sbe_rt::EncodeError::VarDataTooLong {
                                field: stringify!(#vd_snake),
                                max_length: <#len_rust_type>::MAX as usize,
                                actual: data.len(),
                            }
                        })?;
                        let len_bytes = wire_length.#to_endian();
                        self.buf[self.offset..self.offset + #prefix_size_lit]
                            .copy_from_slice(&len_bytes);
                        let start = self.offset + #prefix_size_lit;
                        sbe_rt::copy_payload(&mut self.buf[start..start + data.len()], data);
                        Ok(#next_stage {
                            buf: self.buf,
                            msg_offset: self.msg_offset,
                            offset: start + data.len(),
                            _header: core::marker::PhantomData,
                        })
                    }

                    /// Lend exactly `exact_len` bytes of the var-data region
                    /// to a closure for nested-message encoding. Zero-copy:
                    /// the closure writes directly into the outer buffer.
                    ///
                    /// Canonical nested-SBE pattern (AppMessage → L2Book):
                    /// ```text
                    /// let inner_len = InnerEncoder::compute_length_with_header(...);
                    /// after.payload_with(inner_len, |payload| {
                    ///     let len = InnerEncoder::wrap_and_apply_header(payload, 0)?
                    ///         .field(value)
                    ///         // continue the single encoder chain through all tail stages
                    ///         .encoded_length_with_header();
                    ///     debug_assert_eq!(len, inner_len);
                    ///     Ok(())
                    /// })?;
                    /// ```
                    /// Returns the next stage on success; on failure the
                    /// caller error propagates unchanged and no partial
                    /// data is published.
                    #[inline]
                    #[must_use]
                    pub fn #vd_snake_with<E, F>(
                        self,
                        exact_len: usize,
                        f: F,
                    ) -> Result<#next_stage<'a, H, CHECKED>, E>
                    where
                        E: From<sbe_rt::EncodeError>,
                        F: FnOnce(&mut [u8]) -> Result<(), E>,
                    {
                        #with_checked_body
                        // `exact_len` is any caller's or source's number: no unchecked add.
                        let end = sbe_rt::var_data_extent(
                            self.buf.len(),
                            self.offset,
                            #prefix_size_lit,
                            exact_len,
                            stringify!(#vd_snake),
                        )?;
                        let wire_length = <#len_rust_type>::try_from(exact_len).map_err(|_| {
                            sbe_rt::EncodeError::VarDataTooLong {
                                field: stringify!(#vd_snake),
                                max_length: <#len_rust_type>::MAX as usize,
                                actual: exact_len,
                            }
                        })?;
                        let len_bytes = wire_length.#to_endian();
                        self.buf[self.offset..self.offset + #prefix_size_lit]
                            .copy_from_slice(&len_bytes);
                        let start = self.offset + #prefix_size_lit;
                        f(&mut self.buf[start..end])?;
                        Ok(#next_stage {
                            buf: self.buf,
                            msg_offset: self.msg_offset,
                            offset: end,
                            _header: core::marker::PhantomData,
                        })
                    }

                    #vd_from_method

                    #str_setter
                }
            });
            tail_idx += 1;
        }

        // Complete state: body methods on any H; header bytes only on HeaderPresent.
        let complete_ident = &stage_idents[total_tail];
        ts.extend(quote::quote! {
            impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #complete_ident<'a, H, CHECKED> {
                /// SBE message body bytes (excluding the message header).
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub fn as_body_bytes(&self) -> &[u8] {
                    let body_start = self.msg_offset + #header_size_lit;
                    &self.buf[body_start..self.offset]
                }
                /// SBE message body length (excluding the message header).
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn encoded_length(&self) -> usize {
                    self.offset - self.msg_offset - #header_size_lit
                }
                /// Total SBE message length including the header region.
                /// Pure arithmetic — available for body-only wraps too.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn encoded_length_with_header(&self) -> usize {
                    self.offset - self.msg_offset
                }
                /// Unwritten region after this message's write cursor to the end of
                /// the original buffer. Use for multi-message packing, e.g.
                /// `NextEncoder::wrap_and_apply_header(remaining, 0)`. This is **not**
                /// the payload of the current message — for the absolute write
                /// cursor while keeping the encoder alive, use
                /// `get_metadata().limit()`.
                #[inline]
                pub fn into_remaining_mut(self) -> &'a mut [u8] {
                    &mut self.buf[self.offset..]
                }
            }

            impl<'a, const CHECKED: bool> #complete_ident<'a, sbe_rt::HeaderPresent, CHECKED> {
                /// Header-inclusive bytes. Only available when the encoder was
                /// constructed via `wrap_and_apply_header` (not raw `wrap`).
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub fn as_bytes_with_header(&self) -> &[u8] {
                    &self.buf[self.msg_offset..self.offset]
                }
            }
        });
    } else {
        ts.extend(quote::quote! {
            impl<'a, H: sbe_rt::HeaderState, const CHECKED: bool> #name_encoder_ident<'a, H, sbe_rt::FieldsFixed, CHECKED> {
                /// SBE message body bytes (excluding the message header).
                /// Only available after `fixed(&FixedFields)`.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub fn as_body_bytes(&self) -> &[u8] {
                    let body_start = self.msg_offset + #header_size_lit;
                    &self.buf[body_start..self.offset]
                }
                /// SBE message body length (excluding the message header).
                /// Only available after `fixed(&FixedFields)`.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn encoded_length(&self) -> usize {
                    self.offset - self.msg_offset - #header_size_lit
                }
                /// Total SBE message length including the header region.
                /// Only available after `fixed(&FixedFields)`.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub const fn encoded_length_with_header(&self) -> usize {
                    self.offset - self.msg_offset
                }
                /// Unwritten region after this message's write cursor to the end of
                /// the original buffer. Use for multi-message packing, e.g.
                /// `NextEncoder::wrap_and_apply_header(remaining, 0)`. Only available
                /// after `fixed(&FixedFields)` so a reused buffer cannot pack the
                /// next message while this body is still stale.
                #[inline]
                pub fn into_remaining_mut(self) -> &'a mut [u8] {
                    &mut self.buf[self.offset..]
                }
            }

            impl<'a, const CHECKED: bool> #name_encoder_ident<'a, sbe_rt::HeaderPresent, sbe_rt::FieldsFixed, CHECKED> {
                /// Header-inclusive bytes. Only available after
                /// `wrap_and_apply_header` **and** `fixed(&FixedFields)`.
                #[must_use = "discarding this value is almost always a mistake"]
                #[inline]
                pub fn as_bytes_with_header(&self) -> &[u8] {
                    &self.buf[self.msg_offset..self.offset]
                }
            }
        });
    }

    // Every FieldsState / HeaderState combination is a generated message type.
    // `fixed()` returns `Encoder<_, FieldsFixed>`, which must stay `SbeMessage`.
    ts.extend(quote::quote! {
        impl<'a, H: sbe_rt::HeaderState, F: sbe_rt::FieldsState, const CHECKED: bool> #sealed_path::Sealed
            for #name_encoder_ident<'a, H, F, CHECKED>
        {
        }

        impl<'a, H: sbe_rt::HeaderState, F: sbe_rt::FieldsState, const CHECKED: bool> sbe_rt::SbeMessage
            for #name_encoder_ident<'a, H, F, CHECKED>
        {
            const TEMPLATE_ID: u16 = #msg_id_lit;
            const BLOCK_LENGTH: usize = #block_length_lit;
            const SCHEMA_ID: u16 = #schema_id_lit;
            const SCHEMA_VERSION: u16 = #schema_version_lit;
        }
    });

    // ── T-14: UnfixedEncoder names the pre-`fixed()` stage ──────────
    let unfixed_doc = if total_tail > 0 {
        quote::quote! {
            /// Pre-`fixed()` root encoder stage. Individual fixed-field setters
            /// and [`fixed`](Self::fixed) live here; group/var-data tails are
            /// only available on the [`sbe_rt::FieldsFixed`] phase after
            /// `fixed(&FixedFields)`.
        }
    } else {
        quote::quote! {
            /// Pre-`fixed()` root encoder stage. Individual fixed-field setters
            /// and [`fixed`](Self::fixed) live here; byte views are only
            /// available on the [`sbe_rt::FieldsFixed`] phase after
            /// `fixed(&FixedFields)`.
        }
    };
    ts.extend(quote::quote! {
        #unfixed_doc
        pub type #unfixed_encoder_ident<'a, H = sbe_rt::HeaderPresent> =
            #name_encoder_ident<'a, H, sbe_rt::FieldsUnfixed>;
    });

    let mut group_buf = String::new();
    let enc_group_names: Vec<String> = msg
        .groups
        .iter()
        .map(|g| {
            let raw = to_pascal_case(&g.name);
            if multi_message {
                format!("{}{}", name, raw)
            } else {
                raw
            }
        })
        .collect();
    for (gi, g) in msg.groups.iter().enumerate() {
        generate_group_encoder(
            &mut group_buf,
            g,
            elements,
            byte_order,
            &enc_group_names[gi],
            &conversions,
            domain_types,
        );
    }
    if !group_buf.is_empty() {
        let group_ts: proc_macro2::TokenStream = group_buf
            .parse()
            .expect("generate_group_encoder produced invalid token stream");
        ts.extend(group_ts);
    }

    // Checked + unsafe unchecked constructors are emitted once on the
    // concrete impl above. Do not emit a second, safe zero-check pair here:
    // it would allow UB from safe Rust.

    ts.extend(encoded_len_gen.standalone);

    // The holder is emitted after the whole module, so its name sees every type.
    let holder = super::message_holder::HolderSpec {
        name,
        msg: msg.clone(),
        multi_message,
        header_size,
        block_length,
        first_stage_names,
    };
    (ts, holder)
}

/// `<name>_as_str`, the encode-side counterpart of the decode-side
/// `vardata_text_helpers` (see `message_decoder.rs`).
///
/// `vd_ident` is the checked byte setter this forwards to, so the max-length
/// and buffer-space checks stay in one place. `&str` is already guaranteed
/// valid UTF-8 by the type itself, so a UTF-8-declared field needs no
/// encode-time check at all. Only ASCII needs one, because a `&str` can
/// legally hold non-ASCII text that the schema's own declaration forbids.
///
/// Binary / unspecified encoding gets no `_as_str` setter, matching the
/// decode side: the caller decides what the bytes mean.
///
/// `ret_ty` is the full return-stage type: `#next_stage<'a, H>` at message
/// level, `#next_stage<'a>` on a group entry (entries carry no header-state
/// generic). Message and entry callers share this one decision without
/// forcing entries through a signature shape that does not apply to them.
///
/// `taken` is the accessor names already on this encode stage. A field whose
/// accessor already spells `<vd>_as_str` wins the name, via the same
/// [`named_accessor_ident`] yield as decode. Encode stages are one tail each,
/// so a sibling tail of that name lives on the next stage and is not in
/// `taken`; collapsing those would drop a setter that does not collide.
/// Entry fields share the first-tail type, which is why they belong here.
pub(crate) fn vardata_encode_str_setter(
    vd_ident: &syn::Ident,
    field_name: &str,
    character_encoding: Option<&str>,
    ret_ty: &proc_macro2::TokenStream,
    taken: &[String],
) -> proc_macro2::TokenStream {
    let claimed = format!("{vd_ident}_as_str");
    if named_accessor_ident(&claimed, taken).is_none() {
        return proc_macro2::TokenStream::new();
    }

    let span = proc_macro2::Span::call_site();
    let str_ident = syn::Ident::new(&claimed, span);
    let field_lit = syn::LitStr::new(field_name, span);

    // Generator-authored prose, not schema-derived text, so it goes straight
    // into a literal `///` line rather than through `doc_attr_tokens`. That
    // helper HTML-escapes untrusted external descriptions, which would turn
    // this doc's own `` `&str` `` code span into the literal text `&amp;str`.
    let (doc, ascii_check) = match super::runtime::text_encoding_kind(character_encoding) {
        Some(super::runtime::TextEncoding::Utf8) => (
            quote::quote! {
                /// Encode this var-data field from a `&str`. The schema
                /// declares UTF-8, which `&str` already guarantees, so no
                /// runtime check is needed.
            },
            quote::quote! {},
        ),
        Some(super::runtime::TextEncoding::Ascii) => (
            quote::quote! {
                /// Encode this var-data field from a `&str`, validating that
                /// it is ASCII (the schema-declared character encoding)
                /// before writing.
            },
            quote::quote! {
                if !src.is_ascii() {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::InvalidAscii { field: #field_lit });
                }
            },
        ),
        None => return proc_macro2::TokenStream::new(),
    };

    quote::quote! {
        #doc
        #[inline]
        #[must_use]
        pub fn #str_ident(self, src: &str) -> Result<#ret_ty, sbe_rt::EncodeError> {
            #ascii_check
            self.#vd_ident(src.as_bytes())
        }
    }
}
