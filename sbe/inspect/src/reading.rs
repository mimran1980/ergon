//! What [`crate::Inspector::inspect`] returns: a tree of readings over the input.
//!
//! Byte payloads borrow the input ([`Cow::Borrowed`]); only a message that
//! Aeron split into fragments, which are not contiguous in the input, is
//! reassembled into owned bytes.

use std::borrow::Cow;

use ergo_sbe::ByteOrder;

/// One reading of a byte range: what the bytes most likely are.
#[derive(Clone, Debug, PartialEq)]
pub enum Reading<'a> {
    /// An SBE message of a loaded schema.
    Message(Box<Message<'a>>),
    /// Valid UTF-8 whose characters are all printable, tab, newline or
    /// carriage return.
    Text(Cow<'a, str>),
    /// Records cut out of the bytes by a [`Framing`].
    Framed(Framed<'a>),
    /// Several readings equal on every ranking rule, each with its evidence.
    Ambiguous(Ambiguous<'a>),
    /// All-zero bytes, with their count.
    Padding(usize),
    /// Bytes nothing explains.
    Unknown(Unknown<'a>),
}

/// How a message's identity was established; printed with every message so a
/// guess never looks like a fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchClass {
    /// The header's `schemaId` and `templateId` are both in the catalogue.
    Exact,
    /// The `templateId` exists in a loaded schema with another id.
    TemplateOnly,
    /// No usable header: the bytes were read as a bare message body.
    Inferred,
}

impl MatchClass {
    /// The class's name as printed.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "Exact",
            Self::TemplateOnly => "TemplateOnly",
            Self::Inferred => "Inferred",
        }
    }
}

/// Which loaded schema a message was read with.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SchemaRef {
    /// The schema's `package`.
    pub package: String,
    /// The schema's `id`.
    pub id: u16,
    /// The schema's `version`.
    pub version: u16,
}

/// The message header as read from the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// Wire `blockLength`: the root block's length as the writer sent it.
    pub block_length: u64,
    /// Wire `templateId`.
    pub template_id: u64,
    /// Wire `schemaId`.
    pub schema_id: u64,
    /// Wire `version`: the writer's schema version.
    pub version: u64,
}

/// A hard rule (spec 6.2). Breaking one ends the walk at that offset; what
/// was read before is kept and the message is marked truncated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HardRule {
    /// H1: the header fits in the bytes.
    HeaderFits,
    /// H2: the wire `blockLength` fits in the remaining bytes.
    BlockFits,
    /// H3: at the schema's version or newer, the wire `blockLength` is at
    /// least the schema's block length.
    BlockLengthAtLeastSchema,
    /// H4: a group's dimension, and its count times its block length, fit.
    GroupFits,
    /// H5: a var-data length prefix and its bytes fit.
    VarDataFits,
}

impl HardRule {
    /// The rule's id in the spec (`H1` to `H5`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::HeaderFits => "H1",
            Self::BlockFits => "H2",
            Self::BlockLengthAtLeastSchema => "H3",
            Self::GroupFits => "H4",
            Self::VarDataFits => "H5",
        }
    }
}

/// Why a walk stopped early.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stop {
    /// A hard rule broke: the bytes cannot be this message past here.
    Rule(HardRule),
    /// A limit was reached: nothing is known about the bytes past here.
    Limit(Limit),
}

impl Stop {
    /// As printed: the rule's id (`H4`) or the limit's name.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Rule(rule) => rule.id(),
            Self::Limit(limit) => limit.as_str(),
        }
    }
}

/// Where and why a walk stopped early. The bytes from `offset` on are the
/// message's [`Message::trailing`] reading, as unknown bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Truncation {
    /// Byte offset, from the message's first byte, where the walk stopped.
    pub offset: usize,
    /// Why it stopped.
    pub cause: Stop,
}

/// An SBE message read from the bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Message<'a> {
    /// The schema it was read with.
    pub schema: SchemaRef,
    /// The message's schema name.
    pub name: String,
    /// The message's template id in its schema.
    pub template_id: u16,
    /// How its identity was established.
    pub class: MatchClass,
    /// The header read from the wire; `None` for [`MatchClass::Inferred`].
    pub header: Option<Header>,
    /// The version fields were read at (the wire version, or the schema's
    /// for an inferred body).
    pub acting_version: u64,
    /// The root block length fields were read with.
    pub acting_block_length: u64,
    /// Fixed fields, groups and var data, in wire order.
    pub fields: Vec<Field<'a>>,
    /// Soft evidence for and against this reading.
    pub evidence: Vec<Evidence>,
    /// Bytes this message occupies, header included.
    pub consumed: usize,
    /// Set when a hard rule or a limit ended the walk early.
    pub truncated: Option<Truncation>,
    /// The bytes after the message: read again (spec 6.5) after a complete
    /// message, kept as unknown bytes after a truncated one.
    pub trailing: Option<Box<Reading<'a>>>,
}

impl Message<'_> {
    /// Count of evidence against this reading.
    #[must_use]
    pub fn against(&self) -> usize {
        self.evidence.iter().filter(|e| e.kind.is_against()).count()
    }

    /// True when the walk read the whole message.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.truncated.is_none()
    }
}

/// A named value: a fixed field, a composite member, a group or var data.
#[derive(Clone, Debug, PartialEq)]
pub struct Field<'a> {
    /// The schema name.
    pub name: String,
    /// The value read.
    pub value: Value<'a>,
    /// What the schema says about the field, for a reader that has to guess
    /// what the value means (a timestamp, a price, a quantity).
    pub schema: FieldSchema,
}

/// What the schema says about a field: its `semanticType`, the name of its
/// type and its description.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldSchema {
    /// The SBE `semanticType`, if the field (or the `<type>` it names)
    /// declares one.
    pub semantic_type: Option<String>,
    /// The name of the field's type: a composite, enum or set name, or the
    /// `<type>` alias of a primitive field.
    pub type_name: Option<String>,
    /// The field's description, if it has one.
    pub description: Option<String>,
    /// The attributes on the field that the SBE grammar does not define
    /// (`x:exponent="pxExp"`), matched by their local name whatever the
    /// prefix.
    pub attributes: std::sync::Arc<[ergo_sbe::ExtensionAttr]>,
}

/// A value read from the wire, never lossy: an invalid enum keeps its raw
/// value, a set keeps undefined bits, text that is invalid in its encoding
/// keeps its bytes.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'a> {
    /// A signed integer.
    Int(i64),
    /// An unsigned integer.
    UInt(u64),
    /// A `float`.
    Float(f32),
    /// A `double`.
    Double(f64),
    /// A single `char`.
    Char(u8),
    /// A fixed-length `char` array, all of its bytes.
    Chars(Cow<'a, [u8]>),
    /// A fixed-length array of a non-`char` primitive.
    Array(Vec<Self>),
    /// An optional field holding its null value.
    Null,
    /// Not on the wire for this writer: its `sinceVersion` is above the
    /// acting version, or it lies past the acting block length.
    Absent,
    /// The walk stopped at this group or var data: its dimension or length
    /// prefix, or its bytes, do not fit ([`Message::truncated`] says why).
    Cut,
    /// A `presence="constant"` value from the schema (no wire bytes).
    Constant {
        /// The value as the schema writes it; a `valueRef` on a `char` is
        /// already the char it names.
        value: String,
        /// True for a `char` constant, printed as a string in text output.
        chars: bool,
        /// The value read as the field's type, which `json` prints: a number
        /// or characters, or the valid value of an enum field. A `valueRef`
        /// on a primitive field is the value it refers to.
        typed: Box<Self>,
    },
    /// An enum: the valid value's name, or `None` with the raw value when the
    /// raw value is not a valid value (`null` is [`Value::Null`]).
    Enum {
        /// The valid value's name.
        name: Option<String>,
        /// The raw wire value.
        raw: u64,
    },
    /// A set (bitset): the names of the bits set, and any set bits the schema
    /// does not define.
    Set {
        /// Names of the defined bits that are set, in bit order.
        choices: Vec<String>,
        /// The raw wire value.
        raw: u64,
        /// Set bits with no choice in the schema.
        undefined: u64,
    },
    /// A composite's members.
    Composite(Vec<Field<'a>>),
    /// A repeating group.
    Group(Group<'a>),
    /// Variable-length data.
    Data(Data<'a>),
}

/// A repeating group as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Group<'a> {
    /// `numInGroup` from the wire.
    pub count: u64,
    /// Entry `blockLength` from the wire.
    pub block_length: u64,
    /// The entries walked, in wire order. When [`Group::repeated`] is set,
    /// one entry stands for all `count` (rule H6).
    pub entries: Vec<Vec<Field<'a>>>,
    /// The entries take no bytes, so the one entry walked stands for all of
    /// them (H6: a zero-byte entry is walked once, never `count` times).
    pub repeated: bool,
}

/// Variable-length data as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Data<'a> {
    /// The data bytes, without the length prefix.
    pub bytes: Cow<'a, [u8]>,
    /// The declared `characterEncoding`, if any.
    pub encoding: Option<String>,
    /// The bytes decoded in that encoding; `None` when there is no encoding,
    /// or the bytes are invalid in it (then evidence against is recorded).
    pub text: Option<Cow<'a, str>>,
    /// Data with no `characterEncoding`, detected again (spec 6.5).
    pub nested: Option<Box<Reading<'a>>>,
}

/// One piece of soft evidence (spec 6.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    /// The field path it concerns (`fuelFigures[1].mpg`), empty for the
    /// whole message.
    pub at: String,
    /// What was found.
    pub kind: EvidenceKind,
}

/// The kinds of soft evidence. [`EvidenceKind::is_against`] splits them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvidenceKind {
    /// Against: an enum value is neither a valid value nor null.
    InvalidEnum {
        /// The raw value.
        raw: u64,
    },
    /// Against: a set has bits the schema does not define.
    UndefinedSetBits {
        /// The undefined bits.
        bits: u64,
    },
    /// Against: a value lies outside a declared `minValue`/`maxValue`.
    OutOfRange,
    /// Against: a `char` field has bytes that are not printable.
    UnprintableChars,
    /// Against: var data is invalid in its declared `characterEncoding`.
    InvalidText {
        /// The declared encoding.
        encoding: String,
    },
    /// Against: at the schema's version, the wire `blockLength` differs from
    /// the schema's.
    BlockLengthDiffers {
        /// Wire `blockLength`.
        wire: u64,
        /// The schema's block length.
        schema: u64,
    },
    /// Against: bytes are left after the message.
    BytesLeftOver {
        /// How many.
        count: usize,
    },
    /// For: every enum holds a valid value or null.
    EnumsValid,
    /// For: every `char` field is printable or zero-padded.
    CharsPrintable,
    /// For: every var data with a `characterEncoding` is valid in it.
    TextValid,
    /// For: the header's `schemaId` and `templateId` were both found.
    HeaderIdsFound,
    /// For: the wire version equals the schema version.
    VersionEqual,
    /// For: the message ends exactly at the end of the bytes.
    EndsExactly,
    /// A note, neither for nor against: bytes of a block the decoded fields do
    /// not show were skipped. They lie past the schema's block (a newer
    /// writer's fields, or a longer block from any writer), or, from an older
    /// writer, under fields newer than its version. The `sbe-inspect` filter
    /// passes such a message through rather than lose them.
    NewerBytesSkipped {
        /// How many.
        count: u64,
    },
}

impl EvidenceKind {
    /// True for evidence against the reading.
    #[must_use]
    pub const fn is_against(&self) -> bool {
        matches!(
            self,
            Self::InvalidEnum { .. }
                | Self::UndefinedSetBits { .. }
                | Self::OutOfRange
                | Self::UnprintableChars
                | Self::InvalidText { .. }
                | Self::BlockLengthDiffers { .. }
                | Self::BytesLeftOver { .. }
        )
    }
}

/// How messages sit in a buffer (spec 6.6), in the order ties are broken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Framing {
    /// The whole buffer is one payload.
    Single,
    /// Messages with headers, one after another.
    BackToBack,
    /// A length before each payload.
    LengthPrefix(LengthPrefix),
    /// FIX Simple Open Framing Header: 4-byte length including the 6-byte
    /// header, 2-byte encoding type (SBE 1.0: `0x5BE0` big-endian, `0xEB50`
    /// little-endian). The header's own byte order is big-endian by default.
    Sofh {
        /// The framing header's byte order.
        byte_order: ByteOrder,
    },
    /// Aeron data frames as in a term buffer or archive segment.
    AeronFrame,
    /// A leading header of `skip` bytes, then another framing covering the rest.
    SkipThen {
        /// Bytes skipped.
        skip: usize,
        /// The framing of the rest.
        then: Box<Self>,
    },
    /// Slide to each offset where an `Exact`, complete message starts.
    Scan,
}

/// The width of a length prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefixWidth {
    /// A `u16`.
    Two,
    /// A `u32`.
    Four,
}

impl PrefixWidth {
    /// The width in bytes.
    #[must_use]
    pub const fn bytes(self) -> usize {
        match self {
            Self::Two => 2,
            Self::Four => 4,
        }
    }
}

/// The 8 length-prefix variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LengthPrefix {
    /// 2 or 4 bytes.
    pub width: PrefixWidth,
    /// The prefix's byte order.
    pub byte_order: ByteOrder,
    /// Whether the length counts the prefix itself.
    pub includes_prefix: bool,
}

/// Records a framing cut out of the bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Framed<'a> {
    /// The framing.
    pub framing: Framing,
    /// The records, in order.
    pub records: Vec<Record<'a>>,
    /// Bytes held as an incomplete last record: a record whose length runs
    /// past the end, an Aeron frame still being written, a fragmented message
    /// whose END has not come. They count as unexplained unless the inspector
    /// reads a stream prefix ([`crate::Inspector::with_stream_prefix`]).
    /// A reassembly's pending bytes are its payloads copied together, so
    /// they are not always the input's last bytes: see `pending_at`.
    pub pending: Cow<'a, [u8]>,
    /// Offset in the input where the pending bytes start, framing headers
    /// included (the input's length when nothing is pending; 0 when there is
    /// no record, so skipped padding before it is counted in). The records'
    /// [`Record::start`]s and this offset cut the input into contiguous
    /// spans, so a caller can copy any record's raw bytes unchanged.
    pub pending_at: usize,
}

/// One record of a framing.
#[derive(Clone, Debug, PartialEq)]
pub struct Record<'a> {
    /// Offset in the input of the record's first byte, its framing header
    /// included (a length prefix, a SOFH, an Aeron frame header). The record
    /// spans the input up to the next record's `start`, or to
    /// [`Framed::pending_at`] for the last one, so padding and skipped Aeron
    /// padding frames after a record belong to it; the first record starts
    /// at 0, taking any padding frames skipped before it.
    pub start: usize,
    /// Offset of the record's payload in the input (of its first fragment
    /// for a reassembled Aeron message).
    pub offset: usize,
    /// Payload length.
    pub length: usize,
    /// Aeron fragments the payload was reassembled from (1 when whole).
    pub fragments: usize,
    /// The payload read.
    pub reading: Reading<'a>,
}

/// Readings tied on every ranking rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Ambiguous<'a> {
    /// The tied readings, at most [`Limits::max_candidates`].
    pub candidates: Vec<Reading<'a>>,
    /// How many more were tied but not listed.
    pub more: usize,
}

/// Bytes nothing explains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unknown<'a> {
    /// The bytes.
    pub bytes: Cow<'a, [u8]>,
    /// Set when a limit stopped detection before it could explain them.
    pub limit: Option<Limit>,
}

/// A limit that stopped detection (spec 6.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Limit {
    /// Nesting depth of retried var data.
    Depth,
    /// Input larger than [`Limits::max_input`].
    InputSize,
    /// The work budget, counted in candidate walks and group entries.
    Work,
}

impl Limit {
    /// The limit's name as printed.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Depth => "depth",
            Self::InputSize => "input size",
            Self::Work => "work budget",
        }
    }
}

/// Bounds on detection, so no input can make it unbounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Var-data nesting depth retried (spec 6.5).
    pub max_depth: usize,
    /// Largest input inspected; longer input is `Unknown`.
    pub max_input: usize,
    /// Most candidates listed in an `Ambiguous`.
    pub max_candidates: usize,
    /// Work budget per `inspect`: one unit per candidate walk, plus one per
    /// [`ENTRIES_PER_UNIT`] group entries walked, so one walk's cost is
    /// bounded too.
    pub max_walks: u64,
    /// Largest leading header `skip-then` tries.
    pub max_skip: usize,
}

/// Group entries one unit of the work budget pays for.
pub const ENTRIES_PER_UNIT: u64 = 64;

impl Default for Limits {
    /// Depth 8, 16 MiB input, 8 candidates listed, 20 000 work units,
    /// 64-byte skip.
    fn default() -> Self {
        Self {
            max_depth: 8,
            max_input: 16 << 20,
            max_candidates: 8,
            max_walks: 20_000,
            max_skip: 64,
        }
    }
}

impl Reading<'_> {
    /// The same reading with every byte payload owned, free of the input's
    /// lifetime.
    #[must_use]
    pub fn into_owned(self) -> Reading<'static> {
        match self {
            Self::Message(m) => Reading::Message(Box::new(owned_message(*m))),
            Self::Text(t) => Reading::Text(Cow::Owned(t.into_owned())),
            Self::Framed(f) => Reading::Framed(Framed {
                framing: f.framing,
                records: f
                    .records
                    .into_iter()
                    .map(|r| Record {
                        start: r.start,
                        offset: r.offset,
                        length: r.length,
                        fragments: r.fragments,
                        reading: r.reading.into_owned(),
                    })
                    .collect(),
                pending: Cow::Owned(f.pending.into_owned()),
                pending_at: f.pending_at,
            }),
            Self::Ambiguous(a) => Reading::Ambiguous(Ambiguous {
                candidates: a.candidates.into_iter().map(Reading::into_owned).collect(),
                more: a.more,
            }),
            Self::Padding(n) => Reading::Padding(n),
            Self::Unknown(u) => Reading::Unknown(Unknown {
                bytes: Cow::Owned(u.bytes.into_owned()),
                limit: u.limit,
            }),
        }
    }
}

fn owned_message(m: Message<'_>) -> Message<'static> {
    Message {
        schema: m.schema,
        name: m.name,
        template_id: m.template_id,
        class: m.class,
        header: m.header,
        acting_version: m.acting_version,
        acting_block_length: m.acting_block_length,
        fields: owned_fields(m.fields),
        evidence: m.evidence,
        consumed: m.consumed,
        truncated: m.truncated,
        trailing: m.trailing.map(|t| Box::new(t.into_owned())),
    }
}

fn owned_fields(fields: Vec<Field<'_>>) -> Vec<Field<'static>> {
    fields
        .into_iter()
        .map(|f| Field {
            name: f.name,
            value: owned_value(f.value),
            schema: f.schema,
        })
        .collect()
}

fn owned_value(value: Value<'_>) -> Value<'static> {
    match value {
        Value::Int(v) => Value::Int(v),
        Value::UInt(v) => Value::UInt(v),
        Value::Float(v) => Value::Float(v),
        Value::Double(v) => Value::Double(v),
        Value::Char(v) => Value::Char(v),
        Value::Chars(b) => Value::Chars(Cow::Owned(b.into_owned())),
        Value::Array(items) => Value::Array(items.into_iter().map(owned_value).collect()),
        Value::Null => Value::Null,
        Value::Absent => Value::Absent,
        Value::Cut => Value::Cut,
        Value::Constant {
            value,
            chars,
            typed,
        } => Value::Constant {
            value,
            chars,
            typed: Box::new(owned_value(*typed)),
        },
        Value::Enum { name, raw } => Value::Enum { name, raw },
        Value::Set {
            choices,
            raw,
            undefined,
        } => Value::Set {
            choices,
            raw,
            undefined,
        },
        Value::Composite(fields) => Value::Composite(owned_fields(fields)),
        Value::Group(g) => Value::Group(Group {
            count: g.count,
            block_length: g.block_length,
            entries: g.entries.into_iter().map(owned_fields).collect(),
            repeated: g.repeated,
        }),
        Value::Data(d) => Value::Data(Data {
            bytes: Cow::Owned(d.bytes.into_owned()),
            encoding: d.encoding,
            text: d.text.map(|t| Cow::Owned(t.into_owned())),
            nested: d.nested.map(|n| Box::new(n.into_owned())),
        }),
    }
}

/// What the last `inspect` cost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Candidate walks started.
    pub walks: u64,
    /// Limits that were hit, once each.
    pub limits_hit: Vec<Limit>,
}
