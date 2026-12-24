//! One recording's payload, replayed through the control session (spec 9.1).
//!
//! The archive reads the recording and publishes it to this tool alone; the
//! messages are joined from their fragments as the passive tap joins them.
//! Dropping an unfinished replay asks the archive to stop that session and
//! closes its subscription. It leaves the recording intact.
//!
//! The subscription always names the replay's session (or, on a UDP response
//! channel, an endpoint of its own), so it joins no other publisher's stream
//! and can hold none back. It does back-pressure its own replay: a slow
//! reader gets every message later, not fewer.

#[cfg(feature = "archive")]
use std::ffi::CString;
#[cfg(feature = "archive")]
use std::hash::{BuildHasher, RandomState};
#[cfg(feature = "archive")]
use std::time::{Duration, Instant};

#[cfg(feature = "archive")]
use ergo_aeron::{
    AeronArchiveReplayParams, AeronImage, AeronSubscription, ReplayLimit, ReplaySessionId,
};

use crate::archive_dir::{Descriptor, NULL_POSITION};
#[cfg(feature = "archive")]
use crate::tap::{Assembler, Batch, Captured, TapError};

#[cfg(feature = "archive")]
use super::{ArchiveError, Online, lossless};

/// The stream id replays are asked on (`ERG` and 1): one nothing else is
/// expected to publish or record.
pub const REPLAY_STREAM: i32 = 0x4552_4701;

/// How much of the end of a recording the terminal UI replays before it
/// follows: from the start of the term that holds that byte.
pub const REPLAY_TAIL: i64 = 1 << 20;

/// The most a [`ReplayFrom::Tail`] replays before it follows.
///
/// When the term that holds the tail would put more than this between its
/// start and the end of the recording, an active recording's replay starts at
/// the end, and a stopped one's replays this many bytes from that term's start.
pub const MAX_TAIL: i64 = 4 << 20;

/// Where a replay starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReplayFrom {
    /// The recording's start position.
    #[default]
    Start,
    /// This position, which must be where a frame starts.
    Position(i64),
    /// The start of the term holding the byte this many before the end.
    Tail(i64),
}

/// What of a recording to replay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    /// Where to start.
    pub from: ReplayFrom,
    /// At most this many bytes (default: up to the end as it is now).
    pub length: Option<i64>,
    /// Keep following while the recording is active.
    pub follow: bool,
}

/// What the archive is asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Range {
    /// First position replayed.
    pub position: i64,
    /// Bytes replayed; `i64::MAX` follows the recording as it grows.
    pub length: i64,
}

/// The range of recording `d`, recorded up to `recorded` while it is active,
/// that `wanted` asks for.
///
/// # Errors
///
/// A position outside the recording, or a length under one byte.
pub fn range(d: &Descriptor, recorded: i64, wanted: Wanted) -> Result<Range, String> {
    let active = d.stop_position == NULL_POSITION;
    let end = if active { recorded } else { d.stop_position };
    let start = d.start_position;
    let mut cap = i64::MAX;
    let position = match wanted.from {
        ReplayFrom::Start => start,
        ReplayFrom::Position(p) => p,
        ReplayFrom::Tail(bytes) => {
            let term = i64::from(d.term_buffer_length).max(1);
            let at = (end.saturating_sub(bytes).max(0) / term * term).max(start);
            // When the term that holds the tail is bigger than the cap, do
            // not make the archive read, send and the screen decode most of a
            // term (up to a gigabyte). An active recording starts at the end,
            // where a frame starts too, and follows. A stopped one has no
            // live part, so it replays the first `MAX_TAIL` bytes from the
            // term's start instead of nothing.
            if end.saturating_sub(at) <= MAX_TAIL {
                at
            } else if active {
                end
            } else {
                cap = MAX_TAIL;
                at
            }
        }
    };
    if position < start || position > end {
        return Err(format!(
            "position {position} is outside recording {}: {start} to {end}",
            d.recording_id
        ));
    }
    if wanted.length.is_some_and(|l| l < 1) {
        return Err("a replay's length is at least 1 byte".into());
    }
    let length = if wanted.follow && active {
        i64::MAX
    } else {
        wanted
            .length
            .unwrap_or(i64::MAX)
            .min(cap)
            .min(end - position)
    };
    Ok(Range { position, length })
}

/// How long the archive has to connect its replay to the tool.
#[cfg(feature = "archive")]
const CONNECT: Duration = Duration::from_secs(10);
/// Fragments one poll hands over at most.
#[cfg(feature = "archive")]
const FRAGMENTS: usize = 256;
/// A data frame is padded to a multiple of this.
#[cfg(feature = "archive")]
const ALIGN: i64 = 32;

/// The value of `endpoint` in a channel URI.
#[cfg(feature = "archive")]
fn endpoint(channel: &str) -> Option<&str> {
    channel
        .split_once('?')?
        .1
        .split('|')
        .find_map(|p| p.strip_prefix("endpoint="))
}

/// Whether the channel leaves the port for the driver to pick.
#[cfg(feature = "archive")]
fn picks_its_port(channel: &str) -> bool {
    channel.starts_with("aeron:udp") && endpoint(channel).is_some_and(|e| e.ends_with(":0"))
}

/// `channel` with `session-id` set to `session`, replacing any it has.
#[cfg(feature = "archive")]
fn with_session(channel: &str, session: i32) -> String {
    let (media, params) = channel.split_once('?').unwrap_or((channel, ""));
    let own = format!("session-id={session}");
    let params: Vec<&str> = params
        .split('|')
        .filter(|p| !p.is_empty() && !p.starts_with("session-id="))
        .chain([own.as_str()])
        .collect();
    format!("{media}?{}", params.join("|"))
}

#[cfg(feature = "archive")]
impl Online {
    /// Subscribe to `channel` on [`REPLAY_STREAM`], losing nothing.
    fn subscribe(&self, channel: &str) -> Result<AeronSubscription, ArchiveError> {
        #[cfg(feature = "test-seams")]
        if self
            .refuse_replay
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            return Err(self.fail(&"refused by a test"));
        }
        let uri = CString::new(lossless(channel)).map_err(|e| self.fail(&e))?;
        self.aeron
            .add_subscription(&uri, REPLAY_STREAM, CONNECT)
            .map_err(|e| self.fail(&e))
    }

    /// `channel` with the port the driver picked for `subscription`.
    fn resolved(
        &self,
        subscription: &AeronSubscription,
        channel: &str,
    ) -> Result<String, ArchiveError> {
        let deadline = Instant::now() + CONNECT;
        loop {
            let got = subscription
                .resolved_channel_owned()
                .map_err(|e| self.fail(&e))?;
            if let Some(got) = got.filter(|got| !picks_its_port(got)) {
                return Ok(got);
            }
            if Instant::now() > deadline {
                return Err(self.fail(&format!("no port for the replay channel {channel}")));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Ask the archive to send `range` of recording `id` to `channel`; the
    /// replay's session id.
    fn start_replay(
        &self,
        id: i64,
        channel: &str,
        range: Range,
    ) -> Result<ReplaySessionId, ArchiveError> {
        let uri = CString::new(channel).map_err(|e| self.fail(&e))?;
        // `i64::MAX` bytes follows the recording; an empty range never gets here.
        let params = AeronArchiveReplayParams::builder()
            .position(range.position)
            .limit(ReplayLimit::Bytes(range.length))
            .build()
            .map_err(|e| self.fail(&e))?;
        self.archive
            .start_replay(id, &uri, REPLAY_STREAM, &params)
            .map_err(|e| self.fail(&e))
    }

    fn stop_owned_replay(&self, id: ReplaySessionId) {
        if !self.driver_lost() {
            // The proxy retries a bounded number of times without awaiting
            // a reply. The full session id came from start_replay.
            let correlation = self.aeron.next_correlation_id();
            let _ = self.archive.proxy().stop_replay(correlation, id);
        }
    }

    /// Why the client is closed, when it is: its images and subscriptions
    /// are then gone without any of them having ended.
    fn dead(&self) -> Option<ArchiveError> {
        // `is_closed` is set before anything is force-closed.
        self.aeron
            .is_closed()
            .then(|| self.fail(&"the media driver is gone: it closed the tool's client"))
    }

    /// An error the archive reported on the control session since the last
    /// call: it reads the response stream and sends nothing.
    fn reported(&self) -> Option<ArchiveError> {
        match self.archive.poll_for_error_response_as_string(4096) {
            Ok(why) if why.is_empty() => None,
            Ok(why) => Some(self.fail(&why)),
            Err(e) => Some(self.fail(&e)),
        }
    }

    /// Replay what `wanted` asks of recording `id` back to this tool, on the
    /// control response channel.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Refused`] for a recording the archive does not have, a
    /// range outside it, or a `control-mode=response` channel;
    /// [`ArchiveError::Aeron`] when a request or a subscription fails (a
    /// position that is not where a frame starts).
    pub fn replay(self, id: i64, wanted: Wanted) -> Result<Replay, ArchiveError> {
        let d = self
            .recording(id)?
            .ok_or_else(|| ArchiveError::Refused(format!("the archive has no recording {id}")))?;
        let recorded = if d.stop_position == NULL_POSITION {
            let p = self.positions(id)?;
            if p.recording == NULL_POSITION {
                p.max_recorded
            } else {
                p.recording
            }
        } else {
            d.stop_position
        };
        let range = range(&d, recorded, wanted).map_err(ArchiveError::Refused)?;
        let channel = self.replay_channel.clone();
        if channel.contains("control-mode=response") {
            return Err(ArchiveError::Refused(
                "a replay over a control-mode=response channel is not supported".into(),
            ));
        }
        // An empty range asks the archive for nothing.
        let (subscription, session) = if range.length == 0 {
            (None, None)
        } else if picks_its_port(&channel) {
            // The archive needs the port before it can send, and nobody else
            // sends to a port the driver has just picked.
            let subscription = self.subscribe(&channel)?;
            let to = self.resolved(&subscription, &channel)?;
            let session = self.start_replay(id, &to, range)?;
            (Some(subscription), Some(session))
        } else {
            // Subscribed before the archive is asked, to a session id chosen
            // here (the replay's publication takes it): a subscription that
            // fails then leaves no replay session on the archive.
            let random = RandomState::new().hash_one(0_u8);
            let own = with_session(&channel, session_id(random.cast_signed()));
            let subscription = self.subscribe(&own)?;
            let session = self.start_replay(id, &own, range)?;
            (Some(subscription), Some(session))
        };
        Ok(Replay {
            image: None,
            full_session_id: session,
            subscription,
            id,
            recorded: (d.session_id, d.stream_id),
            session: session.map_or(0, ReplaySessionId::image_session_id),
            end: (range.length != i64::MAX).then(|| range.position.saturating_add(range.length)),
            position: range.position,
            assembler: Assembler::default(),
            asked_at: Instant::now(),
            driver_checked: Instant::now(),
            connected: false,
            gone: false,
            #[cfg(feature = "test-seams")]
            let_image_leave: false,
            online: self,
        })
    }
}

/// The low 32 bits of `random`: a session id for a replay's channel.
#[cfg(feature = "archive")]
const fn session_id(random: i64) -> i32 {
    let [a, b, c, d, ..] = random.to_le_bytes();
    i32::from_le_bytes([a, b, c, d])
}

/// A replay under way (feature `archive`).
#[cfg(feature = "archive")]
pub struct Replay {
    // Dropped before the subscription, which it keeps open.
    image: Option<AeronImage>,
    // Dropped before the session: it uses the session's client.
    subscription: Option<AeronSubscription>,
    full_session_id: Option<ReplaySessionId>,
    /// The recording replayed.
    id: i64,
    /// The recording's session and stream: the archive overwrites both in the
    /// frames it replays with the replay's own, so messages are given these.
    recorded: (i32, i32),
    session: i32,
    /// Where it ends; `None` while it follows a recording.
    end: Option<i64>,
    /// Consumed up to here.
    position: i64,
    assembler: Assembler,
    asked_at: Instant,
    driver_checked: Instant,
    connected: bool,
    gone: bool,
    /// Test seam: see [`Replay::wait_for_the_image_to_leave`].
    #[cfg(feature = "test-seams")]
    let_image_leave: bool,
    online: Online,
}

#[cfg(feature = "archive")]
impl std::fmt::Debug for Replay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Replay")
            .field("position", &self.position)
            .field("end", &self.end)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "archive")]
impl Replay {
    /// Read at most about `max_bytes` of what has arrived.
    ///
    /// # Errors
    ///
    /// [`TapError::Replayed`] when there is nothing more to come;
    /// [`TapError::Replay`] when the archive reports a failure, never
    /// connects, or ends before the length asked or while the recording it
    /// follows goes on, and when the driver closes the tool's client.
    pub fn poll(&mut self, max_bytes: usize) -> Result<Batch, TapError> {
        if self.end.is_some_and(|end| self.position >= end) {
            return Err(self.complete());
        }
        self.check_driver()?;
        let Some(subscription) = &self.subscription else {
            return Err(self.complete());
        };
        let mut batch = Batch::default();
        let mut read = 0_usize;
        let mut broken = 0_u64;
        let mut last = self.position;
        while read < max_bytes {
            // Held from before it is read: once it has left the subscription,
            // only this handle still knows how far it got (past any padding).
            if self.image.is_none() {
                self.image = subscription.image_by_session_id(self.session);
            }
            let assembler = &mut self.assembler;
            let session = self.session;
            let (session_id, stream_id) = self.recorded;
            let fragments = subscription
                .poll_fragments(
                    |bytes: &[u8], header| {
                        let Ok(values) = header.get_values() else {
                            return;
                        };
                        let frame = values.frame();
                        let length = i64::from(frame.frame_length());
                        let aligned = (length + ALIGN - 1) & !(ALIGN - 1);
                        // The budget counts frames: an empty message is not free.
                        read = read.saturating_add(usize::try_from(aligned).unwrap_or(0));
                        if frame.session_id() != session {
                            return;
                        }
                        let next = header.position();
                        let at = next - aligned;
                        last = next;
                        if let Some((position, whole)) =
                            assembler.push((at, next), frame.flags(), bytes.to_vec(), &mut broken)
                        {
                            batch.messages.push(Captured {
                                position,
                                session_id,
                                stream_id,
                                bytes: whole,
                            });
                        }
                    },
                    FRAGMENTS,
                )
                .map_err(|e| TapError::Replay(self.online.fail(&e).to_string()))?;
            if fragments <= 0 {
                break;
            }
        }
        batch.broken = broken;
        batch.oversize = self.assembler.take_oversize();
        // Test seam: lose the race with the driver removing the image.
        #[cfg(feature = "test-seams")]
        if self.let_image_leave {
            let until = Instant::now() + Duration::from_secs(15);
            while subscription.image_by_session_id(self.session).is_some() && Instant::now() < until
            {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.connected |= last > self.position;
        self.position = last;
        if self.image.is_none() {
            self.image = subscription.image_by_session_id(self.session);
        }
        // The image's own position also covers the padding at a term's end.
        // `closed` is read first: a closed image's position is its last.
        let closed = match &self.image {
            Some(image) => {
                self.connected = true;
                let closed = image.is_closed();
                self.position = self.position.max(image.position());
                closed
            }
            None => self.connected,
        };
        if closed {
            // One more poll after the image went, for what it left behind.
            if self.gone && batch.messages.is_empty() {
                return Err(self.ended());
            }
            self.gone = true;
        }
        if batch.messages.is_empty() {
            if let Some(why) = self.online.reported() {
                return Err(TapError::Replay(why.to_string()));
            }
            if !self.connected && self.asked_at.elapsed() > CONNECT {
                // Through `fail`: the channel may hold a value never to show.
                let why = self.online.fail(&format!(
                    "no replay arrived in {} s: can the archive reach {}?",
                    CONNECT.as_secs(),
                    self.online.replay_channel
                ));
                return Err(TapError::Replay(why.to_string()));
            }
        }
        Ok(batch)
    }

    pub(crate) fn check_driver(&mut self) -> Result<(), TapError> {
        if let Some(why) = self.online.dead() {
            return Err(TapError::Replay(why.to_string()));
        }
        if self.driver_checked.elapsed() >= super::DRIVER_LOOK {
            self.driver_checked = Instant::now();
            if self.online.driver_lost() {
                return Err(TapError::Replay(super::DRIVER_STOPPED.into()));
            }
        }
        Ok(())
    }

    /// Test seam (feature `test-seams`): each poll that finds the replay's
    /// image waits, after reading, until the image has left.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub const fn wait_for_the_image_to_leave(&mut self) {
        self.let_image_leave = true;
    }

    const fn complete(&mut self) -> TapError {
        self.full_session_id = None;
        TapError::Replayed(self.position)
    }

    /// Why a replay whose image has gone is over.
    fn ended(&mut self) -> TapError {
        if let Some(why) = self.online.dead().or_else(|| self.online.reported()) {
            return TapError::Replay(why.to_string());
        }
        let at = self.position;
        match self.end {
            Some(end) if at < end => {
                TapError::Replay(format!("the replay ended at position {at}, before {end}"))
            }
            Some(_) => self.complete(),
            // A followed recording: over only if the recording is, up to here.
            None => match self.online.recording(self.id) {
                Ok(Some(d)) if d.stop_position == NULL_POSITION => TapError::Replay(format!(
                    "the replay was cut off at position {at}: the archive is still recording"
                )),
                Ok(Some(d)) if at < d.stop_position => TapError::Replay(format!(
                    "the replay was cut off at position {at}, before the recording's end {}",
                    d.stop_position
                )),
                Ok(_) => self.complete(),
                Err(e) => TapError::Replay(e.to_string()),
            },
        }
    }
}

#[cfg(feature = "archive")]
impl Drop for Replay {
    fn drop(&mut self) {
        if let Some(id) = self.full_session_id.take() {
            self.online.stop_owned_replay(id);
        }
    }
}

#[cfg(all(test, feature = "archive"))]
mod tests {
    use super::{picks_its_port, with_session};

    #[test]
    fn the_replay_channel_names_one_session() {
        assert_eq!(with_session("aeron:ipc", 7), "aeron:ipc?session-id=7");
        assert_eq!(with_session("aeron:ipc?", 7), "aeron:ipc?session-id=7");
        assert_eq!(
            with_session("aeron:udp?session-id=1|endpoint=h:2", -7),
            "aeron:udp?endpoint=h:2|session-id=-7"
        );
        assert!(!picks_its_port("aeron:ipc?endpoint=h:0"));
        assert!(picks_its_port("aeron:udp?endpoint=h:0"));
    }
}
