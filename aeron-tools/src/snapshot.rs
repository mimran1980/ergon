//! Plain-data snapshots of a media driver, and the attached-mode reader that
//! takes them from the driver's `CnC` file.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use ergo_aeron::AeronContext;
use serde::Serialize;

use crate::Error;
use crate::budget::{self, Allowance};
use crate::cnc::{self, Cnc};

/// Counter type ids whose key is Aeron's stream position layout
/// (`aeron_stream_position_counter_key_layout_t`): publisher limit, sender
/// position, receiver high-water mark, subscriber position, receiver
/// position, sender limit, per-image and publisher position, as
/// `BacklogStat.java` groups them.
const STREAM_TYPES: [i32; 8] = [1, 2, 3, 4, 5, 9, 10, 12];

/// Everything the driver tabs show, read at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    /// Wall-clock time of the read, milliseconds since the Unix epoch.
    pub taken_ms: i64,
    /// `CnC` metadata and the driver's heartbeat.
    pub driver: Driver,
    /// Allocated counters from the scanned prefix, in id order.
    pub counters: Vec<Counter>,
    /// The driver's distinct-error log.
    pub errors: Vec<ErrorEntry>,
    /// The driver's loss report.
    pub losses: Vec<LossEntry>,
    /// Parts of the read that failed while the rest worked, one line each.
    pub notes: Vec<String>,
    /// The read stopped before the last counter, so `counters` is only a
    /// prefix; a note says why.
    #[serde(skip)]
    pub counters_cut: bool,
    /// What each counter's record holds beyond [`Counter`]: key bytes,
    /// registration id and owner id, by counter id. The links between
    /// counters ([`crate::links`]) read it. Never serialised, so no output
    /// changes with it.
    #[serde(skip)]
    pub details: BTreeMap<i32, CounterDetail>,
}

/// A counter record's key, registration id and owner id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CounterDetail {
    /// The key bytes, as the counter's type lays them out.
    pub key: Vec<u8>,
    /// The registration id Aeron stored for the counter (0 when none).
    pub registration_id: i64,
    /// The id of the client that owns the counter, or -1 when it has none
    /// (the driver's own counters).
    pub owner_id: i64,
}

impl Snapshot {
    /// Keep only the counters of type `type_id`, of stream `stream`, and
    /// whose channel contains `channel`; `None` keeps any. The stream and
    /// channel filters keep stream position counters only.
    pub fn retain_counters(
        &mut self,
        type_id: Option<i32>,
        stream: Option<i32>,
        channel: Option<&str>,
    ) {
        self.counters.retain(|c| {
            type_id.is_none_or(|t| c.type_id == t)
                && stream.is_none_or(|n| c.stream.as_ref().is_some_and(|k| k.stream_id == n))
                && channel
                    .is_none_or(|text| c.stream.as_ref().is_some_and(|k| k.channel.contains(text)))
        });
    }

    /// Milliseconds from the driver's last heartbeat to this read
    /// (saturating: the file's values are not trusted).
    #[must_use]
    pub const fn heartbeat_age_ms(&self) -> i64 {
        self.taken_ms.saturating_sub(self.driver.heartbeat_ms)
    }
}

/// The `CnC` file's metadata: what `DriverTool` prints.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Driver {
    /// The aeron directory read.
    pub dir: String,
    /// Process id of the driver.
    pub pid: i64,
    /// `CnC` file layout version (`aeron_semantic_version_compose`).
    pub cnc_version: i32,
    /// When the driver started, ms since the epoch.
    pub start_ms: i64,
    /// The driver's last heartbeat (to-driver buffer consumer), ms since the epoch.
    pub heartbeat_ms: i64,
    /// Client liveness timeout, ns; also the age at which a driver counts as gone.
    pub client_liveness_timeout_ns: i64,
    /// Aeron version the driver reports (system counter "Aeron software"),
    /// composed as `major << 16 | minor << 8 | patch`; `None` if absent.
    pub aeron_version: Option<i64>,
    /// To-driver command buffer length, bytes.
    pub to_driver_buffer: i32,
    /// To-clients broadcast buffer length, bytes.
    pub to_clients_buffer: i32,
    /// Counter metadata buffer length, bytes.
    pub counter_metadata_buffer: i32,
    /// Counter values buffer length, bytes.
    pub counter_values_buffer: i32,
    /// Error log buffer length, bytes.
    pub error_log_buffer: i32,
}

/// One counter: what `AeronStat` prints per line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counter {
    /// Counter id.
    pub id: i32,
    /// Counter type id (0 for the driver's system counters).
    pub type_id: i32,
    /// Current value.
    pub value: i64,
    /// The counter's label.
    pub label: String,
    /// The stream it measures, for stream position counters.
    pub stream: Option<StreamKey>,
}

/// The key of a stream position counter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct StreamKey {
    /// Registration id of the publication, image or subscription.
    pub registration_id: i64,
    /// Session id.
    pub session_id: i32,
    /// Stream id.
    pub stream_id: i32,
    /// Channel URI (as stored in the key, which may cut a long one short).
    pub channel: String,
}

/// One distinct error: what `ErrorStat` prints.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ErrorEntry {
    /// How many times it was seen.
    pub count: i32,
    /// First seen, ms since the epoch.
    pub first_ms: i64,
    /// Last seen, ms since the epoch.
    pub last_ms: i64,
    /// The error text, stack included.
    pub message: String,
}

/// One loss-report row: what `LossStat` prints.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LossEntry {
    /// Gaps seen.
    pub count: i64,
    /// Bytes lost in total.
    pub bytes: i64,
    /// First gap, ms since the epoch.
    pub first_ms: i64,
    /// Last gap, ms since the epoch.
    pub last_ms: i64,
    /// Session id.
    pub session_id: i32,
    /// Stream id.
    pub stream_id: i32,
    /// Channel URI.
    pub channel: String,
    /// Source address.
    pub source: String,
}

/// Wall-clock milliseconds since the Unix epoch, the clock the driver
/// stamps its heartbeat with; 0 for a clock before 1970.
#[must_use]
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The aeron directory a client would use here: `AERON_DIR`, else Aeron's
/// platform default.
///
/// # Errors
///
/// [`Error::Aeron`] if Aeron cannot build its default context.
pub fn default_dir() -> Result<String, Error> {
    Ok(AeronContext::new()
        .map_err(|e| Error::Aeron(e.to_string()))?
        .get_dir_owned())
}

/// Read a snapshot of the driver whose aeron directory is `dir`, stamped
/// `now_ms`. The `CnC` file is read by offset, never mapped, and no client is
/// started.
///
/// # Errors
///
/// [`Error::Open`] when there is no `CnC` file there, or its major version
/// differs from the one this tool was built for (Aeron refuses it), or the
/// driver's heartbeat cannot be read, or the counter metadata length, a
/// scanned label or a scanned value slot is invalid. An unreadable error
/// log or loss report adds an explanation to [`Snapshot::notes`].
pub fn read(dir: &Path, now_ms: i64) -> Result<Snapshot, Error> {
    let open = |reason: String| Error::Open {
        dir: dir.display().to_string(),
        reason,
    };
    let cnc = Cnc::open(dir).map_err(open)?;
    let to_driver_buffer = i32::try_from(cnc.to_driver_length()).unwrap_or(-1);
    // A to-driver buffer that is not a valid ring buffer has no heartbeat
    // to read. A driver that closed cleanly leaves -1 in a valid one, and
    // that is a gone driver, which the health line says.
    if !cnc::ring_buffer_valid(to_driver_buffer) {
        return Err(open("cannot read the driver heartbeat".into()));
    }
    let heartbeat_ms = cnc.heartbeat_ms().map_err(open)?;
    let [to_clients, metadata, values, errors_length] =
        cnc.lengths().map(|n| i32::try_from(n).unwrap_or(-1));
    let mut driver = Driver {
        dir: dir.display().to_string(),
        pid: cnc.pid,
        cnc_version: cnc.version,
        start_ms: cnc.start_ms,
        heartbeat_ms,
        client_liveness_timeout_ns: cnc.liveness_ns,
        aeron_version: None,
        to_driver_buffer,
        to_clients_buffer: to_clients,
        counter_metadata_buffer: metadata,
        counter_values_buffer: values,
        error_log_buffer: errors_length,
    };
    let mut notes = Vec::new();
    let mut counters = Vec::new();
    let mut details = BTreeMap::new();
    // The error log and the loss report are read first, from a share of
    // their own, so a driver with more counters than a sample holds is still
    // diagnosed; the counters get what they leave.
    // Reserve room for loss observations even under a flood of errors.
    // Errors can use the loss report's unused share.
    let reserved = budget::REPORTS / 2;
    let mut loss_room = Allowance::new(reserved);
    let (losses, loss_note) = cnc::losses(&dir.join(LOSS_REPORT_FILE), &mut loss_room);
    let mut reports = Allowance::new(budget::REPORTS - reserved + loss_room.left());
    let (errors, error_note) = cnc.errors(&mut reports);
    let mut allowance = Allowance::new(budget::SAMPLE - (budget::REPORTS - reports.left()));
    let counter_note = cnc
        .counters(&mut allowance, |r| {
            let stream = STREAM_TYPES
                .contains(&r.type_id)
                .then(|| stream_key(&r.key))
                .flatten();
            let label = match String::from_utf8(r.label) {
                Ok(label) => label,
                Err(e) => {
                    notes.push(format!("counter {}: the label is not UTF-8", r.id));
                    String::from_utf8_lossy(e.as_bytes()).into_owned()
                }
            };
            counters.push(Counter {
                id: r.id,
                type_id: r.type_id,
                value: r.value,
                label,
                stream,
            });
            details.insert(
                r.id,
                CounterDetail {
                    key: r.key,
                    registration_id: r.registration_id,
                    owner_id: r.owner_id,
                },
            );
        })
        .map_err(open)?;
    let counters_cut = counter_note.is_some();
    notes.extend(counter_note);
    driver.aeron_version = counters
        .iter()
        .find(|c| c.type_id == 0 && c.label.starts_with(AERON_VERSION_LABEL))
        .map(|c| c.value);
    notes.extend(error_note);
    notes.extend(loss_note);
    Ok(Snapshot {
        taken_ms: now_ms,
        driver,
        counters,
        errors,
        losses,
        notes,
        counters_cut,
        details,
    })
}

/// The three `CnC` header fields that say whether a driver is the same one and
/// still alive: what a wait for it to stop polls, with none of [`read`]'s
/// counter, error-log and loss-report walks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Pulse {
    /// Process id of the driver, in its own pid namespace.
    pub pid: i64,
    /// When the driver started, ms since the epoch.
    pub start_ms: i64,
    /// The driver's last heartbeat, ms since the epoch; negative after a clean close.
    pub heartbeat_ms: i64,
    /// Client liveness timeout, ns: the heartbeat age at which a driver counts as gone.
    pub client_liveness_timeout_ns: i64,
}

impl Pulse {
    /// The text `--confirm` must repeat for this driver: `PID@START_MS`.
    #[must_use]
    pub fn confirm_token(&self) -> String {
        format!("{}@{}", self.pid, self.start_ms)
    }

    /// Milliseconds from the heartbeat to `now_ms` (saturating: the file's
    /// values are not trusted).
    #[must_use]
    pub const fn heartbeat_age_ms(&self, now_ms: i64) -> i64 {
        now_ms.saturating_sub(self.heartbeat_ms)
    }

    /// The client liveness timeout in milliseconds.
    #[must_use]
    pub const fn liveness_ms(&self) -> i64 {
        self.client_liveness_timeout_ns / 1_000_000
    }
}

/// Read the [`Pulse`] of the driver whose aeron directory is `dir`. The
/// `CnC` file is read by offset, never mapped, and no client is started.
///
/// # Errors
///
/// [`Error::Open`], as [`read`] for the header: no readable `CnC` file, an
/// incompatible version, or a to-driver buffer that is not a valid ring.
pub fn pulse(dir: &Path) -> Result<Pulse, Error> {
    let open = |reason: String| Error::Open {
        dir: dir.display().to_string(),
        reason,
    };
    let cnc = Cnc::open(dir).map_err(open)?;
    if !cnc::ring_buffer_valid(i32::try_from(cnc.to_driver_length()).unwrap_or(-1)) {
        return Err(open("cannot read the driver heartbeat".into()));
    }
    Ok(Pulse {
        pid: cnc.pid,
        start_ms: cnc.start_ms,
        heartbeat_ms: cnc.heartbeat_ms().map_err(open)?,
        client_liveness_timeout_ns: cnc.liveness_ns,
    })
}

/// The loss report alone, or `None` when it is incomplete.
pub(crate) fn losses(dir: &Path) -> Option<Vec<LossEntry>> {
    Cnc::open(dir).ok()?;
    let (losses, note) = cnc::losses(
        &dir.join(LOSS_REPORT_FILE),
        &mut Allowance::new(budget::SAMPLE),
    );
    note.is_none().then_some(losses)
}

#[derive(Debug)]
pub(crate) struct Delta {
    pub(crate) taken_ms: i64,
    pub(crate) values: std::collections::HashMap<i32, i64>,
    /// Where each recording that had more of its stream to read had got to, by
    /// its position counter's id.
    pub(crate) behind: std::collections::HashMap<i32, i64>,
}

impl From<&Snapshot> for Delta {
    fn from(snapshot: &Snapshot) -> Self {
        Self {
            taken_ms: snapshot.taken_ms,
            values: snapshot.counters.iter().map(|c| (c.id, c.value)).collect(),
            behind: crate::archive::readable_lags(snapshot)
                .iter()
                .filter(|l| l.lag > Some(0))
                .map(|l| (l.counter_id, l.recorded))
                .collect(),
        }
    }
}

/// Label prefix of the system counter holding the driver's Aeron version
/// (`aeron_system_counters.c`).
pub const AERON_VERSION_LABEL: &str = "Aeron software";

/// The loss report's file name in the aeron directory (`aeron_loss_reporter.h`).
const LOSS_REPORT_FILE: &str = "loss-report.dat";

/// Parse a stream position key: registration id, session id, stream id,
/// channel length, channel (little-endian, packed to 4).
pub fn stream_key(key: &[u8]) -> Option<StreamKey> {
    let i32_at = |at: usize| {
        key.get(at..at + 4)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(i32::from_le_bytes)
    };
    let registration_id = key
        .get(0..8)
        .and_then(|b| <[u8; 8]>::try_from(b).ok())
        .map(i64::from_le_bytes)?;
    let length = usize::try_from(i32_at(16)?).ok()?;
    let channel = key.get(20..20usize.checked_add(length)?)?;
    Some(StreamKey {
        registration_id,
        session_id: i32_at(8)?,
        stream_id: i32_at(12)?,
        channel: String::from_utf8_lossy(channel).into_owned(),
    })
}
