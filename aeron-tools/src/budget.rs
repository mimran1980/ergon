//! What `ergo-aeron` may hold in memory for the messages it reads.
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

/// What the tool holds for messages, in the worst case: a fraction of the pod's
/// 256 MiB.
pub const TOTAL: usize = 64 << 20;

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
