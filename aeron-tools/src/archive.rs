//! The archive tabs' online source (spec 9.1): read requests on an Aeron
//! Archive's control session, and the recording lag of C4.
//!
//! `Online` (feature `archive`) keeps the archive client private and offers only the read
//! requests of 9.1's read rows (list recordings, list one recording, the
//! four position queries, the archive id, and a replay of a recording back to
//! this tool, [`replay`]), so nothing a front end does can send a request
//! that changes the archive: [`READ_REQUESTS`] lists every request this
//! module makes, and a test reads this file and `replay`'s to hold them to
//! that list.
//!
//! The session is not passive. Connecting adds an Aeron client to the driver
//! it goes through (the tool's own with `--embedded`, even when `--aeron-dir`
//! is given too, else the attached driver of `--aeron-dir`) and a control session to the archive, whose responses
//! come back on a subscription addressed to this tool alone. The viewer's
//! guards (`reliable=false` and the rest, spec 8.7) are for joining streams
//! other receivers share; the control response channel says `tether=true` and,
//! on UDP, `reliable=true`, since a lost response would fail the request and
//! the tool's own driver defaults every subscription to the guards.
//!
//! Recording lag ([`lags`]) needs no session at all: it is read from the
//! counters of the driver the archive records through.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "archive")]
use std::ffi::CString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "archive")]
use std::sync::mpsc::SyncSender;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

#[cfg(feature = "archive")]
use rusteron_archive::bindings::aeron_archive_recording_descriptor_t;
#[cfg(feature = "archive")]
use rusteron_archive::{
    Aeron, AeronArchive, AeronArchiveAsyncConnect, AeronArchiveContext,
    AeronArchiveRecordingDescriptor, AeronContext, Borrowed,
};
use serde::Serialize;

use crate::archive_dir::{
    Descriptor, NULL_POSITION, RECORDING_COLUMNS, fixed_line, recording_cells,
};
#[cfg(feature = "archive")]
use crate::archive_dir::{State, StateField};
use crate::counter_docs::{Area, KeyLayout, doc};
#[cfg(feature = "archive")]
use crate::embedded::ClientErrors;
#[cfg(feature = "archive")]
use crate::history::hide;
use crate::history::redact;
use crate::snapshot::Snapshot;
use crate::streams::{Stream, streams};
use crate::tables::{Tab, Table, clean};

pub mod replay;

/// Every request `Online` can send, by the `aeron_archive_*` call that sends it.
///
/// Each reads; none starts, stops, extends, truncates, purges, replicates,
/// detaches, attaches, deletes or migrates a recording, and none stops a
/// replay. `start_replay` asks the archive to send a recording back to this
/// tool (spec 9.1 counts it as a read): it costs the archive the reading.
pub const READ_REQUESTS: [&str; 8] = [
    "list_recordings",
    "list_recordings_for_uri",
    "list_recording",
    "get_start_position",
    "get_stop_position",
    "get_recording_position",
    "get_max_recorded_position",
    "start_replay",
];

/// What a build without the `archive` feature says when a command or tab
/// needs the control reader.
pub const NO_READER: &str = "built without the archive control reader (rebuild with the `archive` cargo feature, which needs a JDK 17 or newer to build)";

/// Why a connect that was told to close ended.
#[cfg(feature = "archive")]
const CLOSED: &str = "the client was closed before it connected";

/// The control stream id Aeron's archive listens on by default.
pub const DEFAULT_CONTROL_STREAM: i32 = 10;

/// The most descriptors one listing asks for (one control response page).
pub const MAX_LIST: i32 = 10_000;

/// Why the archive could not be reached or read.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The control channel, response channel or stream was refused before
    /// anything was sent.
    #[error("{}", clean(.0))]
    Refused(String),
    /// Aeron could not make the client or the control session, or a request failed.
    #[error("archive at {}: {}", clean(.channel), crate::line(.reason))]
    Aeron {
        /// The control channel.
        channel: String,
        /// Aeron's reason.
        reason: String,
    },
}

/// How to reach an archive's control session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    /// The archive's control request channel.
    pub channel: String,
    /// Its control stream id.
    pub stream_id: i32,
    /// The channel its responses come back on (default: `aeron:ipc` for an
    /// IPC control channel, else `aeron:udp?endpoint=localhost:0`, Aeron's
    /// own default).
    pub response: Option<String>,
}

impl Control {
    /// The response channel to use.
    #[must_use]
    pub fn response_channel(&self) -> String {
        self.response.clone().unwrap_or_else(|| {
            if self.channel.starts_with("aeron:ipc") {
                "aeron:ipc".into()
            } else {
                "aeron:udp?endpoint=localhost:0".into()
            }
        })
    }

    /// Check the channels before they reach Aeron: each an `aeron:` URI
    /// with no control character.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Refused`] with the reason.
    pub fn check(&self) -> Result<(), ArchiveError> {
        for (what, uri) in [
            ("control", self.channel.clone()),
            ("response", self.response_channel()),
        ] {
            if !uri.starts_with("aeron:") || uri.chars().any(char::is_control) {
                return Err(ArchiveError::Refused(format!(
                    "the {what} channel must be an aeron: URI with no control characters: {}",
                    redact(&uri).0
                )));
            }
        }
        Ok(())
    }

    /// Check the channel against `--embedded`: the tool's own driver cannot
    /// reach an `aeron:ipc` channel, which exists only inside the archive's
    /// own driver (spec 8.7), so it is refused before the driver starts.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Refused`] with the flag to use instead.
    pub fn check_embedded(&self) -> Result<(), ArchiveError> {
        if self.channel.starts_with("aeron:ipc") {
            return Err(ArchiveError::Refused(
                "an aeron:ipc control channel is reachable only through the archive's own driver: name it with --aeron-dir and leave out --embedded".into(),
            ));
        }
        Ok(())
    }

    /// The control channel safe to print, and the values hidden from it and
    /// from the response channel: those of any key that is not Aeron's
    /// ([`redact`]), where a credential might have been typed.
    #[must_use]
    pub fn shown(&self) -> (String, Vec<String>) {
        let (shown, mut hidden) = redact(&self.channel);
        hidden.extend(redact(&self.response_channel()).1);
        (shown, hidden)
    }
}

/// `channel` for a subscription that must lose nothing, as the control
/// responses and a replay must: tethered, and on UDP reliable, unless the
/// channel already says. The driver's defaults are not enough: the tool's own
/// driver (`--embedded`) defaults to the viewer's guards, which fill a gap
/// with padding and drop a slow subscriber.
#[cfg(feature = "archive")]
fn lossless(channel: &str) -> String {
    let mut out = channel.to_owned();
    let udp = channel.starts_with("aeron:udp");
    for (key, wanted) in [("tether", true), ("reliable", udp)] {
        let given = channel
            .split(['?', '|'])
            .any(|p| p.split_once('=').is_some_and(|(name, _)| name == key));
        if wanted && !given {
            out.push(if out.contains('?') { '|' } else { '?' });
            out.push_str(key);
            out.push_str("=true");
        }
    }
    out
}

/// The four positions of one recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Positions {
    /// First recorded position.
    pub start: i64,
    /// Stop position (-1 while recording).
    pub stop: i64,
    /// Where an active recording has got to (-1 when it is not active).
    pub recording: i64,
    /// The highest position recorded, active or not.
    pub max_recorded: i64,
}

/// A read-only control session on an archive (feature `archive`, on by default).
#[cfg(feature = "archive")]
pub struct Online {
    archive: AeronArchive,
    // Dropped after the archive: the archive's session uses the client.
    aeron: Aeron,
    _context: AeronContext,
    /// The control channel as printed ([`Control::shown`]).
    channel: String,
    /// Where a replay is sent: the control response channel.
    replay_channel: String,
    /// Values no message may show.
    hidden: Vec<String>,
    last_error: Arc<ClientErrors>,
    /// Test seam: the next replay subscription fails.
    #[cfg(feature = "test-seams")]
    refuse_replay: AtomicBool,
}

#[cfg(feature = "archive")]
impl std::fmt::Debug for Online {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Online")
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "archive")]
fn descriptor(
    d: &AeronArchiveRecordingDescriptor<Borrowed<aeron_archive_recording_descriptor_t>>,
) -> Descriptor {
    Descriptor {
        offset: 0,
        length: 0,
        state: StateField(State::Valid),
        checksum: 0,
        control_session_id: d.control_session_id(),
        correlation_id: d.correlation_id(),
        recording_id: d.recording_id(),
        start_timestamp: d.start_timestamp(),
        stop_timestamp: d.stop_timestamp(),
        start_position: d.start_position(),
        stop_position: d.stop_position(),
        initial_term_id: d.initial_term_id(),
        segment_file_length: d.segment_file_length(),
        term_buffer_length: d.term_buffer_length(),
        mtu_length: d.mtu_length(),
        session_id: d.session_id(),
        stream_id: d.stream_id(),
        stripped_channel: text(d.stripped_channel(), d.stripped_channel_length()),
        original_channel: text(d.original_channel(), d.original_channel_length()),
        source_identity: text(d.source_identity(), d.source_identity_length()),
    }
}

/// A descriptor's text. rusteron's getters return "" for bytes that are not
/// UTF-8 (reading them lossily needs `unsafe`, which this crate forbids), so
/// a text that is empty with a length above 0 says so instead of showing as
/// empty.
#[cfg(feature = "archive")]
fn text(got: &str, length: usize) -> String {
    if got.is_empty() && length > 0 {
        NOT_UTF8.into()
    } else {
        got.to_owned()
    }
}

/// What a descriptor's text shows when its bytes are not UTF-8.
#[cfg(feature = "archive")]
const NOT_UTF8: &str = "<not UTF-8>";

#[cfg(all(test, feature = "archive"))]
mod tests {
    use super::{NOT_UTF8, lossless, text};

    #[test]
    fn a_subscription_that_must_not_lose_says_so_whatever_the_driver_defaults_to() {
        assert_eq!(lossless("aeron:ipc"), "aeron:ipc?tether=true");
        assert_eq!(
            lossless("aeron:udp?endpoint=h:0"),
            "aeron:udp?endpoint=h:0|tether=true|reliable=true"
        );
        // What the user typed stands.
        assert_eq!(
            lossless("aeron:udp?endpoint=h:1|reliable=false|tether=false"),
            "aeron:udp?endpoint=h:1|reliable=false|tether=false"
        );
    }

    #[test]
    fn text_that_rusteron_could_not_read_is_marked_not_shown_as_empty() {
        assert_eq!(text("aeron:ipc", 9), "aeron:ipc");
        assert_eq!(text("", 0), "");
        assert_eq!(text("", 3), NOT_UTF8);
    }
}

#[cfg(feature = "archive")]
impl Online {
    /// Connect to the archive `control` names through the driver whose
    /// aeron directory is `aeron_dir`, waiting at most `timeout`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Refused`] for a channel [`Control::check`] refuses;
    /// [`ArchiveError::Aeron`] when the client or the session cannot be made
    /// in time.
    pub fn connect(
        aeron_dir: &Path,
        control: &Control,
        timeout: Duration,
    ) -> Result<Self, ArchiveError> {
        Self::connect_until(aeron_dir, control, timeout, &AtomicBool::new(false))
    }

    /// [`Self::connect`] that gives up, with no session made, once `stop` is
    /// set: it is looked at before the client is made and on every poll of
    /// the session's connect, so a reader that is told to close does not go
    /// on to make a client or a session on the live driver.
    ///
    /// # Errors
    ///
    /// As [`Self::connect`]; [`ArchiveError::Refused`] when `stop` was set.
    pub fn connect_until(
        aeron_dir: &Path,
        control: &Control,
        timeout: Duration,
        stop: &AtomicBool,
    ) -> Result<Self, ArchiveError> {
        crate::safe::allow("--control (a client on the live driver and archive)")
            .map_err(ArchiveError::Refused)?;
        control.check()?;
        let stopped = || ArchiveError::Refused(CLOSED.into());
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let (channel, hidden) = control.shown();
        let fail = |e: &dyn std::fmt::Display| ArchiveError::Aeron {
            channel: channel.clone(),
            reason: hide(&e.to_string(), &hidden),
        };
        let last_error = Arc::new(ClientErrors::default());
        let context = AeronContext::new().map_err(|e| fail(&e))?;
        let cdir = CString::new(aeron_dir.as_os_str().as_encoded_bytes()).map_err(|e| fail(&e))?;
        context.set_dir(&cdir).map_err(|e| fail(&e))?;
        context
            .set_client_name(c"ergo-aeron archive reader")
            .map_err(|e| fail(&e))?;
        // Aeron's default handler ends the process. This one only stores into
        // atomics: it runs on the conductor thread, where nothing may block or
        // allocate (the text is made by the thread that reads it).
        let kept = Arc::clone(&last_error);
        context
            .set_error_handler(Some(move |code: i32, message: &str| {
                kept.record(code, message);
            }))
            .map_err(|e| fail(&e))?;
        let aeron = Aeron::new(&context).map_err(|e| fail(&e))?;
        aeron.start().map_err(|e| fail(&e))?;
        let ctx = AeronArchiveContext::new().map_err(|e| fail(&e))?;
        ctx.set_aeron(&aeron).map_err(|e| fail(&e))?;
        let request = CString::new(control.channel.as_str()).map_err(|e| fail(&e))?;
        // No viewer guards on this channel (spec 8.7): its one subscriber is this
        // session, so nobody else shares the stream, and a response lost to
        // `reliable=false` would fail the request that asked for it.
        let response = CString::new(lossless(&control.response_channel())).map_err(|e| fail(&e))?;
        ctx.set_control_request_channel(&request)
            .map_err(|e| fail(&e))?;
        ctx.set_control_request_stream_id(control.stream_id)
            .map_err(|e| fail(&e))?;
        ctx.set_control_response_channel(&response)
            .map_err(|e| fail(&e))?;
        let kept = Arc::clone(&last_error);
        ctx.set_error_handler(Some(move |code: i32, message: &str| {
            kept.record(code, message);
        }))
        .map_err(|e| fail(&e))?;
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let connecting =
            AeronArchiveAsyncConnect::new_with_aeron(&ctx, &aeron).map_err(|e| fail(&e))?;
        // Polled here, not with `poll_blocking`, so the stop is seen between
        // polls (the client's own conductor thread does the work).
        let until = Instant::now() + timeout;
        let archive = loop {
            let polled = connecting.poll().map_err(|e| {
                let why = last_error.summary();
                fail(&why.map_or_else(|| e.to_string(), |w| format!("{e}: {w}")))
            })?;
            if let Some(archive) = polled {
                break archive;
            }
            if stop.load(Ordering::Relaxed) {
                return Err(stopped());
            }
            if Instant::now() >= until {
                let why = last_error.summary();
                return Err(fail(&why.map_or_else(
                    || "timed out".to_owned(),
                    |w| format!("timed out: {w}"),
                )));
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        Ok(Self {
            archive,
            aeron,
            _context: context,
            replay_channel: control.response_channel(),
            channel,
            hidden,
            last_error,
            #[cfg(feature = "test-seams")]
            refuse_replay: AtomicBool::new(false),
        })
    }

    /// Test seam (feature `test-seams`): fail the next replay subscription.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn refuse_replay_subscription(&self) {
        self.refuse_replay.store(true, Ordering::Relaxed);
    }

    fn fail(&self, e: &dyn std::fmt::Display) -> ArchiveError {
        let why = self.last_error.summary();
        let reason = why.map_or_else(|| e.to_string(), |w| format!("{e}: {w}"));
        ArchiveError::Aeron {
            channel: self.channel.clone(),
            reason: hide(&reason, &self.hidden),
        }
    }

    /// The archive's id.
    #[must_use]
    pub fn archive_id(&self) -> i64 {
        self.archive.get_archive_id()
    }

    /// Up to `count` (at most [`MAX_LIST`]) recordings from id `from`, those
    /// whose original channel contains `channel` and whose stream is
    /// `stream` when both are given (`list_recordings_for_uri`), else all
    /// (`list_recordings`).
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Aeron`] when the request fails.
    pub fn list(
        &self,
        from: i64,
        count: i32,
        filter: Option<(&str, i32)>,
    ) -> Result<Vec<Descriptor>, ArchiveError> {
        let count = count.clamp(0, MAX_LIST);
        let mut found = Vec::new();
        let mut n = 0;
        match filter {
            Some((channel, stream)) => {
                let channel = CString::new(channel).map_err(|e| self.fail(&e))?;
                self.archive
                    .list_recordings_for_uri_fn(&mut n, from, count, &channel, stream, |d| {
                        found.push(descriptor(d));
                    })
                    .map_err(|e| self.fail(&e))?;
            }
            None => {
                self.archive
                    .list_recordings_fn(&mut n, from, count, |d| found.push(descriptor(d)))
                    .map_err(|e| self.fail(&e))?;
            }
        }
        Ok(found)
    }

    /// The descriptor of recording `id`, if the archive has it.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Aeron`] when the request fails.
    pub fn recording(&self, id: i64) -> Result<Option<Descriptor>, ArchiveError> {
        let mut found = None;
        let mut n = 0;
        self.archive
            .list_recording_fn(&mut n, id, |d| found = Some(descriptor(d)))
            .map_err(|e| self.fail(&e))?;
        Ok(found)
    }

    /// The four positions of recording `id`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Aeron`] when a request fails (an unknown recording).
    pub fn positions(&self, id: i64) -> Result<Positions, ArchiveError> {
        Ok(Positions {
            start: self
                .archive
                .get_start_position(id)
                .map_err(|e| self.fail(&e))?,
            stop: self
                .archive
                .get_stop_position(id)
                .map_err(|e| self.fail(&e))?,
            recording: self
                .archive
                .get_recording_position(id)
                .map_err(|e| self.fail(&e))?,
            max_recorded: self
                .archive
                .get_max_recorded_position(id)
                .map_err(|e| self.fail(&e))?,
        })
    }
}

/// The two read requests the Recordings tab's [`Listing`] needs.
pub trait RecordingSource {
    /// Up to `count` recordings from id `from`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError`] when the request fails.
    fn list(&self, from: i64, count: i32) -> Result<Vec<Descriptor>, ArchiveError>;

    /// The descriptor of recording `id`, if the archive still has it.
    ///
    /// # Errors
    ///
    /// [`ArchiveError`] when the request fails.
    fn recording(&self, id: i64) -> Result<Option<Descriptor>, ArchiveError>;
}

#[cfg(feature = "archive")]
impl RecordingSource for Online {
    fn list(&self, from: i64, count: i32) -> Result<Vec<Descriptor>, ArchiveError> {
        Self::list(self, from, count, None)
    }

    fn recording(&self, id: i64) -> Result<Option<Descriptor>, ArchiveError> {
        Self::recording(self, id)
    }
}

/// How often the Recordings tab lists the whole archive again.
pub const FULL_RELIST: Duration = Duration::from_secs(60);

/// The shortest wait between two refreshes of the Recordings tab, whatever
/// `--interval` says.
pub const MIN_REFRESH: Duration = Duration::from_secs(1);

/// The recordings the Recordings tab shows, kept between refreshes so that a
/// refresh does not list the archive again.
///
/// The first [`refresh`](Self::refresh) and one every [`FULL_RELIST`] list from
/// recording 0 (at most [`MAX_LIST`] descriptors: the archive's conductor
/// answers each one). The refreshes between ask for the recordings after the
/// highest id known and for the recordings that have not stopped, one request
/// each, so an idle archive costs one empty listing a second and a bounded
/// number of requests for the active recordings: each is asked about at most
/// every [`OPEN_REFRESH`], and no more than [`OPEN_BATCH`] in any second, the
/// longest unasked first, however many there are and however often the screen
/// refreshes.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    known: BTreeMap<i64, Descriptor>,
    next: i64,
    full_at: Option<Instant>,
    /// When the incremental step last ran.
    stepped_at: Option<Instant>,
    /// When each recording that had not stopped was last asked about.
    asked: BTreeMap<i64, Instant>,
    cut: bool,
}

/// The least time between two requests about one recording that has not
/// stopped.
pub const OPEN_REFRESH: Duration = Duration::from_secs(5);

/// The most recordings asked about at once, and so in any [`MIN_REFRESH`].
pub const OPEN_BATCH: usize = 16;

impl Listing {
    /// Bring the listing up to date at `now`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError`] from the source; the listing keeps what it had.
    pub fn refresh<S: RecordingSource>(
        &mut self,
        source: &S,
        now: Instant,
    ) -> Result<(), ArchiveError> {
        let full = self
            .full_at
            .is_none_or(|at| now.saturating_duration_since(at) >= FULL_RELIST);
        if full {
            let list = source.list(0, MAX_LIST)?;
            self.cut = list.len() >= usize::try_from(MAX_LIST).unwrap_or(usize::MAX);
            self.known = list.into_iter().map(|d| (d.recording_id, d)).collect();
            self.full_at = Some(now);
            self.stepped_at = Some(now);
            let known = &self.known;
            self.asked.retain(|id, _| known.contains_key(id));
        } else if self
            .stepped_at
            .is_none_or(|at| now.saturating_duration_since(at) >= MIN_REFRESH)
        {
            self.stepped_at = Some(now);
            // Past a cut listing nothing is added: the note says where it ends.
            if !self.cut {
                for d in source.list(self.next, MAX_LIST)? {
                    self.known.insert(d.recording_id, d);
                }
            }
            for id in self.due() {
                self.asked.insert(id, now);
                if let Some(d) = source.recording(id)? {
                    self.known.insert(id, d);
                } else {
                    self.known.remove(&id);
                    self.asked.remove(&id);
                }
            }
        }
        self.next = self.known.keys().next_back().map_or(0, |id| id + 1);
        Ok(())
    }

    /// The recordings that have not stopped and are due a request: at most
    /// [`OPEN_BATCH`], the ones asked about longest ago first.
    fn due(&mut self) -> Vec<i64> {
        self.asked.retain(|id, _| {
            self.known
                .get(id)
                .is_some_and(|d| d.stop_position == NULL_POSITION)
        });
        let now = self.stepped_at;
        let mut open: Vec<(Option<Instant>, i64)> = self
            .known
            .values()
            .filter(|d| d.stop_position == NULL_POSITION)
            .map(|d| (self.asked.get(&d.recording_id).copied(), d.recording_id))
            .filter(|(at, _)| {
                at.zip(now)
                    .is_none_or(|(at, now)| now.saturating_duration_since(at) >= OPEN_REFRESH)
            })
            .collect();
        // Never asked first, then the oldest; the id breaks ties.
        open.sort_unstable();
        open.into_iter()
            .take(OPEN_BATCH)
            .map(|(_, id)| id)
            .collect()
    }

    /// The recordings, by id.
    pub fn recordings(&self) -> impl Iterator<Item = &Descriptor> {
        self.known.values()
    }

    /// How many recordings there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.known.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }

    /// The Recordings tab's table.
    #[must_use]
    pub fn table(&self) -> Table {
        recordings_table(self.known.values())
    }

    /// What to say when the archive holds more than the listing shows.
    #[must_use]
    pub fn note(&self) -> Option<String> {
        self.cut.then(|| {
            format!(
                "the first {MAX_LIST}; the archive may hold more: `recordings --from ID` lists the rest"
            )
        })
    }
}

/// The recording position counter's type id (`AeronCounters.ARCHIVE_RECORDING_POSITION_TYPE_ID`).
pub const RECORDING_POSITION_TYPE: i32 = 100;

/// One active recording's lag (C4): how far the recording is behind the
/// stream it records, from the counters of the archive's driver.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Lag {
    /// The archive that records it, from the counter's label (`None` when
    /// the label names none).
    pub archive_id: Option<i64>,
    /// Recording id.
    pub recording_id: i64,
    /// Session id.
    pub session_id: i32,
    /// Stream id.
    pub stream_id: i32,
    /// The channel of the stream the recording records, as this driver has
    /// it. `None` when this driver does not carry the stream, or carries
    /// more than one that the counter's label could name.
    pub channel: Option<String>,
    /// The recording position counter's id.
    pub counter_id: i32,
    /// Where the recording has got to.
    pub recorded: i64,
    /// The stream's position on this driver: its publisher's position, else
    /// its receiver's high-water mark. `None` when this driver has neither
    /// (the stream is published elsewhere and not received here).
    pub source: Option<i64>,
    /// Source minus recorded, at least 0.
    pub lag: Option<i64>,
    /// Why the source and the lag are unknown, when they are.
    pub note: Option<String>,
}

/// What a recording position counter's label names
/// (`rec-pos: <recording id> <session id> <stream id> <channel> - archiveId=<id>`).
pub(crate) struct Label {
    /// The recording id.
    pub recording_id: i64,
    /// The session id of the recorded stream.
    pub session_id: i32,
    /// The stream id of the recorded stream.
    pub stream_id: i32,
    /// The channel of the recorded stream, when the label names one. The
    /// counter's label buffer cuts a long channel short, so this may be only
    /// the start of it.
    pub channel: Option<String>,
    /// The archive that records it, when the label names one.
    pub archive_id: Option<i64>,
    /// Whether the label names no archive, so it may have been cut short and
    /// its channel may be only the start of the stream's.
    pub cut: bool,
}

/// The ids in a recording position counter's label
/// (`rec-pos: <recording id> <session id> <stream id> <channel> - archiveId=<id>`):
/// the recording, the session and stream of the recorded stream, the channel
/// it is on and the archive that records it.
pub(crate) fn label_ids(label: &str) -> Option<Label> {
    let words: Vec<&str> = label
        .strip_prefix("rec-pos: ")?
        .split_whitespace()
        .collect();
    let recording_id = words.first()?.parse().ok()?;
    let session_id = words.get(1)?.parse().ok()?;
    let stream_id = words.get(2)?.parse().ok()?;
    // The channel comes next; the archive id is the last part of the label,
    // written after " - ".
    let tail = words.get(3..).unwrap_or_default().join(" ");
    let (channel, archive) = tail.rfind("archiveId=").map_or_else(
        || (tail.trim().to_owned(), None),
        |at| {
            let head = tail[..at].trim_end();
            let head = head.strip_suffix(" -").unwrap_or(head);
            (
                head.trim().to_owned(),
                tail[at + "archiveId=".len()..].split_whitespace().next(),
            )
        },
    );
    let archive_id = archive.and_then(|a| a.parse().ok());
    Some(Label {
        recording_id,
        session_id,
        stream_id,
        channel: (!channel.is_empty()).then_some(channel),
        archive_id,
        cut: archive_id.is_none(),
    })
}

/// The lag of recording `recording_id` of archive `archive_id`.
///
/// Two archives recording through one driver can both have a recording 3, so
/// the archive counts; a label that names none, or an unknown archive
/// (`None`), matches on the recording alone.
#[must_use]
pub fn find_lag(lags: &[Lag], archive_id: Option<i64>, recording_id: i64) -> Option<&Lag> {
    lags.iter().find(|l| {
        l.recording_id == recording_id
            && archive_id
                .zip(l.archive_id)
                .is_none_or(|(want, got)| want == got)
    })
}

/// The archive id a Recordings status line names (`archive <id> on ...`).
#[must_use]
pub fn status_archive_id(status: &str) -> Option<i64> {
    status
        .strip_prefix("archive ")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// The stream of `streams` that a recording position counter's label names,
/// and how many of them it could name: more than one means the tool cannot
/// tell which one the recording records.
fn named_stream<'a>(streams: &'a [Stream], label: &Label) -> (Option<&'a Stream>, usize) {
    let mut found = None;
    let mut count = 0;
    for st in streams {
        if st.session_id != label.session_id || st.stream_id != label.stream_id {
            continue;
        }
        if let Some(ch) = &label.channel
            && !names_channel(ch, &st.channel, label.cut)
        {
            continue;
        }
        count += 1;
        if found.is_none() {
            found = Some(st);
        }
    }
    (found, count)
}

/// Whether the channel a recording position counter's label names is the
/// channel of the stream on `channel`: the same text, the same stream
/// written differently, or the label's text cut short by the counter's label
/// buffer (which may have happened when the label names no archive).
fn names_channel(label_channel: &str, channel: &str, cut: bool) -> bool {
    crate::streams::same_stream(label_channel, channel)
        || (cut && channel.starts_with(label_channel))
}

/// C4: each recording position counter in `s` against its stream's
/// position on the same driver, by the channel its label names.
#[must_use]
pub fn lags(s: &Snapshot) -> Vec<Lag> {
    let streams = streams(s);
    let mut out: Vec<Lag> = s
        .counters
        .iter()
        .filter(|c| c.type_id == RECORDING_POSITION_TYPE)
        .filter_map(|c| {
            let label = label_ids(&c.label)?;
            let (first, count) = named_stream(&streams, &label);
            // Two streams with the same session id and stream id on different
            // channels: the label's channel says which one this recording
            // records. When it names none, or names one that more than one
            // stream could be, the lag is unknown rather than guessed.
            let (stream, note) = match count {
                0 => (None, None),
                1 => (first, None),
                many => {
                    let why = match &label.channel {
                        Some(_) => "the counter's label names a channel that this driver carries on more than one stream",
                        None => "this driver carries more than one stream with this session id and stream id",
                    };
                    (
                        None,
                        Some(format!("{why} ({many} streams)")),
                    )
                }
            };
            let source = stream.and_then(|st| {
                st.publisher
                    .and_then(|p| p.position)
                    .or_else(|| st.receiver.and_then(|r| r.hwm))
            });
            Some(Lag {
                archive_id: label.archive_id,
                recording_id: label.recording_id,
                session_id: label.session_id,
                stream_id: label.stream_id,
                channel: stream.map(|st| st.channel.clone()),
                counter_id: c.id,
                recorded: c.value,
                source,
                lag: source.map(|p| p.saturating_sub(c.value).max(0)),
                note,
            })
        })
        .collect();
    out.sort_by_key(|l| (l.recording_id, l.archive_id));
    out
}

/// The archives whose own counters (recording position, error, cycle and
/// control session counters) are on the driver of `s`, by the id their labels
/// name; `None` when it has none.
#[must_use]
pub fn seen(s: &Snapshot) -> Option<BTreeSet<i64>> {
    let mut own = s
        .counters
        .iter()
        .filter(|c| {
            // Type 0 is the driver's system counters; persistent subscriptions
            // (no key) are a client's, so they are not an archive's own.
            c.type_id != 0
                && doc(c.type_id)
                    .is_some_and(|d| d.area == Area::Archive && d.key != KeyLayout::None)
        })
        .peekable();
    own.peek()?;
    Some(
        own.filter_map(|c| {
            c.label
                .split_whitespace()
                .find_map(|w| w.strip_prefix("archiveId=")?.parse().ok())
        })
        .collect(),
    )
}

/// The Recordings tab with no control session: what the recording position
/// counters hold ([`lags`]), one row per active recording.
#[must_use]
pub fn counters_table(s: &Snapshot) -> Table {
    let opt = |v: Option<i64>| v.map_or_else(|| "-".into(), |v| v.to_string());
    Table {
        columns: vec![
            "recording",
            "archive",
            "stream",
            "session",
            "rec pos",
            "source pos",
            "lag",
        ],
        numeric: vec![true; 7],
        rows: lags(s)
            .into_iter()
            .map(|l| {
                vec![
                    l.recording_id.to_string(),
                    opt(l.archive_id),
                    l.stream_id.to_string(),
                    l.session_id.to_string(),
                    l.recorded.to_string(),
                    opt(l.source),
                    opt(l.lag),
                ]
            })
            .collect(),
    }
}

/// The lag columns.
pub const LAG_COLUMNS: [(&str, usize, bool); 8] = [
    ("archive", 20, true),
    ("recording", 20, true),
    ("stream", 11, true),
    ("session", 11, true),
    ("counter", 11, true),
    ("recorded", 20, true),
    ("source pos", 20, true),
    ("lag", 0, false),
];

/// A lag as a table line.
#[must_use]
pub fn lag_line(l: &Lag) -> String {
    let opt = |v: Option<i64>| v.map_or_else(|| "-".into(), |v| v.to_string());
    fixed_line(
        &LAG_COLUMNS,
        &[
            opt(l.archive_id),
            l.recording_id.to_string(),
            l.stream_id.to_string(),
            l.session_id.to_string(),
            l.counter_id.to_string(),
            l.recorded.to_string(),
            opt(l.source),
            opt(l.lag),
        ],
    )
}

/// The detail rows of one recording: its descriptor and, when known, its
/// positions and lag.
#[must_use]
pub fn detail(d: &Descriptor, p: Option<&Positions>, lag: Option<&Lag>) -> Vec<(String, String)> {
    let pos = |v: i64| {
        if v == NULL_POSITION {
            "-".into()
        } else {
            v.to_string()
        }
    };
    let mut out = vec![
        ("recording id".to_owned(), d.recording_id.to_string()),
        ("stream".into(), d.stream_id.to_string()),
        ("session".into(), d.session_id.to_string()),
        ("channel".into(), d.original_channel.clone()),
        ("stripped channel".into(), d.stripped_channel.clone()),
        ("source".into(), d.source_identity.clone()),
        ("start position".into(), d.start_position.to_string()),
        ("stop position".into(), pos(d.stop_position)),
        (
            "started (UTC)".into(),
            crate::tables::utc(d.start_timestamp),
        ),
        (
            "stopped (UTC)".into(),
            if d.stop_timestamp == NULL_POSITION {
                "-".into()
            } else {
                crate::tables::utc(d.stop_timestamp)
            },
        ),
        ("initial term id".into(), d.initial_term_id.to_string()),
        ("term length".into(), d.term_buffer_length.to_string()),
        (
            "segment file length".into(),
            d.segment_file_length.to_string(),
        ),
        ("MTU".into(), d.mtu_length.to_string()),
    ];
    if let Some(p) = p {
        out.push(("recording position".into(), pos(p.recording)));
        out.push(("max recorded position".into(), pos(p.max_recorded)));
    }
    if let Some(l) = lag {
        out.push((
            "lag".into(),
            l.lag.map_or_else(|| "-".into(), |v| v.to_string()),
        ));
        if let Some(n) = &l.note {
            out.push(("lag note".into(), n.clone()));
        }
    }
    out.into_iter().map(|(k, v)| (k, clean(&v))).collect()
}

/// The Recordings tab's rows from a listing (without the lag columns, which
/// [`crate::Monitor`] adds from the driver's counters).
#[must_use]
pub fn recordings_table<'a>(list: impl IntoIterator<Item = &'a Descriptor>) -> Table {
    Table {
        columns: RECORDING_COLUMNS.iter().map(|c| c.0).collect(),
        numeric: RECORDING_COLUMNS.iter().map(|c| c.2).collect(),
        rows: list
            .into_iter()
            .map(|d| recording_cells(d).iter().map(|c| clean(c)).collect())
            .collect(),
    }
}

/// What an [`ArchiveFeed`] reads: an archive tab's rows and status line.
pub type TabRead = (Tab, Table, String);

/// The archive tabs' reader: a thread per source.
///
/// A slow or dead archive never stalls the screen. Each sends its tab's rows every `interval`; a
/// read that fails sends its reason as the status line and is tried again.
/// Dropping the feed stops the threads and waits for them, at most
/// [`JOIN_WITHIN`] (the online one closes its session first).
#[derive(Debug)]
pub struct ArchiveFeed {
    rx: Receiver<TabRead>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

/// How long dropping an [`ArchiveFeed`] waits for its threads: one that is
/// still connecting (a connect waits up to ten seconds) is left to finish
/// by itself rather than hold the screen's exit.
pub const JOIN_WITHIN: Duration = Duration::from_secs(2);

impl ArchiveFeed {
    /// Start reading `control`'s archive through the driver in `aeron_dir`
    /// (Recordings) and the directory `archive_dir` (Archive dir), each when given.
    #[must_use]
    pub fn start(
        aeron_dir: &Path,
        control: Option<Control>,
        archive_dir: Option<&Path>,
        interval: Duration,
    ) -> Self {
        let (tx, rx) = sync_channel(4);
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        #[cfg(feature = "archive")]
        if let Some(control) = control {
            let (tx, stop, dir) = (tx.clone(), Arc::clone(&stop), aeron_dir.to_path_buf());
            threads.push(std::thread::spawn(move || {
                online_reader(&dir, &control, interval, &tx, &stop);
                #[cfg(feature = "test-seams")]
                hold_readers();
            }));
        }
        #[cfg(not(feature = "archive"))]
        if let Some(_control) = control {
            // Nothing to read with: say so once, in place of the rows.
            let _ = tx.send((Tab::Recordings, recordings_table(&[]), NO_READER.into()));
        }
        #[cfg(not(feature = "archive"))]
        let _ = aeron_dir;
        if let Some(dir) = archive_dir {
            let (stop, dir) = (Arc::clone(&stop), dir.to_path_buf());
            threads.push(std::thread::spawn(move || {
                let mut before = None;
                while !stop.load(Ordering::Relaxed) {
                    let (table, status, disk) = crate::archive_dir::dir_tab(
                        &dir,
                        before.as_ref(),
                        crate::snapshot::now_ms(),
                    );
                    before = disk;
                    if tx.send((Tab::ArchiveDir, table, status)).is_err() {
                        return;
                    }
                    nap(interval, &stop);
                }
            }));
        }
        Self { rx, stop, threads }
    }

    /// What the readers sent since the last call.
    #[must_use]
    pub fn drain(&self) -> Vec<TabRead> {
        self.rx.try_iter().collect()
    }

    /// Tell the readers to stop and hand back their threads without waiting
    /// for them. A reader that is still connecting finishes its connect and
    /// ends without listing; until it has, the client is still being closed
    /// ([`crate::tap::Closing`]).
    #[must_use]
    pub fn close(mut self) -> crate::tap::Closing {
        self.stop.store(true, Ordering::Relaxed);
        crate::tap::Closing::new(std::mem::take(&mut self.threads))
    }
}

#[cfg(feature = "test-seams")]
static HOLD_READERS_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Test seam (feature `test-seams`): every reader thread, on ending, waits
/// `ms` first, as one still connecting to a slow driver does.
#[cfg(feature = "test-seams")]
#[doc(hidden)]
pub fn hold_readers_for(ms: u64) {
    HOLD_READERS_MS.store(ms, Ordering::Relaxed);
}

/// Wait as long as [`hold_readers_for`] says.
#[cfg(feature = "test-seams")]
pub(crate) fn hold_readers() {
    let ms = HOLD_READERS_MS.load(Ordering::Relaxed);
    if ms > 0 {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

impl Drop for ArchiveFeed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let until = Instant::now() + JOIN_WITHIN;
        while self.threads.iter().any(|t| !t.is_finished()) && Instant::now() < until {
            // A reader blocked on a full queue needs room to see the stop.
            self.rx.try_iter().for_each(drop);
            std::thread::sleep(Duration::from_millis(5));
        }
        for t in std::mem::take(&mut self.threads) {
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

/// Sleep for `d`, returning early once the feed is dropped or interrupted.
fn nap(d: Duration, stop: &AtomicBool) {
    let until = Instant::now() + d;
    while !stop.load(Ordering::Relaxed) && !crate::embedded::interrupted() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
}

/// The Recordings reader: connect, then list every `interval`; on a failure
/// say why and connect again after `interval`.
#[cfg(feature = "archive")]
fn online_reader(
    dir: &Path,
    control: &Control,
    interval: Duration,
    tx: &SyncSender<TabRead>,
    stop: &AtomicBool,
) {
    let empty = || recordings_table(&[]);
    while !stop.load(Ordering::Relaxed) {
        let session = match Online::connect_until(dir, control, Duration::from_secs(10), stop) {
            Ok(s) => s,
            Err(e) => {
                if stop.load(Ordering::Relaxed)
                    || tx.send((Tab::Recordings, empty(), e.to_string())).is_err()
                {
                    return;
                }
                nap(interval, stop);
                continue;
            }
        };
        let (shown, _) = control.shown();
        let mut listing = Listing::default();
        while !stop.load(Ordering::Relaxed) {
            let (read, failed) = match listing.refresh(&session, Instant::now()) {
                Ok(()) => {
                    let note = listing
                        .note()
                        .map_or_else(String::new, |n| format!(" ({n})"));
                    let status = format!(
                        "archive {} on {shown} stream {}: {} recordings{note} (read requests only; this tool is a client of the driver it goes through)",
                        session.archive_id(),
                        control.stream_id,
                        listing.len()
                    );
                    ((Tab::Recordings, listing.table(), clean(&status)), false)
                }
                Err(e) => ((Tab::Recordings, empty(), e.to_string()), true),
            };
            if tx.send(read).is_err() {
                return;
            }
            nap(interval.max(MIN_REFRESH), stop);
            if failed {
                // Connect again: the session may be gone with its archive.
                break;
            }
        }
    }
}

#[cfg(test)]
mod feed_tests {
    use super::*;

    /// Dropping the feed ends its reader threads before it returns: a
    /// process that quits with a reader still running leaves its session
    /// open on the archive.
    #[test]
    fn dropping_the_feed_joins_its_reader_threads() {
        let dir = std::env::temp_dir().join(format!("ergo-feed-join-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let feed = ArchiveFeed::start(&dir, None, Some(&dir), Duration::from_millis(50));
        let stop = Arc::clone(&feed.stop);
        // The reader has started: it has sent its first rows.
        let until = Instant::now() + Duration::from_secs(5);
        while feed.drain().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(feed);
        // Only this handle is left: the thread's clone went with the thread.
        assert_eq!(Arc::strong_count(&stop), 1);
        let _ = std::fs::remove_dir(&dir);
    }
}
