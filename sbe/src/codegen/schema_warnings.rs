//! Build warnings for a schema that is valid but gives wrong values.

use std::collections::HashSet;

use super::runtime::find_matching_end;
use crate::ir::{Presence, Signal, Token};
use crate::resolve::get_token_block_size;
use crate::structured_ir::SchemaElements;
use crate::xml::place;

/// One line for each suspect member, with its file, line and column.
pub(crate) fn schema_warnings(elements: &SchemaElements) -> Vec<String> {
    let mut walk = Walk {
        elements,
        grown: HashSet::new(),
        warnings: Vec::new(),
    };
    for message in &elements.messages {
        walk.block(message, "", 0);
    }
    walk.warnings
}

struct Walk<'a> {
    elements: &'a SchemaElements,
    /// The composite members reported: many fields may use one composite.
    grown: HashSet<String>,
    warnings: Vec<String>,
}

/// A field, a member of a composite, a group or a text.
#[derive(Clone)]
struct Part<'a> {
    /// What gave it its version: itself, or what it stands in.
    token: &'a Token,
    path: String,
    /// The version that added it, or what it stands in: it is no older.
    version: u16,
    /// The schema says where it is, not the end of the part before.
    has_offset: bool,
}

/// What takes space in a block: a field, or a member of the composite it is.
struct Leaf<'a> {
    part: Part<'a>,
    field: Part<'a>,
}

impl<'a> Walk<'a> {
    /// Check a message or group, from its `Begin` to its `End` token, and the
    /// groups in it. `scope` is the path of the block around it with a final dot,
    /// and `since` that block's version.
    fn block(&mut self, block: &'a [Token], scope: &str, since: u16) {
        let path = format!("{scope}{}", block[0].name);
        let since = since.max(block[0].encoding.since_version);
        let (mut fields, mut tail) = (Vec::new(), Vec::new());
        for member in members(block) {
            let head = &member[0];
            let part = Part {
                token: head,
                path: format!("{path}.{}", head.name),
                version: since.max(head.encoding.since_version),
                has_offset: !head.encoding.offset_computed,
            };
            if head.signal == Signal::BeginField {
                self.warnings
                    .extend(null_reads_as_zeros(member, &part.path));
                self.spread(member, part.clone(), &part, &mut fields);
            } else {
                tail.push(part);
            }
        }
        for pair in fields.windows(2) {
            self.moved_field(&pair[0], &pair[1]);
        }
        let end = members(block)
            .filter(|member| member[0].signal == Signal::BeginField)
            .filter_map(|f| Some(f[0].encoding.offset? + get_token_block_size(f, 0).0))
            .max();
        // With room left after the last field, older messages may have had it too.
        if block[0].encoding.offset == end {
            self.longer_block(&fields);
        }
        if block[0].signal == Signal::BeginGroup {
            let newer = tail.iter().filter(|part| part.version > since);
            self.warnings
                .extend(newer.map(|part| in_older_group(part, &path, since)));
        } else {
            let moved = tail.windows(2).filter(|p| p[0].version > p[1].version);
            self.warnings
                .extend(moved.map(|p| moved_tail(&p[0], &p[1])));
        }
        for group in members(block).filter(|m| m[0].signal == Signal::BeginGroup) {
            self.block(group, &format!("{path}."), since);
        }
    }

    /// Add `part`, the field or composite member `member` in `field`, to `leaves`, or
    /// the members of the composite it is. A constant takes no space.
    fn spread(
        &self,
        member: &'a [Token],
        part: Part<'a>,
        field: &Part<'a>,
        leaves: &mut Vec<Leaf<'a>>,
    ) {
        if member[0].encoding.presence == Presence::Constant {
            return;
        }
        let ty = &member[1];
        let mut composites = self.elements.composites.iter();
        let Some(composite) =
            composites.find(|c| ty.signal == Signal::BeginComposite && c[0].name == ty.name)
        else {
            let field = field.clone();
            leaves.push(Leaf { part, field });
            return;
        };
        let first = leaves.len();
        for inner in members(composite) {
            let head = &inner[0];
            let newer = head.encoding.since_version > part.version;
            let inner_part = Part {
                token: if newer { head } else { part.token },
                path: format!("{}.{}", part.path, head.name),
                version: part.version.max(head.encoding.since_version),
                // The first one is where the composite is.
                has_offset: if leaves.len() == first {
                    part.has_offset
                } else {
                    !head.encoding.offset_computed
                },
            };
            self.spread(inner, inner_part, field, leaves);
        }
    }

    /// `older` stands right after `newer`, which has pushed it to another offset.
    fn moved_field(&mut self, newer: &Leaf<'_>, older: &Leaf<'_>) {
        if newer.part.version <= older.part.version || older.part.has_offset {
            return;
        }
        if newer.part.version == newer.field.version {
            let at = place_of(older.field.token);
            let advice =
                "put new fields last, or write the older field's offset if it has not moved";
            let warning = before_older(&at, &newer.field, &older.field, advice);
            self.warnings.push(warning);
            return;
        }
        // The composite of an older field has grown.
        let at = place_of(newer.part.token);
        if self.grown.insert(format!("{at}{}", newer.part.token.name)) {
            let within = newer.field.path == older.field.path;
            let older = if within { &older.part } else { &older.field };
            let warning = before_older(&at, &newer.part, older, LEAVE_COMPOSITE);
            self.warnings.push(warning);
        }
    }

    /// The composite of an older field has grown past all that an older message
    /// has: its block ends inside that field.
    fn longer_block(&mut self, leaves: &[Leaf<'_>]) {
        let last = leaves.iter().enumerate().rfind(|(i, leaf)| {
            let mut later = leaves[i + 1..].iter();
            leaf.part.version > leaf.field.version
                && later.all(|l| l.part.version >= leaf.part.version)
        });
        let Some((_, Leaf { part, field })) = last else {
            return;
        };
        let at = place_of(part.token);
        if self.grown.insert(format!("{at}{}", part.token.name)) {
            self.warnings.push(format!(
                "{at}`{}` is new in version {} but makes `{}` of version {} longer, so programs \
                 with this schema refuse older messages, or read that field as absent: \
                 {LEAVE_COMPOSITE}",
                part.path, part.version, field.path, field.version
            ));
        }
    }
}

const LEAVE_COMPOSITE: &str = "leave the composite as it was, and add a new field";

/// `older` stands right after `newer`, both groups or texts.
fn moved_tail(newer: &Part<'_>, older: &Part<'_>) -> String {
    let advice = "add it after the others, or in a new message";
    before_older(&place_of(older.token), newer, older, advice)
}

fn before_older(at: &str, newer: &Part<'_>, older: &Part<'_>, advice: &str) -> String {
    format!(
        "{at}`{}` is new in version {} but stands before `{}` of version {}, so programs with the \
         older schema read wrong values: {advice}",
        newer.path, newer.version, older.path, older.version
    )
}

/// A group or text added to the entries of an older group. An entry does not say
/// how long it is, so an older program goes on right after what it knows of one.
fn in_older_group(part: &Part<'_>, group: &str, since: u16) -> String {
    format!(
        "{}`{}` is new in version {} but stands inside `{group}` of version {since}, so programs \
         with the older schema read it as the next entry: add it in a new message",
        place_of(part.token),
        part.path,
        part.version
    )
}

/// An optional composite field that has no null to write.
fn null_reads_as_zeros(field: &[Token], path: &str) -> Option<String> {
    let nullable = |t: &Token| t.encoding.presence == Presence::Optional;
    let composite = &field[1];
    let suspect = nullable(&field[0])
        && composite.signal == Signal::BeginComposite
        && !field[1..].iter().any(nullable);
    suspect.then(|| {
        format!(
            "{}`{path}` is optional, but no member of its composite `{}` is, so `None` is written \
             as zeros and read back as zeros: add presence=\"optional\" to a member, unless your \
             programs take zeros for absent",
            place_of(&field[0]),
            composite.name
        )
    })
}

/// The members of a message, group or composite, each from its `Begin` to its `End`
/// token. The dimension type of a group is none.
fn members(block: &[Token]) -> impl Iterator<Item = &[Token]> {
    let mut start = 1;
    std::iter::from_fn(move || {
        while start < block.len() - 1 {
            let closing = match block[start].signal {
                Signal::BeginField => Signal::EndField,
                Signal::BeginGroup => Signal::EndGroup,
                Signal::BeginVarData => Signal::EndVarData,
                _ => Signal::EndComposite,
            };
            let end = find_matching_end(block, start, block[start].signal, closing);
            let member = &block[start..=end];
            start = end + 1;
            if member[0].signal != Signal::BeginComposite {
                return Some(member);
            }
        }
        None
    })
}

/// `file:line:column: ` of a token that was read from a schema file.
fn place_of(token: &Token) -> String {
    token.span.as_ref().map_or_else(String::new, |span| {
        format!("{}: ", place(&span.document, span.range.start))
    })
}
