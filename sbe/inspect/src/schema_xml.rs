//! Preflight and local includes for schemas loaded with resource limits.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use roxmltree::{Document, Node, ParsingOptions};

use crate::CatalogueError;
use crate::directory;

const MAX_XML_NODES: u32 = 16_384;
const MAX_INCLUDE_NODES: usize = 32_768;
const MAX_DEPTH: usize = 64;
/// Per-file budget units include expanded node overhead and copied XML text.
const MAX_EXPANSION: usize = 8 << 20;

/// Parse XML with a node limit before examining its schema declarations.
pub fn document<'a>(name: &str, xml: &'a str) -> Result<Document<'a>, CatalogueError> {
    Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: MAX_XML_NODES,
            ..ParsingOptions::default()
        },
    )
    .map_err(|source| CatalogueError::Xml {
        name: name.to_owned(),
        source,
    })
}

/// Refuse includes and cap the estimated cost of expanding this schema.
pub fn preflight<'a, 'xml>(
    name: &str,
    root: Node<'a, 'xml>,
    imports: Option<&[Node<'a, 'xml>]>,
) -> Result<usize, CatalogueError> {
    let unsupported = |reason: &str| CatalogueError::Unsupported {
        name: name.to_owned(),
        reason: reason.to_owned(),
    };
    let mut types = HashMap::<_, Vec<_>>::new();
    let mut nested_types = Vec::new();
    let imported = imports.unwrap_or_default();
    for node in std::iter::once(root)
        .chain(imported.iter().copied())
        .flat_map(|part| part.descendants())
        .filter(Node::is_element)
    {
        if node.ancestors().take(MAX_DEPTH + 2).count() > MAX_DEPTH + 1 {
            return Err(unsupported("XML nesting limit exceeded"));
        }
        match node.tag_name().name() {
            "include" if imports.is_none() => {
                return Err(unsupported(
                    "bounded schema loading requires a self-contained schema",
                ));
            }
            "composite" | "enum" | "set" | "type"
                if node.ancestors().skip(1).any(|p| p.has_tag_name("types")) =>
            {
                let top_level = node
                    .parent_element()
                    .is_some_and(|p| p.has_tag_name("types"));
                if (node.tag_name().name() != "type" || top_level)
                    && let Some(id) = node.attribute("name")
                {
                    types.entry(id).or_default().push(node);
                    // The IR registers each nested definition and also
                    // inlines it into its enclosing type.
                    if !top_level {
                        nested_types.push(node);
                    }
                }
            }
            _ => {}
        }
    }
    let mut expansion = Expansion {
        types: &types,
        memo: HashMap::new(),
        limit: MAX_EXPANSION,
    };
    // A types block with pending composites can retain and reparse its own
    // copy of the entire document while resolving later definitions.
    let mut cost = root
        .children()
        .chain(imported.iter().copied())
        .filter(|node| {
            node.has_tag_name("types") && node.children().any(|ty| ty.has_tag_name("composite"))
        })
        .map(|node| {
            let doc = node.document();
            doc.input_text().len() + doc.root_element().descendants().count() * 128
        })
        .fold(0_usize, usize::saturating_add);
    if cost > MAX_EXPANSION {
        return Err(unsupported("schema type expansion limit exceeded per file"));
    }
    for child in root
        .children()
        .filter(Node::is_element)
        .chain(imported.iter().copied())
        .chain(nested_types)
    {
        cost += expansion.cost(child, 0).ok_or_else(|| {
            unsupported("schema type expansion limit exceeded per file or recursive type reference")
        })?;
        if cost > MAX_EXPANSION {
            return Err(unsupported("schema type expansion limit exceeded per file"));
        }
    }
    Ok(cost)
}

pub type LocalXml = HashMap<PathBuf, (PathBuf, String)>;

/// Load the include graph before SBE parsing. All reads use the same budget
/// as the explicit schema, and the parser receives only these cached bytes.
pub fn includes(
    root: &Path,
    scan_root: Option<&Path>,
    doc: &Document<'_>,
    remaining_bytes: &mut u64,
) -> Result<LocalXml, CatalogueError> {
    let base = scan_root
        .or_else(|| root.parent())
        .unwrap_or_else(|| Path::new("."));
    let mut walk = Includes {
        base,
        room: remaining_bytes,
        files: HashMap::new(),
        active: HashSet::from([root.to_path_buf()]),
        nodes: doc.root().descendants().count(),
    };
    walk.visit(root, doc.root_element(), 0)?;
    Ok(walk.files)
}

struct Includes<'a> {
    base: &'a Path,
    room: &'a mut u64,
    files: LocalXml,
    active: HashSet<PathBuf>,
    nodes: usize,
}

impl Includes<'_> {
    fn visit(
        &mut self,
        path: &Path,
        root: Node<'_, '_>,
        depth: usize,
    ) -> Result<(), CatalogueError> {
        if root.has_tag_name("types") {
            return Ok(());
        }
        let unsupported = |reason: &str| CatalogueError::Unsupported {
            name: path.display().to_string(),
            reason: reason.to_owned(),
        };
        for href in root
            .children()
            .filter(|node| node.has_tag_name("include"))
            .filter_map(|node| node.attribute("href"))
        {
            if depth >= 16 {
                return Err(unsupported("schema include depth limit exceeded"));
            }
            let relative = Path::new(href);
            if href.contains(':')
                || !relative.components().all(|part| {
                    matches!(
                        part,
                        Component::Normal(_) | Component::CurDir | Component::ParentDir
                    )
                })
            {
                return Err(unsupported(
                    "schema include must be a relative local path within the schema directory",
                ));
            }
            let requested = path.parent().unwrap_or(self.base).join(relative);
            if self.files.contains_key(&requested) {
                continue;
            }
            if self.files.len() + self.active.len() > directory::MAX_SCHEMAS {
                return Err(unsupported("schema include file limit exceeded"));
            }
            let resolved = requested
                .canonicalize()
                .map_err(|source| CatalogueError::Io {
                    path: requested.clone(),
                    source,
                })?;
            if !resolved.starts_with(self.base) {
                return Err(unsupported(
                    "schema include resolves outside the schema directory",
                ));
            }
            if !self.active.insert(resolved.clone()) {
                return Err(unsupported("cyclic schema include"));
            }
            let text = directory::read(&resolved, self.room, true)?;
            let included = document(&resolved.display().to_string(), &text)?;
            self.nodes += included.root().descendants().count();
            if self.nodes > MAX_INCLUDE_NODES {
                return Err(unsupported("total schema include XML node limit exceeded"));
            }
            self.visit(&resolved, included.root_element(), depth + 1)?;
            self.active.remove(&resolved);
            self.files.insert(requested, (resolved, text));
        }
        Ok(())
    }
}

/// The parser inlines named types at each use. Count the transitive size
/// before calling it, since a short file can describe exponentially many
/// tokens. Count nested definitions as well as named uses.
struct Expansion<'a, 'd, 'i> {
    types: &'a HashMap<&'d str, Vec<Node<'d, 'i>>>,
    memo: HashMap<&'d str, Option<usize>>,
    limit: usize,
}

impl<'d, 'i> Expansion<'_, 'd, 'i> {
    fn cost(&mut self, node: Node<'d, 'i>, depth: usize) -> Option<usize> {
        let mut cost = node.range().len() + preceding_comment_bytes(node);
        for member in node.descendants() {
            cost += 256;
            if member.is_element()
                && let Some(name) = referenced_type(member)
            {
                cost += self.named_cost(name, depth)?;
            }
            if cost > self.limit {
                return None;
            }
        }
        Some(cost)
    }

    fn named_cost(&mut self, name: &'d str, depth: usize) -> Option<usize> {
        if depth >= MAX_DEPTH {
            return None;
        }
        if let Some(cost) = self.memo.get(name) {
            return *cost;
        }
        let Some(definitions) = self.types.get(name) else {
            return Some(0);
        };
        self.memo.insert(name, None);
        let mut cost = 0;
        for &node in definitions {
            cost += self.cost(node, depth + 1)?;
            if cost > self.limit {
                return None;
            }
        }
        self.memo.insert(name, Some(cost));
        Some(cost)
    }
}

fn preceding_comment_bytes(node: Node<'_, '_>) -> usize {
    // The SBE parser attaches these comments to the definition's description
    // and then copies that description with each inlined use.
    std::iter::successors(node.prev_sibling(), Node::prev_sibling)
        .take_while(|n| {
            n.is_comment() || (n.is_text() && n.text().is_some_and(|t| t.trim().is_empty()))
        })
        .filter(Node::is_comment)
        .map(|n| n.range().len())
        .sum()
}

fn referenced_type<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    match node.tag_name().name() {
        "field" | "data" => node.attribute("type"),
        "type" | "ref" => node.attribute("ref").or_else(|| node.attribute("type")),
        "group" => Some(
            node.attribute("dimensionType")
                .unwrap_or("groupSizeEncoding"),
        ),
        "message" => Some(
            node.document()
                .root_element()
                .attribute("headerType")
                .unwrap_or("messageHeader"),
        ),
        _ => None,
    }
}
