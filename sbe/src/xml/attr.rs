//! Attribute, name, and small XML node helpers.

use roxmltree::{Node, NodeType};

use crate::ir::{ByteOrder, Encoding, Presence, PrimitiveType, Signal, Token};

use super::error::{Fault, FaultKind};
use super::registry::TypeRegistry;

/// Grammar attribute reads. Only an attribute with no namespace is grammar,
/// as in sbe-tool (`getNamedItemNS(null, name)`): roxmltree's
/// `Node::attribute("offset")` matches the local name in any namespace, so
/// it would read the mark `x:offset` as the element's offset.
pub(crate) trait GrammarAttr<'a> {
    /// The value of the unprefixed attribute `name`, if present.
    fn grammar_attr(&self, name: &str) -> Option<&'a str>;
}

impl<'a> GrammarAttr<'a> for Node<'a, '_> {
    fn grammar_attr(&self, name: &str) -> Option<&'a str> {
        self.attributes()
            .find(|a| a.namespace().is_none() && a.name() == name)
            .map(|a| a.value())
    }
}

pub(crate) fn is_primitive_name(s: &str) -> bool {
    matches!(
        s,
        "char"
            | "int8"
            | "uint8"
            | "int16"
            | "uint16"
            | "int32"
            | "uint32"
            | "int64"
            | "uint64"
            | "float"
            | "double"
    )
}

pub(crate) fn structural(
    name: &str,
    signal: Signal,
    span: Option<std::ops::Range<usize>>,
) -> Token {
    Token {
        id: None,
        name: name.to_string(),
        signal,
        encoding: Encoding::default(),
        span,
        extensions: Default::default(),
    }
}

pub(crate) fn element_children<'a, 'input>(
    node: Node<'a, 'input>,
) -> impl Iterator<Item = Node<'a, 'input>> {
    // Skip <description> and <comment> children: collect_description() reads
    // their text from node.children() directly. Skip foreign-namespace
    // extension elements: grammar loops never see them (capture is separate).
    node.children().filter(|c| {
        c.is_element()
            && c.tag_name().name() != "description"
            && c.tag_name().name() != "comment"
            && !super::ext::is_extension_element(*c)
    })
}

/// Collect all documentation sources for an element and merge them into a
/// single description string. Handles:
///
/// - `description="..."` attribute
/// - `<description>text</description>` child element
/// - `<comment>text</comment>` child element/tag
/// - `<!-- ... -->` XML comments (nearest preceding siblings, not children)
///
/// Sources are combined in this deterministic order, space-separated.
/// Multi-line text and whitespace are preserved. Preceding-sibling XML
/// comments belong to the nearest following element and are never copied to
/// both container and child.
pub(crate) fn collect_description(node: Node<'_, '_>) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    if let Some(d) = node.grammar_attr("description") {
        parts.push(d.trim().to_string());
    }

    // 2-3. <description> and <comment> child elements
    for child in node.children() {
        if child.is_element() {
            let name = child.tag_name().name();
            if name == "description" || name == "comment" {
                let text: String = child
                    .children()
                    .filter(|c| c.node_type() == NodeType::Text)
                    .filter_map(|c| c.text())
                    .collect::<String>();
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
            }
        }
    }

    // 4. Preceding-sibling XML comments (nearest-element association).
    // Replaces the old child-comment scan so a comment before a child
    // element is associated with that child, not with both container
    // and child.
    parts.extend(preceding_xml_comments(node));

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

/// Collect XML comments that immediately precede `node` as siblings.
/// Walks previous siblings, collecting comments and skipping whitespace-only
/// text nodes, stopping at the first non-comment, non-whitespace element.
/// Comments are returned in document order.
pub(crate) fn preceding_xml_comments(node: Node<'_, '_>) -> Vec<String> {
    let mut comments = Vec::new();
    let mut sibling = node.prev_sibling();
    while let Some(current) = sibling {
        match current.node_type() {
            NodeType::Comment => {
                if let Some(text) = current
                    .text()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    comments.push(text.to_owned());
                }
            }
            NodeType::Text if current.text().is_some_and(|text| text.trim().is_empty()) => {}
            _ => break,
        }
        sibling = current.prev_sibling();
    }
    comments.reverse();
    comments
}

pub(crate) fn string_attr(node: Node<'_, '_>, name: &str, what: &str) -> Result<String, Fault> {
    node.grammar_attr(name)
        .map(str::to_string)
        .ok_or_else(|| Fault::missing(node, what))
}

/// Reject attribute typos on `element`: a grammar attribute the element does
/// not take, or a near-miss of a grammar name (`presense`, `semanticTpye`,
/// `primitivType`), whose intent would otherwise be dropped silently.
/// Called only for `<messageSchema>`, `<message>`, `<field>`, `<group>` and
/// `<data>`; type-level elements are not checked.
///
/// Any other unprefixed attribute is an extension mark and is captured (see
/// `ext::extension_attrs`). Namespaced (`xsi:…`, `xi:…`, `x:…`) and `xmlns*`
/// attributes are outside the SBE grammar and pass through untouched.
pub(crate) fn reject_unknown_attrs(
    node: Node<'_, '_>,
    element: &str,
    allowed: &[&str],
) -> Result<(), Fault> {
    for attr in node.attributes() {
        // `name()` is the local name: a prefixed `xsi:schemaLocation` reads
        // back as `schemaLocation`, so the namespace is what identifies it.
        if attr.namespace().is_some() {
            continue;
        }
        let name = attr.name();
        if name.starts_with("xmlns") {
            continue;
        }
        if allowed.contains(&name) {
            continue;
        }
        if crate::schema_attrs::is_grammar_attr(name) {
            return Err(Fault::invalid(
                node,
                format!("<{element}> attribute (not allowed on this element)"),
                name,
            ));
        }
        if let Some(meant) = crate::schema_attrs::near_grammar_attr(name) {
            return Err(Fault::invalid(
                node,
                format!("<{element}> attribute (unknown; did you mean `{meant}`?)"),
                name,
            ));
        }
    }
    Ok(())
}

/// SBE / Rust-friendly identifier: `[A-Za-z_][A-Za-z0-9_]*`.
pub(crate) fn is_valid_sbe_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) fn validate_sbe_name(node: Node<'_, '_>, name: &str, what: &str) -> Result<(), Fault> {
    if is_valid_sbe_name(name) {
        Ok(())
    } else {
        Err(Fault::invalid(
            node,
            what,
            format!("{name}: must match [A-Za-z_][A-Za-z0-9_]*"),
        ))
    }
}

pub(crate) fn reject_duplicate_type_name(
    node: Node<'_, '_>,
    name: &str,
    registry: &TypeRegistry,
) -> Result<(), Fault> {
    if registry.encodings.contains_key(name) || registry.registry.contains_key(name) {
        Err(Fault::invalid(
            node,
            "duplicate type name",
            format!("{name}: type/enum/set/composite already defined"),
        ))
    } else {
        Ok(())
    }
}

pub(crate) fn u16_attr(node: Node<'_, '_>, name: &str, what: &str) -> Result<u16, Fault> {
    node.grammar_attr(name)
        .ok_or_else(|| Fault::missing(node, what))
        .and_then(|s| s.parse::<u16>().map_err(|_| Fault::invalid(node, what, s)))
}

pub(crate) fn opt_u16_attr(
    node: Node<'_, '_>,
    name: &str,
    what: &str,
) -> Result<Option<u16>, Fault> {
    node.grammar_attr(name)
        .map(|s| s.parse::<u16>().map_err(|_| Fault::invalid(node, what, s)))
        .transpose()
}

/// A non-negative `offset`, `length` or `blockLength` no larger than
/// [`crate::resolve::MAX_SCHEMA_INT`] (sbe-tool reads them as a Java `int`),
/// else why not.
pub(crate) fn parse_schema_usize(s: &str) -> Result<usize, String> {
    const MAX: usize = crate::resolve::MAX_SCHEMA_INT;
    let digits = s.strip_prefix('+').unwrap_or(s);
    let integer = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    match s.parse::<usize>() {
        Ok(v) if v <= MAX => Ok(v),
        _ if integer => Err(format!("'{s}' is above the largest allowed value {MAX}")),
        _ => Err(format!("'{s}' is not a valid non-negative integer")),
    }
}

pub(crate) fn opt_usize_attr(
    node: Node<'_, '_>,
    name: &str,
    what: &str,
) -> Result<Option<usize>, Fault> {
    node.grammar_attr(name)
        .map(|s| {
            parse_schema_usize(s).map_err(|why| {
                let on = node.grammar_attr("name").unwrap_or_default();
                Fault::invalid(node, what, format!("{why} on '{on}'"))
            })
        })
        .transpose()
}

/// Parse the `deprecated` attribute as a non-negative schema version.
/// Returns `Ok(Some(version))` when present, `Ok(None)` when absent, and
/// `Err` for non-numeric, negative, or overflowing values.
pub(crate) fn parse_deprecated_attr(node: Node<'_, '_>) -> Result<Option<u16>, Fault> {
    opt_u16_attr(node, "deprecated", "deprecated")
}

/// Combine a field/item deprecation with an inherited type deprecation by
/// taking the earliest applicable schema version.
pub(crate) fn earliest_deprecated(a: Option<u16>, b: Option<u16>) -> Option<u16> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

pub(crate) fn parse_byte_order(s: &str) -> Result<ByteOrder, Fault> {
    match s {
        "littleEndian" => Ok(ByteOrder::LittleEndian),
        "bigEndian" => Ok(ByteOrder::BigEndian),
        _ => Err(Fault {
            kind: FaultKind::Invalid {
                what: "byteOrder".to_string(),
                value: s.to_string(),
            },
            span: None,
        }),
    }
}

pub(crate) fn parse_presence(node: Node<'_, '_>, s: &str) -> Result<Presence, Fault> {
    match s {
        "required" => Ok(Presence::Required),
        "optional" => Ok(Presence::Optional),
        "constant" => Ok(Presence::Constant),
        _ => Err(Fault::invalid(node, "presence", s)),
    }
}

pub(crate) fn parse_primitive_type(node: Node<'_, '_>, s: &str) -> Result<PrimitiveType, Fault> {
    Ok(match s {
        "char" => PrimitiveType::Char,
        "int8" => PrimitiveType::Int8,
        "uint8" => PrimitiveType::UInt8,
        "int16" => PrimitiveType::Int16,
        "uint16" => PrimitiveType::UInt16,
        "int32" => PrimitiveType::Int32,
        "uint32" => PrimitiveType::UInt32,
        "int64" => PrimitiveType::Int64,
        "uint64" => PrimitiveType::UInt64,
        "float" => PrimitiveType::Float,
        "double" => PrimitiveType::Double,
        _ => return Err(Fault::invalid(node, "primitive type", s)),
    })
}
