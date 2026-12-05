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
//! What the driver keeps, read in the vendored Aeron 1.54.3:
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

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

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
const HEADER_BYTES: u64 = 32;
const ALIGN: i64 = 32;
const TYPE_PAD: u16 = 0;
const TYPE_DATA: u16 = 1;
const BEGIN: u8 = 0x80;
const END: u8 = 0x40;
/// The longest message reassembled; Aeron's own cap (`aeron_publication.c`).
const MAX_MESSAGE: usize = 16 * 1024 * 1024;
/// Counter types (`aeron_counters.h`).
const PUBLISHER_LIMIT: i32 = 1;
pub(crate) const RECEIVER_POSITION: i32 = 5;
pub(crate) const PUBLISHER_POSITION: i32 = 12;
/// `cnc.dat` layout, as in `guard.rs`.
const CNC_HEADER: u64 = 128;
const RECORD: u64 = 512;
const VALUE: u64 = 128;
const ALLOCATED: i32 = 1;

/// Where a new tap starts reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Start {
    /// The oldest data the driver still keeps: what the stream carried just
    /// before the tap opened.
    Retained,
    /// The head: only messages published after the tap opened.
    Live,
}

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

/// What one [`Tap::poll`] read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Batch {
    /// Whole messages, in stream order.
    pub messages: Vec<Captured>,
    /// Bytes of the stream skipped because the driver had cleaned or
    /// overwritten them before the tap read them. Embedded mode: bytes its
    /// driver never received and filled with padding.
    pub skipped: u64,
    /// Fragmented messages lost because a skip cut their fragments.
    pub broken: u64,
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
}

impl Assembler {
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
        if at != expected || bytes.len() + payload.len() > MAX_MESSAGE {
            *broken += 1;
            return None;
        }
        bytes.extend_from_slice(&payload);
        if flags & END != 0 {
            return Some((first, bytes));
        }
        self.partial = Some((first, next, bytes));
        None
    }
}

/// How long a zero frame below the head must stay zero before it counts as
/// cleaned, rather than claimed and not yet written.
const ZERO_GRACE: Duration = Duration::from_millis(10);
/// How often the tap re-checks the driver (restart) and the subscribers.
const RECHECK: Duration = Duration::from_secs(1);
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
/// Bytes a join scan reads at most, looking for a stream's first frame.
const JOIN_SCAN: i64 = 16 << 20;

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
    /// A data frame: aligned length, flags, payload.
    Data(i64, u8, Vec<u8>),
}

/// A passive reader of one stream's log file.
#[derive(Debug)]
pub struct Tap {
    label: String,
    log_path: PathBuf,
    log: File,
    cnc: File,
    kind: Kind,
    layout: Layout,
    bits: u32,
    head: CounterRef,
    limit: Option<CounterRef>,
    values_at: u64,
    records_at: u64,
    slots: i64,
    position: i64,
    assembler: Assembler,
    zero_at: Option<(i64, Instant)>,
    session_id: i32,
    stream_id: i32,
    /// IPC: this stream's subscriber position counters, refreshed every
    /// [`RECHECK`].
    subscribers: Vec<CounterRef>,
    cnc_path: PathBuf,
    start_ms: i64,
    checked: Instant,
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

pub(crate) fn read_at(file: &mut File, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(buf)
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
        let (key, kind, head, limit) = find(snapshot, stream_id, session_id)?;
        let log_path = log_file(dir, &key, kind);
        let file_error = |path: &Path, reason: String| TapError::File {
            path: path.display().to_string(),
            reason,
        };
        let mut log = File::open(&log_path).map_err(|e| file_error(&log_path, e.to_string()))?;
        let layout = read_layout(&mut log).map_err(|r| file_error(&log_path, r))?;
        if layout.correlation_id != key.registration_id {
            return Err(file_error(
                &log_path,
                format!(
                    "its metadata names registration id {}, not {}",
                    layout.correlation_id, key.registration_id
                ),
            ));
        }
        let cnc_path = dir.join("cnc.dat");
        let cnc = File::open(&cnc_path).map_err(|e| file_error(&cnc_path, e.to_string()))?;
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
            slots,
            position: 0,
            assembler: Assembler::default(),
            zero_at: None,
            session_id: key.session_id,
            stream_id: key.stream_id,
            subscribers: Vec::new(),
            cnc_path,
            start_ms: d.start_ms,
            checked: Instant::now(),
        };
        if kind == Kind::Ipc {
            tap.subscribers = tap.ipc_subscribers()?;
        }
        let (head_now, floor) = tap.bounds()?;
        tap.position = match start {
            Start::Live => head_now,
            Start::Retained if kind == Kind::Ipc => tap.resync_point(head_now, floor),
            Start::Retained => {
                let from = tap.resync_point(head_now, floor);
                tap.first_frame(from, head_now)?
            }
        };
        Ok(tap)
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
        let mut chunk = vec![0_u8; usize::try_from(end - from).unwrap_or(0)];
        read_at(&mut self.log, file_at, &mut chunk).map_err(|e| TapError::File {
            path: self.log_path.display().to_string(),
            reason: e.to_string(),
        })?;
        #[allow(clippy::cast_possible_truncation)]
        let term_id = self.layout.initial_term_id.wrapping_add(count as i32);
        let step = usize::try_from(ALIGN).unwrap_or(32);
        let found = (0..chunk.len()).step_by(step).find(|&i| {
            let o = offset + i64::try_from(i).unwrap_or(0);
            le_i32(&chunk, i) > 0
                && i64::from(le_i32(&chunk, i + 8)) == o
                && le_i32(&chunk, i + 20) == term_id
        });
        Ok(found.map_or(head, |i| from + i64::try_from(i).unwrap_or(0)))
    }

    /// The live subscriber position counters of this IPC stream, read from
    /// the counter records up to the first unused one.
    fn ipc_subscribers(&mut self) -> Result<Vec<CounterRef>, TapError> {
        let mut found = Vec::new();
        let mut record = vec![0_u8; usize::try_from(RECORD).unwrap_or(512)];
        for id in 0..self.slots {
            let at = self.records_at + u64::try_from(id).unwrap_or(0) * RECORD;
            read_at(&mut self.cnc, at, &mut record).map_err(|e| self.cnc_error(&e))?;
            match le_i32(&record, 0) {
                0 => break,
                ALLOCATED => {}
                _ => continue,
            }
            let length = usize::try_from(le_i32(&record, KEY_CHANNEL_LENGTH)).unwrap_or(0);
            let channel = record.get(KEY_CHANNEL..KEY_CHANNEL + length.min(IPC_PREFIX.len()));
            if le_i32(&record, 4) == SUBSCRIBER_POSITION
                && le_i32(&record, KEY_SESSION) == self.session_id
                && le_i32(&record, KEY_STREAM) == self.stream_id
                && channel == Some(IPC_PREFIX.as_bytes())
            {
                found.push(CounterRef {
                    id: i32::try_from(id).unwrap_or(i32::MAX),
                    type_id: SUBSCRIBER_POSITION,
                    registration_id: le_i64(&record, 16),
                });
            }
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
        self.checked = Instant::now();
        let mut start = [0_u8; 8];
        let same = File::open(&self.cnc_path)
            .and_then(|mut f| read_at(&mut f, CNC_START_TIMESTAMP, &mut start))
            .is_ok_and(|()| i64::from_le_bytes(start) == self.start_ms);
        if !same {
            return Err(TapError::Gone);
        }
        if self.kind == Kind::Ipc {
            self.subscribers = self.ipc_subscribers()?;
        }
        Ok(())
    }

    /// What is tapped: stream, session, channel, publication or image.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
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
        self.counter(self.head)
    }

    fn cnc_error(&self, e: &std::io::Error) -> TapError {
        TapError::File {
            path: "cnc.dat".into(),
            reason: format!("{e} (tapping {})", self.label),
        }
    }

    /// A counter's value, after checking its record still names it.
    fn counter(&mut self, c: CounterRef) -> Result<i64, TapError> {
        let id = i64::from(c.id);
        if id < 0 || id >= self.slots {
            return Err(TapError::Gone);
        }
        let id = u64::try_from(id).unwrap_or(0);
        let mut record = [0_u8; 24];
        read_at(&mut self.cnc, self.records_at + id * RECORD, &mut record)
            .map_err(|e| self.cnc_error(&e))?;
        // state, type id, free-for-reuse deadline, then the key, whose first
        // 8 bytes are the registration id for stream position counters.
        if le_i32(&record, 0) != ALLOCATED
            || le_i32(&record, 4) != c.type_id
            || le_i64(&record, 16) != c.registration_id
        {
            return Err(TapError::Gone);
        }
        let mut value = [0_u8; 8];
        read_at(&mut self.cnc, self.values_at + id * VALUE, &mut value)
            .map_err(|e| self.cnc_error(&e))?;
        let value = i64::from_le_bytes(value);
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
                for s in self.subscribers.clone() {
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
        let path = self.log_path.display().to_string();
        let io = |e: &std::io::Error| TapError::File {
            path: path.clone(),
            reason: e.to_string(),
        };
        let mut header = [0_u8; HEADER];
        read_at(&mut self.log, file_at, &mut header).map_err(|e| io(&e))?;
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
        let mut payload = vec![0; usize::try_from(length).unwrap_or(HEADER) - HEADER];
        read_at(&mut self.log, file_at + HEADER_BYTES, &mut payload).map_err(|e| io(&e))?;
        // The header again: a frame cleaned or overwritten while its body was
        // read no longer has it.
        let mut again = [0_u8; HEADER];
        read_at(&mut self.log, file_at, &mut again).map_err(|e| io(&e))?;
        if again != header {
            return Ok(Frame::Bad);
        }
        Ok(Frame::Data(aligned, header[5], payload))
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
        self.recheck()?;
        let mut batch = Batch::default();
        let (head, floor) = self.bounds()?;
        if self.position < floor {
            let to = self.resync_point(head, floor);
            self.jump(to, &mut batch);
        }
        let budget = i64::try_from(max_bytes).unwrap_or(i64::MAX);
        let start = self.position;
        let mut frames: Vec<(i64, i64, u8, Vec<u8>)> = Vec::new();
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
                Frame::Data(aligned, flags, payload) => {
                    let next = self.position.saturating_add(aligned);
                    frames.push((self.position, next, flags, payload));
                    self.position = next;
                }
            }
        }
        if !frames.is_empty() {
            self.zero_at = None;
        }
        // Frames the driver may have cleaned while they were copied are not
        // trusted: the floor read after the copy decides.
        let (_, floor_after) = self.bounds()?;
        for (at, next, flags, payload) in frames {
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
    let (key, kind, _, _) = find(snapshot, stream_id, session_id)?;
    Ok(log_file(dir, &key, kind))
}

/// The stream's key, which log it has, its head counter and (IPC) its
/// publisher limit counter.
fn find(
    snapshot: &Snapshot,
    stream_id: i32,
    session_id: Option<i32>,
) -> Result<(StreamKey, Kind, CounterRef, Option<CounterRef>), TapError> {
    let heads = || {
        snapshot.counters.iter().filter_map(|c| {
            c.stream
                .as_ref()
                .filter(|_| matches!(c.type_id, PUBLISHER_POSITION | RECEIVER_POSITION))
                .map(|k| (c, k))
        })
    };
    let found: Vec<(&Counter, &StreamKey)> = heads()
        .filter(|(_, k)| k.stream_id == stream_id && session_id.is_none_or(|s| k.session_id == s))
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
        let mut available: Vec<String> = heads()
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
pub(crate) fn read_layout(log: &mut File) -> Result<Layout, String> {
    read_layout_meta(log).map(|(layout, _)| layout)
}

/// [`read_layout`], and the metadata bytes it checked, so a caller that
/// needs more fields reads the file once and never sees bytes the checks did
/// not.
pub(crate) fn read_layout_meta(log: &mut File) -> Result<(Layout, [u8; META_READ]), String> {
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

/// A tap read every millisecond on a thread of its own, into a bounded queue.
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
const POLL_BYTES: usize = 1 << 20;

/// What the reader thread does when the front end's queue is full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Full {
    /// Count the batch as dropped: a live stream does not wait.
    Drop,
    /// Wait for room: a replay's publisher is the tool's own.
    Wait,
}

/// Queue `item`; with [`Full::Wait`], wait for room until the feed is dropped
/// (which sets `stopped`, so a wait never blocks the drop).
fn send(
    tx: &SyncSender<Result<Batch, TapError>>,
    mut item: Result<Batch, TapError>,
    full: Full,
    stopped: &AtomicBool,
) -> Result<(), TrySendError<Result<Batch, TapError>>> {
    loop {
        match tx.try_send(item) {
            Err(TrySendError::Full(again))
                if full == Full::Wait && !stopped.load(Ordering::Relaxed) =>
            {
                item = again;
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
            Self::run(label, Full::Wait, move || {
                let failed = |e: crate::archive::ArchiveError| TapError::Replay(e.to_string());
                let mut replay =
                    crate::archive::Online::connect(&dir, &control, Duration::from_secs(10))
                        .and_then(|session| session.replay(id, wanted))
                        .map_err(failed)?;
                Ok(move |n| replay.poll(n))
            })
        }
        #[cfg(not(feature = "archive"))]
        {
            let _ = (dir, control, wanted);
            Self::run(label, Full::Wait, || {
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
        let label = clean(&format!("stream {stream} {uri} (embedded receiver)"));
        Self::run(label, Full::Drop, move || {
            let mut viewer = crate::embedded::Viewer::open(&dir, &uri, stream, session)?;
            Ok(move |n| viewer.poll(n))
        })
    }

    /// Run `open`, then poll what it returns on a thread of its own.
    fn run<P, O>(label: String, full: Full, open: O) -> Self
    where
        P: FnMut(usize) -> Result<Batch, TapError>,
        O: FnOnce() -> Result<P, TapError> + Send + 'static,
    {
        let (tx, rx) = sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let died = Arc::new(AtomicBool::new(false));
        let unwinding = Unwinding(Arc::clone(&died));
        let thread = std::thread::spawn(move || {
            let _unwinding = unwinding;
            let mut lost = Batch::default();
            let mut poll = match open() {
                Ok(p) => p,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            while !stopped.load(Ordering::Relaxed) {
                match poll(POLL_BYTES) {
                    Ok(b) if b.is_empty() => std::thread::sleep(Duration::from_millis(1)),
                    Ok(mut b) => {
                        b.skipped += lost.skipped;
                        b.broken += lost.broken;
                        b.dropped += lost.dropped;
                        lost.left.append(&mut b.left);
                        b.left = std::mem::take(&mut lost.left);
                        match send(&tx, Ok(b), full, &stopped) {
                            Ok(()) => lost = Batch::default(),
                            Err(TrySendError::Full(Ok(b))) => {
                                lost.skipped = b.skipped;
                                lost.broken = b.broken;
                                lost.left = b.left;
                                lost.dropped = b.dropped.saturating_add(
                                    u64::try_from(b.messages.len()).unwrap_or(u64::MAX),
                                );
                            }
                            Err(_) => return,
                        }
                    }
                    Err(e) => {
                        // The last word always waits for room.
                        let _ = send(&tx, Err(e), Full::Wait, &stopped);
                        return;
                    }
                }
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
                Full::Wait => WAITING_DRAIN,
                Full::Drop => usize::MAX,
            },
        }
    }

    /// What is tapped.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// What the thread has read since the last call (a [`Feed::replay`] hands
    /// over a few batches a call and holds its replay back for the rest),
    /// and, once, an error if the thread died of a panic (it would otherwise
    /// read as a stream with nothing to say).
    #[must_use]
    pub fn drain(&self) -> Vec<Result<Batch, TapError>> {
        let mut all: Vec<_> = self.rx.try_iter().take(self.most).collect();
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
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Assembler, BEGIN, Batch, END, Feed, TapError};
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

    /// A replay waits for the front end, so one drain takes a few batches:
    /// the screen decodes a bounded amount per frame however fast it refills.
    #[test]
    fn one_drain_of_a_waiting_feed_is_bounded() {
        let feed = Feed::run("fast".to_owned(), super::Full::Wait, || {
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
