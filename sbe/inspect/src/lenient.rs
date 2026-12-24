//! Inspector-only recovery. The ordinary parser still validates and lays
//! out every retained wire slot before any field is hidden from the plan.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use roxmltree::Node;

/// A schema ready for strict parsing after recovering compatible duplicates.
pub struct Recovered<'a> {
    /// XML containing each retained declaration and every occupied wire slot.
    pub xml: Cow<'a, str>,
    /// Temporary field names to omit after compiling the schema.
    pub hidden: HashSet<String>,
    /// Diagnostics for declarations changed or removed.
    pub warnings: Vec<String>,
}

/// Recover duplicate declarations in a preflighted schema.
pub fn recover<'a>(root: Node<'_, 'a>, xml: &'a str) -> Result<Recovered<'a>, String> {
    let mut recovery = Recovery {
        edits: Vec::new(),
        hidden: HashSet::new(),
        warnings: Vec::new(),
        names: root
            .descendants()
            .filter_map(|n| n.attribute("name"))
            .collect(),
        next_name: 0,
    };
    let mut types = HashMap::new();
    let mut templates = HashMap::new();
    for node in elements(root) {
        match node.tag_name().name() {
            "types" => {
                for ty in elements(node).filter(|n| {
                    matches!(n.tag_name().name(), "type" | "composite" | "enum" | "set")
                }) {
                    let Some(name) = ty.attribute("name") else {
                        continue;
                    };
                    let first = *types.entry(name).or_insert(ty);
                    if first != ty {
                        if !equivalent(first, ty, false) {
                            return Err(format!("conflicting type {}", label(name)));
                        }
                        recovery.skip(
                            ty,
                            format!("duplicate type {}; kept the first definition", label(name)),
                        );
                    }
                }
            }
            "message" => {
                let id = id(node);
                let Some(name) = node.attribute("name") else {
                    continue;
                };
                if let Some(id) = id {
                    let first = *templates.entry(id).or_insert(node);
                    if first != node {
                        if !equivalent(first, node, true) {
                            return Err(format!("conflicting template id {id}"));
                        }
                        recovery.skip(
                            node,
                            format!(
                                "duplicate template id {id} ({}); kept {}",
                                label(name),
                                label(first.attribute("name").unwrap_or("")),
                            ),
                        );
                        continue;
                    }
                }
                recovery.members(node, name);
            }
            _ => {}
        }
    }
    Ok(Recovered {
        xml: apply_edits(xml, recovery.edits),
        hidden: recovery.hidden,
        warnings: recovery.warnings,
    })
}

struct Recovery<'a> {
    edits: Vec<(Range<usize>, String)>,
    hidden: HashSet<String>,
    warnings: Vec<String>,
    names: HashSet<&'a str>,
    next_name: usize,
}

impl Recovery<'_> {
    fn skip(&mut self, node: Node<'_, '_>, warning: String) {
        self.edits.push((node.range(), String::new()));
        self.warnings.push(warning);
    }

    fn members(&mut self, scope: Node<'_, '_>, message: &str) {
        let mut seen = HashMap::new();
        for node in elements(scope) {
            if node.has_tag_name("group") {
                self.members(node, message);
            }
            if !matches!(node.tag_name().name(), "field" | "group" | "data") {
                continue;
            }
            let Some(attr) = node.attribute_node("name") else {
                continue;
            };
            let name = attr.value();
            let first = *seen.entry(name).or_insert(node);
            if first == node || !first.has_tag_name("field") || !node.has_tag_name("field") {
                continue;
            }
            let (Some(first_id), Some(duplicate_id)) = (id(first), id(node)) else {
                continue;
            };
            let location = if scope.has_tag_name("group") {
                format!(
                    "{} group {}",
                    label(message),
                    label(scope.attribute("name").unwrap_or(""))
                )
            } else {
                label(message)
            };
            if first_id != duplicate_id {
                let replacement = self.hidden_name();
                self.edits.push((attr.range_value(), replacement));
                self.warnings.push(format!(
                    "{location}: hid duplicate field {} (id {duplicate_id}); kept id {first_id} and preserved both wire slots",
                    label(name)
                ));
            } else if (node.attribute("offset").is_some()
                || node.attribute("presence") == Some("constant"))
                && equivalent(first, node, false)
            {
                self.skip(node, format!(
                    "{location}: duplicate field {} (id {first_id}); kept the first declaration",
                    label(name)
                ));
            }
        }
    }

    fn hidden_name(&mut self) -> String {
        loop {
            self.next_name += 1;
            let name = format!("InspectSkippedField{}", self.next_name);
            if !self.names.contains(name.as_str()) {
                self.hidden.insert(name.clone());
                return name;
            }
        }
    }
}

fn elements<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(Node::is_element)
}

fn id(node: Node<'_, '_>) -> Option<u16> {
    node.attribute("id")?.parse().ok()
}

fn label(name: &str) -> String {
    let end = name.floor_char_boundary(96);
    if end == name.len() {
        format!("{name:?}")
    } else {
        format!("{:?}…", &name[..end])
    }
}

fn equivalent(a: Node<'_, '_>, b: Node<'_, '_>, ignore_name: bool) -> bool {
    if a.node_type() != b.node_type() {
        return false;
    }
    if a.is_text() {
        return a.text() == b.text();
    }
    if a.tag_name() != b.tag_name() || a.attributes().len() != b.attributes().len() {
        return false;
    }
    if !a.attributes().all(|attr| match attr.namespace() {
        None if ignore_name && attr.name() == "name" => true,
        None => b.attribute(attr.name()) == Some(attr.value()),
        Some(ns) => b.attribute((ns, attr.name())) == Some(attr.value()),
    }) {
        return false;
    }
    let mut children_a = meaningful_children(a);
    let mut children_b = meaningful_children(b);
    loop {
        match (children_a.next(), children_b.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if equivalent(a, b, false) => {}
            _ => return false,
        }
    }
}

fn meaningful_children<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    let container = matches!(
        node.tag_name().name(),
        "message" | "group" | "composite" | "enum" | "set"
    );
    node.children().filter(move |n| {
        n.is_element()
            || n.text()
                .is_some_and(|t| n.is_text() && (!container || !t.trim().is_empty()))
    })
}

fn apply_edits(xml: &str, mut edits: Vec<(Range<usize>, String)>) -> Cow<'_, str> {
    if edits.is_empty() {
        return Cow::Borrowed(xml);
    }
    edits.sort_unstable_by_key(|(range, _)| range.start);
    let mut result = String::with_capacity(xml.len());
    let mut cursor = 0;
    for (range, replacement) in edits {
        result.push_str(&xml[cursor..range.start]);
        result.push_str(&replacement);
        cursor = range.end;
    }
    result.push_str(&xml[cursor..]);
    Cow::Owned(result)
}
