//! The log inspector (`LogInspector` parity, spec 8.1).
//!
//! A stream's log file as it lies, read only: its metadata, the tail of each term partition,
//! and every frame header from the start of each term up to the first that
//! is not a whole frame, with JSON, hex or ASCII payloads.
//!
//! Where it differs from Aeron's `LogInspector`, on purpose: a frame whose
//! length runs past its term, or is below the header, ends that term's walk
//! with a note instead of an exception or a dump of the rest of the term;
//! with `scan_over_zeroes` the empty slots are skipped and not printed; text
//! is made safe to print ([`clean`]). Every length in the file is checked
//! before use, so a damaged or hostile file gives a reason, never a crash.

use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;

use crate::actions::{Access, ActionInfo};
use crate::snapshot::Snapshot;
use crate::tables::{Table, clean};
use crate::tap::{
    Held, PARTITIONS, TapError, le_i32, le_i64, log_path, open_regular, read_at, read_layout_meta,
};

/// A data frame header (`aeron_data_header_t`) and the frame alignment.
const HEADER: usize = 32;
const HEADER_BYTES: u64 = 32;
const ALIGN: i64 = 32;
/// Offsets in `aeron_logbuffer_metadata_t` (packed to 4): the three term
/// tail counters, then the active term count; after a 128-byte padding
/// block, the end-of-stream position and the connected flags; the default
/// frame header after the fixed fields.
const META_ACTIVE_TERM_COUNT: usize = 24;
const META_EOS_POSITION: usize = 128;
const META_IS_CONNECTED: usize = 136;
const META_ACTIVE_TRANSPORTS: usize = 140;
const META_PAGE_SIZE: usize = 280;
const META_DEFAULT_HEADER: usize = 320;
/// Bytes of a term read at once while walking it.
const CHUNK: usize = 1 << 20;
/// How far back from the stream's position its last message is looked for,
/// and how much is read at a time while looking.
const LOOK_BACK: i64 = 1 << 20;
// The fragments and the joined message of one look back (budget.rs).
#[allow(clippy::cast_possible_wrap)] // a small constant
const _: () = assert!(2 * LOOK_BACK <= crate::budget::LAST_MESSAGE as i64);
const BACK_CHUNK: i64 = 1 << 16;
const BACK_CHUNK_BYTES: usize = 1 << 16;
/// Fragment flags and frame types.
const BEGIN: u8 = 0x80;
const END: u8 = 0x40;
const PADDING: u16 = 0;
const DATA: u16 = 1;
/// What a read says when the log was deleted or replaced under it: a walk
/// has printed frames by then, a look back for the last message has nothing.
const GONE_WALK: &str = "deleted or replaced while it was being read; what was read stands";
const GONE_LAST: &str = "deleted or replaced while its last message was being read";

/// The log inspector's row of the tool table the book shows beside the tabs
/// and [`crate::ACTIONS`]: a read, so no gate.
pub const LOG: ActionInfo = ActionInfo {
    command: &["log"],
    aeron_tool: "LogInspector",
    access: Access::Read,
    target: "",
    tokens: &[],
    reversible: true,
    creates: false,
    deletes: "nothing",
    frees: "nothing",
    grows: "nothing",
    about: "one stream's log file as it lies (metadata, term tails, every frame header and its payload), read with no client; also a log file given by path",
};

/// Payload bytes shown per frame unless asked for more: a frame is at most
/// an MTU (64 KiB) in a driver's log, but a hostile file may claim a frame
/// as long as its term.
pub const DEFAULT_DUMP: usize = 64 * 1024;

/// The most payload shown of one frame, whatever `--dump` or `--dump-all` asks.
///
/// A payload and its hex are held while a row is made, and a frame in a
/// damaged or hostile file may claim a term's length (up to a gigabyte). Aeron
/// allows no message above 16 MiB; a frame over this is cut and says so.
pub const DUMP_MAX: usize = 8 << 20;

/// What to print of each frame (`LogInspector`'s arguments and properties).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Payload bytes shown per frame, at most (its dump limit;
    /// `usize::MAX` for the whole payload).
    pub dump: usize,
    /// Payload as text, not hex (`aeron.log.inspector.data.format=ascii`).
    pub ascii: bool,
    /// Skip empty frame slots instead of ending the term's walk at the
    /// first (`aeron.log.inspector.scanOverZeroes`).
    pub scan_over_zeroes: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dump: DEFAULT_DUMP,
            ascii: false,
            scan_over_zeroes: false,
        }
    }
}

/// A frame header as it lies in the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Header {
    /// Frame length, header included; 0 where nothing was written,
    /// negative while a frame is being written.
    pub frame_length: i32,
    /// Protocol version.
    pub version: u8,
    /// Flags as eight binary digits, as Aeron prints them (BEGIN, END,
    /// EOS, REVOKED first).
    pub flags: String,
    /// Frame type: 0 padding, 1 data.
    #[serde(rename = "type")]
    pub frame_type: u16,
    /// Offset in its term, as the header says.
    pub term_offset: i32,
    /// Session id.
    pub session_id: i32,
    /// Stream id.
    pub stream_id: i32,
    /// Term id.
    pub term_id: i32,
    /// The publisher's reserved value.
    pub reserved_value: i64,
}

impl Header {
    fn parse(b: &[u8]) -> Self {
        let byte = |at: usize| b.get(at).copied().unwrap_or(0);
        Self {
            frame_length: le_i32(b, 0),
            version: byte(4),
            flags: format!("{:08b}", byte(5)),
            frame_type: u16::from_le_bytes([byte(6), byte(7)]),
            term_offset: le_i32(b, 8),
            session_id: le_i32(b, 12),
            stream_id: le_i32(b, 16),
            term_id: le_i32(b, 20),
            reserved_value: le_i64(b, 24),
        }
    }

    /// The header on one line, in Aeron's words.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "frame-length={} version={} flags={} type={} term-offset={} session-id={} stream-id={} term-id={} reserved-value={}",
            self.frame_length,
            self.version,
            self.flags,
            self.frame_type,
            self.term_offset,
            self.session_id,
            self.stream_id,
            self.term_id,
            self.reserved_value
        )
    }
}

/// One term partition's tail counter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Tail {
    /// The partition, 0 to 2.
    pub index: usize,
    /// The low 32 bits: where the next frame goes (may exceed the term).
    pub term_offset: i64,
    /// The high 32 bits: the term id.
    pub term_id: i32,
    /// The counter as stored.
    pub raw_tail: i64,
    /// The stream position it stands for (offset capped at the term length).
    pub position: i64,
}

/// The log's metadata (`aeron_logbuffer_metadata_t`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Metadata {
    /// The file read.
    pub log: String,
    /// The registration id the log was made for (its file name).
    pub correlation_id: i64,
    /// 1 while the stream has a connected subscriber or receiver.
    pub is_connected: i32,
    /// Transports (network destinations) active.
    pub active_transport_count: i32,
    /// The first term's id.
    pub initial_term_id: i32,
    /// Terms completed: the active partition is this modulo 3.
    pub term_count: i32,
    /// The active partition.
    pub active_index: i64,
    /// Term length, bytes.
    pub term_length: i64,
    /// MTU: no data frame is longer.
    pub mtu: i64,
    /// Page size the file is rounded to.
    pub page_size: i64,
    /// Position of the end of the stream (`i64::MAX` until it ends).
    pub eos_position: i64,
    /// The header every frame of this stream starts from.
    pub default_header: Header,
    /// Each partition's tail.
    pub tails: Vec<Tail>,
}

/// One frame header read while walking a term, with its payload; or the
/// slot where the walk stopped, with why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Frame {
    /// The partition.
    pub index: usize,
    /// Offset in the partition.
    pub offset: i64,
    /// The header.
    #[serde(flatten)]
    pub header: Header,
    /// The formatted payload, up to the dump limit, or `None` where the walk stopped.
    pub payload: Option<String>,
    /// Why the walk of this term stopped here, or that the payload was cut at
    /// [`DUMP_MAX`]; `None` for a whole frame.
    pub note: Option<String>,
}

/// A log file being inspected, held open only while it is read, so that a
/// stalled output never keeps a deleted log's memory.
#[derive(Debug)]
pub struct Log {
    file: Held,
    path: String,
    meta: Metadata,
    /// Bytes read from the file so far.
    read_bytes: u64,
    /// Where a walk of the terms stops (about: it is checked per frame).
    scan_limit: u64,
    /// A walk stopped at [`Self::scan_limit`].
    scan_cut: bool,
}

fn file_error(path: &str, reason: &dyn std::fmt::Display) -> TapError {
    TapError::File {
        path: path.to_owned(),
        reason: reason.to_string(),
    }
}

impl Log {
    /// Open the log file at `path` read-only and read its metadata.
    ///
    /// # Errors
    ///
    /// [`TapError::File`] when it cannot be read, or its metadata holds a
    /// length a driver never writes (as `aeron_raw_log_map_existing` checks).
    pub fn open(path: &Path) -> Result<Self, TapError> {
        let shown = path.display().to_string();
        // Not through a link, and a FIFO or a device would block (or never
        // end) in a plain open.
        let file = open_regular(path).map_err(|e| file_error(&shown, &e))?;
        // One read of the length and the metadata, as checked.
        let (layout, m) = read_layout_meta(&file).map_err(|r| file_error(&shown, &r))?;
        let term = layout.term_length;
        let bits = term.trailing_zeros();
        let initial = layout.initial_term_id;
        let tails = (0..3)
            .map(|index| {
                let raw = le_i64(&m, 8 * index);
                let term_offset = raw & 0xFFFF_FFFF;
                #[allow(clippy::cast_possible_truncation)] // the high 32 bits
                let term_id = (raw >> 32) as i32;
                // As Aeron's computePosition: the term id difference wraps.
                let count = i64::from(term_id.wrapping_sub(initial));
                Tail {
                    index,
                    term_offset,
                    term_id,
                    raw_tail: raw,
                    position: (count << bits) + term_offset.min(term),
                }
            })
            .collect();
        let term_count = le_i32(&m, META_ACTIVE_TERM_COUNT);
        let meta = Metadata {
            log: shown.clone(),
            correlation_id: layout.correlation_id,
            is_connected: le_i32(&m, META_IS_CONNECTED),
            active_transport_count: le_i32(&m, META_ACTIVE_TRANSPORTS),
            initial_term_id: initial,
            term_count,
            active_index: i64::from(term_count).rem_euclid(PARTITIONS),
            term_length: term,
            mtu: layout.mtu,
            page_size: i64::from(le_i32(&m, META_PAGE_SIZE)),
            eos_position: le_i64(&m, META_EOS_POSITION),
            default_header: Header::parse(m.get(META_DEFAULT_HEADER..).unwrap_or(&[])),
            tails,
        };
        let mut file = Held::new(path, file).map_err(|e| file_error(&shown, &e))?;
        file.close();
        Ok(Self {
            file,
            path: shown,
            meta,
            read_bytes: 0,
            scan_limit: u64::MAX,
            scan_cut: false,
        })
    }

    /// Open the log of stream `stream_id` (and `session_id`) of the driver
    /// in `dir`, as `snapshot` (a read of it) lists it.
    ///
    /// # Errors
    ///
    /// As [`log_path`] and [`Self::open`].
    pub fn of_stream(
        dir: &Path,
        snapshot: &Snapshot,
        stream_id: i32,
        session_id: Option<i32>,
    ) -> Result<Self, TapError> {
        Self::open(&log_path(dir, snapshot, stream_id, session_id)?)
    }

    /// The metadata.
    #[must_use]
    pub const fn metadata(&self) -> &Metadata {
        &self.meta
    }

    /// Bytes this log has read from its file so far: the work a look back
    /// has cost.
    #[must_use]
    pub const fn bytes_read(&self) -> u64 {
        self.read_bytes
    }

    /// Stop the walks of [`Self::frames`] once `bytes` have been read in all:
    /// a live log can be three 1 GiB terms. The last frame says where.
    pub const fn limit_scan(&mut self, bytes: u64) {
        self.scan_limit = bytes;
    }

    /// Whether a walk stopped at the limit of [`Self::limit_scan`].
    #[must_use]
    pub const fn scan_cut(&self) -> bool {
        self.scan_cut
    }

    /// How many times the file has been opened since [`Self::open`] read its
    /// metadata: a look back should cost one, not one per read.
    #[must_use]
    pub const fn opens(&self) -> u64 {
        self.file.reopened()
    }

    /// The newest whole message that ends at or before stream position
    /// `end`, a frame boundary: its position and bytes, fragments joined.
    ///
    /// Frames only link forward, so this looks back from `end` for the
    /// header whose frame ends exactly there, at most `LOOK_BACK` (1 MiB) bytes:
    /// the work does not grow with the term. The file is only read, never
    /// mapped, so a hole in a sparse log gets no page. Padding, a frame still
    /// being written and the fragments of an unfinished message are passed
    /// over. `None` when there is no such message to be had: nothing was
    /// written, the driver has cleaned it, or it lies further back.
    ///
    /// # Errors
    ///
    /// [`TapError::File`] when the file cannot be read.
    pub fn last_message(&mut self, end: i64) -> Result<Option<(i64, Vec<u8>)>, TapError> {
        // One open for the whole look back (its identity checked on opening),
        // closed on return: no log is held after the call.
        let found = self.look_back(end);
        self.file.close();
        found
    }

    /// [`Self::last_message`]'s walk, leaving the file open for the caller to
    /// close.
    fn look_back(&mut self, end: i64) -> Result<Option<(i64, Vec<u8>)>, TapError> {
        if end <= 0 || end % ALIGN != 0 {
            return Ok(None);
        }
        let term = self.meta.term_length;
        let bits = term.trailing_zeros();
        let low = end.saturating_sub(LOOK_BACK).max(0);
        let mut end = end;
        let mut at = end - ALIGN;
        // Fragments of one message, the last first.
        let mut parts: Vec<Vec<u8>> = Vec::new();
        // The stream position of the bytes read, and the bytes.
        let mut window: (i64, Vec<u8>) = (end, Vec::new());
        while at >= low {
            // A frame lies in one term: once `at` is in an earlier term than
            // the frame's end, nothing further back can end at `end`.
            if at >> bits != (end - 1) >> bits {
                break;
            }
            let offset = at & (term - 1);
            let count = at >> bits;
            let file_at = u64::try_from((count % PARTITIONS) * term + offset).unwrap_or(0);
            if at < window.0 {
                let from = (at + ALIGN - BACK_CHUNK).max(at - offset);
                let mut bytes = vec![0; usize::try_from(at + ALIGN - from).unwrap_or(0)];
                let back = u64::try_from(at - from).unwrap_or(0);
                self.read_kept(file_at - back, &mut bytes, GONE_LAST)?;
                // Every frame header has a non-zero byte, so a whole chunk of
                // zeros was cleaned or never written: go no further into it.
                // shortcut: so does padding longer than a chunk, which then
                // hides the message before it until the next one; walk it if
                // that is ever seen to matter.
                if bytes.len() == BACK_CHUNK_BYTES && bytes.iter().all(|&b| b == 0) {
                    return Ok(None);
                }
                window = (from, bytes);
            }
            let skip = usize::try_from(at - window.0).unwrap_or(0);
            let Some(raw) = window.1.get(skip..skip + HEADER) else {
                break;
            };
            let header = Header::parse(raw);
            let flags = raw.get(5).copied().unwrap_or(0);
            // Negative while the frame is being written.
            let length = i64::from(header.frame_length).abs();
            // Term ids wrap, as Aeron's `aeron_add_wrap_i32` does.
            #[allow(clippy::cast_possible_truncation)]
            let term_id = self.meta.initial_term_id.wrapping_add(count as i32);
            // A payload could look like a header; it would have to name its
            // own offset and term, and end exactly at the frame after it.
            let aligned = (length + ALIGN - 1) & !(ALIGN - 1);
            let frame = i64::from(header.term_offset) == offset
                && header.term_id == term_id
                && length >= ALIGN
                && aligned == end - at
                && offset + aligned <= term
                && match header.frame_type {
                    PADDING => true,
                    DATA => length <= self.meta.mtu,
                    _ => false,
                };
            if frame {
                if header.frame_type == PADDING || header.frame_length < 0 {
                    parts.clear();
                } else if !parts.is_empty() || flags & END != 0 {
                    // An END frame closes a message, so fragments gathered
                    // after it belong to one whose start is gone: drop them.
                    if flags & END != 0 {
                        parts.clear();
                    }
                    let mut payload = vec![0; usize::try_from(length - ALIGN).unwrap_or(0)];
                    self.read_kept(file_at + HEADER_BYTES, &mut payload, GONE_LAST)?;
                    // The header again: a frame cleaned or overwritten while
                    // its body was read no longer has it.
                    let mut again = [0; HEADER];
                    self.read_kept(file_at, &mut again, GONE_LAST)?;
                    if Header::parse(&again) != header {
                        return Ok(None);
                    }
                    parts.push(payload);
                    if flags & BEGIN != 0 {
                        parts.reverse();
                        return Ok(Some((at, parts.concat())));
                    }
                }
                end = at;
            }
            at -= ALIGN;
        }
        Ok(None)
    }

    /// Fill `buf` from `at`, holding the file open for this read only, so a
    /// stalled output never keeps a deleted log's memory.
    fn read(&mut self, at: u64, buf: &mut [u8]) -> Result<(), TapError> {
        let read = self.read_kept(at, buf, GONE_WALK);
        self.file.close();
        read
    }

    /// As [`Self::read`], leaving the file open for the caller to close;
    /// `gone` is what to say if the file has been deleted or replaced.
    fn read_kept(&mut self, at: u64, buf: &mut [u8], gone: &str) -> Result<(), TapError> {
        self.read_bytes += buf.len() as u64;
        let read = self.file.get().and_then(|file| read_at(file, at, buf));
        read.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                file_error(&self.path, &gone)
            } else {
                file_error(&self.path, &e)
            }
        })
    }

    /// The frames of partition `index` (0 to 2), in order, read a chunk at
    /// a time: memory stays bounded however long the term.
    pub fn frames(&mut self, index: usize, options: Options) -> Frames<'_> {
        self.frames_with_raw(index, options, false)
    }

    /// Walk the frames with the optional bounded hex and ASCII display.
    pub(crate) fn frames_with_raw(
        &mut self,
        index: usize,
        options: Options,
        raw: bool,
    ) -> Frames<'_> {
        let term = self.meta.term_length;
        // An index past the three partitions walks nothing (offset = term).
        let base = u64::try_from(i64::try_from(index.min(2)).unwrap_or(0) * term).unwrap_or(0);
        Frames {
            log: self,
            index,
            base,
            term,
            offset: if index < 3 { 0 } else { term },
            options,
            raw,
            window: (0, Vec::new()),
        }
    }
}

/// A frame's payload as upper-case hex, or as text with every control
/// character made visible.
fn payload(ascii: bool, bytes: &[u8]) -> String {
    if ascii {
        let text: String = bytes
            .iter()
            .map(|&b| if b.is_ascii() { char::from(b) } else { '\0' })
            .collect();
        clean(&text)
    } else {
        let mut hex = String::with_capacity(2 * bytes.len());
        for b in bytes {
            let _ = write!(hex, "{b:02X}");
        }
        hex
    }
}

/// The frames of one term ([`Log::frames`]).
#[derive(Debug)]
pub struct Frames<'a> {
    log: &'a mut Log,
    index: usize,
    base: u64,
    term: i64,
    offset: i64,
    options: Options,
    raw: bool,
    /// Term offset of the bytes read, and the bytes.
    window: (i64, Vec<u8>),
}

impl Frames<'_> {
    /// `len` bytes of the term from `at`, which the caller keeps inside it.
    fn bytes(&mut self, at: i64, len: usize) -> Result<Option<&[u8]>, TapError> {
        if len == 0 {
            return Ok(Some(&[]));
        }
        let (from, buf) = &mut self.window;
        let skip = usize::try_from(at - *from).unwrap_or(usize::MAX);
        if let Some(available) = buf.len().checked_sub(skip)
            && available >= len
        {
            return Ok(Some(&buf[skip..skip + len]));
        }
        let held = buf.len().saturating_sub(skip);
        let remaining = self.log.scan_limit.saturating_sub(self.log.read_bytes);
        let room = usize::try_from(self.term - at).unwrap_or(0);
        let read = len
            .max(CHUNK)
            .min(room)
            .saturating_sub(held)
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        if held + read < len {
            return Ok(None);
        }
        if held > 0 {
            buf.copy_within(skip.., 0);
        }
        buf.truncate(held);
        buf.resize(held + read, 0);
        let file_at = self.base + u64::try_from(at).unwrap_or(0) + held as u64;
        self.log.read(file_at, &mut buf[held..])?;
        *from = at;
        Ok(Some(&buf[..len]))
    }

    fn scan_end(&mut self, at: i64) -> Frame {
        self.offset = i64::MAX;
        self.log.scan_cut = true;
        Frame {
            index: self.index,
            offset: at,
            header: Header::parse(&[]),
            payload: None,
            note: Some(format!(
                "{} at term {} offset {at}",
                crate::budget::cut("log scan"),
                self.index
            )),
        }
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, TapError> {
        while self.offset < self.term {
            let at = self.offset;
            let Some(bytes) = self.bytes(at, HEADER)? else {
                return Ok(Some(self.scan_end(at)));
            };
            let complete = bytes
                .get(5)
                .is_some_and(|b| b & (BEGIN | END) == BEGIN | END);
            let header = Header::parse(bytes);
            let length = i64::from(header.frame_length);
            let stop = |offset: &mut i64, note: &str| {
                *offset = i64::MAX;
                Some(note.to_owned())
            };
            let mut note = if length == 0 && self.options.scan_over_zeroes {
                self.offset += ALIGN;
                continue;
            } else if length == 0 {
                // A driver zeroes what it cleans, so 0 is not only "unwritten".
                stop(
                    &mut self.offset,
                    "end: frame length 0 (not written yet, or cleaned by the driver; --scan-over-zeroes looks past it)",
                )
            } else if length < 0 {
                stop(
                    &mut self.offset,
                    "a frame being written (negative length): stop",
                )
            } else if length < ALIGN {
                stop(
                    &mut self.offset,
                    "frame length below the 32-byte header: stop",
                )
            } else if at + ((length + ALIGN - 1) & !(ALIGN - 1)) > self.term {
                stop(
                    &mut self.offset,
                    "frame length runs past the term end: stop",
                )
            } else {
                None
            };
            let payload = if note.is_none() {
                let held = usize::try_from(length - ALIGN).unwrap_or(0);
                let cap = if self.raw {
                    crate::payload::RAW_BYTES
                } else {
                    DUMP_MAX
                };
                let shown = held.min(self.options.dump).min(cap);
                // Cut by the bound, not by the limit the user gave.
                if shown < held && shown == DUMP_MAX {
                    note = Some(format!(
                        "payload cut at {DUMP_MAX} bytes: the frame is {length} bytes long"
                    ));
                }
                let ascii = self.options.ascii;
                let raw = self.raw;
                let Some(bytes) = self.bytes(at + ALIGN, shown)? else {
                    return Ok(Some(self.scan_end(at)));
                };
                let text = if raw {
                    crate::payload::raw(bytes, held)
                } else if !ascii
                    && complete
                    && header.frame_type == DATA
                    && held == bytes.len()
                    && let Some(json) = crate::payload::json(bytes)
                {
                    format!("{json:#}")
                } else {
                    payload(ascii, bytes)
                };
                self.offset = at + ((length + ALIGN - 1) & !(ALIGN - 1));
                Some(text)
            } else {
                None
            };
            return Ok(Some(Frame {
                index: self.index,
                offset: at,
                header,
                payload,
                note,
            }));
        }
        Ok(None)
    }
}

impl Iterator for Frames<'_> {
    type Item = Result<Frame, TapError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_frame() {
            Ok(f) => f.map(Ok),
            Err(e) => {
                self.offset = i64::MAX;
                Some(Err(e))
            }
        }
    }
}

/// The metadata as field and value pairs, safe to print: the table
/// `ergo-aeron-tools log` prints first, and the log part of the Streams detail.
#[must_use]
pub fn fields(m: &Metadata) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = [
        ("log", m.log.clone()),
        ("correlation id", m.correlation_id.to_string()),
        ("is connected", m.is_connected.to_string()),
        ("active transports", m.active_transport_count.to_string()),
        ("initial term id", m.initial_term_id.to_string()),
        ("term count", m.term_count.to_string()),
        ("active index", m.active_index.to_string()),
        ("term length", m.term_length.to_string()),
        ("MTU", m.mtu.to_string()),
        ("page size", m.page_size.to_string()),
        ("EOS position", m.eos_position.to_string()),
        ("default header", m.default_header.line()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    out.extend(m.tails.iter().map(|t| {
        (
            format!("tail {}", t.index),
            format!(
                "term id {} term offset {} raw tail {} position {}",
                t.term_id, t.term_offset, t.raw_tail, t.position
            ),
        )
    }));
    for (_, v) in &mut out {
        *v = clean(v);
    }
    out
}

/// [`fields`] as a two-column table.
#[must_use]
pub fn metadata_table(m: &Metadata) -> Table {
    Table {
        columns: vec!["field", "value"],
        numeric: vec![false, false],
        rows: fields(m).into_iter().map(|(k, v)| vec![k, v]).collect(),
    }
}

/// The frames table's columns: name, width and whether it is right-aligned.
/// Each width is the longest the field can print (an `i32` is 11 characters,
/// an `i64` 20), so a row can be printed the moment it is read and still line
/// up: the table never waits for the last row, nor holds the rows.
const COLUMNS: [(&str, usize, bool); 12] = [
    ("index", 5, true),
    ("offset", 10, true),
    ("frame length", 12, true),
    ("version", 7, true),
    ("flags", 8, false),
    ("type", 5, true),
    ("term offset", 11, true),
    ("session", 11, true),
    ("stream", 11, true),
    ("term id", 11, true),
    ("reserved", 20, true),
    ("payload", 0, false),
];

/// One line of the frames table: the cells padded to [`COLUMNS`], the last
/// (the payload) left as it is.
fn table_line<'a>(cells: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for (i, (cell, &(_, width, right))) in cells.into_iter().zip(&COLUMNS).enumerate() {
        if i > 0 {
            out.push_str("  ");
        }
        if i + 1 == COLUMNS.len() {
            out.push_str(cell);
        } else if right {
            let _ = write!(out, "{cell:>width$}");
        } else {
            let _ = write!(out, "{cell:<width$}");
        }
    }
    out
}

/// The frames table's header line.
#[must_use]
pub fn frames_header() -> String {
    table_line(COLUMNS.iter().map(|c| c.0))
}

/// One frame as a line of the frames table; a stop row shows its note where
/// the payload goes.
#[must_use]
pub fn frame_row(f: &Frame) -> String {
    let h = &f.header;
    let text = match (f.payload.as_deref(), f.note.as_deref()) {
        (Some(p), Some(n)) => format!("{p} ({n})"),
        (p, n) => p.or(n).unwrap_or_default().to_owned(),
    };
    // Preserve line breaks from the pretty JSON and hex dumps. Indent
    // continuation lines to the payload column.
    let mut lines = text.split('\n');
    let cells = [
        f.index.to_string(),
        f.offset.to_string(),
        h.frame_length.to_string(),
        h.version.to_string(),
        h.flags.clone(),
        h.frame_type.to_string(),
        h.term_offset.to_string(),
        h.session_id.to_string(),
        h.stream_id.to_string(),
        h.term_id.to_string(),
        h.reserved_value.to_string(),
        clean(lines.next().unwrap_or_default()),
    ];
    let mut row = table_line(cells.iter().map(String::as_str));
    // Every column before the payload is ASCII.
    let width = row.len() - cells.last().map_or(0, String::len);
    for line in lines {
        let _ = write!(row, "\n{:width$}{}", "", clean(line));
    }
    row
}

/// The Streams detail's log part.
///
/// For stream `stream_id` session `session_id` of the driver `snapshot`
/// read: the main [`fields`] (path, term length, MTU, initial term id,
/// active index, EOS position, the tails), or one row saying why the log
/// cannot be read.
#[must_use]
pub fn stream_fields(
    snapshot: &Snapshot,
    stream_id: i32,
    session_id: i32,
) -> Vec<(String, String)> {
    match Log::of_stream(
        Path::new(&snapshot.driver.dir),
        snapshot,
        stream_id,
        Some(session_id),
    ) {
        Ok(log) => log_fields(&log),
        Err(e) => vec![("log".to_owned(), clean(&e.to_string()))],
    }
}

/// The main fields of an open log, as [`stream_fields`] shows them.
///
/// Only the main ones, so they fit a detail pane on a small terminal;
/// `ergo-aeron-tools log` prints all of them.
#[must_use]
pub fn log_fields(log: &Log) -> Vec<(String, String)> {
    let m = log.metadata();
    let mut out = vec![
        ("log".to_owned(), clean(&m.log)),
        ("term length".to_owned(), m.term_length.to_string()),
        ("MTU".to_owned(), m.mtu.to_string()),
        ("initial term id".to_owned(), m.initial_term_id.to_string()),
        ("active index".to_owned(), m.active_index.to_string()),
        ("EOS position".to_owned(), m.eos_position.to_string()),
    ];
    out.extend(m.tails.iter().map(|t| {
        (
            format!("tail {}", t.index),
            format!(
                "term {} offset {} pos {}",
                t.term_id, t.term_offset, t.position
            ),
        )
    }));
    out
}
