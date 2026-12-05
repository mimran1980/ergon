//! The three outputs (spec 6.7). Every printed string is escaped (Rust
//! `Debug` escaping, or JSON escaping), so a payload cannot send control
//! characters to a terminal (spec 6.8).
//!
//! `compact` follows the generated decoder's `Display` (`Name { field: value,
//! .. }`, schema field names, wire order) and prints more: the match class
//! first, fields `Display` skips (constants, fixed arrays), and raw values
//! where `Display` is lossy (an invalid enum, undefined set bits, binary var
//! data). Its leaf values have the generated text; its containers differ on
//! purpose: a composite or group entry has no type name, and var data is a
//! quoted string or `0x` hex.

use std::fmt::{self, Write};

use crate::reading::{
    Data, Evidence, EvidenceKind, Field, Framed, Framing, Group, Message, Reading, Value,
};

/// One line per message, in the generated decoder's `Display` style.
#[derive(Clone, Copy, Debug)]
pub struct Compact<'r, 'a>(&'r Reading<'a>);

/// A function that turns a field into the text shown beside its raw value.
///
/// It is given the field's path in the message and the field itself, and
/// returns the text to show instead of the field's value, or `None` to leave
/// the value as the `compact` output prints it.
///
/// A path names one field of the whole reading: `ts`, `price.mantissa`,
/// `bids[0].price`. A message read inside var data adds its fields after the
/// data field's path and a `/` (`payload/ts`); a record of framed var data
/// adds its index and a `/` (`payload/0/ts`); the message read after a
/// message adds `+/` (`+/ts`). The candidates of an ambiguous reading are
/// never asked for.
pub type Interpret<'a> = dyn Fn(&str, &Field<'_>) -> Option<String> + 'a;

/// The `compact` output, with each field's own text beside its raw value.
#[derive(Clone, Copy)]
pub struct CompactWith<'r, 'a> {
    reading: &'r Reading<'a>,
    interpret: &'r Interpret<'r>,
}

/// Indented, one field per line, for people.
#[derive(Clone, Copy, Debug)]
pub struct Pretty<'r, 'a>(&'r Reading<'a>);

/// The `pretty` output, with each field's own text beside its raw value.
#[derive(Clone, Copy)]
pub struct PrettyWith<'r, 'a> {
    reading: &'r Reading<'a>,
    interpret: &'r Interpret<'r>,
}

/// One JSON object per record per line, for other programs.
#[derive(Clone, Copy, Debug)]
pub struct Json<'r, 'a>(&'r Reading<'a>);

impl<'a> Reading<'a> {
    /// The `compact` output.
    #[must_use]
    pub const fn compact(&self) -> Compact<'_, 'a> {
        Compact(self)
    }

    /// The `compact` output, with each field's own text beside its raw value.
    #[must_use]
    pub fn compact_with<'r, 'b>(&'r self, interpret: &'b Interpret<'b>) -> CompactWith<'r, 'a>
    where
        'b: 'r,
    {
        CompactWith {
            reading: self,
            interpret,
        }
    }

    /// The `pretty` output.
    #[must_use]
    pub const fn pretty(&self) -> Pretty<'_, 'a> {
        Pretty(self)
    }

    /// The `pretty` output, with each field's own text beside its raw value.
    #[must_use]
    pub fn pretty_with<'r, 'b>(&'r self, interpret: &'b Interpret<'b>) -> PrettyWith<'r, 'a>
    where
        'b: 'r,
    {
        PrettyWith {
            reading: self,
            interpret,
        }
    }

    /// The `json` output.
    #[must_use]
    pub const fn json(&self) -> Json<'_, 'a> {
        Json(self)
    }
}

impl fmt::Display for Framing {
    /// The framing's name as printed: `length-prefix u16 little-endian
    /// payload-only`, `skip-then 10 + sofh big-endian`, ...
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let order = |o: ergo_sbe::ByteOrder| match o {
            ergo_sbe::ByteOrder::LittleEndian => "little-endian",
            ergo_sbe::ByteOrder::BigEndian => "big-endian",
        };
        match self {
            Self::Single => f.write_str("single"),
            Self::BackToBack => f.write_str("back-to-back"),
            Self::LengthPrefix(p) => write!(
                f,
                "length-prefix u{} {} {}",
                p.width.bytes() * 8,
                order(p.byte_order),
                if p.includes_prefix {
                    "including-prefix"
                } else {
                    "payload-only"
                }
            ),
            Self::Sofh { byte_order } => write!(f, "sofh {}", order(*byte_order)),
            Self::AeronFrame => f.write_str("aeron-frame"),
            Self::SkipThen { skip, then } => write!(f, "skip-then {skip} + {then}"),
            Self::Scan => f.write_str("scan"),
        }
    }
}

/// Schema text (names, a package, a constant) is untrusted too: escaped.
fn esc<W: Write>(w: &mut W, text: &str) -> fmt::Result {
    write!(w, "{}", text.escape_debug())
}

fn hex<W: Write>(w: &mut W, bytes: &[u8]) -> fmt::Result {
    w.write_str("0x")?;
    bytes.iter().try_for_each(|b| write!(w, "{b:02x}"))
}

/// A `char` array's text: trailing NULs are padding; `None` when the rest is
/// not UTF-8.
fn chars_text(bytes: &[u8]) -> Option<&str> {
    let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    std::str::from_utf8(bytes.get(..end)?).ok()
}

fn describe(kind: &EvidenceKind) -> String {
    match kind {
        EvidenceKind::InvalidEnum { raw } => format!("invalid enum {raw}"),
        EvidenceKind::UndefinedSetBits { bits } => format!("undefined set bits {bits:#x}"),
        EvidenceKind::OutOfRange => "out of range".into(),
        EvidenceKind::UnprintableChars => "unprintable chars".into(),
        EvidenceKind::InvalidText { encoding } => format!("invalid {}", encoding.escape_debug()),
        EvidenceKind::BlockLengthDiffers { wire, schema } => {
            format!("blockLength {wire} not {schema}")
        }
        EvidenceKind::BytesLeftOver { count } => format!("{count} bytes left over"),
        EvidenceKind::EnumsValid => "enums valid".into(),
        EvidenceKind::CharsPrintable => "chars printable".into(),
        EvidenceKind::TextValid => "text valid".into(),
        EvidenceKind::HeaderIdsFound => "header ids found".into(),
        EvidenceKind::VersionEqual => "version equal".into(),
        EvidenceKind::EndsExactly => "ends exactly".into(),
        EvidenceKind::NewerBytesSkipped { count } => {
            format!("{count} bytes skipped")
        }
    }
}

fn evidence_line<W: Write>(w: &mut W, evidence: &[Evidence]) -> fmt::Result {
    w.write_str("evidence: ")?;
    if evidence.is_empty() {
        return w.write_str("none");
    }
    for (i, e) in evidence.iter().enumerate() {
        let sign = if e.kind.is_against() { '-' } else { '+' };
        let sep = if i == 0 { "" } else { ", " };
        write!(w, "{sep}{sign}{}", describe(&e.kind))?;
        if !e.at.is_empty() {
            w.write_str(" at ")?;
            esc(w, &e.at)?;
        }
    }
    Ok(())
}

// ---- compact ----

impl fmt::Display for Compact<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        compact(f, self.0, "\n", "", &Ctx::none())
    }
}

impl fmt::Display for CompactWith<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        compact(f, self.reading, "\n", "", &Ctx::new(self.interpret))
    }
}

/// What the compact output needs besides the reading: how to interpret a
/// field, if the caller has an interpreter.
#[derive(Clone, Copy, Default)]
struct Ctx<'a> {
    interpret: Option<&'a Interpret<'a>>,
}

impl<'a> Ctx<'a> {
    const fn none() -> Self {
        Self { interpret: None }
    }

    const fn new(interpret: &'a Interpret<'a>) -> Self {
        Self {
            interpret: Some(interpret),
        }
    }

    /// The text to show instead of the field's value, if the caller has one.
    fn text(&self, path: &str, field: &Field<'_>) -> Option<String> {
        self.interpret.and_then(|f| f(path, field))
    }
}

/// The `compact` output on one line: records and trailing messages are
/// joined by ` | ` as inside var data.
pub fn one_line(r: &Reading<'_>) -> String {
    let mut line = String::new();
    // Writing into a `String` cannot fail.
    let _ = compact(&mut line, r, " | ", "", &Ctx::none());
    line
}

/// `sep` separates messages: a newline at top level, ` | ` inside var data.
/// `at` is put before the paths of the reading's fields ([`Interpret`]).
fn compact<W: Write>(
    w: &mut W,
    r: &Reading<'_>,
    sep: &str,
    at: &str,
    ctx: &Ctx<'_>,
) -> fmt::Result {
    match r {
        Reading::Message(m) => compact_message(w, m, sep, at, ctx),
        Reading::Text(t) => write!(w, "Text {t:?}"),
        Reading::Padding(n) => write!(w, "Padding({n})"),
        Reading::Unknown(u) => {
            write!(w, "Unknown({}) ", u.bytes.len())?;
            hex(w, &u.bytes)?;
            u.limit
                .map_or(Ok(()), |limit| write!(w, " [{} limit]", limit.as_str()))
        }
        Reading::Framed(framed) => compact_framed(w, framed, sep, at, ctx),
        Reading::Ambiguous(a) => {
            write!(w, "Ambiguous({}", a.candidates.len())?;
            if a.more > 0 {
                write!(w, "+{}", a.more)?;
            }
            w.write_str("):")?;
            for c in &a.candidates {
                w.write_str(sep)?;
                w.write_str("? ")?;
                // No candidate is the reading, so none is interpreted.
                compact(w, c, " | ", at, &Ctx::none())?;
            }
            Ok(())
        }
    }
}

fn compact_framed<W: Write>(
    w: &mut W,
    framed: &Framed<'_>,
    sep: &str,
    at: &str,
    ctx: &Ctx<'_>,
) -> fmt::Result {
    for (i, record) in framed.records.iter().enumerate() {
        if i > 0 {
            w.write_str(sep)?;
        }
        compact(w, &record.reading, sep, &format!("{at}{i}/"), ctx)?;
    }
    if !framed.pending.is_empty() {
        write!(w, "{sep}Pending({}) ", framed.pending.len())?;
        hex(w, &framed.pending)?;
    }
    Ok(())
}

fn compact_message<W: Write>(
    w: &mut W,
    m: &Message<'_>,
    sep: &str,
    at: &str,
    ctx: &Ctx<'_>,
) -> fmt::Result {
    write!(w, "{} ", m.class.as_str())?;
    esc(w, &m.name)?;
    w.write_str(" ")?;
    compact_fields(w, &m.fields, at, ctx)?;
    if let Some(t) = m.truncated {
        write!(w, " truncated at {} ({})", t.offset, t.cause.id())?;
    }
    if let Some(trailing) = &m.trailing {
        w.write_str(sep)?;
        compact(w, trailing, sep, &format!("{at}+/"), ctx)?;
    }
    Ok(())
}

fn compact_fields<W: Write>(
    w: &mut W,
    fields: &[Field<'_>],
    path: &str,
    ctx: &Ctx<'_>,
) -> fmt::Result {
    w.write_str("{ ")?;
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            w.write_str(", ")?;
        }
        esc(w, &field.name)?;
        w.write_str(": ")?;
        let at = format!("{path}{}", field.name);
        match ctx.text(&at, field) {
            Some(text) => esc(w, &text)?,
            None => compact_value(w, &field.value, &at, ctx)?,
        }
    }
    w.write_str(if fields.is_empty() { "}" } else { " }" })
}

/// A float as the generated `Debug` prints it, except a NaN other than the
/// canonical quiet one, whose sign and payload `NaN` would lose: `NaN(0x..)`
/// with its bits.
fn float_text(nan: bool, bits: u64, canonical: u64, digits: usize, debug: &str) -> String {
    if nan && bits != canonical {
        format!("NaN(0x{bits:0digits$x})")
    } else {
        debug.to_string()
    }
}

fn f32_text(x: f32) -> String {
    float_text(
        x.is_nan(),
        u64::from(x.to_bits()),
        0x7fc0_0000,
        8,
        &format!("{x:?}"),
    )
}

fn f64_text(x: f64) -> String {
    float_text(
        x.is_nan(),
        x.to_bits(),
        0x7ff8_0000_0000_0000,
        16,
        &format!("{x:?}"),
    )
}

fn compact_value<W: Write>(w: &mut W, v: &Value<'_>, path: &str, ctx: &Ctx<'_>) -> fmt::Result {
    match v {
        Value::Int(x) => write!(w, "{x}"),
        Value::UInt(x) => write!(w, "{x}"),
        Value::Float(x) => w.write_str(&f32_text(*x)),
        Value::Double(x) => w.write_str(&f64_text(*x)),
        // As the generated getter: a `char` is its byte value.
        Value::Char(c) => write!(w, "{c}"),
        Value::Chars(bytes) => match chars_text(bytes) {
            Some(text) => write!(w, "{text:?}"),
            None => hex(w, bytes),
        },
        Value::Array(items) => {
            w.write_str("[")?;
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    w.write_str(", ")?;
                }
                compact_value(w, item, path, ctx)?;
            }
            w.write_str("]")
        }
        Value::Null => w.write_str("null"),
        Value::Absent => w.write_str("absent"),
        Value::Cut => w.write_str("cut"),
        Value::Constant {
            value, chars: true, ..
        } => write!(w, "{value:?}"),
        Value::Constant {
            value,
            chars: false,
            ..
        } => esc(w, value),
        Value::Enum { name: Some(n), .. } => esc(w, n),
        Value::Enum { name: None, raw } => write!(w, "invalid({raw})"),
        Value::Set {
            choices, undefined, ..
        } => {
            let mut first = true;
            let mut bar = |w: &mut W| {
                let s = if first { "" } else { "|" };
                first = false;
                w.write_str(s)
            };
            for c in choices {
                bar(w)?;
                esc(w, c)?;
            }
            for bit in (0..64).filter(|b| undefined & (1u64 << b) != 0) {
                bar(w)?;
                write!(w, "bit{bit}")?;
            }
            Ok(())
        }
        Value::Composite(fields) => compact_fields(w, fields, &format!("{path}."), ctx),
        Value::Group(g) => compact_group(w, g, path, ctx),
        Value::Data(d) => compact_data(w, d, path, ctx),
    }
}

fn compact_group<W: Write>(w: &mut W, g: &Group<'_>, path: &str, ctx: &Ctx<'_>) -> fmt::Result {
    w.write_str("[")?;
    for (i, entry) in g.entries.iter().enumerate() {
        if i > 0 {
            w.write_str(", ")?;
        }
        compact_fields(w, entry, &format!("{path}[{i}]."), ctx)?;
    }
    if g.repeated {
        write!(w, " × {}", g.count)?;
    } else if g.entries.len() as u64 != g.count {
        // The walk stopped inside the group: say how many the wire declared.
        let sep = if g.entries.is_empty() { "" } else { " " };
        write!(w, "{sep}({} of {} read)", g.entries.len(), g.count)?;
    }
    w.write_str("]")
}

/// Var data at `path`: a message read inside it asks for its fields' text by
/// `path/` and their own paths.
fn compact_data<W: Write>(w: &mut W, d: &Data<'_>, path: &str, ctx: &Ctx<'_>) -> fmt::Result {
    if let Some(text) = &d.text {
        return write!(w, "{text:?}");
    }
    if d.bytes.is_empty() {
        return w.write_str("\"\"");
    }
    match d.nested.as_deref() {
        Some(Reading::Text(t)) => write!(w, "{t:?}"),
        Some(r @ (Reading::Message(_) | Reading::Framed(_) | Reading::Ambiguous(_))) => {
            w.write_str("<")?;
            compact(w, r, " | ", &format!("{path}/"), ctx)?;
            w.write_str(">")
        }
        _ => hex(w, &d.bytes),
    }
}

// ---- pretty ----

impl fmt::Display for Pretty<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        pretty(f, self.0, 0, "", &Ctx::none())
    }
}

impl fmt::Display for PrettyWith<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        pretty(f, self.reading, 0, "", &Ctx::new(self.interpret))
    }
}

fn pad<W: Write>(w: &mut W, indent: usize) -> fmt::Result {
    write!(w, "{:indent$}", "")
}

fn pretty<W: Write>(
    w: &mut W,
    r: &Reading<'_>,
    indent: usize,
    path: &str,
    ctx: &Ctx<'_>,
) -> fmt::Result {
    pad(w, indent)?;
    match r {
        Reading::Message(m) => pretty_message(w, m, indent, path, ctx),
        Reading::Text(t) => writeln!(w, "Text, {} bytes: {t:?}", t.len()),
        Reading::Padding(n) => writeln!(w, "Padding, {n} bytes"),
        Reading::Unknown(u) => {
            write!(w, "Unknown, {} bytes", u.bytes.len())?;
            if let Some(limit) = u.limit {
                write!(w, " ({} limit)", limit.as_str())?;
            }
            writeln!(w)?;
            hexdump(w, &u.bytes, indent + 2)
        }
        Reading::Framed(f) => {
            write!(w, "framing: {}, {} records", f.framing, f.records.len())?;
            if !f.pending.is_empty() {
                write!(w, ", {} bytes pending", f.pending.len())?;
            }
            writeln!(w)?;
            for (i, rec) in f.records.iter().enumerate() {
                pad(w, indent)?;
                write!(w, "record {i} at {}, {} bytes", rec.offset, rec.length)?;
                if rec.fragments > 1 {
                    write!(w, ", {} fragments", rec.fragments)?;
                }
                writeln!(w, ":")?;
                pretty(w, &rec.reading, indent + 2, &format!("{path}{i}/"), ctx)?;
            }
            if !f.pending.is_empty() {
                pad(w, indent)?;
                writeln!(w, "pending, {} bytes:", f.pending.len())?;
                hexdump(w, &f.pending, indent + 2)?;
            }
            Ok(())
        }
        Reading::Ambiguous(a) => {
            write!(w, "Ambiguous: {} candidates", a.candidates.len())?;
            if a.more > 0 {
                write!(w, ", {} more not listed", a.more)?;
            }
            writeln!(w)?;
            for (i, c) in a.candidates.iter().enumerate() {
                pad(w, indent)?;
                writeln!(w, "candidate {i}:")?;
                // No candidate is the reading, so none is interpreted.
                pretty(w, c, indent + 2, path, &Ctx::none())?;
            }
            Ok(())
        }
    }
}

fn pretty_message<W: Write>(
    w: &mut W,
    m: &Message<'_>,
    indent: usize,
    path: &str,
    ctx: &Ctx<'_>,
) -> fmt::Result {
    esc(w, &m.name)?;
    write!(
        w,
        "  {}  schema {} v{} (",
        m.class.as_str(),
        m.schema.id,
        m.schema.version
    )?;
    esc(w, &m.schema.package)?;
    write!(w, ")  template {}  ", m.template_id)?;
    if let Some(h) = m.header {
        write!(w, "wire v{} blockLength {}  ", h.version, h.block_length)?;
    }
    write!(w, "{} bytes  ", m.consumed)?;
    match m.truncated {
        Some(t) => write!(w, "truncated at {} ({})  ", t.offset, t.cause.id())?,
        None => w.write_str("complete  ")?,
    }
    evidence_line(w, &m.evidence)?;
    writeln!(w)?;
    pretty_fields(w, &m.fields, indent + 2, path, ctx)?;
    if let Some(trailing) = &m.trailing {
        pad(w, indent)?;
        writeln!(w, "then:")?;
        pretty(w, trailing, indent + 2, &format!("{path}+/"), ctx)?;
    }
    Ok(())
}

fn pretty_fields<W: Write>(
    w: &mut W,
    fields: &[Field<'_>],
    indent: usize,
    path: &str,
    ctx: &Ctx<'_>,
) -> fmt::Result {
    for field in fields {
        pad(w, indent)?;
        esc(w, &field.name)?;
        w.write_str(":")?;
        let at = format!("{path}{}", field.name);
        match &field.value {
            Value::Composite(members) => {
                writeln!(w)?;
                pretty_fields(w, members, indent + 2, &format!("{at}."), ctx)?;
            }
            Value::Group(g) => {
                write!(w, " {} entries", g.count)?;
                if g.repeated {
                    write!(w, " of 0 bytes, one shown")?;
                } else if g.entries.len() as u64 != g.count {
                    write!(w, ", {} read", g.entries.len())?;
                }
                writeln!(w)?;
                for (i, entry) in g.entries.iter().enumerate() {
                    pad(w, indent + 2)?;
                    writeln!(w, "[{i}]")?;
                    pretty_fields(w, entry, indent + 4, &format!("{at}[{i}]."), ctx)?;
                }
            }
            Value::Data(d) => {
                if let Some(
                    r @ (Reading::Message(_) | Reading::Framed(_) | Reading::Ambiguous(_)),
                ) = d.nested.as_deref()
                {
                    writeln!(w, " {} bytes", d.bytes.len())?;
                    pretty(w, r, indent + 2, &format!("{at}/"), ctx)?;
                } else {
                    w.write_str(" ")?;
                    compact_data(w, d, &at, ctx)?;
                    writeln!(w)?;
                }
            }
            Value::Char(c) if c.is_ascii_graphic() || *c == b' ' => {
                writeln!(w, " {c} {:?}", char::from(*c))?;
            }
            other => {
                w.write_str(" ")?;
                match ctx.text(&at, field) {
                    Some(text) => esc(w, &text)?,
                    None => compact_value(w, other, &at, ctx)?,
                }
                writeln!(w)?;
            }
        }
    }
    Ok(())
}

fn hexdump<W: Write>(w: &mut W, bytes: &[u8], indent: usize) -> fmt::Result {
    for (row, chunk) in bytes.chunks(16).enumerate() {
        pad(w, indent)?;
        write!(w, "{:04x} ", row * 16)?;
        for i in 0..16 {
            match chunk.get(i) {
                Some(b) => write!(w, " {b:02x}")?,
                None => w.write_str("   ")?,
            }
        }
        w.write_str("  |")?;
        for &b in chunk {
            w.write_char(if b.is_ascii_graphic() || b == b' ' {
                char::from(b)
            } else {
                '.'
            })?;
        }
        writeln!(w, "|")?;
    }
    Ok(())
}

// ---- json ----

impl fmt::Display for Json<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Reading::Framed(framed) => {
                for (i, rec) in framed.records.iter().enumerate() {
                    write!(f, "{{\"framing\":")?;
                    json_str(f, &framed.framing.to_string())?;
                    write!(
                        f,
                        ",\"record\":{i},\"offset\":{},\"length\":{},\"fragments\":{},",
                        rec.offset, rec.length, rec.fragments
                    )?;
                    json_members(f, &rec.reading)?;
                    writeln!(f, "}}")?;
                }
                if !framed.pending.is_empty() {
                    write!(f, "{{\"framing\":")?;
                    json_str(f, &framed.framing.to_string())?;
                    write!(f, ",\"pending\":")?;
                    json_hex(f, &framed.pending)?;
                    writeln!(f, "}}")?;
                }
                Ok(())
            }
            other => {
                json_reading(f, other)?;
                writeln!(f)
            }
        }
    }
}

fn json_str<W: Write>(w: &mut W, s: &str) -> fmt::Result {
    w.write_char('"')?;
    for c in s.chars() {
        match c {
            '"' => w.write_str("\\\"")?,
            '\\' => w.write_str("\\\\")?,
            // C0, DEL and C1 controls: none reaches a terminal raw.
            c if c.is_control() => write!(w, "\\u{:04x}", u32::from(c))?,
            c => w.write_char(c)?,
        }
    }
    w.write_char('"')
}

fn json_hex<W: Write>(w: &mut W, bytes: &[u8]) -> fmt::Result {
    w.write_char('"')?;
    hex(w, bytes)?;
    w.write_char('"')
}

fn json_reading<W: Write>(w: &mut W, r: &Reading<'_>) -> fmt::Result {
    w.write_char('{')?;
    json_members(w, r)?;
    w.write_char('}')
}

/// A reading's object members, without the braces (records add their own).
fn json_members<W: Write>(w: &mut W, r: &Reading<'_>) -> fmt::Result {
    match r {
        Reading::Message(m) => json_message(w, m),
        Reading::Text(t) => {
            w.write_str("\"type\":\"text\",\"text\":")?;
            json_str(w, t)
        }
        Reading::Padding(n) => write!(w, "\"type\":\"padding\",\"length\":{n}"),
        Reading::Unknown(u) => {
            write!(
                w,
                "\"type\":\"unknown\",\"length\":{},\"hex\":",
                u.bytes.len()
            )?;
            json_hex(w, &u.bytes)?;
            w.write_str(",\"limit\":")?;
            match u.limit {
                Some(limit) => json_str(w, limit.as_str()),
                None => w.write_str("null"),
            }
        }
        Reading::Ambiguous(a) => {
            w.write_str("\"type\":\"ambiguous\",\"candidates\":[")?;
            for (i, c) in a.candidates.iter().enumerate() {
                if i > 0 {
                    w.write_char(',')?;
                }
                json_reading(w, c)?;
            }
            write!(w, "],\"more\":{}", a.more)
        }
        Reading::Framed(f) => {
            w.write_str("\"type\":\"framed\",\"framing\":")?;
            json_str(w, &f.framing.to_string())?;
            w.write_str(",\"records\":[")?;
            for (i, rec) in f.records.iter().enumerate() {
                if i > 0 {
                    w.write_char(',')?;
                }
                write!(
                    w,
                    "{{\"offset\":{},\"length\":{},\"fragments\":{},\"reading\":",
                    rec.offset, rec.length, rec.fragments
                )?;
                json_reading(w, &rec.reading)?;
                w.write_char('}')?;
            }
            w.write_str("],\"pending\":")?;
            json_hex(w, &f.pending)
        }
    }
}

fn json_message<W: Write>(w: &mut W, m: &Message<'_>) -> fmt::Result {
    write!(
        w,
        "\"type\":\"message\",\"class\":\"{}\",\"message\":",
        m.class.as_str()
    )?;
    json_str(w, &m.name)?;
    w.write_str(",\"schema\":{\"package\":")?;
    json_str(w, &m.schema.package)?;
    write!(
        w,
        ",\"id\":{},\"version\":{}}},\"template\":{},\"header\":",
        m.schema.id, m.schema.version, m.template_id
    )?;
    match m.header {
        Some(h) => write!(
            w,
            "{{\"blockLength\":{},\"templateId\":{},\"schemaId\":{},\"version\":{}}}",
            h.block_length, h.template_id, h.schema_id, h.version
        )?,
        None => w.write_str("null")?,
    }
    write!(
        w,
        ",\"actingVersion\":{},\"actingBlockLength\":{},\"consumed\":{},\"complete\":{},\"truncated\":",
        m.acting_version,
        m.acting_block_length,
        m.consumed,
        m.truncated.is_none()
    )?;
    match m.truncated {
        Some(t) => write!(
            w,
            "{{\"offset\":{},\"cause\":\"{}\"}}",
            t.offset,
            t.cause.id()
        )?,
        None => w.write_str("null")?,
    }
    w.write_str(",\"evidence\":[")?;
    for (i, e) in m.evidence.iter().enumerate() {
        if i > 0 {
            w.write_char(',')?;
        }
        w.write_str("{\"kind\":")?;
        json_str(w, &describe(&e.kind))?;
        write!(w, ",\"against\":{},\"at\":", e.kind.is_against())?;
        json_str(w, &e.at)?;
        w.write_char('}')?;
    }
    w.write_str("],\"fields\":")?;
    json_fields(w, &m.fields)?;
    w.write_str(",\"trailing\":")?;
    match &m.trailing {
        Some(t) => json_reading(w, t),
        None => w.write_str("null"),
    }
}

fn json_fields<W: Write>(w: &mut W, fields: &[Field<'_>]) -> fmt::Result {
    w.write_char('{')?;
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            w.write_char(',')?;
        }
        json_str(w, &f.name)?;
        w.write_char(':')?;
        json_value(w, &f.value)?;
    }
    w.write_char('}')
}

fn json_float<W: Write>(w: &mut W, finite: bool, text: &str) -> fmt::Result {
    if finite {
        w.write_str(text)
    } else {
        json_str(w, text)
    }
}

fn json_value<W: Write>(w: &mut W, v: &Value<'_>) -> fmt::Result {
    match v {
        Value::Int(x) => write!(w, "{x}"),
        Value::UInt(x) => write!(w, "{x}"),
        Value::Float(x) => json_float(w, x.is_finite(), &f32_text(*x)),
        Value::Double(x) => json_float(w, x.is_finite(), &f64_text(*x)),
        // As `JsonPrinter`: a string of one char, a zero byte included.
        Value::Char(c) if c.is_ascii() => json_str(w, char::from(*c).encode_utf8(&mut [0; 4])),
        // It casts the signed byte to a UTF-16 unit, so 0xE9 is U+FFE9.
        Value::Char(c) => write!(w, "\"\\uff{c:02x}\""),
        Value::Chars(bytes) => match chars_text(bytes) {
            Some(text) => json_str(w, text),
            None => json_hex(w, bytes),
        },
        Value::Array(items) => {
            w.write_char('[')?;
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    w.write_char(',')?;
                }
                json_value(w, item)?;
            }
            w.write_char(']')
        }
        Value::Null => w.write_str("null"),
        Value::Absent => w.write_str("{\"absent\":true}"),
        Value::Cut => w.write_str("{\"cut\":true}"),
        Value::Constant { typed, .. } => json_value(w, typed),
        Value::Enum { name: Some(n), .. } => json_str(w, n),
        Value::Enum { name: None, raw } => write!(w, "{{\"invalid\":{raw}}}"),
        Value::Set {
            choices, undefined, ..
        } => {
            w.write_char('[')?;
            let bits = (0..64)
                .filter(|b| undefined & (1u64 << b) != 0)
                .map(|b| format!("bit{b}"));
            for (i, name) in choices.iter().cloned().chain(bits).enumerate() {
                if i > 0 {
                    w.write_char(',')?;
                }
                json_str(w, &name)?;
            }
            w.write_char(']')
        }
        Value::Composite(fields) => json_fields(w, fields),
        Value::Group(g) if g.repeated => {
            write!(w, "{{\"count\":{},\"each\":", g.count)?;
            match g.entries.first() {
                Some(entry) => json_fields(w, entry)?,
                None => w.write_str("null")?,
            }
            w.write_char('}')
        }
        Value::Group(g) => {
            // A group the walk stopped inside says how many the wire declared.
            let partial = g.entries.len() as u64 != g.count;
            if partial {
                write!(w, "{{\"count\":{},\"read\":", g.count)?;
            }
            w.write_char('[')?;
            for (i, entry) in g.entries.iter().enumerate() {
                if i > 0 {
                    w.write_char(',')?;
                }
                json_fields(w, entry)?;
            }
            w.write_char(']')?;
            if partial {
                w.write_char('}')?;
            }
            Ok(())
        }
        Value::Data(d) => {
            if let Some(text) = &d.text {
                return json_str(w, text);
            }
            match d.nested.as_deref() {
                Some(Reading::Text(t)) => json_str(w, t),
                Some(r @ (Reading::Message(_) | Reading::Framed(_) | Reading::Ambiguous(_))) => {
                    w.write_str("{\"hex\":")?;
                    json_hex(w, &d.bytes)?;
                    w.write_str(",\"reading\":")?;
                    json_reading(w, r)?;
                    w.write_char('}')
                }
                _ => json_hex(w, &d.bytes),
            }
        }
    }
}
