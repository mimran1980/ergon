//! The archive tabs' online source (spec 9.1) and recording lag (C4).
//!
//! `Online` (feature `archive`) keeps the archive client private. The
//! request gate checks [`READ_REQUESTS`] and one narrow exception in
//! [`replay`]. Cancellation can stop an unfinished replay using the full
//! session ID returned when this tool started it.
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
use ergo_aeron::bindings::aeron_archive_recording_descriptor_t;
#[cfg(feature = "archive")]
use ergo_aeron::{
    Aeron, AeronArchive, AeronArchiveContext, AeronArchiveRecordingDescriptor, AeronContext,
    Borrowed,
};
use serde::Serialize;

use crate::archive_dir::{
    Descriptor, NULL_POSITION, RECORDING_COLUMNS, fixed_line, position_cell, recording_cells,
    time_cell,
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
pub const NO_READER: &str =
    "built without the archive control reader (rebuild with the `archive` cargo feature)";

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
    driver_dir: std::path::PathBuf,
    attached: Option<crate::snapshot::Pulse>,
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
fn native_descriptor_bytes(
    d: &AeronArchiveRecordingDescriptor<Borrowed<aeron_archive_recording_descriptor_t>>,
) -> usize {
    let text_size = |n: usize| if n == 0 { 0 } else { n.max(NOT_UTF8.len()) };
    let text = text_size(d.stripped_channel_length())
        .saturating_add(text_size(d.original_channel_length()))
        .saturating_add(text_size(d.source_identity_length()));
    DESCRIPTOR_OVERHEAD.saturating_add(text.saturating_mul(2))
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

/// A descriptor's text. ergo-aeron's getters return "" for bytes that are not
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
    fn text_the_getter_could_not_read_is_marked_not_shown_as_empty() {
        assert_eq!(text("aeron:ipc", 9), "aeron:ipc");
        assert_eq!(text("", 0), "");
        assert_eq!(text("", 3), NOT_UTF8);
    }
}

/// How often a connect that is waiting looks at the driver's heartbeat.
#[cfg(feature = "archive")]
const DRIVER_LOOK: Duration = Duration::from_millis(100);

#[cfg(feature = "archive")]
const DRIVER_STOPPED: &str = "the driver closed or is not responding (its heartbeat is older than its liveness timeout): no client is kept on it";

/// Whether the driver in `dir` has stopped, for a client already made on it
/// (`attached` is the header it attached to, if one could be read, moved on
/// by [`attached_after`] once a driver is seen beating): a closed
/// driver (negative heartbeat), one whose heartbeat is older than its
/// liveness timeout, a `cnc.dat` that is gone (a driver that deletes its
/// directory when it closes) or another driver in the directory (a different
/// pid or start time) all count, because the client holds the first driver's
/// files. Reads the header by offset; no client is made. The heartbeat is one
/// aligned 8-byte `pread` against the driver's store: a kernel copy, which
/// POSIX does not promise is atomic against the driver's store. A torn value
/// is read as another number: one that is not a valid beat can end one
/// connect early (the feed retries), and one that looks fresh only delays the
/// finding by one 100 ms look.
#[cfg(feature = "archive")]
fn driver_stopped(dir: &Path, attached: &mut Option<crate::snapshot::Pulse>) -> bool {
    crate::snapshot::pulse(dir).map_or_else(
        |_| cnc_gone(dir),
        |p| {
            let stopped = pulse_stopped(&p, attached.as_ref(), crate::snapshot::now_ms());
            *attached = attached_after(*attached, &p);
            stopped
        },
    )
}

/// Whether `dir` has no `cnc.dat` (a driver that deletes its directory when
/// it closes). A file that cannot be looked at is not "gone".
#[cfg(feature = "archive")]
fn cnc_gone(dir: &Path) -> bool {
    matches!(dir.join("cnc.dat").try_exists(), Ok(false))
}

/// Whether the driver changed while the client attached: `before` is the
/// header read before the client was made, `after` the one read as soon as
/// the client had started, and `gone` whether `cnc.dat` is missing (only
/// looked at when `after` could not be read). With no readable `before` (a
/// driver that is starting) the client is held to no identity, but a closed,
/// stale or missing driver is still a stopped one.
#[cfg(feature = "archive")]
fn stopped_across_start(
    before: Option<&crate::snapshot::Pulse>,
    after: Option<&crate::snapshot::Pulse>,
    gone: bool,
    now_ms: i64,
) -> bool {
    after.map_or(gone, |a| pulse_stopped(a, before, now_ms))
}

/// The archive client's context for `control`'s session on `aeron`: the
/// channels, the stream, and an error handler that only stores into
/// `last_error`. The error is the text of what failed.
#[cfg(feature = "archive")]
fn archive_context(
    aeron: &Aeron,
    control: &Control,
    last_error: &Arc<ClientErrors>,
) -> Result<AeronArchiveContext, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let ctx = AeronArchiveContext::new().map_err(|e| text(&e))?;
    ctx.set_message_timeout(ctx.get_message_timeout().min(Duration::from_secs(5)))
        .map_err(|e| text(&e))?;
    ctx.set_aeron(aeron).map_err(|e| text(&e))?;
    let request = CString::new(control.channel.as_str()).map_err(|e| text(&e))?;
    // No viewer guards on this channel: its one subscriber is this
    // session, so nobody else shares the stream, and a response lost to
    // `reliable=false` would fail the request that asked for it.
    let response = CString::new(lossless(&control.response_channel())).map_err(|e| text(&e))?;
    ctx.set_control_request_channel(&request)
        .map_err(|e| text(&e))?;
    ctx.set_control_request_stream_id(control.stream_id)
        .map_err(|e| text(&e))?;
    ctx.set_control_response_channel(&response)
        .map_err(|e| text(&e))?;
    let kept = Arc::clone(last_error);
    ctx.set_error_handler(Some(move |code: i32, message: &str| {
        kept.record(code, message);
    }))
    .map_err(|e| text(&e))?;
    Ok(ctx)
}

/// The header a client is held to after one look: `p` replaces `attached`
/// once the driver the client attached to (the same pid and start time) is
/// seen beating, so a heartbeat back at 0 afterwards is a cleared header.
/// With nothing readable at attach, the first pulse seen beating is latched
/// for the same reason: a later read cannot un-attach it.
#[cfg(feature = "archive")]
const fn attached_after(
    attached: Option<crate::snapshot::Pulse>,
    p: &crate::snapshot::Pulse,
) -> Option<crate::snapshot::Pulse> {
    match attached {
        Some(a)
            if a.heartbeat_ms == 0
                && p.heartbeat_ms > 0
                && a.pid == p.pid
                && a.start_ms == p.start_ms =>
        {
            Some(*p)
        }
        None if p.heartbeat_ms > 0 => Some(*p),
        other => other,
    }
}

/// [`driver_stopped`] on a header `p` already read. A heartbeat of 0 is a
/// header written but not yet beaten: a driver that is starting, but only
/// while it started within its liveness timeout and the client (if one is
/// made) never saw it beat. A header that stays at 0 longer than that, or
/// goes back to 0 after a beat, belongs to a driver that is gone.
#[cfg(feature = "archive")]
fn pulse_stopped(
    p: &crate::snapshot::Pulse,
    attached: Option<&crate::snapshot::Pulse>,
    now_ms: i64,
) -> bool {
    let starting = p.heartbeat_ms == 0
        && attached.is_none_or(|a| a.heartbeat_ms == 0)
        && p.start_ms > 0
        && now_ms.saturating_sub(p.start_ms) <= p.liveness_ms();
    p.heartbeat_ms < 0
        || attached.is_some_and(|a| a.pid != p.pid || a.start_ms != p.start_ms)
        || (p.heartbeat_ms > 0 && p.heartbeat_age_ms(now_ms) > p.liveness_ms())
        || (p.heartbeat_ms == 0 && !starting)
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
    /// in time, or at once when the driver's header says it closed or its
    /// heartbeat is older than its liveness timeout (before the client is
    /// made, and every 100 ms while the session connects, when the driver's
    /// `cnc.dat` is gone or another driver is in the directory as well). A
    /// driver that was killed leaves its heartbeat as it was, so it is found
    /// once that heartbeat is older than the liveness timeout (10 s by
    /// default), not at once.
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
    /// As [`Self::connect`] (the driver check included);
    /// [`ArchiveError::Refused`] when `stop` was set.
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
        // A client made on a driver that has stopped waits out its whole
        // connect time with the driver's files mapped: make none.
        // The header is kept: the client is held to this driver below.
        let before = crate::snapshot::pulse(aeron_dir).ok();
        if before
            .as_ref()
            .is_some_and(|p| pulse_stopped(p, None, crate::snapshot::now_ms()))
        {
            return Err(fail(&DRIVER_STOPPED));
        }
        let last_error = Arc::new(ClientErrors::default());
        let context = AeronContext::new().map_err(|e| fail(&e))?;
        let cdir = CString::new(aeron_dir.as_os_str().as_encoded_bytes()).map_err(|e| fail(&e))?;
        context.set_dir(&cdir).map_err(|e| fail(&e))?;
        context
            .set_client_name(c"ergo-aeron-tools archive reader")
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
        // The driver this client attached to, for the looks below: the one
        // seen before the client was made, or the client holds files nobody
        // serves.
        let after = crate::snapshot::pulse(aeron_dir).ok();
        if stopped_across_start(
            before.as_ref(),
            after.as_ref(),
            after.is_none() && cnc_gone(aeron_dir),
            crate::snapshot::now_ms(),
        ) {
            return Err(fail(&DRIVER_STOPPED));
        }
        let mut attached = after.or(before);
        let ctx = archive_context(&aeron, control, &last_error).map_err(|e| fail(&e))?;
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        // The context holds `aeron`, so the connect uses it.
        let connecting = ctx.async_connect().map_err(|e| fail(&e))?;
        // Polled here, not with `poll_blocking`, so the stop is seen between
        // polls (the client's own conductor thread does the work).
        let until = Instant::now() + timeout;
        let mut next_look = Instant::now() + DRIVER_LOOK;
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
            // A driver that stops mid-connect would otherwise keep this
            // client, and its files, until `timeout`.
            if Instant::now() >= next_look {
                if driver_stopped(aeron_dir, &mut attached) {
                    return Err(fail(&DRIVER_STOPPED));
                }
                next_look = Instant::now() + DRIVER_LOOK;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        Ok(Self {
            archive,
            aeron,
            _context: context,
            driver_dir: aeron_dir.to_path_buf(),
            attached,
            replay_channel: control.response_channel(),
            channel,
            hidden,
            last_error,
            #[cfg(feature = "test-seams")]
            refuse_replay: AtomicBool::new(false),
        })
    }

    fn driver_lost(&self) -> bool {
        let mut attached = self.attached;
        self.aeron.is_closed() || driver_stopped(&self.driver_dir, &mut attached)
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
        let (found, partial) = self.list_with_budget(from, count, filter, LIST_BYTES)?;
        if partial {
            return Err(ArchiveError::Refused(
                "recording descriptions exceeded the listing byte limit; request a smaller range"
                    .into(),
            ));
        }
        Ok(found)
    }

    fn list_with_budget(
        &self,
        from: i64,
        count: i32,
        filter: Option<(&str, i32)>,
        mut bytes: usize,
    ) -> Result<(Vec<Descriptor>, bool), ArchiveError> {
        let count = count.clamp(0, MAX_LIST);
        let mut found = Vec::new();
        let mut partial = false;
        let mut retain = |d: &AeronArchiveRecordingDescriptor<
            Borrowed<aeron_archive_recording_descriptor_t>,
        >| {
            if partial {
                return;
            }
            if let Some(left) = bytes.checked_sub(native_descriptor_bytes(d)) {
                found.push(descriptor(d));
                bytes = left;
            } else {
                partial = true;
            }
        };
        match filter {
            Some((channel, stream)) => {
                let channel = CString::new(channel).map_err(|e| self.fail(&e))?;
                self.archive
                    .list_recordings_for_uri_fn(from, count, &channel, stream, &mut retain)
                    .map_err(|e| self.fail(&e))?;
            }
            None => {
                self.archive
                    .list_recordings_fn(from, count, &mut retain)
                    .map_err(|e| self.fail(&e))?;
            }
        }
        Ok((found, partial))
    }

    /// The descriptor of recording `id`, if the archive has it.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Aeron`] when the request fails.
    pub fn recording(&self, id: i64) -> Result<Option<Descriptor>, ArchiveError> {
        let mut found = None;
        let mut too_large = false;
        self.archive
            .list_recording_fn(id, |d| {
                too_large = native_descriptor_bytes(d) > LIST_BYTES;
                if !too_large {
                    found = Some(descriptor(d));
                }
            })
            .map_err(|e| self.fail(&e))?;
        if too_large {
            return Err(ArchiveError::Refused(
                "recording description exceeded the listing byte limit".into(),
            ));
        }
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
                .map_err(|e| self.fail(&e))?
                .unwrap_or(NULL_POSITION),
            recording: self
                .archive
                .get_recording_position(id)
                .map_err(|e| self.fail(&e))?
                .unwrap_or(NULL_POSITION),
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

    /// List descriptors up to a byte allowance and report whether it cut the list.
    /// The default source lets the listing apply the allowance on retention.
    ///
    /// # Errors
    ///
    /// [`ArchiveError`] when the request fails.
    fn list_bounded(
        &self,
        from: i64,
        count: i32,
        _bytes: usize,
    ) -> Result<(Vec<Descriptor>, bool), ArchiveError> {
        self.list(from, count).map(|list| (list, false))
    }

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

    fn list_bounded(
        &self,
        from: i64,
        count: i32,
        bytes: usize,
    ) -> Result<(Vec<Descriptor>, bool), ArchiveError> {
        self.list_with_budget(from, count, None, bytes)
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

const LIST_BYTES: usize = crate::budget::ARCHIVE;
const DESCRIPTOR_OVERHEAD: usize = 320;

const fn descriptor_bytes(d: &Descriptor) -> usize {
    DESCRIPTOR_OVERHEAD
        + 2 * (d.stripped_channel.capacity()
            + d.original_channel.capacity()
            + d.source_identity.capacity())
}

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
    bytes: usize,
    byte_cut: bool,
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
            let (list, cut) = source.list_bounded(0, MAX_LIST, LIST_BYTES)?;
            self.known.clear();
            self.bytes = 0;
            self.cut = false;
            self.byte_cut = false;
            self.add(list);
            self.byte_cut |= cut;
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
            if !self.cut && !self.byte_cut {
                let remaining = MAX_LIST - i32::try_from(self.known.len()).unwrap_or(MAX_LIST);
                let (list, cut) =
                    source.list_bounded(self.next, remaining, LIST_BYTES - self.bytes)?;
                self.add(list);
                self.byte_cut |= cut;
            }
            for id in self.due() {
                self.asked.insert(id, now);
                if let Some(d) = source.recording(id)?.filter(|d| d.recording_id == id) {
                    self.retain(d);
                } else {
                    if let Some(d) = self.known.remove(&id) {
                        self.bytes -= descriptor_bytes(&d);
                    }
                    self.asked.remove(&id);
                }
            }
        }
        self.next = self.known.keys().next_back().map_or(0, |id| id + 1);
        Ok(())
    }

    fn add(&mut self, entries: Vec<Descriptor>) {
        for descriptor in entries {
            if self.cut || !self.retain(descriptor) {
                break;
            }
            self.cut = self.known.len() >= usize::try_from(MAX_LIST).unwrap_or(usize::MAX);
        }
    }

    fn retain(&mut self, d: Descriptor) -> bool {
        let old = self.known.get(&d.recording_id).map_or(0, descriptor_bytes);
        let next = self.bytes - old + descriptor_bytes(&d);
        if next > LIST_BYTES {
            self.byte_cut = true;
            return false;
        }
        self.known.insert(d.recording_id, d);
        self.bytes = next;
        true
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
        if self.byte_cut {
            return Some(format!(
                "partial data: {} recordings fit the listing byte budget",
                self.len()
            ));
        }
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
    /// The archive that records it, when the label names one. A label that
    /// names none may have been cut short, so its channel may be only the
    /// start of the stream's.
    pub archive_id: Option<i64>,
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
            && !names_channel(ch, &st.channel, label.archive_id.is_none())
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
    lags_to(s, |r| r.hwm)
}

/// [`lags`] behind what each recording could have read: an image's receiver
/// position, which stops at a gap until the lost packet arrives. Its high-water
/// mark does not, and nothing past the gap can be recorded yet.
pub(crate) fn readable_lags(s: &Snapshot) -> Vec<Lag> {
    lags_to(s, |r| r.position)
}

fn lags_to(s: &Snapshot, received: impl Fn(crate::streams::Receiver) -> Option<i64>) -> Vec<Lag> {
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
                    .or_else(|| st.receiver.and_then(&received))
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
    let mut out = vec![
        ("recording id".to_owned(), d.recording_id.to_string()),
        ("stream".into(), d.stream_id.to_string()),
        ("session".into(), d.session_id.to_string()),
        ("channel".into(), d.original_channel.clone()),
        ("stripped channel".into(), d.stripped_channel.clone()),
        ("source".into(), d.source_identity.clone()),
        ("start position".into(), d.start_position.to_string()),
        ("stop position".into(), position_cell(d.stop_position)),
        (
            "started (UTC)".into(),
            crate::tables::utc(d.start_timestamp),
        ),
        ("stopped (UTC)".into(), time_cell(d.stop_timestamp)),
        ("initial term id".into(), d.initial_term_id.to_string()),
        ("term length".into(), d.term_buffer_length.to_string()),
        (
            "segment file length".into(),
            d.segment_file_length.to_string(),
        ),
        ("MTU".into(), d.mtu_length.to_string()),
    ];
    if let Some(p) = p {
        out.push(("recording position".into(), position_cell(p.recording)));
        out.push((
            "max recorded position".into(),
            position_cell(p.max_recorded),
        ));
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
    let mut room = crate::budget::Allowance::new(LIST_BYTES);
    let rows = list
        .into_iter()
        .map(|d| recording_cells(d).iter().map(|c| clean(c)).collect())
        .take_while(|row| room.take(crate::budget::row_bytes(row)))
        .collect();
    Table {
        columns: RECORDING_COLUMNS.iter().map(|c| c.0).collect(),
        numeric: RECORDING_COLUMNS.iter().map(|c| c.2).collect(),
        rows,
    }
}

/// An archive tab's status line, with what a front end decides by, so that it
/// never reads the words.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The archive the control session is connected to; `None` while it is
    /// not.
    pub archive_id: Option<i64>,
    /// The line shown.
    pub text: String,
}

impl Status {
    /// The line of a session connected to archive `archive_id`.
    #[must_use]
    pub fn connected(archive_id: i64, text: impl Into<String>) -> Self {
        Self {
            archive_id: Some(archive_id),
            text: text.into(),
        }
    }
}

/// A line with no session behind it.
impl From<String> for Status {
    fn from(text: String) -> Self {
        Self {
            archive_id: None,
            text,
        }
    }
}

impl From<&str> for Status {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// What an [`ArchiveFeed`] reads: an archive tab's rows and status line.
pub type TabRead = (Tab, Table, Status);

/// An archive tab refresh and any partial-data notes from its scans.
pub type TabUpdate = (TabRead, Vec<String>);

/// The archive tabs' reader: a thread per source.
///
/// A slow or dead archive never stalls the screen. Each sends its tab's rows
/// with at least the requested interval and one second between scans. A read
/// that fails sends its reason as the status line and is tried again.
/// Dropping the feed stops the threads and waits for them, at most
/// [`JOIN_WITHIN`] (the online one closes its session first).
#[derive(Debug)]
pub struct ArchiveFeed {
    rx: Receiver<TabUpdate>,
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
        // One waiting table: each is up to `budget::ARCHIVE` of rows.
        let (tx, rx) = sync_channel(1);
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
            let _ = tx.send((
                (Tab::Recordings, recordings_table(&[]), NO_READER.into()),
                Vec::new(),
            ));
        }
        #[cfg(not(feature = "archive"))]
        let _ = aeron_dir;
        if let Some(dir) = archive_dir {
            let (stop, dir) = (Arc::clone(&stop), dir.to_path_buf());
            threads.push(std::thread::spawn(move || {
                let mut before = None;
                while !stop.load(Ordering::Relaxed) {
                    let read = crate::archive_dir::read_dir_tab(
                        &dir,
                        before.as_ref(),
                        crate::snapshot::now_ms(),
                    );
                    before = read.disk.filter(|_| read.disk_complete);
                    if tx
                        .send((
                            (Tab::ArchiveDir, read.table, read.status.into()),
                            read.partial,
                        ))
                        .is_err()
                    {
                        return;
                    }
                    nap(interval.max(MIN_REFRESH), &stop);
                }
            }));
        }
        Self { rx, stop, threads }
    }

    /// The refresh waiting, if any: at most one table per call, whatever the
    /// readers have sent since the last call (a caller loops until it is
    /// empty).
    #[must_use]
    pub fn drain(&self) -> Vec<TabRead> {
        self.take_update()
            .into_iter()
            .map(|(read, _)| read)
            .collect()
    }

    /// Take the waiting refresh, including its structured partial-data notes.
    #[must_use]
    pub fn take_update(&self) -> Option<TabUpdate> {
        self.rx.try_recv().ok()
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
    tx: &SyncSender<TabUpdate>,
    stop: &AtomicBool,
) {
    let empty = || recordings_table(&[]);
    while !stop.load(Ordering::Relaxed) && !crate::embedded::interrupted() {
        let session = match Online::connect_until(dir, control, Duration::from_secs(10), stop) {
            Ok(s) => s,
            Err(e) => {
                if stop.load(Ordering::Relaxed)
                    || matches!(
                        tx.try_send(((Tab::Recordings, empty(), e.to_string().into()), Vec::new())),
                        Err(std::sync::mpsc::TrySendError::Disconnected(_))
                    )
                {
                    return;
                }
                nap(interval.max(MIN_REFRESH), stop);
                continue;
            }
        };
        let (shown, _) = control.shown();
        let mut listing = Listing::default();
        while !stop.load(Ordering::Relaxed) && !crate::embedded::interrupted() {
            let (read, failed) = match listing.refresh(&session, Instant::now()) {
                Ok(()) => {
                    let table = listing.table();
                    let output_cut = (table.rows.len() < listing.len()).then(|| {
                        format!(
                            "partial data: {} rows fit the table byte budget",
                            table.rows.len()
                        )
                    });
                    let note = listing
                        .note()
                        .or(output_cut)
                        .map_or_else(String::new, |n| format!(" ({n})"));
                    let id = session.archive_id();
                    let status = format!(
                        "archive {id} on {shown} stream {}: {} recordings{note} (listing uses read requests; this tool is a client of the driver it goes through)",
                        control.stream_id,
                        listing.len()
                    );
                    let status = Status::connected(id, clean(&status));
                    ((Tab::Recordings, table, status), false)
                }
                Err(e) => ((Tab::Recordings, empty(), e.to_string().into()), true),
            };
            if matches!(
                tx.try_send((read, Vec::new())),
                Err(std::sync::mpsc::TrySendError::Disconnected(_))
            ) {
                return;
            }
            if failed {
                drop(session);
                nap(MIN_REFRESH, stop);
                break;
            }
            if lost_while_waiting(&session, interval.max(MIN_REFRESH), stop) {
                drop(session);
                let _ = tx.try_send((
                    (Tab::Recordings, empty(), DRIVER_STOPPED.into()),
                    Vec::new(),
                ));
                nap(MIN_REFRESH, stop);
                break;
            }
        }
    }
}

#[cfg(feature = "archive")]
fn lost_while_waiting(session: &Online, interval: Duration, stop: &AtomicBool) -> bool {
    let start = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) || crate::embedded::interrupted() {
            return false;
        }
        if session.driver_lost() {
            return true;
        }
        let remaining = interval.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return false;
        }
        nap(DRIVER_LOOK.min(remaining), stop);
    }
}

#[cfg(all(test, feature = "archive"))]
mod driver_stopped_tests {
    use super::{attached_after, pulse_stopped, stopped_across_start};
    use crate::snapshot::Pulse;

    const NOW: i64 = 1_000_000;

    const fn pulse(heartbeat_ms: i64) -> Pulse {
        Pulse {
            pid: 7,
            start_ms: 500_000,
            heartbeat_ms,
            client_liveness_timeout_ns: 10_000_000_000,
        }
    }

    #[test]
    fn a_fresh_heartbeat_is_a_running_driver() {
        assert!(!pulse_stopped(&pulse(NOW - 9_000), None, NOW));
        assert!(!pulse_stopped(
            &pulse(NOW - 9_000),
            Some(&pulse(NOW - 50)),
            NOW
        ));
    }

    #[test]
    fn a_cleared_or_stale_heartbeat_is_a_stopped_driver() {
        assert!(pulse_stopped(&pulse(-1), None, NOW));
        assert!(pulse_stopped(&pulse(NOW - 10_001), None, NOW));
        assert!(!pulse_stopped(&pulse(NOW - 10_000), None, NOW));
    }

    /// A header with a version but no beat yet, started within the liveness
    /// window, is a driver that is starting, not one whose heartbeat is 56
    /// years old.
    #[test]
    fn a_heartbeat_not_yet_written_is_a_starting_driver() {
        let starting = Pulse {
            start_ms: NOW - 9_000,
            ..pulse(0)
        };
        assert!(!pulse_stopped(&starting, None, NOW));
        // The client attached to this same header, before its first beat.
        assert!(!pulse_stopped(&starting, Some(&starting), NOW));
        // The window is the liveness timeout, as for a heartbeat.
        let edge = Pulse {
            start_ms: NOW - 10_000,
            ..pulse(0)
        };
        assert!(!pulse_stopped(&edge, None, NOW));
    }

    /// A driver that crashed while starting, or an abandoned `cnc.dat`, keeps
    /// a header with no heartbeat for ever: once it started longer ago than
    /// the liveness timeout (or never recorded when) it is stopped.
    #[test]
    fn a_heartbeat_never_written_by_an_old_header_is_a_stopped_driver() {
        let old = Pulse {
            start_ms: NOW - 10_001,
            ..pulse(0)
        };
        let unstamped = Pulse {
            start_ms: 0,
            ..pulse(0)
        };
        assert!(pulse_stopped(&old, None, NOW));
        assert!(pulse_stopped(&unstamped, None, NOW));
    }

    /// The client attached to a driver that was beating: a heartbeat of 0 now
    /// is a cleared header, not a driver that has yet to start.
    #[test]
    fn a_heartbeat_zeroed_after_the_client_saw_one_is_a_stopped_driver() {
        let started = NOW - 1_000;
        let beaten = Pulse {
            start_ms: started,
            ..pulse(NOW - 50)
        };
        let zeroed = Pulse {
            start_ms: started,
            ..pulse(0)
        };
        assert!(pulse_stopped(&zeroed, Some(&beaten), NOW));
    }

    /// The header read before the client was made is the one the client is
    /// held to: if the driver changed while the client attached, the client
    /// holds files nobody serves, whatever the new header says.
    #[test]
    fn a_driver_that_changed_while_the_client_attached_is_a_stopped_one() {
        let before = pulse(NOW - 50);
        let beating = Pulse {
            start_ms: before.start_ms + 1,
            ..pulse(NOW)
        };
        assert!(stopped_across_start(
            Some(&before),
            Some(&beating),
            false,
            NOW
        ));
        // The first driver closed and took its directory: no header to read.
        assert!(stopped_across_start(Some(&before), None, true, NOW));
        assert!(!stopped_across_start(
            Some(&before),
            Some(&pulse(NOW)),
            false,
            NOW
        ));
        // A header that cannot be read but is there is not "gone".
        assert!(!stopped_across_start(Some(&before), None, false, NOW));
        // Nothing was readable before (a driver starting): no identity to hold
        // it to, but a driver that is beating is not stopped.
        assert!(!stopped_across_start(None, Some(&beating), false, NOW));
        assert!(!stopped_across_start(None, None, false, NOW));
        // And one that closed, went stale or took its directory with it by the
        // time the client had started is.
        assert!(stopped_across_start(None, Some(&pulse(-1)), false, NOW));
        assert!(stopped_across_start(
            None,
            Some(&pulse(NOW - 10_001)),
            false,
            NOW
        ));
        assert!(stopped_across_start(None, None, true, NOW));
    }

    /// A client attached to a header with no beat yet: once the same driver is
    /// seen beating, a heartbeat back at 0 is a cleared header, not a driver
    /// that is still starting.
    #[test]
    fn a_driver_seen_beating_after_the_client_attached_is_held_to_it() {
        let started = NOW - 1_000;
        let starting = Pulse {
            start_ms: started,
            ..pulse(0)
        };
        let beating = Pulse {
            start_ms: started,
            ..pulse(NOW - 50)
        };
        let zeroed = starting;
        // Still starting: nothing to note, and not stopped.
        assert_eq!(attached_after(Some(starting), &zeroed), Some(starting));
        assert!(!pulse_stopped(&zeroed, Some(&starting), NOW));
        // It beats: the client is now held to a driver that was seen beating.
        let attached = attached_after(Some(starting), &beating);
        assert_eq!(attached, Some(beating));
        assert!(pulse_stopped(&zeroed, attached.as_ref(), NOW));
        // Another driver's beat is not the one the client attached to.
        let other = Pulse {
            start_ms: started + 1,
            ..beating
        };
        assert_eq!(attached_after(Some(starting), &other), Some(starting));
        // Nothing was readable at attach: the first pulse seen beating is
        // latched (its own case is the test below).
        assert_eq!(attached_after(None, &beating), Some(beating));
    }

    /// Nothing was readable when the client attached: the first pulse seen
    /// beating is latched, so a later read cannot un-attach it. Without the
    /// latch, a heartbeat back at 0 after a beat reads as a driver that is
    /// still starting.
    #[test]
    fn the_first_pulse_seen_beating_is_latched_when_none_was_read_at_attach() {
        let started = NOW - 1_000;
        let beating = Pulse {
            start_ms: started,
            ..pulse(NOW - 50)
        };
        let zeroed = Pulse {
            start_ms: started,
            ..pulse(0)
        };
        // Before the latch takes hold, a zeroed header reads as starting.
        assert!(!pulse_stopped(&zeroed, None, NOW));
        let attached = attached_after(None, &beating);
        assert_eq!(attached, Some(beating));
        // The latch holds: the heartbeat back at 0 is a cleared header.
        assert!(pulse_stopped(&zeroed, attached.as_ref(), NOW));
        // A pulse that has not beaten, or one that closed, is not a live one.
        assert_eq!(attached_after(None, &zeroed), None);
        assert_eq!(attached_after(None, &pulse(-1)), None);
        // And another driver's beat does not take the latch off the first.
        let other = Pulse {
            start_ms: started + 1,
            ..pulse(NOW)
        };
        assert_eq!(attached_after(attached, &other), Some(beating));
        assert!(pulse_stopped(&other, attached.as_ref(), NOW));
    }

    /// With a client made, a driver that is gone for good is told from one
    /// that is merely the same driver, on every field of the identity.
    #[test]
    fn a_client_on_a_cleared_or_other_header_has_a_stopped_driver() {
        let attached = pulse(NOW - 50);
        // Cleared by a clean close (the heartbeat goes negative).
        assert!(pulse_stopped(&pulse(-1), Some(&attached), NOW));
        assert!(pulse_stopped(&pulse(NOW - 10_001), Some(&attached), NOW));
        assert!(!pulse_stopped(&pulse(NOW - 10), Some(&attached), NOW));
    }

    /// The client attached to one driver; another now answers in the same
    /// directory: the client holds files nobody serves.
    #[test]
    fn another_driver_in_the_directory_is_a_stopped_one() {
        let attached = pulse(NOW - 10);
        let replaced_start = Pulse {
            start_ms: attached.start_ms + 1,
            ..pulse(NOW)
        };
        let replaced_pid = Pulse {
            pid: attached.pid + 1,
            ..pulse(NOW)
        };
        assert!(pulse_stopped(&replaced_start, Some(&attached), NOW));
        assert!(pulse_stopped(&replaced_pid, Some(&attached), NOW));
        // Before a client is made there is nothing to be replaced.
        assert!(!pulse_stopped(&replaced_start, None, NOW));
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
