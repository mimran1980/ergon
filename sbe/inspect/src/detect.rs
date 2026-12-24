//! Detection over one payload (spec 6.3 to 6.5): header-based candidates,
//! text, padding, inferred bodies, ranking, and the retry of trailing bytes.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::{cell::Cell, rc::Rc};

use crate::catalogue::Catalogue;
use crate::reading::{
    Ambiguous, Evidence, EvidenceKind, Framed, Framing, Limit, Limits, MatchClass, Message,
    Reading, Record, Stop, Unknown,
};
use crate::walk::{Start, peek_header};

/// Text checks of this many bytes cost one unit of the work budget (the
/// first such span is free), so checking many long remainders is bounded.
const TEXT_UNIT: usize = 64 << 10;

/// One `inspect` call's state: the catalogue, the limits and the work done.
#[derive(Debug)]
pub struct Detector<'c> {
    pub catalogue: &'c Catalogue,
    pub limits: Limits,
    pub walks: u64,
    pub limits_hit: Vec<Limit>,
    /// Group entries walked so far in this call.
    pub entries: u64,
    pub allocation_room: Option<Rc<Cell<usize>>>,
    /// Pending bytes do not count against a framing (a stream prefix).
    pub stream: bool,
    /// The budget refused work while the current payload's candidates were
    /// being read: its ranking would rest on a subset.
    starved: bool,
}

/// Ranking key (spec 6.3); smaller is better.
type Rank = (MatchClass, bool, Reverse<usize>, usize, u8);

fn rank(m: &Message<'_>) -> Rank {
    let schema = u64::from(m.schema.version);
    let distance = match m.header {
        Some(h) if h.version < schema => 1,
        Some(h) if h.version > schema => 2,
        _ => 0,
    };
    (
        m.class,
        m.truncated.is_some(),
        Reverse(m.consumed),
        m.against(),
        distance,
    )
}

/// Valid UTF-8 whose characters are printable, tab, newline or carriage return.
pub fn as_text(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    text.chars()
        .all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'))
        .then_some(text)
}

/// True when `bytes` hold an ASCII control byte other than tab, newline or
/// carriage return: not text, decided without UTF-8 validation.
fn has_control(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .any(|&b| (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')) || b == 0x7f)
}

/// Give every truncated message in `reading` the bytes after its cut, as
/// unknown bytes, so nothing is dropped. `rest` is what the reading was read
/// from.
fn keep_cut<'b>(reading: &mut Reading<'b>, rest: &'b [u8]) {
    let mark = |m: &mut Message<'b>| {
        if let Some(t) = m.truncated
            && let Some(after) = rest.get(m.consumed..).filter(|a| !a.is_empty())
        {
            m.trailing = Some(Box::new(Reading::Unknown(Unknown {
                bytes: Cow::Borrowed(after),
                limit: match t.cause {
                    Stop::Limit(limit) => Some(limit),
                    Stop::Rule(_) => None,
                },
            })));
        }
    };
    match reading {
        Reading::Message(m) => mark(m),
        Reading::Ambiguous(a) => {
            for c in &mut a.candidates {
                if let Reading::Message(m) = c {
                    mark(m);
                }
            }
        }
        _ => {}
    }
}

/// Bytes with no message: text, zero padding, or unknown.
pub fn plain(bytes: &[u8]) -> Reading<'_> {
    if !bytes.is_empty() && bytes.iter().all(|&b| b == 0) {
        Reading::Padding(bytes.len())
    } else if let Some(text) = as_text(bytes).filter(|t| !t.is_empty()) {
        Reading::Text(Cow::Borrowed(text))
    } else {
        Reading::Unknown(Unknown {
            bytes: Cow::Borrowed(bytes),
            limit: None,
        })
    }
}

impl<'c> Detector<'c> {
    pub const fn new(catalogue: &'c Catalogue, limits: Limits) -> Self {
        Self {
            catalogue,
            limits,
            walks: 0,
            limits_hit: Vec::new(),
            entries: 0,
            allocation_room: None,
            stream: false,
            starved: false,
        }
    }

    /// True once the work budget is spent.
    pub const fn spent(&self) -> bool {
        self.walks >= self.limits.max_walks
    }

    /// Text, as [`as_text`]; a long check is charged to the budget.
    fn text<'b>(&mut self, bytes: &'b [u8]) -> Option<&'b str> {
        if has_control(bytes.get(..TEXT_UNIT).unwrap_or(bytes)) {
            return None;
        }
        for _ in 0..bytes.len() / TEXT_UNIT {
            if !self.spend() {
                return None;
            }
        }
        as_text(bytes)
    }

    pub fn hit(&mut self, limit: Limit) {
        if !self.limits_hit.contains(&limit) {
            self.limits_hit.push(limit);
        }
    }

    /// Take one walk from the budget; `false` once it is spent.
    pub fn spend(&mut self) -> bool {
        if self.spent() {
            self.hit(Limit::Work);
            self.starved = true;
            false
        } else {
            self.walks += 1;
            true
        }
    }

    /// Read one payload (a whole buffer, a record or var data): the best
    /// reading of its start, then the bytes after a message read again.
    pub fn payload<'b>(&mut self, bytes: &'b [u8], depth: usize) -> Reading<'b> {
        let (mut reading, consumed) = self.one(bytes, depth, true);
        keep_cut(&mut reading, bytes);
        if complete_len(&reading).is_some() {
            let left = bytes.len().saturating_sub(consumed);
            let trailing = (left > 0).then(|| {
                let rest = bytes.get(consumed..).unwrap_or(&[]);
                self.sequence(rest, depth)
            });
            let ends = if left == 0 {
                EvidenceKind::EndsExactly
            } else {
                EvidenceKind::BytesLeftOver { count: left }
            };
            let finish = |m: &mut Message<'b>| {
                m.evidence.push(evidence(ends.clone()));
                m.trailing = trailing.clone().map(Box::new);
            };
            match &mut reading {
                Reading::Message(m) => finish(m),
                Reading::Ambiguous(a) => {
                    for c in &mut a.candidates {
                        if let Reading::Message(m) = c {
                            finish(m);
                        }
                    }
                }
                _ => {}
            }
        }
        reading
    }

    /// The bytes as records one after another: messages with headers, then
    /// whatever is left as one plain reading. One record is returned bare.
    pub fn sequence<'b>(&mut self, bytes: &'b [u8], depth: usize) -> Reading<'b> {
        let mut records = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            let rest = bytes.get(at..).unwrap_or(&[]);
            let (mut reading, consumed) = self.one(rest, depth, false);
            let length = complete_len(&reading).map_or(rest.len(), |_| consumed);
            keep_cut(&mut reading, rest);
            if let Reading::Message(m) = &mut reading
                && m.truncated.is_none()
            {
                m.evidence.push(evidence(EvidenceKind::EndsExactly));
            }
            records.push(Record {
                start: at,
                offset: at,
                length,
                fragments: 1,
                reading,
            });
            at += length;
        }
        if records.len() == 1
            && let Some(record) = records.pop()
        {
            return record.reading;
        }
        Reading::Framed(Framed {
            framing: Framing::BackToBack,
            records,
            pending: Cow::Borrowed(&[]),
            pending_at: bytes.len(),
        })
    }

    /// The best reading of the start of `bytes`, and the bytes it explains
    /// (all of them unless it is a message).
    pub fn one<'b>(
        &mut self,
        bytes: &'b [u8],
        depth: usize,
        inferred: bool,
    ) -> (Reading<'b>, usize) {
        if bytes.is_empty() || bytes.iter().all(|&b| b == 0) {
            return (plain(bytes), bytes.len());
        }
        // Nested payloads (var data read again) keep their own flag.
        let outer = std::mem::replace(&mut self.starved, false);
        let mut candidates = self.header_candidates(bytes, depth);
        let exact_complete = candidates
            .iter()
            .any(|m| m.class == MatchClass::Exact && m.truncated.is_none());
        let text = if exact_complete {
            None
        } else {
            self.text(bytes)
        };
        if let Some(text) = text {
            self.starved = outer;
            return (Reading::Text(Cow::Borrowed(text)), bytes.len());
        }
        let any_complete = candidates.iter().any(|m| m.truncated.is_none());
        if !any_complete && inferred {
            candidates.extend(self.inferred(bytes, depth));
        }
        let starved = std::mem::replace(&mut self.starved, outer);
        // A ranking over the candidates the budget allowed could be a
        // confident wrong answer: show the bytes as unknown instead.
        if starved {
            let reading = Reading::Unknown(Unknown {
                bytes: Cow::Borrowed(bytes),
                limit: Some(Limit::Work),
            });
            return (reading, bytes.len());
        }
        candidates.sort_by_key(rank);
        let Some((best, consumed)) = candidates.first().map(|m| (rank(m), m.consumed)) else {
            return (plain(bytes), bytes.len());
        };
        let tied = candidates.iter().take_while(|m| rank(m) == best).count();
        candidates.truncate(tied);
        if tied == 1
            && let Some(m) = candidates.pop()
        {
            return (Reading::Message(Box::new(m)), consumed);
        }
        let shown = tied.min(self.limits.max_candidates.max(1));
        let more = tied - shown;
        candidates.truncate(shown);
        let reading = Reading::Ambiguous(Ambiguous {
            candidates: candidates
                .into_iter()
                .map(|m| Reading::Message(Box::new(m)))
                .collect(),
            more,
        });
        (reading, consumed)
    }

    /// Candidates from each schema's own header layout: `Exact` when the
    /// header's ids are both found, `TemplateOnly` when only the template is.
    fn header_candidates<'b>(&mut self, bytes: &'b [u8], depth: usize) -> Vec<Message<'b>> {
        let catalogue = self.catalogue;
        let mut out = Vec::new();
        for (s, schema) in catalogue.schemas.iter().enumerate() {
            let Some(header) = peek_header(&schema.header, schema.byte_order, bytes) else {
                continue;
            };
            let Ok(template) = u16::try_from(header.template_id) else {
                continue;
            };
            let Some(found) = catalogue.by_template.get(&template) else {
                continue;
            };
            let class = if header.schema_id == u64::from(schema.schema.id) {
                MatchClass::Exact
            } else {
                MatchClass::TemplateOnly
            };
            for &(fs, m) in found.iter().filter(|(fs, _)| *fs == s) {
                if !self.spend() {
                    return out;
                }
                if let Some(msg) = self.walk(bytes, fs, m, Start::Header(header, class), depth) {
                    out.push(msg);
                }
            }
        }
        out
    }

    /// Every message of every schema read as a bare body; kept only when it
    /// consumes the bytes exactly with no evidence against (spec 6.3).
    fn inferred<'b>(&mut self, bytes: &'b [u8], depth: usize) -> Vec<Message<'b>> {
        let catalogue = self.catalogue;
        let mut out = Vec::new();
        for (s, schema) in catalogue.schemas.iter().enumerate() {
            for (m, plan) in schema.messages.iter().enumerate() {
                let fixed_only = plan.body.groups.is_empty() && plan.body.data.is_empty();
                // A body shorter than its block, or a fixed-only body of the
                // wrong length, cannot consume the bytes exactly: no walk.
                if bytes.len() < plan.block_length
                    || (fixed_only && bytes.len() != plan.block_length)
                {
                    continue;
                }
                if !self.spend() {
                    return out;
                }
                if let Some(msg) = self.walk(bytes, s, m, Start::Inferred, depth)
                    && msg.truncated.is_none()
                    && msg.consumed == bytes.len()
                    && msg.against() == 0
                {
                    out.push(msg);
                }
            }
        }
        out
    }
}

/// The length of a complete, non-empty message reading (or a tie of them).
pub fn complete_len(reading: &Reading<'_>) -> Option<usize> {
    match reading {
        Reading::Message(m) if m.truncated.is_none() && m.consumed > 0 => Some(m.consumed),
        Reading::Ambiguous(a) => a.candidates.first().and_then(complete_len),
        _ => None,
    }
}

pub const fn evidence(kind: EvidenceKind) -> Evidence {
    Evidence {
        at: String::new(),
        kind,
    }
}
