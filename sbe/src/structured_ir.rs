//! Structured intermediate representation: the flat token IR walked into
//! typed message, group, field, and var-data structures for the code
//! generator. Query helpers resolve dimension and var-data composites.
//!
//! The code generator reads these structures; it never walks raw tokens
//! directly.

use crate::codegen::{find_matching_end, to_pascal_case, to_snake_case};
use crate::ir::{Extensions, Presence, PrimitiveType, Signal, Token};

pub(crate) struct SchemaElements {
    pub(crate) composites: Vec<Vec<Token>>,
    pub(crate) enums: Vec<Vec<Token>>,
    pub(crate) sets: Vec<Vec<Token>>,
    pub(crate) messages: Vec<Vec<Token>>,
}

pub(crate) fn partition_tokens(tokens: &[Token]) -> SchemaElements {
    let mut composites = Vec::new();
    let mut enums = Vec::new();
    let mut sets = Vec::new();
    let mut messages = Vec::new();

    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].signal {
            Signal::BeginComposite => {
                let end =
                    find_matching_end(tokens, i, Signal::BeginComposite, Signal::EndComposite);
                composites.push(tokens[i..=end].to_vec());
                i = end + 1;
            }
            Signal::BeginEnum => {
                let end = find_matching_end(tokens, i, Signal::BeginEnum, Signal::EndEnum);
                enums.push(tokens[i..=end].to_vec());
                i = end + 1;
            }
            Signal::BeginSet => {
                let end = find_matching_end(tokens, i, Signal::BeginSet, Signal::EndSet);
                sets.push(tokens[i..=end].to_vec());
                i = end + 1;
            }
            Signal::BeginMessage => {
                let end = find_matching_end(tokens, i, Signal::BeginMessage, Signal::EndMessage);
                messages.push(tokens[i..=end].to_vec());
                i = end + 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    SchemaElements {
        composites,
        enums,
        sets,
        messages,
    }
}

/// The two values of an enum that is a `bool`, by schema name.
pub(crate) struct BoolEnum<'a> {
    pub(crate) no: &'a str,
    pub(crate) yes: &'a str,
    /// The schema says boolean. Otherwise only the value names do: enough for
    /// extra `bool` accessors, not for a DTO to drop the enum and its `NullVal`.
    pub(crate) declared: bool,
    /// The two are its only values, so a `bool` loses none.
    pub(crate) exhaustive: bool,
}

/// The one rule for "this enum is a `bool`": it is named `BooleanType`, or has
/// `semanticType="Boolean"`, or has exactly two values named as a yes/no pair;
/// and one value is 0 (`false`) and one is 1 (`true`). With `Yes` as 0 it is not:
/// every value would read wrong.
pub(crate) fn bool_enum(tokens: &[Token]) -> Option<BoolEnum<'_>> {
    let values: Vec<&Token> = tokens
        .iter()
        .filter(|t| t.signal == Signal::Encoding && t.encoding.constant_value.is_some())
        .collect();
    let valued = |n: u8| {
        let written = |t: &Token| t.encoding.constant_value.as_ref()?.parse::<u8>().ok();
        let token = values.iter().find(|t| written(t) == Some(n))?;
        Some(token.name.as_str())
    };
    let (no, yes) = (valued(0)?, valued(1)?);
    let declared = tokens[0].name == "BooleanType"
        || tokens[0].encoding.semantic_type.as_deref() == Some("Boolean");
    let exhaustive = values.len() == 2;
    let yes_no_pair = exhaustive && is_truthy_name(yes) && is_falsy_name(no);
    let swapped = is_truthy_name(no) || is_falsy_name(yes);
    (yes_no_pair || (declared && !swapped)).then_some(BoolEnum {
        no,
        yes,
        declared,
        exhaustive,
    })
}

impl SchemaElements {
    pub(crate) fn bool_enum(&self, name: &str) -> Option<BoolEnum<'_>> {
        bool_enum(self.enums.iter().find(|e| e[0].name == name)?)
    }

    /// Whether a DTO field of the enum with this schema name is a `bool`
    /// without a mapping that asks for it.
    pub(crate) fn declares_bool(&self, name: &str) -> bool {
        self.bool_enum(name)
            .is_some_and(|b| b.declared && b.exhaustive)
    }
}

fn is_truthy_name(s: &str) -> bool {
    ["true", "t", "yes", "y", "on"]
        .iter()
        .any(|yes| s.eq_ignore_ascii_case(yes))
}

fn is_falsy_name(s: &str) -> bool {
    ["false", "f", "no", "n", "off"]
        .iter()
        .any(|no| s.eq_ignore_ascii_case(no))
}

#[derive(Clone)]
pub(crate) struct MessageStructure {
    pub(crate) name: String,
    pub(crate) id: u16,
    pub(crate) since_version: u16,
    pub(crate) description: Option<String>,
    /// Root fixed-block length in bytes (schema `blockLength` when declared and
    /// larger than the tight field packing, else the computed field span).
    pub(crate) block_length: usize,
    /// The schema's own `blockLength`, or 0.
    pub(crate) declared_block_length: usize,
    pub(crate) fields: Vec<MessageField>,
    pub(crate) groups: Vec<MessageGroup>,
    pub(crate) var_data: Vec<MessageVarData>,
    /// Extension content of the `<message>` element.
    pub(crate) extensions: Extensions,
}

#[derive(Clone)]
pub(crate) struct MessageField {
    pub(crate) name: String,
    /// Dotted path this field is reachable at, for
    /// [`ConversionSelector::FieldPath`](crate::ConversionSelector::FieldPath):
    /// `"Message.field"` at message level, `"Message.group.field"` inside a
    /// group, one segment per nesting level below that. Stamped by
    /// [`parse_message_structure`], because the field parser has no message
    /// context.
    pub(crate) path: String,
    pub(crate) id: Option<u16>,
    pub(crate) offset: usize,
    pub(crate) presence: Presence,
    pub(crate) since_version: u16,
    pub(crate) null_value: Option<u64>,
    pub(crate) min_value: Option<u64>,
    pub(crate) max_value: Option<u64>,
    /// Whether `min_value` is the schema's `minValue`, not the SBE default
    /// ([`crate::Encoding::min_value_declared`]).
    pub(crate) min_value_declared: bool,
    /// Whether `max_value` is the schema's `maxValue`, not the SBE default.
    pub(crate) max_value_declared: bool,
    pub(crate) description: Option<String>,
    pub(crate) deprecated: Option<u16>,
    pub(crate) semantic_type: Option<String>,
    pub(crate) constant_value: Option<String>,
    /// [`crate::Encoding::char_length_dropped`].
    pub(crate) char_length_dropped: bool,
    /// Epoch for timestamp fields (e.g. `"unix"`); feeds `MetaAttribute::Epoch`.
    pub(crate) epoch: Option<String>,
    /// Time unit (e.g. `"nanosecond"`); feeds `MetaAttribute::TimeUnit`.
    pub(crate) time_unit: Option<String>,
    /// Character encoding for fixed char arrays (e.g. `"ASCII"`).
    pub(crate) character_encoding: Option<String>,
    /// The `<type>` alias a primitive field was declared with (`Timestamp`
    /// for `type="Timestamp"`); `None` for a built-in primitive or a
    /// composite, enum or set field, whose name is in [`FieldType`].
    pub(crate) type_alias: Option<String>,
    pub(crate) field_type: FieldType,
    /// Extension content of the `<field>` element.
    pub(crate) extensions: Extensions,
}

#[derive(Clone)]
pub(crate) enum FieldType {
    Primitive(PrimitiveType, Option<usize>),
    Composite {
        name: String,
        size: usize,
    },
    Enum {
        name: String,
        encoding_type: PrimitiveType,
    },
    Set {
        name: String,
        encoding_type: PrimitiveType,
    },
}

impl FieldType {
    pub(crate) fn size(&self) -> usize {
        match self {
            Self::Primitive(p, length) => p.size() * length.unwrap_or(1),
            Self::Composite { size, .. } => *size,
            Self::Enum { encoding_type, .. } | Self::Set { encoding_type, .. } => {
                encoding_type.size()
            }
        }
    }

    pub(crate) fn rust_type_name(&self) -> String {
        match self {
            Self::Primitive(p, length) => {
                let base = rust_type(*p);
                if let Some(len) = length {
                    format!("[{}; {}]", base, len)
                } else {
                    base.to_string()
                }
            }
            Self::Composite { name, .. } | Self::Enum { name, .. } | Self::Set { name, .. } => {
                to_pascal_case(name)
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct MessageGroup {
    pub(crate) name: String,
    pub(crate) since_version: u16,
    pub(crate) deprecated: Option<u16>,
    pub(crate) description: Option<String>,
    pub(crate) dimension_type: String,
    pub(crate) fields: Vec<MessageField>,
    pub(crate) groups: Vec<MessageGroup>,
    pub(crate) var_data: Vec<MessageVarData>,
    pub(crate) block_length: usize,
    /// The schema's own `blockLength`, or 0.
    pub(crate) declared_block_length: usize,
    /// Extension content of the `<group>` element.
    pub(crate) extensions: Extensions,
}

/// End of the last fixed field. A constant takes no space, even when its type
/// (not the field) declares it, so it ends at its own offset, as in sbe-tool.
pub(crate) fn fixed_extent(fields: &[MessageField]) -> usize {
    let size = |f: &MessageField| match f.presence {
        Presence::Constant => 0,
        Presence::Required | Presence::Optional => f.field_type.size(),
    };
    fields.iter().map(|f| f.offset + size(f)).max().unwrap_or(0)
}

/// Block length for an encoder projected to an older acting version.
///
/// The schema's `blockLength` when it declares one (`declared` is 0 when not): a
/// codec built at that version refuses a shorter block. Otherwise the end of the
/// last retained field.
fn projected_block_length(retained: &[MessageField], declared: usize) -> usize {
    fixed_extent(retained).max(declared)
}

/// The `blockLength` a resolved message or group token declares, or 0.
fn declared_block_length(token: &Token) -> usize {
    if token.encoding.offset_computed {
        return 0;
    }
    token.encoding.offset.unwrap_or(0)
}

impl MessageGroup {
    /// Encoder view at `encode_version`: drop members with `sinceVersion`
    /// above that version (they occupy zero bytes on the older wire). A
    /// declared `blockLength` stays; see [`projected_block_length`].
    pub(crate) fn for_encode(&self, encode_version: u16) -> Self {
        let fields: Vec<MessageField> = self
            .fields
            .iter()
            .filter(|f| f.since_version <= encode_version)
            .cloned()
            .collect();
        let groups: Vec<MessageGroup> = self
            .groups
            .iter()
            .filter(|g| g.since_version <= encode_version)
            .map(|g| g.for_encode(encode_version))
            .collect();
        let var_data: Vec<MessageVarData> = self
            .var_data
            .iter()
            .filter(|vd| vd.since_version <= encode_version)
            .cloned()
            .collect();
        Self {
            block_length: projected_block_length(&fields, self.declared_block_length),
            fields,
            groups,
            var_data,
            ..self.clone()
        }
    }

    /// Block length effective at runtime: the max of the schema-declared
    /// `blockLength` and the tight span of the group's fixed fields.
    pub(crate) fn effective_block_length(&self) -> usize {
        self.block_length.max(fixed_extent(&self.fields))
    }

    /// Entries have nested groups or var-data, so there is no constant stride:
    /// `entry_at` is not available and the iterator is poisoned on error.
    pub(crate) const fn has_dynamic_entries(&self) -> bool {
        !self.groups.is_empty() || !self.var_data.is_empty()
    }

    /// Constant stride: every entry is exactly `ENTRY_BLOCK_LENGTH` bytes.
    pub(crate) fn has_fixed_stride(&self) -> bool {
        !self.has_dynamic_entries()
    }
}

impl MessageStructure {
    /// Encoder view at `encode_version`: drop members with `sinceVersion`
    /// above that version so the encoder writes that acting version's layout
    /// (later nested groups are omitted entirely, not written as count-zero).
    pub(crate) fn for_encode(&self, encode_version: u16) -> Self {
        let fields: Vec<MessageField> = self
            .fields
            .iter()
            .filter(|f| f.since_version <= encode_version)
            .cloned()
            .collect();
        let groups: Vec<MessageGroup> = self
            .groups
            .iter()
            .filter(|g| g.since_version <= encode_version)
            .map(|g| g.for_encode(encode_version))
            .collect();
        let var_data: Vec<MessageVarData> = self
            .var_data
            .iter()
            .filter(|vd| vd.since_version <= encode_version)
            .cloned()
            .collect();
        Self {
            block_length: projected_block_length(&fields, self.declared_block_length),
            fields,
            groups,
            var_data,
            ..self.clone()
        }
    }

    /// The message has groups or var-data beyond its fixed block.
    pub(crate) const fn has_tails(&self) -> bool {
        !self.groups.is_empty() || !self.var_data.is_empty()
    }

    /// No tails: the message body is exactly its fixed block.
    pub(crate) fn is_fixed(&self) -> bool {
        !self.has_tails()
    }
}

#[derive(Clone)]
pub(crate) struct MessageVarData {
    pub(crate) name: String,
    pub(crate) since_version: u16,
    pub(crate) deprecated: Option<u16>,
    pub(crate) description: Option<String>,
    pub(crate) type_name: String,
    pub(crate) max_length: Option<usize>,
    pub(crate) character_encoding: Option<String>,
    /// Extension content of the `<data>` element.
    pub(crate) extensions: Extensions,
}

pub(crate) fn parse_message_structure(
    tokens: &[Token],
    elements: &SchemaElements,
) -> MessageStructure {
    let begin_token = &tokens[0];
    let name = begin_token.name.clone();
    let id = begin_token.id.unwrap_or(0);
    let description = begin_token.encoding.description.clone();
    // Populated by `resolve_message_offsets` (max of computed field span and
    // any schema-declared blockLength padding).
    let block_length = begin_token.encoding.offset.unwrap_or(0);

    let mut fields = Vec::new();
    let mut groups = Vec::new();
    let mut var_data = Vec::new();

    let mut i = 1;
    let end_limit = tokens.len() - 1;
    while i < end_limit {
        match tokens[i].signal {
            Signal::BeginField => {
                let end = find_matching_end(tokens, i, Signal::BeginField, Signal::EndField);
                let f = parse_field_structure(&tokens[i..=end], elements);
                fields.push(f);
                i = end + 1;
            }
            Signal::BeginGroup => {
                let end = find_matching_end(tokens, i, Signal::BeginGroup, Signal::EndGroup);
                let g = parse_group_structure(&tokens[i..=end], elements);
                groups.push(g);
                i = end + 1;
            }
            Signal::BeginVarData => {
                let end = find_matching_end(tokens, i, Signal::BeginVarData, Signal::EndVarData);
                let vd = parse_vardata_structure(&tokens[i..=end]);
                var_data.push(vd);
                i = end + 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    // Stamp `FieldPath` paths now that the owning message name is known. The
    // field parser has no message context, so doing it here is what makes
    // `ConversionSelector::FieldPath` resolvable at all.
    for f in &mut fields {
        f.path = format!("{name}.{}", f.name);
    }
    for g in &mut groups {
        stamp_group_field_paths(g, &name);
    }

    MessageStructure {
        name,
        id,
        since_version: begin_token.encoding.since_version,
        description,
        block_length,
        declared_block_length: declared_block_length(begin_token),
        fields,
        groups,
        var_data,
        extensions: begin_token.extensions.clone(),
    }
}

/// Recursively stamp `Message.group[.group…].field` onto a group's fields.
fn stamp_group_field_paths(group: &mut MessageGroup, prefix: &str) {
    let scope = format!("{prefix}.{}", group.name);
    for f in &mut group.fields {
        f.path = format!("{scope}.{}", f.name);
    }
    for nested in &mut group.groups {
        stamp_group_field_paths(nested, &scope);
    }
}

pub(crate) fn parse_field_structure(tokens: &[Token], elements: &SchemaElements) -> MessageField {
    let begin = &tokens[0];
    let name = begin.name.clone();
    let id = begin.id;
    let offset = begin.encoding.offset.unwrap_or(0);
    let presence = begin.encoding.presence;
    let since_version = begin.encoding.since_version;
    let null_value = begin.encoding.null_value;
    let min_value = begin.encoding.min_value;
    let max_value = begin.encoding.max_value;
    let min_value_declared = begin.encoding.min_value_declared;
    let max_value_declared = begin.encoding.max_value_declared;
    let description = begin.encoding.description.clone();
    let deprecated = begin.encoding.deprecated;
    let semantic_type = begin.encoding.semantic_type.clone();
    let constant_value = begin.encoding.constant_value.clone();
    let epoch = begin.encoding.epoch.clone();
    let time_unit = begin.encoding.time_unit.clone();
    let character_encoding = begin.encoding.character_encoding.clone();
    let type_alias = begin.encoding.referenced_type.clone();

    let field_type = if tokens.len() > 2 {
        let inner_signal = tokens[1].signal;
        let inner_name = tokens[1].name.clone();
        match inner_signal {
            Signal::BeginComposite => {
                let size = elements
                    .composites
                    .iter()
                    .find(|c| c[0].name == inner_name)
                    .and_then(|c| c[0].encoding.offset)
                    .unwrap_or(0);
                FieldType::Composite {
                    name: inner_name,
                    size,
                }
            }
            Signal::BeginEnum => {
                let encoding_type = tokens[1]
                    .encoding
                    .primitive_type
                    .unwrap_or(PrimitiveType::UInt8);
                FieldType::Enum {
                    name: inner_name,
                    encoding_type,
                }
            }
            Signal::BeginSet => {
                let encoding_type = tokens[1]
                    .encoding
                    .primitive_type
                    .unwrap_or(PrimitiveType::UInt8);
                FieldType::Set {
                    name: inner_name,
                    encoding_type,
                }
            }
            _ => FieldType::Primitive(
                begin
                    .encoding
                    .primitive_type
                    .unwrap_or(PrimitiveType::UInt8),
                begin.encoding.length,
            ),
        }
    } else {
        FieldType::Primitive(
            begin
                .encoding
                .primitive_type
                .unwrap_or(PrimitiveType::UInt8),
            begin.encoding.length,
        )
    };

    MessageField {
        name,
        // Stamped with the owning message/group path by `parse_message_structure`.
        path: String::new(),
        id,
        offset,
        presence,
        since_version,
        null_value,
        min_value,
        max_value,
        min_value_declared,
        max_value_declared,
        description,
        deprecated,
        semantic_type,
        constant_value,
        char_length_dropped: begin.encoding.char_length_dropped,
        epoch,
        time_unit,
        character_encoding,
        type_alias,
        field_type,
        extensions: begin.extensions.clone(),
    }
}

pub(crate) fn parse_group_structure(tokens: &[Token], elements: &SchemaElements) -> MessageGroup {
    let begin = &tokens[0];
    let name = begin.name.clone();
    let since_version = begin.encoding.since_version;
    let deprecated = begin.encoding.deprecated;
    let description = begin.encoding.description.clone();
    let block_length = begin.encoding.offset.unwrap_or(0);

    let mut dimension_type = "groupSizeEncoding".to_string();
    let mut fields = Vec::new();
    let mut groups = Vec::new();
    let mut var_data = Vec::new();

    let mut i = 1;
    if tokens[i].signal == Signal::BeginComposite {
        dimension_type = tokens[i].name.clone();
        let dim_end = find_matching_end(tokens, i, Signal::BeginComposite, Signal::EndComposite);
        i = dim_end + 1;
    }

    let end_limit = tokens.len() - 1;
    while i < end_limit {
        match tokens[i].signal {
            Signal::BeginField => {
                let end = find_matching_end(tokens, i, Signal::BeginField, Signal::EndField);
                fields.push(parse_field_structure(&tokens[i..=end], elements));
                i = end + 1;
            }
            Signal::BeginGroup => {
                let end = find_matching_end(tokens, i, Signal::BeginGroup, Signal::EndGroup);
                groups.push(parse_group_structure(&tokens[i..=end], elements));
                i = end + 1;
            }
            Signal::BeginVarData => {
                let end = find_matching_end(tokens, i, Signal::BeginVarData, Signal::EndVarData);
                var_data.push(parse_vardata_structure(&tokens[i..=end]));
                i = end + 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    MessageGroup {
        name,
        since_version,
        deprecated,
        description,
        dimension_type,
        fields,
        groups,
        var_data,
        block_length,
        declared_block_length: declared_block_length(begin),
        extensions: begin.extensions.clone(),
    }
}

pub(crate) fn parse_vardata_structure(tokens: &[Token]) -> MessageVarData {
    let begin = &tokens[0];
    let name = begin.name.clone();
    let since_version = begin.encoding.since_version;
    let deprecated = begin.encoding.deprecated;
    let description = begin.encoding.description.clone();

    let mut type_name = "varDataEncoding".to_string();
    let mut max_length = None;
    // characterEncoding is declared on the <data> element, not the composite.
    let mut character_encoding = begin.encoding.character_encoding.clone();
    if tokens.len() > 2 && tokens[1].signal == Signal::BeginComposite {
        type_name = tokens[1].name.clone();
        // The composite's own members (not a nested type's tokens): the length
        // field's max_value and any characterEncoding declaration.
        let comp_end = find_matching_end(tokens, 1, Signal::BeginComposite, Signal::EndComposite);
        let comp = &tokens[1..=comp_end];
        for member in parse_composite_members(comp) {
            let token = &comp[member.token_index];
            if member.name == "length" {
                max_length = token.encoding.max_value.map(|v| v as usize);
            }
            if character_encoding.is_none() {
                character_encoding = token.encoding.character_encoding.clone();
            }
        }
    }

    MessageVarData {
        name,
        since_version,
        deprecated,
        description,
        type_name,
        max_length,
        character_encoding,
        extensions: begin.extensions.clone(),
    }
}

pub(crate) const fn rust_type(prim: PrimitiveType) -> &'static str {
    match prim {
        PrimitiveType::Char => "u8",
        PrimitiveType::Int8 => "i8",
        PrimitiveType::UInt8 => "u8",
        PrimitiveType::Int16 => "i16",
        PrimitiveType::UInt16 => "u16",
        PrimitiveType::Int32 => "i32",
        PrimitiveType::UInt32 => "u32",
        PrimitiveType::Int64 => "i64",
        PrimitiveType::UInt64 => "u64",
        PrimitiveType::Float => "f32",
        PrimitiveType::Double => "f64",
    }
}

pub(crate) struct CompositeMember {
    pub(crate) name: String,
    /// Index of the member's own `BeginField` in the composite's tokens. Look a
    /// member's token up here, never by name: a nested type's tokens (an enum
    /// value, an inner composite's member) can share the name.
    pub(crate) token_index: usize,
    pub(crate) offset: usize,
    pub(crate) since_version: u16,
    pub(crate) description: Option<String>,
    pub(crate) member_type: MemberType,
}

#[derive(Clone)]
pub(crate) enum MemberType {
    Primitive {
        prim: PrimitiveType,
        length: Option<usize>,
        presence: Presence,
        constant_value: Option<String>,
        /// Schema `nullValue` for a `presence="optional"` member (e.g. a
        /// Decimal composite's `mantissa`). `None` when presence isn't
        /// optional, or optional with no explicit nullValue (defaults to 0
        /// at the point of use, matching top-level optional fields).
        null_value: Option<u64>,
    },
    Composite {
        name: String,
        size: usize,
    },
    Enum {
        name: String,
        encoding_type: PrimitiveType,
    },
    Set {
        name: String,
        encoding_type: PrimitiveType,
    },
}

pub(crate) fn parse_composite_members(tokens: &[Token]) -> Vec<CompositeMember> {
    let mut members = Vec::new();
    let mut i = 1;
    let end_limit = tokens.len() - 1;
    while i < end_limit {
        if tokens[i].signal == Signal::BeginField {
            let name = tokens[i].name.clone();
            let offset = tokens[i].encoding.offset.unwrap_or(0);
            let since_version = tokens[i].encoding.since_version;
            let description = tokens[i].encoding.description.clone();
            let presence = tokens[i].encoding.presence;
            let constant_value = tokens[i].encoding.constant_value.clone();
            // A variable-length member has no bytes in the composite, whether or
            // not the schema wrote `length="0"`.
            let length = if tokens[i].encoding.is_variable_length {
                Some(0)
            } else {
                tokens[i].encoding.length
            };

            let member_type = if i + 2 < tokens.len()
                && tokens[i + 1].signal == Signal::BeginComposite
            {
                let comp_name = tokens[i + 1].name.clone();
                // Prefer resolved composite size on BeginComposite; fall back to
                // scanning nested field tokens (nested `<ref>` clones can lag).
                let size = tokens[i + 1]
                    .encoding
                    .offset
                    .filter(|&s| s > 0)
                    .unwrap_or_else(|| {
                        let end = find_matching_end(
                            tokens,
                            i + 1,
                            Signal::BeginComposite,
                            Signal::EndComposite,
                        );
                        let mut sz = 0usize;
                        let mut j = i + 2;
                        while j < end {
                            if tokens[j].signal == Signal::BeginField {
                                if tokens[j].encoding.presence != Presence::Constant
                                    && !tokens[j].encoding.is_variable_length
                                {
                                    let prim_sz =
                                        tokens[j].encoding.primitive_type.map_or(0, |p| p.size());
                                    let len = tokens[j].encoding.length.unwrap_or(1);
                                    // Nested type (enum/set/composite) size from encoding type.
                                    let nested = if j + 1 < end {
                                        match tokens[j + 1].signal {
                                            Signal::BeginEnum | Signal::BeginSet => tokens[j + 1]
                                                .encoding
                                                .primitive_type
                                                .map_or(0, |p| p.size()),
                                            Signal::BeginComposite => {
                                                tokens[j + 1].encoding.offset.unwrap_or(0)
                                            }
                                            _ => prim_sz * len,
                                        }
                                    } else {
                                        prim_sz * len
                                    };
                                    sz += if nested > 0 { nested } else { prim_sz * len };
                                }
                                j = find_matching_end(
                                    tokens,
                                    j,
                                    Signal::BeginField,
                                    Signal::EndField,
                                ) + 1;
                            } else {
                                j += 1;
                            }
                        }
                        sz
                    });
                MemberType::Composite {
                    name: comp_name,
                    size,
                }
            } else if i + 2 < tokens.len() && tokens[i + 1].signal == Signal::BeginEnum {
                let enum_name = tokens[i + 1].name.clone();
                let encoding_type = tokens[i + 1]
                    .encoding
                    .primitive_type
                    .unwrap_or(PrimitiveType::UInt8);
                MemberType::Enum {
                    name: enum_name,
                    encoding_type,
                }
            } else if i + 2 < tokens.len() && tokens[i + 1].signal == Signal::BeginSet {
                let set_name = tokens[i + 1].name.clone();
                let encoding_type = tokens[i + 1]
                    .encoding
                    .primitive_type
                    .unwrap_or(PrimitiveType::UInt8);
                MemberType::Set {
                    name: set_name,
                    encoding_type,
                }
            } else {
                let prim = tokens[i]
                    .encoding
                    .primitive_type
                    .unwrap_or(PrimitiveType::UInt8);
                MemberType::Primitive {
                    prim,
                    length,
                    presence,
                    constant_value,
                    null_value: tokens[i].encoding.null_value,
                }
            };

            members.push(CompositeMember {
                name,
                token_index: i,
                offset,
                since_version,
                description,
                member_type,
            });

            let end = find_matching_end(tokens, i, Signal::BeginField, Signal::EndField);
            i = end + 1;
        } else {
            i += 1;
        }
    }
    members
}

pub(crate) fn get_dimension_info(
    elements: &SchemaElements,
    dim_type: &str,
) -> (String, usize, String, String) {
    let raw_name = dim_type;
    let name = to_pascal_case(raw_name);
    let mut size = 4;
    let mut bl = "block_length".to_string();
    let mut num = "num_in_group".to_string();
    if let Some(comp) = elements.composites.iter().find(|c| c[0].name == raw_name) {
        size = comp[0].encoding.offset.unwrap_or(4);
        let members = parse_composite_members(comp);
        for m in members {
            if m.name == "blockLength" {
                bl = to_snake_case(&m.name);
            } else if m.name == "numInGroup" {
                num = to_snake_case(&m.name);
            }
        }
    }
    (name, size, bl, num)
}

/// Returns (offset, size, primitive) of the numInGroup field within a dimension
/// composite. The primitive drives the encoder's `count` parameter width so a
/// schema whose dimensionType declares numInGroup as uint32 (e.g. a venue's
/// default `groupSizeEncoding`) writes all 4 bytes, not just 2.
pub(crate) fn get_dim_num_layout(
    elements: &SchemaElements,
    dim_type: &str,
) -> (usize, usize, PrimitiveType) {
    let raw_name = dim_type;
    let mut offset = 2;
    let mut size = 2;
    let mut prim = PrimitiveType::UInt16;
    if let Some(comp) = elements.composites.iter().find(|c| c[0].name == raw_name) {
        let members = parse_composite_members(comp);
        for m in members {
            if m.name == "numInGroup" {
                offset = m.offset;
                if let MemberType::Primitive {
                    prim: p, length, ..
                } = &m.member_type
                {
                    prim = *p;
                    size = p.size() * length.unwrap_or(1);
                }
            }
        }
    }
    (offset, size, prim)
}

/// The `maxValue` a dimension composite declares for `numInGroup`, when it is
/// below the count type's own maximum. `None`: the count type's maximum is the
/// limit (no `maxValue`, or one the type cannot exceed anyway). The resolved
/// default (`uint16` → 65534) is not a declaration and does not count.
pub(crate) fn get_dim_num_declared_max(elements: &SchemaElements, dim_type: &str) -> Option<u64> {
    let (_, _, prim) = get_dim_num_layout(elements, dim_type);
    let comp = elements.composites.iter().find(|c| c[0].name == dim_type)?;
    // The member get_dim_num_layout reads, by position: not any token so named.
    let member = parse_composite_members(comp)
        .into_iter()
        .find(|m| m.name == "numInGroup")?;
    let token = &comp[member.token_index];
    let max = token
        .encoding
        .max_value
        .filter(|_| token.encoding.max_value_declared)?;
    (max < prim.unsigned_max()?).then_some(max)
}

/// Returns (offset, size, primitive) of the blockLength field within a
/// dimension composite. Dimension members may be reordered, padded, and use
/// any unsigned integer width supported by SBE.
pub(crate) fn get_dim_block_layout(
    elements: &SchemaElements,
    dim_type: &str,
) -> (usize, usize, PrimitiveType) {
    let mut offset = 0;
    let mut size = 2;
    let mut prim = PrimitiveType::UInt16;
    if let Some(comp) = elements
        .composites
        .iter()
        .find(|composite| composite[0].name == dim_type)
    {
        for member in parse_composite_members(comp) {
            if member.name == "blockLength" {
                offset = member.offset;
                if let MemberType::Primitive {
                    prim: primitive,
                    length,
                    ..
                } = member.member_type
                {
                    prim = primitive;
                    size = primitive.size() * length.unwrap_or(1);
                }
            }
        }
    }
    (offset, size, prim)
}

pub(crate) fn get_vardata_info(
    elements: &SchemaElements,
    type_name: &str,
) -> (String, usize, String, PrimitiveType) {
    let raw_name = type_name;
    let name = to_pascal_case(raw_name);
    let mut size = 4;
    let mut len_field = "length".to_string();
    let mut prim = PrimitiveType::UInt32;
    if let Some(comp) = elements.composites.iter().find(|c| c[0].name == raw_name) {
        let members = parse_composite_members(comp);
        for m in members {
            if m.name == "length" {
                len_field = to_snake_case(&m.name);
                if let MemberType::Primitive { prim: p, .. } = m.member_type {
                    prim = p;
                }
            }
            if m.name == "varData" {
                size = m.offset;
            }
        }
    }
    (name, size, len_field, prim)
}

/// The var-data composite `ident` built from the `[u8; prefix]` named `bytes`
/// in the generated code. A composite that also has fixed uses keeps its
/// `varData` member, so the prefix is zero-padded to the composite's size.
pub(crate) fn vardata_header_expr(
    elements: &SchemaElements,
    type_name: &str,
    ident: &syn::Ident,
) -> proc_macro2::TokenStream {
    let prefix = get_vardata_info(elements, type_name).1;
    let size = elements
        .composites
        .iter()
        .find(|c| c[0].name == type_name)
        .and_then(|c| c[0].encoding.offset)
        .unwrap_or(prefix);
    if size <= prefix {
        return quote::quote!(#ident(bytes));
    }
    let size = proc_macro2::Literal::usize_unsuffixed(size);
    let prefix = proc_macro2::Literal::usize_unsuffixed(prefix);
    quote::quote!({
        let mut padded = [0u8; #size];
        padded[..#prefix].copy_from_slice(&bytes);
        #ident(padded)
    })
}

/// Name of the concrete decoder stage entered after consuming tail component `i`.
/// `stage_prefix` is the owner decoder's name (e.g. `CarDecoder` or
/// `BidsEntryDecoder`); the final component yields `{prefix}Complete`, earlier
/// ones yield `{prefix}After{FieldPascal}`.
pub(crate) fn decoder_stage_after_ident(
    stage_prefix: &str,
    field_pascal: &str,
    i: usize,
    total_tail: usize,
    span: proc_macro2::Span,
) -> syn::Ident {
    if i == total_tail - 1 {
        syn::Ident::new(&format!("{stage_prefix}Complete"), span)
    } else {
        syn::Ident::new(&format!("{stage_prefix}After{field_pascal}"), span)
    }
}

/// The var-data whose length prefix always follows an entry's block, when
/// `offset + block length + prefix` cannot overflow: a slice is at most
/// `isize::MAX` bytes and the block length at most 16 bits, on 32-bit targets
/// too. Such a group tests the block and that prefix together.
pub(crate) fn var_data_after_short_block<'g>(
    g: &'g MessageGroup,
    elements: &SchemaElements,
) -> Option<&'g MessageVarData> {
    let (_, block_length_size, _) = get_dim_block_layout(elements, &g.dimension_type);
    g.var_data
        .first()
        .filter(|vd| g.groups.is_empty() && vd.since_version == 0 && block_length_size <= 2)
}

/// Size of the group header or length prefix that always follows an entry's
/// block, when `offset + block length + size` cannot overflow: see
/// [`var_data_after_short_block`].
pub(crate) fn header_after_short_block(
    g: &MessageGroup,
    elements: &SchemaElements,
) -> Option<usize> {
    let Some(nested) = g.groups.first() else {
        let vd = var_data_after_short_block(g, elements)?;
        return Some(get_vardata_info(elements, &vd.type_name).1);
    };
    let (_, block_length_size, _) = get_dim_block_layout(elements, &g.dimension_type);
    (nested.since_version == 0 && block_length_size <= 2)
        .then(|| get_dimension_info(elements, &nested.dimension_type).1)
}

/// One tail group component of an owner (message or entry), resolved for codegen.
pub(crate) struct OwnerTailGroup {
    pub(crate) name: String,
    pub(crate) accessor_snake: String,
    pub(crate) field_pascal: String,
    pub(crate) group_decoder_ident: String,
    pub(crate) entry_decoder_ident: String,
    /// Entries carry nested groups or var-data, so the group has no constant
    /// stride: it decodes entry lengths as it walks, and can therefore be
    /// poisoned by a malformed entry.
    pub(crate) entries_have_tails: bool,
    /// Size of the length prefix right after an entry's block: see
    /// [`var_data_after_short_block`].
    pub(crate) first_prefix_size: Option<usize>,
    /// Schema `sinceVersion`. Below this acting version the group occupies
    /// zero bytes and is immediately complete (empty, no dimension header).
    pub(crate) since_version: u16,
    pub(crate) deprecated: Option<u16>,
}

/// One tail var-data component of an owner, resolved for codegen.
pub(crate) struct OwnerTailVarData {
    pub(crate) accessor_snake: String,
    pub(crate) field_pascal: String,
    pub(crate) prefix_size: usize,
    pub(crate) len_type: PrimitiveType,
    pub(crate) max_length: Option<usize>,
    pub(crate) name: String,
    pub(crate) character_encoding: Option<String>,
    /// Schema `sinceVersion`. Below this acting version the field returns an
    /// empty slice without advancing.
    pub(crate) since_version: u16,
    pub(crate) deprecated: Option<u16>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Encoding;

    fn token(name: &str, signal: Signal, encoding: Encoding) -> Token {
        Token {
            id: None,
            name: name.to_string(),
            signal,
            encoding,
            span: None,
            extensions: Default::default(),
        }
    }

    fn fixed_field(offset: usize, size: usize, since_version: u16) -> MessageField {
        MessageField {
            name: "f".into(),
            path: "M.f".into(),
            id: None,
            offset,
            presence: Presence::Required,
            since_version,
            null_value: None,
            min_value: None,
            max_value: None,
            min_value_declared: false,
            max_value_declared: false,
            description: None,
            deprecated: None,
            semantic_type: None,
            constant_value: None,
            char_length_dropped: false,
            epoch: None,
            time_unit: None,
            character_encoding: None,
            type_alias: None,
            field_type: FieldType::Primitive(PrimitiveType::Char, Some(size)),
            extensions: Extensions::default(),
        }
    }

    #[test]
    fn projected_block_length_keeps_declared_trailing_padding() {
        // v2 layout: 8-byte field at 0, 4-byte field added in v2 at 8, then
        // 4 bytes of declared padding (blockLength 16 > extent 12).
        let all = vec![fixed_field(0, 8, 0), fixed_field(8, 4, 2)];
        // Nothing dropped: the schema's own blockLength wins.
        assert_eq!(projected_block_length(&all, 16), 16);
        // v1 encoder: the v2 field goes, the declared length stays, as in sbe-tool.
        let retained = vec![all[0].clone()];
        assert_eq!(projected_block_length(&retained, 16), 16);
        assert_eq!(projected_block_length(&retained, 12), 12);
        // None declared: the retained fields' tight extent.
        assert_eq!(projected_block_length(&retained, 0), 8);
    }

    #[test]
    fn constant_fields_take_no_block_space() {
        // group-with-constant-fields.xml: two 1-byte fields, then a uint16
        // constant resolved at offset 2. sbe-tool's entry blockLength is 2.
        let mut constant = fixed_field(2, 2, 0);
        constant.presence = Presence::Constant;
        let fields = vec![fixed_field(0, 1, 0), fixed_field(1, 1, 0), constant];
        assert_eq!(fixed_extent(&fields), 2);
    }

    #[test]
    fn unresolved_nested_composite_size_falls_back_to_member_scan() {
        let primitive = Encoding {
            primitive_type: Some(PrimitiveType::UInt16),
            length: Some(2),
            ..Encoding::default()
        };
        let tokens = vec![
            token("Outer", Signal::BeginComposite, Encoding::default()),
            token("nested", Signal::BeginField, Encoding::default()),
            token("Inner", Signal::BeginComposite, Encoding::default()),
            token("values", Signal::BeginField, primitive),
            token("values", Signal::Encoding, Encoding::default()),
            token("values", Signal::EndField, Encoding::default()),
            token("Inner", Signal::EndComposite, Encoding::default()),
            token("nested", Signal::EndField, Encoding::default()),
            token("Outer", Signal::EndComposite, Encoding::default()),
        ];

        let members = parse_composite_members(&tokens);

        assert_eq!(members.len(), 1);
        assert!(matches!(
            members[0].member_type,
            MemberType::Composite { size: 4, .. }
        ));
    }

    fn enum_elements(
        name: &str,
        semantic_type: Option<&str>,
        values: &[(&str, u16)],
    ) -> SchemaElements {
        let mut enum_tokens = vec![token(
            name,
            Signal::BeginEnum,
            Encoding {
                semantic_type: semantic_type.map(str::to_string),
                ..Encoding::default()
            },
        )];
        enum_tokens.extend(values.iter().map(|&(value, disc)| {
            token(
                value,
                Signal::Encoding,
                Encoding {
                    presence: crate::ir::Presence::Constant,
                    constant_value: Some(disc.to_string()),
                    ..Encoding::default()
                },
            )
        }));
        enum_tokens.push(token(name, Signal::EndEnum, Encoding::default()));
        SchemaElements {
            composites: Vec::new(),
            enums: vec![enum_tokens],
            sets: Vec::new(),
            messages: Vec::new(),
        }
    }

    #[test]
    fn bool_enum_detection_covers_names_semantics_and_value_pairs() {
        let ordinary = enum_elements("Enabled", None, &[("Yes", 1), ("No", 0)]);
        assert!(ordinary.bool_enum("Enabled").is_some());
        assert!(!ordinary.declares_bool("Enabled"));
        assert!(ordinary.bool_enum("Other").is_none());

        // A name that contradicts its value: as a `bool` it would read wrong.
        for semantic_type in [None, Some("Boolean")] {
            for values in [&[("Yes", 0), ("No", 1)], &[("false", 1), ("On", 0)]] {
                let reversed = enum_elements("Active", semantic_type, values);
                assert!(reversed.bool_enum("Active").is_none(), "{values:?}");
            }
        }

        let non_boolean = enum_elements("Side", None, &[("Buy", 0), ("Sell", 1)]);
        assert!(non_boolean.bool_enum("Side").is_none());

        for semantic_type in [None, Some("Boolean")] {
            let other_values = enum_elements("Choice", semantic_type, &[("Yes", 5), ("No", 3)]);
            assert!(other_values.bool_enum("Choice").is_none());
        }

        let semantic = enum_elements("Flag", Some("Boolean"), &[("Off", 0), ("On", 1)]);
        assert!(semantic.declares_bool("Flag"));
        assert!(
            semantic
                .bool_enum("Flag")
                .is_some_and(|b| b.no == "Off" && b.yes == "On")
        );

        let canonical = enum_elements("BooleanType", None, &[("Zero", 0), ("One", 1)]);
        assert!(canonical.declares_bool("BooleanType"));
    }

    fn dimension_elements(members: &[(&str, usize, PrimitiveType)], size: usize) -> SchemaElements {
        let mut tokens = vec![token(
            "groupSizeEncoding",
            Signal::BeginComposite,
            Encoding {
                offset: Some(size),
                ..Encoding::default()
            },
        )];
        for &(name, offset, prim) in members {
            tokens.push(token(
                name,
                Signal::BeginField,
                Encoding {
                    primitive_type: Some(prim),
                    offset: Some(offset),
                    ..Encoding::default()
                },
            ));
            tokens.push(token(name, Signal::EndField, Encoding::default()));
        }
        tokens.push(token(
            "groupSizeEncoding",
            Signal::EndComposite,
            Encoding::default(),
        ));
        SchemaElements {
            composites: vec![tokens],
            enums: Vec::new(),
            sets: Vec::new(),
            messages: Vec::new(),
        }
    }

    #[test]
    fn dimension_layout_ignores_padding_names_that_contain_required_substrings() {
        // `account` contains "count"; `countPadding` / `blockLengthPadding`
        // contain the required member names. Substring matching would pick
        // the later padding field and emit the wrong wire offsets.
        let elements = dimension_elements(
            &[
                ("blockLength", 0, PrimitiveType::UInt16),
                ("numInGroup", 2, PrimitiveType::UInt16),
                ("account", 4, PrimitiveType::UInt32),
                ("countPadding", 8, PrimitiveType::UInt16),
                ("blockLengthPadding", 10, PrimitiveType::UInt16),
            ],
            12,
        );
        let (num_off, num_size, num_prim) = get_dim_num_layout(&elements, "groupSizeEncoding");
        assert_eq!(
            (num_off, num_size, num_prim),
            (2, 2, PrimitiveType::UInt16),
            "numInGroup must stay at offset 2, not a later *count* padding field"
        );
        let (bl_off, bl_size, bl_prim) = get_dim_block_layout(&elements, "groupSizeEncoding");
        assert_eq!(
            (bl_off, bl_size, bl_prim),
            (0, 2, PrimitiveType::UInt16),
            "blockLength must stay at offset 0, not a later *blockLength* padding field"
        );
        let (_, _, bl_name, num_name) = get_dimension_info(&elements, "groupSizeEncoding");
        assert_eq!(bl_name, "block_length");
        assert_eq!(num_name, "num_in_group");
    }
}
