//! Offset / block-length resolution and schema integrity checks on [`Ir`].
//!
//! Called automatically by [`crate::parse`]. Direct use
//! is only needed if you build an [`Ir`] by hand.
//!
//! Passes: unique template ids, `sinceVersion` ≤ schema version, default
//! null/min/max for primitives, sequential offsets, block lengths for
//! composites/messages (groups/var-data live in the tail).

use crate::ir::{Ir, Presence, PrimitiveType, Signal, Token};

/// Errors raised during schema resolution/validation.
///
/// Each variant carries an optional [`miette::NamedSource`] for source-code
/// rendering in diagnostics. When the resolver is invoked from the XML
/// parser the source text is attached; direct callers may leave it as
/// `None`.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum ResolveError {
    /// Two messages share the same template ID.
    #[error("duplicate template id {id} for message {name}")]
    #[diagnostic(code(ergo_sbe::resolve::duplicate_template_id))]
    #[diagnostic(help("each message must have a unique template id"))]
    DuplicateTemplateId {
        /// The duplicate ID.
        id: u16,
        /// Message name.
        name: String,
        /// Source document for miette span rendering.
        #[source_code]
        source_code: Option<miette::NamedSource<String>>,
        /// Span pointing at the first definition.
        #[label("first defined here")]
        first_label: Option<miette::SourceSpan>,
        /// Span pointing at the duplicate definition.
        #[label("duplicate definition")]
        second_label: Option<miette::SourceSpan>,
    },
    /// A referenced type was not found in the registry.
    #[error("unknown type reference {name}")]
    #[diagnostic(code(ergo_sbe::resolve::unknown_type))]
    #[diagnostic(help("ensure the type is defined in the schema or an include"))]
    UnknownType {
        /// Type name.
        name: String,
        /// Source document for miette span rendering.
        #[source_code]
        source_code: Option<miette::NamedSource<String>>,
        /// Span pointing at the reference.
        #[label("unknown type")]
        span: Option<miette::SourceSpan>,
    },
    /// A field starts before the end of the field before it: the two overlap,
    /// or the field is out of order. There is no alignment check.
    #[error("offset {offset} of `{field}` starts before the preceding field ends")]
    #[diagnostic(code(ergo_sbe::resolve::invalid_offset))]
    #[diagnostic(help(
        "check the explicit offset attributes: a field must start at or after the end of the field before it"
    ))]
    InvalidOffset {
        /// The invalid offset.
        offset: usize,
        /// Name of the field or composite member declaring the offset.
        field: String,
        /// Source document for miette span rendering.
        #[source_code]
        source_code: Option<miette::NamedSource<String>>,
        /// Span pointing at the field that starts too early.
        #[label("starts too early here")]
        span: Option<miette::SourceSpan>,
    },
    /// A composite, message or group layout ends past 2147483647 bytes.
    #[error("`{field}` ends past the largest allowed layout size {MAX_SCHEMA_INT}")]
    #[diagnostic(code(ergo_sbe::resolve::layout_too_large))]
    #[diagnostic(help("reduce the `length` or `offset` attributes in this layout"))]
    LayoutTooLarge {
        /// Name of the field or composite member that ends too far.
        field: String,
        /// Source document for miette span rendering.
        #[source_code]
        source_code: Option<miette::NamedSource<String>>,
        /// Span pointing at that field.
        #[label("too large from here")]
        span: Option<miette::SourceSpan>,
    },
    /// A composite type definition is empty.
    #[error("composite {name} has no fields")]
    #[diagnostic(code(ergo_sbe::resolve::empty_composite))]
    #[diagnostic(help("add at least one <type> member to the composite"))]
    EmptyComposite {
        /// Composite name.
        name: String,
        /// Source document for miette span rendering.
        #[source_code]
        source_code: Option<miette::NamedSource<String>>,
        /// Span pointing at the empty composite.
        #[label("empty composite")]
        span: Option<miette::SourceSpan>,
    },
    /// A field or message has a sinceVersion greater than the schema version.
    #[error("sinceVersion {version} exceeds schema version {schema_version} for {name}")]
    #[diagnostic(code(ergo_sbe::resolve::since_version_beyond))]
    #[diagnostic(help("the sinceVersion must be <= the schema version"))]
    SinceVersionBeyondSchema {
        /// The sinceVersion value found.
        version: u16,
        /// The schema version.
        schema_version: u16,
        /// The token name.
        name: String,
        /// Source document for miette span rendering.
        #[source_code]
        source_code: Option<miette::NamedSource<String>>,
        /// Span pointing at the token.
        #[label("sinceVersion too high")]
        span: Option<miette::SourceSpan>,
    },
    /// A declared message or group block length cannot contain its fixed fields.
    #[error("declared blockLength {declared} is smaller than required {required} for {name}")]
    #[diagnostic(code(ergo_sbe::resolve::block_length_too_short))]
    #[diagnostic(help("increase blockLength to at least the end offset of the final fixed field"))]
    BlockLengthTooShort {
        /// Message or group name.
        name: String,
        /// Schema-declared block length.
        declared: usize,
        /// Minimum block length required by the fixed fields.
        required: usize,
        /// Source document for miette span rendering.
        #[source_code]
        source_code: Option<miette::NamedSource<String>>,
        /// Span pointing at the declaration, when available.
        #[label("insufficient blockLength")]
        span: Option<miette::SourceSpan>,
    },
}

impl ResolveError {
    /// Take the source code field, leaving `None` in its place.
    /// Used when wrapping this error in [`ParseError::Resolve`] to
    /// transfer the source code to the outer error's `#[source_code]`.
    pub(crate) const fn take_source_code(&mut self) -> Option<miette::NamedSource<String>> {
        match self {
            ResolveError::DuplicateTemplateId { source_code, .. } => source_code.take(),
            ResolveError::UnknownType { source_code, .. } => source_code.take(),
            ResolveError::InvalidOffset { source_code, .. } => source_code.take(),
            ResolveError::EmptyComposite { source_code, .. } => source_code.take(),
            ResolveError::LayoutTooLarge { source_code, .. } => source_code.take(),
            ResolveError::SinceVersionBeyondSchema { source_code, .. } => source_code.take(),
            ResolveError::BlockLengthTooShort { source_code, .. } => source_code.take(),
        }
    }

    /// Take the label spans, leaving `None` in their place.
    /// Returns `(primary, secondary)` for forwarding to [`ParseError::Resolve`].
    pub(crate) const fn take_spans(
        &mut self,
    ) -> (Option<miette::SourceSpan>, Option<miette::SourceSpan>) {
        match self {
            ResolveError::DuplicateTemplateId {
                first_label,
                second_label,
                ..
            } => (second_label.take(), first_label.take()),
            ResolveError::UnknownType { span, .. }
            | ResolveError::InvalidOffset { span, .. }
            | ResolveError::EmptyComposite { span, .. }
            | ResolveError::LayoutTooLarge { span, .. }
            | ResolveError::SinceVersionBeyondSchema { span, .. }
            | ResolveError::BlockLengthTooShort { span, .. } => (span.take(), None),
        }
    }
}

/// The document that declares `token`, for the snippet of an error about it.
fn document_of(token: &Token) -> Option<miette::NamedSource<String>> {
    let span = token.span.as_ref()?;
    Some(miette::NamedSource::clone(&span.document))
}

/// Where in [`document_of`] the schema declares `token`.
fn span_of(token: &Token) -> Option<miette::SourceSpan> {
    Some(token.span.as_ref()?.range.clone().into())
}

/// Resolve offsets, block lengths, and default null/min/max on `ir` in place.
///
/// Already invoked by [`crate::parse`].
///
/// # Errors
///
/// Duplicate template ids, unknown types, bad offsets, empty composites,
/// or `sinceVersion` beyond schema version.
pub fn resolve_schema(ir: &mut Ir) -> Result<(), ResolveError> {
    {
        let mut seen_ids: std::collections::HashMap<u16, &Token> = std::collections::HashMap::new();
        for token in &ir.tokens {
            if token.signal == Signal::BeginMessage {
                if let Some(id) = token.id {
                    if let Some(first) = seen_ids.insert(id, token) {
                        // Messages come from the root document only.
                        return Err(ResolveError::DuplicateTemplateId {
                            id,
                            name: token.name.clone(),
                            source_code: document_of(token),
                            first_label: span_of(first),
                            second_label: span_of(token),
                        });
                    }
                }
            }
        }
    }

    for token in &ir.tokens {
        let sv = token.encoding.since_version;
        if sv > ir.version {
            return Err(ResolveError::SinceVersionBeyondSchema {
                version: sv,
                schema_version: ir.version,
                name: token.name.clone(),
                source_code: document_of(token),
                span: span_of(token),
            });
        }
    }

    for token in &mut ir.tokens {
        if let Some(prim) = token.encoding.primitive_type {
            // One value is a scalar, as in sbe-tool: an array has no null.
            // shortcut: a required `char` keeps its `[u8; 1]`, which loses
            // nothing; drop the test with the next change of its getter type.
            if token.encoding.length == Some(1)
                && (prim != PrimitiveType::Char || token.encoding.presence == Presence::Optional)
            {
                token.encoding.length = None;
            }
            if token.encoding.null_value.is_none() {
                token.encoding.null_value = default_null(prim);
            }
            if token.encoding.min_value.is_none() {
                token.encoding.min_value = default_min(prim);
            }
            if token.encoding.max_value.is_none() {
                token.encoding.max_value = default_max(prim);
            }
        }
    }

    let mut i = 0;
    while i < ir.tokens.len() {
        match ir.tokens[i].signal {
            Signal::BeginComposite => {
                let end_idx =
                    find_matching_end(&ir.tokens, i, Signal::BeginComposite, Signal::EndComposite);
                resolve_composite_offsets(&mut ir.tokens[i..=end_idx])?;
                i = end_idx + 1;
            }
            Signal::BeginMessage => {
                let end_idx =
                    find_matching_end(&ir.tokens, i, Signal::BeginMessage, Signal::EndMessage);
                resolve_message_offsets(&mut ir.tokens[i..=end_idx])?;
                i = end_idx + 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    Ok(())
}

fn find_matching_end(tokens: &[Token], start: usize, begin: Signal, end: Signal) -> usize {
    let mut depth = 1;
    for j in (start + 1)..tokens.len() {
        if tokens[j].signal == begin {
            depth += 1;
        } else if tokens[j].signal == end {
            depth -= 1;
            if depth == 0 {
                return j;
            }
        }
    }
    tokens.len() - 1
}

/// Largest `offset`, `length`, `blockLength` or layout end: sbe-tool reads
/// them as a Java `int`, and the bound keeps layout arithmetic from
/// overflowing `usize` (on 32-bit targets too).
pub(crate) const MAX_SCHEMA_INT: usize = 0x7FFF_FFFF;

/// End of the member at `tokens[i]`, placed at `offset` with `size` bytes;
/// past [`MAX_SCHEMA_INT`] is an error, never a wrapped offset.
fn member_end(
    tokens: &[Token],
    i: usize,
    offset: usize,
    size: usize,
) -> Result<usize, ResolveError> {
    offset
        .checked_add(size)
        .filter(|end| *end <= MAX_SCHEMA_INT)
        .ok_or_else(|| ResolveError::LayoutTooLarge {
            field: tokens[i].name.clone(),
            source_code: document_of(&tokens[i]),
            span: span_of(&tokens[i]),
        })
}

/// Fixed size of the token at `start` and the index after it. Sizes
/// saturate; [`member_end`] rejects a saturated layout.
pub(crate) fn get_token_block_size(tokens: &[Token], start: usize) -> (usize, usize) {
    match tokens[start].signal {
        Signal::BeginField => {
            let end_idx = find_matching_end(tokens, start, Signal::BeginField, Signal::EndField);
            // Variable-length fields (varData composite members) don't occupy fixed block space.
            if tokens[start].encoding.is_variable_length {
                return (0, end_idx + 1);
            }
            // Size is the size of the contents
            // constant fields return 0 size (no wire footprint), add schema validation if runtime constants ever change
            if tokens[start].encoding.presence == crate::ir::Presence::Constant {
                return (0, end_idx + 1);
            }
            if end_idx > start + 1 {
                // Nested composite, enum, set etc.
                let mut size = 0;
                let mut j = start + 1;
                while j < end_idx {
                    let (s, next_j) = get_token_block_size(tokens, j);
                    size = s.saturating_add(size);
                    j = next_j;
                }
                (size, end_idx + 1)
            } else {
                let count = tokens[start].encoding.length.unwrap_or(1);
                let size = tokens[start]
                    .encoding
                    .primitive_type
                    .map_or(0, |p| p.size())
                    .saturating_mul(count);
                (size, end_idx + 1)
            }
        }
        Signal::BeginComposite => {
            let end_idx =
                find_matching_end(tokens, start, Signal::BeginComposite, Signal::EndComposite);
            let mut current = 0;
            let mut size = 0;
            let mut j = start + 1;
            while j < end_idx {
                let (s, next_j) = get_token_block_size(tokens, j);
                // Honour explicit offsets on composite members (e.g. offset="8").
                // Without this, composites with gaps (padding between members)
                // report a size that is too small, which cascades into wrong
                // message block_length and encoded-length constants.
                let member_offset = tokens[j].encoding.offset.unwrap_or(current);
                current = member_offset.saturating_add(s);
                size = size.max(current);
                j = next_j;
            }
            (size, end_idx + 1)
        }
        Signal::BeginEnum | Signal::BeginSet => {
            let end_idx = find_matching_end(
                tokens,
                start,
                tokens[start].signal,
                match tokens[start].signal {
                    Signal::BeginEnum => Signal::EndEnum,
                    _ => Signal::EndSet,
                },
            );
            let size = tokens[start]
                .encoding
                .primitive_type
                .map_or(0, |p| p.size());
            (size, end_idx + 1)
        }
        // composite children always Begin* signals (Encoding never Composite), add Composite check if schema validation weakens
        // tokens are nested inside BeginEnum/BeginSet/EndEnum/EndSet and
        // never appear as direct children.
        _ => (0, start + 1),
    }
}

#[allow(clippy::only_used_in_recursion)]
fn resolve_composite_offsets(tokens: &mut [Token]) -> Result<(), ResolveError> {
    let mut current_offset = 0;
    let mut i = 1; // skip BeginComposite
    let end_limit = tokens.len() - 1; // skip EndComposite

    while i < end_limit {
        let (size, next_i) = get_token_block_size(tokens, i);

        let resolved_offset = if let Some(off) = tokens[i].encoding.offset {
            off
        } else {
            current_offset
        };
        if resolved_offset < current_offset {
            return Err(ResolveError::InvalidOffset {
                offset: resolved_offset,
                field: tokens[i].name.clone(),
                source_code: document_of(&tokens[i]),
                span: span_of(&tokens[i]),
            });
        }

        tokens[i].encoding.offset_computed |= tokens[i].encoding.offset.is_none();
        tokens[i].encoding.offset = Some(resolved_offset);

        // Inlined nested composites (via `<ref type="Composite"/>` or
        // nested type expansion) store their wire size on BeginComposite
        // `encoding.offset`. Codegen reads that as `MemberType::Composite.size`.
        // Cloned registry tokens often still have `offset: None` here, so
        // resolve the nested layout; a size left at 0 emits `read_bytes::<0>`.
        if tokens[i].signal == Signal::BeginField && i + 1 < next_i {
            if tokens[i + 1].signal == Signal::BeginComposite {
                let nested_end =
                    find_matching_end(tokens, i + 1, Signal::BeginComposite, Signal::EndComposite);
                resolve_composite_offsets(&mut tokens[i + 1..=nested_end])?;
            }
        }

        // For nested composite tokens, we need to cascade offsets relative to parent if needed,
        // but inside SBE all member offsets are absolute or sequential.
        current_offset = member_end(tokens, i, resolved_offset, size)?;
        i = next_i;
    }

    let composite_size = current_offset;
    tokens[0].encoding.offset = Some(composite_size);
    Ok(())
}

fn resolve_message_offsets(tokens: &mut [Token]) -> Result<(), ResolveError> {
    let mut current_offset = 0;
    let mut i = 1; // skip BeginMessage
    let end_limit = tokens.len() - 1; // skip EndMessage

    while i < end_limit {
        // If we hit variable-length tail elements (Signal::BeginGroup, Signal::BeginVarData),
        // we stop sequential fixed offset calculation because they are placed in the tail.
        if tokens[i].signal == Signal::BeginGroup || tokens[i].signal == Signal::BeginVarData {
            // Resolve nested group/var-data offsets starting at 0
            if tokens[i].signal == Signal::BeginGroup {
                let end_idx = find_matching_end(tokens, i, Signal::BeginGroup, Signal::EndGroup);
                resolve_group_offsets(&mut tokens[i..=end_idx])?;
                i = end_idx + 1;
            } else {
                let end_idx =
                    find_matching_end(tokens, i, Signal::BeginVarData, Signal::EndVarData);
                resolve_vardata_offsets(&mut tokens[i..=end_idx])?;
                i = end_idx + 1;
            }
            continue;
        }

        let (size, next_i) = get_token_block_size(tokens, i);

        let resolved_offset = if let Some(off) = tokens[i].encoding.offset {
            off
        } else {
            current_offset
        };
        if resolved_offset < current_offset {
            return Err(ResolveError::InvalidOffset {
                offset: resolved_offset,
                field: tokens[i].name.clone(),
                source_code: document_of(&tokens[i]),
                span: span_of(&tokens[i]),
            });
        }

        // Resolving again finds the offset and must not take it for declared.
        tokens[i].encoding.offset_computed |= tokens[i].encoding.offset.is_none();
        tokens[i].encoding.offset = Some(resolved_offset);
        current_offset = member_end(tokens, i, resolved_offset, size)?;
        i = next_i;
    }

    // Honor schema `blockLength` when larger than the sum of fixed fields
    // (padding). Matches sbe-tool / official SBE: the header and encoder walk
    // use the declared root block length, not the tight field packing size.
    let declared = tokens[0].encoding.offset;
    if let Some(declared) = declared
        && declared != 0
        && declared < current_offset
    {
        return Err(ResolveError::BlockLengthTooShort {
            name: tokens[0].name.clone(),
            declared,
            required: current_offset,
            source_code: document_of(&tokens[0]),
            span: span_of(&tokens[0]),
        });
    }
    let block_length = match declared {
        Some(d) if d > current_offset => d,
        _ => current_offset,
    };
    tokens[0].encoding.offset_computed |= declared.is_none_or(|d| d == 0);
    tokens[0].encoding.offset = Some(block_length);
    Ok(())
}

fn resolve_group_offsets(tokens: &mut [Token]) -> Result<(), ResolveError> {
    // A group has BeginGroup, followed by dimensionType composite tokens,
    // followed by group entry tokens, followed by EndGroup.
    // First, resolve the dimensionType composite offsets:
    let mut i = 1;
    if tokens[i].signal == Signal::BeginComposite {
        let dim_end = find_matching_end(tokens, i, Signal::BeginComposite, Signal::EndComposite);
        resolve_composite_offsets(&mut tokens[i..=dim_end])?;
        i = dim_end + 1;
    }

    // Now resolve group entry fields (relative to 0)
    let mut current_offset = 0;
    let end_limit = tokens.len() - 1;
    while i < end_limit {
        if tokens[i].signal == Signal::BeginGroup || tokens[i].signal == Signal::BeginVarData {
            if tokens[i].signal == Signal::BeginGroup {
                let end_idx = find_matching_end(tokens, i, Signal::BeginGroup, Signal::EndGroup);
                resolve_group_offsets(&mut tokens[i..=end_idx])?;
                i = end_idx + 1;
            } else {
                let end_idx =
                    find_matching_end(tokens, i, Signal::BeginVarData, Signal::EndVarData);
                resolve_vardata_offsets(&mut tokens[i..=end_idx])?;
                i = end_idx + 1;
            }
            continue;
        }

        let (size, next_i) = get_token_block_size(tokens, i);
        let resolved_offset = if let Some(off) = tokens[i].encoding.offset {
            off
        } else {
            current_offset
        };
        if resolved_offset < current_offset {
            return Err(ResolveError::InvalidOffset {
                offset: resolved_offset,
                field: tokens[i].name.clone(),
                source_code: document_of(&tokens[i]),
                span: span_of(&tokens[i]),
            });
        }
        tokens[i].encoding.offset_computed |= tokens[i].encoding.offset.is_none();
        tokens[i].encoding.offset = Some(resolved_offset);
        current_offset = member_end(tokens, i, resolved_offset, size)?;
        i = next_i;
    }

    // The group's entry blockLength is the final offset of entry fields,
    // but honour a schema-declared blockLength when it is larger (padding).
    let declared = tokens[0].encoding.offset;
    if let Some(declared) = declared
        && declared != 0
        && declared < current_offset
    {
        return Err(ResolveError::BlockLengthTooShort {
            name: tokens[0].name.clone(),
            declared,
            required: current_offset,
            source_code: document_of(&tokens[0]),
            span: span_of(&tokens[0]),
        });
    }
    let block_length = match declared {
        Some(d) if d > current_offset => d,
        _ => current_offset,
    };
    tokens[0].encoding.offset_computed |= declared.is_none_or(|d| d == 0);
    tokens[0].encoding.offset = Some(block_length);
    Ok(())
}

fn resolve_vardata_offsets(tokens: &mut [Token]) -> Result<(), ResolveError> {
    // A var-data field has BeginVarData, followed by type composite tokens,
    // followed by EndVarData.
    let i = 1;
    if tokens[i].signal == Signal::BeginComposite {
        let type_end = find_matching_end(tokens, i, Signal::BeginComposite, Signal::EndComposite);
        resolve_composite_offsets(&mut tokens[i..=type_end])?;
    }
    Ok(())
}

pub(crate) const fn default_null(prim: PrimitiveType) -> Option<u64> {
    match prim {
        PrimitiveType::Char => Some(0),
        PrimitiveType::Int8 => Some(-128i8 as u64),
        PrimitiveType::UInt8 => Some(255),
        PrimitiveType::Int16 => Some(-32768i16 as u64),
        PrimitiveType::UInt16 => Some(65535),
        PrimitiveType::Int32 => Some(-2147483648i32 as u64),
        PrimitiveType::UInt32 => Some(4294967295),
        PrimitiveType::Int64 => Some(-9223372036854775808i64 as u64),
        PrimitiveType::UInt64 => Some(18446744073709551615),
        // Match sbe-tool / IEEE quiet NaN so null images are wire-identical.
        PrimitiveType::Float => Some(f32::NAN.to_bits() as u64),
        PrimitiveType::Double => Some(f64::NAN.to_bits()),
    }
}

pub(crate) const fn default_min(prim: PrimitiveType) -> Option<u64> {
    match prim {
        PrimitiveType::Char => Some(0x20),
        PrimitiveType::Int8 => Some(-127i8 as u64),
        PrimitiveType::UInt8 => Some(0),
        PrimitiveType::Int16 => Some(-32767i16 as u64),
        PrimitiveType::UInt16 => Some(0),
        PrimitiveType::Int32 => Some(-2147483647i32 as u64),
        PrimitiveType::UInt32 => Some(0),
        PrimitiveType::Int64 => Some(-9223372036854775807i64 as u64),
        PrimitiveType::UInt64 => Some(0),
        PrimitiveType::Float => Some(f32::MIN.to_bits() as u64), // neg max float
        PrimitiveType::Double => Some(f64::MIN.to_bits()),       // neg max double
    }
}

pub(crate) const fn default_max(prim: PrimitiveType) -> Option<u64> {
    match prim {
        PrimitiveType::Char => Some(0x7E),
        PrimitiveType::Int8 => Some(127),
        PrimitiveType::UInt8 => Some(254),
        PrimitiveType::Int16 => Some(32767),
        PrimitiveType::UInt16 => Some(65534),
        PrimitiveType::Int32 => Some(2147483647),
        PrimitiveType::UInt32 => Some(4294967294),
        PrimitiveType::Int64 => Some(9223372036854775807),
        PrimitiveType::UInt64 => Some(18446744073709551614),
        PrimitiveType::Float => Some(f32::MAX.to_bits() as u64), // max float
        PrimitiveType::Double => Some(f64::MAX.to_bits()),       // max double
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_schema() -> Ir {
        crate::parse(crate::SchemaSource::xml(
            r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
    package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <sbe:message name="A" id="1"><field name="x" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#,
        ))
        .unwrap()
    }

    #[test]
    fn duplicate_template_id_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let result = crate::parse(crate::SchemaSource::xml(
            r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
    package="test" id="1" version="0" byteOrder="littleEndian">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
  <sbe:message name="A" id="1"><field name="x" id="1" type="uint32"/></sbe:message>
  <sbe:message name="B" id="1"><field name="y" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#,
        ));
        assert!(result.is_err());

        Ok(())
    }

    #[test]
    fn since_version_beyond_schema_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let mut ir = minimal_schema();
        ir.tokens[5].encoding.since_version = 5;
        let result = resolve_schema(&mut ir);
        assert!(matches!(
            result,
            Err(ResolveError::SinceVersionBeyondSchema { .. })
        ));
        Ok(())
    }

    #[test]
    fn resolve_schema_ok_on_valid_schema() -> Result<(), Box<dyn std::error::Error>> {
        let mut ir = minimal_schema();
        assert!(resolve_schema(&mut ir).is_ok());

        Ok(())
    }

    #[test]
    fn resolve_schema_accepts_a_resolved_ir() -> Result<(), Box<dyn std::error::Error>> {
        let xml = r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
<sbe:message name="A" id="1"><field name="x" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
        let mut ir = crate::parse(crate::SchemaSource::xml(xml)).unwrap();
        assert!(resolve_schema(&mut ir).is_ok());

        Ok(())
    }

    #[test]
    fn default_null_all_primitives() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(default_null(PrimitiveType::Char), Some(0));
        assert_eq!(default_null(PrimitiveType::Int8), Some(-128i8 as u64));
        assert_eq!(default_null(PrimitiveType::UInt8), Some(255));
        assert_eq!(default_null(PrimitiveType::Int16), Some(-32768i16 as u64));
        assert_eq!(default_null(PrimitiveType::UInt16), Some(65535));
        assert_eq!(
            default_null(PrimitiveType::Int32),
            Some(-2147483648i32 as u64)
        );
        assert_eq!(default_null(PrimitiveType::UInt32), Some(4294967295));
        assert_eq!(
            default_null(PrimitiveType::Int64),
            Some(9223372036854775808u64)
        ); // i64::MIN as u64
        assert_eq!(default_null(PrimitiveType::UInt64), Some(u64::MAX));
        assert!(default_null(PrimitiveType::Float).is_some());
        assert!(default_null(PrimitiveType::Double).is_some());

        Ok(())
    }

    #[test]
    fn default_min_all_primitives() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(default_min(PrimitiveType::Char), Some(0x20));
        assert_eq!(default_min(PrimitiveType::UInt8), Some(0));
        assert_eq!(default_min(PrimitiveType::UInt16), Some(0));
        assert_eq!(default_min(PrimitiveType::UInt32), Some(0));
        assert_eq!(default_min(PrimitiveType::UInt64), Some(0));
        assert!(default_min(PrimitiveType::Int8).is_some());
        assert!(default_min(PrimitiveType::Int16).is_some());
        assert!(default_min(PrimitiveType::Int32).is_some());
        assert!(default_min(PrimitiveType::Int64).is_some());
        assert!(default_min(PrimitiveType::Float).is_some());
        assert!(default_min(PrimitiveType::Double).is_some());

        Ok(())
    }

    #[test]
    fn default_max_all_primitives() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(default_max(PrimitiveType::Char), Some(0x7E));
        assert_eq!(default_max(PrimitiveType::Int8), Some(127));
        assert_eq!(default_max(PrimitiveType::UInt8), Some(254));
        assert_eq!(default_max(PrimitiveType::Int16), Some(32767));
        assert_eq!(default_max(PrimitiveType::UInt16), Some(65534));
        assert_eq!(default_max(PrimitiveType::Int32), Some(2147483647));
        assert_eq!(default_max(PrimitiveType::UInt32), Some(4294967294));
        assert_eq!(default_max(PrimitiveType::Int64), Some(9223372036854775807));
        assert_eq!(
            default_max(PrimitiveType::UInt64),
            Some(18446744073709551614)
        );
        assert!(default_max(PrimitiveType::Float).is_some());
        assert!(default_max(PrimitiveType::Double).is_some());

        Ok(())
    }

    #[test]
    fn composite_offsets_assigned_sequentially() -> Result<(), Box<dyn std::error::Error>> {
        let mut ir = minimal_schema();
        resolve_schema(&mut ir).unwrap();
        let hdr = ir
            .tokens
            .iter()
            .find(|t| t.name == "messageHeader")
            .unwrap();
        // Should have a non-zero offset (block length)
        assert!(hdr.encoding.offset.is_some());

        Ok(())
    }

    #[test]
    fn message_offsets_assigned_correctly() -> Result<(), Box<dyn std::error::Error>> {
        let mut ir = minimal_schema();
        resolve_schema(&mut ir).unwrap();
        let msg = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginMessage)
            .unwrap();
        assert!(msg.encoding.offset.is_some());
        // uint32 field should be at offset 0
        let field = ir.tokens.iter().find(|t| t.name == "x").unwrap();
        assert_eq!(field.encoding.offset, Some(0));

        Ok(())
    }

    #[test]
    fn explicit_offset_preserved() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
<sbe:message name="A" id="1"><field name="x" id="1" type="uint32" offset="0"/><field name="y" id="2" type="uint16" offset="4"/></sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let x = ir.tokens.iter().find(|t| t.name == "x").unwrap();
        assert_eq!(x.encoding.offset, Some(0));
        let y = ir.tokens.iter().find(|t| t.name == "y").unwrap();
        assert_eq!(y.encoding.offset, Some(4));

        Ok(())
    }

    #[test]
    fn group_offsets_resolved() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <composite name="groupSizeEncoding"><type name="blockLength" primitiveType="uint16"/><type name="numInGroup" primitiveType="uint16"/></composite>
</types>
<sbe:message name="A" id="1">
  <field name="x" id="1" type="uint32"/>
  <group name="items" id="2" dimensionType="groupSizeEncoding">
    <field name="a" id="1" type="uint32"/>
    <field name="b" id="2" type="uint16"/>
  </group>
</sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let a = ir.tokens.iter().find(|t| t.name == "a").unwrap();
        assert_eq!(a.encoding.offset, Some(0));
        let b = ir.tokens.iter().find(|t| t.name == "b").unwrap();
        assert_eq!(b.encoding.offset, Some(4));

        Ok(())
    }

    #[test]
    fn vardata_offsets_resolved() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <composite name="varDataEncoding"><type name="length" primitiveType="uint32"/><type name="varData" primitiveType="uint8" length="0"/></composite>
</types>
<sbe:message name="A" id="1">
  <field name="x" id="1" type="uint32"/>
  <data name="payload" id="2" type="varDataEncoding"/>
</sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let msg = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginMessage)
            .unwrap();
        assert!(msg.encoding.offset.is_some());

        Ok(())
    }

    #[test]
    fn enum_block_size_calculated() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <enum name="Colour" encodingType="uint8"><validValue name="R">1</validValue></enum>
</types>
<sbe:message name="A" id="1"><field name="c" id="1" type="Colour"/></sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let msg = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginMessage)
            .unwrap();
        // Block length should be 1 (uint8 enum)
        assert_eq!(msg.encoding.offset, Some(1));

        Ok(())
    }

    #[test]
    fn set_block_size_calculated() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <set name="Flags" encodingType="uint8"><choice name="A">0</choice></set>
</types>
<sbe:message name="A" id="1"><field name="f" id="1" type="Flags"/></sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let msg = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginMessage)
            .unwrap();
        assert_eq!(msg.encoding.offset, Some(1));

        Ok(())
    }

    #[test]
    fn constant_field_does_not_affect_block_length() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <type name="ConstVal" primitiveType="char" presence="constant">X</type>
</types>
<sbe:message name="A" id="1"><field name="x" id="1" type="uint32"/><field name="c" id="2" type="ConstVal"/></sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let msg = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginMessage)
            .unwrap();
        // Block length should be 4 (uint32 only, constant doesn't occupy wire)
        assert_eq!(msg.encoding.offset, Some(4));
        Ok(())
    }

    #[test]
    fn nested_composite_offsets_resolved() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <composite name="Point"><type name="px" primitiveType="int32"/><type name="py" primitiveType="int32"/></composite>
</types>
<sbe:message name="A" id="1"><field name="p" id="1" type="Point"/></sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let msg = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginMessage)
            .unwrap();
        // Point composite = 2 × int32 = 8 bytes
        assert_eq!(msg.encoding.offset, Some(8));

        Ok(())
    }

    #[test]
    fn take_source_code_from_duplicate_template_id() -> Result<(), Box<dyn std::error::Error>> {
        let mut err = ResolveError::DuplicateTemplateId {
            id: 1,
            name: "test".to_string(),
            source_code: None,
            first_label: None,
            second_label: None,
        };
        assert!(err.take_source_code().is_none()); // was None

        Ok(())
    }

    #[test]
    fn take_source_code_from_unknown_type() -> Result<(), Box<dyn std::error::Error>> {
        let mut err = ResolveError::UnknownType {
            name: "Foo".to_string(),
            source_code: None,
            span: None,
        };
        assert!(err.take_source_code().is_none());

        Ok(())
    }

    #[test]
    fn take_source_code_from_invalid_offset() -> Result<(), Box<dyn std::error::Error>> {
        let mut err = ResolveError::InvalidOffset {
            offset: 99,
            field: "f".to_string(),
            source_code: None,
            span: None,
        };
        assert!(err.take_source_code().is_none());

        Ok(())
    }

    #[test]
    fn take_source_code_from_empty_composite() -> Result<(), Box<dyn std::error::Error>> {
        let mut err = ResolveError::EmptyComposite {
            name: "Empty".to_string(),
            source_code: None,
            span: None,
        };
        assert!(err.take_source_code().is_none());

        Ok(())
    }

    #[test]
    fn take_source_code_from_since_version() -> Result<(), Box<dyn std::error::Error>> {
        let mut err = ResolveError::SinceVersionBeyondSchema {
            version: 5,
            schema_version: 0,
            name: "field".to_string(),
            source_code: None,
            span: None,
        };
        assert!(err.take_source_code().is_none());

        Ok(())
    }

    #[test]
    fn resolve_error_displays() -> Result<(), Box<dyn std::error::Error>> {
        let err = ResolveError::DuplicateTemplateId {
            id: 1,
            name: "A".to_string(),
            source_code: None,
            first_label: None,
            second_label: None,
        };
        assert!(format!("{err}").contains("duplicate template id 1"));

        let err = ResolveError::UnknownType {
            name: "Foo".to_string(),
            source_code: None,
            span: None,
        };
        assert!(format!("{err}").contains("unknown type reference Foo"));

        let err = ResolveError::InvalidOffset {
            offset: 42,
            field: "f".to_string(),
            source_code: None,
            span: None,
        };
        assert!(format!("{err}").contains("offset 42 of `f`"));

        let err = ResolveError::EmptyComposite {
            name: "X".to_string(),
            source_code: None,
            span: None,
        };
        assert!(format!("{err}").contains("composite X"));

        let err = ResolveError::SinceVersionBeyondSchema {
            version: 3,
            schema_version: 0,
            name: "y".to_string(),
            source_code: None,
            span: None,
        };
        assert!(format!("{err}").contains("sinceVersion 3"));

        Ok(())
    }

    #[test]
    fn fixed_array_field_offset() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <type name="int32array4" primitiveType="int32" length="4"/>
</types>
<sbe:message name="A" id="1"><field name="nums" id="1" type="int32array4"/></sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let msg = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginMessage)
            .unwrap();
        // 4 × int32 = 16 bytes
        assert_eq!(msg.encoding.offset, Some(16));

        Ok(())
    }

    #[test]
    fn nested_group_offsets_resolved() -> Result<(), Box<dyn std::error::Error>> {
        let ir = crate::parse(crate::SchemaSource::xml(r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <composite name="groupSizeEncoding"><type name="blockLength" primitiveType="uint16"/><type name="numInGroup" primitiveType="uint16"/></composite>
</types>
<sbe:message name="A" id="1">
  <group name="outer" id="2" dimensionType="groupSizeEncoding">
    <field name="a" id="1" type="uint32"/>
    <group name="inner" id="3" dimensionType="groupSizeEncoding">
      <field name="b" id="1" type="uint16"/>
    </group>
  </group>
</sbe:message>
</sbe:messageSchema>"#)).unwrap();
        let mut ir = ir;
        resolve_schema(&mut ir).unwrap();
        let b = ir.tokens.iter().find(|t| t.name == "b").unwrap();
        assert_eq!(b.encoding.offset, Some(0));

        Ok(())
    }

    #[test]
    fn begin_message_without_id_skips_duplicate_check() -> Result<(), Box<dyn std::error::Error>> {
        // Construct a minimal IR with a BeginMessage that has no id.
        // The duplicate check should skip it (the `if let Some(id)` false branch).
        let mut ir = Ir {
            package: "t".to_string(),
            id: 1,
            version: 0,
            byte_order: crate::ir::ByteOrder::LittleEndian,
            description: None,
            semantic_version: None,
            header_type: "messageHeader".to_string(),
            sources: Vec::new(),
            tokens: vec![
                Token {
                    id: None,
                    name: "A".to_string(),
                    signal: Signal::BeginMessage,
                    encoding: crate::ir::Encoding::default(),
                    span: None,
                    extensions: Default::default(),
                },
                Token {
                    id: None,
                    name: "A".to_string(),
                    signal: Signal::EndMessage,
                    encoding: crate::ir::Encoding::default(),
                    span: None,
                    extensions: Default::default(),
                },
            ],
            extensions: Default::default(),
        };
        // The message has no id, so there is nothing to conflict with.
        assert!(resolve_schema(&mut ir).is_ok());

        Ok(())
    }

    #[test]
    fn find_matching_end_fallback_on_no_match() -> Result<(), Box<dyn std::error::Error>> {
        // Construct tokens with an unclosed BeginComposite to trigger the fallback.
        let tokens = vec![
            Token {
                id: None,
                name: "X".to_string(),
                signal: Signal::BeginComposite,
                encoding: crate::ir::Encoding::default(),
                span: None,
                extensions: Default::default(),
            },
            Token {
                id: None,
                name: "Y".to_string(),
                signal: Signal::BeginField,
                encoding: crate::ir::Encoding::default(),
                span: None,
                extensions: Default::default(),
            },
        ];
        // find_matching_end should return tokens.len() - 1 as fallback
        let end = find_matching_end(&tokens, 0, Signal::BeginComposite, Signal::EndComposite);
        assert_eq!(end, 1); // returns last index

        Ok(())
    }

    #[test]
    fn get_token_block_size_catch_all_signal() -> Result<(), Box<dyn std::error::Error>> {
        // An EndField or other non-Begin signal as a direct child hits the `_ =>` branch.
        let tokens = vec![Token {
            id: None,
            name: "X".to_string(),
            signal: Signal::EndField,
            encoding: crate::ir::Encoding::default(),
            span: None,
            extensions: Default::default(),
        }];
        let (size, next) = get_token_block_size(&tokens, 0);
        assert_eq!(size, 0);
        assert_eq!(next, 1);

        Ok(())
    }

    #[test]
    fn group_without_dimension_composite() -> Result<(), Box<dyn std::error::Error>> {
        // A group whose second token is NOT BeginComposite (missing dimensionType).
        let mut tokens = vec![
            Token {
                id: Some(1),
                name: "grp".to_string(),
                signal: Signal::BeginGroup,
                encoding: crate::ir::Encoding::default(),
                span: None,
                extensions: Default::default(),
            },
            // No BeginComposite: straight to a field.
            Token {
                id: None,
                name: "field".to_string(),
                signal: Signal::BeginField,
                encoding: crate::ir::Encoding {
                    primitive_type: Some(PrimitiveType::UInt32),
                    ..crate::ir::Encoding::default()
                },
                span: None,
                extensions: Default::default(),
            },
            Token {
                id: None,
                name: "field".to_string(),
                signal: Signal::EndField,
                encoding: crate::ir::Encoding::default(),
                span: None,
                extensions: Default::default(),
            },
            Token {
                id: None,
                name: "grp".to_string(),
                signal: Signal::EndGroup,
                encoding: crate::ir::Encoding::default(),
                span: None,
                extensions: Default::default(),
            },
        ];
        let result = resolve_group_offsets(&mut tokens);
        assert!(result.is_ok());
        assert_eq!(tokens[1].encoding.offset, Some(0));

        Ok(())
    }

    #[test]
    fn vardata_without_type_composite() -> Result<(), Box<dyn std::error::Error>> {
        // A var-data whose second token is NOT BeginComposite (missing type).
        let mut tokens = vec![
            Token {
                id: Some(1),
                name: "data".to_string(),
                signal: Signal::BeginVarData,
                encoding: crate::ir::Encoding::default(),
                span: None,
                extensions: Default::default(),
            },
            // No BeginComposite: only EndVarData.
            Token {
                id: None,
                name: "data".to_string(),
                signal: Signal::EndVarData,
                encoding: crate::ir::Encoding::default(),
                span: None,
                extensions: Default::default(),
            },
        ];
        let result = resolve_vardata_offsets(&mut tokens);
        assert!(result.is_ok());

        Ok(())
    }
}
