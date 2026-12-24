//! Parse `<types>`: type / composite / enum / set elements.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use roxmltree::{Document, Node};

use super::attr::GrammarAttr;

use crate::ir::{Encoding, Presence, PrimitiveType, Signal, Token};

use super::attr::{
    collect_description, element_children, is_primitive_name, opt_u16_attr, opt_usize_attr,
    parse_deprecated_attr, parse_presence, parse_primitive_type, reject_duplicate_type_name,
    string_attr, structural, validate_sbe_name,
};
use super::error::{Fault, FaultKind};
use super::ext::extension_content;
use super::message::char_value_ref;
use super::registry::{
    PendingComposite, TypeRegistry, canonical_constant, canonical_integer, compute_type_size,
    estimate_composite_member_size, resolve_type_to_tokens, single_char_value,
    value_in_declared_range,
};
use super::warn::{WarnState, warn_once};

pub(crate) fn parse_types_node(
    node: Node<'_, '_>,
    registry: &mut TypeRegistry,
    tokens: &mut Vec<Token>,
    warn_state: &WarnState,
) -> Result<(), Fault> {
    // Pass 1: typedefs, enums and sets, but not composites, so a composite
    // `<ref>` can resolve targets that appear later in the same `<types>` block.
    let mut composite_nodes = Vec::new();
    // A `char` `valueRef` type waits for the block's enums, which may follow it.
    // shortcut: an enum in a later `<types>` block or include is reported as
    // not found for a `char`; defer like composites if a schema needs it.
    let mut value_ref_types = Vec::new();
    for type_child in element_children(node) {
        match type_child.tag_name().name() {
            "type"
                if type_child.grammar_attr("valueRef").is_some()
                    && type_child.grammar_attr("primitiveType") == Some("char") =>
            {
                value_ref_types.push(type_child);
            }
            "type" => register_type(type_child, registry, warn_state)?,
            "composite" => {
                composite_nodes.push(type_child);
            }
            "enum" => {
                parse_enum(type_child, registry, tokens)?;
            }
            "set" => {
                parse_set(type_child, registry, tokens)?;
            }
            other => {
                return Err(Fault::invalid(
                    type_child,
                    "types container child",
                    format!(
                        "unexpected element <{other}> (expected <type>, <composite>, <enum>, or <set>)"
                    ),
                ));
            }
        }
    }

    for type_node in value_ref_types {
        register_type(type_node, registry, warn_state)?;
    }

    // Pass 2: expand composites in dependency order so `<ref type="Later">`
    // and `type="NamedEnum"` resolve when the target is already registered.
    let still = expand_ready_composites(composite_nodes, registry, tokens, warn_state)?;
    if !still.is_empty() {
        // The rest name a type a later `<types>` block or include may
        // declare: sbe-tool resolves refs across the whole document.
        let text: Rc<str> = Rc::from(node.document().input_text());
        registry
            .pending_composites
            .extend(still.into_iter().map(|c| PendingComposite {
                text: Rc::clone(&text),
                start: c.range().start,
            }));
    }
    Ok(())
}

/// Register a top-level `<type>`.
fn register_type(
    node: Node<'_, '_>,
    registry: &mut TypeRegistry,
    warn_state: &WarnState,
) -> Result<(), Fault> {
    let name = string_attr(node, "name", "type @name")?;
    validate_sbe_name(node, &name, "type @name")?;
    reject_duplicate_type_name(node, &name, registry)?;
    let mut encoding = parse_type_element(node, registry, warn_state)?;
    // A field of this type keeps its name, for `named_type` selectors.
    encoding.referenced_type = Some(name.clone());
    // Constant presence must declare a constant value (text body or valueRef).
    if encoding.presence == Presence::Constant
        && encoding
            .constant_value
            .as_ref()
            .is_none_or(|s| s.is_empty())
    {
        return Err(Fault::invalid(
            node,
            "type constant value",
            format!("{name}: presence=constant requires a constant text value or valueRef"),
        ));
    }
    registry.encodings.insert(name, encoding);
    Ok(())
}

/// Expand every composite whose named types are registered, repeating while
/// that makes progress; return the composites still waiting.
fn expand_ready_composites<'a, 'i>(
    mut pending: Vec<Node<'a, 'i>>,
    registry: &mut TypeRegistry,
    tokens: &mut Vec<Token>,
    warn_state: &WarnState,
) -> Result<Vec<Node<'a, 'i>>, Fault> {
    loop {
        let before = pending.len();
        let mut still = Vec::new();
        for cnode in pending {
            if first_unresolved_ref(cnode, registry).is_none() {
                parse_composite(warn_state, cnode, registry, tokens)?;
            } else {
                still.push(cnode);
            }
        }
        if still.is_empty() || still.len() == before {
            return Ok(still);
        }
        pending = still;
    }
}

/// Expand the composites that waited for later `<types>` blocks. Called once
/// every block and include has been read: a name still unknown then is not
/// declared anywhere, or the composites reference each other.
pub(crate) fn resolve_pending_composites(
    registry: &mut TypeRegistry,
    tokens: &mut Vec<Token>,
    warn_state: &WarnState,
) -> Result<(), Fault> {
    let pending = std::mem::take(&mut registry.pending_composites);
    if pending.is_empty() {
        return Ok(());
    }
    let mut texts: Vec<Rc<str>> = Vec::new();
    for p in &pending {
        if !texts.iter().any(|t| Rc::ptr_eq(t, &p.text)) {
            texts.push(Rc::clone(&p.text));
        }
    }
    let docs = texts
        .iter()
        .map(|t| Document::parse(t))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| Fault {
            kind: FaultKind::Invalid {
                what: "schema document".to_string(),
                value: e.to_string(),
            },
            span: None,
        })?;
    let composites: Vec<HashMap<usize, Node<'_, '_>>> = docs
        .iter()
        .map(|d| {
            d.descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "composite")
                .map(|n| (n.range().start, n))
                .collect()
        })
        .collect();
    let nodes = pending
        .iter()
        .filter_map(|p| {
            let doc = texts.iter().position(|t| Rc::ptr_eq(t, &p.text))?;
            composites[doc].get(&p.start).copied()
        })
        .collect();

    let still = expand_ready_composites(nodes, registry, tokens, warn_state)?;
    let Some((at, target)) = still
        .first()
        .and_then(|n| first_unresolved_ref(*n, registry))
    else {
        return Ok(());
    };
    let cyclic = still.iter().any(|n| n.grammar_attr("name") == Some(target));
    Err(Fault::invalid(
        at,
        "composite ref",
        if cyclic {
            format!("{target}: ref types cannot create circular dependencies")
        } else {
            format!("{target}: ref type not found")
        },
    ))
}

/// The first member (searching nested composites too) that names a type not
/// registered yet, with that name. `None` when the composite can be expanded
/// now, or when `parse_composite` will report the problem itself.
fn first_unresolved_ref<'a, 'i>(
    node: Node<'a, 'i>,
    registry: &TypeRegistry,
) -> Option<(Node<'a, 'i>, &'a str)> {
    let self_name = node.grammar_attr("name")?;
    for child in element_children(node) {
        let target = match child.tag_name().name() {
            "group" | "data" | "field" => return None,
            "ref" => child
                .grammar_attr("type")
                .or_else(|| child.grammar_attr("ref")),
            "type" => child
                .grammar_attr("ref")
                .or_else(|| child.grammar_attr("type")),
            "composite" => {
                if let Some(hit) = first_unresolved_ref(child, registry) {
                    return Some(hit);
                }
                None
            }
            _ => None,
        };
        let Some(t) = target else {
            continue;
        };
        if is_primitive_name(t)
            || t == self_name
            || registry.encodings.contains_key(t)
            || registry.registry.contains_key(t)
        {
            continue;
        }
        return Some((child, t));
    }
    None
}

pub(crate) fn parse_type_element(
    node: Node<'_, '_>,
    registry: &TypeRegistry,
    warn_state: &WarnState,
) -> Result<Encoding, Fault> {
    let primitive = node
        .grammar_attr("primitiveType")
        .or_else(|| node.grammar_attr("type"));
    let primitive_type = primitive
        .map(|s| parse_primitive_type(node, s))
        .transpose()?;
    let offset = opt_usize_attr(node, "offset", "offset")?;
    let presence = node
        .grammar_attr("presence")
        .map(|s| parse_presence(node, s))
        .transpose()?
        .unwrap_or(Presence::Required);
    let since_version = opt_u16_attr(node, "sinceVersion", "sinceVersion")?.unwrap_or(0);
    let character_encoding = node.grammar_attr("characterEncoding").map(str::to_string);
    let semantic_type = node.grammar_attr("semanticType").map(str::to_string);
    let description = collect_description(node);
    let mut length = opt_usize_attr(node, "length", "length")?;
    let epoch = node.grammar_attr("epoch").map(str::to_string);
    let time_unit = node.grammar_attr("timeUnit").map(str::to_string);
    let deprecated = parse_deprecated_attr(node)?;

    let null_value = match node.grammar_attr("nullValue") {
        Some(s) => super::registry::try_parse_u64_val(s, primitive_type)
            .map_err(|e| Fault::invalid(node, "nullValue", e))?,
        None => None,
    };
    if null_value.is_some() && presence != Presence::Optional {
        let type_name = node.grammar_attr("name").unwrap_or("<unnamed>");
        warn_once(
            &format!(
                "warning: nullValue specified on non-optional type '{type_name}' \
                 \u{2014} nullValue is only meaningful for optional types"
            ),
            Some(node),
            warn_state,
        );
    }
    let min_value = match node.grammar_attr("minValue") {
        Some(s) => super::registry::try_parse_u64_val(s, primitive_type)
            .map_err(|e| Fault::invalid(node, "minValue", e))?,
        None => None,
    };
    let max_value = match node.grammar_attr("maxValue") {
        Some(s) => super::registry::try_parse_u64_val(s, primitive_type)
            .map_err(|e| Fault::invalid(node, "maxValue", e))?,
        None => None,
    };

    // Constant `<type>`: body text, or `valueRef` (e.g. TimeUnit.nanosecond) as in
    // value-ref-schema.xml, the same options sbe-tool accepts for constant fields.
    let mut char_length_dropped = false;
    let constant_value = if presence == Presence::Constant {
        let from_text = node.text().map(str::trim).filter(|s| !s.is_empty());
        match from_text {
            // Codegen splices the value into Rust source: a literal only.
            Some(text) => Some(
                canonical_constant(primitive_type, length, text)
                    .map_err(|e| Fault::invalid(node, "constant value", e))?,
            ),
            None => node
                .grammar_attr("valueRef")
                .map(|s| {
                    if primitive_type == Some(PrimitiveType::Char) {
                        // One char, whatever `length` says, as in sbe-tool.
                        char_length_dropped = length.take().is_some();
                        let type_name = node.grammar_attr("name").unwrap_or("<unnamed>");
                        return char_value_ref(node, s, type_name, registry);
                    }
                    super::registry::check_float_constant(primitive_type, s)
                        .map(|()| s.to_string())
                        .map_err(|e| Fault::invalid(node, "constant value", e))
                })
                .transpose()?,
        }
    } else {
        None
    };

    if primitive_type == Some(PrimitiveType::Char) && presence == Presence::Constant {
        if let Some(len) = length {
            if len > 1 {
                if let Some(ref cv) = constant_value {
                    if cv.len() != len {
                        return Err(Fault::invalid(
                            node,
                            "char constant value length",
                            format!("expected {len} characters, got {}", cv.len()),
                        ));
                    }
                }
            }
        }
    }

    Ok(Encoding {
        primitive_type,
        offset,
        presence,
        own_presence: Presence::Required,
        since_version,
        null_value,
        character_encoding,
        semantic_type,
        min_value_declared: min_value.is_some(),
        max_value_declared: max_value.is_some(),
        min_value,
        max_value,
        description,
        constant_value,
        length,
        char_length_dropped,
        epoch,
        time_unit,
        deprecated,
        is_variable_length: false,
        referenced_type: None,
    })
}

pub(crate) fn parse_composite(
    warn_state: &WarnState,
    node: Node<'_, '_>,
    registry: &mut TypeRegistry,
    tokens: &mut Vec<Token>,
) -> Result<(), Fault> {
    let name = string_attr(node, "name", "composite @name")?;
    validate_sbe_name(node, &name, "composite @name")?;
    reject_duplicate_type_name(node, &name, registry)?;
    let since_version = opt_u16_attr(node, "sinceVersion", "sinceVersion")?.unwrap_or(0);
    let composite_deprecated = parse_deprecated_attr(node)?;

    let mut composite_tokens = Vec::new();
    composite_tokens.push(Token {
        id: None,
        name: name.clone(),
        signal: Signal::BeginComposite,
        encoding: Encoding {
            since_version,
            deprecated: composite_deprecated,
            description: collect_description(node),
            semantic_type: node.grammar_attr("semanticType").map(str::to_string),
            ..Encoding::default()
        },
        span: None,
        extensions: extension_content(node),
    });

    // Occupied exclusive ranges [start, end) for explicit member offsets.
    let mut occupied_offsets: Vec<(usize, usize)> = Vec::new();

    for child in element_children(node) {
        let tag = child.tag_name().name();
        // Composites may only contain fixed members (`type` / SBE `<ref>`).
        // Groups and var-data belong on messages, not inside composites.
        if matches!(tag, "group" | "data" | "field") {
            return Err(Fault::invalid(
                child,
                "composite member",
                format!("<{tag}> is not allowed inside composite '{name}'"),
            ));
        }

        // Nested `<enum>` / `<set>` / `<composite>` inside a composite both
        // define a named type and occupy wire space as a member (sbe-tool
        // Booster.BoostType, outer.inner, etc.). A name seen before must
        // carry the same definition (see `parse_nested_type`).
        if tag == "enum" {
            let enum_name = string_attr(child, "name", "composite nested enum @name")?;
            parse_nested_type(child, &enum_name, registry, tokens, |r, t| {
                parse_enum(child, r, t)
            })?;
            let since_val = opt_u16_attr(child, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            if let Some(mut resolved) = resolve_type_to_tokens(
                &enum_name,
                &enum_name,
                None,
                registry,
                since_val,
                Some(child.range()),
                None,
            ) {
                if let Some(first) = resolved.first_mut() {
                    first.encoding.offset = opt_usize_attr(child, "offset", "offset")?;
                    first.extensions = extension_content(child);
                }
                composite_tokens.extend(resolved);
            }
            continue;
        }
        if tag == "set" {
            let set_name = string_attr(child, "name", "composite nested set @name")?;
            parse_nested_type(child, &set_name, registry, tokens, |r, t| {
                parse_set(child, r, t)
            })?;
            let since_val = opt_u16_attr(child, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            if let Some(mut resolved) = resolve_type_to_tokens(
                &set_name,
                &set_name,
                None,
                registry,
                since_val,
                Some(child.range()),
                None,
            ) {
                if let Some(first) = resolved.first_mut() {
                    first.encoding.offset = opt_usize_attr(child, "offset", "offset")?;
                    first.extensions = extension_content(child);
                }
                composite_tokens.extend(resolved);
            }
            continue;
        }
        if tag == "composite" {
            let nested_name = string_attr(child, "name", "composite nested composite @name")?;
            if nested_name == name {
                return Err(Fault::invalid(
                    child,
                    "cyclic composite ref",
                    format!("{nested_name}: composite cannot nest itself"),
                ));
            }
            parse_nested_type(child, &nested_name, registry, tokens, |r, t| {
                parse_composite(warn_state, child, r, t)
            })?;
            let since_val = opt_u16_attr(child, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            if let Some(off) = opt_usize_attr(child, "offset", "offset")? {
                let member_size = compute_type_size(&nested_name, registry).unwrap_or(1);
                let end = off.saturating_add(member_size);
                for &(s, e) in &occupied_offsets {
                    if off < e && end > s {
                        return Err(Fault::invalid(
                            child,
                            "composite member offset",
                            format!(
                                "{nested_name}: offset {off} overlaps existing member range [{s}, {e})"
                            ),
                        ));
                    }
                }
                occupied_offsets.push((off, end));
            }
            if let Some(mut resolved) = resolve_type_to_tokens(
                &nested_name,
                &nested_name,
                None,
                registry,
                since_val,
                Some(child.range()),
                None,
            ) {
                // Apply explicit member offset onto the BeginField wrapper.
                if let Some(off) = opt_usize_attr(child, "offset", "offset")? {
                    if let Some(first) = resolved.first_mut() {
                        first.encoding.offset = Some(off);
                    }
                }
                if let Some(first) = resolved.first_mut() {
                    first.extensions = extension_content(child);
                }
                composite_tokens.extend(resolved);
            }
            continue;
        }

        // SBE `<ref name="x" type="T"/>`: reject self-cycles and expand when T
        // is already registered (later field use resolves forward refs).
        if tag == "ref" {
            let member_name = string_attr(child, "name", "composite ref @name")?;
            validate_sbe_name(child, &member_name, "composite ref @name")?;
            let ref_name = child
                .grammar_attr("type")
                .or_else(|| child.grammar_attr("ref"))
                .ok_or_else(|| Fault::missing(child, "composite ref @type"))?;
            if ref_name == name {
                return Err(Fault::invalid(
                    child,
                    "cyclic composite ref",
                    format!("{ref_name}: composite cannot reference itself"),
                ));
            }
            let since_val = opt_u16_attr(child, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            if let Some(off) = opt_usize_attr(child, "offset", "offset")? {
                let member_size = estimate_composite_member_size(child, registry).unwrap_or(1);
                let end = off.saturating_add(member_size);
                for &(s, e) in &occupied_offsets {
                    if off < e && end > s {
                        return Err(Fault::invalid(
                            child,
                            "composite member offset",
                            format!(
                                "{member_name}: offset {off} overlaps existing member range [{s}, {e})"
                            ),
                        ));
                    }
                }
                occupied_offsets.push((off, end));
            }
            // `parse_types_node` defers a composite until its refs are
            // registered, so an unknown name here is never declared.
            let mut resolved = resolve_type_to_tokens(
                &member_name,
                ref_name,
                None,
                registry,
                since_val,
                Some(child.range()),
                None,
            )
            .ok_or_else(|| {
                Fault::invalid(
                    child,
                    "composite ref",
                    format!("{ref_name}: ref type not found"),
                )
            })?;
            if let Some(first) = resolved.first_mut() {
                // sbe-tool applies `<ref offset>` to the referenced member.
                if let Some(off) = opt_usize_attr(child, "offset", "offset")? {
                    first.encoding.offset = Some(off);
                }
                first.extensions = extension_content(child);
            }
            composite_tokens.extend(resolved);
            continue;
        }

        if tag == "type" {
            let member_name = string_attr(child, "name", "composite member @name")?;
            validate_sbe_name(child, &member_name, "composite member @name")?;
            let type_name = child
                .grammar_attr("type")
                .or_else(|| child.grammar_attr("primitiveType"))
                .or_else(|| child.grammar_attr("ref"));
            let since_val = opt_u16_attr(child, "sinceVersion", "sinceVersion")?.unwrap_or(0);

            // Cyclic composite: ref="SelfName".
            if let Some(ref_name) = child.grammar_attr("ref") {
                if ref_name == name {
                    return Err(Fault::invalid(
                        child,
                        "cyclic composite ref",
                        format!("{ref_name}: composite cannot reference itself"),
                    ));
                }
                // Gap 2: `ref="Name"` must point to a known type when the attribute
                // form is used (no forward refs for attribute-style ref).
                if !registry.encodings.contains_key(ref_name)
                    && !registry.registry.contains_key(ref_name)
                {
                    return Err(Fault::invalid(
                        child,
                        "composite member ref",
                        format!("{ref_name}: type not found"),
                    ));
                }
            }

            // Overlapping explicit offsets (messageHeader offset clashes, etc.).
            if let Some(off) = opt_usize_attr(child, "offset", "offset")? {
                let member_size = estimate_composite_member_size(child, registry).unwrap_or(1);
                let end = off.saturating_add(member_size);
                for &(s, e) in &occupied_offsets {
                    if off < e && end > s {
                        return Err(Fault::invalid(
                            child,
                            "composite member offset",
                            format!(
                                "{member_name}: offset {off} overlaps existing member range [{s}, {e})"
                            ),
                        ));
                    }
                }
                occupied_offsets.push((off, end));
            }

            if let Some(t_name) = type_name {
                // Whether this <type> element is an indirect ref (resolved by name
                // through the registry) vs a direct encoding with inline attributes.
                // A `ref` attribute always counts as indirect; a bare `type` attribute
                // counts as indirect only when the name isn't a known primitive encoding.
                let has_ref_attr = child.grammar_attr("ref").is_some();
                // Named types (typedef/enum/set/composite) always resolve by name;
                // only bare primitiveType= members use parse_type_element directly.
                let is_named_ref = has_ref_attr
                    || (child.grammar_attr("type").is_some() && !is_primitive_name(t_name));
                if !is_named_ref {
                    let mut encoding = parse_type_element(child, registry, warn_state)?;
                    // A zero-length member takes no fixed space; `<data>` marks
                    // its own copy of `varData` as variable-length.
                    if encoding.length == Some(0) {
                        encoding.is_variable_length = true;
                    }
                    composite_tokens.push(Token {
                        id: None,
                        name: member_name.clone(),
                        signal: Signal::BeginField,
                        encoding: encoding.clone(),
                        span: None,
                        extensions: extension_content(child),
                    });
                    composite_tokens.push(Token {
                        id: None,
                        name: member_name.clone(),
                        signal: Signal::EndField,
                        encoding: Encoding::default(),
                        span: None,
                        extensions: Default::default(),
                    });
                } else if let Some(mut resolved) = resolve_type_to_tokens(
                    &member_name,
                    t_name,
                    None,
                    registry,
                    since_val,
                    Some(child.range()),
                    None,
                ) {
                    if let Some(first) = resolved.first_mut() {
                        if let Some(off) = opt_usize_attr(child, "offset", "offset")? {
                            first.encoding.offset = Some(off);
                        }
                        first.extensions = extension_content(child);
                    }
                    composite_tokens.extend(resolved);
                } else {
                    let mut encoding = parse_type_element(child, registry, warn_state)?;
                    if encoding.length == Some(0) {
                        encoding.is_variable_length = true;
                    }
                    composite_tokens.push(Token {
                        id: None,
                        name: member_name.clone(),
                        signal: Signal::BeginField,
                        encoding: encoding.clone(),
                        span: None,
                        extensions: extension_content(child),
                    });
                    composite_tokens.push(Token {
                        id: None,
                        name: member_name.clone(),
                        signal: Signal::EndField,
                        encoding: Encoding::default(),
                        span: None,
                        extensions: Default::default(),
                    });
                }
            } else {
                let mut encoding = parse_type_element(child, registry, warn_state)?;
                if encoding.length == Some(0) {
                    encoding.is_variable_length = true;
                }
                composite_tokens.push(Token {
                    id: None,
                    name: member_name.clone(),
                    signal: Signal::BeginField,
                    encoding: encoding.clone(),
                    span: None,
                    extensions: extension_content(child),
                });
                composite_tokens.push(Token {
                    id: None,
                    name: member_name.clone(),
                    signal: Signal::EndField,
                    encoding: Encoding::default(),
                    span: None,
                    extensions: Default::default(),
                });
            }
        }
    }

    composite_tokens.push(structural(&name, Signal::EndComposite, Some(node.range())));

    registry
        .registry
        .insert(name.clone(), composite_tokens.clone());
    tokens.extend(composite_tokens);
    Ok(())
}

/// Parse a nested `<enum>`, `<set>` or `<composite>` named `name`. sbe-tool
/// builds the member from the nested node itself, while generated Rust has
/// one type per name: a name already registered must carry the same wire
/// definition (descriptions may differ), else the member would silently take
/// the other type's layout.
fn parse_nested_type(
    node: Node<'_, '_>,
    name: &str,
    registry: &mut TypeRegistry,
    tokens: &mut Vec<Token>,
    parse: impl FnOnce(&mut TypeRegistry, &mut Vec<Token>) -> Result<(), Fault>,
) -> Result<(), Fault> {
    let Some(existing) = registry.registry.remove(name) else {
        return parse(registry, tokens);
    };
    let parsed = parse(registry, &mut Vec::new());
    let fresh = registry.registry.insert(name.to_string(), existing);
    parsed?;
    let same = match (fresh.as_deref(), registry.registry.get(name)) {
        (Some(a), Some(b)) => same_wire_definition(a, b),
        _ => false,
    };
    if same {
        Ok(())
    } else {
        Err(Fault::invalid(
            node,
            "nested type",
            format!("{name}: differs from an earlier type of the same name"),
        ))
    }
}

fn same_wire_definition(a: &[Token], b: &[Token]) -> bool {
    let key = |t: &Token| {
        (
            t.signal,
            t.name.clone(),
            t.id,
            Encoding {
                description: None,
                ..t.encoding.clone()
            },
        )
    };
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| key(x) == key(y))
}

pub(crate) fn parse_enum(
    node: Node<'_, '_>,
    registry: &mut TypeRegistry,
    tokens: &mut Vec<Token>,
) -> Result<(), Fault> {
    let name = string_attr(node, "name", "enum @name")?;
    validate_sbe_name(node, &name, "enum @name")?;
    reject_duplicate_type_name(node, &name, registry)?;
    let encoding_type_name = string_attr(node, "encodingType", "enum @encodingType")?;
    let since_version = opt_u16_attr(node, "sinceVersion", "sinceVersion")?.unwrap_or(0);

    let encoding_type = registry
        .encodings
        .get(&encoding_type_name)
        .and_then(|e| e.primitive_type)
        .ok_or_else(|| Fault::invalid(node, "enum encodingType", &encoding_type_name))?;

    let encoding_min = registry
        .encodings
        .get(&encoding_type_name)
        .and_then(|e| e.min_value);
    let encoding_max = registry
        .encodings
        .get(&encoding_type_name)
        .and_then(|e| e.max_value);

    // Enum encoding types must be integer or char (sbe-tool requirement).
    // Float/Double enums are not valid SBE.
    if matches!(encoding_type, PrimitiveType::Float | PrimitiveType::Double) {
        return Err(Fault::invalid(
            node,
            "enum encodingType",
            format!("{encoding_type:?}: enum encoding must be integer or char, not float/double"),
        ));
    }

    // The encodingType typedef's nullValue: validValues must not equal it, and
    // it is the enum's null when the enum declares none.
    let null_sentinel: Option<u64> = registry
        .encodings
        .get(&encoding_type_name)
        .and_then(|e| e.null_value);

    let own_presence = node
        .grammar_attr("presence")
        .map_or(Ok(Presence::Required), |p| parse_presence(node, p))?;
    // sbe-tool 1.42 (`IrGenerator`): an enum is optional when it, or its
    // encodingType typedef, is. Only composite members read this; a message or
    // group field takes its own presence, else `own_presence`.
    let optional = own_presence == Presence::Optional
        || registry
            .encodings
            .get(&encoding_type_name)
            .is_some_and(|e| e.presence == Presence::Optional);

    let own_null = match node.grammar_attr("nullValue") {
        Some(s) => super::registry::try_parse_u64_val(s, Some(encoding_type))
            .map_err(|e| Fault::invalid(node, "enum @nullValue", e))?,
        None => None,
    };
    // sbe-tool `EnumType`: a non-char validValue must not equal the enum's
    // null (its own nullValue, else the encodingType's, else the
    // primitive's) and must lie in the encodingType's range, else the
    // primitive's. A char enum keeps the typedef-null check it always had.
    let (valid_null, valid_min, valid_max) = if encoding_type == PrimitiveType::Char {
        (null_sentinel, encoding_min, encoding_max)
    } else {
        (
            own_null
                .or(null_sentinel)
                .or_else(|| crate::resolve::default_null(encoding_type)),
            encoding_min.or_else(|| crate::resolve::default_min(encoding_type)),
            encoding_max.or_else(|| crate::resolve::default_max(encoding_type)),
        )
    };

    let mut enum_tokens = Vec::new();
    let semantic_type = node.grammar_attr("semanticType").map(str::to_string);
    enum_tokens.push(Token {
        id: None,
        name: name.clone(),
        signal: Signal::BeginEnum,
        encoding: Encoding {
            primitive_type: Some(encoding_type),
            presence: if optional {
                Presence::Optional
            } else {
                Presence::Required
            },
            own_presence,
            since_version,
            deprecated: parse_deprecated_attr(node)?,
            description: collect_description(node),
            semantic_type,
            // Java EnumType precedence: the enum's own nullValue, else the
            // encodingType typedef's, else the primitive default (resolve).
            null_value: own_null.or(null_sentinel),
            ..Encoding::default()
        },
        span: None,
        extensions: extension_content(node),
    });

    let mut seen_names = HashSet::new();
    let mut seen_values = HashSet::new();

    for child in element_children(node) {
        if child.tag_name().name() == "validValue" {
            let val_name = string_attr(child, "name", "validValue @name")?;
            if !seen_names.insert(val_name.clone()) {
                return Err(Fault::invalid(
                    child,
                    "duplicate validValue name",
                    &val_name,
                ));
            }
            let val_since = opt_u16_attr(child, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            let raw_text = child.text().unwrap_or("");
            // sbe-tool reads the text untrimmed, so a lone space is a `char` value.
            let raw_text = if encoding_type == PrimitiveType::Char && raw_text.len() == 1 {
                raw_text
            } else {
                raw_text.trim()
            };
            // Codegen emits the value as a discriminant: it must parse as the
            // encoding type (sbe-tool `PrimitiveValue.parse`), and is stored
            // in canonical form so `1` and `+1` are seen as one value.
            let (parsed_val, val_text) = if encoding_type == PrimitiveType::Char {
                single_char_value(raw_text).map(|b| (u64::from(b), raw_text.to_string()))
            } else {
                canonical_integer(encoding_type, raw_text)
            }
            .map_err(|e| Fault::invalid(child, "validValue", e))?;
            if !seen_values.insert(parsed_val) {
                return Err(Fault::invalid(
                    child,
                    "duplicate validValue encoded value",
                    &val_text,
                ));
            }
            if valid_null == Some(parsed_val) {
                return Err(Fault::invalid(
                    child,
                    "validValue",
                    format!("{val_text}: validValue must not equal the enum's null value"),
                ));
            }
            // Signed min/max are stored as two's-complement `u64` bits, so
            // compare as `i64`: `int8` `-1` is inside `-5..=5`.
            if let Err(why) =
                value_in_declared_range(encoding_type, parsed_val, valid_min, valid_max)
            {
                return Err(Fault::invalid(child, "validValue range", why));
            }

            validate_sbe_name(child, &val_name, "validValue @name")?;

            enum_tokens.push(Token {
                id: None,
                name: val_name,
                signal: Signal::Encoding,
                encoding: Encoding {
                    presence: Presence::Constant,
                    constant_value: Some(val_text),
                    since_version: val_since,
                    description: collect_description(child),
                    ..Encoding::default()
                },
                span: None,
                extensions: extension_content(child),
            });
        }
    }

    enum_tokens.push(structural(&name, Signal::EndEnum, Some(node.range())));

    registry.registry.insert(name, enum_tokens.clone());
    tokens.extend(enum_tokens);
    Ok(())
}

pub(crate) fn parse_set(
    node: Node<'_, '_>,
    registry: &mut TypeRegistry,
    tokens: &mut Vec<Token>,
) -> Result<(), Fault> {
    let name = string_attr(node, "name", "set @name")?;
    validate_sbe_name(node, &name, "set @name")?;
    reject_duplicate_type_name(node, &name, registry)?;
    let encoding_type_name = string_attr(node, "encodingType", "set @encodingType")?;
    let since_version = opt_u16_attr(node, "sinceVersion", "sinceVersion")?.unwrap_or(0);

    let encoding_type = registry
        .encodings
        .get(&encoding_type_name)
        .and_then(|e| e.primitive_type)
        .ok_or_else(|| Fault::invalid(node, "set encodingType", &encoding_type_name))?;

    // Set encoding types must be unsigned integers (sbe-tool requirement).
    if !matches!(
        encoding_type,
        PrimitiveType::UInt8
            | PrimitiveType::UInt16
            | PrimitiveType::UInt32
            | PrimitiveType::UInt64
    ) {
        return Err(Fault::invalid(
            node,
            "set encodingType",
            format!(
                "{encoding_type:?}: sets require unsigned integer encoding (uint8/uint16/uint32/uint64)"
            ),
        ));
    }

    let mut set_tokens = Vec::new();
    set_tokens.push(Token {
        id: None,
        name: name.clone(),
        signal: Signal::BeginSet,
        encoding: Encoding {
            primitive_type: Some(encoding_type),
            since_version,
            deprecated: parse_deprecated_attr(node)?,
            description: collect_description(node),
            ..Encoding::default()
        },
        span: None,
        extensions: extension_content(node),
    });

    let mut seen_choice_names = HashSet::new();
    let mut seen_bit_indices = HashSet::new();

    for child in element_children(node) {
        if child.tag_name().name() == "choice" {
            let choice_name = string_attr(child, "name", "choice @name")?;
            validate_sbe_name(child, &choice_name, "choice @name")?;
            if !seen_choice_names.insert(choice_name.clone()) {
                return Err(Fault::invalid(
                    child,
                    "duplicate set choice name",
                    &choice_name,
                ));
            }
            let choice_since = opt_u16_attr(child, "sinceVersion", "sinceVersion")?.unwrap_or(0);
            let bit_index_str = child.text().unwrap_or("").trim();

            let bit_index: u8 = bit_index_str.parse().map_err(|_| {
                Fault::invalid(
                    child,
                    "set choice value",
                    format!("invalid bit index: {bit_index_str}"),
                )
            })?;
            let max_bit = match encoding_type {
                PrimitiveType::UInt8 => 7,
                PrimitiveType::UInt16 => 15,
                PrimitiveType::UInt32 => 31,
                PrimitiveType::UInt64 => 63,
                _ => 63,
            };
            if bit_index > max_bit {
                return Err(Fault::invalid(
                    child,
                    "set choice bit index",
                    format!("bit index {bit_index} exceeds max {max_bit} for {encoding_type:?}"),
                ));
            }
            if !seen_bit_indices.insert(bit_index) {
                return Err(Fault::invalid(
                    child,
                    "duplicate set choice bit index",
                    format!("{bit_index}"),
                ));
            }

            set_tokens.push(Token {
                id: None,
                name: choice_name,
                signal: Signal::Encoding,
                encoding: Encoding {
                    presence: Presence::Constant,
                    constant_value: Some(bit_index_str.to_string()),
                    since_version: choice_since,
                    description: collect_description(child),
                    ..Encoding::default()
                },
                span: None,
                extensions: extension_content(child),
            });
        }
    }

    set_tokens.push(structural(&name, Signal::EndSet, Some(node.range())));

    registry.registry.insert(name, set_tokens.clone());
    tokens.extend(set_tokens);
    Ok(())
}
