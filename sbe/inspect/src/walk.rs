//! Walk one candidate (spec 6.2): "these bytes are message M of schema S,
//! starting at their first byte". Versioning follows the generated decoders:
//! the acting block length comes from the wire, a field whose `sinceVersion`
//! is above the acting version is absent, extra root bytes are skipped.

use std::borrow::Cow;
use std::{cell::Cell, rc::Rc};

use ergo_sbe::{ByteOrder, PrimitiveType};

use crate::detect::Detector;
use crate::plan::{BlockPlan, DataPlan, FieldKind, FieldPlan, GroupPlan, HeaderPlan, SchemaPlan};
use crate::reading::{
    Data, ENTRIES_PER_UNIT, Evidence, EvidenceKind, Field, FieldSchema, Group, HardRule, Header,
    Limit, MatchClass, Message, Reading, Stop, Truncation, Value,
};

/// Read an unsigned integer of `prim`'s width at `at`; `None` past the end.
pub fn read_uint(bytes: &[u8], at: usize, prim: PrimitiveType, order: ByteOrder) -> Option<u64> {
    let slice = bytes.get(at..at.checked_add(prim.size())?)?;
    let fold = |acc: u64, b: &u8| (acc << 8) | u64::from(*b);
    Some(match order {
        ByteOrder::LittleEndian => slice.iter().rev().fold(0, fold),
        ByteOrder::BigEndian => slice.iter().fold(0, fold),
    })
}

/// The four header fields, if the header fits (rule H1).
pub fn peek_header(header: &HeaderPlan, order: ByteOrder, bytes: &[u8]) -> Option<Header> {
    if bytes.len() < header.size {
        return None;
    }
    let read = |s: crate::plan::Scalar| {
        s.constant
            .or_else(|| read_uint(bytes, s.offset, s.prim, order))
    };
    Some(Header {
        block_length: read(header.block_length)?,
        template_id: read(header.template_id)?,
        schema_id: read(header.schema_id)?,
        version: read(header.version)?,
    })
}

/// How a candidate starts.
#[derive(Clone, Copy, Debug)]
pub enum Start {
    /// A header was read, giving the class.
    Header(Header, MatchClass),
    /// A bare body, read at the schema's block length and version.
    Inferred,
}

/// Counts behind the aggregate evidence for (spec 6.2).
#[derive(Default)]
struct Tally {
    enums: usize,
    enums_bad: usize,
    chars: usize,
    chars_bad: usize,
    texts: usize,
    texts_bad: usize,
}

/// One walk in progress.
struct Walk<'s> {
    schema: &'s SchemaPlan,
    version: u64,
    depth: usize,
    evidence: Vec<Evidence>,
    tally: Tally,
    truncated: Option<Truncation>,
    allocation_room: Option<Rc<Cell<usize>>>,
}

impl Walk<'_> {
    fn charge(&mut self, at: usize, bytes: usize) -> bool {
        let Some(room) = &self.allocation_room else {
            return true;
        };
        if let Some(left) = room.get().checked_sub(bytes) {
            room.set(left);
            true
        } else {
            self.truncated.get_or_insert(Truncation {
                offset: at,
                cause: Stop::Limit(Limit::Work),
            });
            false
        }
    }

    fn charge_field(&mut self, f: &FieldPlan, at: usize, path: &str) -> bool {
        if self.allocation_room.is_none() {
            return true;
        }
        let optional_len = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        let schema = optional_len(&f.description)
            + optional_len(&f.semantic_type)
            + optional_len(&f.type_name);
        let extra = match &f.kind {
            FieldKind::Constant { value, .. } => value.len().saturating_mul(4),
            FieldKind::Enum { values, .. } => {
                values.iter().map(|(s, _)| s.len()).max().unwrap_or(0)
            }
            FieldKind::Set { choices, .. } => choices
                .iter()
                .map(|(s, _)| s.len() + size_of::<String>())
                .sum(),
            FieldKind::Primitive {
                length: Some(n),
                prim,
                ..
            } if *prim != PrimitiveType::Char => n.saturating_mul(size_of::<Value<'_>>()),
            _ => 0,
        };
        self.charge(
            at,
            (3 * size_of::<Field<'_>>() + 2 * (path.len() + f.name.len()) + schema)
                .saturating_add(extra),
        )
    }

    fn against(&mut self, at: &str, kind: EvidenceKind) {
        self.evidence.push(Evidence {
            at: at.to_string(),
            kind,
        });
    }

    fn check_root_block_length(&mut self, acting: u64, schema: u64) {
        if self.version == u64::from(self.schema.schema.version) && acting != schema {
            self.against(
                "",
                EvidenceKind::BlockLengthDiffers {
                    wire: acting,
                    schema,
                },
            );
        } else if acting > schema {
            self.against(
                "",
                EvidenceKind::NewerBytesSkipped {
                    count: acting - schema,
                },
            );
        }
    }

    fn uint(&self, bytes: &[u8], at: usize, prim: PrimitiveType) -> Option<u64> {
        read_uint(bytes, at, prim, self.schema.byte_order)
    }

    const fn cut(&mut self, offset: usize, rule: HardRule) {
        self.stop(offset, Stop::Rule(rule));
    }

    const fn stop(&mut self, offset: usize, cause: Stop) {
        self.truncated = Some(Truncation { offset, cause });
    }

    /// The evidence against, then the aggregate evidence for (spec 6.2).
    fn finish(self, class: MatchClass, version_equal: bool) -> Vec<Evidence> {
        let tally = &self.tally;
        let mut evidence = self.evidence;
        let checks = [
            (
                tally.enums > 0 && tally.enums_bad == 0,
                EvidenceKind::EnumsValid,
            ),
            (
                tally.chars > 0 && tally.chars_bad == 0,
                EvidenceKind::CharsPrintable,
            ),
            (
                tally.texts > 0 && tally.texts_bad == 0,
                EvidenceKind::TextValid,
            ),
            (class == MatchClass::Exact, EvidenceKind::HeaderIdsFound),
            (version_equal, EvidenceKind::VersionEqual),
        ];
        for (holds, kind) in checks {
            if holds {
                evidence.push(Evidence {
                    at: String::new(),
                    kind,
                });
            }
        }
        evidence
    }
}

/// A raw primitive as a typed value.
fn typed(prim: PrimitiveType, raw: u64) -> Value<'static> {
    let bits = prim.size().saturating_mul(8);
    let signed = || {
        let shift = 64u32.saturating_sub(u32::try_from(bits).unwrap_or(64));
        (raw << shift).cast_signed() >> shift
    };
    match prim {
        PrimitiveType::Char => Value::Char(raw.to_le_bytes()[0]),
        PrimitiveType::Int8
        | PrimitiveType::Int16
        | PrimitiveType::Int32
        | PrimitiveType::Int64 => Value::Int(signed()),
        PrimitiveType::UInt8
        | PrimitiveType::UInt16
        | PrimitiveType::UInt32
        | PrimitiveType::UInt64 => Value::UInt(raw),
        PrimitiveType::Float => Value::Float(f32::from_bits(u32::try_from(raw).unwrap_or(0))),
        PrimitiveType::Double => Value::Double(f64::from_bits(raw)),
    }
}

/// True when `raw` lies outside the declared integer range.
fn out_of_range(prim: PrimitiveType, raw: u64, min: Option<u64>, max: Option<u64>) -> bool {
    match typed(prim, raw) {
        Value::Int(v) => {
            let as_signed = |b: u64| match typed(prim, b) {
                Value::Int(x) => x,
                _ => 0,
            };
            min.is_some_and(|m| v < as_signed(m)) || max.is_some_and(|m| v > as_signed(m))
        }
        Value::UInt(v) => min.is_some_and(|m| v < m) || max.is_some_and(|m| v > m),
        _ => false,
    }
}

/// Printable ASCII up to the first NUL, and only NULs after it.
fn chars_ok(bytes: &[u8], utf8: bool) -> bool {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let (text, padding) = bytes.split_at(end);
    if padding.iter().any(|&b| b != 0) {
        return false;
    }
    if utf8 {
        std::str::from_utf8(text).is_ok_and(|s| s.chars().all(|c| !c.is_control()))
    } else {
        text.iter().all(|b| (0x20..=0x7e).contains(b))
    }
}

/// Decode `bytes` in a declared `characterEncoding`: `Some(Ok)` when valid,
/// `Some(Err)` when invalid, `None` for an encoding the inspector does not know.
fn decode_text<'b>(encoding: &str, bytes: &'b [u8]) -> Option<Result<Cow<'b, str>, ()>> {
    let name = encoding.to_ascii_uppercase().replace('_', "-");
    match name.as_str() {
        "UTF-8" | "UTF8" => Some(
            std::str::from_utf8(bytes)
                .map(Cow::Borrowed)
                .map_err(|_| ()),
        ),
        "ASCII" | "US-ASCII" => Some(if bytes.is_ascii() {
            std::str::from_utf8(bytes)
                .map(Cow::Borrowed)
                .map_err(|_| ())
        } else {
            Err(())
        }),
        "ISO-8859-1" | "ISO8859-1" | "LATIN1" | "LATIN-1" => Some(Ok(bytes
            .iter()
            .map(|&b| char::from(b))
            .collect::<String>()
            .into())),
        _ => None,
    }
}

impl Detector<'_> {
    /// Walk candidate `(schema, message)` over `bytes`, which start at the
    /// message's first byte. Never fails: a broken hard rule ends the walk
    /// and is recorded in [`Message::truncated`].
    pub fn walk<'b>(
        &mut self,
        bytes: &'b [u8],
        schema_at: usize,
        message_at: usize,
        start: Start,
        depth: usize,
    ) -> Option<Message<'b>> {
        let catalogue = self.catalogue;
        let schema = catalogue.schemas.get(schema_at)?;
        let plan = schema.messages.get(message_at)?;
        let mut walk = Walk {
            schema,
            version: u64::from(schema.schema.version),
            depth,
            evidence: Vec::new(),
            tally: Tally::default(),
            truncated: None,
            allocation_room: self.allocation_room.clone(),
        };
        let (header, class, body_at, acting_block) = match start {
            Start::Header(h, class) => {
                walk.version = h.version;
                (Some(h), class, schema.header.size, h.block_length)
            }
            Start::Inferred => (
                None,
                MatchClass::Inferred,
                0,
                u64::try_from(plan.block_length).unwrap_or(u64::MAX),
            ),
        };
        if !walk.charge(body_at, 512 + plan.name.len() + schema.schema.package.len()) {
            self.hit(Limit::Work);
            return None;
        }
        let mut message = Message {
            schema: schema.schema.clone(),
            name: plan.name.clone(),
            template_id: plan.id,
            class,
            header,
            acting_version: walk.version,
            acting_block_length: acting_block,
            fields: Vec::new(),
            evidence: Vec::new(),
            consumed: body_at,
            truncated: None,
            trailing: None,
        };
        let schema_block = u64::try_from(plan.block_length).unwrap_or(u64::MAX);
        let schema_version = u64::from(schema.schema.version);
        if header.is_some() && bytes.len() < body_at {
            walk.cut(0, HardRule::HeaderFits);
        } else if walk.version >= schema_version && acting_block < schema_block {
            walk.cut(body_at, HardRule::BlockLengthAtLeastSchema);
        } else {
            match usize::try_from(acting_block)
                .ok()
                .and_then(|n| body_at.checked_add(n).map(|end| (n, end)))
                .filter(|&(_, end)| end <= bytes.len())
            {
                None => walk.cut(body_at, HardRule::BlockFits),
                Some((block_len, end)) => {
                    walk.check_root_block_length(acting_block, schema_block);
                    let block = bytes.get(body_at..end).unwrap_or(&[]);
                    let (fields, hidden) =
                        walk.block_fields(&plan.body.fields, block, block_len, "", body_at);
                    message.fields = fields;
                    // Header members past the standard four: read, never shown.
                    let unkept = if header.is_some() {
                        u64::try_from(schema.header.unkept).unwrap_or(u64::MAX)
                    } else {
                        0
                    };
                    walk.hidden("", hidden.saturating_add(unkept));
                    let mut cursor = end;
                    self.tail(
                        &mut walk,
                        bytes,
                        &mut cursor,
                        &plan.body,
                        "",
                        &mut message.fields,
                    );
                    message.consumed = cursor;
                }
            }
        }
        if let Some(t) = walk.truncated {
            // What was read before the broken rule.
            message.consumed = t.offset;
            if t.cause == Stop::Limit(Limit::Work) {
                self.hit(Limit::Work);
            }
        }
        message.truncated = walk.truncated;
        message.evidence = walk.finish(
            class,
            header.is_some() && message.acting_version == schema_version,
        );
        Some(message)
    }

    /// Groups, then var data, from `cursor` (spec 6.2 rules H4 to H6).
    fn tail<'b>(
        &mut self,
        walk: &mut Walk<'_>,
        bytes: &'b [u8],
        cursor: &mut usize,
        block: &BlockPlan,
        path: &str,
        out: &mut Vec<Field<'b>>,
    ) {
        for group in &block.groups {
            if walk.truncated.is_some()
                || !walk.charge(*cursor, 512 + 2 * group.name.len() + path.len())
            {
                return;
            }
            let value = self.group(walk, bytes, cursor, group, path);
            out.push(Field {
                name: group.name.clone(),
                value,
                schema: FieldSchema::default(),
            });
        }
        for data in &block.data {
            if walk.truncated.is_some()
                || !walk.charge(*cursor, 512 + 2 * data.name.len() + path.len())
            {
                return;
            }
            let value = self.data(walk, bytes, cursor, data, path);
            out.push(Field {
                name: data.name.clone(),
                value,
                schema: FieldSchema::default(),
            });
        }
    }

    fn group<'b>(
        &mut self,
        walk: &mut Walk<'_>,
        bytes: &'b [u8],
        cursor: &mut usize,
        group: &GroupPlan,
        path: &str,
    ) -> Value<'b> {
        if u64::from(group.since_version) > walk.version {
            return Value::Absent;
        }
        let at = *cursor;
        let dim = at
            .checked_add(group.dim_size)
            .filter(|&end| end <= bytes.len())
            .and_then(|end| {
                let block = walk.uint(
                    bytes,
                    at + group.dim_block_length.offset,
                    group.dim_block_length.prim,
                )?;
                let count = walk.uint(bytes, at + group.dim_count.offset, group.dim_count.prim)?;
                Some((end, block, count))
            });
        let Some((entries_at, block_length, count)) = dim else {
            walk.cut(at, HardRule::GroupFits);
            return Value::Cut;
        };
        let schema_block = u64::try_from(group.block_length).unwrap_or(u64::MAX);
        if walk.version == u64::from(walk.schema.schema.version)
            && block_length != schema_block
            && count > 0
        {
            // As at the root: at the schema's version the block is the schema's.
            walk.against(
                &format!("{path}{}", group.name),
                EvidenceKind::BlockLengthDiffers {
                    wire: block_length,
                    schema: schema_block,
                },
            );
        } else if block_length > schema_block && count > 0 {
            walk.against(
                &format!("{path}{}", group.name),
                EvidenceKind::NewerBytesSkipped {
                    count: (block_length - schema_block).saturating_mul(count),
                },
            );
        }
        let mut value = Group {
            count,
            block_length,
            entries: Vec::new(),
            repeated: false,
        };
        let fits = usize::try_from(block_length)
            .ok()
            .zip(usize::try_from(count).ok())
            .and_then(|(b, n)| b.checked_mul(n).map(|total| (b, total)))
            .filter(|&(_, total)| total <= bytes.len().saturating_sub(entries_at));
        let Some((entry_len, _)) = fits else {
            walk.cut(entries_at, HardRule::GroupFits);
            return Value::Group(value);
        };
        *cursor = entries_at;
        let mut index = 0u64;
        // Dimension members past `blockLength` and `numInGroup`: never shown.
        let mut hidden = u64::try_from(group.dim_unkept).unwrap_or(u64::MAX);
        while index < count {
            let start = *cursor;
            if !walk.charge(start, 96 + path.len() + group.name.len()) {
                break;
            }
            // Entries are work too: one budget unit per ENTRIES_PER_UNIT,
            // counted across every group of the call, so many small groups
            // pay as one large one does.
            self.entries += 1;
            if self.entries.is_multiple_of(ENTRIES_PER_UNIT) && !self.spend() {
                walk.stop(start, Stop::Limit(Limit::Work));
                break;
            }
            // Earlier entries' nested tails moved the cursor, so each entry's
            // block is checked again (H4).
            let Some(block) = start
                .checked_add(entry_len)
                .and_then(|end| bytes.get(start..end))
            else {
                walk.cut(start, HardRule::GroupFits);
                break;
            };
            let end = start + entry_len;
            let entry_path = format!("{path}{}[{index}].", group.name);
            let (mut fields, entry_hidden) =
                walk.block_fields(&group.body.fields, block, entry_len, &entry_path, start);
            hidden = hidden.saturating_add(entry_hidden);
            *cursor = end;
            self.tail(walk, bytes, cursor, &group.body, &entry_path, &mut fields);
            value.entries.push(fields);
            if walk.truncated.is_some() {
                break;
            }
            if *cursor == start {
                // H6: a zero-byte entry; every later one is identical.
                value.repeated = count > 1;
                break;
            }
            index += 1;
        }
        // One note for the whole group, never one per entry.
        walk.hidden(&format!("{path}{}", group.name), hidden);
        Value::Group(value)
    }

    fn data<'b>(
        &mut self,
        walk: &mut Walk<'_>,
        bytes: &'b [u8],
        cursor: &mut usize,
        data: &DataPlan,
        path: &str,
    ) -> Value<'b> {
        if u64::from(data.since_version) > walk.version {
            return Value::Absent;
        }
        let at = *cursor;
        let span = walk
            .uint(
                bytes,
                at.saturating_add(data.length.offset),
                data.length.prim,
            )
            .and_then(|n| {
                let start = at.checked_add(data.data_offset)?;
                let end = start.checked_add(usize::try_from(n).ok()?)?;
                (end <= bytes.len()).then_some((n, start, end))
            });
        let Some((length, start, end)) = span else {
            walk.cut(at, HardRule::VarDataFits);
            return Value::Cut;
        };
        *cursor = end;
        let at_path = format!("{path}{}", data.name);
        if data.max_length.is_some_and(|max| length > max) {
            walk.against(&at_path, EvidenceKind::OutOfRange);
        }
        let raw = bytes.get(start..end).unwrap_or(&[]);
        if !walk.charge(
            at,
            4 * raw.len() + data.encoding.as_ref().map_or(0, String::len),
        ) {
            return Value::Cut;
        }
        let mut value = Data {
            bytes: Cow::Borrowed(raw),
            encoding: data.encoding.clone(),
            text: None,
            nested: None,
        };
        match data.encoding.as_deref() {
            // Declared text in an encoding the inspector cannot decode: shown
            // as bytes, never read again as SBE (spec 6.5).
            Some(encoding) => match decode_text(encoding, raw) {
                Some(Ok(text)) => {
                    walk.tally.texts += 1;
                    value.text = Some(text);
                }
                Some(Err(())) => {
                    walk.tally.texts += 1;
                    walk.tally.texts_bad += 1;
                    walk.against(
                        &at_path,
                        EvidenceKind::InvalidText {
                            encoding: encoding.to_string(),
                        },
                    );
                }
                None => {}
            },
            None if !raw.is_empty() => {
                value.nested = Some(Box::new(self.retry(raw, walk.depth + 1)));
            }
            None => {}
        }
        Value::Data(value)
    }

    /// Var data with no `characterEncoding`, read again one level deeper.
    pub fn retry<'b>(&mut self, bytes: &'b [u8], depth: usize) -> Reading<'b> {
        if depth > self.limits.max_depth {
            self.hit(crate::reading::Limit::Depth);
            return Reading::Unknown(crate::reading::Unknown {
                bytes: Cow::Borrowed(bytes),
                limit: Some(crate::reading::Limit::Depth),
            });
        }
        self.payload(bytes, depth)
    }
}

impl Walk<'_> {
    /// Note `count` bytes the walk read but the decoded fields do not show.
    fn hidden(&mut self, at: &str, count: u64) {
        if count > 0 {
            self.against(at, EvidenceKind::NewerBytesSkipped { count });
        }
    }

    /// The fixed fields of a root block or entry, and how many bytes of the
    /// block lie under a field it does not show. `block` holds the bytes the
    /// writer sent (its acting block length); a field newer than the wire
    /// version, or past the block's end, is absent, and any of its slot
    /// inside the block is counted, zeros included: the decoders do not show
    /// those bytes and no version of the schema says they are padding.
    fn block_fields<'b>(
        &mut self,
        fields: &[FieldPlan],
        block: &'b [u8],
        block_len: usize,
        path: &str,
        at: usize,
    ) -> (Vec<Field<'b>>, u64) {
        let mut hidden = 0usize;
        let shown = fields
            .iter()
            .map_while(|f| {
                if self.truncated.is_some() || !self.charge_field(f, at, path) {
                    return None;
                }
                let end = f.offset.saturating_add(f.kind.size());
                let newer = u64::from(f.since_version) > self.version;
                let value = match f.kind {
                    FieldKind::Constant { .. } if !newer => self.value(&f.kind, &[], path, &f.name),
                    _ if newer || end > block_len => {
                        hidden += end.min(block_len).saturating_sub(f.offset);
                        Value::Absent
                    }
                    _ => self.value(
                        &f.kind,
                        block.get(f.offset..end).unwrap_or(&[]),
                        path,
                        &f.name,
                    ),
                };
                Some(Field {
                    name: f.name.clone(),
                    value,
                    schema: f.schema(),
                })
            })
            .collect();
        (shown, u64::try_from(hidden).unwrap_or(u64::MAX))
    }

    /// Decode one field's bytes (exactly its size).
    fn value<'b>(
        &mut self,
        kind: &FieldKind,
        bytes: &'b [u8],
        path: &str,
        name: &str,
    ) -> Value<'b> {
        let at = || format!("{path}{name}");
        match kind {
            FieldKind::Constant {
                value,
                chars,
                typed,
            } => Value::Constant {
                value: value.clone(),
                chars: *chars,
                typed: typed.clone(),
            },
            FieldKind::Primitive {
                prim,
                length: Some(_),
                utf8,
                ..
            } if *prim == PrimitiveType::Char => {
                self.tally.chars += 1;
                if !chars_ok(bytes, *utf8) {
                    self.tally.chars_bad += 1;
                    self.against(&at(), EvidenceKind::UnprintableChars);
                }
                Value::Chars(Cow::Borrowed(bytes))
            }
            FieldKind::Primitive {
                prim,
                length: Some(_),
                ..
            } => Value::Array(
                bytes
                    .chunks_exact(prim.size())
                    .map(|chunk| typed(*prim, self.uint(chunk, 0, *prim).unwrap_or(0)))
                    .collect(),
            ),
            FieldKind::Primitive { length: None, .. } => self.scalar(kind, bytes, &at()),
            FieldKind::Enum { prim, null, values } => {
                let raw = self.uint(bytes, 0, *prim).unwrap_or(0);
                self.tally.enums += 1;
                if *null == Some(raw) {
                    return Value::Null;
                }
                let name = values
                    .iter()
                    .find(|(_, v)| *v == raw)
                    .map(|(n, _)| n.clone());
                if name.is_none() {
                    self.tally.enums_bad += 1;
                    self.against(&at(), EvidenceKind::InvalidEnum { raw });
                }
                Value::Enum { name, raw }
            }
            FieldKind::Set { prim, choices } => {
                let raw = self.uint(bytes, 0, *prim).unwrap_or(0);
                let bit = |b: u32| 1u64.checked_shl(b).unwrap_or(0);
                let defined = choices.iter().fold(0u64, |acc, (_, b)| acc | bit(*b));
                let undefined = raw & !defined;
                if undefined != 0 {
                    self.against(&at(), EvidenceKind::UndefinedSetBits { bits: undefined });
                }
                Value::Set {
                    choices: choices
                        .iter()
                        .filter(|(_, b)| raw & bit(*b) != 0)
                        .map(|(n, _)| n.clone())
                        .collect(),
                    raw,
                    undefined,
                }
            }
            FieldKind::Composite { members, .. } => {
                let inner = format!("{path}{name}.");
                Value::Composite(
                    members
                        .iter()
                        .map_while(|m| {
                            if self.truncated.is_some() || !self.charge_field(m, 0, &inner) {
                                return None;
                            }
                            let span = m
                                .offset
                                .checked_add(m.kind.size())
                                .and_then(|end| bytes.get(m.offset..end));
                            Some(Field {
                                name: m.name.clone(),
                                value: span.map_or(Value::Absent, |b| {
                                    self.value(&m.kind, b, &inner, &m.name)
                                }),
                                schema: m.schema(),
                            })
                        })
                        .collect(),
                )
            }
        }
    }

    /// A scalar primitive: null when optional and holding its null value.
    fn scalar(&mut self, kind: &FieldKind, bytes: &[u8], at: &str) -> Value<'static> {
        let FieldKind::Primitive {
            prim,
            optional,
            null,
            min,
            max,
            ..
        } = kind
        else {
            return Value::Absent;
        };
        let raw = self.uint(bytes, 0, *prim).unwrap_or(0);
        if *optional && *null == Some(raw) {
            return Value::Null;
        }
        if *prim == PrimitiveType::Char {
            self.tally.chars += 1;
            if !chars_ok(bytes, false) {
                self.tally.chars_bad += 1;
                self.against(at, EvidenceKind::UnprintableChars);
            }
        }
        if out_of_range(*prim, raw, *min, *max) {
            self.against(at, EvidenceKind::OutOfRange);
        }
        typed(*prim, raw)
    }
}
