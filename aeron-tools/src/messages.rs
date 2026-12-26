//! The Messages tab's data.
//!
//! Tapped messages decoded with the schemas given at start and the built-in
//! Aeron ones (`ergo-sbe-inspect`), kept in a bounded ring, counted per
//! message type (C6), and each as a table row, a JSON object, or raw bytes.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::fmt::Write as _;
use std::sync::Arc;

use ergo_sbe_inspect::{Catalogue, Field, Framing, Inspector, MatchClass, Reading};
use serde_json::{Value, json};

use crate::interpret::{self, Interpreter};
use crate::payload;
use crate::tables::{Table, clean, utc};
use crate::tap::{Batch, Captured};

/// Messages the ring keeps; older ones drop off (counted).
pub const RING: usize = 5000;

/// Bytes the ring keeps (messages and their text); older ones drop off
/// (counted), though the newest is always kept, however large (at most
/// [`crate::budget::MESSAGE`]).
pub const RING_BYTES: usize = crate::budget::LIST;

/// Bytes of text, and of interpretations, kept for one listed message.
const KEPT_TEXT: usize = 64 << 10;
const OUTPUT_CUT: &str = " [output limit reached]";

struct BoundedText {
    text: String,
    room: usize,
}

impl fmt::Write for BoundedText {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let left = self.room - self.text.len();
        if text.len() <= left {
            self.text.push_str(text);
            return Ok(());
        }
        self.text.push_str(&text[..text.floor_char_boundary(left)]);
        Err(fmt::Error)
    }
}

fn bounded_text(value: impl fmt::Display, limit: usize) -> (String, bool) {
    let mut out = BoundedText {
        text: String::new(),
        room: limit,
    };
    let cut = write!(out, "{value}").is_err();
    (out.text, cut)
}

fn compact_text(value: impl fmt::Display) -> String {
    let (mut text, cut) = bounded_text(value, KEPT_TEXT - OUTPUT_CUT.len());
    if cut {
        text.push_str(OUTPUT_CUT);
    }
    text
}

/// What a listed message costs in memory, near enough.
fn size(d: &Decoded) -> usize {
    size_of::<Decoded>()
        + d.bytes.capacity()
        + d.line.capacity()
        + d.name.capacity()
        + meanings_size(&d.interpreted)
}

fn meanings_size(meanings: &interpret::Interpretations) -> usize {
    meanings
        .iter()
        .map(|(path, i)| {
            let raw = match &i.raw {
                interpret::Value::Enum { name, .. } => name.as_ref().map_or(0, String::capacity),
                interpret::Value::Flags { names, .. } => {
                    names.capacity() * size_of::<String>()
                        + names.iter().map(String::capacity).sum::<usize>()
                }
                _ => 0,
            };
            128 + path.capacity()
                + i.interpreted.value.capacity()
                + raw
                + i.interpreted.unit.as_ref().map_or(0, String::capacity)
        })
        .sum()
}

/// `d` as it is kept: no spare capacity, long text cut (the preview reads
/// the bytes again), and no interpretations larger than the text.
fn slim(mut d: Decoded) -> Decoded {
    if d.line.len() > KEPT_TEXT {
        d.line.truncate(d.line.floor_char_boundary(KEPT_TEXT));
        d.line.push_str(" ..");
    }
    if meanings_size(&d.interpreted) > KEPT_TEXT {
        d.interpreted.clear();
    }
    d.line.shrink_to_fit();
    d.bytes.shrink_to_fit();
    d
}

/// The most text one copy puts on the clipboard, in bytes. In base64 it
/// stays under the 75 KB that terminals and multiplexers commonly accept in
/// one OSC 52 sequence.
pub const COPY_LIMIT: usize = 55_000;

/// As many whole `lines` as fit [`COPY_LIMIT`], joined, and how many.
pub(crate) fn clipboard(lines: &[String]) -> (String, usize) {
    let mut size = 0;
    let fit = lines
        .iter()
        .take_while(|line| {
            size += line.len() + 1;
            size <= COPY_LIMIT + 1
        })
        .count();
    (lines[..fit].join("\n"), fit)
}

/// The Messages tab's columns.
pub const COLUMNS: [&str; 6] = [
    "position",
    "seen (UTC)",
    "bytes",
    "class",
    "message",
    "decoded",
];

/// What a message was read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A JSON object or array.
    Json,
    /// Shown as bytes, unread.
    Raw,
    /// The header's `schemaId` and `templateId` are both loaded.
    Exact,
    /// The `templateId` is in a loaded schema with another id.
    TemplateOnly,
    /// No usable header: read as a bare message body.
    Inferred,
    /// Plain text.
    Text,
    /// An Aeron padding frame.
    Padding,
    /// Several schemas would read it.
    Ambiguous,
    /// Nothing reads it.
    Unknown,
}

impl Class {
    /// The class as printed.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Raw => "Raw",
            Self::Exact => "Exact",
            Self::TemplateOnly => "TemplateOnly",
            Self::Inferred => "Inferred",
            Self::Text => "Text",
            Self::Padding => "Padding",
            Self::Ambiguous => "Ambiguous",
            Self::Unknown => "Unknown",
        }
    }
}

impl From<MatchClass> for Class {
    fn from(class: MatchClass) -> Self {
        match class {
            MatchClass::Exact => Self::Exact,
            MatchClass::TemplateOnly => Self::TemplateOnly,
            MatchClass::Inferred => Self::Inferred,
        }
    }
}

/// One tapped message, decoded once when it arrives.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    /// Stream position of its first frame.
    pub position: i64,
    /// When the tap read it, ms since the epoch.
    pub seen_ms: i64,
    /// Session id.
    pub session_id: i32,
    /// Stream id.
    pub stream_id: i32,
    /// The message bytes.
    pub bytes: Vec<u8>,
    /// What it was read as.
    pub class: Class,
    /// The message's schema name, `JSON` for JSON payloads or `?` without a name.
    pub name: String,
    /// The `compact` reading on one line, safe to print.
    pub line: String,
    /// What the fields mean, by the field's path in the message. Empty when
    /// nothing was interpreted.
    pub interpreted: interpret::Interpretations,
}

/// The first bytes as hex, for a payload no schema reads.
fn hex(bytes: &[u8]) -> String {
    let mut s = format!("{} bytes ", bytes.len());
    for b in bytes.iter().take(16) {
        let _ = write!(s, " {b:02x}");
    }
    if bytes.len() > 16 {
        s.push_str(" ..");
    }
    s
}

#[cfg(feature = "test-seams")]
thread_local! {
    static LARGEST_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test seam (feature `test-seams`): the most bytes any one reading by the
/// inspector took on this thread since the last call, which resets it. The
/// inspector's memory grows with what it is given, so this is what bounds it.
#[cfg(feature = "test-seams")]
#[doc(hidden)]
#[must_use]
pub fn take_largest_read() -> usize {
    LARGEST_READ.with(|c| c.replace(0))
}

fn read<'a>(catalogue: &Catalogue, bytes: &'a [u8]) -> Reading<'a> {
    #[cfg(feature = "test-seams")]
    LARGEST_READ.with(|c| c.set(c.get().max(bytes.len())));
    // One Aeron message is one payload; messages after it are still read
    // (the inspector retries trailing bytes).
    Inspector::new(catalogue)
        .with_allocation_budget(crate::budget::DECODE / 2)
        .with_framing(Framing::Single)
        .inspect(bytes)
}

/// The schemas messages are read with: the user's and the tool's own.
#[derive(Clone, Copy, Debug, Default)]
pub struct Schemas<'a> {
    /// The schemas the user gave. Where an id clashes, these win.
    pub user: Option<&'a Catalogue>,
    /// The built-in Aeron schemas ([`crate::builtin::catalogue`]); `None`
    /// when they are off. They name only a message whose header carries one
    /// of their schema ids and a template they have.
    pub builtin: Option<&'a Catalogue>,
}

impl<'a> From<Option<&'a Catalogue>> for Schemas<'a> {
    fn from(user: Option<&'a Catalogue>) -> Self {
        Self {
            user,
            builtin: None,
        }
    }
}

/// The SBE message header's length.
const SBE_HEADER: usize = 8;
/// The Cluster schema's `SessionMessageHeader`: what a cluster client's own
/// message travels behind.
const SESSION_HEADER: (u16, u16) = (111, 1);

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    bytes
        .get(at..at.checked_add(2)?)
        .and_then(|b| <[u8; 2]>::try_from(b).ok())
        .map(u16::from_le_bytes)
}

/// The built-in schemas, when `bytes` start with a header of one of their
/// ids that no schema of the user's has.
fn claimed<'a>(schemas: Schemas<'a>, bytes: &[u8]) -> Option<&'a Catalogue> {
    let id = u16_at(bytes, 4)?;
    let has = |c: &Catalogue| c.schemas().any(|s| s.id == id);
    schemas
        .builtin
        .filter(|b| has(b) && !schemas.user.is_some_and(has))
}

/// One message as read: by the user's schemas, or the built-in one that
/// named it.
struct Read<'a> {
    reading: Reading<'a>,
    builtin: bool,
    /// A message reading that does not decode `bytes` (see [`decodes`]): kept
    /// for the detail pane as a marked guess, never used to name the row.
    guess: bool,
}

/// Whether `reading` decodes a message of `len` bytes: the header's schema id
/// and template id both match a loaded schema (`Exact`), nothing was cut, and
/// the reading uses every byte. A `TemplateOnly` or `Inferred` reading, or one
/// with bytes left over, is a guess: fields read from it would be invented.
///
/// `len` is what was read and `whole` the message's length. A message longer
/// than the start a row is read from (`len < whole`) is named by its header
/// alone, because its end is not read; the row says so.
///
/// A header whose `version` is above the loaded schema's comes from a newer
/// writer, which SBE lets append groups and var data after the ones this
/// version knows: bytes left over are then expected ([`appended`]), not a
/// sign of another message. The version is untrusted wire data (up to
/// 65535), so it only tolerates and counts the leftover bytes of a message
/// that is already bounded by `len` (the 16 KiB a row reads): the ids must
/// still match and a cut message is still refused. The leftover is read as
/// any trailing bytes are: shown as text or bytes, or, when it starts with a
/// header of a loaded template, as a further message with its fields.
fn decodes(reading: &Reading<'_>, len: usize, whole: usize) -> bool {
    matches!(
        reading,
        Reading::Message(m)
            if m.class == MatchClass::Exact
                && (len < whole
                    || (m.truncated.is_none() && (m.consumed == len || appended(m, len) > 0)))
    )
}

/// The bytes a newer writer appended after the fields the loaded schema's
/// version knows: those of `len` past what the reading used, when the header's
/// version is above the schema's and nothing was cut.
fn appended(m: &ergo_sbe_inspect::Message<'_>, len: usize) -> usize {
    if m.truncated.is_none() && m.acting_version > u64::from(m.schema.version) {
        len.saturating_sub(m.consumed)
    } else {
        0
    }
}

fn read_one<'a>(schemas: Schemas<'_>, bytes: &'a [u8], whole: usize) -> Option<Read<'a>> {
    // What the built-in schemas made of bytes they do not decode: a guess,
    // shown only when no schema of the user's reads them.
    let mut rejected = None;
    if let Some(builtin) = claimed(schemas, bytes) {
        let reading = read(builtin, bytes);
        // Whole as well as headed so: any bytes whose schema id is an Aeron
        // one and whose template matches would otherwise take its name.
        if decodes(&reading, bytes.len(), whole) {
            return Some(Read {
                reading,
                builtin: true,
                guess: false,
            });
        }
        if matches!(reading, Reading::Message(_) | Reading::Ambiguous(_)) {
            rejected = Some(Read {
                reading,
                builtin: true,
                guess: true,
            });
        }
    }
    let user = schemas.user.map(|user| {
        let reading = read(user, bytes);
        let guess = matches!(reading, Reading::Message(_) | Reading::Ambiguous(_))
            && !decodes(&reading, bytes.len(), whole);
        Read {
            reading,
            builtin: false,
            guess,
        }
    });
    user.or(rejected)
}

/// A payload as read, behind its cluster session header if it has one.
struct Payload<'a> {
    session: Option<Read<'a>>,
    /// `None` with no schema to read it with.
    body: Option<Read<'a>>,
    bytes: &'a [u8],
    /// The schemas it was read with: the unknown message names their ids,
    /// worked out only then.
    schemas: Schemas<'a>,
}

/// The ids of the schemas that were loaded, sorted, each once.
fn loaded_ids(schemas: Schemas<'_>) -> Vec<u16> {
    let mut ids: Vec<u16> = schemas
        .user
        .into_iter()
        .chain(schemas.builtin)
        .flat_map(Catalogue::schemas)
        .map(|s| s.id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

impl<'a> Payload<'a> {
    fn read(schemas: Schemas<'a>, bytes: &'a [u8], whole: usize) -> Self {
        let ids = u16_at(bytes, 4).zip(u16_at(bytes, 2));
        let (session, body, bytes) = if ids == Some(SESSION_HEADER)
            && claimed(schemas, bytes).is_some()
            && let Some(block) = u16_at(bytes, 0)
            && let Some((head, rest)) = bytes.split_at_checked(SBE_HEADER + usize::from(block))
            && !rest.is_empty()
            && let Some(session) =
                read_one(schemas, head, head.len()).filter(|r| r.builtin && !r.guess)
        {
            (
                Some(session),
                read_one(schemas, rest, whole.saturating_sub(head.len())),
                rest,
            )
        } else {
            (None, read_one(schemas, bytes, whole), bytes)
        };
        Self {
            session,
            body,
            bytes,
            schemas,
        }
    }

    /// The reading that names the row: the body's when it is a message, else
    /// the session header's, else whatever the body read as. A guess names
    /// nothing.
    fn naming(&self) -> Option<&Read<'a>> {
        let message = |r: &&Read<'a>| matches!(r.reading, Reading::Message(_));
        let body = self.body.as_ref().filter(|r| !r.guess);
        body.filter(message).or(self.session.as_ref()).or(body)
    }

    /// What the wire says about a body no loaded schema decodes: its header's
    /// schema id and template id, its length, and why it is not read.
    fn unknown(&self) -> String {
        let len = self.bytes.len();
        let Some((schema, template)) = u16_at(self.bytes, 4).zip(u16_at(self.bytes, 2)) else {
            return format!("unknown message ({len} bytes)");
        };
        let loaded_ids = loaded_ids(self.schemas);
        let why = if loaded_ids.contains(&schema) {
            format!(
                "schema id {schema} is loaded but does not read these bytes exactly as template {template}"
            )
        } else {
            format!("no loaded schema has id {schema}")
        };
        let loaded = loaded_ids
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "unknown message (schema id {schema} template {template}, {len} bytes): {why}; loaded schema ids: {loaded}"
        )
    }

    fn missing_snapshot_schema(&self) -> Option<String> {
        if self
            .body
            .as_ref()
            .is_some_and(|r| !r.guess && !matches!(r.reading, Reading::Unknown(_)))
        {
            return None;
        }
        let header = self.bytes.get(..SBE_HEADER)?;
        let block = usize::from(u16_at(header, 0)?);
        let id = u16_at(header, 4)?;
        if SBE_HEADER + block > self.bytes.len() || header.iter().all(|&b| b == 0) {
            return None;
        }
        (!loaded_ids(self.schemas).contains(&id))
            .then(|| format!("unknown message (schema id {id})"))
    }

    /// The match class and message name.
    fn classify(&self) -> (Class, String) {
        self.naming().map_or_else(
            || (Class::Unknown, "?".to_owned()),
            |r| classify(&r.reading),
        )
    }

    /// The package of the schema, id and version that named the row, and
    /// whether it is a built-in one.
    fn schema(&self) -> Option<(&ergo_sbe_inspect::SchemaRef, bool)> {
        match self.naming()? {
            Read {
                reading: Reading::Message(m),
                builtin,
                ..
            } => Some((&m.schema, *builtin)),
            _ => None,
        }
    }

    /// What a newer writer appended to the body `r` read: how many bytes lie
    /// after the fields the loaded schema's version knows.
    fn after(&self, r: &Read<'_>) -> Option<String> {
        let Reading::Message(m) = &r.reading else {
            return None;
        };
        let n = appended(m, self.bytes.len());
        (!r.guess && n > 0).then(|| {
            format!(
                "{n} bytes after the fields version {} knows (the writer's is {})",
                m.schema.version, m.acting_version
            )
        })
    }

    /// The compact reading on one line; `hook` says what a field means.
    fn line(&self, hook: &dyn Fn(&str, &Field<'_>) -> Option<String>) -> String {
        // The interpreter's meanings belong to the naming reading alone.
        let one = |r: &Read<'_>| {
            let named = self.naming().is_some_and(|n| std::ptr::eq(n, r));
            compact_text(r.reading.compact_with(&|path: &str, field: &Field<'_>| {
                named.then(|| hook(path, field)).flatten()
            }))
            .lines()
            .collect::<Vec<_>>()
            .join(" | ")
        };
        let with_after = |r: &Read<'_>| {
            let mut line = one(r);
            if let Some(note) = self.after(r) {
                let _ = write!(line, " [{note}]");
            }
            line
        };
        let body = match &self.body {
            Some(r) if r.guess => format!("{} | {}", self.unknown(), hex(self.bytes)),
            Some(r) if self.session.is_none() => with_after(r),
            Some(r) if matches!(r.reading, Reading::Message(_)) => with_after(r),
            _ => hex(self.bytes),
        };
        let line = match &self.session {
            Some(session) => format!("{} > {body}", one(session)),
            None => body,
        };
        // Which schema named it, when it is not one the user gave.
        match self.schema() {
            Some((schema, true)) => format!("[built-in {}] {line}", schema.package),
            _ if self.session.is_some() => format!("[built-in cluster session] {line}"),
            _ => line,
        }
    }

    /// The reading whose fields the interpreter explains.
    fn message(&self) -> Option<&ergo_sbe_inspect::Message<'a>> {
        match &self.naming()?.reading {
            Reading::Message(m) => Some(m),
            _ => None,
        }
    }
}

/// The line that marks a guess as one, with what the guess would have been.
fn guess_note(reading: &Reading<'_>, len: usize) -> String {
    match reading {
        Reading::Message(m) => format!(
            "GUESS ONLY, not a decode: schema id {} version {} would read these bytes as {} ({}), using {} of {} bytes",
            m.schema.id,
            m.schema.version,
            m.name,
            m.class.as_str(),
            m.consumed,
            len
        ),
        _ => "GUESS ONLY, not a decode: several schemas would read these bytes".to_owned(),
    }
}

/// A reading's match class and message name.
fn classify(r: &Reading<'_>) -> (Class, String) {
    let class = match r {
        Reading::Message(msg) => return (msg.class.into(), msg.name.clone()),
        Reading::Text(_) => Class::Text,
        Reading::Padding(_) => Class::Padding,
        Reading::Ambiguous(_) => Class::Ambiguous,
        Reading::Framed(_) | Reading::Unknown(_) => Class::Unknown,
    };
    (class, "?".to_owned())
}

/// Decode `messages`, read at `seen_ms`, a few at a time.
///
/// Each item is the next messages decoded: at most
/// [`crate::budget::CHUNK_MESSAGES`] of them and about
/// [`crate::budget::CHUNK_INPUT`] bytes of input (a message longer than that
/// is a chunk of its own), so what a command prints from one batch is never
/// all decoded at once.
pub fn decode_chunks<'a>(
    schemas: Schemas<'a>,
    interpreter: Option<&'a Interpreter>,
    messages: Vec<Captured>,
    seen_ms: i64,
) -> impl Iterator<Item = Vec<Decoded>> + 'a {
    message_chunks(messages, move |m| {
        decode_with(schemas, interpreter, m, seen_ms)
    })
}

/// Present a batch in bounded chunks, without any payload decoding.
#[cfg(feature = "cli")]
pub(crate) fn raw_chunks(
    messages: Vec<Captured>,
    seen_ms: i64,
) -> impl Iterator<Item = Vec<Decoded>> {
    message_chunks(messages, move |m| {
        let mut d = undecoded(m, seen_ms);
        d.class = Class::Raw;
        d.name.push('?');
        d.line = raw_line(&d.bytes);
        d
    })
}

fn message_chunks(
    messages: Vec<Captured>,
    mut describe: impl FnMut(Captured) -> Decoded,
) -> impl Iterator<Item = Vec<Decoded>> {
    let mut rest = messages.into_iter();
    std::iter::from_fn(move || {
        let mut chunk = Vec::new();
        let mut input = 0_usize;
        let mut output = 0_usize;
        while chunk.len() < crate::budget::CHUNK_MESSAGES
            && input < crate::budget::CHUNK_INPUT
            && output < crate::budget::DECODE / 2
        {
            let Some(m) = rest.next() else { break };
            input += m.bytes.len();
            let decoded = slim(describe(m));
            output += size(&decoded);
            chunk.push(decoded);
        }
        (!chunk.is_empty()).then_some(chunk)
    })
}

/// A bounded dump kept on one line for a row.
fn raw_line(bytes: &[u8]) -> String {
    payload::raw(bytes, bytes.len()).replace('\n', "  ")
}

fn undecoded(m: Captured, seen_ms: i64) -> Decoded {
    Decoded {
        position: m.position,
        seen_ms,
        session_id: m.session_id,
        stream_id: m.stream_id,
        bytes: m.bytes,
        class: Class::Unknown,
        name: String::new(),
        line: String::new(),
        interpreted: BTreeMap::new(),
    }
}

/// Describe `m`, read at `seen_ms`, as JSON, SBE or bytes.
///
/// `schemas` is a [`Schemas`], or the user's catalogue alone. The values stay
/// as they are: nothing is interpreted.
#[must_use]
pub fn decode<'a>(schemas: impl Into<Schemas<'a>>, m: Captured, seen_ms: i64) -> Decoded {
    decode_with(schemas, None, m, seen_ms)
}

/// Describe `m`, read at `seen_ms`, with `schemas` and an `interpreter`.
///
/// With no interpreter the values stay as they are, and the reading is the
/// same as [`decode`] gives. With one, every value it can make sense of is
/// shown beside the raw value.
#[must_use]
pub fn decode_with<'a>(
    schemas: impl Into<Schemas<'a>>,
    interpreter: Option<&Interpreter>,
    m: Captured,
    seen_ms: i64,
) -> Decoded {
    decode_for(schemas.into(), interpreter, m, seen_ms, false)
}

fn decode_for(
    schemas: Schemas<'_>,
    interpreter: Option<&Interpreter>,
    m: Captured,
    seen_ms: i64,
    snapshot: bool,
) -> Decoded {
    let mut d = undecoded(m, seen_ms);
    if let Some(json) = payload::json(&d.bytes) {
        d.class = Class::Json;
        d.name.push_str("JSON");
        d.line = clean(&compact_text(&json));
        return d;
    }
    // The row is read from the start of a large message (and says so): what
    // reading makes (text, meanings) is bounded by the budget, whatever the
    // message holds.
    let start = &d.bytes[..d.bytes.len().min(crate::budget::DECODE_INPUT)];
    let payload = Payload::read(schemas, start, d.bytes.len());
    if payload::json_candidate(start) && payload.message().is_none() {
        d.name.push('?');
        d.line = raw_line(&d.bytes);
        return d;
    }
    let (class, name) = payload.classify();
    let meanings = match (payload.message(), interpreter) {
        (Some(msg), Some(interpreter)) => interpreter.interpret(msg),
        _ => BTreeMap::new(),
    };
    // Each field that was interpreted shows what it means beside its raw
    // value.
    let hook =
        |path: &str, _field: &Field<'_>| meanings.get(path).map(interpret::Interpretation::text);
    let mut line = payload.line(&hook);
    if snapshot && let Some(note) = payload.missing_snapshot_schema() {
        line = format!("{note} | {line}");
    }
    if start.len() < d.bytes.len() {
        // Wherever the row is printed, it says what it was read from.
        let _ = write!(line, " [first {} bytes read]", start.len());
    }
    d.class = class;
    d.name = name;
    d.line = clean(&compact_text(line));
    d.interpreted = meanings;
    d
}

/// The message as the Messages tab's row.
#[must_use]
pub fn row(d: &Decoded) -> Vec<String> {
    vec![
        d.position.to_string(),
        utc(d.seen_ms),
        d.bytes.len().to_string(),
        d.class.as_str().to_owned(),
        d.name.clone(),
        d.line.clone(),
    ]
}

/// Messages as the Messages tab's table.
pub fn table<'a>(messages: impl Iterator<Item = &'a Decoded>) -> Table {
    Table {
        columns: COLUMNS.to_vec(),
        numeric: vec![true, false, true, false, false, false],
        rows: messages.map(row).collect(),
    }
}

/// Keep the whole lines of `lines` that fit `most` bytes in all, and end with
/// a line that says the rest was left out.
pub fn cap_text(lines: &mut Vec<String>, most: usize) {
    let mut size = 0;
    let fit = lines
        .iter()
        .take_while(|l| {
            size += l.len();
            size <= most
        })
        .count();
    if fit < lines.len() {
        lines.truncate(fit);
        lines.push(format!("only the first {most} bytes of text are shown"));
    }
}

/// The preview pane's text: where the message sits, then the `pretty`
/// reading, one line each.
///
/// A field that was interpreted shows its raw value and what it means, and
/// how that was worked out.
#[must_use]
pub fn preview<'a>(schemas: impl Into<Schemas<'a>>, d: &Decoded) -> Vec<String> {
    preview_for(schemas.into(), d, false, false)
}

fn preview_for(schemas: Schemas<'_>, d: &Decoded, snapshot: bool, raw: bool) -> Vec<String> {
    let mut lines = vec![format!(
        "stream {} session {} position {} seen {} UTC, {} bytes",
        d.stream_id,
        d.session_id,
        d.position,
        utc(d.seen_ms),
        d.bytes.len()
    )];
    if raw || raw_only(d) || d.class == Class::Text {
        lines.extend(
            payload::raw(&d.bytes, d.bytes.len())
                .lines()
                .map(str::to_owned),
        );
        return lines;
    }
    if d.class == Class::Json
        && let Some(json) = payload::json(&d.bytes)
    {
        lines.extend(format!("{json:#}").lines().map(clean));
        return lines;
    }
    // Only the start of a large message is read: what the preview weighs is
    // bounded by the budget, whatever the message holds.
    let shown = &d.bytes[..d.bytes.len().min(crate::budget::PREVIEW_INPUT)];
    if shown.len() < d.bytes.len() {
        lines.push(format!(
            "only the first {} bytes are shown",
            crate::budget::PREVIEW_INPUT
        ));
    }
    // What names the message is read from the same start as its row (the
    // bound of the row's input), so the two never disagree on a large one.
    let start = &shown[..shown.len().min(crate::budget::DECODE_INPUT)];
    let payload = Payload::read(schemas, start, d.bytes.len());
    let missing = snapshot
        .then(|| payload.missing_snapshot_schema())
        .flatten();
    if let Some(note) = &missing {
        lines.push(note.clone());
    }
    match payload.schema() {
        Some((schema, true)) => lines.push(format!(
            "named by the built-in schema {} (id {} version {})",
            schema.package, schema.id, schema.version
        )),
        Some((schema, false)) => lines.push(format!(
            "named by schema id {} version {} ({})",
            schema.id, schema.version, schema.package
        )),
        None => {}
    }
    // The session header's own schema, when the message behind it is the
    // user's.
    if let Some(Read {
        reading: Reading::Message(header),
        ..
    }) = &payload.session
        && !matches!(payload.schema(), Some((_, true)))
    {
        lines.push(format!(
            "behind a session header named by the built-in schema {} (id {} version {})",
            header.schema.package, header.schema.id, header.schema.version
        ));
    }
    // The interpreter's meanings belong to the naming reading alone.
    let named = payload.naming();
    let pretty = |r: &Read<'_>| -> Vec<String> {
        let mine = named.is_some_and(|n| std::ptr::eq(n, r));
        let hook = |path: &str, _field: &Field<'_>| {
            mine.then(|| d.interpreted.get(path).map(interpret::Interpretation::text))
                .flatten()
        };
        let (text, cut) = bounded_text(r.reading.pretty_with(&hook), crate::budget::PREVIEW / 16);
        text.lines()
            .map(clean)
            .chain(cut.then(|| OUTPUT_CUT.trim().to_owned()))
            .collect()
    };
    if let Some(session) = &payload.session {
        lines.extend(pretty(session));
    }
    if let Some(body) = &payload.body {
        if body.guess {
            lines.push(payload.unknown());
            lines.push(guess_note(&body.reading, payload.bytes.len()));
            lines.extend(pretty(body).into_iter().map(|l| format!("  guess | {l}")));
        } else {
            lines.extend(pretty(body));
            lines.extend(payload.after(body));
        }
        cap_text(&mut lines, crate::budget::PREVIEW);
        return lines;
    }
    if missing.is_none() {
        lines.push("no schema loaded (--schema FILE|DIR): the bytes".into());
    }
    // No schema, so no header to strip: the bytes are what was shown.
    for chunk in shown.chunks(16) {
        let mut s = String::new();
        for b in chunk {
            let _ = write!(s, "{b:02x} ");
        }
        lines.push(s.trim_end().to_owned());
    }
    lines
}

/// Whether the message was explicitly shown raw or rejected as JSON.
fn raw_only(d: &Decoded) -> bool {
    d.class == Class::Raw || (d.class == Class::Unknown && payload::json_candidate(&d.bytes))
}

/// The message as one JSON object: where it sits, its class and name, the
/// `compact` line, and either the JSON payload or the inspector's own
/// JSON reading when a schema is loaded.
///
/// `schema` is the one that named the message; `cluster_session` is the
/// session header's reading when the message travelled behind one. A message
/// longer than [`crate::budget::DECODE_INPUT`] is read from its start, and
/// `read_bytes` says how many bytes that was.
#[must_use]
pub fn json<'a>(schemas: impl Into<Schemas<'a>>, d: &Decoded) -> Value {
    let value = |r: &Read<'_>| {
        let (text, cut) = bounded_text(r.reading.json(), crate::budget::DECODE / 16);
        if cut {
            json!({"partial": "output limit reached"})
        } else {
            serde_json::from_str::<Value>(text.trim()).unwrap_or(Value::Null)
        }
    };
    // The same start of the message as its row is read from, so what this
    // makes is bounded by the budget too.
    let start = &d.bytes[..d.bytes.len().min(crate::budget::DECODE_INPUT)];
    let payload = (d.class != Class::Json && !raw_only(d))
        .then(|| Payload::read(schemas.into(), start, d.bytes.len()));
    let (guess, body) = match payload.as_ref().and_then(|p| p.body.as_ref()) {
        Some(r) if r.guess => (Some(r), None),
        other => (None, other),
    };
    let reading = if d.class == Class::Json {
        payload::json(&d.bytes).unwrap_or(Value::Null)
    } else {
        body.map_or(Value::Null, value)
    };
    let guess = guess.map_or(Value::Null, value);
    let session = payload
        .as_ref()
        .and_then(|p| p.session.as_ref())
        .map_or(Value::Null, value);
    let schema = payload
        .as_ref()
        .and_then(Payload::schema)
        .map_or(Value::Null, |(s, builtin)| {
            json!({
                "package": s.package,
                "id": s.id,
                "version": s.version,
                "builtin": builtin,
            })
        });
    let mut object = json!({
        "schema": schema,
        "cluster_session": session,
        "position": d.position,
        "seen_ms": d.seen_ms,
        "session_id": d.session_id,
        "stream_id": d.stream_id,
        "length": d.bytes.len(),
        "class": d.class.as_str(),
        "message": d.name,
        "decoded": d.line,
        "reading": reading,
        "guess": guess,
        "interpreted": interpreted_json(d),
    });
    if payload.is_some() && start.len() < d.bytes.len() {
        object["read_bytes"] = json!(start.len());
    }
    object
}

/// What the fields mean, as JSON: the raw value and what it means, by the
/// field's path in the message.
fn interpreted_json(d: &Decoded) -> Value {
    let mut out = serde_json::Map::new();
    for (path, interpretation) in &d.interpreted {
        out.insert(
            path.clone(),
            json!({
                "raw": raw_json(&interpretation.raw),
                "interpreted": {
                    "value": interpretation.interpreted.value,
                    "kind": interpretation.interpreted.kind.as_str(),
                    "how": interpretation.interpreted.how.as_str(),
                    "unit": interpretation.interpreted.unit,
                },
            }),
        );
    }
    Value::Object(out)
}

/// A raw value as JSON.
fn raw_json(value: &interpret::Value) -> Value {
    match value {
        interpret::Value::Int(x) => json!(x),
        interpret::Value::UInt(x) => json!(x),
        interpret::Value::Float(x) => json!(x),
        interpret::Value::Double(x) => json!(x),
        interpret::Value::Enum { raw, .. } | interpret::Value::Flags { raw, .. } => json!(raw),
    }
}

/// The message as a 4-byte little-endian length then its bytes: a framing
/// `sbe-inspect` detects, so `ergo-aeron-tools messages --format raw | sbe-inspect
/// SCHEMAS` decodes it again.
#[must_use]
pub fn raw(d: &Decoded) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.bytes.len() + 4);
    out.extend_from_slice(
        &u32::try_from(d.bytes.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    out.extend_from_slice(&d.bytes);
    out
}

/// Count, bytes and rate of one message type (C6).
#[derive(Clone, Debug, Default, PartialEq)]
struct Kind {
    count: u64,
    bytes: u64,
    per_s: Option<f64>,
    counted_at: u64,
}

/// What the Messages tab holds: the ring and its counts.
#[derive(Clone, Debug, Default)]
pub struct Messages {
    snapshot: bool,
    catalogue: Option<Arc<Catalogue>>,
    /// The tool's own schemas (none: off).
    builtin: Option<Arc<Catalogue>>,
    /// The rules that say what the values mean (none: they stay raw).
    interpreter: Option<Arc<Interpreter>>,
    /// The ring, oldest first. Shared, so that a pause copies no message.
    pub ring: VecDeque<Arc<Decoded>>,
    /// What the ring costs, in bytes.
    held: usize,
    /// What is tapped, once a tap is open.
    pub label: Option<String>,
    /// Why the tap stopped, if it did.
    pub failure: Option<String>,
    /// Messages read since the tap opened.
    pub total: u64,
    /// Stream bytes skipped (see [`Batch::skipped`]).
    pub skipped: u64,
    /// Fragmented messages cut by a skip.
    pub broken: u64,
    /// Messages read but not kept: the reader's queue was full, or they
    /// fell off the ring.
    pub dropped: u64,
    /// Embedded mode: times the viewer left the stream, and the last reason.
    pub left: (u64, Option<String>),
    /// A line for the user about schemas loaded or refused while running.
    pub note: Option<String>,
    kinds: BTreeMap<String, Kind>,
    rated_ms: Option<i64>,
}

impl Messages {
    pub(crate) const fn set_snapshot(&mut self) {
        self.snapshot = true;
    }

    pub(crate) fn preview(&self, decoded: &Decoded, raw: bool) -> Vec<String> {
        preview_for(self.schemas(), decoded, self.snapshot, raw)
    }

    /// Empty, decoding with `catalogue`.
    #[must_use]
    pub fn new(catalogue: Option<Arc<Catalogue>>) -> Self {
        Self {
            catalogue,
            ..Self::default()
        }
    }

    /// The user's schemas messages are decoded with.
    #[must_use]
    pub fn catalogue(&self) -> Option<&Catalogue> {
        self.catalogue.as_deref()
    }

    /// Every schema messages are decoded with: the user's and the built-in.
    #[must_use]
    pub fn schemas(&self) -> Schemas<'_> {
        Schemas {
            user: self.catalogue.as_deref(),
            builtin: self.builtin.as_deref(),
        }
    }

    /// Decode new messages with `catalogue` (those already read keep their
    /// reading).
    pub fn set_catalogue(&mut self, catalogue: Arc<Catalogue>) {
        self.catalogue = Some(catalogue);
    }

    /// Name new messages with the built-in schemas too (`None`: off).
    pub fn set_builtin(&mut self, builtin: Option<Arc<Catalogue>>) {
        self.builtin = builtin;
    }

    /// Say what the values mean with `interpreter` (none: they stay raw).
    ///
    /// The messages already in the ring are read again, so the list shows
    /// their meanings too.
    pub fn set_interpreter(&mut self, interpreter: Option<Arc<Interpreter>>) {
        self.interpreter = interpreter;
        let schemas = Schemas {
            user: self.catalogue.as_deref(),
            builtin: self.builtin.as_deref(),
        };
        for d in &mut self.ring {
            let captured = Captured {
                position: d.position,
                session_id: d.session_id,
                stream_id: d.stream_id,
                bytes: d.bytes.clone(),
            };
            *d = Arc::new(slim(decode_for(
                schemas,
                self.interpreter.as_deref(),
                captured,
                d.seen_ms,
                self.snapshot,
            )));
        }
        self.held = self.ring.iter().map(|d| size(d)).sum();
        self.trim();
    }

    /// What the list costs, and the copy a pause took of it (`frozen`): a
    /// message in both is counted once.
    #[must_use]
    pub fn held_with(&self, frozen: Option<&VecDeque<Arc<Decoded>>>) -> usize {
        let live: std::collections::HashSet<*const Decoded> =
            self.ring.iter().map(Arc::as_ptr).collect();
        self.held
            + frozen.map_or(0, |f| {
                f.iter()
                    .filter(|d| !live.contains(&Arc::as_ptr(d)))
                    .map(|d| size(d))
                    .sum()
            })
    }

    /// Drop the oldest messages past [`RING`] or [`RING_BYTES`].
    fn trim(&mut self) {
        while self.ring.len() > RING || (self.held > RING_BYTES && self.ring.len() > 1) {
            let Some(old) = self.ring.pop_front() else {
                return;
            };
            self.held = self.held.saturating_sub(size(&old));
            self.dropped += 1;
        }
    }

    /// Count `batch` by type (C6) and list none of it.
    pub fn tally(&mut self, batch: Batch) {
        self.total += u64::try_from(batch.messages.len()).unwrap_or(u64::MAX);
        for m in batch.messages {
            self.count_unlisted(&m.bytes);
        }
    }

    /// Count a message by its name alone, read from its start as a row is.
    fn count_unlisted(&mut self, bytes: &[u8]) {
        if payload::json(bytes).is_some() {
            self.count("JSON".to_owned(), bytes.len());
            return;
        }
        // The name comes from the header, so the start is enough, and what the
        // inspector makes stays inside the budget whatever the message holds.
        let start = &bytes[..bytes.len().min(crate::budget::DECODE_INPUT)];
        let name = Payload::read(self.schemas(), start, bytes.len())
            .classify()
            .1;
        self.count(name, bytes.len());
    }

    /// The rules that say what the values mean.
    #[must_use]
    pub fn interpreter(&self) -> Option<&Interpreter> {
        self.interpreter.as_deref()
    }

    /// A new tap opened on `label`: start again.
    pub fn open(&mut self, label: String) {
        let snapshot = self.snapshot;
        let note = self.note.take();
        let interpreter = self.interpreter.take();
        let builtin = self.builtin.take();
        *self = Self::new(self.catalogue.take());
        self.snapshot = snapshot;
        self.interpreter = interpreter;
        self.builtin = builtin;
        self.label = Some(label);
        self.note = note;
    }

    /// Take a batch read at `seen_ms`.
    pub fn take(&mut self, batch: Batch, seen_ms: i64) {
        self.skipped += batch.skipped;
        self.broken += batch.broken;
        self.dropped += batch.dropped;
        if let Some(why) = batch.left.last() {
            self.left.0 += u64::try_from(batch.left.len()).unwrap_or(u64::MAX);
            self.left.1 = Some(why.clone());
        }
        let n = batch.messages.len();
        self.total += u64::try_from(n).unwrap_or(u64::MAX);
        // Every message is counted by type (C6); only the newest RING stay in
        // the list, so the older ones are read for their name alone: nothing
        // of them is interpreted or rendered.
        let older = n.saturating_sub(RING);
        for (i, m) in batch.messages.into_iter().enumerate() {
            if i < older {
                self.count_unlisted(&m.bytes);
                self.dropped += 1;
                continue;
            }
            let d = decode_for(
                self.schemas(),
                self.interpreter.as_deref(),
                m,
                seen_ms,
                self.snapshot,
            );
            self.count(d.name.clone(), d.bytes.len());
            let d = slim(d);
            self.held += size(&d);
            self.ring.push_back(Arc::new(d));
            self.trim();
        }
    }

    /// Count one message of type `name`.
    fn count(&mut self, name: String, bytes: usize) {
        let k = self.kinds.entry(name).or_default();
        k.count += 1;
        k.bytes += u64::try_from(bytes).unwrap_or(0);
    }

    /// Work out each type's rate since the last call, at `now_ms` (once per read).
    pub fn rate(&mut self, now_ms: i64) {
        let dt = self.rated_ms.map(|t| now_ms.saturating_sub(t));
        for k in self.kinds.values_mut() {
            #[allow(clippy::cast_precision_loss)] // a rate for display
            if let Some(dt) = dt.filter(|&dt| dt > 0) {
                k.per_s = Some((k.count - k.counted_at) as f64 * 1000.0 / dt as f64);
            }
            k.counted_at = k.count;
        }
        self.rated_ms = Some(now_ms);
    }

    /// Per message type: count, change per second, average size (C6).
    /// Types are named by schema message name; `?` is anything no schema reads.
    #[must_use]
    pub fn types(&self) -> Table {
        Table {
            columns: vec!["message", "count", "per s", "avg bytes"],
            numeric: vec![false, true, true, true],
            rows: self
                .kinds
                .iter()
                .map(|(name, k)| {
                    vec![
                        clean(name),
                        k.count.to_string(),
                        k.per_s.map_or_else(|| "-".into(), |r| format!("{r:.0}")),
                        (k.bytes / k.count.max(1)).to_string(),
                    ]
                })
                .collect(),
        }
    }

    /// One line: what is tapped, how many messages, what was lost.
    #[must_use]
    pub fn status(&self) -> String {
        let status = self.tap_status();
        match &self.note {
            Some(note) => clean(&format!("{status}  ({note})")),
            None => status,
        }
    }

    fn tap_status(&self) -> String {
        match (&self.label, &self.failure) {
            (None, _) => {
                "no stream tapped: pick one on the Streams tab (w or F4) or from history (o or F7), or start with --stream N"
                    .into()
            }
            (Some(label), failure) => {
                let mut s = format!(
                    "{label}  {} read  skipped {} bytes  dropped {}",
                    self.total, self.skipped, self.dropped
                );
                if self.broken > 0 {
                    let _ = write!(s, "  cut {}", self.broken);
                }
                if let (n, Some(why)) = &self.left {
                    let _ = write!(s, "  left {n}x: {why}");
                }
                if let Some(why) = failure {
                    let _ = write!(s, "  stopped: {why}");
                }
                if self.interpreter.is_some() {
                    s.push_str("  interpret");
                }
                clean(&s)
            }
        }
    }
}
