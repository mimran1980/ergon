//! Framings (spec 6.6): rules that cut a buffer into records, and the fixed
//! order that chooses between them.

use std::borrow::Cow;
use std::cmp::Reverse;

use ergo_sbe::{ByteOrder, PrimitiveType};

use crate::detect::{Detector, complete_len, evidence, plain};
use crate::reading::{
    Ambiguous, EvidenceKind, Framed, Framing, LengthPrefix, MatchClass, PrefixWidth, Reading,
    Record,
};
use crate::walk::{Start, peek_header, read_uint};

/// SOFH encoding types for SBE 1.0 (FIX SOFH v1.0/v1.1): big- and little-endian.
const SOFH_SBE: [u64; 2] = [0x5BE0, 0xEB50];
/// SOFH header: 4-byte length (including the header), 2-byte encoding type.
const SOFH_LEN: usize = 6;
/// Aeron data frame header (`aeron_udp_protocol.h`: `AERON_DATA_HEADER_LENGTH`).
pub const AERON_HEADER: usize = 32;
/// Aeron frame alignment (`AERON_FRAME_ALIGNMENT`).
const AERON_ALIGN: usize = 32;
const AERON_PAD: u64 = 0x00;
const AERON_DATA: u64 = 0x01;
const AERON_BEGIN: u8 = 0x80;
const AERON_END: u8 = 0x40;

/// A fragmented Aeron message being reassembled.
struct Assembly {
    /// Frame-header offset of the first fragment in the input.
    start: usize,
    /// Payload offset of the first fragment in the input.
    offset: usize,
    /// Term offset the next fragment must start at.
    next: u64,
    bytes: Vec<u8>,
    fragments: usize,
}

/// One Aeron data frame's fields the reassembly needs.
struct Fragment<'b> {
    /// Offset of the frame header.
    start: usize,
    /// Offset of the payload.
    offset: usize,
    flags: u8,
    term_offset: u64,
    aligned: u64,
    payload: &'b [u8],
}

/// A message whose END never came is shown as unknown bytes, never dropped.
fn drop_assembly(assembly: &mut Option<Assembly>, records: &mut Vec<Record<'_>>) {
    if let Some(open) = assembly.take() {
        records.push(Record {
            start: open.start,
            offset: open.offset,
            length: open.bytes.len(),
            fragments: open.fragments,
            reading: Reading::Unknown(crate::reading::Unknown {
                bytes: Cow::Owned(open.bytes),
                limit: None,
            }),
        });
    }
}

/// A padding-frame body or alignment bytes, which are zeros. Any that are
/// not are an unknown record of their own (ending any reassembly), never
/// hidden in the record before them. `start` includes a padding frame's
/// header; `offset` is where `bytes` start.
fn unhide<'b>(
    start: usize,
    offset: usize,
    bytes: &'b [u8],
    assembly: &mut Option<Assembly>,
    records: &mut Vec<Record<'b>>,
) {
    if bytes.iter().all(|&b| b == 0) {
        return;
    }
    drop_assembly(assembly, records);
    records.push(Record {
        start,
        offset,
        length: bytes.len(),
        fragments: 1,
        reading: Reading::Unknown(crate::reading::Unknown {
            bytes: Cow::Borrowed(bytes),
            limit: None,
        }),
    });
}

/// How well a framing explains a buffer; compared in the spec's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Score {
    covered: Reverse<usize>,
    unexplained: usize,
    against: usize,
    row: u8,
}

/// Bytes inside `Exact`, complete top-level messages.
fn covered(r: &Reading<'_>) -> usize {
    match r {
        Reading::Message(m) if m.class == MatchClass::Exact && m.truncated.is_none() => m.consumed,
        Reading::Framed(f) => f.records.iter().map(|rec| covered(&rec.reading)).sum(),
        Reading::Ambiguous(a) => a.candidates.first().map_or(0, covered),
        _ => 0,
    }
}

/// Bytes nothing explains, of `len` bytes read as `r`; on a `stream` prefix
/// the pending bytes of a framing that holds real messages are not counted.
pub fn unexplained(r: &Reading<'_>, len: usize, stream: bool) -> usize {
    match r {
        Reading::Message(m) => {
            let rest = len.saturating_sub(m.consumed);
            match (&m.truncated, &m.trailing) {
                (None, Some(t)) => unexplained(t, rest, stream),
                // The bytes of a cut `Exact` message are its start, cut short.
                (Some(_), _) if m.class == MatchClass::Exact => 0,
                _ => rest,
            }
        }
        Reading::Text(_) | Reading::Padding(_) => 0,
        Reading::Unknown(u) => u.bytes.len(),
        Reading::Ambiguous(a) => a
            .candidates
            .first()
            .map_or(len, |c| unexplained(c, len, stream)),
        Reading::Framed(f) => {
            let records: usize = f
                .records
                .iter()
                .map(|rec| unexplained(&rec.reading, rec.length, stream))
                .sum();
            // An incomplete last record waits for more input on a stream
            // prefix, once the framing has shown it holds real messages.
            let held = stream && covered(r) > 0;
            records + if held { 0 } else { f.pending.len() }
        }
    }
}

/// Top-level records with evidence against.
fn against(r: &Reading<'_>) -> usize {
    match r {
        Reading::Message(m) => usize::from(m.against() > 0),
        Reading::Framed(f) => f.records.iter().map(|rec| against(&rec.reading)).sum(),
        Reading::Ambiguous(a) => a.candidates.first().map_or(0, against),
        _ => 0,
    }
}

const fn row(framing: &Framing) -> u8 {
    match framing {
        Framing::Single => 0,
        Framing::BackToBack => 1,
        Framing::LengthPrefix(_) => 2,
        Framing::Sofh { .. } => 3,
        Framing::AeronFrame => 4,
        Framing::SkipThen { .. } => 5,
        Framing::Scan => 6,
    }
}

/// Every framing a `skip-then` may wrap, and the base rows, in table order.
fn base_framings() -> Vec<Framing> {
    let mut all = vec![Framing::Single, Framing::BackToBack];
    for width in [PrefixWidth::Two, PrefixWidth::Four] {
        for byte_order in [ByteOrder::LittleEndian, ByteOrder::BigEndian] {
            for includes_prefix in [false, true] {
                all.push(Framing::LengthPrefix(LengthPrefix {
                    width,
                    byte_order,
                    includes_prefix,
                }));
            }
        }
    }
    all.push(Framing::Sofh {
        byte_order: ByteOrder::BigEndian,
    });
    all.push(Framing::Sofh {
        byte_order: ByteOrder::LittleEndian,
    });
    all.push(Framing::AeronFrame);
    all
}

impl Detector<'_> {
    /// Choose the framing that explains `bytes` best and read them with it.
    /// Returns the reading and the winning framing (`None` on a tie).
    pub fn detect<'b>(&mut self, bytes: &'b [u8]) -> (Reading<'b>, Option<Framing>) {
        let mut best: Vec<(Score, Framing, Reading<'b>)> = Vec::new();
        let mut structural = false;
        let consider = |this: &mut Self,
                        framing: Framing,
                        best: &mut Vec<(Score, Framing, Reading<'b>)>,
                        structural: &mut bool| {
            let Some(reading) = this.apply(&framing, bytes) else {
                return;
            };
            *structural |= this.structural(&framing, &reading);
            let score = Score {
                covered: Reverse(covered(&reading)),
                unexplained: unexplained(&reading, bytes.len(), this.stream),
                against: against(&reading),
                row: row(&framing),
            };
            match best.first().map(|(s, _, _)| score.cmp(s)) {
                None | Some(std::cmp::Ordering::Less) => {
                    best.clear();
                    best.push((score, framing, reading));
                }
                Some(std::cmp::Ordering::Equal) => best.push((score, framing, reading)),
                Some(std::cmp::Ordering::Greater) => {}
            }
        };
        for framing in base_framings() {
            consider(self, framing, &mut best, &mut structural);
        }
        // Skip-then and scan always leave bytes unexplained (the skipped
        // header, the gaps), so they can only win when the rest do too, and
        // never against a container framing whose structure holds over the
        // whole buffer: a chance `Exact` in its padding must not outrank it.
        let still_unexplained = |best: &Vec<(Score, Framing, Reading<'b>)>| {
            !structural && best.first().is_none_or(|(s, _, _)| s.unexplained > 0)
        };
        if still_unexplained(&best) {
            let mut ignored = false;
            for skip in 1..=self.limits.max_skip.min(bytes.len().saturating_sub(1)) {
                for then in base_framings() {
                    consider(
                        self,
                        Framing::SkipThen {
                            skip,
                            then: Box::new(then),
                        },
                        &mut best,
                        &mut ignored,
                    );
                }
            }
        }
        if still_unexplained(&best) {
            let mut ignored = false;
            consider(self, Framing::Scan, &mut best, &mut ignored);
        }
        if best.len() == 1
            && let Some((_, framing, reading)) = best.pop()
        {
            return (reading, Some(framing));
        }
        let shown = best.len().min(self.limits.max_candidates.max(1));
        let more = best.len() - shown;
        best.truncate(shown);
        let candidates = best.into_iter().map(|(_, _, r)| r).collect::<Vec<_>>();
        if candidates.is_empty() {
            return (self.payload(bytes, 0), Some(Framing::Single));
        }
        (Reading::Ambiguous(Ambiguous { candidates, more }), None)
    }

    /// A container framing (length prefix, SOFH, Aeron frames) whose records
    /// tile the whole buffer, with nothing left over (on a stream prefix,
    /// the held last record aside), and that holds at least one `Exact`
    /// complete message. `apply` already refuses a malformed header or chain.
    fn structural(&self, framing: &Framing, reading: &Reading<'_>) -> bool {
        let container = matches!(
            framing,
            Framing::LengthPrefix(_) | Framing::Sofh { .. } | Framing::AeronFrame
        );
        container
            && matches!(reading, Reading::Framed(f) if self.stream || f.pending.is_empty())
            && covered(reading) > 0
    }

    /// Read `bytes` with `framing`; `None` when the framing does not fit them.
    pub fn apply<'b>(&mut self, framing: &Framing, bytes: &'b [u8]) -> Option<Reading<'b>> {
        match framing {
            Framing::Single => Some(self.payload(bytes, 0)),
            Framing::BackToBack => {
                let (first, _) = self.one(bytes, 0, false);
                complete_len(&first)?;
                Some(self.sequence(bytes, 0))
            }
            Framing::LengthPrefix(p) => self.length_prefix(*p, bytes),
            Framing::Sofh { byte_order } => self.sofh(*byte_order, bytes),
            Framing::AeronFrame => self.aeron(bytes),
            Framing::SkipThen { skip, then } => self.skip_then(*skip, then, bytes),
            Framing::Scan => self.scan(bytes),
        }
    }

    /// Read each payload and wrap the records.
    fn records<'b>(
        &mut self,
        framing: Framing,
        bytes: &'b [u8],
        // (record start, payload offset, payload length)
        spans: Vec<(usize, usize, usize)>,
        pending: Cow<'b, [u8]>,
    ) -> Option<Reading<'b>> {
        if spans.is_empty() {
            return None;
        }
        let records = spans
            .into_iter()
            .map(|(start, offset, length)| Record {
                start,
                offset,
                length,
                fragments: 1,
                reading: self.payload(bytes.get(offset..offset + length).unwrap_or(&[]), 0),
            })
            .collect();
        let pending_at = bytes.len() - pending.len();
        Some(Reading::Framed(Framed {
            framing,
            records,
            pending,
            pending_at,
        }))
    }

    /// A length before each payload; the chain must land on the end, except
    /// an incomplete last record, which is held as pending.
    fn length_prefix<'b>(&mut self, p: LengthPrefix, bytes: &'b [u8]) -> Option<Reading<'b>> {
        let width = p.width.bytes();
        let prim = match p.width {
            PrefixWidth::Two => PrimitiveType::UInt16,
            PrefixWidth::Four => PrimitiveType::UInt32,
        };
        let mut spans = Vec::new();
        let mut at = 0;
        let mut pending: &[u8] = &[];
        while at < bytes.len() {
            let Some(n) = read_uint(bytes, at, prim, p.byte_order) else {
                pending = bytes.get(at..).unwrap_or(&[]);
                break;
            };
            let n = usize::try_from(n).ok()?;
            let length = if p.includes_prefix {
                n.checked_sub(width)?
            } else {
                n
            };
            // A zero-length record would let any run of zeros pass as a chain.
            if length == 0 {
                return None;
            }
            let start = at + width;
            match start.checked_add(length) {
                Some(end) if end <= bytes.len() => {
                    spans.push((at, start, length));
                    at = end;
                }
                _ => {
                    pending = bytes.get(at..).unwrap_or(&[]);
                    break;
                }
            }
        }
        self.records(
            Framing::LengthPrefix(p),
            bytes,
            spans,
            Cow::Borrowed(pending),
        )
    }

    /// FIX Simple Open Framing Header records, SBE 1.0 encoding types only.
    fn sofh<'b>(&mut self, order: ByteOrder, bytes: &'b [u8]) -> Option<Reading<'b>> {
        let mut spans = Vec::new();
        let mut at = 0;
        let mut pending: &[u8] = &[];
        while at < bytes.len() {
            let header = read_uint(bytes, at, PrimitiveType::UInt32, order).zip(read_uint(
                bytes,
                at + 4,
                PrimitiveType::UInt16,
                order,
            ));
            let Some((length, encoding)) = header else {
                pending = bytes.get(at..).unwrap_or(&[]);
                break;
            };
            if !SOFH_SBE.contains(&encoding) {
                return None;
            }
            let length = usize::try_from(length).ok()?;
            let payload = length.checked_sub(SOFH_LEN)?;
            match at.checked_add(length) {
                Some(end) if end <= bytes.len() => {
                    spans.push((at, at + SOFH_LEN, payload));
                    at = end;
                }
                _ => {
                    pending = bytes.get(at..).unwrap_or(&[]);
                    break;
                }
            }
        }
        self.records(
            Framing::Sofh { byte_order: order },
            bytes,
            spans,
            Cow::Borrowed(pending),
        )
    }

    /// Aeron data frames as in a term buffer or archive segment: padding
    /// frames skipped, fragments reassembled from their BEGIN and END flags
    /// (a fragment that does not continue the one before is dropped, as in
    /// `aeron_fragment_assembler.c`, and shown as unknown bytes).
    fn aeron<'b>(&mut self, bytes: &'b [u8]) -> Option<Reading<'b>> {
        let le = ByteOrder::LittleEndian;
        let mut records: Vec<Record<'b>> = Vec::new();
        let mut assembly: Option<Assembly> = None;
        let mut at = 0;
        let mut tail: &[u8] = &[];
        let mut data_frames = 0usize;
        while at < bytes.len() {
            let Some(length) = bytes
                .get(at..at + 4)
                .and_then(|b| <[u8; 4]>::try_from(b).ok())
                .map(i32::from_le_bytes)
            else {
                tail = bytes.get(at..).unwrap_or(&[]);
                break;
            };
            if length == 0 {
                // Not yet written: the rest must be zeros, shown as padding,
                // or held with a message still being reassembled.
                let rest = bytes.get(at..)?;
                if rest.iter().any(|&b| b != 0) {
                    return None;
                }
                if assembly.is_some() {
                    tail = rest;
                    break;
                }
                records.push(Record {
                    start: at,
                    offset: at,
                    length: rest.len(),
                    fragments: 1,
                    reading: Reading::Padding(rest.len()),
                });
                break;
            }
            if length < 0 {
                // A frame being written (its length is negated until done).
                tail = bytes.get(at..).unwrap_or(&[]);
                break;
            }
            let length = usize::try_from(length).ok()?;
            let version = read_uint(bytes, at + 4, PrimitiveType::UInt8, le)?;
            let flags = u8::try_from(read_uint(bytes, at + 5, PrimitiveType::UInt8, le)?).ok()?;
            let kind = read_uint(bytes, at + 6, PrimitiveType::UInt16, le)?;
            if length < AERON_HEADER || version != 0 || (kind != AERON_DATA && kind != AERON_PAD) {
                return None;
            }
            let Some(end) = at.checked_add(length).filter(|&e| e <= bytes.len()) else {
                // A frame (data or padding) that runs past the end.
                tail = bytes.get(at..).unwrap_or(&[]);
                break;
            };
            let aligned_end = at.checked_add(length.next_multiple_of(AERON_ALIGN))?;
            if self.stream && aligned_end > bytes.len() {
                // On a stream the frame's alignment padding is still to come:
                // held like a frame still being written.
                tail = bytes.get(at..).unwrap_or(&[]);
                break;
            }
            let next = aligned_end.min(bytes.len());
            if kind == AERON_DATA {
                data_frames += 1;
                let frame = Fragment {
                    start: at,
                    offset: at + AERON_HEADER,
                    flags,
                    term_offset: read_uint(bytes, at + 8, PrimitiveType::UInt32, le)?,
                    aligned: u64::try_from(length.next_multiple_of(AERON_ALIGN)).ok()?,
                    payload: bytes.get(at + AERON_HEADER..end)?,
                };
                self.fragment(&mut assembly, &mut records, &frame);
            } else {
                // A padding frame is skipped when its body is zeros.
                let body = bytes.get(at + AERON_HEADER..end)?;
                unhide(at, at + AERON_HEADER, body, &mut assembly, &mut records);
            }
            let align = bytes.get(end..next).unwrap_or(&[]);
            unhide(end, end, align, &mut assembly, &mut records);
            at = next;
        }
        if data_frames == 0 {
            return None;
        }
        // An open reassembly and an incomplete last frame both wait for more;
        // raw, they start at the reassembly's first frame header, or the tail.
        let mut pending_at = assembly
            .as_ref()
            .map_or(bytes.len() - tail.len(), |open| open.start);
        // Padding frames skipped before the first record belong to it (or,
        // with no record, to the pending bytes), so the spans start at 0.
        match records.first_mut() {
            Some(first) => first.start = 0,
            None => pending_at = 0,
        }
        let pending = match assembly {
            Some(mut open) => {
                open.bytes.extend_from_slice(tail);
                Cow::Owned(open.bytes)
            }
            None => Cow::Borrowed(tail),
        };
        Some(Reading::Framed(Framed {
            framing: Framing::AeronFrame,
            records,
            pending,
            pending_at,
        }))
    }

    /// One data frame: a whole message, the start of one, or the next
    /// fragment of the one being reassembled (it must start at the term
    /// offset where the previous fragment ended, else the reassembly is
    /// dropped, as `aeron_fragment_assembler.c` does).
    fn fragment<'b>(
        &mut self,
        assembly: &mut Option<Assembly>,
        records: &mut Vec<Record<'b>>,
        frame: &Fragment<'b>,
    ) {
        let begin = frame.flags & AERON_BEGIN != 0;
        let end = frame.flags & AERON_END != 0;
        let next = frame.term_offset.saturating_add(frame.aligned);
        if begin {
            drop_assembly(assembly, records);
            if end {
                records.push(Record {
                    start: frame.start,
                    offset: frame.offset,
                    length: frame.payload.len(),
                    fragments: 1,
                    reading: self.payload(frame.payload, 0),
                });
            } else {
                *assembly = Some(Assembly {
                    start: frame.start,
                    offset: frame.offset,
                    next,
                    bytes: frame.payload.to_vec(),
                    fragments: 1,
                });
            }
            return;
        }
        match assembly {
            Some(open) if open.next == frame.term_offset => {
                open.bytes.extend_from_slice(frame.payload);
                open.fragments += 1;
                open.next = next;
                if end && let Some(done) = assembly.take() {
                    let reading = self.payload(&done.bytes, 0).into_owned();
                    records.push(Record {
                        start: done.start,
                        offset: done.offset,
                        length: done.bytes.len(),
                        fragments: done.fragments,
                        reading,
                    });
                }
            }
            _ => {
                drop_assembly(assembly, records);
                records.push(Record {
                    start: frame.start,
                    offset: frame.offset,
                    length: frame.payload.len(),
                    fragments: 1,
                    reading: Reading::Unknown(crate::reading::Unknown {
                        bytes: Cow::Borrowed(frame.payload),
                        limit: None,
                    }),
                });
            }
        }
    }

    /// A leading header of `skip` bytes, then a framing that covers the rest
    /// exactly: real messages and no unexplained or pending bytes.
    fn skip_then<'b>(
        &mut self,
        skip: usize,
        then: &Framing,
        bytes: &'b [u8],
    ) -> Option<Reading<'b>> {
        let rest = bytes.get(skip..)?;
        // Covering the rest exactly needs an `Exact` message at its start;
        // the header peek rules most skips out with no detection at all.
        if matches!(then, Framing::Single | Framing::BackToBack) && self.exact_at(rest).is_none() {
            return None;
        }
        let inner = self.apply(then, rest)?;
        // On a stream prefix the rest's last record may be pending, as in
        // any framing; otherwise the rest must be covered exactly.
        if covered(&inner) == 0 || unexplained(&inner, rest.len(), self.stream) > 0 {
            return None;
        }
        let mut records = vec![Record {
            start: 0,
            offset: 0,
            length: skip,
            fragments: 1,
            reading: plain(bytes.get(..skip)?),
        }];
        let mut pending = Cow::Borrowed(&[][..]);
        let mut pending_at = bytes.len();
        match inner {
            Reading::Framed(f) => {
                records.extend(f.records.into_iter().map(|mut r| {
                    r.start += skip;
                    r.offset += skip;
                    r
                }));
                pending = f.pending;
                pending_at = f.pending_at + skip;
            }
            reading => records.push(Record {
                start: skip,
                offset: skip,
                length: rest.len(),
                fragments: 1,
                reading,
            }),
        }
        Some(Reading::Framed(Framed {
            framing: Framing::SkipThen {
                skip,
                then: Box::new(then.clone()),
            },
            records,
            pending,
            pending_at,
        }))
    }

    /// Slide to each offset where an `Exact`, complete message starts; the
    /// gaps are shown as text, padding or unknown bytes.
    fn scan<'b>(&mut self, bytes: &'b [u8]) -> Option<Reading<'b>> {
        let mut records = Vec::new();
        let mut gap = 0;
        let mut at = 0;
        let mut found = false;
        let mut stopped = false;
        while at < bytes.len() {
            if self.spent() {
                // No walk is left to look further: what remains is unknown,
                // marked with the limit, never shown as a plain gap.
                self.hit(crate::reading::Limit::Work);
                stopped = true;
                break;
            }
            let rest = bytes.get(at..).unwrap_or(&[]);
            match self.exact_at(rest) {
                Some(mut m) => {
                    if gap < at {
                        records.push(Record {
                            start: gap,
                            offset: gap,
                            length: at - gap,
                            fragments: 1,
                            reading: plain(bytes.get(gap..at).unwrap_or(&[])),
                        });
                    }
                    let length = m.consumed;
                    m.evidence.push(evidence(EvidenceKind::EndsExactly));
                    records.push(Record {
                        start: at,
                        offset: at,
                        length,
                        fragments: 1,
                        reading: Reading::Message(Box::new(m)),
                    });
                    found = true;
                    at += length;
                    gap = at;
                }
                None => at += 1,
            }
        }
        if !found {
            return None;
        }
        if gap < bytes.len() {
            let rest = bytes.get(gap..).unwrap_or(&[]);
            records.push(Record {
                start: gap,
                offset: gap,
                length: rest.len(),
                fragments: 1,
                reading: if stopped {
                    Reading::Unknown(crate::reading::Unknown {
                        bytes: Cow::Borrowed(rest),
                        limit: Some(crate::reading::Limit::Work),
                    })
                } else {
                    plain(rest)
                },
            });
        }
        Some(Reading::Framed(Framed {
            framing: Framing::Scan,
            records,
            pending: Cow::Borrowed(&[]),
            pending_at: bytes.len(),
        }))
    }

    /// An `Exact`, complete message starting at the first byte, if any. The
    /// header is peeked first, so most offsets cost no walk.
    fn exact_at<'b>(&mut self, bytes: &'b [u8]) -> Option<crate::reading::Message<'b>> {
        let catalogue = self.catalogue;
        for (s, schema) in catalogue.schemas.iter().enumerate() {
            let Some(header) = peek_header(&schema.header, schema.byte_order, bytes) else {
                continue;
            };
            if header.schema_id != u64::from(schema.schema.id) {
                continue;
            }
            let Ok(template) = u16::try_from(header.template_id) else {
                continue;
            };
            for &(fs, m) in catalogue.by_template.get(&template).into_iter().flatten() {
                if fs != s || !self.spend() {
                    continue;
                }
                if let Some(msg) =
                    self.walk(bytes, fs, m, Start::Header(header, MatchClass::Exact), 0)
                    && msg.truncated.is_none()
                    && msg.consumed > 0
                {
                    return Some(msg);
                }
            }
        }
        None
    }
}
