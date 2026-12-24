//! Memory allowances for the passive monitor and its message readers.
//!
//! The tool runs next to a live system, in a pod with a limit of 256 MiB, and
//! must never be the reason anything is killed. Every place that keeps
//! message bytes has a bound named here, and [`WORST`], the sum of them in
//! the worst case, is checked against [`TOTAL`] when the crate is built.
//!
//! | Where | Bound | Count |
//! |---|---|---|
//! | one message, reassembled, queued or listed | [`MESSAGE`] | |
//! | fragments waiting to become messages | [`ASSEMBLY`] | per feed |
//! | what a feed's thread has queued for the screen | [`QUEUE`] plus one [`BATCH`] | per feed, and one more batch in the thread's hand |
//! | a message list | [`LIST`] plus the newest message | per list, twice (live and paused) |
//! | reading a message for its row | [`DECODE`] | one at a time |
//! | a message's preview | [`PREVIEW`] | one |
//! | the Streams detail's last message, fragments and joined | [`LAST_MESSAGE`] | one |

/// Default passive process RSS ceiling. The shipped monitor pod has 256 MiB,
/// leaving 64 MiB above this ceiling for pod overhead and operating margin.
pub const PASSIVE: usize = 192 << 20;

/// The existing message allowance, including a live feed and a replay.
pub const TOTAL: usize = PASSIVE / 3;

// Reserve space for the runtime and allocator, and a few simultaneous table
// views. The rest is shared by the live, paused and incoming samples. The
// per-record charges include indexes, history, deltas and conversion scratch.
pub(crate) const TABLE: usize = PASSIVE / 24;
pub(crate) const TAP_SCAN: usize = PASSIVE / 192;
const RUNTIME: usize = PASSIVE / 8 - TAP_SCAN;
/// One copy of the Archive dir tab's table. The reader builds one, one waits
/// in the queue, one is drained, the monitor holds one and a draw clones one.
pub(crate) const ARCHIVE: usize = PASSIVE / 48;
/// Catalogue bytes and per-entry overhead charged to one disk or table scan.
pub(crate) const ARCHIVE_SCAN: usize = ARCHIVE;
/// Scans alive at once: the one being built and the previous one, which the
/// feed keeps to work out growth and the time until the disk is full.
const ARCHIVE_SCANS: usize = 2;
const ARCHIVE_COPIES: usize = 5;
/// What one sample of the driver's files (counters, errors and losses) may
/// hold: the live, the paused and the incoming one share the rest.
pub const SAMPLE: usize = (PASSIVE
    - TOTAL
    - RUNTIME
    - TABLE
    - TAP_SCAN
    - ARCHIVE_COPIES * ARCHIVE
    - ARCHIVE_SCANS * ARCHIVE_SCAN)
    / 3;
const _: () = assert!(
    TOTAL
        + RUNTIME
        + TABLE
        + TAP_SCAN
        + ARCHIVE_COPIES * ARCHIVE
        + ARCHIVE_SCANS * ARCHIVE_SCAN
        + 3 * SAMPLE
        <= PASSIVE,
    "the sample allowance leaves out an item of the passive ledger"
);
/// What `log` reads of a live stream's log file in all (it can be three
/// 1 GiB terms); a log file named on the command line is read whole.
#[cfg(feature = "cli")]
pub(crate) const LOG_SCAN: u64 = TOTAL as u64;
/// What the error log and the loss report may take of a sample, together.
pub(crate) const REPORTS: usize = SAMPLE / 2;
/// The least a counter record costs a sample.
pub const COUNTER: usize = 1024;
pub(crate) const DISPLAY_WIDTH: usize = 160;
pub(crate) const ENRICHMENT: usize = 16;
#[cfg(feature = "cli")]
pub(crate) const ICON_PROBE: usize = TABLE / 16;
pub(crate) const PARTIAL: &str = "partial data";

#[derive(Debug)]
pub(crate) struct Allowance(usize);

impl Allowance {
    pub(crate) const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    pub(crate) const fn fits(&self, bytes: usize) -> bool {
        bytes <= self.0
    }

    /// Return `bytes` that were taken and are now freed.
    pub(crate) const fn give(&mut self, bytes: usize) {
        self.0 = self.0.saturating_add(bytes);
    }

    pub(crate) const fn left(&self) -> usize {
        self.0
    }

    pub(crate) const fn take(&mut self, bytes: usize) -> bool {
        if let Some(left) = self.0.checked_sub(bytes) {
            self.0 = left;
            true
        } else {
            false
        }
    }
}

/// What a table row of text holds: the row and its cells.
pub(crate) fn row_bytes(row: &Vec<String>) -> usize {
    4 * size_of::<Vec<String>>()
        + row.capacity() * size_of::<String>()
        + row.iter().map(String::capacity).sum::<usize>()
}

pub(crate) fn cut(section: &str) -> String {
    format!("{PARTIAL}: {section} reached the passive memory budget")
}

/// The longest message that is reassembled, queued or listed.
///
/// A longer one is counted as cut, never held. Aeron allows a message of an
/// eighth of the publication's term length, at most 16 MiB: 2 MiB on the
/// default 16 MiB term of a UDP publication, 8 MiB on the default 64 MiB term
/// of an IPC one, and up to 16 MiB with larger terms. This bound is the
/// default for UDP, so a legal message above it is cut, not read.
pub const MESSAGE: usize = 2 << 20;

/// Stream bytes one read of a log takes at most.
pub const POLL: usize = 1 << 20;

/// The most one batch holds: one poll's bytes, and a message that finished in
/// it that began in an earlier one.
pub const BATCH: usize = POLL + MESSAGE;

/// Fragments waiting to become messages, in all the sessions of one feed,
/// counted by the room they take (a growing buffer may hold twice its length).
pub const ASSEMBLY: usize = 4 * MESSAGE;

/// What a feed queues for the screen before it drops (or, for a replay,
/// waits); the batch that crosses it is let in.
pub const QUEUE: usize = MESSAGE;

/// What one message list keeps (its newest message is kept whatever it
/// weighs, so a list holds this plus [`MESSAGE`]).
pub const LIST: usize = 3 << 20;

/// The most messages a command decodes at once to print them.
pub const CHUNK_MESSAGES: usize = 256;

/// About how many bytes of input a command decodes at once to print them (a
/// message longer than this is decoded alone).
pub const CHUNK_INPUT: usize = 64 << 10;

/// The bytes of a message that are read for its row (its class, name and
/// one line of text, and the meanings of its values).
pub const DECODE_INPUT: usize = 16 << 10;

/// What reading one message for its row may make while it is read.
///
/// This is before its text is cut to what a list keeps. A schema's reading of
/// a hostile message is many times its input; [`DECODE_INPUT`] keeps it
/// under this.
pub const DECODE: usize = 4 << 20;

/// The bytes of a message that a preview reads.
pub const PREVIEW_INPUT: usize = 32 << 10;

/// What a preview's text may weigh; longer is cut, and says so.
pub const PREVIEW: usize = 4 << 20;

/// The Streams detail's last message, on the screen's thread: the fragments
/// a look back gathers (at most the 1 MiB it reads) and the message joined
/// from them, held together. Its decoding is [`DECODE`].
pub const LAST_MESSAGE: usize = 2 << 20;

/// A tap or viewer, and a replay.
pub const FEEDS: usize = 2;

/// The Messages and the Payload tab.
pub const LISTS: usize = 2;

/// What one feed holds at most: its fragments, its queue and the batch in
/// the reader thread's hand while the queue is full.
pub const FEED: usize = ASSEMBLY + QUEUE + 2 * BATCH;

/// What the lists hold at most, each live and paused.
pub const LISTS_WORST: usize = LISTS * 2 * (LIST + MESSAGE);

/// Everything that is held for messages at once, in the worst case.
pub const WORST: usize = FEEDS * FEED + LISTS_WORST + DECODE + PREVIEW + LAST_MESSAGE;

const _: () = assert!(WORST <= TOTAL, "the bounds add up to more than the budget");
