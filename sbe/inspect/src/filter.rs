//! The `sbe-inspect` pipe filter (spec 7): decoded output where the input is
//! recognised, the input unchanged where it is not.
//!
//! **Recognised** means an `Exact`, complete message (or a run of them) that
//! explains every byte of its record, or a reading tied between such
//! messages; zero padding counts too where the framing explains it: between
//! recognised records, or as the unwritten tail of an Aeron term after one.
//! Everything else, including `TemplateOnly` and `Inferred` guesses,
//! text and unknown bytes, is written byte for byte when the output is not a
//! terminal, and shown with control characters escaped when it is.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::ops::Range;

use crate::catalogue::Catalogue;
use crate::detect::{as_text, plain};
use crate::framing::AERON_HEADER;
use crate::inspector::Inspector;
use crate::reading::{
    EvidenceKind, Framed, Framing, LengthPrefix, Limits, MatchClass, Message, PrefixWidth, Reading,
    Record, Value,
};
use crate::render::one_line;

/// How a recognised message is printed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Indented, one field per line ([`crate::Reading::pretty`]).
    Pretty,
    /// One line per message ([`crate::Reading::compact`]).
    Compact,
    /// One JSON object per message ([`crate::Reading::json`]).
    Json,
}

/// How the input is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// `Lines` when the first line (within 4 KiB; the whole input when it ends
    /// before a newline) is text holding a character that is not white space,
    /// else `Bin`.
    Auto,
    /// Raw bytes; the framing is detected (or fixed by [`Options::framing`]).
    Bin,
    /// Text lines; hex and base64 runs that decode are replaced in place.
    Lines,
}

/// What the filter does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// How recognised messages are printed. In `Lines` mode a decoded run
    /// stays on its line: `Pretty` is printed as `Compact`, and `Json` as one
    /// line.
    pub format: Format,
    /// How the input is read.
    pub input: Input,
    /// A fixed framing for `Bin` input and for each decoded run; `None`
    /// detects it.
    pub framing: Option<Framing>,
    /// The output is a terminal: unrecognised input is shown as text or hex
    /// with control characters escaped, never written raw.
    pub terminal: bool,
    /// Most bytes held while waiting for a record to complete (at most
    /// [`Limits::max_input`]), and the longest line read in `Lines` mode;
    /// past it, what is held is written out as it stands.
    pub max_buffer: usize,
}

impl Default for Options {
    /// Compact output, input detected, framing detected, not a terminal,
    /// [`DEFAULT_MAX_BUFFER`] bytes held at most.
    fn default() -> Self {
        Self {
            format: Format::Compact,
            input: Input::Auto,
            framing: None,
            terminal: false,
            max_buffer: DEFAULT_MAX_BUFFER,
        }
    }
}

/// The default of [`Options::max_buffer`]: 4 MiB.
pub const DEFAULT_MAX_BUFFER: usize = 4 << 20;

/// What a run did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The input mode used (`Bin` or `Lines`, never `Auto`).
    pub input: Input,
    /// Input not recognised: bytes in `Bin` mode, lines with nothing decoded
    /// in `Lines` mode.
    pub unrecognised: u64,
    /// Those of them that are messages of a loaded schema.
    pub undescribed: Undescribed,
    /// Nothing was decoded and a line reads as a hex dump (`Lines` mode).
    pub hex_dump: bool,
}

/// An `xxd` row: eight hex digits of offset, `: `, groups of whole bytes one
/// space apart, then two spaces and the ASCII column. With `-g 0` or `-g 8`
/// its groups would decode.
fn is_xxd_row(line: &[u8]) -> bool {
    line.split_first_chunk::<10>().is_some_and(|(head, rest)| {
        head.iter().take(8).all(u8::is_ascii_hexdigit)
            && head.ends_with(b": ")
            && rest.windows(2).position(|w| w == b"  ").is_some_and(|end| {
                rest.get(..end)
                    .unwrap_or(&[])
                    .split(|&b| b == b' ')
                    .all(|g| {
                        !g.is_empty()
                            && g.len().is_multiple_of(2)
                            && g.iter().all(u8::is_ascii_hexdigit)
                    })
            })
    })
}

/// A line of `xxd`, `hexdump` or spaced hex: eight groups of two or four hex
/// digits in a row.
fn is_dump_line(line: &[u8]) -> bool {
    let mut run = 0;
    line.split(u8::is_ascii_whitespace)
        .filter(|w| !w.is_empty())
        .any(|w| {
            let group = matches!(w.len(), 2 | 4) && w.iter().all(u8::is_ascii_hexdigit);
            run = if group { run + 1 } else { 0 };
            run == 8
        })
}

/// Messages read to their end but written as they came, because they hold
/// bytes their schema does not describe: most often a newer writer's fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Undescribed {
    /// How many.
    pub messages: u64,
    /// The highest version one of them had on the wire.
    pub wire_version: u64,
}

impl Undescribed {
    /// Count what `r`, which is written unchanged, holds of them.
    fn add(&mut self, r: &Reading<'_>) {
        match r {
            Reading::Message(m)
                if m.class == MatchClass::Exact && m.truncated.is_none() && skips_bytes(m) =>
            {
                self.messages += 1;
                self.wire_version = self.wire_version.max(m.acting_version);
            }
            Reading::Framed(f) => f.records.iter().for_each(|rec| self.add(&rec.reading)),
            Reading::Ambiguous(a) => a.candidates.iter().take(1).for_each(|c| self.add(c)),
            _ => {}
        }
    }
}

/// Bytes `Auto` reads, at most, to choose between `Bin` and `Lines`.
const SNIFF: usize = 4096;
/// Bytes asked of the input per read.
const READ: usize = 64 << 10;
/// A held buffer below this is inspected again on every read; above it,
/// only once it has doubled, so held noise costs linear work.
const RECHECK: usize = 64 << 10;
/// Smallest decoded run tried in `Lines` mode: one 8-byte message header.
const MIN_RUN: usize = 8;

/// Filter `input` into `output`, flushing after each record or line.
///
/// # Errors
///
/// An I/O error from reading `input` or writing `output`.
pub fn run<R: Read, W: Write>(
    catalogue: &Catalogue,
    options: &Options,
    mut input: R,
    mut output: W,
) -> io::Result<Outcome> {
    let mut first = Vec::new();
    let mode = match options.input {
        Input::Auto => sniff(&mut input, &mut first)?,
        mode => mode,
    };
    if mode == Input::Lines {
        let reader = BufReader::new(first.as_slice().chain(input));
        return lines(catalogue, options, reader, &mut output);
    }
    binary(catalogue, options, first, &mut input, &mut output)
}

/// One read, retried when interrupted.
fn read_some<R: Read>(input: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match input.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// Text, allowing a character cut off at the end.
fn looks_like_text(bytes: &[u8]) -> bool {
    let valid = match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return false,
    };
    bytes.get(..valid).and_then(as_text).is_some()
}

/// A first line that makes the input log lines: text with at least one
/// character that is not white space, so binary input whose first byte is
/// 0x0A (a length or frame size of 10, 266, ...) is not one.
fn is_log_line(line: &[u8]) -> bool {
    looks_like_text(line)
        && line
            .utf8_chunks()
            .any(|c| c.valid().chars().any(|ch| !ch.is_whitespace()))
}

/// `Lines` when the input's first line, within its first [`SNIFF`] bytes, is
/// a log line ([`is_log_line`]) ending in a newline or at the end of the
/// input; else `Bin`. Decided on that line alone, so how the input arrives in
/// reads cannot change it.
fn sniff<R: Read>(input: &mut R, first: &mut Vec<u8>) -> io::Result<Input> {
    let mut chunk = [0u8; SNIFF];
    while first.len() < SNIFF {
        if let Some(newline) = first.iter().position(|&b| b == b'\n') {
            let line = first.get(..=newline).unwrap_or(&[]);
            return Ok(if is_log_line(line) {
                Input::Lines
            } else {
                Input::Bin
            });
        }
        if !looks_like_text(first) {
            return Ok(Input::Bin);
        }
        let room = chunk.get_mut(..SNIFF - first.len()).unwrap_or(&mut []);
        let n = read_some(input, room)?;
        if n == 0 {
            return Ok(if is_log_line(first) {
                Input::Lines
            } else {
                Input::Bin
            });
        }
        first.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
    }
    // 4 KiB of text and no newline yet: decide on the bytes up to the limit.
    let newline = first.iter().take(SNIFF).position(|&b| b == b'\n');
    Ok(match newline {
        Some(n) if is_log_line(first.get(..=n).unwrap_or(&[])) => Input::Lines,
        _ => Input::Bin,
    })
}

fn inspector<'c>(catalogue: &'c Catalogue, framing: Option<&Framing>) -> Inspector<'c> {
    let inspector = Inspector::new(catalogue);
    match framing {
        Some(framing) => inspector.with_framing(framing.clone()),
        None => inspector,
    }
}

/// `Bin` mode: read, inspect what is held, write the regions that are
/// settled, keep the rest for more input.
fn binary<R: Read, W: Write>(
    catalogue: &Catalogue,
    options: &Options,
    mut held: Vec<u8>,
    input: &mut R,
    out: &mut W,
) -> io::Result<Outcome> {
    let max = options.max_buffer.clamp(1, Limits::default().max_input);
    let mut framing = options.framing.clone();
    let mut inspect = inspector(catalogue, framing.as_ref());
    let mut chunk = vec![0u8; READ];
    let mut unrecognised = 0u64;
    let mut undescribed = Undescribed::default();
    let mut eof = false;
    let mut wait_for = 0usize;
    let mut before = Before::default();
    loop {
        let flush = eof || held.len() >= max;
        if !held.is_empty() && (flush || held.len() >= wait_for) {
            inspect = inspect.with_stream_prefix(!flush);
            let reading = inspect.inspect(&held);
            let skipped = matches!(&reading, Reading::Framed(f) if matches!(f.framing, Framing::SkipThen { .. }));
            let Emitted {
                done,
                bad,
                last,
                seen,
            } = emit(&reading, &held, (flush, before, undescribed), options, out)?;
            drop(reading);
            undescribed = seen;
            before = last;
            unrecognised += u64::try_from(bad).unwrap_or(u64::MAX);
            if flush && done < held.len() {
                // Never reached (the regions cover every byte); a byte is
                // never dropped even so.
                let rest = held.get(done..).unwrap_or(&[]);
                unrecognised += u64::try_from(rest.len()).unwrap_or(u64::MAX);
                out.write_all(rest)?;
                held.clear();
            }
            out.flush()?;
            if done == 0 {
                wait_for = if held.len() < RECHECK {
                    0
                } else {
                    held.len() * 2
                };
            } else {
                held.drain(..done.min(held.len()));
                wait_for = 0;
                if skipped {
                    // The leading header is behind us: what follows is the
                    // framing after it, not another header.
                    if let Some(Framing::SkipThen { then, .. }) = framing {
                        framing = Some(*then);
                    }
                    inspect = inspector(catalogue, framing.as_ref());
                }
            }
        }
        if eof {
            return Ok(Outcome {
                input: Input::Bin,
                unrecognised,
                undescribed,
                hex_dump: false,
            });
        }
        if held.len() < max {
            let room = (max - held.len()).min(READ);
            let n = read_some(input, chunk.get_mut(..room).unwrap_or(&mut []))?;
            eof = n == 0;
            held.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
        }
    }
}

/// Framings whose own structure gives every record boundary, so a record
/// after an unrecognised one is settled; `scan`, `back-to-back` and `single`
/// cut by content, which more input can change.
fn delimits(framing: &Framing) -> bool {
    match framing {
        Framing::LengthPrefix(_) | Framing::Sofh { .. } | Framing::AeronFrame => true,
        Framing::SkipThen { then, .. } => delimits(then),
        Framing::Single | Framing::BackToBack | Framing::Scan => false,
    }
}

/// Framings whose zeros after the last record are part of the format: an
/// Aeron term's unwritten tail.
fn explains_tail(framing: &Framing) -> bool {
    match framing {
        Framing::AeronFrame => true,
        Framing::SkipThen { then, .. } => explains_tail(then),
        _ => false,
    }
}

/// The last region written, which decides whether zeros that start the next
/// reading are padding.
#[derive(Clone, Copy, Debug, Default)]
struct Before {
    recognised: bool,
    /// Recognised, and in Aeron frames: zeros right after it are the term's
    /// unwritten tail.
    tail: bool,
}

/// A raw byte range of the input and how it reads.
struct Region<'r, 'a> {
    span: Range<usize>,
    /// `None` for pending bytes, which have no reading of their own.
    reading: Option<&'r Reading<'a>>,
    recognised: bool,
    /// What it leaves for the next region ([`Before::tail`]).
    tail: bool,
    /// Where the Aeron data frame header of a decoded record starts.
    frame: Option<usize>,
}

/// Whether the records of `framing` are Aeron data frames.
fn aeron_frames(framing: &Framing) -> bool {
    match framing {
        Framing::AeronFrame => true,
        Framing::SkipThen { then, .. } => aeron_frames(then),
        _ => false,
    }
}

/// The `json` member naming an Aeron data frame's ids, from its header
/// (`aeron_udp_protocol.h`: term offset at byte 8, then the session, stream
/// and term ids, little-endian).
fn frame_member(header: &[u8]) -> Option<String> {
    let at = |n: usize| {
        let bytes = header.get(n..n + 4)?.try_into().ok()?;
        Some(i32::from_le_bytes(bytes))
    };
    Some(format!(
        r#""frame":{{"session_id":{},"stream_id":{},"term_id":{},"term_offset":{}}}"#,
        at(12)?,
        at(16)?,
        at(20)?,
        at(8)?
    ))
}

/// `json`, an object, with the ids of the Aeron frame `header` first.
fn with_frame(json: &str, header: &[u8]) -> String {
    match (frame_member(header), json.strip_prefix('{')) {
        (Some(member), Some(rest)) => format!("{{{member},{rest}"),
        _ => json.to_owned(),
    }
}

/// Where the Aeron data frame header of `record` starts, in a framing of such
/// frames. Only a decoded record is sure to start at a frame's payload.
fn frame_start(framing: &Framing, record: &Record<'_>) -> Option<usize> {
    record.offset.checked_sub(AERON_HEADER).filter(|_| {
        aeron_frames(framing)
            && matches!(record.reading, Reading::Message(_) | Reading::Ambiguous(_))
    })
}

/// Which records of `f` are recognised: messages by [`recognised`], zero
/// padding only where the framing explains it, between recognised records or
/// as the tail of Aeron frames after one. `before` is whether what came just
/// before the first record was recognised.
fn known(f: &Framed<'_>, before: bool) -> Vec<bool> {
    let messages: Vec<bool> = f
        .records
        .iter()
        .map(|r| recognised(&r.reading, r.length))
        .collect();
    let tail = explains_tail(&f.framing);
    f.records
        .iter()
        .zip(&messages)
        .enumerate()
        .map(|(i, (record, &message))| {
            message
                || (matches!(record.reading, Reading::Padding(_))
                    && i.checked_sub(1)
                        .map_or(before, |p| messages.get(p) == Some(&true))
                    && messages.get(i + 1).copied().unwrap_or(tail))
        })
        .collect()
}

/// Recognised (module doc): an `Exact`, complete message explaining all
/// `len` bytes (any trailing bytes recognised too) whose decoded text holds
/// every byte it read, a tie between such readings, or a framing with nothing
/// pending whose records are recognised ([`known`]).
fn recognised(r: &Reading<'_>, len: usize) -> bool {
    match r {
        Reading::Message(m) => {
            m.class == MatchClass::Exact
                && m.truncated.is_none()
                && !skips_bytes(m)
                && m.trailing.as_ref().map_or(m.consumed == len, |t| {
                    recognised(t, len.saturating_sub(m.consumed))
                })
        }
        Reading::Ambiguous(a) => {
            !a.candidates.is_empty() && a.candidates.iter().all(|c| recognised(c, len))
        }
        Reading::Framed(f) => {
            f.pending.is_empty() && !f.records.is_empty() && known(f, false).iter().all(|&k| k)
        }
        Reading::Text(_) | Reading::Padding(_) | Reading::Unknown(_) => false,
    }
}

/// The walk stepped over bytes the decoded text does not show: a newer
/// writer's extra root or entry bytes, or a longer block length, in this
/// message or in one decoded inside its var data. Replacing it would lose
/// them, so it is passed through instead.
fn skips_bytes(m: &Message<'_>) -> bool {
    m.evidence.iter().any(|e| {
        matches!(
            e.kind,
            EvidenceKind::NewerBytesSkipped { .. } | EvidenceKind::BlockLengthDiffers { .. }
        )
    }) || m.fields.iter().any(|f| value_skips(&f.value))
        || m.trailing.as_deref().is_some_and(reading_skips)
}

fn value_skips(v: &Value<'_>) -> bool {
    match v {
        Value::Data(d) => d.nested.as_deref().is_some_and(reading_skips),
        Value::Group(g) => g.entries.iter().flatten().any(|f| value_skips(&f.value)),
        Value::Composite(fields) => fields.iter().any(|f| value_skips(&f.value)),
        _ => false,
    }
}

fn reading_skips(r: &Reading<'_>) -> bool {
    match r {
        Reading::Message(m) => skips_bytes(m),
        Reading::Framed(f) => f.records.iter().any(|rec| reading_skips(&rec.reading)),
        Reading::Ambiguous(a) => a.candidates.iter().any(reading_skips),
        Reading::Text(_) | Reading::Padding(_) | Reading::Unknown(_) => false,
    }
}

/// The records' starts and `pending_at` cut `0..len` into contiguous spans.
fn tiles(f: &Framed<'_>, len: usize) -> bool {
    let mut at = 0;
    for (i, record) in f.records.iter().enumerate() {
        if (i == 0 && record.start != 0) || record.start < at {
            return false;
        }
        at = record.start;
    }
    at <= f.pending_at && f.pending_at <= len && (!f.records.is_empty() || f.pending_at == 0)
}

/// The framed reading whose records [`regions`] splits: a `Framed` reading,
/// or an `Ambiguous` one whose candidates are all framed with the same raw
/// spans, padding and recognised records (zeros then a message read both as
/// a skipped header and as a `scan` gap), taken as its first candidate.
fn framed<'r, 'a>(reading: &'r Reading<'a>, before: bool) -> Option<&'r Framed<'a>> {
    let shape = |r: &Reading<'_>| match r {
        Reading::Framed(f) => Some((
            f.records
                .iter()
                .map(|x| (x.start, matches!(x.reading, Reading::Padding(_))))
                .collect::<Vec<_>>(),
            known(f, before),
            f.pending_at,
        )),
        _ => None,
    };
    match reading {
        Reading::Framed(f) => Some(f),
        Reading::Ambiguous(a) if a.more == 0 => {
            let (first, rest) = a.candidates.split_first()?;
            let want = shape(first)?;
            let Reading::Framed(f) = first else {
                return None;
            };
            rest.iter()
                .all(|c| shape(c).as_ref() == Some(&want))
                .then_some(f)
        }
        _ => None,
    }
}

/// The regions of `held`, in order, covering every byte once. Zero padding
/// is recognised only where the framing explains it ([`known`]); zeros that
/// make up a whole reading continue the Aeron tail written `before` them, or
/// are not padding at all.
fn regions<'r, 'a>(reading: &'r Reading<'a>, len: usize, before: Before) -> Vec<Region<'r, 'a>> {
    if let Some(f) = framed(reading, before.recognised)
        && tiles(f, len)
    {
        let tail = explains_tail(&f.framing);
        let mut out: Vec<Region<'r, 'a>> = f
            .records
            .iter()
            .zip(known(f, before.recognised))
            .enumerate()
            .map(|(i, (record, recognised))| Region {
                span: record.start..f.records.get(i + 1).map_or(f.pending_at, |n| n.start),
                reading: Some(&record.reading),
                recognised,
                tail: recognised && tail,
                frame: frame_start(&f.framing, record),
            })
            .collect();
        if f.pending_at < len {
            out.push(Region {
                span: f.pending_at..len,
                reading: None,
                recognised: false,
                tail: false,
                frame: None,
            });
        }
        return out;
    }
    let tail = before.tail && matches!(reading, Reading::Padding(_));
    vec![Region {
        span: 0..len,
        reading: Some(reading),
        recognised: recognised(reading, len) || tail,
        tail,
        frame: None,
    }]
}

/// What [`emit`] did.
struct Emitted {
    /// Bytes consumed from the front of what is held.
    done: usize,
    /// How many of them were not recognised.
    bad: usize,
    /// The last region written (as it was when nothing was).
    last: Before,
    /// The count so far, with what was written here.
    seen: Undescribed,
}

/// Write the settled regions: all of them on a flush; else, in a framing
/// that [`delimits`] its records, up to the last recognised one (later ones
/// may still complete), and otherwise only the recognised ones at the start.
fn emit<W: Write>(
    reading: &Reading<'_>,
    held: &[u8],
    (flush, before, seen): (bool, Before, Undescribed),
    options: &Options,
    out: &mut W,
) -> io::Result<Emitted> {
    let regions = regions(reading, held.len(), before);
    let settled = if flush {
        regions.len()
    } else {
        let delimited = |r: &Reading<'_>| matches!(r, Reading::Framed(f) if delimits(&f.framing));
        let all_delimited = match reading {
            Reading::Ambiguous(a) => a.candidates.iter().all(delimited),
            r => delimited(r),
        };
        let candidates = if all_delimited {
            regions.len()
        } else {
            regions
                .iter()
                .position(|r| !r.recognised)
                .unwrap_or(regions.len())
        };
        // Zero padding at the end may be the start of what comes next.
        regions
            .get(..candidates)
            .unwrap_or(&[])
            .iter()
            .rposition(|r| r.recognised && !matches!(r.reading, Some(Reading::Padding(_))))
            .map_or(0, |i| i + 1)
    };
    let mut emitted = Emitted {
        done: 0,
        bad: 0,
        last: before,
        seen,
    };
    for region in regions.iter().take(settled) {
        let raw = held.get(region.span.clone()).unwrap_or(&[]);
        emitted.done = region.span.end;
        emitted.last = Before {
            recognised: region.recognised,
            tail: region.tail,
        };
        let bad = &mut emitted.bad;
        match (region.recognised, region.reading) {
            (true, Some(r)) => {
                let header = region.frame.and_then(|at| held.get(at..at + AERON_HEADER));
                match header {
                    Some(header) if options.format == Format::Json => {
                        let json = with_frame(&r.json().to_string(), header);
                        out.write_all(json.as_bytes())?;
                    }
                    _ => show(out, r, options.format)?,
                }
            }
            (_, r) if !options.terminal => {
                *bad += raw.len();
                if let Some(r) = r {
                    emitted.seen.add(r);
                }
                out.write_all(raw)?;
            }
            (_, Some(r)) => {
                *bad += raw.len();
                show(out, r, options.format)?;
            }
            (_, None) => {
                *bad += raw.len();
                show(out, &plain(raw), options.format)?;
            }
        }
    }
    Ok(emitted)
}

/// A reading in `format`, one record or message per line (`compact`,
/// `json`) or block (`pretty`). Every string is escaped by the renderer.
fn show<W: Write>(out: &mut W, r: &Reading<'_>, format: Format) -> io::Result<()> {
    match format {
        Format::Compact => writeln!(out, "{}", r.compact()),
        Format::Pretty => write!(out, "{}", r.pretty()),
        Format::Json => write!(out, "{}", r.json()),
    }
}

/// `Lines` mode.
fn lines<B: BufRead, W: Write>(
    catalogue: &Catalogue,
    options: &Options,
    mut input: B,
    out: &mut W,
) -> io::Result<Outcome> {
    let max = u64::try_from(options.max_buffer.max(1)).unwrap_or(u64::MAX);
    let mut line = Vec::new();
    let mut outcome = Outcome {
        input: Input::Lines,
        unrecognised: 0,
        undescribed: Undescribed::default(),
        hex_dump: false,
    };
    let mut any_decoded = false;
    loop {
        line.clear();
        if (&mut input).take(max).read_until(b'\n', &mut line)? == 0 {
            outcome.hex_dump &= !any_decoded;
            return Ok(outcome);
        }
        // Before decoding: text in place of a dump's hex would sit between
        // its offset and ASCII column, and pass `--strict`.
        let xxd = is_xxd_row(&line);
        let (text, decoded) = if xxd {
            let mut text = Vec::with_capacity(line.len());
            plain_text(&mut text, &line, options.terminal);
            (text, false)
        } else {
            filter_line(catalogue, options, &line, &mut outcome.undescribed)
        };
        if decoded {
            any_decoded = true;
        } else {
            outcome.unrecognised += 1;
            outcome.hex_dump |= xxd || is_dump_line(&line);
        }
        out.write_all(&text)?;
        out.flush()?;
    }
}

/// A byte that can be part of a hex or base64 run.
const fn run_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'+' || b == b'/'
}

/// `line` with each recognised hex or base64 run replaced by its decoded
/// text; `true` when something was replaced.
fn filter_line(
    catalogue: &Catalogue,
    options: &Options,
    line: &[u8],
    seen: &mut Undescribed,
) -> (Vec<u8>, bool) {
    let mut out = Vec::with_capacity(line.len());
    let mut decoded = false;
    let mut kept = 0;
    let mut at = 0;
    while at < line.len() {
        let rest = line.get(at..).unwrap_or(&[]);
        let word = rest.iter().take_while(|&&b| run_byte(b)).count();
        if word == 0 {
            at += 1;
            continue;
        }
        // Base64 padding: at most two `=` after the run.
        let pad = rest
            .get(word..)
            .unwrap_or(&[])
            .iter()
            .take(2)
            .take_while(|&&b| b == b'=')
            .count();
        let end = at + word + pad;
        let run = line.get(at..end).unwrap_or(&[]);
        if let Some(text) = decode_run(catalogue, options, run, seen) {
            plain_text(
                &mut out,
                line.get(kept..at).unwrap_or(&[]),
                options.terminal,
            );
            out.extend_from_slice(text.as_bytes());
            kept = end;
            decoded = true;
        }
        at = end;
    }
    plain_text(&mut out, line.get(kept..).unwrap_or(&[]), options.terminal);
    (out, decoded)
}

/// The decoded text of a run, if it is hex or base64 of recognised bytes.
fn decode_run(
    catalogue: &Catalogue,
    options: &Options,
    run: &[u8],
    seen: &mut Undescribed,
) -> Option<String> {
    let digits = run
        .strip_prefix(b"0x")
        .or_else(|| run.strip_prefix(b"0X"))
        .unwrap_or(run);
    [from_hex(digits), from_base64(run)]
        .into_iter()
        .flatten()
        .filter(|bytes| bytes.len() >= MIN_RUN)
        .find_map(|bytes| {
            let reading = inspector(catalogue, options.framing.as_ref()).inspect(&bytes);
            if !recognised(&reading, bytes.len()) {
                seen.add(&reading);
                return None;
            }
            Some(match options.format {
                Format::Json => {
                    let header = |i| {
                        let Reading::Framed(f) = &reading else {
                            return None;
                        };
                        let at = frame_start(&f.framing, f.records.get(i)?)?;
                        bytes.get(at..at + AERON_HEADER)
                    };
                    // A framed reading's `json` is one line per record, in order.
                    let json = reading.json().to_string();
                    let records: Vec<_> = json
                        .lines()
                        .enumerate()
                        .map(|(i, line)| {
                            header(i).map_or_else(|| line.to_owned(), |h| with_frame(line, h))
                        })
                        .collect();
                    records.join(" ")
                }
                Format::Compact | Format::Pretty => one_line(&reading),
            })
        })
}

/// Hex digits, two per byte.
fn from_hex(digits: &[u8]) -> Option<Vec<u8>> {
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    digits
        .chunks(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).ok()?;
            if !pair.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            u8::from_str_radix(text, 16).ok()
        })
        .collect()
}

/// Standard base64 (`A-Z a-z 0-9 + /`), padded or not.
fn from_base64(run: &[u8]) -> Option<Vec<u8>> {
    let body = run
        .strip_suffix(b"==")
        .or_else(|| run.strip_suffix(b"="))
        .unwrap_or(run);
    let padded = body.len() != run.len();
    if (padded && !run.len().is_multiple_of(4)) || body.len() % 4 == 1 {
        return None;
    }
    let value = |b: u8| -> Option<u32> {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        Some(u32::from(v))
    };
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    for quad in body.chunks(4) {
        let mut n = 0u32;
        for (i, &b) in quad.iter().enumerate() {
            n |= value(b)? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(bytes.get(1..quad.len()).unwrap_or(&[]));
    }
    Some(out)
}

/// Text from the input as it is, or, on a terminal, with control
/// characters escaped (tab, newline and a CR before a newline kept) and bytes
/// that are not UTF-8 as `\xNN`.
fn plain_text(out: &mut Vec<u8>, bytes: &[u8], terminal: bool) {
    if !terminal {
        out.extend_from_slice(bytes);
        return;
    }
    for chunk in bytes.utf8_chunks() {
        let mut chars = chunk.valid().chars().peekable();
        while let Some(c) = chars.next() {
            let keep = !c.is_control()
                || matches!(c, '\t' | '\n')
                || (c == '\r' && chars.peek() == Some(&'\n'));
            if keep {
                let mut utf8 = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
            } else {
                out.extend(c.escape_default().to_string().bytes());
            }
        }
        for b in chunk.invalid() {
            out.extend(format!("\\x{b:02x}").bytes());
        }
    }
}

/// A framing by the name its `Display` prints: `single`, `back-to-back`,
/// `aeron-frame`, `scan`, `sofh big-endian`, `length-prefix u32
/// little-endian payload-only`, `skip-then 10 + sofh big-endian`, ...
#[must_use]
pub fn parse_framing(name: &str) -> Option<Framing> {
    framing_of(&name.split_whitespace().collect::<Vec<_>>())
}

fn framing_of(words: &[&str]) -> Option<Framing> {
    let order = |word: &str| match word {
        "little-endian" => Some(ergo_sbe::ByteOrder::LittleEndian),
        "big-endian" => Some(ergo_sbe::ByteOrder::BigEndian),
        _ => None,
    };
    match words {
        ["single"] => Some(Framing::Single),
        ["back-to-back"] => Some(Framing::BackToBack),
        ["aeron-frame"] => Some(Framing::AeronFrame),
        ["scan"] => Some(Framing::Scan),
        ["sofh", byte_order] => Some(Framing::Sofh {
            byte_order: order(byte_order)?,
        }),
        ["length-prefix", width, byte_order, counts] => Some(Framing::LengthPrefix(LengthPrefix {
            width: match *width {
                "u16" => PrefixWidth::Two,
                "u32" => PrefixWidth::Four,
                _ => return None,
            },
            byte_order: order(byte_order)?,
            includes_prefix: match *counts {
                "payload-only" => false,
                "including-prefix" => true,
                _ => return None,
            },
        })),
        ["skip-then", skip, "+", then @ ..] => Some(Framing::SkipThen {
            skip: skip.parse().ok()?,
            then: Box::new(framing_of(then)?),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_base64_decode_and_reject_what_they_should() {
        assert_eq!(from_hex(b"00ff7F"), Some(vec![0, 0xff, 0x7f]));
        assert_eq!(from_hex(b"0g"), None);
        assert_eq!(from_hex(b"abc"), None);
        assert_eq!(from_base64(b"AAEC"), Some(vec![0, 1, 2]));
        assert_eq!(from_base64(b"AAE="), Some(vec![0, 1]));
        assert_eq!(from_base64(b"AA=="), Some(vec![0]));
        assert_eq!(from_base64(b"AAE"), Some(vec![0, 1]));
        assert_eq!(from_base64(b"AA"), Some(vec![0]));
        assert_eq!(from_base64(b"A"), None);
        assert_eq!(from_base64(b"AAE=x"), None);
        assert_eq!(from_base64(b"AAAAA="), None);
        assert_eq!(
            from_base64(b"aGVsbG8gd29ybGQ="),
            Some(b"hello world".to_vec())
        );
    }

    #[test]
    fn a_terminal_gets_control_characters_escaped() {
        let mut out = Vec::new();
        plain_text(&mut out, b"a\x1bb\r\n\tc\xc2\x9b\xff\r", true);
        assert_eq!(out, b"a\\u{1b}b\r\n\tc\\u{9b}\\xff\\r");
        let mut raw = Vec::new();
        plain_text(&mut raw, b"a\x1bb", false);
        assert_eq!(raw, b"a\x1bb");
    }
}
