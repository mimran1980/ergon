//! Parse `<message>` and its field / group / data children.

use std::collections::HashSet;

use roxmltree::Node;

use super::attr::GrammarAttr;

use crate::ir::{Encoding, Presence, PrimitiveType, Signal, Token};

use super::attr::{
    collect_description, earliest_deprecated, element_children, opt_u16_attr,
    parse_deprecated_attr, parse_presence, parse_schema_usize, reject_unknown_attrs, string_attr,
    structural, u16_attr, validate_sbe_name,
};
use super::document::SchemaDoc;
use super::error::Fault;
use super::ext::extension_content;
use super::registry::{TypeRegistry, resolve_type_to_tokens};

use crate::schema_attrs;

pub(crate) fn parse_message(
    node: Node<'_, '_>,
    header_type: &str,
    registry: &TypeRegistry,
    tokens: &mut Vec<Token>,
    doc: &SchemaDoc,
    data_types: &mut HashSet<String>,
) -> Result<(), Fault> {
    reject_unknown_attrs(node, "message", schema_attrs::MESSAGE)?;
    let name = string_attr(node, "name", "message @name")?;
    validate_sbe_name(node, &name, "message @name")?;
    let id = u16_attr(node, "id", "message @id")?;
    let since_version = opt_u16_attr(node, "sinceVersion", "sinceVersion")?.unwrap_or(0);
    let block_length = opt_u16_attr(node, "blockLength", "blockLength")?;
    let message_deprecated = parse_deprecated_attr(node)?;

    validate_message_member_order(node)?;

    tokens.push(Token {
        id: Some(id),
        name: name.clone(),
        signal: Signal::BeginMessage,
        encoding: Encoding {
            since_version,
            deprecated: message_deprecated,
            description: collect_description(node),
            semantic_type: node.grammar_attr("semanticType").map(str::to_string),
            // Stash declared `blockLength` on the BeginMessage token so resolve can
            // honor schema padding (max(computed, declared)). Cleared/overwritten by
            // `resolve_message_offsets` with the final wire block length.
            offset: block_length.map(|b| b as usize),
            ..Encoding::default()
        },
        span: Some(doc.span(node)),
        extensions: extension_content(node),
    });

    // Gap 3: pre-populate seen_ids with the header type's field IDs so that
    // message fields using the same ID are flagged as conflicts.
    let mut seen_ids: HashSet<u16> = if let Some(header_tokens) = registry.registry.get(header_type)
    {
        header_tokens
            .iter()
            .filter_map(|t| {
                if t.signal == Signal::BeginField {
                    t.id
                } else {
                    None
                }
            })
            .collect()
    } else {
        HashSet::new()
    };
    let mut seen_names = HashSet::new();
    let mut prev_offset: Option<usize> = None;
    // sbe-tool lays out a message after reading all of it, so its own `<data>`
    // composites count as well as those of earlier messages.
    collect_data_types(node, data_types);
    let mut after_data_composite = false;

    for child in element_children(node) {
        parse_message_child(
            child,
            since_version,
            registry,
            tokens,
            doc,
            data_types,
            &mut after_data_composite,
        )?;
        check_member(child, &mut seen_names, &mut seen_ids, "message")?;
        if child.tag_name().name() == "field"
            || child.tag_name().name() == "group"
            || child.tag_name().name() == "data"
        {
            if let Some(offset_str) = child.grammar_attr("offset") {
                let offset = parse_schema_usize(offset_str)
                    .map_err(|why| Fault::invalid(child, "field @offset", why))?;
                if let Some(prev) = prev_offset {
                    if offset < prev {
                        return Err(Fault::invalid(
                            child,
                            "field offset out of order",
                            format!("offset {offset} after {prev}"),
                        ));
                    }
                }
                prev_offset = Some(offset);
            }
        }
    }

    tokens.push(structural(&name, Signal::EndMessage, doc.span(node)));
    Ok(())
}

/// One entry of a member list (the message's, or one group's): a valid name,
/// and a name and id unique within that list. sbe-tool's
/// `Message.parseMembers` keeps one set per list, so sibling groups may reuse
/// an id or a name.
fn check_member<'a>(
    child: Node<'a, '_>,
    seen_names: &mut HashSet<&'a str>,
    seen_ids: &mut HashSet<u16>,
    scope: &str,
) -> Result<(), Fault> {
    if !matches!(child.tag_name().name(), "field" | "group" | "data") {
        return Ok(());
    }
    if let Some(child_name) = child.grammar_attr("name") {
        validate_sbe_name(child, child_name, "field/group/data @name")?;
        if !seen_names.insert(child_name) {
            return Err(Fault::invalid(
                child,
                format!("duplicate field/group/data name in {scope}"),
                child_name,
            ));
        }
    }
    if let Some(id_str) = child.grammar_attr("id") {
        let child_id: u16 = id_str.parse().map_err(|_| {
            Fault::invalid(
                child,
                "field/group/data @id",
                format!("'{id_str}' is not a valid u16"),
            )
        })?;
        if !seen_ids.insert(child_id) {
            return Err(Fault::invalid(
                child,
                format!("duplicate field/group/data id in {scope}"),
                id_str,
            ));
        }
    }
    Ok(())
}

/// Resolve a `valueRef="EnumName.ValidValue"` to its enum's encoding type and
/// the value's text, rejecting a malformed reference, an unknown or non-enum
/// type, and an unknown valid value, as sbe-tool's `Field.validateValueRef`
/// does.
fn value_ref_enum<'r>(
    node: Node<'_, '_>,
    value_ref: &str,
    registry: &'r TypeRegistry,
) -> Result<(Option<PrimitiveType>, Option<&'r str>), Fault> {
    let Some((enum_name, value_name)) = value_ref
        .split_once('.')
        .filter(|(e, v)| !e.is_empty() && !v.is_empty())
    else {
        return Err(Fault::invalid(
            node,
            "valueRef (expected enum-name.valid-value-name)",
            value_ref,
        ));
    };
    let Some(enum_tokens) = registry.registry.get(enum_name) else {
        return Err(Fault::invalid(
            node,
            "valueRef enum name not found",
            enum_name,
        ));
    };
    let Some(begin) = enum_tokens
        .first()
        .filter(|t| t.signal == Signal::BeginEnum)
    else {
        return Err(Fault::invalid(
            node,
            "valueRef type is not an enum",
            enum_name,
        ));
    };
    let Some(value) = enum_tokens
        .iter()
        .find(|t| t.signal == Signal::Encoding && t.name == value_name)
    else {
        return Err(Fault::invalid(
            node,
            "valueRef validValue name not found",
            value_ref,
        ));
    };
    Ok((
        begin.encoding.primitive_type,
        value.encoding.constant_value.as_deref(),
    ))
}

fn value_ref_mismatch(node: Node<'_, '_>, type_name: &str, value_ref: &str) -> Fault {
    Fault::invalid(
        node,
        format!("valueRef does not match field type '{type_name}'"),
        value_ref,
    )
}

/// The value of a constant `<type>` with a `valueRef`, whose enum must have the
/// type's own encoding (sbe-tool `EncodedDataType.lookupValueRef`): the char it
/// names, which codegen takes as a literal, or the reference to an integer.
pub(super) fn type_value_ref(
    node: Node<'_, '_>,
    value_ref: &str,
    type_name: &str,
    primitive: Option<PrimitiveType>,
    registry: &TypeRegistry,
) -> Result<String, Fault> {
    match value_ref_enum(node, value_ref, registry)? {
        (encoding, _) if encoding != primitive => {
            Err(value_ref_mismatch(node, type_name, value_ref))
        }
        (Some(PrimitiveType::Char), Some(value)) => Ok(value.to_string()),
        _ => Ok(value_ref.to_string()),
    }
}

/// A constant field's `valueRef` must name the field's own enum, or, for a
/// primitive field, an enum with the same encoding type (sbe-tool
/// `Field.validate`). Returns the char it names on a `char` primitive field.
fn validate_constant_value_ref(
    node: Node<'_, '_>,
    value_ref: &str,
    type_name: &str,
    registry: &TypeRegistry,
) -> Result<Option<String>, Fault> {
    let (enum_encoding, value) = value_ref_enum(node, value_ref, registry)?;
    let enum_name = value_ref.split_once('.').map_or(value_ref, |(e, _)| e);
    match registry.registry.get(type_name) {
        Some(field_tokens)
            if field_tokens
                .first()
                .is_some_and(|t| t.signal == Signal::BeginEnum) =>
        {
            if enum_name == type_name {
                return Ok(None);
            }
        }
        Some(_) => {}
        None => {
            if let Some(primitive) = registry
                .encodings
                .get(type_name)
                .and_then(|e| e.primitive_type)
                && Some(primitive) == enum_encoding
            {
                return Ok(value
                    .filter(|_| primitive == PrimitiveType::Char)
                    .map(str::to_string));
            }
        }
    }
    Err(value_ref_mismatch(node, type_name, value_ref))
}

/// A constant field takes no wire space, so its value must come from the
/// schema. A set or composite has no constant form (sbe-tool gives one zero
/// block space yet reads it from the wire), and a constant enum needs a
/// `valueRef` (sbe-tool `Field.validate`).
fn reject_unrepresentable_constant(
    node: Node<'_, '_>,
    type_name: &str,
    value_ref: Option<&str>,
    registry: &TypeRegistry,
) -> Result<(), Fault> {
    let kind = registry
        .registry
        .get(type_name)
        .and_then(|tokens| tokens.first())
        .map(|t| t.signal);
    match kind {
        Some(Signal::BeginSet | Signal::BeginComposite) => Err(Fault::invalid(
            node,
            "presence",
            format!("constant is not supported on set or composite field type '{type_name}'"),
        )),
        Some(Signal::BeginEnum) if value_ref.is_none() => {
            Err(Fault::missing(node, "valueRef for constant enum field"))
        }
        _ => Ok(()),
    }
}

pub(crate) fn validate_message_member_order(node: Node<'_, '_>) -> Result<(), Fault> {
    let mut phase = 0u8;
    for child in element_children(node) {
        let next_phase = match child.tag_name().name() {
            "field" => 0,
            "group" => 1,
            "data" => 2,
            _ => continue,
        };
        if next_phase < phase {
            return Err(Fault::invalid(
                child,
                "message member order",
                "fixed fields must precede groups, and groups must precede data fields",
            ));
        }
        phase = next_phase;
        if child.tag_name().name() == "group" {
            validate_message_member_order(child)?;
        }
    }
    Ok(())
}

/// Adds the composite of every `<data>` in a message or group.
fn collect_data_types(node: Node<'_, '_>, data_types: &mut HashSet<String>) {
    for child in element_children(node) {
        match child.tag_name().name() {
            "data" => {
                let name = child.grammar_attr("type").unwrap_or("varDataEncoding");
                data_types.insert(name.to_string());
            }
            "group" => collect_data_types(child, data_types),
            _ => {}
        }
    }
}

/// `owner_since` is the version that added the member list: the newest of the
/// message and the groups around it. `after_data_composite` is per member list:
/// set once a `<field>` of a composite in `data_types` has been seen.
pub(crate) fn parse_message_child(
    node: Node<'_, '_>,
    owner_since: u16,
    registry: &TypeRegistry,
    tokens: &mut Vec<Token>,
    doc: &SchemaDoc,
    data_types: &HashSet<String>,
    after_data_composite: &mut bool,
) -> Result<(), Fault> {
    match node.tag_name().name() {
        "field" => {
            reject_unknown_attrs(node, "field", schema_attrs::FIELD_LIKE)?;
            let field_name = string_attr(node, "name", "field @name")?;
            let type_name = string_attr(node, "type", "field @type")?;
            let id = u16_attr(node, "id", "field @id")?;
            let mut since_version =
                opt_u16_attr(node, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            let type_token = registry.registry.get(&type_name).and_then(|t| t.first());
            // A field is as new as its type (sbe-tool `IrGenerator`), unless its
            // message or group is as new, so that every frame has it. A shared type
            // counts versions of its own schema, not this one's.
            if let Some(type_since) = type_token.map(|t| t.encoding.since_version)
                && type_since > owner_since
                && !registry.shared.contains(&type_name)
            {
                since_version = since_version.max(type_since);
            }
            let type_encoding = registry.encodings.get(&type_name);
            // A field of a `<type>` is as new as it too.
            since_version = since_version.max(type_encoding.map_or(0, |e| e.since_version));
            // Inherit epoch/timeUnit/deprecated from the referenced type when not
            // explicitly set on the field (Gaps 11, 12).
            let explicit_epoch = node.grammar_attr("epoch");
            let epoch = explicit_epoch
                .map(str::to_string)
                .or_else(|| type_encoding.and_then(|e| e.epoch.clone()));
            let explicit_time_unit = node.grammar_attr("timeUnit");
            let time_unit = explicit_time_unit
                .map(str::to_string)
                .or_else(|| type_encoding.and_then(|e| e.time_unit.clone()));
            let deprecated = earliest_deprecated(
                parse_deprecated_attr(node)?,
                type_encoding.and_then(|e| e.deprecated),
            );
            // Gap 1: presence inheritance from referenced types
            let explicit_presence = node.grammar_attr("presence");
            let presence = if let Some(p) = explicit_presence {
                parse_presence(node, p)?
            } else {
                // The referenced `<type>`'s presence, or the `<enum>`'s own
                // (sbe-tool `Message.getPresence`).
                type_encoding
                    .map(|e| e.presence)
                    .or_else(|| type_token.map(|t| t.encoding.own_presence))
                    .unwrap_or(Presence::Required)
            };
            // sbe-tool ignores them too.
            for attribute in ["nullValue", "minValue", "maxValue", "length"] {
                if node.grammar_attr(attribute).is_some() {
                    doc.warn(
                        &format!(
                            "warning: `{attribute}` on field '{field_name}' has no effect; \
                             declare it on the field's type"
                        ),
                        node,
                    );
                }
            }
            let value_ref = node.grammar_attr("valueRef");
            if let Some(value_ref) = value_ref {
                value_ref_enum(node, value_ref, registry)?;
            }
            let mut named_char = None;
            let constant_value = if presence == Presence::Constant {
                reject_unrepresentable_constant(node, &type_name, value_ref, registry)?;
                let from_value_ref = value_ref;
                let from_constant_value = node.grammar_attr("constantValue");
                if from_value_ref.is_none() && from_constant_value.is_none() {
                    // The field may inherit constant value from the referenced type.
                    let type_is_constant = registry
                        .encodings
                        .get(&type_name)
                        .map(|e| e.presence == Presence::Constant)
                        .unwrap_or(false);
                    if !type_is_constant {
                        return Err(Fault::missing(
                            node,
                            "constantValue or valueRef attribute for constant field",
                        ));
                    }
                }
                if let Some(value_ref) = from_value_ref {
                    named_char =
                        validate_constant_value_ref(node, value_ref, &type_name, registry)?;
                }
                // Codegen splices the value into Rust source, so it must be a
                // literal of the field's primitive, never an expression.
                let from_constant_value = from_constant_value
                    .map(|cv| {
                        super::registry::canonical_constant(
                            type_encoding.and_then(|e| e.primitive_type),
                            type_encoding.and_then(|e| e.length),
                            cv,
                        )
                        .map_err(|e| Fault::invalid(node, "constantValue", e))
                    })
                    .transpose()?;
                from_value_ref.map(str::to_string).or(from_constant_value)
            } else {
                None
            };

            let field_description = collect_description(node);
            if let Some(resolved) = resolve_type_to_tokens(
                &field_name,
                &type_name,
                Some(id),
                registry,
                since_version,
                Some(doc.span(node)),
                field_description,
            ) {
                let mut inlined = resolved;
                if let Some(first) = inlined.first_mut() {
                    if let Some(offset_str) = node.grammar_attr("offset") {
                        let offset = parse_schema_usize(offset_str)
                            .map_err(|why| Fault::invalid(node, "field @offset", why))?;
                        first.encoding.offset = Some(offset);
                    }
                    first.encoding.presence = presence;
                    first.encoding.epoch = epoch;
                    first.encoding.time_unit = time_unit;
                    first.encoding.deprecated = deprecated;
                    if let Some(cv) = constant_value {
                        first.encoding.constant_value = Some(cv);
                    }
                    // One char, even on a longer `char` type.
                    if let Some(named) = named_char {
                        first.encoding.constant_value = Some(named);
                        first.encoding.char_length_dropped |=
                            first.encoding.length.take().is_some();
                    }
                    // Propagate semanticType from the field element if set
                    if first.encoding.semantic_type.is_none() {
                        first.encoding.semantic_type =
                            node.grammar_attr("semanticType").map(str::to_string);
                    }
                    // Field-level extension marks live on the BeginField wrapper only.
                    first.extensions = extension_content(node);
                }
                // sbe-tool makes a composite that a `<data>` uses variable
                // length, so a field of it takes no block space and gets no
                // accessor here (sbe-tool's would overlap the var data).
                if data_types.contains(&type_name) {
                    // In a group sbe-tool would count the offset as padding.
                    if inlined
                        .first()
                        .is_some_and(|t| t.encoding.offset.is_some_and(|o| o != 0))
                    {
                        return Err(Fault::invalid(
                            node,
                            "field @offset",
                            format!(
                                "'{field_name}' cannot have an offset: a <data> uses its composite \
                                 '{type_name}', so it takes no block space"
                            ),
                        ));
                    }
                    *after_data_composite = true;
                    return Ok(());
                }
                // sbe-tool gives such a field offset -1, and its Java and Rust
                // codecs then write different bytes.
                if *after_data_composite && presence != Presence::Constant {
                    return Err(Fault::invalid(
                        node,
                        "field order",
                        format!(
                            "'{field_name}' follows a field whose composite a <data> uses; \
                             only constant fields and such composites may follow one"
                        ),
                    ));
                }
                tokens.extend(inlined);
            } else {
                return Err(Fault::invalid(
                    node,
                    format!("type for field '{field_name}'"),
                    &type_name,
                ));
            }
        }
        "group" => {
            reject_unknown_attrs(node, "group", schema_attrs::GROUP)?;
            let group_name = string_attr(node, "name", "group @name")?;
            let id = u16_attr(node, "id", "group @id")?;
            let since_version = opt_u16_attr(node, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            let group_deprecated = parse_deprecated_attr(node)?;
            let dimension_type = node
                .grammar_attr("dimensionType")
                .unwrap_or("groupSizeEncoding");
            let group_block_length = match node.grammar_attr("blockLength") {
                Some(s) => Some(
                    parse_schema_usize(s)
                        .map_err(|why| Fault::invalid(node, "group @blockLength", why))?,
                ),
                None => None,
            };

            tokens.push(Token {
                id: Some(id),
                name: group_name.clone(),
                signal: Signal::BeginGroup,
                encoding: Encoding {
                    since_version,
                    deprecated: group_deprecated,
                    description: collect_description(node),
                    offset: group_block_length,
                    ..Encoding::default()
                },
                span: Some(doc.span(node)),
                extensions: extension_content(node),
            });

            if let Some(dim_tokens) = registry.registry.get(dimension_type) {
                validate_dimension_composite(node, dimension_type, dim_tokens)?;
                tokens.extend(dim_tokens.clone());
            } else {
                let members = "blockLength and numInGroup";
                return Err(registry.missing_composite(
                    node,
                    dimension_type,
                    members,
                    "dimensionType",
                ));
            }

            let scope = format!("group '{group_name}'");
            let mut seen_names = HashSet::new();
            let mut seen_ids = HashSet::new();
            let mut after_data_composite = false;
            for child in element_children(node) {
                parse_message_child(
                    child,
                    owner_since.max(since_version),
                    registry,
                    tokens,
                    doc,
                    data_types,
                    &mut after_data_composite,
                )?;
                check_member(child, &mut seen_names, &mut seen_ids, &scope)?;
            }

            tokens.push(structural(&group_name, Signal::EndGroup, doc.span(node)));
        }
        "data" => {
            reject_unknown_attrs(node, "data", schema_attrs::FIELD_LIKE)?;
            let data_name = string_attr(node, "name", "data @name")?;
            let id = u16_attr(node, "id", "data @id")?;
            let since_version = opt_u16_attr(node, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            let data_deprecated = parse_deprecated_attr(node)?;
            let type_name = node.grammar_attr("type").unwrap_or("varDataEncoding");
            let data_presence = node
                .grammar_attr("presence")
                .map(|value| parse_presence(node, value))
                .transpose()?
                .unwrap_or(Presence::Required);
            if data_presence != Presence::Required {
                return Err(Fault::invalid(
                    node,
                    "data presence",
                    "variable-length data cannot be optional or constant",
                ));
            }

            tokens.push(Token {
                id: Some(id),
                name: data_name.clone(),
                signal: Signal::BeginVarData,
                encoding: Encoding {
                    since_version,
                    deprecated: data_deprecated,
                    description: collect_description(node),
                    // `characterEncoding` is legal on `<data>` itself, not only
                    // on the composite's `varData` member; sbe-tool accepts
                    // both and real schemas use the element form. Without it a
                    // declared-text field gets no `*_as_str` accessor.
                    // `structured_ir` prefers this value and falls back to the
                    // composite member.
                    character_encoding: node.grammar_attr("characterEncoding").map(str::to_string),
                    ..Encoding::default()
                },
                span: Some(doc.span(node)),
                extensions: extension_content(node),
            });

            if let Some(type_tokens) = registry.registry.get(type_name) {
                // FIX SBE variable-data encodings consist of exactly two
                // scalar members named `length` and `varData`, in that order.
                // The generated codecs write the prefix at the start of the
                // composite and the octets immediately after it, so accepting
                // a different layout would silently generate the wrong wire.
                let members: Vec<&Token> = type_tokens
                    .iter()
                    .filter(|token| token.signal == Signal::BeginField)
                    .collect();
                if members.len() != 2 || members[0].name != "length" || members[1].name != "varData"
                {
                    return Err(Fault::invalid(
                        node,
                        "data type",
                        format!("{type_name}: expected exactly 'length' then 'varData' members"),
                    ));
                }

                let length = members[0];
                let length_primitive = length.encoding.primitive_type.ok_or_else(|| {
                    Fault::invalid(
                        node,
                        "data length type",
                        format!("{type_name}.length must be a primitive unsigned integer"),
                    )
                    .at(length)
                })?;
                if !matches!(
                    length_primitive,
                    PrimitiveType::UInt8
                        | PrimitiveType::UInt16
                        | PrimitiveType::UInt32
                        | PrimitiveType::UInt64
                ) || length.encoding.presence != Presence::Required
                    || length.encoding.length.unwrap_or(1) != 1
                    || length.encoding.offset.is_some_and(|offset| offset != 0)
                {
                    return Err(Fault::invalid(
                        node,
                        "data length type",
                        format!(
                            "{type_name}.length must be a required scalar unsigned integer at offset 0"
                        ),
                    )
                    .at(length));
                }

                let var_data = members[1];
                let expected_data_offset = length_primitive.size();
                if !matches!(
                    var_data.encoding.primitive_type,
                    Some(PrimitiveType::Char | PrimitiveType::UInt8)
                ) || var_data.encoding.presence != Presence::Required
                    || var_data.encoding.length.unwrap_or(0) != 0
                    || var_data
                        .encoding
                        .offset
                        .is_some_and(|offset| offset != expected_data_offset)
                {
                    return Err(Fault::invalid(
                        node,
                        "data payload type",
                        format!(
                            "{type_name}.varData must be required variable-length octets immediately after length"
                        ),
                    )
                    .at(var_data));
                }

                // `varData` is marked variable-length once every message is parsed.
                tokens.extend(type_tokens.clone());
            } else if registry.encodings.contains_key(type_name) {
                return Err(Fault::invalid(
                    node,
                    "data type",
                    format!(
                        "{type_name}: simple encoding cannot be used as varData; \
                         expected a var-data composite"
                    ),
                ));
            } else {
                return Err(Fault::invalid(node, "data type", type_name));
            }

            tokens.push(structural(&data_name, Signal::EndVarData, doc.span(node)));
        }
        other => {
            return Err(Fault::invalid(
                node,
                "message child",
                format!("unexpected element <{other}> (expected <field>, <group>, or <data>)"),
            ));
        }
    }
    Ok(())
}

fn dimension_member_size(token: &Token) -> usize {
    let width = token
        .encoding
        .primitive_type
        .map(PrimitiveType::size)
        .unwrap_or(0);
    width.saturating_mul(token.encoding.length.unwrap_or(1))
}

fn validate_dimension_member(
    node: Node<'_, '_>,
    dimension_type: &str,
    field: &str,
    token: &Token,
) -> Result<(), Fault> {
    let qualified = format!("{dimension_type}.{field}");
    let length = token.encoding.length.unwrap_or(1);
    let unsigned = matches!(
        token.encoding.primitive_type,
        Some(
            PrimitiveType::UInt8
                | PrimitiveType::UInt16
                | PrimitiveType::UInt32
                | PrimitiveType::UInt64
        )
    );
    if !unsigned || token.encoding.presence != Presence::Required || length != 1 {
        return Err(Fault::invalid(
            node,
            format!("group dimensionType {qualified}"),
            "must be a required scalar unsigned integer",
        )
        .at(token));
    }
    Ok(())
}

fn validate_dimension_composite(
    node: Node<'_, '_>,
    dimension_type: &str,
    dim_tokens: &[Token],
) -> Result<(), Fault> {
    let fields: Vec<&Token> = dim_tokens
        .iter()
        .filter(|token| token.signal == Signal::BeginField)
        .collect();
    let block = fields
        .iter()
        .copied()
        .find(|token| token.name == "blockLength");
    let count = fields
        .iter()
        .copied()
        .find(|token| token.name == "numInGroup");
    let (Some(block), Some(count)) = (block, count) else {
        return Err(Fault::invalid(
            node,
            "group dimensionType",
            format!("{dimension_type}: expected 'blockLength' and 'numInGroup' fields"),
        ));
    };
    validate_dimension_member(node, dimension_type, "blockLength", block)?;
    validate_dimension_member(node, dimension_type, "numInGroup", count)?;

    let mut current = 0usize;
    let mut occupied: Vec<(&str, usize, usize)> = Vec::new();
    for field in fields {
        let size = dimension_member_size(field);
        let offset = field.encoding.offset.unwrap_or(current);
        let end = offset.checked_add(size).ok_or_else(|| {
            Fault::invalid(
                node,
                format!("group dimensionType {dimension_type}.{}", field.name),
                format!("offset {offset} is out of bounds"),
            )
            .at(field)
        })?;
        for (other, start, other_end) in &occupied {
            if offset < *other_end && end > *start {
                return Err(Fault::invalid(
                    node,
                    format!("group dimensionType {dimension_type}.{}", field.name),
                    format!("overlaps {other} at [{start}, {other_end})"),
                )
                .at(field));
            }
        }
        occupied.push((field.name.as_str(), offset, end));
        current = current.max(end);
    }
    Ok(())
}
