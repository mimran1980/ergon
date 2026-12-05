//! The Messages tab's data.
//!
//! Tapped messages decoded with the schemas given at start
//! (`ergo-sbe-inspect`), kept in a bounded ring, counted per message type
//! (C6), and each as a table row, a JSON object, or raw bytes.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::sync::Arc;

use ergo_sbe_inspect::{Catalogue, Field, Framing, Inspector, Reading};
use serde_json::{Value, json};

use crate::interpret::{self, Interpreter};
use crate::tables::{Table, clean, utc};
use crate::tap::{Batch, Captured};

/// Messages the ring keeps; older ones drop off (counted).
pub const RING: usize = 5000;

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
    /// `Exact`, `TemplateOnly`, `Inferred`, `Text`, `Padding`, `Ambiguous`
    /// or `Unknown`.
    pub class: &'static str,
    /// The message's schema name, or `?` when it is not one.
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

fn read<'a>(catalogue: &Catalogue, bytes: &'a [u8]) -> Reading<'a> {
    // One Aeron message is one payload; messages after it are still read
    // (the inspector retries trailing bytes).
    Inspector::new(catalogue)
        .with_framing(Framing::Single)
        .inspect(bytes)
}

/// A reading's match class and message name.
fn classify(r: &Reading<'_>) -> (&'static str, String) {
    match r {
        Reading::Message(msg) => (msg.class.as_str(), msg.name.clone()),
        Reading::Text(_) => ("Text", "?".to_owned()),
        Reading::Padding(_) => ("Padding", "?".to_owned()),
        Reading::Ambiguous(_) => ("Ambiguous", "?".to_owned()),
        Reading::Framed(_) | Reading::Unknown(_) => ("Unknown", "?".to_owned()),
    }
}

/// Decode `m`, read at `seen_ms`, with `catalogue` (none: shown as bytes).
///
/// The values stay as they are: nothing is interpreted.
#[must_use]
pub fn decode(catalogue: Option<&Catalogue>, m: Captured, seen_ms: i64) -> Decoded {
    decode_with(catalogue, None, m, seen_ms)
}

/// Decode `m`, read at `seen_ms`, with `catalogue` and an `interpreter`.
///
/// With no interpreter the values stay as they are, and the reading is the
/// same as [`decode`] gives. With one, every value it can make sense of is
/// shown beside the raw value.
#[must_use]
pub fn decode_with(
    catalogue: Option<&Catalogue>,
    interpreter: Option<&Interpreter>,
    m: Captured,
    seen_ms: i64,
) -> Decoded {
    let (class, name, line, meanings) = catalogue.map_or_else(
        || ("Unknown", "?".to_owned(), hex(&m.bytes), BTreeMap::new()),
        |c| {
            let r = read(c, &m.bytes);
            let (class, name) = classify(&r);
            let meanings = match (&r, interpreter) {
                (Reading::Message(msg), Some(interpreter)) => interpreter.interpret(msg),
                _ => BTreeMap::new(),
            };
            // Each field that was interpreted shows what it means beside its
            // raw value.
            let hook = |path: &str, _field: &Field<'_>| {
                meanings.get(path).map(interpret::Interpretation::text)
            };
            let line = r
                .compact_with(&hook)
                .to_string()
                .lines()
                .collect::<Vec<_>>()
                .join(" | ");
            (class, name, line, meanings)
        },
    );
    Decoded {
        position: m.position,
        seen_ms,
        session_id: m.session_id,
        stream_id: m.stream_id,
        bytes: m.bytes,
        class,
        name,
        line: clean(&line),
        interpreted: meanings,
    }
}

/// The message as the Messages tab's row.
#[must_use]
pub fn row(d: &Decoded) -> Vec<String> {
    vec![
        d.position.to_string(),
        utc(d.seen_ms),
        d.bytes.len().to_string(),
        d.class.to_owned(),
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

/// The preview pane's text: where the message sits, then the `pretty`
/// reading, one line each.
///
/// A field that was interpreted shows its raw value and what it means, and
/// how that was worked out.
#[must_use]
pub fn preview(catalogue: Option<&Catalogue>, d: &Decoded) -> Vec<String> {
    let mut lines = vec![format!(
        "stream {} session {} position {} seen {} UTC, {} bytes",
        d.stream_id,
        d.session_id,
        d.position,
        utc(d.seen_ms),
        d.bytes.len()
    )];
    if let Some(c) = catalogue {
        let hook = |path: &str, _field: &Field<'_>| {
            d.interpreted.get(path).map(interpret::Interpretation::text)
        };
        lines.extend(
            read(c, &d.bytes)
                .pretty_with(&hook)
                .to_string()
                .lines()
                .map(clean),
        );
        return lines;
    }
    lines.push("no schema loaded (--schema FILE|DIR): the bytes".into());
    for chunk in d.bytes.chunks(16) {
        let mut s = String::new();
        for b in chunk {
            let _ = write!(s, "{b:02x} ");
        }
        lines.push(s.trim_end().to_owned());
    }
    lines
}

/// The message as one JSON object: where it sits, its class and name, the
/// `compact` line, and the inspector's own JSON reading when a schema is loaded.
#[must_use]
pub fn json(catalogue: Option<&Catalogue>, d: &Decoded) -> Value {
    let reading = catalogue
        .map(|c| read(c, &d.bytes).json().to_string())
        .and_then(|text| serde_json::from_str::<Value>(text.trim()).ok())
        .unwrap_or(Value::Null);
    json!({
        "position": d.position,
        "seen_ms": d.seen_ms,
        "session_id": d.session_id,
        "stream_id": d.stream_id,
        "length": d.bytes.len(),
        "class": d.class,
        "message": d.name,
        "decoded": d.line,
        "reading": reading,
        "interpreted": interpreted_json(d),
    })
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
/// `sbe-inspect` detects, so `ergo-aeron messages --format raw | sbe-inspect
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
    catalogue: Option<Arc<Catalogue>>,
    /// The rules that say what the values mean (none: they stay raw).
    interpreter: Option<Arc<Interpreter>>,
    /// The ring, oldest first.
    pub ring: VecDeque<Decoded>,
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
    /// Empty, decoding with `catalogue`.
    #[must_use]
    pub fn new(catalogue: Option<Arc<Catalogue>>) -> Self {
        Self {
            catalogue,
            ..Self::default()
        }
    }

    /// The schemas messages are decoded with.
    #[must_use]
    pub fn catalogue(&self) -> Option<&Catalogue> {
        self.catalogue.as_deref()
    }

    /// Decode new messages with `catalogue` (those already read keep their
    /// reading).
    pub fn set_catalogue(&mut self, catalogue: Arc<Catalogue>) {
        self.catalogue = Some(catalogue);
    }

    /// Say what the values mean with `interpreter` (none: they stay raw).
    ///
    /// The messages already in the ring are read again, so the list shows
    /// their meanings too.
    pub fn set_interpreter(&mut self, interpreter: Option<Arc<Interpreter>>) {
        self.interpreter = interpreter;
        let catalogue = self.catalogue.clone();
        let interpreter = self.interpreter.clone();
        for d in &mut self.ring {
            let captured = Captured {
                position: d.position,
                session_id: d.session_id,
                stream_id: d.stream_id,
                bytes: d.bytes.clone(),
            };
            *d = decode_with(
                catalogue.as_deref(),
                interpreter.as_deref(),
                captured,
                d.seen_ms,
            );
        }
    }

    /// The rules that say what the values mean.
    #[must_use]
    pub fn interpreter(&self) -> Option<&Interpreter> {
        self.interpreter.as_deref()
    }

    /// A new tap opened on `label`: start again.
    pub fn open(&mut self, label: String) {
        let note = self.note.take();
        let interpreter = self.interpreter.take();
        *self = Self::new(self.catalogue.take());
        self.interpreter = interpreter;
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
                let name = self
                    .catalogue
                    .as_deref()
                    .map_or_else(|| "?".to_owned(), |c| classify(&read(c, &m.bytes)).1);
                self.count(name, m.bytes.len());
                self.dropped += 1;
                continue;
            }
            let d = decode_with(
                self.catalogue.as_deref(),
                self.interpreter.as_deref(),
                m,
                seen_ms,
            );
            self.count(d.name.clone(), d.bytes.len());
            if self.ring.len() == RING {
                self.ring.pop_front();
                self.dropped += 1;
            }
            self.ring.push_back(d);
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
