//! Compare resolved wire layouts. IDs are scoped to their message or group.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use ergo_sbe::{Encoding, Ir, Presence, PrimitiveType, SchemaSource, Signal, Token, parse};

pub fn run(args: &[OsString]) -> Result<ExitCode, String> {
    if let [flag] = args
        && (flag == "--help" || flag == "-h")
    {
        io::stdout()
            .write_all(super::USAGE.as_bytes())
            .map_err(|e| e.to_string())?;
        return Ok(ExitCode::SUCCESS);
    }
    let [old, new] = args else {
        return Err("usage: sbe-inspect compat OLD NEW".into());
    };
    let load = |file: &OsString| {
        let path = Path::new(file);
        parse(SchemaSource::file(path)).map_err(|e| format!("{}: {e}", path.display()))
    };
    let report = compare(&load(old)?, &load(new)?);
    let mut out = io::stdout().lock();
    for (result, line) in &report.lines {
        writeln!(out, "{}: {line}", result.label()).map_err(|e| e.to_string())?;
    }
    writeln!(out, "{}", report.verdict.label()).map_err(|e| e.to_string())?;
    Ok(ExitCode::from(match report.verdict {
        Verdict::Compatible => 0,
        Verdict::Unknown => 2,
        Verdict::Breaking => 1,
    }))
}

#[derive(Clone, Copy, Default, Eq, Ord, PartialEq, PartialOrd)]
enum Verdict {
    #[default]
    Compatible,
    Unknown,
    Breaking,
}

impl Verdict {
    const fn label(self) -> &'static str {
        match self {
            Self::Compatible => "compatible",
            Self::Unknown => "unknown",
            Self::Breaking => "breaking",
        }
    }
}

#[derive(Default)]
struct Report {
    verdict: Verdict,
    lines: Vec<(Verdict, String)>,
}

impl Report {
    fn record(&mut self, verdict: Verdict, message: String) {
        self.verdict = self.verdict.max(verdict);
        self.lines.push((verdict, message));
    }
}

struct Member<'a> {
    token: &'a Token,
    ty: &'a [Token],
    tail_index: usize,
    children: BTreeMap<u16, Self>,
}

type Composites<'a> = BTreeMap<&'a str, &'a [Token]>;
type EnumValues<'a> = BTreeMap<(&'a str, &'a str), &'a str>;

// As in the inspector's walk plan, only the top-level definitions have
// resolved member offsets. Inlined copies can still omit them.
fn definitions(ir: &Ir) -> (Composites<'_>, EnumValues<'_>) {
    let mut types = BTreeMap::new();
    let mut stack = Vec::new();
    let mut values = BTreeMap::new();
    let mut enum_name = None;
    for (i, token) in ir.tokens.iter().enumerate() {
        match token.signal {
            Signal::BeginMessage => break,
            Signal::BeginEnum => enum_name = Some(token.name.as_str()),
            Signal::EndEnum => enum_name = None,
            Signal::Encoding => {
                if let (Some(name), Some(value)) =
                    (enum_name, token.encoding.constant_value.as_deref())
                {
                    values.insert((name, token.name.as_str()), value);
                }
            }
            Signal::BeginComposite => stack.push(i),
            Signal::EndComposite => {
                if let Some(start) = stack.pop()
                    && stack.is_empty()
                {
                    types.insert(token.name.as_str(), &ir.tokens[start..=i]);
                }
            }
            _ => {}
        }
    }
    (types, values)
}

// Only message, field, group and data openings have IDs. The tokens up to
// the next ID or block end describe the field's type or group dimension.
fn members<'a>(
    items: &mut impl Iterator<Item = &'a [Token]>,
    types: &Composites<'a>,
) -> BTreeMap<u16, Member<'a>> {
    let mut block = BTreeMap::new();
    let mut tail_index = 0;
    while let Some(item) = items.next() {
        let token = &item[0];
        let Some(id) = token.id else { break };
        let children = match token.signal {
            Signal::BeginMessage | Signal::BeginGroup => members(items, types),
            _ => BTreeMap::new(),
        };
        let ty = match item.get(1) {
            Some(t) if t.signal == Signal::BeginComposite => types[t.name.as_str()],
            _ => &item[1..],
        };
        block.insert(
            id,
            Member {
                token,
                ty,
                tail_index,
                children,
            },
        );
        if matches!(token.signal, Signal::BeginGroup | Signal::BeginVarData) {
            tail_index += 1;
        }
    }
    block
}

fn messages<'a>(ir: &'a Ir, types: &Composites<'a>) -> BTreeMap<u16, Member<'a>> {
    let items = ir.tokens.chunk_by(|_, next| {
        next.id.is_none() && !matches!(next.signal, Signal::EndGroup | Signal::EndMessage)
    });
    members(
        &mut items.skip_while(|item| item[0].signal != Signal::BeginMessage),
        types,
    )
}

fn same_encoding(a: &Encoding, b: &Encoding, renumbered: &EnumValues<'_>) -> bool {
    a.primitive_type == b.primitive_type
        && a.length.unwrap_or(1) == b.length.unwrap_or(1)
        && a.presence == b.presence
        && a.constant_value == b.constant_value
        && (a.primitive_type == Some(PrimitiveType::Char)
            || a.constant_value
                .as_deref()
                .and_then(|v| v.split_once('.'))
                .is_none_or(|name| !renumbered.contains_key(&name)))
        && a.is_variable_length == b.is_variable_length
        && a.character_encoding == b.character_encoding
        && (a.presence != Presence::Optional || a.null_value == b.null_value)
}

fn choice(t: &Token) -> (&str, Option<&str>, u16) {
    (
        &t.name,
        t.encoding.constant_value.as_deref(),
        t.encoding.since_version,
    )
}

// Enum values and set choices take no extra space. Old readers differ in
// how they handle new values, so report an extension separately.
fn type_change(old: &[Token], new: &[Token], renumbered: &EnumValues<'_>) -> Verdict {
    // Keep each list of choices with its own enum or set inside a composite.
    let same_type = |_: &Token, next: &Token| next.signal == Signal::Encoding;
    let mut next = new.chunk_by(same_type);
    for left in old.chunk_by(same_type) {
        let Some(right) = next.next() else {
            return Verdict::Breaking;
        };
        let (a, b) = (&left[0], &right[0]);
        if a.signal != b.signal
            || !same_encoding(&a.encoding, &b.encoding, renumbered)
            || a.encoding.offset != b.encoding.offset
            || a.encoding.since_version != b.encoding.since_version
            || (a.signal == Signal::BeginEnum && a.encoding.null_value != b.encoding.null_value)
            || (a.signal == Signal::BeginField && a.name != b.name)
        {
            return Verdict::Breaking;
        }
        if left.len() > 1 {
            let values: BTreeSet<_> = right[1..].iter().map(choice).collect();
            if !left[1..].iter().map(choice).all(|v| values.contains(&v)) {
                return Verdict::Breaking;
            }
        }
    }
    if next.next().is_some() {
        return Verdict::Breaking;
    }
    if old.len() == new.len() {
        Verdict::Compatible
    } else {
        Verdict::Unknown
    }
}

fn compare(old: &Ir, new: &Ir) -> Report {
    let mut report = Report::default();
    if old.id != new.id {
        report.record(
            Verdict::Breaking,
            format!("schemaId {} -> {}", old.id, new.id),
        );
    }
    if old.version > new.version {
        report.record(
            Verdict::Breaking,
            format!("version {} -> {}", old.version, new.version),
        );
    }
    if old.byte_order != new.byte_order {
        report.record(
            Verdict::Breaking,
            format!("byteOrder {:?} -> {:?}", old.byte_order, new.byte_order),
        );
    }
    // Integer valueRefs keep the name (Enum.value) in the field encoding.
    // Only a use of a changed value matters, not the enum declaration alone.
    let (before, mut renumbered) = definitions(old);
    let (after, current) = definitions(new);
    renumbered.retain(|name, value| current.get(name) != Some(value));
    let change = type_change(
        before[old.header_type.as_str()],
        after[new.header_type.as_str()],
        &renumbered,
    );
    if change != Verdict::Compatible {
        report.record(change, "message header changed".into());
    }
    compare_block(
        &mut report,
        &renumbered,
        old.version,
        "",
        false,
        &messages(old, &before),
        &messages(new, &after),
    );
    report
}

fn compare_block(
    report: &mut Report,
    renumbered: &EnumValues<'_>,
    version: u16,
    prefix: &str,
    in_group: bool,
    old: &BTreeMap<u16, Member<'_>>,
    new: &BTreeMap<u16, Member<'_>>,
) {
    for (id, a) in old {
        let path = format!("{prefix}{} (id {id})", a.token.name);
        let Some(b) = new.get(id) else {
            report.record(Verdict::Breaking, format!("removed {path}"));
            continue;
        };
        let x = &a.token.encoding;
        let y = &b.token.encoding;
        if x.since_version != y.since_version {
            report.record(
                Verdict::Breaking,
                format!(
                    "{path} sinceVersion {} -> {}",
                    x.since_version, y.since_version
                ),
            );
        }
        let change = if a.token.signal == b.token.signal && same_encoding(x, y, renumbered) {
            type_change(a.ty, b.ty, renumbered)
        } else {
            Verdict::Breaking
        };
        match change {
            Verdict::Breaking => report.record(change, format!("retyped {path}")),
            Verdict::Unknown => report.record(change, format!("{path} enum or set extended")),
            Verdict::Compatible => {}
        }
        let from = x.offset.unwrap_or_default();
        let to = y.offset.unwrap_or_default();
        if a.token.signal == Signal::BeginField && from != to {
            report.record(
                Verdict::Breaking,
                format!("moved {path} offset {from} -> {to}"),
            );
        }
        if matches!(a.token.signal, Signal::BeginGroup | Signal::BeginVarData)
            && a.tail_index != b.tail_index
        {
            report.record(Verdict::Breaking, format!("moved {path} in tail"));
        }
        if matches!(a.token.signal, Signal::BeginMessage | Signal::BeginGroup) {
            if from != to {
                let result = if from > to {
                    Verdict::Breaking
                } else {
                    Verdict::Compatible
                };
                report.record(result, format!("{path} blockLength {from} -> {to}"));
            }
            compare_block(
                report,
                renumbered,
                version,
                &format!("{prefix}{}.", a.token.name),
                a.token.signal == Signal::BeginGroup,
                &a.children,
                &b.children,
            );
        }
    }
    for (id, b) in new {
        if old.contains_key(id) {
            continue;
        }
        let t = b.token;
        let added = format!("added {prefix}{} (id {id})", t.name);
        if t.signal == Signal::BeginMessage || t.encoding.presence == Presence::Constant {
            report.record(Verdict::Compatible, added);
        } else if t.encoding.since_version <= version {
            report.record(
                Verdict::Breaking,
                format!("{added} needs sinceVersion > {version}"),
            );
        } else if t.signal == Signal::BeginField {
            report.record(Verdict::Compatible, added);
        } else if in_group {
            report.record(
                Verdict::Breaking,
                format!("{added} changes the group entry tail"),
            );
        } else {
            report.record(Verdict::Unknown, format!("{added} needs external framing"));
        }
    }
}
