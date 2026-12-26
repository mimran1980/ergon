//! The passive tap (spec 8.2, decision D3): a stream's messages read from
//! its log file, with no Aeron client and no subscription.
//!
//! A subscriber, even one that only watches, holds a publisher back (IPC
//! limits and network flow control follow the slowest one). The tap reads
//! the log file the driver keeps for the publication or image instead, and
//! the counters that say how far the stream has gone, so the driver has
//! nothing to wait for. The price: data the driver has already cleaned or
//! overwritten is gone, so a tap that falls behind skips forward and counts
//! the bytes it lost ([`Batch::skipped`]); it never waits and never asks.
//!
//! What the driver keeps, read in the vendored Aeron 1.54.4:
//!
//! | Stream | Log file | Head | Cleaned up to |
//! |---|---|---|---|
//! | IPC publication | `publications/<id>.logbuffer` | publisher position (type 12) | the slowest subscriber (`aeron_ipc_publication.c`), which is at least the publisher limit (type 1) less the term window |
//! | Network publication | `publications/<id>.logbuffer` | publisher position (type 12) | one term behind the sender and spies (`aeron_network_publication.c`), so at least one term behind the head |
//! | Image | `images/<id>.logbuffer` | receiver position (type 5), the end of the gap-free data | one term behind the slowest subscriber (`aeron_publication_image.c`), so at least one term behind the head |
//!
//! The tap starts at or above the floor, reads every frame whose length is
//! written (Aeron writes it last, so the frame is whole, even past the head
//! counter, which lags), drops what lies below the floor read again after
//! the copy, and checks each frame header's term id
//! and offset against the position it expects. Every length in the files is
//! checked before use.

use std::collections::HashMap;
use std::fs::File;
#[cfg(not(unix))]
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::cnc::{RECORD_BYTES, VALUE};
use crate::snapshot::{Counter, Snapshot, StreamKey};
use crate::streams::IPC_PREFIX;
use crate::tables::clean;

/// Term partitions in a log (`AERON_LOGBUFFER_PARTITION_COUNT`).
pub(crate) const PARTITIONS: i64 = 3;
/// The log metadata section at the end of the file (`AERON_LOGBUFFER_META_DATA_LENGTH`).
pub(crate) const META_LENGTH: u64 = 4096;
/// Bytes of the metadata read: up to the end of the default frame header
/// (the tap needs only those up to `publication_window_length`).
pub(crate) const META_READ: usize = 352;
/// Offsets in `aeron_logbuffer_metadata_t` (packed to 4).
const META_CORRELATION_ID: usize = 256;
const META_INITIAL_TERM_ID: usize = 264;
const META_MTU: usize = 272;
const META_TERM_LENGTH: usize = 276;
/// The largest MTU Aeron allows (`AERON_MAX_UDP_PAYLOAD_LENGTH`).
const MAX_MTU: i64 = 65_504;
const META_PAGE_SIZE: usize = 280;
const META_WINDOW: usize = 284;
const TERM_MIN: i64 = 64 * 1024;
const TERM_MAX: i64 = 1024 * 1024 * 1024;
const PAGE_MIN: i64 = 4 * 1024;
const PAGE_MAX: i64 = 1024 * 1024 * 1024;
/// A data frame header (`aeron_data_header_t`) and the frame alignment.
const HEADER: usize = 32;
const ALIGN: i64 = 32;
const TYPE_PAD: u16 = 0;
const TYPE_DATA: u16 = 1;
const BEGIN: u8 = 0x80;
const END: u8 = 0x40;
/// Counter types (`aeron_counters.h`).
const PUBLISHER_LIMIT: i32 = 1;
pub(crate) const RECEIVER_POSITION: i32 = 5;
pub(crate) const PUBLISHER_POSITION: i32 = 12;
/// `cnc.dat` layout, as in `cnc.rs`.
const CNC_HEADER: u64 = 128;
const RECORD: u64 = RECORD_BYTES as u64;
const ALLOCATED: i32 = 1;

/// Where a new tap starts reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Start {
    /// The oldest data the driver still keeps: what the stream carried just
    /// before the tap opened.
    Retained,
    /// The bounded log tail copied into a Kubernetes snapshot.
    Snapshot,
    /// The head: only messages published after the tap opened.
    Live,
}

pub(crate) const SNAPSHOT_TAIL: i64 = 4 << 20;

/// One message read from the log, reassembled from its fragments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Captured {
    /// Stream position of its first fragment's frame.
    pub position: i64,
    /// Session id.
    pub session_id: i32,
    /// Stream id.
    pub stream_id: i32,
    /// The message bytes, without Aeron's frame headers.
    pub bytes: Vec<u8>,
}

/// The stream, session and optional channel of a passive tap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapRequest {
    /// The stream id.
    pub stream_id: i32,
    /// The session id.
    pub session_id: i32,
    /// The selected row's channel URI. With ids alone, a publication is preferred.
    pub channel: Option<String>,
}

/// What one [`Tap::poll`] read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Batch {
    /// Whole messages, in stream order.
    pub messages: Vec<Captured>,
    /// Bytes of the stream skipped because the driver had cleaned or
    /// overwritten them before the tap read them. Embedded mode: bytes its
    /// driver never received and filled with padding.
    pub skipped: u64,
    /// Fragmented messages lost because a skip cut their fragments, or
    /// because they were longer than [`crate::budget::MESSAGE`] or took the
    /// room another's fragments needed.
    pub broken: u64,
    /// Of [`Batch::broken`], the messages cut for being longer than
    /// [`crate::budget::MESSAGE`] (not for a skip).
    pub oversize: u64,
    /// Messages read but not handed on, because the reader thread's queue
    /// was full ([`Feed`]).
    pub dropped: u64,
    /// Embedded mode: each time the viewer left the stream, and why
    /// ([`crate::embedded::Viewer`]).
    pub left: Vec<String>,
}

impl Batch {
    /// Nothing read and nothing lost.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.messages.is_empty()
            && self.skipped == 0
            && self.broken == 0
            && self.dropped == 0
            && self.left.is_empty()
    }
}

/// Why a stream cannot be tapped.
#[derive(Debug, thiserror::Error)]
pub enum TapError {
    /// No publication or image of that stream on this driver.
    #[error("no stream {stream}{} on this driver; streams here: {}", session.map_or_else(String::new, |s| format!(" session {s}")), if available.is_empty() { "none".to_owned() } else { clean(available) })]
    NoStream {
        /// The stream id asked for.
        stream: i32,
        /// The session id asked for.
        session: Option<i32>,
        /// `stream/session` of every stream that can be tapped.
        available: String,
    },
    /// The stream has several sessions and none was named.
    #[error("stream {stream} has several sessions ({sessions}): name one with --session")]
    Sessions {
        /// The stream id.
        stream: i32,
        /// Its session ids.
        sessions: String,
    },
    /// A file could not be read, or holds values a driver never writes.
    #[error("cannot read {}: {}", clean(.path), clean(.reason))]
    File {
        /// The file.
        path: String,
        /// Why.
        reason: String,
    },
    /// The publication or image has gone (its counter was freed or reused).
    #[error("the stream has closed")]
    Gone,
    /// An incomplete IPC counter scan cannot establish the read floor.
    #[error(
        "{}; cannot establish a safe IPC read floor",
        crate::budget::cut("IPC subscriber scan")
    )]
    PartialIpcScan,
    /// Embedded mode: the channel was refused, or Aeron failed the viewer's
    /// client or subscription ([`crate::embedded::Viewer`]).
    #[error("{}", crate::line(.0))]
    Viewer(String),
    /// A recording's replay has nothing more to give.
    #[error("replayed to position {0}")]
    Replayed(i64),
    /// A recording could not be replayed ([`crate::archive::replay`]).
    #[error("{}", crate::line(.0))]
    Replay(String),
}

/// Which log the tap reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Kind {
    /// An IPC publication on this driver.
    Ipc,
    /// A network publication on this driver.
    Network,
    /// An image this driver receives.
    Image,
}

/// A counter, named so a freed or reused id is noticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CounterRef {
    id: i32,
    type_id: i32,
    registration_id: i64,
}

/// The log's shape, read from its metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Layout {
    /// Term length, bytes.
    pub term_length: i64,
    /// The first term's id.
    pub initial_term_id: i32,
    /// The registration id the log was made for (its file name).
    pub correlation_id: i64,
    /// The publication's term window, bytes (IPC limit = slowest + window).
    pub window: i64,
    /// The stream's MTU: no data frame is longer.
    pub mtu: i64,
}

/// Fragments of one message waiting for the rest, which must start where
/// the last one ended.
#[derive(Debug, Default)]
pub(crate) struct Assembler {
    /// First fragment's position, where the next must start, the bytes so far.
    partial: Option<(i64, i64, Vec<u8>)>,
    /// Messages cut for being longer than the budget since the last
    /// [`Assembler::take_oversize`].
    oversize: u64,
}

impl Assembler {
    /// The count of messages cut for their length, which starts again.
    pub(crate) fn take_oversize(&mut self) -> u64 {
        std::mem::take(&mut self.oversize)
    }

    /// Bytes the message being reassembled takes (its buffer, not only what
    /// is in it: a growing buffer holds up to twice its length).
    pub(crate) fn held(&self) -> usize {
        self.partial
            .as_ref()
            .map_or(0, |(_, _, bytes)| bytes.capacity())
    }

    /// Drop a message being reassembled, counting it in `broken`.
    pub(crate) fn cut(&mut self, broken: &mut u64) {
        if self.partial.take().is_some() {
            *broken += 1;
        }
    }

    /// Take the fragment at `at` (the next frame starts at `next`); returns
    /// a whole message and its position when this completes one. A fragment
    /// that does not continue the one before is never joined to it.
    pub(crate) fn push(
        &mut self,
        (at, next): (i64, i64),
        flags: u8,
        payload: Vec<u8>,
        broken: &mut u64,
    ) -> Option<(i64, Vec<u8>)> {
        if flags & BEGIN != 0 {
            self.cut(broken);
            if flags & END != 0 {
                return Some((at, payload));
            }
            self.partial = Some((at, next, payload));
            return None;
        }
        // A middle or last fragment with no first one: its start was skipped.
        let (first, expected, mut bytes) = self.partial.take()?;
        if at != expected {
            *broken += 1;
            return None;
        }
        if bytes.len() + payload.len() > crate::budget::MESSAGE {
            *broken += 1;
            self.oversize += 1;
            return None;
        }
        bytes.extend_from_slice(&payload);
        if flags & END != 0 {
            // What goes on to the queue and the list takes only its length.
            bytes.shrink_to_fit();
            return Some((first, bytes));
        }
        self.partial = Some((first, next, bytes));
        None
    }
}

/// The [`Assembler`]s of the sessions of one stream, which together hold at
/// most [`crate::budget::ASSEMBLY`] bytes: a fragment that would take them
/// past it cuts the message that has waited longest (a session that stopped
/// mid-message must not keep the room from the ones still sending). A
/// session with nothing half-done has no entry.
#[derive(Debug, Default)]
pub(crate) struct Assemblers {
    /// Each session's half-done message, and the turn it was last added to.
    by_session: HashMap<i32, (Assembler, u64)>,
    held: usize,
    turn: u64,
    /// Messages cut for being longer than the budget since the last
    /// [`Assemblers::take_oversize`].
    oversize: u64,
}

impl Assemblers {
    /// The count of messages cut for their length, which starts again.
    pub(crate) fn take_oversize(&mut self) -> u64 {
        std::mem::take(&mut self.oversize)
    }

    /// Bytes of the messages being reassembled, in all sessions.
    #[cfg(test)]
    pub(crate) const fn held(&self) -> usize {
        self.held
    }

    /// Sessions with a message half-done.
    #[cfg(test)]
    pub(crate) fn sessions(&self) -> usize {
        self.by_session.len()
    }

    /// [`Assembler::push`] for `session`.
    pub(crate) fn push(
        &mut self,
        session: i32,
        place: (i64, i64),
        flags: u8,
        payload: Vec<u8>,
        broken: &mut u64,
    ) -> Option<(i64, Vec<u8>)> {
        self.turn += 1;
        let (assembler, last) = self.by_session.entry(session).or_default();
        let before = assembler.held();
        let whole = assembler.push(place, flags, payload, broken);
        self.oversize += assembler.take_oversize();
        let after = assembler.held();
        *last = self.turn;
        self.held = self.held - before + after;
        if after == 0 {
            self.by_session.remove(&session);
        }
        while self.held > crate::budget::ASSEMBLY {
            // The longest waiting; the one just added is the last to go.
            let Some(oldest) = self
                .by_session
                .iter()
                .min_by_key(|(_, (_, turn))| *turn)
                .map(|(s, _)| *s)
            else {
                break;
            };
            if let Some((mut a, _)) = self.by_session.remove(&oldest) {
                self.held -= a.held();
                a.cut(broken);
            }
        }
        whole
    }

    /// Cut every message half-done, counting each in `broken`.
    pub(crate) fn cut(&mut self, broken: &mut u64) {
        for (assembler, _) in self.by_session.values_mut() {
            assembler.cut(broken);
        }
        self.by_session.clear();
        self.held = 0;
    }
}

/// How long a zero frame below the head must stay zero before it counts as
/// cleaned, rather than claimed and not yet written.
const ZERO_GRACE: Duration = Duration::from_millis(10);
/// How often the tap re-checks the driver (restart) and the subscribers.
const RECHECK: Duration = Duration::from_secs(1);
/// Counter records one read of the IPC subscriber scan takes.
const SCAN_BLOCK: usize = 64;
/// The most counter records one IPC subscriber scan walks (32 MiB of
/// metadata, 1,024 block reads); a longer table makes the scan partial.
const MAX_SCAN_RECORDS: u64 = 65_536;
/// The most subscribers of one IPC stream the tap follows: every poll reads
/// each one's position.
const MAX_SUBSCRIBERS: usize = 256;
const _: () = assert!(
    SCAN_BLOCK * RECORD_BYTES + 2 * MAX_SUBSCRIBERS * size_of::<CounterRef>()
        <= crate::budget::TAP_SCAN
);
/// `cnc.dat` offset of the driver's start time (`aeron_cnc_metadata_t`).
const CNC_START_TIMESTAMP: u64 = 32;
/// Subscriber position counter type, and where a counter record keeps its
/// key's session id, stream id, channel length and channel
/// (`aeron_stream_position_counter_key_layout_t`, key at record offset 16).
const SUBSCRIBER_POSITION: i32 = 4;
const KEY_SESSION: usize = 24;
const KEY_STREAM: usize = 28;
const KEY_CHANNEL_LENGTH: usize = 32;
const KEY_CHANNEL: usize = 36;
/// Offsets within `aeron_counter_value_descriptor_t`.
const VALUE_REGISTRATION: usize = 8;
const VALUE_REFERENCE: usize = 24;
/// Bytes a join scan reads at most, looking for a stream's first frame.
const JOIN_SCAN: i64 = 16 << 20;
/// Bytes of it held at a time ([`crate::budget::POLL`]).
const SCAN_CHUNK: usize = crate::budget::POLL;

/// A frame read from the log.
enum Frame {
    /// Nothing written yet (or cleaned): length 0.
    Empty,
    /// A frame being written: negative length.
    Pending,
    /// A header that does not belong at this position: lapped, or damaged.
    Bad,
    /// A padding frame of this aligned length.
    Pad(i64),
    /// A data frame: aligned length, flags, payload, and where its header
    /// was copied from ([`Piece`] index, offset in it).
    Data(i64, u8, Vec<u8>, (usize, usize)),
}

/// A data frame a poll has copied out: its position, the position after it,
/// flags, payload, and the piece and offset it was taken from.
type Taken = (i64, i64, u8, Vec<u8>, (usize, usize));
/// Bytes one read of a term takes at most.
const CHUNK: usize = 64 << 10;
/// Bytes the first read of a poll takes at least: one page, so a poll with
/// nothing new costs one small read.
const CHUNK_MIN: usize = 4 << 10;

/// A stretch of a term copied out of the log by one read, from which the
/// frames in it are parsed; the headers parsed are read again after the poll
/// to see that none changed under the copy.
#[derive(Debug)]
struct Piece {
    file_at: u64,
    bytes: Vec<u8>,
    /// Offsets in `bytes` of the headers of the data frames taken from it.
    headers: Vec<usize>,
}

/// A passive reader of one stream's log file.
#[derive(Debug)]
pub struct Tap {
    label: String,
    log_path: PathBuf,
    log: Held,
    cnc: Held,
    kind: Kind,
    layout: Layout,
    bits: u32,
    head: CounterRef,
    limit: Option<CounterRef>,
    values_at: u64,
    records_at: u64,
    metadata_slots: u64,
    slots: i64,
    position: i64,
    assembler: Assembler,
    zero_at: Option<(i64, Instant)>,
    session_id: i32,
    stream_id: i32,
    /// IPC: this stream's subscriber position counters, refreshed every
    /// [`RECHECK`].
    subscribers: Vec<CounterRef>,
    incomplete_scan: bool,
    cnc_path: PathBuf,
    start_ms: i64,
    checked: Instant,
    /// What this poll has copied out of the log.
    pieces: Vec<Piece>,
    /// The head as this poll read it: how far ahead of a frame to copy.
    head_now: i64,
}

pub(crate) fn le_i32(b: &[u8], at: usize) -> i32 {
    let mut a = [0; 4];
    if let Some(s) = b.get(at..at + 4) {
        a.copy_from_slice(s);
    }
    i32::from_le_bytes(a)
}

pub(crate) fn le_i64(b: &[u8], at: usize) -> i64 {
    let mut a = [0; 8];
    if let Some(s) = b.get(at..at + 8) {
        a.copy_from_slice(s);
    }
    i64::from_le_bytes(a)
}

/// Fill `buf` from `file` at `at`: one `pread`, which moves no file offset.
#[cfg(unix)]
pub(crate) fn read_at(file: &File, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, at)
}

#[cfg(not(unix))]
pub(crate) fn read_at(mut file: &File, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(buf)
}

/// Open `path` read-only without following a symbolic link and without
/// waiting for a FIFO's writer.
///
/// # Errors
///
/// What the open said, as an errno.
#[cfg(unix)]
pub(crate) fn open_nofollow(path: &Path) -> rustix::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::OFlags;
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    rustix::fs::open(path, flags, rustix::fs::Mode::empty())
}

/// Open the driver's file at `path` for reading, never through a symbolic
/// link, never waiting for a FIFO's writer, and only if it is a regular file.
///
/// # Errors
///
/// The reason, as an I/O error: a link, a file that is not a regular one, or
/// whatever the open said.
pub(crate) fn open_regular(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    let file = {
        match open_nofollow(path) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::LOOP) => {
                return Err(std::io::Error::other(
                    "a symbolic link (refused: a driver's files are read where they are)",
                ));
            }
            Err(e) => return Err(e.into()),
        }
    };
    #[cfg(not(unix))]
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// What a file is, so one reopened by its path is known to be the same one.
#[cfg(unix)]
fn file_id(m: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt as _;
    (m.dev(), m.ino())
}

#[cfg(not(unix))]
fn file_id(m: &std::fs::Metadata) -> (u64, u64) {
    (0, m.len())
}

/// A driver's file, open only while it is read.
///
/// [`Held::close`] it before any write that can block: a file the driver has
/// deleted keeps its shared memory until the last reader closes it.
#[derive(Debug)]
pub(crate) struct Held {
    path: PathBuf,
    id: (u64, u64),
    file: Option<File>,
    /// Times the file was opened again after being closed.
    reopened: u64,
    /// Reads made through [`Held::read`]: one system call each.
    reads: u64,
}

impl Held {
    pub(crate) fn new(path: &Path, file: File) -> std::io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            id: file_id(&file.metadata()?),
            file: Some(file),
            reopened: 0,
            reads: 0,
        })
    }

    /// How many reads were made through [`Held::read`].
    pub(crate) const fn reads(&self) -> u64 {
        self.reads
    }

    /// How many times the file was opened again after being closed.
    pub(crate) const fn reopened(&self) -> u64 {
        self.reopened
    }

    /// The file, opened again if it was closed.
    ///
    /// `NotFound` when it has been deleted, or another file has its name.
    pub(crate) fn get(&mut self) -> std::io::Result<&mut File> {
        let file = if let Some(file) = self.file.take() {
            file
        } else {
            let gone = || std::io::Error::from(std::io::ErrorKind::NotFound);
            // Opened without following a link or waiting on a FIFO.
            let file = open_regular(&self.path)?;
            if file_id(&file.metadata()?) != self.id {
                return Err(gone());
            }
            self.reopened += 1;
            file
        };
        Ok(self.file.insert(file))
    }

    pub(crate) fn close(&mut self) {
        self.file = None;
    }

    /// `len` bytes at `at`: [`TapError::Gone`] when the file has gone.
    pub(crate) fn read(&mut self, at: u64, buf: &mut [u8]) -> Result<(), TapError> {
        self.reads += 1;
        self.get()
            .and_then(|file| read_at(file, at, buf))
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    TapError::Gone
                } else {
                    TapError::File {
                        path: self.path.display().to_string(),
                        reason: e.to_string(),
                    }
                }
            })
    }
}

const fn power_of_two_in(v: i64, min: i64, max: i64) -> bool {
    v >= min && v <= max && v.count_ones() == 1
}

impl Tap {
    /// Open the log of stream `stream_id` (and `session_id`, if given) in
    /// the driver whose aeron directory is `dir`, as `snapshot` (a read of
    /// that driver) lists it. A publication on this driver is preferred to
    /// an image of the same session.
    ///
    /// # Errors
    ///
    /// [`TapError::NoStream`] or [`TapError::Sessions`] when the stream is
    /// not there or not one session; [`TapError::File`] when its log or
    /// `cnc.dat` cannot be read or holds values a driver never writes;
    /// [`TapError::Gone`] when its counter has already been freed.
    pub fn open(
        dir: &Path,
        snapshot: &Snapshot,
        stream_id: i32,
        session_id: Option<i32>,
        start: Start,
    ) -> Result<Self, TapError> {
        Self::open_matching(dir, snapshot, stream_id, session_id, None, start)
    }

    /// Open a passive tap as in [`Self::open`], with an optional channel URI
    /// to match the selected row's channel identity.
    ///
    /// # Errors
    ///
    /// As in [`Self::open`]. An absent channel match returns [`TapError::NoStream`].
    pub fn open_matching(
        dir: &Path,
        snapshot: &Snapshot,
        stream_id: i32,
        session_id: Option<i32>,
        channel: Option<&str>,
        start: Start,
    ) -> Result<Self, TapError> {
        let (key, kind, head, limit) = find(snapshot, stream_id, session_id, channel)?;
        let log_path = log_file(dir, &key, kind);
        let file_error = |path: &Path, reason: String| TapError::File {
            path: path.display().to_string(),
            reason,
        };
        let log = open_regular(&log_path).map_err(|e| file_error(&log_path, e.to_string()))?;
        let layout = read_layout(&log).map_err(|r| file_error(&log_path, r))?;
        if layout.correlation_id != key.registration_id {
            return Err(file_error(
                &log_path,
                format!(
                    "its metadata names registration id {}, not {}",
                    layout.correlation_id, key.registration_id
                ),
            ));
        }
        let log = Held::new(&log_path, log).map_err(|e| file_error(&log_path, e.to_string()))?;
        let cnc_path = dir.join("cnc.dat");
        let cnc = open_regular(&cnc_path)
            .and_then(|f| Held::new(&cnc_path, f))
            .map_err(|e| file_error(&cnc_path, e.to_string()))?;
        let d = &snapshot.driver;
        let len = |v: i32| u64::try_from(v).unwrap_or(0);
        let records_at = CNC_HEADER + len(d.to_driver_buffer) + len(d.to_clients_buffer);
        let values_at = records_at + len(d.counter_metadata_buffer);
        let slots = i64::try_from(
            (len(d.counter_values_buffer) / VALUE).min(len(d.counter_metadata_buffer) / RECORD),
        )
        .unwrap_or(0);
        let label = clean(&format!(
            "stream {} session {} {} ({})",
            key.stream_id,
            key.session_id,
            key.channel,
            match kind {
                Kind::Ipc | Kind::Network => "publication",
                Kind::Image => "image",
            }
        ));
        let mut tap = Self {
            label,
            log_path,
            log,
            cnc,
            kind,
            bits: layout.term_length.trailing_zeros(),
            layout,
            head,
            limit,
            values_at,
            records_at,
            metadata_slots: len(d.counter_metadata_buffer) / RECORD,
            slots,
            position: 0,
            assembler: Assembler::default(),
            zero_at: None,
            session_id: key.session_id,
            stream_id: key.stream_id,
            subscribers: Vec::new(),
            incomplete_scan: false,
            cnc_path,
            start_ms: d.start_ms,
            checked: Instant::now(),
            pieces: Vec::new(),
            head_now: 0,
        };
        if kind == Kind::Ipc {
            tap.subscribers = tap.ipc_subscribers()?;
        }
        let (head_now, floor) = tap.bounds()?;
        tap.position = match start {
            Start::Live => head_now,
            Start::Snapshot => tap.first_snapshot_frame(head_now, floor)?,
            Start::Retained if kind == Kind::Ipc => tap.resync_point(head_now, floor),
            Start::Retained => {
                let from = tap.resync_point(head_now, floor);
                tap.first_frame(from, head_now)?
            }
        };
        tap.release();
        Ok(tap)
    }

    fn first_snapshot_frame(&mut self, head: i64, floor: i64) -> Result<i64, TapError> {
        let mut from = head.saturating_sub(SNAPSHOT_TAIL).max(floor).max(0);
        let mask = self.layout.term_length - 1;
        for _ in 0..PARTITIONS {
            if from >= head {
                break;
            }
            let found = self.first_frame(from, head)?;
            if found < head {
                return Ok(found);
            }
            from = (from | mask).saturating_add(1);
        }
        Ok(head)
    }

    /// The first frame at or after `from` and below `head`, within `from`'s
    /// term: where a stream joined mid-term (an image) starts. Before it
    /// the log is zeros that were never written, not data that was cleaned.
    /// `head` when there is none to find.
    fn first_frame(&mut self, from: i64, head: i64) -> Result<i64, TapError> {
        let term = self.layout.term_length;
        let end = head
            .min((from | (term - 1)) + 1)
            .min(from.saturating_add(JOIN_SCAN));
        if end <= from {
            return Ok(head.max(from));
        }
        let count = from >> self.bits;
        let offset = from & (term - 1);
        let file_at = u64::try_from((count % PARTITIONS) * term + offset).unwrap_or(0);
        #[allow(clippy::cast_possible_truncation)]
        let term_id = self.layout.initial_term_id.wrapping_add(count as i32);
        let step = usize::try_from(ALIGN).unwrap_or(32);
        let total = usize::try_from(end - from).unwrap_or(0);
        // One chunk of the scan at a time (a header may begin in the last
        // aligned place of a chunk, so each read goes on past it), so that
        // the scan never holds more than a poll's worth.
        let mut chunk = vec![0_u8; SCAN_CHUNK + HEADER];
        let mut at = 0;
        while at < total {
            let n = (total - at).min(SCAN_CHUNK);
            let buf = &mut chunk[..n + HEADER];
            self.log
                .read(file_at + u64::try_from(at).unwrap_or(0), buf)?;
            let found = (0..n).step_by(step).find(|&i| {
                let o = offset + i64::try_from(at + i).unwrap_or(0);
                le_i32(buf, i) > 0
                    && i64::from(le_i32(buf, i + 8)) == o
                    && le_i32(buf, i + 20) == term_id
            });
            if let Some(i) = found {
                return Ok(from + i64::try_from(at + i).unwrap_or(0));
            }
            at += n;
        }
        Ok(head)
    }

    /// The live subscriber position counters of this IPC stream, read from
    /// the counter records up to the first unused one.
    fn ipc_subscribers(&mut self) -> Result<Vec<CounterRef>, TapError> {
        let mut found = Vec::new();
        // One read per block of records. The scan's work is bounded twice:
        // by `MAX_SCAN_RECORDS` records, and by `MAX_SUBSCRIBERS` kept ones
        // (each poll reads every one). Past either it is partial.
        let mut block = vec![0_u8; SCAN_BLOCK * RECORD_BYTES];
        let mut first = 0_u64;
        while first < self.metadata_slots {
            if first >= MAX_SCAN_RECORDS {
                return Err(TapError::PartialIpcScan);
            }
            let count = (self.metadata_slots.min(MAX_SCAN_RECORDS) - first).min(SCAN_BLOCK as u64);
            let bytes = usize::try_from(count).unwrap_or(0) * RECORD_BYTES;
            self.cnc
                .read(self.records_at + first * RECORD, &mut block[..bytes])?;
            let (records, _) = block[..bytes].as_chunks::<RECORD_BYTES>();
            for (n, record) in records.iter().enumerate() {
                let id = first + n as u64;
                match le_i32(record, 0) {
                    0 => return Ok(found),
                    ALLOCATED => {}
                    _ => continue,
                }
                let length = usize::try_from(le_i32(record, KEY_CHANNEL_LENGTH)).unwrap_or(0);
                let channel = record.get(KEY_CHANNEL..KEY_CHANNEL + length.min(IPC_PREFIX.len()));
                if le_i32(record, 4) == SUBSCRIBER_POSITION
                    && le_i32(record, KEY_SESSION) == self.session_id
                    && le_i32(record, KEY_STREAM) == self.stream_id
                    && channel == Some(IPC_PREFIX.as_bytes())
                {
                    if id >= u64::try_from(self.slots).unwrap_or(0)
                        || found.len() >= MAX_SUBSCRIBERS
                    {
                        return Err(TapError::PartialIpcScan);
                    }
                    found.push(CounterRef {
                        id: i32::try_from(id).unwrap_or(i32::MAX),
                        type_id: SUBSCRIBER_POSITION,
                        registration_id: le_i64(record, 16),
                    });
                }
            }
            first += count;
        }
        Ok(found)
    }

    /// Every [`RECHECK`]: a driver restarted in the same directory (a new
    /// `cnc.dat`, so this one is dead) ends the tap; IPC subscribers that
    /// joined since are found.
    fn recheck(&mut self) -> Result<(), TapError> {
        if self.checked.elapsed() < RECHECK {
            return Ok(());
        }
        let mut start = [0_u8; 8];
        let same = open_regular(&self.cnc_path)
            .and_then(|f| read_at(&f, CNC_START_TIMESTAMP, &mut start))
            .is_ok_and(|()| i64::from_le_bytes(start) == self.start_ms);
        if !same {
            return Err(TapError::Gone);
        }
        if self.kind == Kind::Ipc {
            self.subscribers = self.ipc_subscribers()?;
        }
        self.checked = Instant::now();
        Ok(())
    }

    /// How many reads of the log and `cnc.dat` this tap has made, each one
    /// system call: what a poll costs the machine, for tests and diagnostics.
    #[must_use]
    pub const fn file_reads(&self) -> u64 {
        self.log.reads() + self.cnc.reads()
    }

    /// What is tapped: stream, session, channel, publication or image.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// When the driver tapped started: another start time is another driver.
    #[cfg(feature = "cli")]
    pub(crate) const fn driver_start_ms(&self) -> i64 {
        self.start_ms
    }

    /// The stream id and session id tapped.
    #[must_use]
    pub const fn ids(&self) -> (i32, i32) {
        (self.stream_id, self.session_id)
    }

    /// The log file read.
    #[must_use]
    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// The log's shape.
    #[must_use]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    /// Which log is read.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// The next stream position the tap reads.
    #[must_use]
    pub const fn position(&self) -> i64 {
        self.position
    }

    /// The stream's head now: how far the tap can read.
    ///
    /// # Errors
    ///
    /// As [`Tap::poll`].
    pub fn head(&mut self) -> Result<i64, TapError> {
        let result = self.counter(self.head);
        self.release();
        result
    }

    /// Close the driver's files until the next read.
    ///
    /// Call it before writing out what a poll returned: a write can block for
    /// as long as its reader likes, and a log the driver has meanwhile
    /// deleted keeps its shared memory while this holds it open.
    pub fn release(&mut self) {
        self.log.close();
        self.cnc.close();
    }

    /// A counter's value, checked against the identity of the position.
    fn counter(&mut self, c: CounterRef) -> Result<i64, TapError> {
        let id = i64::from(c.id);
        if id < 0 || id >= self.slots {
            return Err(TapError::Gone);
        }
        let id = u64::try_from(id).unwrap_or(0);
        let value_at = self.values_at + id * VALUE;
        if c.type_id == SUBSCRIBER_POSITION {
            // Aeron resets the ids on reuse. The registration names the
            // subscription, and the reference names the linked publication,
            // since a single subscription can link to multiple publications.
            // Read them with the position to keep one read per subscriber.
            let mut slot = [0_u8; VALUE_REFERENCE + 8];
            self.cnc.read(value_at, &mut slot)?;
            if le_i64(&slot, VALUE_REGISTRATION) != c.registration_id
                || le_i64(&slot, VALUE_REFERENCE) != self.head.registration_id
            {
                return Err(TapError::Gone);
            }
            return Self::checked_position(c, le_i64(&slot, 0));
        }

        let mut record = [0_u8; 24];
        self.cnc.read(self.records_at + id * RECORD, &mut record)?;
        if le_i32(&record, 0) != ALLOCATED
            || le_i32(&record, 4) != c.type_id
            || le_i64(&record, 16) != c.registration_id
        {
            return Err(TapError::Gone);
        }
        let mut value = [0_u8; 8];
        self.cnc.read(value_at, &mut value)?;
        Self::checked_position(c, i64::from_le_bytes(value))
    }

    fn checked_position(c: CounterRef, value: i64) -> Result<i64, TapError> {
        if value < 0 {
            return Err(TapError::File {
                path: "cnc.dat".into(),
                reason: format!("counter {} holds a negative position {value}", c.id),
            });
        }
        Ok(value)
    }

    /// The head, and the floor: data below the floor may be cleaned.
    ///
    /// IPC (`aeron_ipc_publication_update_pub_pos_and_lmt`): when the slowest
    /// subscriber has moved more than the trip gain (a window / 8) past the
    /// last clean, the driver cleans up to it and only then raises the limit
    /// to it plus the window. So the completed cleans end at `limit -
    /// window`, and a clean in progress is possible only once the slowest
    /// subscriber (read now; positions only grow, and the driver read them
    /// before cleaning) is more than the gain past that: then the floor is
    /// that subscriber. With no subscriber the driver sets the limit first
    /// and cleans up to it, so the floor is the limit. Network streams and
    /// images clean a term behind a position at or below the head.
    fn bounds(&mut self) -> Result<(i64, i64), TapError> {
        let head = self.counter(self.head)?;
        let floor = match self.limit {
            Some(limit) => {
                let limit = self.counter(limit)?;
                let mut slowest: Option<i64> = None;
                for i in 0..self.subscribers.len() {
                    let s = self.subscribers[i];
                    match self.counter(s) {
                        Ok(p) => slowest = Some(slowest.map_or(p, |m| m.min(p))),
                        // A subscriber that has left no longer holds the floor.
                        Err(TapError::Gone) => {}
                        Err(e) => return Err(e),
                    }
                }
                let cleaned = limit.saturating_sub(self.layout.window);
                let gain = self.layout.window / 8;
                match slowest {
                    None => limit,
                    Some(s) if s > cleaned.saturating_add(gain) => s,
                    Some(_) => cleaned,
                }
            }
            None => head.saturating_sub(self.layout.term_length),
        };
        Ok((head, floor.max(0)))
    }

    /// A frame boundary at or above the floor to start reading from: for
    /// IPC the floor itself (a subscriber's position, or the limit), else
    /// the start of the head's term.
    const fn resync_point(&self, head: i64, floor: i64) -> i64 {
        match self.kind {
            Kind::Ipc => floor,
            Kind::Network | Kind::Image => head & !(self.layout.term_length - 1),
        }
    }

    fn jump(&mut self, to: i64, batch: &mut Batch) {
        if to > self.position {
            batch.skipped = batch
                .skipped
                .saturating_add(u64::try_from(to - self.position).unwrap_or(0));
            self.position = to;
            self.assembler.cut(&mut batch.broken);
        }
        self.zero_at = None;
    }

    /// The frame at stream position `at`.
    fn frame(&mut self, at: i64) -> Result<Frame, TapError> {
        let term = self.layout.term_length;
        let count = at >> self.bits;
        let offset = at & (term - 1);
        let partition = count % PARTITIONS;
        let file_at = u64::try_from(partition * term + offset).unwrap_or(0);
        let (piece, rel) = self.piece(at, file_at, HEADER, term - offset)?;
        let mut header = [0_u8; HEADER];
        header.copy_from_slice(&self.pieces[piece].bytes[rel..rel + HEADER]);
        let length = le_i32(&header, 0);
        if length == 0 {
            return Ok(Frame::Empty);
        }
        if length < 0 {
            return Ok(Frame::Pending);
        }
        let length = i64::from(length);
        // Term ids wrap, as Aeron's `aeron_add_wrap_i32` does.
        #[allow(clippy::cast_possible_truncation)]
        let expected_term = self.layout.initial_term_id.wrapping_add(count as i32);
        let kind = u16::from_le_bytes([header[6], header[7]]);
        if length < i64::try_from(HEADER).unwrap_or(32)
            || length > term - offset
            || i64::from(le_i32(&header, 8)) != offset
            || le_i32(&header, 20) != expected_term
            || !matches!(kind, TYPE_PAD | TYPE_DATA)
        {
            return Ok(Frame::Bad);
        }
        let aligned = (length + ALIGN - 1) & !(ALIGN - 1);
        if kind == TYPE_PAD {
            return Ok(Frame::Pad(aligned));
        }
        // A data frame is never longer than the MTU: a longer one is damage,
        // and is not read (nor allocated for).
        if length > self.layout.mtu {
            return Ok(Frame::Bad);
        }
        let size = usize::try_from(length).unwrap_or(HEADER);
        // The frame's whole length, in the piece (read again when it ran past
        // the end of the one the header came from).
        let (piece, rel) = self.piece(at, file_at, size, term - offset)?;
        let held = &mut self.pieces[piece];
        let payload = held.bytes[rel + HEADER..rel + size].to_vec();
        held.headers.push(rel);
        Ok(Frame::Data(aligned, header[5], payload, (piece, rel)))
    }

    /// The piece that holds `need` bytes of the log at `file_at` (the term's
    /// room is `room` from there), copied with one read when no piece of this
    /// poll holds them; and where in it they start. The copy reaches as far
    /// ahead as the head says there is data, at least [`CHUNK_MIN`] and at
    /// most [`CHUNK`], never past the end of the term.
    fn piece(
        &mut self,
        at: i64,
        file_at: u64,
        need: usize,
        room: i64,
    ) -> Result<(usize, usize), TapError> {
        let end = file_at + u64::try_from(need).unwrap_or(0);
        if let Some((i, p)) = self.pieces.iter().enumerate().next_back()
            && p.file_at <= file_at
            && end <= p.file_at + u64::try_from(p.bytes.len()).unwrap_or(0)
        {
            return Ok((i, usize::try_from(file_at - p.file_at).unwrap_or(0)));
        }
        let ahead = usize::try_from(self.head_now.saturating_sub(at))
            .unwrap_or(0)
            .clamp(CHUNK_MIN, CHUNK);
        let len = ahead
            .max(need)
            .min(usize::try_from(room).unwrap_or(need).max(need));
        let mut bytes = vec![0; len];
        self.log.read(file_at, &mut bytes)?;
        self.pieces.push(Piece {
            file_at,
            bytes,
            headers: Vec::new(),
        });
        Ok((self.pieces.len() - 1, 0))
    }

    /// Read again each piece that a data frame was taken from, and find the
    /// first of `frames` whose header has changed since it was copied: a frame
    /// cleaned or overwritten while the poll read.
    fn changed(&mut self, frames: &[Taken]) -> Result<Option<usize>, TapError> {
        let mut changed: Vec<(usize, usize)> = Vec::new();
        let mut again = Vec::new();
        for (i, p) in self.pieces.iter().enumerate() {
            let (Some(&first), Some(&last)) = (p.headers.iter().min(), p.headers.iter().max())
            else {
                continue;
            };
            // The span of the headers, not the whole piece.
            again.resize(last + HEADER - first, 0);
            self.log
                .read(p.file_at + u64::try_from(first).unwrap_or(0), &mut again)?;
            changed.extend(
                p.headers
                    .iter()
                    .filter(|&&h| again[h - first..h - first + HEADER] != p.bytes[h..h + HEADER])
                    .map(|&h| (i, h)),
            );
        }
        Ok(frames.iter().position(|f| changed.contains(&f.4)))
    }

    /// Read what has arrived since the last poll, up to about `max_bytes`
    /// of the stream, and return the whole messages in it. Never waits: a
    /// frame being written ends the poll, and data the driver has already
    /// cleaned is skipped and counted.
    ///
    /// # Errors
    ///
    /// [`TapError::Gone`] when the stream has closed; [`TapError::File`]
    /// when a file cannot be read.
    pub fn poll(&mut self, max_bytes: usize) -> Result<Batch, TapError> {
        if self.incomplete_scan {
            return Err(TapError::PartialIpcScan);
        }
        let result = self.poll_open(max_bytes);
        self.incomplete_scan = matches!(result, Err(TapError::PartialIpcScan));
        self.release();
        result
    }

    fn poll_open(&mut self, max_bytes: usize) -> Result<Batch, TapError> {
        self.recheck()?;
        let mut batch = Batch::default();
        let (head, floor) = self.bounds()?;
        if self.position < floor {
            let to = self.resync_point(head, floor);
            self.jump(to, &mut batch);
        }
        let budget = i64::try_from(max_bytes).unwrap_or(i64::MAX);
        let start = self.position;
        self.pieces.clear();
        self.head_now = head;
        let mut frames: Vec<Taken> = Vec::new();
        while self.position.saturating_sub(start) < budget {
            match self.frame(self.position)? {
                Frame::Pending => break,
                Frame::Empty => {
                    // Below the head nothing is still to come: a zero frame
                    // there was cleaned. It must stay zero for ZERO_GRACE,
                    // so a frame claimed but not yet written is not taken
                    // for one.
                    if self.position < head {
                        match self.zero_at {
                            Some((at, since)) if at == self.position => {
                                if since.elapsed() >= ZERO_GRACE {
                                    self.jump(head, &mut batch);
                                }
                            }
                            _ => self.zero_at = Some((self.position, Instant::now())),
                        }
                    }
                    break;
                }
                Frame::Bad => {
                    if head > self.position {
                        self.jump(head, &mut batch);
                    }
                    break;
                }
                Frame::Pad(aligned) => self.position = self.position.saturating_add(aligned),
                Frame::Data(aligned, flags, payload, from) => {
                    let next = self.position.saturating_add(aligned);
                    frames.push((self.position, next, flags, payload, from));
                    self.position = next;
                }
            }
        }
        // A frame whose header changed while the poll copied it was cleaned
        // or overwritten: it and what follows it are not trusted.
        if let Some(bad) = self.changed(&frames)? {
            self.position = frames[bad].0;
            frames.truncate(bad);
            if head > self.position {
                self.jump(head, &mut batch);
            }
        }
        if !frames.is_empty() {
            self.zero_at = None;
        }
        // Frames the driver may have cleaned while they were copied are not
        // trusted: the floor read after the copy decides. A poll that took no
        // frame has none to judge, so it does not read the floor again.
        let floor_after = if frames.is_empty() {
            floor
        } else {
            self.bounds()?.1
        };
        for (at, next, flags, payload, _) in frames {
            if at < floor_after {
                batch.skipped = batch
                    .skipped
                    .saturating_add(u64::try_from(next - at).unwrap_or(0));
                self.assembler.cut(&mut batch.broken);
                continue;
            }
            if let Some((position, bytes)) =
                self.assembler
                    .push((at, next), flags, payload, &mut batch.broken)
            {
                batch.messages.push(Captured {
                    position,
                    session_id: self.session_id,
                    stream_id: self.stream_id,
                    bytes,
                });
            }
        }
        batch.oversize += self.assembler.take_oversize();
        Ok(batch)
    }
}

/// The log file of the stream `key` names, a publication's or an image's.
fn log_file(dir: &Path, key: &StreamKey, kind: Kind) -> PathBuf {
    let folder = if kind == Kind::Image {
        "images"
    } else {
        "publications"
    };
    dir.join(folder)
        .join(format!("{}.logbuffer", key.registration_id))
}

/// The log file of stream `stream_id` (and `session_id`, if given) in the
/// driver whose aeron directory is `dir`, as `snapshot` lists it: the file
/// [`Tap::open`] reads, a publication's preferred to an image's.
///
/// # Errors
///
/// [`TapError::NoStream`] or [`TapError::Sessions`] when the stream is not
/// there or not one session; [`TapError::Gone`] for an IPC publication
/// whose limit counter has gone.
pub fn log_path(
    dir: &Path,
    snapshot: &Snapshot,
    stream_id: i32,
    session_id: Option<i32>,
) -> Result<PathBuf, TapError> {
    let (key, kind, _, _) = find(snapshot, stream_id, session_id, None)?;
    Ok(log_file(dir, &key, kind))
}

#[cfg(feature = "cli")]
pub(crate) fn snapshot_log(
    snapshot: &Snapshot,
    stream: i32,
    session: Option<i32>,
    channel: Option<&str>,
) -> Result<(PathBuf, i64, i64), TapError> {
    let (key, kind, head, _) = find(snapshot, stream, session, channel)?;
    let position = snapshot
        .counters
        .iter()
        .find(|counter| counter.id == head.id)
        .ok_or(TapError::Gone)?
        .value;
    Ok((
        log_file(Path::new(""), &key, kind),
        position,
        key.registration_id,
    ))
}

fn stream_heads(snapshot: &Snapshot) -> impl Iterator<Item = (&Counter, &StreamKey)> {
    snapshot.counters.iter().filter_map(|c| {
        c.stream
            .as_ref()
            .filter(|_| matches!(c.type_id, PUBLISHER_POSITION | RECEIVER_POSITION))
            .map(|k| (c, k))
    })
}

/// The stream's key, which log it has, its head counter and (IPC) its
/// publisher limit counter.
fn find(
    snapshot: &Snapshot,
    stream_id: i32,
    session_id: Option<i32>,
    channel: Option<&str>,
) -> Result<(StreamKey, Kind, CounterRef, Option<CounterRef>), TapError> {
    let identity = channel.map(crate::streams::channel_identity);
    let found: Vec<(&Counter, &StreamKey)> = stream_heads(snapshot)
        .filter(|(_, k)| {
            k.stream_id == stream_id
                && session_id.is_none_or(|s| k.session_id == s)
                && identity
                    .as_deref()
                    .is_none_or(|id| crate::streams::channel_identity(&k.channel) == id)
        })
        .collect();
    let mut sessions: Vec<i32> = found.iter().map(|(_, k)| k.session_id).collect();
    sessions.sort_unstable();
    sessions.dedup();
    if sessions.len() > 1 {
        return Err(TapError::Sessions {
            stream: stream_id,
            sessions: sessions
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        });
    }
    let Some(&(counter, key)) = found
        .iter()
        .find(|(c, _)| c.type_id == PUBLISHER_POSITION)
        .or_else(|| found.first())
    else {
        let mut available: Vec<String> = stream_heads(snapshot)
            .map(|(_, k)| format!("{}/{}", k.stream_id, k.session_id))
            .collect();
        available.sort();
        available.dedup();
        return Err(TapError::NoStream {
            stream: stream_id,
            session: session_id,
            available: available.join(", "),
        });
    };
    let kind = match counter.type_id {
        PUBLISHER_POSITION if key.channel.starts_with(IPC_PREFIX) => Kind::Ipc,
        PUBLISHER_POSITION => Kind::Network,
        _ => Kind::Image,
    };
    let named = |c: &Counter| CounterRef {
        id: c.id,
        type_id: c.type_id,
        registration_id: key.registration_id,
    };
    let limit = snapshot
        .counters
        .iter()
        .find(|c| {
            c.type_id == PUBLISHER_LIMIT
                && c.stream
                    .as_ref()
                    .is_some_and(|k| k.registration_id == key.registration_id)
        })
        .map(named)
        .filter(|_| kind == Kind::Ipc);
    if kind == Kind::Ipc && limit.is_none() {
        return Err(TapError::Gone);
    }
    Ok((key.clone(), kind, named(counter), limit))
}

/// Read and check the log metadata (as `aeron_raw_log_map_existing` does).
pub(crate) fn read_layout(log: &File) -> Result<Layout, String> {
    read_layout_meta(log).map(|(layout, _)| layout)
}

/// [`read_layout`], and the metadata bytes it checked, so a caller that
/// needs more fields reads the file once and never sees bytes the checks did
/// not.
pub(crate) fn read_layout_meta(log: &File) -> Result<(Layout, [u8; META_READ]), String> {
    let length = log.metadata().map_err(|e| e.to_string())?.len();
    let min = u64::try_from(PARTITIONS * TERM_MIN).unwrap_or(u64::MAX) + META_LENGTH;
    if length < min {
        return Err(format!(
            "{length} bytes is shorter than the smallest log ({min})"
        ));
    }
    let mut meta = [0_u8; META_READ];
    read_at(log, length - META_LENGTH, &mut meta).map_err(|e| e.to_string())?;
    let term_length = i64::from(le_i32(&meta, META_TERM_LENGTH));
    let page = i64::from(le_i32(&meta, META_PAGE_SIZE));
    let window = i64::from(le_i32(&meta, META_WINDOW));
    if !power_of_two_in(term_length, TERM_MIN, TERM_MAX) {
        return Err(format!(
            "term length {term_length} is not a power of two from 64 KiB to 1 GiB"
        ));
    }
    if !power_of_two_in(page, PAGE_MIN, PAGE_MAX) {
        return Err(format!(
            "page size {page} is not a power of two from 4 KiB to 1 GiB"
        ));
    }
    let expected = (PARTITIONS * term_length + 4096 + page - 1) & !(page - 1);
    if i64::try_from(length).ok() != Some(expected) {
        return Err(format!(
            "{length} bytes, but term length {term_length} and page size {page} make {expected}"
        ));
    }
    if window < 0 || window > term_length {
        return Err(format!(
            "term window {window} is outside 0 to the term length"
        ));
    }
    let mtu = i64::from(le_i32(&meta, META_MTU));
    if !(i64::try_from(HEADER).unwrap_or(32)..=MAX_MTU).contains(&mtu) {
        return Err(format!("MTU {mtu} is outside 32 to {MAX_MTU} bytes"));
    }
    let layout = Layout {
        term_length,
        initial_term_id: le_i32(&meta, META_INITIAL_TERM_ID),
        correlation_id: le_i64(&meta, META_CORRELATION_ID),
        // A network publication's window is not used (its floor is a term
        // behind the head); 0 there would not matter.
        window,
        mtu,
    };
    Ok((layout, meta))
}

/// Reader threads that were told to stop and may still be running.
///
/// A replay or a listing that was still connecting sees the stop between the
/// polls of its session's connect and ends without using the session (a wait
/// for the driver to answer is not interrupted, and ends first).
///
/// A front end that detaches a client keeps these until [`Closing::done`],
/// and says the client is closing until then, instead of waiting for the
/// threads on the screen's own thread.
#[derive(Debug, Default)]
pub struct Closing {
    threads: Vec<JoinHandle<()>>,
}

impl Closing {
    /// The threads of readers just told to stop.
    pub(crate) const fn new(threads: Vec<JoinHandle<()>>) -> Self {
        Self { threads }
    }

    /// Whether every thread has ended; those that have are joined.
    pub fn done(&mut self) -> bool {
        let (ended, running): (Vec<_>, Vec<_>) = std::mem::take(&mut self.threads)
            .into_iter()
            .partition(JoinHandle::is_finished);
        for thread in ended {
            let _ = thread.join();
        }
        self.threads = running;
        self.threads.is_empty()
    }

    /// Add the threads of `other`.
    pub fn absorb(&mut self, mut other: Self) {
        self.threads.append(&mut other.threads);
    }
}

impl Drop for Closing {
    /// Waits for the threads, at most 2 seconds, then
    /// leaves any that are still running to the process exit.
    ///
    /// A reader still connecting its session sees the stop within a
    /// millisecond of each poll, so it ends well inside the wait. One that is
    /// still waiting for the driver to answer (up to 10 s, not interruptible;
    /// measured) has made no client yet, so abandoning it leaves nothing open
    /// on the driver; waiting it out would hang the exit instead. A reader
    /// already inside a request on an open session ends when that request
    /// returns (bounded by the archive client's own message timeout, not
    /// measured here); quitting first leaves that session to the archive's
    /// timeout.
    fn drop(&mut self) {
        let until = Instant::now() + REPLAY_JOIN;
        while !self.done() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A tap read every millisecond on a thread of its own, into a queue bounded
/// in batches and in bytes.
///
/// A front end that draws slowly loses messages (counted in
/// [`Batch::dropped`]), never the publisher; a replay's feed
/// ([`Feed::replay`]) waits instead and loses none. Dropping the feed stops
/// the thread.
#[derive(Debug)]
pub struct Feed {
    label: String,
    rx: Receiver<Result<Batch, TapError>>,
    stop: Arc<AtomicBool>,
    /// Set by the reader thread when it dies of a panic, until reported.
    died: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Batches one [`Feed::drain`] takes at most.
    most: usize,
    /// What the queued batches weigh ([`weight`]).
    queued: Arc<AtomicUsize>,
    /// How long dropping the feed waits for its thread, or for ever.
    join_within: Option<Duration>,
}

/// How long dropping a replay's feed waits for its reader thread.
const REPLAY_JOIN: Duration = Duration::from_secs(2);

/// Bytes the queue holds at most, but for the first batch ([`crate::budget`]).
const QUEUE_BYTES: usize = crate::budget::QUEUE;

/// What a batch costs queued: its messages' bytes, and a little each.
fn weight(item: &Result<Batch, TapError>) -> usize {
    item.as_ref()
        .map_or(0, |b| b.messages.iter().map(|m| m.bytes.len() + 64).sum())
}

/// Sets its flag when the thread that holds it is unwinding from a panic.
struct Unwinding(Arc<AtomicBool>);

impl Drop for Unwinding {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(true, Ordering::Relaxed);
        }
    }
}

/// Batches the reader thread holds for the front end.
const QUEUE: usize = 64;
/// Batches one drain of a waiting feed takes: about 4 MiB of stream.
const WAITING_DRAIN: usize = 4;
/// Stream bytes one poll reads at most.
const POLL_BYTES: usize = crate::budget::POLL;
/// The longest a reader thread rests after a poll that found data.
const REST_MAX: Duration = Duration::from_millis(100);

/// What the reader thread does when the front end's queue is full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Full {
    /// Count the batch as dropped: a live stream does not wait.
    Drop,
    /// Wait for room, for at most this long: a replay's publisher is the
    /// tool's own, but a front end that takes nothing for that long has
    /// stalled, and the replay it holds on the archive ends.
    Wait(Duration),
}

/// How long a replay's reader waits for a front end that takes nothing
/// before it gives the replay up.
const REPLAY_STALL: Duration = Duration::from_secs(30);

/// Queue `item`; with [`Full::Wait`], wait for room until the feed is dropped
/// (which sets `stopped`, so a wait never blocks the drop).
fn send(
    tx: &SyncSender<Result<Batch, TapError>>,
    mut item: Result<Batch, TapError>,
    full: Full,
    stopped: &AtomicBool,
    queued: &AtomicUsize,
    mut check_waiting: impl FnMut() -> Result<(), TapError>,
) -> Result<(), TrySendError<Result<Batch, TapError>>> {
    const CHECK_EVERY: Duration = Duration::from_millis(100);
    let size = weight(&item);
    let started = Instant::now();
    let mut next_check = started + CHECK_EVERY;
    loop {
        let held = queued.load(Ordering::Relaxed);
        let sent = if held > 0 && held.saturating_add(size) > QUEUE_BYTES {
            Err(TrySendError::Full(item))
        } else {
            // Counted before the send, so a drain never takes more than is there.
            queued.fetch_add(size, Ordering::Relaxed);
            tx.try_send(item).inspect_err(|_| {
                queued.fetch_sub(size, Ordering::Relaxed);
            })
        };
        match sent {
            Err(TrySendError::Full(again))
                if matches!(full, Full::Wait(limit) if started.elapsed() < limit)
                    && !stopped.load(Ordering::Relaxed) =>
            {
                item = again;
                if Instant::now() >= next_check {
                    if let Err(error) = check_waiting() {
                        return Err(TrySendError::Full(Err(error)));
                    }
                    next_check = Instant::now() + CHECK_EVERY;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            other => return other,
        }
    }
}

impl Feed {
    /// Start reading `tap` on its own thread.
    #[must_use]
    pub fn spawn(mut tap: Tap) -> Self {
        let label = tap.label().to_owned();
        Self::run(label, Full::Drop, move || Ok(move |n| tap.poll(n)))
    }

    /// Replay what `wanted` asks of recording `id` from `control`'s archive,
    /// through a client on the driver in `dir`, on its own thread
    /// ([`crate::archive::replay`]). The session is made on that thread; a
    /// failure to make it is the feed's last word.
    #[must_use]
    pub fn replay(
        dir: &Path,
        control: crate::archive::Control,
        id: i64,
        wanted: crate::archive::replay::Wanted,
    ) -> Self {
        let label = format!("recording {id} replay");
        #[cfg(feature = "archive")]
        {
            let dir = dir.to_path_buf();
            Self::start_until_stopped(label, Full::Wait(REPLAY_STALL), true, move |stop| {
                let failed = |e: crate::archive::ArchiveError| TapError::Replay(e.to_string());
                let session = crate::archive::Online::connect_until(
                    &dir,
                    &control,
                    Duration::from_secs(10),
                    stop,
                )
                .map_err(failed)?;
                // Closed while it connected: no replay is asked of the archive.
                if stop.load(Ordering::Relaxed) {
                    return Err(TapError::Replay(
                        "the client was closed before the replay started".into(),
                    ));
                }
                let mut replay = session.replay(id, wanted).map_err(failed)?;
                Ok(move |n| {
                    if n == 0 {
                        replay.check_driver()?;
                        Ok(Batch::default())
                    } else {
                        replay.poll(n)
                    }
                })
            })
        }
        #[cfg(not(feature = "archive"))]
        {
            let _ = (dir, control, wanted);
            Self::run(label, Full::Wait(REPLAY_STALL), || {
                Err::<fn(usize) -> Result<Batch, TapError>, _>(TapError::Replay(
                    crate::archive::NO_READER.into(),
                ))
            })
        }
    }

    /// Embedded mode: join stream `stream` on channel `uri` through the
    /// embedded driver in `dir`, on its own thread
    /// ([`crate::embedded::Viewer`]). The client and subscription are made
    /// on that thread; a failure to make them is the feed's last word.
    #[must_use]
    pub fn viewer(dir: &Path, uri: &str, stream: i32, session: Option<i32>) -> Self {
        let (dir, uri) = (dir.to_path_buf(), uri.to_owned());
        let label = clean(&format!(
            "stream {stream} {uri} (embedded receiver: can slow a publisher that waits for it)"
        ));
        Self::start(label, Full::Drop, false, move || {
            let mut viewer = crate::embedded::Viewer::open(&dir, &uri, stream, session)?;
            Ok(move |n| viewer.poll(n))
        })
    }

    /// Run `open`, then poll what it returns on a thread of its own, resting
    /// after a poll that found data.
    fn run<P, O>(label: String, full: Full, open: O) -> Self
    where
        P: FnMut(usize) -> Result<Batch, TapError>,
        O: FnOnce() -> Result<P, TapError> + Send + 'static,
    {
        Self::start(label, full, true, open)
    }

    /// [`Feed::run`], resting after a poll that found data only when `rest`.
    fn start<P, O>(label: String, full: Full, rest: bool, open: O) -> Self
    where
        P: FnMut(usize) -> Result<Batch, TapError>,
        O: FnOnce() -> Result<P, TapError> + Send + 'static,
    {
        Self::start_until_stopped(label, full, rest, move |_| open())
    }

    /// [`Feed::start`] where `open` is given the stop flag.
    fn start_until_stopped<P, O>(label: String, full: Full, rest: bool, open: O) -> Self
    where
        P: FnMut(usize) -> Result<Batch, TapError>,
        O: FnOnce(&AtomicBool) -> Result<P, TapError> + Send + 'static,
    {
        let (tx, rx) = sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let died = Arc::new(AtomicBool::new(false));
        let unwinding = Unwinding(Arc::clone(&died));
        let queued = Arc::new(AtomicUsize::new(0));
        let sending = Arc::clone(&queued);
        let thread = std::thread::spawn(move || {
            let _unwinding = unwinding;
            let mut lost = Batch::default();
            let mut poll = match open(&stopped) {
                Ok(p) => p,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    #[cfg(feature = "test-seams")]
                    crate::archive::hold_readers();
                    return;
                }
            };
            let mut ended = None;
            while !stopped.load(Ordering::Relaxed) {
                let began = Instant::now();
                let polled = poll(POLL_BYTES);
                let worked = began.elapsed();
                match polled {
                    Ok(b) if b.is_empty() => std::thread::sleep(Duration::from_millis(1)),
                    Ok(mut b) => {
                        // Rest as long as the poll took (at least a
                        // millisecond, at most a tenth of a second): a stream
                        // that never stops arriving gets about half a core,
                        // and what is not read in time is counted as skipped.
                        // A subscription (the embedded viewer) does not rest:
                        // its position is what a publisher waits for.
                        if rest {
                            std::thread::sleep(worked.clamp(Duration::from_millis(1), REST_MAX));
                        }
                        b.skipped += lost.skipped;
                        b.broken += lost.broken;
                        b.oversize += lost.oversize;
                        b.dropped += lost.dropped;
                        lost.left.append(&mut b.left);
                        b.left = std::mem::take(&mut lost.left);
                        match send(&tx, Ok(b), full, &stopped, &sending, || poll(0).map(drop)) {
                            Ok(()) => lost = Batch::default(),
                            Err(TrySendError::Full(Ok(_))) if let Full::Wait(limit) = full => {
                                // Nothing took a batch for the whole wait: a
                                // stalled screen must not hold the replay (and
                                // the client and archive session) for ever.
                                if !stopped.load(Ordering::Relaxed) {
                                    ended = Some(TapError::Replay(format!(
                                        "stalled: the screen took nothing for {} s, so the replay was closed",
                                        limit.as_secs()
                                    )));
                                }
                                break;
                            }
                            Err(TrySendError::Full(Ok(b))) => {
                                lost.skipped = b.skipped;
                                lost.broken = b.broken;
                                lost.oversize = b.oversize;
                                lost.left = b.left;
                                lost.dropped = b.dropped.saturating_add(
                                    u64::try_from(b.messages.len()).unwrap_or(u64::MAX),
                                );
                            }
                            Err(TrySendError::Full(Err(e))) => {
                                ended = Some(e);
                                break;
                            }
                            Err(_) => return,
                        }
                    }
                    Err(e) => {
                        ended = Some(e);
                        break;
                    }
                }
            }
            // The reader, and the files it holds, go before the last word
            // waits for room: a front end that stalls keeps nothing open.
            drop(poll);
            #[cfg(feature = "test-seams")]
            crate::archive::hold_readers();
            if let Some(e) = ended {
                let _ = send(
                    &tx,
                    Err(e),
                    Full::Wait(Duration::MAX),
                    &stopped,
                    &sending,
                    || Ok(()),
                );
            }
        });
        Self {
            label,
            rx,
            stop,
            died,
            thread: Some(thread),
            // A feed that waits keeps the rest for the next call, so its
            // caller does bounded work each time. One that drops is emptied:
            // what stayed queued would be lost.
            most: match full {
                Full::Wait(_) => WAITING_DRAIN,
                Full::Drop => usize::MAX,
            },
            queued,
            // A replay's reader may be connecting, which never looks at the
            // stop flag (up to about 30 s): the screen thread waits only so
            // long, and the thread ends on its own timeouts.
            join_within: matches!(full, Full::Wait(_)).then_some(REPLAY_JOIN),
        }
    }

    /// What is tapped.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Tell the reader to stop and hand back its thread without waiting for
    /// it, so the screen's thread never waits on a reader that is still
    /// connecting ([`Closing`]).
    #[must_use]
    pub fn close(mut self) -> Closing {
        self.stop.store(true, Ordering::Relaxed);
        Closing::new(self.thread.take().into_iter().collect())
    }

    /// What the thread has read since the last call (a [`Feed::replay`] hands
    /// over a few batches a call and holds its replay back for the rest),
    /// and, once, an error if the thread died of a panic (it would otherwise
    /// read as a stream with nothing to say).
    #[must_use]
    pub fn drain(&self) -> Vec<Result<Batch, TapError>> {
        let mut all: Vec<_> = self.rx.try_iter().take(self.most).collect();
        // Freed only once all are taken, so the reader cannot refill the
        // queue under this drain and make it hand over more than the bound.
        let taken = all.iter().map(weight).sum();
        self.queued.fetch_sub(taken, Ordering::Relaxed);
        if self.died.swap(false, Ordering::Relaxed) {
            all.push(Err(TapError::Viewer(
                "the reader thread stopped after a panic; nothing more will be read".to_owned(),
            )));
        }
        all
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let Some(t) = self.thread.take() else {
            return;
        };
        // Test seam (feature `test-seams`): a reader that is slow to stop, as
        // a replay still connecting is, for a test that the screen is given
        // back before the feeds are waited for.
        #[cfg(feature = "test-seams")]
        if let Some(ms) = std::env::var("ERGO_AERON_TEST_FEED_STOP_MS")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            std::thread::sleep(Duration::from_millis(ms));
        }
        if let Some(within) = self.join_within {
            let until = Instant::now() + within;
            while !t.is_finished() && Instant::now() < until {
                // A reader blocked on a full queue needs room to see the stop.
                self.rx.try_iter().for_each(drop);
                std::thread::sleep(Duration::from_millis(5));
            }
            if !t.is_finished() {
                return;
            }
        }
        let _ = t.join();
    }
}

#[cfg(test)]
mod tests {
    use super::{Assembler, Assemblers, BEGIN, Batch, END, Feed, TapError};
    use std::time::{Duration, Instant};

    /// A reader thread that dies without a last word (a panic) is reported
    /// once by the next drain: a screen or a command must not go on, silent,
    /// as if the stream had nothing to say.
    #[test]
    fn a_reader_thread_that_panics_is_reported_not_silent() {
        let feed = Feed::run("dying".to_owned(), super::Full::Drop, || {
            Ok(|_: usize| -> Result<Batch, TapError> {
                std::panic::resume_unwind(Box::new("died"))
            })
        });
        let until = Instant::now() + Duration::from_secs(5);
        let mut said = Vec::new();
        while said.is_empty() && Instant::now() < until {
            said.extend(feed.drain());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(said.len(), 1, "{said:?}");
        let text = said[0]
            .as_ref()
            .err()
            .map(ToString::to_string)
            .unwrap_or_default();
        assert!(text.contains("reader thread"), "{text}");
        // Once: the thread is gone, and so is the news.
        assert!(feed.drain().is_empty());
    }

    /// Row 8: a stream that never stops arriving does not make the reader
    /// thread a busy loop: it rests as long as it worked, so it uses at most
    /// about half of a core, and takes the rest as skipped data, never waits.
    #[test]
    fn a_reader_that_always_has_data_uses_at_most_about_half_a_core() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let busy = std::sync::Arc::new(AtomicU64::new(0));
        let counted = std::sync::Arc::clone(&busy);
        let feed = Feed::run("endless".to_owned(), super::Full::Drop, move || {
            Ok(move |_: usize| {
                let began = Instant::now();
                // Work: copying and parsing what arrived.
                while began.elapsed() < Duration::from_millis(2) {
                    std::hint::spin_loop();
                }
                counted.fetch_add(
                    u64::try_from(began.elapsed().as_micros()).unwrap_or(0),
                    Ordering::Relaxed,
                );
                Ok(Batch {
                    skipped: 1,
                    ..Batch::default()
                })
            })
        });
        let began = Instant::now();
        std::thread::sleep(Duration::from_millis(1000));
        let used = Duration::from_micros(busy.load(Ordering::Relaxed));
        let spent = began.elapsed();
        drop(feed);
        assert!(
            used.as_secs_f64() <= 0.6 * spent.as_secs_f64(),
            "{used:?} of work in {spent:?}"
        );
    }

    /// The embedded viewer is a real subscription: its position is what a
    /// publisher that waits for its receivers sees, so its reader never rests
    /// after a poll that found data. The passive tap does rest, so the same
    /// stream gets far fewer polls from it.
    #[test]
    fn a_subscription_reader_does_not_rest_but_the_passive_tap_does() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let polls = |rest: bool| {
            let count = std::sync::Arc::new(AtomicU64::new(0));
            let counted = std::sync::Arc::clone(&count);
            let feed = Feed::start("polls".to_owned(), super::Full::Drop, rest, move || {
                Ok(move |_: usize| {
                    counted.fetch_add(1, Ordering::Relaxed);
                    Ok(Batch {
                        skipped: 1,
                        ..Batch::default()
                    })
                })
            });
            std::thread::sleep(Duration::from_millis(500));
            drop(feed);
            count.load(Ordering::Relaxed)
        };
        let resting = polls(true);
        let flat_out = polls(false);
        // A rest is at least a millisecond, so at most about 500 polls.
        assert!(resting <= 600, "{resting} polls with the rest");
        assert!(flat_out > 5_000, "{flat_out} polls without it");
    }

    /// A replay's reader that is still connecting does not look at the stop
    /// flag, so dropping its feed (a replay swapped for another on the screen
    /// thread) waits only a couple of seconds, then leaves the thread to end
    /// on its own timeouts.
    #[test]
    fn dropping_a_replay_feed_does_not_wait_for_a_reader_still_connecting() {
        let feed = Feed::run(
            "connecting".to_owned(),
            super::Full::Wait(Duration::MAX),
            || {
                std::thread::sleep(Duration::from_secs(6));
                Ok(|_: usize| Ok(Batch::default()))
            },
        );
        let began = Instant::now();
        drop(feed);
        let waited = began.elapsed();
        assert!(waited < Duration::from_secs(4), "waited {waited:?}");
    }

    /// A replay's reader that waits for a front end that takes nothing gives
    /// the replay up, and with it the client and subscription it holds, so
    /// the archive's replay session ends; the front end is told why.
    #[test]
    fn a_stalled_front_end_does_not_hold_a_replay_for_ever() {
        struct Dropped(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let gone = std::sync::Arc::default();
        let reader = Dropped(std::sync::Arc::clone(&gone));
        let feed = Feed::run(
            "stalled".to_owned(),
            super::Full::Wait(Duration::from_millis(300)),
            move || {
                Ok(move |_: usize| {
                    let _held = &reader;
                    Ok(Batch {
                        skipped: 1,
                        ..Batch::default()
                    })
                })
            },
        );
        // Nothing drains. The queue fills (64 batches), then the wait runs out.
        let until = Instant::now() + Duration::from_secs(5);
        while !gone.load(std::sync::atomic::Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            gone.load(std::sync::atomic::Ordering::Relaxed),
            "the replay is still held"
        );
        // The front end is told, after the batches that were queued.
        let mut all = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until && !all.iter().any(Result::is_err) {
            all.extend(feed.drain());
            std::thread::sleep(Duration::from_millis(10));
        }
        let why = all
            .into_iter()
            .find_map(Result::err)
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(why.contains("stalled"), "{why:?}");
    }

    /// A replay waits for the front end, so one drain takes a few batches:
    /// the screen decodes a bounded amount per frame however fast it refills.
    #[test]
    fn one_drain_of_a_waiting_feed_is_bounded() {
        let feed = Feed::run("fast".to_owned(), super::Full::Wait(Duration::MAX), || {
            Ok(|_: usize| -> Result<Batch, TapError> {
                Ok(Batch {
                    skipped: 1,
                    ..Batch::default()
                })
            })
        });
        std::thread::sleep(Duration::from_millis(200));
        let n = feed.drain().len();
        assert!((1..=4).contains(&n), "{n} batches in one drain");
    }

    /// A front end that does not drain holds a bounded number of bytes, not
    /// 64 batches of whatever the stream carries.
    #[test]
    fn the_queue_to_the_front_end_is_bounded_in_bytes() {
        let feed = Feed::run("large".to_owned(), super::Full::Drop, || {
            Ok(|_: usize| -> Result<Batch, TapError> {
                Ok(Batch {
                    messages: vec![super::Captured {
                        position: 0,
                        session_id: 1,
                        stream_id: 1,
                        bytes: vec![0; 1 << 20],
                    }],
                    ..Batch::default()
                })
            })
        });
        std::thread::sleep(Duration::from_millis(500));
        let held: usize = feed
            .drain()
            .into_iter()
            .flatten()
            .flat_map(|b| b.messages)
            .map(|m| m.bytes.len())
            .sum();
        let most = crate::budget::QUEUE + crate::budget::BATCH;
        assert!((1..=most).contains(&held), "{held} bytes queued");
    }

    /// A message over the budget is cut, not held to its end.
    #[test]
    fn a_message_over_the_budget_is_cut_while_it_is_reassembled() {
        let most = crate::budget::MESSAGE;
        let mut a = Assembler::default();
        let mut broken = 0;
        assert_eq!(a.push((0, 64), BEGIN, vec![0; most / 2], &mut broken), None);
        assert_eq!(a.push((64, 128), 0, vec![0; most / 2], &mut broken), None);
        // At the limit it is still whole.
        assert_eq!(a.held(), most);
        // One byte more and the whole message is dropped, counted once.
        assert_eq!(a.push((128, 192), END, vec![1], &mut broken), None);
        assert_eq!((broken, a.held()), (1, 0));
        // Counted as a length cut, once, and then it starts again.
        assert_eq!((a.take_oversize(), a.take_oversize()), (1, 0));
    }

    /// The fragments of many sessions together stay inside the budget, the
    /// newest session is the one kept (sessions that stopped mid-message do
    /// not starve later ones), and a session that finished leaves nothing.
    #[test]
    fn the_fragments_of_many_sessions_hold_no_more_than_the_budget() {
        let part = crate::budget::MESSAGE / 2;
        let fit = crate::budget::ASSEMBLY / part;
        let mut all = Assemblers::default();
        let mut broken = 0;
        for session in 0..64 {
            assert_eq!(
                all.push(session, (0, 64), BEGIN, vec![0; part], &mut broken),
                None
            );
            assert!(
                all.held() <= crate::budget::ASSEMBLY,
                "{} bytes held after session {session}",
                all.held()
            );
        }
        // The oldest were cut and counted; the newest are still being joined.
        assert_eq!(all.sessions(), fit);
        assert_eq!(broken, 64 - u64::try_from(fit).unwrap_or(0));
        // Cut for the room others need, not for being long.
        assert_eq!(all.take_oversize(), 0);
        let (oldest_kept, newest) = (64 - i32::try_from(fit).unwrap_or(0), 63);
        assert_eq!(
            all.push(oldest_kept - 1, (64, 128), END, vec![7], &mut broken),
            None,
            "an evicted session's message is not joined"
        );
        // Finishing one frees its share and its place.
        let done = all.push(newest, (64, 128), END, vec![7], &mut broken);
        assert_eq!(done.map(|(_, bytes)| bytes.len()), Some(part + 1));
        assert_eq!(all.sessions(), fit - 1);
        // A whole frame is whole, and cuts what its session held half-done.
        assert!(
            all.push(oldest_kept, (64, 128), BEGIN | END, vec![9], &mut broken)
                .is_some()
        );
        assert_eq!(all.sessions(), fit - 2);
    }

    /// A message handed on holds what it needs, not the room it grew in: it
    /// is counted by its length where it waits next.
    #[test]
    fn a_whole_message_has_no_spare_room() {
        let mut a = Assembler::default();
        let mut broken = 0;
        assert_eq!(a.push((0, 64), BEGIN, vec![1; 1000], &mut broken), None);
        assert_eq!(a.push((64, 128), 0, vec![2; 1000], &mut broken), None);
        assert_eq!(a.push((128, 192), 0, vec![3; 1000], &mut broken), None);
        assert_eq!(a.push((192, 256), 0, vec![4; 1000], &mut broken), None);
        let whole = a.push((256, 320), END, vec![5; 1000], &mut broken);
        let (_, bytes) = whole.unwrap_or_default();
        assert_eq!((bytes.len(), bytes.capacity()), (5000, 5000));
    }

    /// The reader (and so the files it holds) goes when the stream does,
    /// even while its last word waits behind a full queue.
    #[test]
    fn a_stream_that_ends_drops_its_reader_before_the_queue_has_room() {
        struct Dropped(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let gone = std::sync::Arc::default();
        let reader = Dropped(std::sync::Arc::clone(&gone));
        let mut polls = 0;
        let feed = Feed::run("ending".to_owned(), super::Full::Drop, move || {
            Ok(move |_: usize| {
                let _held = &reader;
                polls += 1;
                // Fill the queue's 64 places, then end.
                if polls <= 64 {
                    Ok(Batch {
                        skipped: 1,
                        ..Batch::default()
                    })
                } else {
                    Err(TapError::Gone)
                }
            })
        });
        let until = Instant::now() + Duration::from_secs(5);
        while !gone.load(std::sync::atomic::Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(gone.load(std::sync::atomic::Ordering::Relaxed));
        drop(feed);
    }

    #[test]
    fn fragments_join_only_where_the_last_one_ended() {
        let mut a = Assembler::default();
        let mut broken = 0;
        assert_eq!(a.push((0, 64), BEGIN, vec![1], &mut broken), None);
        assert_eq!(a.push((64, 128), 0, vec![2], &mut broken), None);
        assert_eq!(
            a.push((128, 192), END, vec![3], &mut broken),
            Some((0, vec![1, 2, 3]))
        );
        assert_eq!(broken, 0);
        // A first fragment, then a skip: the end of another message must
        // not complete it.
        assert_eq!(a.push((192, 256), BEGIN, vec![4], &mut broken), None);
        assert_eq!(a.push((4096, 4160), END, vec![9], &mut broken), None);
        assert_eq!(broken, 1);
        // An end with nothing before it is dropped, and a whole frame is whole.
        assert_eq!(a.push((4160, 4224), END, vec![5], &mut broken), None);
        assert_eq!(
            a.push((4224, 4288), BEGIN | END, vec![6], &mut broken),
            Some((4224, vec![6]))
        );
    }
}
