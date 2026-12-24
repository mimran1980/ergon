//! `XMessage` holder codegen: a message as one value.
//!
//! The holder is a thin front over the builder stages: `encode` drives
//! `wrap_and_apply_header`, `fixed`, each `<group>_from` and each
//! `<var_data>_from` in wire order, so it is not a second writer. Only
//! messages whose groups all have fixed-size entries get one: the length of
//! such a group is its iterator's `len()` times a constant, so `len()` walks
//! nothing. A group whose entries carry var-data or nested groups has no
//! length without walking its entries; that message has no holder.

use crate::structured_ir::{
    MessageStructure, SchemaElements, get_dimension_info, get_vardata_info,
};

use super::runtime::{to_pascal_case, to_snake_case};

/// What the holder of one message needs from its encoder. The encoder makes
/// it; the holder is emitted after the rest of the module, once every type name
/// is known.
pub(crate) struct HolderSpec {
    /// The message's PascalCase name, as used for `{name}Encoder`.
    pub name: String,
    /// The message structure at the encode version.
    pub msg: MessageStructure,
    /// Whether the schema has several messages (group types are then scoped).
    pub multi_message: bool,
    /// The message header size in bytes.
    pub header_size: usize,
    /// The message block length in bytes.
    pub block_length: usize,
    /// The encoder's first-stage method names
    /// ([`super::conversion_helpers::encoder_inherent_names`]).
    pub first_stage_names: Vec<String>,
}

/// The holder `holder` for one message, or nothing when the message has a
/// group whose entries are not a fixed size, a field owns its first tail's
/// `_from`, or two tails share a holder field or type parameter.
pub(crate) fn generate(
    spec: &HolderSpec,
    elements: &SchemaElements,
    holder: &str,
) -> proc_macro2::TokenStream {
    let msg = &spec.msg;
    // The holder drives each tail's `_from`; a field may own the first one's name.
    let first_tail = msg
        .groups
        .first()
        .map(|g| &g.name)
        .or_else(|| msg.var_data.first().map(|vd| &vd.name));
    if msg.groups.iter().any(|g| !g.has_fixed_stride())
        || first_tail.is_some_and(|t| {
            super::conversion_helpers::tail_accessor_ident(
                &to_snake_case(t),
                "from",
                &spec.first_stage_names,
            )
            .is_none()
        })
    {
        return proc_macro2::TokenStream::new();
    }
    let span = proc_macro2::Span::call_site();
    let holder = syn::Ident::new(holder, span);
    let encoder = syn::Ident::new(&format!("{}Encoder", spec.name), span);
    let fixed_ty = syn::Ident::new(&format!("{}FixedFields", spec.name), span);

    let mut generics = Vec::new();
    let mut bounds = Vec::new();
    let mut fields = Vec::new();
    let mut len_terms = Vec::new();
    let mut chain = Vec::new();
    let mut taken = vec!["fixed".to_string()];

    for g in &msg.groups {
        let snake = to_snake_case(&g.name);
        if taken.contains(&snake) {
            return proc_macro2::TokenStream::new();
        }
        taken.push(snake.clone());
        let field = syn::Ident::new(&snake, span);
        // A suffix keeps a field called `result` or `option` from shadowing `Result` or `Option`.
        let generic_name = format!("{}Iter", to_pascal_case(&g.name));
        if taken.contains(&generic_name) {
            return proc_macro2::TokenStream::new();
        }
        let generic = syn::Ident::new(&generic_name, span);
        taken.push(generic_name);
        let from = syn::Ident::new(&format!("{snake}_from"), span);
        let raw = to_pascal_case(&g.name);
        let scoped = if spec.multi_message {
            format!("{}{}", spec.name, raw)
        } else {
            raw
        };
        let entry = syn::Ident::new(&format!("{scoped}Entry"), span);
        let group_enc = syn::Ident::new(&format!("{scoped}Encoder"), span);
        let (_, dim_size, _, _) = get_dimension_info(elements, &g.dimension_type);
        let dim = syn::LitInt::new(&format!("{dim_size}usize"), span);
        bounds.push(quote::quote! { #generic: ::core::iter::ExactSizeIterator<Item = #entry> });
        fields.push((field.clone(), generic.clone()));
        len_terms.push(quote::quote! {
            len = len.saturating_add(
                #dim.saturating_add(self.#field.len().saturating_mul(#group_enc::ENTRY_BLOCK_LENGTH)),
            );
        });
        chain.push(quote::quote! { let stage = stage.#from(self.#field)?; });
        generics.push(generic);
    }
    for vd in &msg.var_data {
        let snake = to_snake_case(&vd.name);
        if taken.contains(&snake) {
            return proc_macro2::TokenStream::new();
        }
        taken.push(snake.clone());
        let field = syn::Ident::new(&snake, span);
        let generic_name = format!("{}Data", to_pascal_case(&vd.name));
        if taken.contains(&generic_name) {
            return proc_macro2::TokenStream::new();
        }
        let generic = syn::Ident::new(&generic_name, span);
        taken.push(generic_name);
        let from = syn::Ident::new(&format!("{snake}_from"), span);
        let (_, prefix_size, _, _) = get_vardata_info(elements, &vd.type_name);
        let prefix = syn::LitInt::new(&format!("{prefix_size}usize"), span);
        bounds.push(quote::quote! { #generic: sbe_rt::VarData });
        fields.push((field.clone(), generic.clone()));
        len_terms.push(quote::quote! {
            len = len.saturating_add(#prefix.saturating_add(sbe_rt::VarData::len(&self.#field)));
        });
        chain.push(quote::quote! { let stage = stage.#from(self.#field)?; });
        generics.push(generic);
    }

    let header = syn::LitInt::new(&format!("{}usize", spec.header_size), span);
    let block = syn::LitInt::new(&format!("{}usize", spec.block_length), span);
    let field_decls = fields.iter().map(|(f, g)| quote::quote! { pub #f: #g, });
    let (type_params, where_clause) = if generics.is_empty() {
        (
            proc_macro2::TokenStream::new(),
            proc_macro2::TokenStream::new(),
        )
    } else {
        (
            quote::quote! { <#(#generics),*> },
            quote::quote! { where #(#bounds),* },
        )
    };
    let doc = super::runtime::doc_lines_tokens(&format!(
        "The `{}` message as one value: its fixed fields, one exact-size iterator per group \
         and one [`sbe_rt::VarData`] per var-data field.\n\n\
         `len` is the whole frame, header included, and does not walk a group; `encode` writes \
         it through the builder stages and returns the same number. A holder is itself a \
         `VarData`, so it can be a var-data field of another message.",
        spec.name
    ));
    let len_mut = super::runtime::mut_if(!len_terms.is_empty());

    quote::quote! {
        #doc
        #[derive(Debug, Clone)]
        pub struct #holder #type_params {
            /// The fixed fields.
            pub fixed: #fixed_ty,
            #(#field_decls)*
        }

        impl #type_params #holder #type_params #where_clause {
            /// The frame's length in bytes, message header included. It counts the
            /// groups from their iterators' `len()` and walks nothing.
            #[must_use]
            #[allow(clippy::len_without_is_empty)]
            pub fn len(&self) -> usize {
                let #len_mut len: usize = #header + #block;
                #(#len_terms)*
                len
            }

            /// Write the frame, header included, at the start of `buf`, and return its
            /// length.
            ///
            /// # Errors
            ///
            /// The builder stages report short buffers and group or var-data lengths
            /// that exceed their schema limits.
            #[inline]
            pub fn encode(self, buf: &mut [u8]) -> Result<usize, sbe_rt::EncodeError> {
                let stage = #encoder::try_wrap_and_apply_header(buf, 0)?.fixed(&self.fixed);
                #(#chain)*
                Ok(stage.encoded_length_with_header())
            }

            /// [`Self::encode`] on the unchecked tier: the fixed-size groups trust their
            /// extent in `buf` and check only each entry against it.
            /// A source that fails still reports its error.
            ///
            /// # Safety
            ///
            /// `buf` must hold the whole frame (at least [`Self::len`] bytes), and every
            /// iterator must yield exactly its `len()` items.
            #[inline]
            pub unsafe fn encode_unchecked(self, buf: &mut [u8]) -> Result<usize, sbe_rt::EncodeError> {
                // SAFETY: the caller promised the whole frame fits and the counts are exact.
                let stage = unsafe { #encoder::wrap_and_apply_header_unchecked(buf, 0) }.fixed(&self.fixed);
                #(#chain)*
                Ok(stage.encoded_length_with_header())
            }
        }

        impl #type_params sbe_rt::VarData for #holder #type_params #where_clause {
            #[inline]
            fn len(&self) -> usize {
                #holder::len(self)
            }

            #[inline]
            fn write(self, dst: &mut [u8]) -> Result<(), sbe_rt::EncodeError> {
                let expected = dst.len();
                let written = self.encode(dst)?;
                if written != expected {
                    sbe_rt::cold();
                    return Err(sbe_rt::EncodeError::ClaimLengthMismatch { expected, actual: written });
                }
                Ok(())
            }
        }
    }
}
