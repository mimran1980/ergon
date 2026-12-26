//! Embedded mode (spec 8.7, decision D17): a media driver of the tool's own.
//!
//! It runs in a new directory of its own, and joins a stream named by its
//! channel URI as a receiver. Attached mode stays the default and the only
//! one that is passive.
//!
//! The driver ([`Embedded`]) never starts over a directory that exists, live
//! or not, whatever the environment says; runs in shared threading mode with
//! a sleeping idle strategy and small sparse terms, so it never spins; and is
//! closed and its directory removed on drop, which the command line reaches
//! on exit, on SIGINT, SIGTERM and SIGHUP ([`interrupt`]) and on a failed
//! start.
//!
//! A viewer ([`Viewer`]) subscribes with options the user cannot override
//! ([`viewer_channel`]): `reliable=false` (a gap is filled locally, no NAK
//! asks the publisher to resend), `tether=false` with short untethered
//! timeouts, `group=false`, no `gtag` and no group tag on its driver
//! (never a member of a tagged flow-control group) and `rejoin` at its
//! default. The untethered options are not a backstop: Aeron measures a
//! subscriber's lag against the furthest subscriber of the same image, and
//! the viewer is the only one on its driver, so its driver never drops it.
//! The viewer's own leave is the only guard: it leaves the stream when it is
//! behind by more than half the stream's receiver window (the driver's
//! 128 KiB, at most half the term) on three checks in a row, 10 ms apart,
//! when it is past three quarters of the window, or when its driver counts
//! frames dropped beyond the receiver's accept limit (its last status
//! message plus half the term), and rejoins at the live position, waiting
//! longer after each further leave ([`REJOIN_AFTER`]); a lag it catches up
//! from in between is not a reason to leave. A URI that says
//! `fc=min` is refused: under min flow
//! control any receiver can hold the publisher, and the viewer cannot see
//! the publisher's setting, so the screen shows `EMBEDDED` throughout.

use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ergo_aeron::AeronControlledFragmentHandlerAction::{AERON_ACTION_ABORT, AERON_ACTION_CONTINUE};
use ergo_aeron::{
    Aeron, AeronCError, AeronContext, AeronDriver, AeronDriverContext, AeronDriverErrorCode,
    AeronErrorType, AeronInferableBoolean, AeronSubscription, AeronThreadingMode, ChannelStatus,
    DriverIdleStrategies, IdleStrategyRole, NativeIdleStrategy, RunningAeronDriver,
};

use crate::snapshot::{Pulse, default_dir, now_ms, pulse, stream_key};
use crate::tables::clean;
use crate::tap::{Assemblers, Batch, Captured, TapError};

/// The embedded driver's idle strategy: it sleeps 1 ms when there is no work,
/// so it never needs a CPU of its own.
pub const IDLE_STRATEGY: NativeIdleStrategy =
    NativeIdleStrategy::Sleeping(Duration::from_millis(1));
/// The embedded driver's term length for its own logs, the smallest Aeron allows.
pub const TERM_LENGTH: usize = 64 * 1024;
/// `untethered-window-limit-timeout` on every viewer subscription.
///
/// How long its driver would let it lag before dropping it (Aeron's default
/// is 5 s). It never acts on the viewer, the only subscriber of its image:
/// the viewer's own leave is the guard.
pub const WINDOW_LIMIT_TIMEOUT: &str = "500ms";
/// `untethered-resting-timeout` on every viewer subscription: how long it
/// would rest, once dropped, before rejoining (Aeron's default is 10 s).
pub const RESTING_TIMEOUT: &str = "1s";
/// The embedded driver's timer interval, which paces its untethered checks
/// (`aeron_publication_image_check_untethered_subscriptions` runs on that
/// timer; Aeron's default is 1 s, and it refuses untethered timeouts at or
/// below it).
const TIMER_INTERVAL: Duration = Duration::from_millis(100);
/// The variable that picks the driver's congestion control supplier.
const CONGESTION_CONTROL_VARIABLE: &str = "AERON_CONGESTIONCONTROL_SUPPLIER";
/// The values of it that name Aeron's own static-window suppliers
/// (`aeron_congestion_control.c`): with the viewer's URI carrying no `cc`,
/// the default one picks the static window too.
const STOCK_CONGESTION_CONTROL: [&str; 4] = [
    "default",
    "static",
    "aeron_congestion_control_default_strategy_supplier",
    "aeron_static_window_congestion_control_strategy_supplier",
];
/// The embedded driver's receiver window for a stream with terms long
/// enough (`AERON_RCV_INITIAL_WINDOW_LENGTH`, Aeron's own default, set
/// explicitly); a term of 256 KiB or less caps it at half the term.
pub const RECEIVER_WINDOW: usize = 128 * 1024;

/// The receiver window of an image with terms of `term` bytes: the driver's
/// window, capped at half the term (`aeron_receiver_window_length`).
#[must_use]
pub fn receiver_window(term: i64) -> i64 {
    i64::try_from(RECEIVER_WINDOW)
        .unwrap_or(i64::MAX)
        .min(term / 2)
}

/// A viewer behind by more than the receiver window divided by this leaves
/// the stream at once.
///
/// There is no driver backstop behind it: Aeron's untether (a subscriber
/// three quarters of a window behind the furthest one of its image) never
/// applies to a sole subscriber, so this leave is the only guard.
pub const BEHIND_WINDOW_SHARE: i64 = 2;
/// How long a viewer that left waits before it joins again, the first time.
///
/// It doubles with each further leave, up to [`REJOIN_AFTER_MOST`]: every
/// join holds a publisher that waits for this receiver (its only one, or
/// any under `fc=min`) until the viewer leaves again.
pub const REJOIN_AFTER: Duration = Duration::from_secs(1);
/// The longest a viewer waits before it joins again.
pub const REJOIN_AFTER_MOST: Duration = Duration::from_secs(32);
/// A viewer that stayed joined this long starts again at [`REJOIN_AFTER`].
const SETTLED: Duration = Duration::from_secs(30);
/// How long the viewer waits before it joins again, on a clock the caller
/// hands in (so a test needs no sleeps): [`REJOIN_AFTER`] first, doubling
/// with each further leave up to [`REJOIN_AFTER_MOST`], and the first wait
/// again once the viewer stayed joined [`SETTLED`].
#[derive(Clone, Copy, Debug)]
struct Backoff {
    wait: Duration,
    joined_at: Instant,
}

impl Backoff {
    const fn new(now: Instant) -> Self {
        Self {
            wait: REJOIN_AFTER,
            joined_at: now,
        }
    }

    /// The wait the next leave will make.
    const fn wait(&self) -> Duration {
        self.wait
    }

    /// The viewer leaves at `now`: when to join again. The next wait doubles.
    fn left(&mut self, now: Instant) -> Instant {
        let at = now + self.wait;
        self.wait = (self.wait * 2).min(REJOIN_AFTER_MOST);
        at
    }

    /// The viewer joined at `now`.
    const fn joined(&mut self, now: Instant) {
        self.joined_at = now;
    }

    /// At `now`, forget the leaves if the viewer has stayed joined long enough.
    fn settle(&mut self, now: Instant) {
        if now.saturating_duration_since(self.joined_at) >= SETTLED {
            self.wait = REJOIN_AFTER;
        }
    }
}

/// How long a viewer waits before trying again when its driver asked it to
/// retry joining.
const RETRY_AFTER: Duration = Duration::from_millis(100);
/// How many joins in a row a viewer tries when Aeron says to retry.
///
/// Past it the viewer returns the driver's error (20 tries of 100 ms, about
/// 2 s): an endpoint that never finishes closing is a fault to show, not to
/// wait on for ever.
pub const REJOIN_ATTEMPTS: u32 = 20;

/// Whether a refused join is worth another try: the driver is still closing
/// the endpoint, or a command buffer is full.
#[must_use]
pub fn retry_later(error: &AeronCError) -> bool {
    // The client reports a driver's refusal as the negated error code.
    let closing = -AeronDriverErrorCode::ResourceTemporarilyUnavailable.code();
    error.native_code() == Some(closing)
        || matches!(
            error.kind(),
            AeronErrorType::ClientErrorBufferFull | AeronErrorType::ClientErrorDriverBufferFull
        )
}

/// How often a viewer checks how far behind it is.
const LAG_CHECK: Duration = Duration::from_millis(10);
/// A viewer leaves only when its lag is past the bound on this many checks
/// in a row (30 ms), so a moment off the CPU, which it catches up from on
/// its next reads, is not a reason to leave.
pub const LEAVE_AFTER_CHECKS: u32 = 3;
/// Fragments one viewer poll takes at most.
const FRAGMENTS: usize = 256;
/// The owned batch entry and spare Vec capacity during growth.
const CAPTURE_ENTRY_BYTES: usize = 2 * size_of::<Captured>();
/// Counter types (`aeron_counters.h`): subscriber position, and receiver
/// position (the end of the gap-free data: what a subscriber could read).
const SUBSCRIBER_POSITION: i32 = 4;
const RECEIVER_POSITION: i32 = 5;
/// The type of a system counter, and the label of the one that counts the
/// frames a receiver dropped for lying beyond its window
/// (`aeron_system_counters.c`).
const SYSTEM_COUNTER: i32 = 0;
const OVER_RUNS_LABEL: &str = "Flow control over runs";
/// The system counter of gaps a receiver filled with padding instead of
/// getting them (`reliable=false`): the only sign of that loss, besides the
/// bytes in the driver's loss report.
const GAP_FILLS_LABEL: &str = "Loss gap fills";
/// Frame alignment and the smallest term (`aeron_logbuffer_descriptor.h`).
const ALIGN: u16 = 32;
const FRAME_HEADER_BYTES: usize = 32;
const MIN_TERM: i64 = 64 * 1024;
/// Three quarters of the receiver window: where a lag was measured to stay
/// stuck (the receiver takes frames only up to its last status message plus
/// half the term, `aeron_publication_image.c`), so it leaves on one check.
const UNTETHER_NUMERATOR: i64 = 3;
const UNTETHER_DENOMINATOR: i64 = 4;

/// Set by the command line's signal handler: loops that wait or follow stop,
/// so the embedded driver is closed and its directory removed.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Ask every waiting or following loop to stop (from a signal handler).
pub fn interrupt() {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

/// Whether [`interrupt`] was called.
#[must_use]
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// Sleep for `d`, in short steps, returning early once [`interrupted`].
pub fn nap(d: Duration) {
    let until = Instant::now() + d;
    while !interrupted() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
}

/// Why the embedded driver did not start.
#[derive(Debug, thiserror::Error)]
pub enum EmbeddedError {
    /// The directory exists: embedded mode starts only in a new one.
    #[error("embedded driver: {} {}", clean(.dir), if *.live { "holds a live driver; embedded mode never starts over another driver's directory (read that driver with --aeron-dir)" } else { "already exists; embedded mode starts only in a new directory of its own, which it removes on exit" })]
    Exists {
        /// The directory.
        dir: String,
        /// Whether a live driver is there.
        live: bool,
    },
    /// The directory could not be made.
    #[error("embedded driver: cannot create {}: {}", clean(.dir), crate::line(.reason))]
    Create {
        /// The directory.
        dir: String,
        /// The reason.
        reason: String,
    },
    /// Aeron refused to start the driver (its files are removed again).
    #[error("embedded driver failed to start in {}: {}", clean(.dir), crate::line(.reason))]
    Start {
        /// The directory.
        dir: String,
        /// Aeron's reason.
        reason: String,
    },
}

/// The embedded driver's settings, read back from its context.
// Independent switches of the driver, read back as they are.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// Aeron's name for the threading mode (`SHARED`).
    pub threading_mode: String,
    /// The shared agent's idle strategy.
    pub idle_strategy: Option<NativeIdleStrategy>,
    /// Term length of network publications.
    pub term_length: usize,
    /// Term length of IPC publications.
    pub ipc_term_length: usize,
    /// Whether log files are sparse.
    pub sparse: bool,
    /// The driver's receiver group tag, if it has one: a tag makes every
    /// status message the viewer sends count in a tagged flow-control group.
    pub receiver_group_tag: Option<i64>,
    /// Whether the driver's default for a subscription is reliable.
    pub reliable: bool,
    /// Whether the driver's default for a subscription is tethered.
    pub tether: bool,
    /// Whether the driver's default for a subscription is to rejoin.
    pub rejoin: bool,
    /// Whether the driver's default for the `group` option is `false`.
    pub group_forced_false: bool,
    /// How often the receiver sends a status message when nothing moves.
    pub status_message_timeout: Duration,
    /// How long an image may go without a frame before it is dropped.
    pub image_liveness_timeout: Duration,
    /// The untethered linger timeout (it never acts on a sole subscriber).
    pub untethered_linger_timeout: Duration,
}

/// A fresh directory name for an embedded driver under `base` (default: the
/// directory that holds Aeron's default aeron directory): it holds this
/// process's id and the time, and is not created here.
///
/// # Errors
///
/// [`crate::Error::Aeron`] when no base is given and Aeron cannot work out
/// its default directory.
pub fn fresh_dir(base: Option<&Path>) -> Result<PathBuf, crate::Error> {
    let base = if let Some(b) = base {
        b.to_path_buf()
    } else {
        let default = PathBuf::from(default_dir()?);
        default
            .parent()
            .map_or_else(std::env::temp_dir, Path::to_path_buf)
    };
    Ok(base.join(format!(
        "ergo-aeron-embedded-{}-{}",
        std::process::id(),
        now_ms()
    )))
}

/// Whether a live driver is in `dir`: its heartbeat is within the client
/// liveness timeout (a driver that closed writes -1, so it is not).
fn live_driver(dir: &Path) -> bool {
    pulse(dir).map_or_else(
        |_| !matches!(dir.join("cnc.dat").symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
        |p| p.heartbeat_ms >= 0 && p.heartbeat_age_ms(now_ms()) < p.liveness_ms(),
    )
}

fn dir_identity(dir: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(std::io::Error::other(
            "expected a driver directory owned by this user",
        ));
    }
    Ok((meta.dev(), meta.ino()))
}

#[derive(Debug)]
struct OwnedDriver {
    dir: PathBuf,
    identity: (u64, u64),
    pulse: Pulse,
}

impl OwnedDriver {
    fn remove(&self, abandoning: bool) {
        let matches = |p: Pulse| {
            p.pid == self.pulse.pid
                && p.start_ms == self.pulse.start_ms
                && (abandoning || p.heartbeat_ms < 0)
        };
        if pulse(&self.dir).is_ok_and(matches)
            && dir_identity(&self.dir).is_ok_and(|id| id == self.identity)
        {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

static OWN: Mutex<Vec<Arc<OwnedDriver>>> = Mutex::new(Vec::new());

/// Aeron recreates its directory during init. Until it publishes a pulse,
/// accept the original empty reservation or an unready `CnC` with this
/// process's PID and a start time within this reservation.
#[derive(Debug)]
struct StartingDriver {
    dir: PathBuf,
    identity: (u64, u64),
    since_ms: i64,
}

impl StartingDriver {
    fn matches(&self, pid: i64, started: i64) -> bool {
        pid == i64::from(std::process::id()) && (self.since_ms..=now_ms()).contains(&started)
    }

    fn remove(&self, abandoning: bool) {
        let Ok(identity) = dir_identity(&self.dir) else {
            return;
        };
        let owned = pulse(&self.dir).map_or_else(
            |_| {
                crate::cnc::Cnc::initializing_driver(&self.dir)
                    .is_ok_and(|(pid, started)| self.matches(pid, started))
            },
            |p| (abandoning || p.heartbeat_ms < 0) && self.matches(p.pid, p.start_ms),
        );
        if dir_identity(&self.dir).is_ok_and(|current| current == identity) {
            if owned {
                let _ = std::fs::remove_dir_all(&self.dir);
            } else if identity == self.identity {
                let _ = std::fs::remove_dir(&self.dir);
            }
        }
    }
}

static STARTING: Mutex<Vec<Arc<StartingDriver>>> = Mutex::new(Vec::new());

struct Reservation {
    pending: Arc<StartingDriver>,
    started: bool,
}

impl Reservation {
    fn register(dir: &Path) -> std::io::Result<Self> {
        let pending = Arc::new(StartingDriver {
            dir: dir.to_path_buf(),
            identity: dir_identity(dir)?,
            // The clock Aeron stamps the start with: the wall clock can read
            // ahead of it, which made our own driver look like an older one.
            since_ms: Aeron::epoch_clock(),
        });
        STARTING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&pending));
        Ok(Self {
            pending,
            started: false,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.started {
            self.pending.remove(false);
        }
        STARTING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|other| !Arc::ptr_eq(&self.pending, other));
    }
}

fn forget(dir: &Path) {
    OWN.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|d| d.dir != dir);
}

/// Remove the directories of this process's embedded drivers, running or
/// not. Only for a process about to end without closing them.
pub fn abandon() {
    for owned in OWN.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        owned.remove(true);
    }
    for pending in STARTING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
    {
        pending.remove(true);
    }
}

/// The name of a directory [`fresh_dir`] makes, up to the process id.
const PREFIX: &str = "ergo-aeron-embedded-";
/// How old a directory must be before [`sweep`] takes it for left behind: a
/// driver just starting has no heartbeat yet.
const SWEEP_AGE_MS: i64 = 60_000;
/// Space left free on the filesystem after accounting for driver files.
const MIN_FREE: u64 = 64 << 20;
/// Free space a running viewer leaves in the driver's shared memory: an image
/// of a large term fills it as the stream is read, and a full file system
/// takes every driver on it down. Below this the stream ends.
const RUN_FREE: u64 = 32 << 20;
/// The terms an image of a joined stream can take of the driver's shared
/// memory (Aeron's log has three), on top of [`RUN_FREE`].
const IMAGE_TERMS: u64 = 3;
const MAX_IMAGES: usize = 16;
/// How often a running viewer checks the free space.
const SPACE_CHECK: Duration = Duration::from_secs(1);

/// The file [`Embedded::start`] writes in its directory: [`owner_stamp`] of
/// the process that made it.
pub const OWNER_FILE: &str = "owner-pid-namespace";

/// Which PID namespace this process is in: `pid:[N]` on Linux, `none` where
/// there are none to tell apart.
///
/// A process id means the same process only inside one namespace, so a
/// directory's name says its owner is gone only to a sweep in the same one.
#[must_use]
pub fn owner_stamp() -> String {
    std::fs::read_link("/proc/self/ns/pid").map_or_else(
        |_| "none".to_owned(),
        |link| link.to_string_lossy().into_owned(),
    )
}

/// The process id and start time in the name of an embedded driver's
/// directory, if `name` is one [`fresh_dir`] makes.
#[cfg(unix)]
fn named(name: &str) -> Option<(i32, i64)> {
    let (pid, ms) = name.strip_prefix(PREFIX)?.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(pid) && digits(ms)).then_some((pid.parse().ok()?, ms.parse().ok()?))
}

/// Whether `dir`'s [`OWNER_FILE`] says its owner ran in this PID namespace:
/// only then does "no such process" mean the owner is gone. No file (a
/// directory of an earlier version, or one made by hand) or another stamp
/// is not proof, so it stays.
#[cfg(unix)]
fn owned_here(dir: &Path) -> bool {
    use std::io::Read as _;
    let file = dir.join(OWNER_FILE);
    let mut said = String::new();
    crate::tap::open_regular(&file)
        .and_then(|f| f.take(256).read_to_string(&mut said))
        .is_ok()
        && same_namespace(&said, &owner_stamp(), cfg!(target_os = "linux"))
}

/// Whether the stamp `said` in a directory proves its owner ran in the PID
/// namespace of stamp `mine`.
fn same_namespace(said: &str, mine: &str, linux: bool) -> bool {
    // On Linux `none` means /proc could not be read, not that there are no
    // namespaces: every such process says it, so it tells nothing apart.
    said == mine && !(linux && said == "none")
}

/// Remove from `base` the directories that embedded drivers of processes now
/// gone left there (a kill leaves one, holding shared memory), and say which.
///
/// One is removed only when it is named as [`fresh_dir`] names it, is a
/// directory of this user, is more than a minute old, `owned_here` says
/// its owner was in this PID namespace, that process is gone and no
/// driver's heartbeat is in it. An owner of another namespace looks gone
/// from here, and a driver that is stopped does not beat, so neither is
/// taken for gone.
#[cfg(unix)]
#[must_use]
pub fn sweep(base: &Path) -> Vec<PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    // Removing a directory is an action: safe mode leaves them all.
    if crate::safe::engaged().is_some() {
        return Vec::new();
    }
    let me = rustix::process::geteuid().as_raw();
    let gone = |pid: i32| {
        rustix::process::Pid::from_raw(pid).is_some_and(|pid| {
            rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH)
        })
    };
    let Ok(entries) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let (pid, ms) = named(entry.file_name().to_str()?)?;
            let path = entry.path();
            // Not followed: a link is never a directory a driver made.
            let meta = std::fs::symlink_metadata(&path).ok()?;
            let left = meta.is_dir()
                && meta.uid() == me
                && now_ms().saturating_sub(ms) > SWEEP_AGE_MS
                && owned_here(&path)
                && gone(pid)
                && !live_driver(&path)
                && dir_identity(&path).is_ok_and(|id| id == (meta.dev(), meta.ino()));
            (left && std::fs::remove_dir_all(&path).is_ok()).then_some(path)
        })
        .collect()
}

/// Elsewhere there is no shared memory to free.
#[cfg(not(unix))]
#[must_use]
pub fn sweep(_base: &Path) -> Vec<PathBuf> {
    Vec::new()
}

/// Verify free space on the driver's actual filesystem or, for a new
/// directory, on the filesystem that will contain it.
#[cfg(unix)]
fn short_of_space(dir: &Path, need: u64) -> Option<String> {
    match dir.metadata() {
        Ok(meta) if meta.is_dir() => return filesystem_short(dir, need),
        Ok(_) => return Some(format!("{} is not a driver directory", dir.display())),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && matches!(dir.symlink_metadata(), Err(absent) if absent.kind() == std::io::ErrorKind::NotFound) =>
            {}
        Err(e) => return Some(format!("cannot check free space at {}: {e}", dir.display())),
    }
    let parent = dir.parent().filter(|p| !p.as_os_str().is_empty());
    let at = parent.unwrap_or_else(|| Path::new("."));
    filesystem_short(at, need)
}

#[cfg(unix)]
fn filesystem_short(at: &Path, need: u64) -> Option<String> {
    let fs = match rustix::fs::statvfs(at) {
        Ok(fs) => fs,
        Err(e) => return Some(format!("cannot check free space at {}: {e}", at.display())),
    };
    let free = fs.f_bavail.saturating_mul(fs.f_frsize);
    (free < need).then(|| {
        format!(
            "{} MiB free there, and it needs {} MiB: a driver that fills shared memory takes the other drivers on it down",
            free >> 20,
            need >> 20
        )
    })
}

#[cfg(not(unix))]
fn short_of_space(_dir: &Path, _need: u64) -> Option<String> {
    None
}

#[cfg(not(unix))]
fn filesystem_short(_at: &Path, _need: u64) -> Option<String> {
    None
}

/// A media driver of the tool's own (spec 8.7). Dropping it closes the
/// driver and removes its directory.
pub struct Embedded {
    dir: PathBuf,
    settings: Settings,
    driver: Option<RunningAeronDriver>,
    _context: AeronDriverContext,
    owned: Arc<OwnedDriver>,
}

impl std::fmt::Debug for Embedded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Embedded")
            .field("dir", &self.dir)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl Embedded {
    /// Start a driver in `dir`, which must not exist yet (its parent must):
    /// it is created here, exclusively, so nothing that was there before is
    /// ever touched. Every setting that matters is set explicitly, over any
    /// `AERON_*` variable in the environment.
    ///
    /// # Errors
    ///
    /// [`EmbeddedError::Exists`] when `dir` exists (saying whether a live
    /// driver is there); [`EmbeddedError::Create`] when it cannot be made;
    /// [`EmbeddedError::Start`] when Aeron refuses a setting or the start,
    /// after removing what it made.
    pub fn start(dir: &Path) -> Result<Self, EmbeddedError> {
        Self::start_notifying(dir, || {})
    }

    pub(crate) fn start_notifying(
        dir: &Path,
        notice: impl FnOnce(),
    ) -> Result<Self, EmbeddedError> {
        let shown = dir.display().to_string();
        if let Err(reason) = crate::safe::allow("--embedded (a driver of the tool's own)") {
            return Err(EmbeddedError::Create { dir: shown, reason });
        }
        match std::fs::create_dir(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(EmbeddedError::Exists {
                    live: live_driver(dir),
                    dir: shown,
                });
            }
            Err(e) => {
                return Err(EmbeddedError::Create {
                    dir: shown,
                    reason: e.to_string(),
                });
            }
        }
        let failed = |reason: String| EmbeddedError::Start {
            dir: shown.clone(),
            reason,
        };
        let mut reservation = Reservation::register(dir).map_err(|e| failed(e.to_string()))?;
        let context = configure(dir).map_err(|e| failed(e.to_string()))?;
        if let Some(reason) = filesystem_short(dir, startup_space(&context)) {
            return Err(EmbeddedError::Create { dir: shown, reason });
        }
        let settings = Settings {
            threading_mode: AeronDriver::threading_mode_to_string(context.get_threading_mode())
                .to_owned(),
            idle_strategy: context.get_idle_strategy(IdleStrategyRole::Shared),
            term_length: context.get_term_buffer_length(),
            ipc_term_length: context.get_ipc_term_buffer_length(),
            sparse: context.get_term_buffer_sparse_file(),
            receiver_group_tag: context.get_receiver_group_tag(),
            reliable: context.get_reliable_stream(),
            tether: context.get_tether_subscriptions(),
            rejoin: context.get_rejoin_stream(),
            group_forced_false: context.get_receiver_group_consideration()
                == AeronInferableBoolean::AERON_FORCE_FALSE,
            status_message_timeout: context.get_rcv_status_message_timeout(),
            image_liveness_timeout: context.get_image_liveness_timeout(),
            untethered_linger_timeout: context.get_untethered_linger_timeout().unwrap_or_default(),
        };
        notice();
        if !dir_identity(dir).is_ok_and(|id| id == reservation.pending.identity) {
            return Err(failed(
                "the driver directory reservation disappeared during startup".into(),
            ));
        }
        let driver = AeronDriver::new(&context).map_err(|e| failed(e.to_string()))?;
        let identity = dir_identity(dir).map_err(|e| failed(e.to_string()))?;
        let p = pulse(dir).map_err(|e| failed(e.to_string()))?;
        if !reservation.pending.matches(p.pid, p.start_ms) {
            return Err(failed("driver identity changed during startup".into()));
        }
        let owned = Arc::new(OwnedDriver {
            dir: dir.to_path_buf(),
            identity,
            pulse: p,
        });
        // Aeron has recreated the directory. Mark the new directory before
        // starting its thread and keep the reservation registered until then.
        if let Err(e) = std::fs::write(dir.join(OWNER_FILE), owner_stamp()) {
            drop(driver);
            owned.remove(true);
            return Err(failed(format!("cannot write {OWNER_FILE}: {e}")));
        }
        OWN.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&owned));
        // A failed start has closed the driver before it returns.
        let driver = match driver.start() {
            Ok(driver) => driver,
            Err(e) => {
                owned.remove(true);
                forget(dir);
                return Err(failed(e.to_string()));
            }
        };
        reservation.started = true;
        Ok(Self {
            dir: dir.to_path_buf(),
            settings,
            driver: Some(driver),
            _context: context,
            owned,
        })
    }

    /// The driver's aeron directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The settings it runs with.
    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }
}

/// The driver context: a new directory and explicit storage limits,
/// shared threading with a sleeping idle
/// strategy; small sparse terms; short untethered timeouts as defaults too
/// (they never act on a sole subscriber: the viewer's own leave is the guard).
fn configure(dir: &Path) -> Result<AeronDriverContext, AeronCError> {
    let context = AeronDriverContext::with_idle_strategies(
        DriverIdleStrategies::default().with(IdleStrategyRole::Shared, IDLE_STRATEGY),
    )?;
    let cdir = CString::new(dir.as_os_str().as_encoded_bytes())
        .map_err(|_| AeronCError::with_message(-1, "the path holds a NUL byte"))?;
    context.set_dir(&cdir)?;
    context.set_dir_delete_on_start(false)?;
    context.set_dir_delete_on_shutdown(false)?;
    context.set_dir_warn_if_exists(false)?;
    context.set_print_configuration(false)?;
    // The channel lengths include Aeron's ring and broadcast trailers.
    context.set_to_conductor_buffer_length((1 << 20) + 768)?;
    context.set_to_clients_buffer_length((1 << 20) + 128)?;
    context.set_counters_buffer_length(1 << 20)?;
    context.set_error_buffer_length(4 << 20)?;
    context.set_loss_report_buffer_length(1 << 20)?;
    context.set_file_page_size(4096)?;
    context.set_perform_storage_checks(true)?;
    context.set_threading_mode(AeronThreadingMode::Shared)?;
    context.set_term_buffer_length(TERM_LENGTH)?;
    context.set_ipc_term_buffer_length(TERM_LENGTH)?;
    context.set_term_buffer_sparse_file(true)?;
    // The same timeouts as the viewer's URI, as the driver's defaults too.
    context.set_timer_interval(TIMER_INTERVAL)?;
    // Validate these before the native init recreates the directory and
    // allocates the files. Aeron checks them after those operations.
    let unblock = context.get_publication_unblock_timeout();
    let liveness = context.get_client_liveness_timeout();
    if unblock <= liveness || liveness <= context.get_timer_interval() {
        return Err(AeronCError::with_message(
            -1,
            "publication unblock timeout must exceed client liveness timeout, which must exceed the driver timer interval",
        ));
    }
    context.set_untethered_window_limit_timeout(Duration::from_millis(500))?;
    context.set_untethered_resting_timeout(Duration::from_secs(1))?;
    // Aeron's own default, set so that no environment variable moves the
    // receiver window the self-leave bound is a share of.
    context.set_rcv_initial_window_length(RECEIVER_WINDOW)?;
    // Everything below is a default of a subscription or of the receiver that
    // the viewer's URI does not set (it drops `gtag` and `rejoin`) or that
    // changes how the receiver talks to the publisher. Each is set over the
    // environment, so the viewer is never a member of a tagged flow-control
    // group and its stall timers are the ones the leave rules assume.
    context.set_receiver_group_tag(None)?;
    context.set_receiver_group_consideration(AeronInferableBoolean::AERON_FORCE_FALSE)?;
    context.set_reliable_stream(false)?;
    context.set_tether_subscriptions(false)?;
    context.set_rejoin_stream(true)?;
    context.set_rcv_status_message_timeout(Duration::from_millis(200))?;
    context.set_image_liveness_timeout(Duration::from_secs(10))?;
    context.set_untethered_linger_timeout(Some(Duration::from_millis(500)))?;
    // The congestion control supplier cannot be set without `unsafe`: a
    // variable that names one (cubic probes the round trip and changes the
    // window) is refused instead.
    if let Some(value) = std::env::var_os(CONGESTION_CONTROL_VARIABLE)
        && !value
            .to_str()
            .is_some_and(|v| STOCK_CONGESTION_CONTROL.contains(&v))
    {
        return Err(AeronCError::with_message(
            -1,
            format!(
                "{CONGESTION_CONTROL_VARIABLE} names a supplier other than Aeron's default or static window, which the viewer's receiver window assumes; unset it"
            ),
        ));
    }
    Ok(context)
}

fn startup_space(context: &AeronDriverContext) -> u64 {
    // Aeron aligns the 128-byte CnC header and five buffers to the configured
    // file page size. A 128-byte counter value has 512 bytes of metadata.
    let values = context.get_counters_buffer_length();
    let cnc = (128
        + context.get_to_conductor_buffer_length()
        + context.get_to_clients_buffer_length()
        + 5 * values
        + context.get_error_buffer_length())
    .next_multiple_of(context.get_file_page_size());
    MIN_FREE
        + (cnc
            + context.get_loss_report_buffer_length()
            + 3 * context.get_term_buffer_length()
            + context.get_file_page_size()) as u64
}

impl Drop for Embedded {
    fn drop(&mut self) {
        // Closing the driver joins its thread and publishes its final pulse.
        drop(self.driver.take());
        self.owned.remove(false);
        forget(&self.dir);
    }
}

// These fixtures share fresh_dir's PID-and-millisecond names. Keep the lock
// until cleanup finishes because abandon() also sweeps process-wide reservations
// and drivers, even at different paths.
#[cfg(test)]
static EMBEDDED_TESTS: Mutex<()> = Mutex::new(());

#[cfg(all(test, unix))]
mod space_tests {
    use super::short_of_space;
    use std::path::Path;

    #[test]
    fn f10_unknown_free_space_refuses_a_join() {
        let missing = Path::new("/dev/null/missing/new-driver");
        assert!(short_of_space(missing, 1).is_some());
    }

    #[test]
    fn a_linked_driver_is_checked_on_its_actual_filesystem()
    -> Result<(), Box<dyn std::error::Error>> {
        let _serial = super::EMBEDDED_TESTS.lock()?;
        let dir = super::fresh_dir(Some(&std::env::temp_dir()))?;
        std::fs::create_dir(&dir)?;
        let link = dir.join("alias");
        std::os::unix::fs::symlink(&dir, &link)?;
        let refused = short_of_space(&link, 1);
        std::fs::remove_dir_all(dir)?;
        assert_eq!(refused, None);
        Ok(())
    }

    #[test]
    fn f24_native_storage_config_is_bounded_independently_of_the_environment()
    -> Result<(), Box<dyn std::error::Error>> {
        const CHILD: &str = "ERGO_F24_CONFIG_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let ctx = super::configure(Path::new("unused-driver-dir"))?;
            assert_eq!(ctx.get_counters_buffer_length(), 1 << 20);
            assert!(ctx.get_perform_storage_checks());
        } else {
            let out = std::process::Command::new(std::env::current_exe()?)
                .args(["f24_", "--test-threads=1"])
                .env(CHILD, "1")
                .env("AERON_COUNTERS_BUFFER_LENGTH", "2m")
                .env("AERON_PERFORM_STORAGE_CHECKS", "false")
                .output()?;
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
        }
        Ok(())
    }

    #[test]
    fn a_file_system_without_the_room_is_refused() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("new");
        assert_eq!(short_of_space(&here, 1), None);
        let why = short_of_space(&here, u64::MAX).unwrap_or_default();
        assert!(why.contains("MiB free"), "{why}");
    }
}

/// Keys the viewer sets itself; the user's values for them are dropped.
/// `rcv-wnd` is one: the receiver window is the one the self-leave bound is
/// a share of.
const GUARDED: [&str; 10] = [
    "rcv-wnd",
    "cc",
    "reliable",
    "tether",
    "group",
    "gtag",
    "rejoin",
    "untethered-window-limit-timeout",
    "untethered-resting-timeout",
    "untethered-linger-timeout",
];

/// The channel a viewer subscribes on: `uri` with every guard of spec 8.7.
///
/// Set: `reliable=false`, `tether=false`, `group=false` and the two short
/// untethered timeouts. Removed: `gtag`, `rejoin`, `rcv-wnd`, `cc` (cubic
/// congestion control sends round-trip probes to the publisher) and the
/// untethered linger timeout. `session-id` is set when `session` names one publisher.
///
/// # Errors
///
/// Why `uri` cannot be joined safely, in one line: not an `aeron:udp`
/// channel (IPC streams and spies belong to another driver: read them
/// attached), a control character, a parameter that is not `key=value` or
/// is given twice, or `fc=min` (D17).
pub fn viewer_channel(uri: &str, session: Option<i32>) -> Result<String, String> {
    if uri.chars().any(char::is_control) {
        return Err("the channel holds a control character".into());
    }
    if uri.starts_with("aeron-spy:") {
        return Err(
            "a spy reads a publication of the driver it runs on; read that driver attached (--aeron-dir), which is passive"
                .into(),
        );
    }
    if uri == "aeron:ipc" || uri.starts_with("aeron:ipc?") {
        return Err(
            "an IPC stream belongs to its own driver; read it attached (--aeron-dir), which is passive"
                .into(),
        );
    }
    let params = match uri.strip_prefix("aeron:udp") {
        Some("") => "",
        Some(rest) if rest.starts_with('?') => &rest[1..],
        _ => {
            return Err(format!(
                "embedded mode joins aeron:udp channels only, not {}",
                clean(uri)
            ));
        }
    };
    let mut seen: Vec<&str> = Vec::new();
    let mut kept: Vec<(&str, &str)> = Vec::new();
    for pair in params.split('|').filter(|p| !p.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(format!("{} is not key=value", clean(pair)));
        };
        if seen.contains(&key) {
            return Err(format!("{} given twice", clean(key)));
        }
        seen.push(key);
        if key == "fc" && value.to_ascii_lowercase().starts_with("min") {
            return Err("fc=min: under min flow control any receiver can hold the publisher, so embedded mode refuses to join (attach to the publisher's driver instead)".into());
        }
        if GUARDED.contains(&key) || (key == "session-id" && session.is_some()) {
            continue;
        }
        kept.push((key, value));
    }
    let mut out: Vec<String> = kept.iter().map(|(k, v)| format!("{k}={v}")).collect();
    out.extend([
        "reliable=false".to_owned(),
        "tether=false".to_owned(),
        "group=false".to_owned(),
        format!("untethered-window-limit-timeout={WINDOW_LIMIT_TIMEOUT}"),
        format!("untethered-resting-timeout={RESTING_TIMEOUT}"),
    ]);
    if let Some(s) = session {
        out.push(format!("session-id={s}"));
    }
    Ok(format!("aeron:udp?{}", out.join("|")))
}

/// A receiver on one stream through the embedded driver, with the guards of
/// spec 8.7.
///
/// Poll it often; it never blocks. One per embedded driver (the driver's
/// count of dropped frames is shared), so a second is refused.
pub struct Viewer {
    dir: PathBuf,
    channel: CString,
    stream_id: i32,
    label: String,
    subscription: Option<AeronSubscription>,
    aeron: Aeron,
    _context: AeronContext,
    /// What Aeron's client conductor reported, recorded by the handler on
    /// the conductor's thread; the next poll returns a fatal one.
    failure: Arc<ClientErrors>,
    assemblers: Assemblers,
    checked: Option<Instant>,
    /// How long between lag checks ([`LAG_CHECK`]; the test seam of
    /// [`Viewer::check_every`]).
    check_every: Duration,
    /// The free space the shared memory must keep while the viewer runs
    /// ([`RUN_FREE`]; the test seam of [`Viewer::keep_free`]), and how often
    /// it is checked (the test seam of [`Viewer::check_space_every`]).
    keep_free: u64,
    space_every: Duration,
    space_checked: Option<Instant>,
    /// Sum of the known terms at the last space check.
    space_terms: u64,
    /// Sum sampled at the lag-check cadence.
    term_bytes: u64,
    /// The test seam of `Viewer::pretend_channel_status` (feature
    /// `test-seams`; not in a normal build).
    #[cfg(feature = "test-seams")]
    channel_status_seam: Option<ChannelStatus>,
    rejoin_at: Option<Instant>,
    /// How long the next leave waits before it joins again, and since when
    /// the subscription it has now was made.
    backoff: Backoff,
    /// Joins in a row the driver has asked to retry; reset by a join.
    rejoin_tries: u32,
    /// Checks in a row that found the lag past its bound.
    over_bound: u32,
    /// The driver's count of dropped frames at the last check that left.
    overruns_seen: i64,
    /// The driver's count of filled gaps, and the loss report's bytes for
    /// this stream, already counted. Taken once at [`Viewer::open`]: a leave
    /// or a rejoin must not forget loss that has not been counted yet.
    gap_fills_seen: i64,
    lost_seen: i64,
    /// Refusals to hand out before asking Aeron (the test seam of
    /// [`Viewer::rejoin_failing`]); empty in normal use.
    refusals: VecDeque<AeronCError>,
    /// Term length per image (its registration id), from its log file.
    terms: HashMap<i64, i64>,
    /// The right to be this driver's viewer, released last.
    _claim: Claim,
}

/// The codes with which Aeron's client conductor reports that the client is
/// finished (`AERON_CLIENT_ERROR_DRIVER_TIMEOUT`, `_CLIENT_TIMEOUT`,
/// `_CONDUCTOR_SERVICE_TIMEOUT` in `aeronc.h`): every fatal path ends in
/// `aeron_client_conductor_force_close_resources`, which reports one of them.
/// Also fatal for the stream is 11, `AERON_ERROR_CODE_GENERIC_ERROR`
/// (`aeron_client_error.h`): what the conductor reports to the handler when
/// its own work fails (an image that cannot be mapped, say), after which the
/// subscription would be silent. The driver's replies to a command (an
/// invalid channel, an unknown subscription, an endpoint error, no storage
/// space) never reach the handler in Aeron 1.54.4's C client: they are the
/// `Err` of `add_subscription`. Anything else (a full buffer to the driver)
/// is counted and not fatal.
const FATAL_CLIENT_ERRORS: std::ops::RangeInclusive<i32> = 1000..=1002;
const CONDUCTOR_FAILED: i32 = 11;

/// What the viewer's error handler records. The handler runs on Aeron's
/// client conductor thread: it only stores into atomics (no allocation, no
/// lock, no output), and the text is made by the polling thread.
#[derive(Debug, Default)]
pub(crate) struct ClientErrors {
    /// The code of the last fatal error, 0 for none.
    fatal: AtomicI32,
    /// Errors that were not fatal.
    transient: AtomicU32,
    /// Test seam (feature `test-seams`): while set, the handler waits before
    /// it records a fatal error, which Aeron raises only after it has closed
    /// the client's subscriptions.
    #[cfg(feature = "test-seams")]
    hold: AtomicBool,
    /// Test seam: the handler is waiting on `hold` with a fatal error.
    #[cfg(feature = "test-seams")]
    held: AtomicBool,
}

impl ClientErrors {
    /// Called by Aeron's handler with every error the client raises.
    pub(crate) fn record(&self, code: i32, _message: &str) {
        if FATAL_CLIENT_ERRORS.contains(&code) || code == CONDUCTOR_FAILED {
            #[cfg(feature = "test-seams")]
            {
                self.held.store(true, Ordering::Release);
                while self.hold.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
            }
            self.fatal.store(code, Ordering::Release);
        } else {
            self.transient.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The fatal error if there is one, else how many errors were raised.
    #[cfg(feature = "archive")]
    pub(crate) fn summary(&self) -> Option<String> {
        self.fatal().or_else(|| {
            let n = self.transient.load(Ordering::Relaxed);
            (n > 0).then(|| format!("client errors raised: {n}"))
        })
    }

    /// The error that ended the client, if one did, as text.
    fn fatal(&self) -> Option<String> {
        let code = self.fatal.load(Ordering::Acquire);
        let what = match code {
            0 => return None,
            1000 => "MediaDriver keepalive timed out, or MediaDriver has been shutdown",
            1001 => "MediaDriver timed this client out",
            1002 => "the client's conductor was not serviced within its timeout",
            _ => "the client's conductor failed (an image could not be mapped, say)",
        };
        let others = self.transient.load(Ordering::Relaxed);
        Some(format!(
            "Aeron error {code}: {what} ({others} other client errors before it)"
        ))
    }
}

/// Whether a subscription's channel `status` says its endpoint failed.
/// `NoStatus` (-1) is `ERRORED` for a UDP subscription that has a status
/// counter, and also `NO_ID_ALLOCATED` (`aeron_subscription_channel_status`
/// with no counter, which is what the C driver gives every IPC and spy
/// subscription): that one is not an error.
const fn errored_channel(status: ChannelStatus, has_counter: bool, udp: bool) -> bool {
    matches!(status, ChannelStatus::NoStatus) && has_counter && udp
}

/// The directories of the embedded drivers a viewer is open on, in this
/// process. The count of dropped frames is one counter for a whole driver,
/// so a second viewer on it could leave for the first one's drops.
static CLAIMED: Mutex<Vec<DirId>> = Mutex::new(Vec::new());

/// What a directory is, whatever its path is spelled like: its device and
/// inode (a `..`, a relative path, a symlink, `/var` for `/private/var` and a
/// case variant on a case-insensitive file system all give the same).
#[cfg(unix)]
type DirId = (u64, u64);

/// Without inodes, the canonical path.
#[cfg(not(unix))]
type DirId = PathBuf;

#[cfg(unix)]
pub(crate) fn dir_id(dir: &Path) -> std::io::Result<DirId> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(dir)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
pub(crate) fn dir_id(dir: &Path) -> std::io::Result<DirId> {
    std::fs::canonicalize(dir)
}

/// A viewer's hold on its driver's directory, released on drop.
struct Claim(DirId);

impl Claim {
    /// Claim the directory `dir` is. When it cannot be identified (it is
    /// gone, or a parent cannot be read) there is nothing to compare with the
    /// claims held, so the claim is refused with that reason.
    fn take(dir: &Path) -> Result<Self, TapError> {
        let key = dir_id(dir).map_err(|e| {
            TapError::Viewer(format!(
                "cannot identify the driver directory {}: {e}",
                clean(&dir.display().to_string())
            ))
        })?;
        let taken = {
            let mut held = CLAIMED.lock().unwrap_or_else(PoisonError::into_inner);
            let taken = held.contains(&key);
            if !taken {
                #[allow(clippy::clone_on_copy)] // a path off Unix
                held.push(key.clone());
            }
            taken
        };
        if taken {
            return Err(TapError::Viewer(format!(
                "a viewer is already open on the driver in {}: one viewer per embedded driver (its count of dropped frames is shared)",
                clean(&dir.display().to_string())
            )));
        }
        Ok(Self(key))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut held = CLAIMED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = held.iter().position(|d| *d == self.0) {
            held.swap_remove(at);
        }
    }
}

/// How far behind the furthest-behind image is, when past its bound.
struct Lag {
    bytes: i64,
    bound: i64,
    window: i64,
    /// Past three quarters of the window, where the receiver is about to
    /// drop frames and the stream would not resume: leave without waiting.
    at_edge: bool,
}

impl std::fmt::Debug for Viewer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Viewer")
            .field("dir", &self.dir)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

fn aeron_error(e: impl std::fmt::Display) -> TapError {
    TapError::Viewer(e.to_string())
}

impl Viewer {
    /// Join stream `stream` on channel `uri` (guarded by [`viewer_channel`])
    /// through the embedded driver whose directory is `dir`.
    ///
    /// # Errors
    ///
    /// [`TapError::Viewer`] when the channel is refused, a viewer is already
    /// open on this driver, or the client or the subscription cannot be made.
    pub fn open(
        dir: &Path,
        uri: &str,
        stream: i32,
        session: Option<i32>,
    ) -> Result<Self, TapError> {
        crate::safe::allow("joining a channel (a client and a subscription)")
            .map_err(TapError::Viewer)?;
        let channel = viewer_channel(uri, session).map_err(TapError::Viewer)?;
        let claim = Claim::take(dir)?;
        let label = clean(&format!("stream {stream} {channel} (embedded receiver)"));
        let channel = CString::new(channel).map_err(aeron_error)?;
        let mut viewer = Self::attach(dir, channel, stream, label, claim)?;
        viewer.gap_fills_seen = viewer.system_counter(GAP_FILLS_LABEL);
        viewer.lost_seen = viewer.lost_bytes().unwrap_or(0);
        viewer.room_to_join()?;
        viewer.subscription = Some(viewer.subscribe().map_err(aeron_error)?);
        Ok(viewer)
    }

    /// A viewer with a started client on the driver in `dir`, not yet joined.
    fn attach(
        dir: &Path,
        channel: CString,
        stream_id: i32,
        label: String,
        claim: Claim,
    ) -> Result<Self, TapError> {
        // [`Self::open`] asked before it claimed the directory; the function
        // that makes the client asks too.
        crate::safe::allow("joining a channel (a client and a subscription)")
            .map_err(TapError::Viewer)?;
        let context = AeronContext::new().map_err(aeron_error)?;
        // Aeron's default handler calls `exit()` from the conductor's thread
        // (after a suspend longer than the driver timeout, say), which skips
        // every clean-up: this one only records, with no output and no wait.
        let failure = Arc::new(ClientErrors::default());
        let record = Arc::clone(&failure);
        context
            .set_error_handler(Some(move |code: i32, message: &str| {
                record.record(code, message);
            }))
            .map_err(aeron_error)?;
        // Always this driver, whatever AERON_DIR says.
        let cdir = CString::new(dir.as_os_str().as_encoded_bytes()).map_err(aeron_error)?;
        context.set_dir(&cdir).map_err(aeron_error)?;
        context
            .set_client_name(c"ergo-aeron-tools viewer")
            .map_err(aeron_error)?;
        let aeron = Aeron::new(&context).map_err(aeron_error)?;
        aeron.start().map_err(aeron_error)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            channel,
            stream_id,
            label,
            subscription: None,
            aeron,
            _context: context,
            failure,
            assemblers: Assemblers::default(),
            checked: None,
            check_every: LAG_CHECK,
            keep_free: RUN_FREE,
            space_every: SPACE_CHECK,
            space_checked: None,
            space_terms: 0,
            term_bytes: 0,
            #[cfg(feature = "test-seams")]
            channel_status_seam: None,
            rejoin_at: None,
            backoff: Backoff::new(Instant::now()),
            rejoin_tries: 0,
            over_bound: 0,
            overruns_seen: 0,
            gap_fills_seen: 0,
            lost_seen: 0,
            refusals: VecDeque::new(),
            terms: HashMap::new(),
            _claim: claim,
        })
    }

    /// Test seam: leave the stream now, and refuse the next joins with
    /// `reasons`, in order, as if the driver had said them, before Aeron is
    /// asked at all.
    ///
    /// # Errors
    ///
    /// [`TapError::Viewer`] when the subscription cannot be closed.
    #[doc(hidden)]
    pub fn rejoin_failing(&mut self, reasons: Vec<AeronCError>) -> Result<(), TapError> {
        if let Some(s) = self.subscription.take() {
            s.close().map_err(aeron_error)?;
        }
        self.refusals = reasons.into();
        self.rejoin_at = Some(Instant::now());
        Ok(())
    }

    /// Test seam: check the lag every `every` instead of every 10 ms, so a
    /// test decides exactly which polls check.
    #[doc(hidden)]
    pub const fn check_every(&mut self, every: Duration) {
        self.check_every = every;
    }

    /// Test seam: stop the stream when less than `bytes` are free in the
    /// driver's shared memory (a test cannot fill a real file system).
    #[doc(hidden)]
    pub const fn keep_free(&mut self, bytes: u64) {
        self.keep_free = bytes;
    }

    /// Test seam: check the free space every `every` instead of every second.
    #[doc(hidden)]
    pub const fn check_space_every(&mut self, every: Duration) {
        self.space_every = every;
    }

    /// Test seam (feature `test-seams`): read the subscription's channel
    /// status as `status` until it is set to `None` (Aeron's C driver never
    /// sets the errored status, so a test cannot make a real driver do it).
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub const fn pretend_channel_status(&mut self, status: Option<ChannelStatus>) {
        self.channel_status_seam = status;
    }

    /// Test seam (feature `test-seams`): hold Aeron's error handler where it
    /// has a fatal error and has not recorded it yet, or let it go. Aeron
    /// closes the client's subscriptions before it raises that error, so this
    /// keeps a test in the window between the two.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn hold_fatal_client_error(&self, hold: bool) {
        self.failure.hold.store(hold, Ordering::Release);
    }

    /// Test seam (feature `test-seams`): whether the handler is held with a
    /// fatal error (see [`Viewer::hold_fatal_client_error`]).
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    #[must_use]
    pub fn fatal_client_error_held(&self) -> bool {
        self.failure.held.load(Ordering::Acquire)
    }

    /// Whether the viewer holds a subscription now (it does not while it
    /// waits to rejoin after leaving).
    #[must_use]
    pub const fn joined(&self) -> bool {
        self.subscription.is_some()
    }

    /// `Err` while the driver's shared memory has no room for an image.
    fn room_to_join(&self) -> Result<(), TapError> {
        short_of_space(&self.dir, self.keep_free).map_or(Ok(()), |why| Err(TapError::Viewer(why)))
    }

    fn subscribe(&mut self) -> Result<AeronSubscription, AeronCError> {
        if let Some(refusal) = self.refusals.pop_front() {
            return Err(refusal);
        }
        let subscription =
            self.aeron
                .add_subscription(&self.channel, self.stream_id, Duration::from_secs(5))?;
        // The count belongs to the driver and outlives a subscription (an
        // earlier viewer's, the image this one left, still dropping): only
        // frames dropped from now on are this subscription's.
        self.overruns_seen = self.system_counter(OVER_RUNS_LABEL);
        Ok(subscription)
    }

    /// The value of the driver's system counter labelled `wanted`.
    fn system_counter(&self, wanted: &str) -> i64 {
        let mut count = 0;
        self.aeron.counters_reader().foreach_counter_fn(
            |value, _id, type_id, _key: &[u8], label: &str| {
                if type_id == SYSTEM_COUNTER && label == wanted {
                    count = value;
                }
            },
        );
        count
    }

    /// The bytes the driver's loss report holds for this stream, over every
    /// row (one per image, so a rejoin adds one), or `None` when the report
    /// will not read. The driver is the viewer's own, so every row is a loss
    /// of its subscription.
    fn lost_bytes(&self) -> Option<i64> {
        Some(
            crate::snapshot::losses(&self.dir)?
                .iter()
                .filter(|l| l.stream_id == self.stream_id)
                .fold(0, |sum: i64, l| sum.saturating_add(l.bytes)),
        )
    }

    /// Add to `batch` the bytes of the gaps the driver filled since the last
    /// call. The driver writes the report row before it counts the fill.
    // shortcut: a full loss report (1 MiB, one row per image) takes no new
    // row, so the loss of an image that appears after that is not counted;
    // count the fills too if a viewer ever runs through thousands of rejoins.
    fn count_gap_fills(&mut self, batch: &mut Batch) {
        let fills = self.system_counter(GAP_FILLS_LABEL);
        if fills == self.gap_fills_seen {
            return;
        }
        // An unreadable report leaves the count behind, to try again.
        let Some(bytes) = self.lost_bytes() else {
            return;
        };
        let new = u64::try_from(bytes.saturating_sub(self.lost_seen)).unwrap_or(0);
        batch.skipped = batch.skipped.saturating_add(new);
        self.gap_fills_seen = fills;
        self.lost_seen = bytes;
    }

    /// What is joined, safe to print.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The guarded channel it subscribes on.
    #[must_use]
    pub fn channel(&self) -> &str {
        self.channel.to_str().unwrap_or("")
    }

    /// The term length of the image whose registration id is `id`.
    fn term_length(&mut self, id: i64) -> Option<i64> {
        if let Some(&t) = self.terms.get(&id) {
            return Some(t);
        }
        let path = self.dir.join("images").join(format!("{id}.logbuffer"));
        let file = crate::tap::open_regular(&path).ok()?;
        let term = crate::tap::read_layout(&file).ok()?.term_length;
        self.terms.insert(id, term);
        Some(term)
    }

    /// How far the furthest-behind image of this stream is behind what its
    /// receiver has ready to read (its gap-free end, not the highest
    /// position seen: a gap is not the viewer's lag), if more than its
    /// bound.
    ///
    /// The second value is the driver's count of frames its receivers
    /// dropped for lying beyond what they will take.
    fn behind(&mut self) -> Result<(Option<Lag>, i64), TapError> {
        let mut ready: HashMap<i32, (i64, i64)> = HashMap::new();
        let mut subscribers: Vec<(i32, i64)> = Vec::new();
        let mut overruns = 0;
        let stream_id = self.stream_id;
        self.aeron.counters_reader().foreach_counter_fn(
            |value, _id, type_id, key: &[u8], label: &str| {
                if type_id == SYSTEM_COUNTER && label == OVER_RUNS_LABEL {
                    overruns = value;
                    return;
                }
                let Some(k) = stream_key(key).filter(|k| k.stream_id == stream_id) else {
                    return;
                };
                match type_id {
                    RECEIVER_POSITION => {
                        // An image that lingers after a leave keeps its
                        // counter for a while: the newest one counts.
                        let newer = ready
                            .get(&k.session_id)
                            .is_none_or(|&(image, _)| k.registration_id > image);
                        if newer && ready.len() <= MAX_IMAGES {
                            ready.insert(k.session_id, (k.registration_id, value));
                        }
                    }
                    SUBSCRIBER_POSITION => subscribers.push((k.session_id, value)),
                    _ => {}
                }
            },
        );
        if ready.len() > MAX_IMAGES {
            return Err(TapError::Viewer(format!(
                "more than {MAX_IMAGES} active images"
            )));
        }
        self.terms
            .retain(|id, _| ready.values().any(|(image, _)| image == id));
        for &(image, _) in ready.values() {
            let _ = self.term_length(image);
        }
        self.term_bytes = self.terms.values().fold(0_u64, |total, t| {
            total.saturating_add(u64::try_from(*t).unwrap_or(0))
        });
        let mut worst: Option<Lag> = None;
        let mut at_edge = false;
        for (session, position) in subscribers {
            let Some(&(image, head)) = ready.get(&session) else {
                continue;
            };
            // A log that cannot be read is judged on the smallest term
            // Aeron allows, so the guard never switches off.
            let term = self.terms.get(&image).copied().unwrap_or(MIN_TERM);
            let bytes = head.saturating_sub(position);
            let window = receiver_window(term);
            let bound = window / BEHIND_WINDOW_SHARE;
            if bytes <= bound {
                continue;
            }
            // Past three quarters of the window the stream was measured to
            // stay stuck: the receiver takes frames only up to its last
            // status message plus half the term, so a viewer frozen for four
            // windows read what that held and then saw nothing for
            // seconds, all three position counters equal, while the
            // publisher went on. (The driver's untether never helps: the
            // viewer is the only subscriber of its image.)
            at_edge |= bytes.saturating_mul(UNTETHER_DENOMINATOR)
                >= window.saturating_mul(UNTETHER_NUMERATOR);
            if worst.as_ref().is_none_or(|w| bytes > w.bytes) {
                worst = Some(Lag {
                    bytes,
                    bound,
                    window,
                    at_edge: false,
                });
            }
        }
        Ok((worst.map(|w| Lag { at_edge, ..w }), overruns))
    }

    /// Why the subscription's receive channel is dead, if it is: Aeron's
    /// channel status -1 (`AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_ERRORED`)
    /// means its endpoint failed and no frame will ever arrive. (The C driver
    /// of Aeron 1.54.4 never sets it, the Java driver does; the check is one
    /// counter read per lag check.)
    fn channel_failure(&self) -> Option<String> {
        let subscription = self.subscription.as_ref()?;
        #[cfg(feature = "test-seams")]
        let status = self
            .channel_status_seam
            .unwrap_or_else(|| subscription.channel_status());
        #[cfg(not(feature = "test-seams"))]
        let status = subscription.channel_status();
        let has_counter = subscription
            .channel_status_indicator_id()
            .is_ok_and(|id| id >= 0);
        let udp = self.channel.to_bytes().starts_with(b"aeron:udp");
        // A closed subscription reads -1 too (`NO_ID_ALLOCATED`), and Aeron's
        // client conductor closes them all before it raises the fatal error
        // that the next poll returns, so that is no channel error. Read after
        // the status: a close is never undone, so a subscription open here
        // was open when the status was read.
        if subscription.is_closed() {
            return None;
        }
        errored_channel(status, has_counter, udp).then(|| {
            "its receive channel is in error (Aeron channel status ERRORED): no frame will arrive"
                .to_owned()
        })
    }

    /// One lag check: the reason to leave, from the lag, or else from the
    /// receiver having dropped frames.
    fn lagging(&mut self) -> Result<Option<String>, TapError> {
        let (lag, overruns) = self.behind()?;
        let reason = self
            .lag_reason(lag)
            .or_else(|| self.overrun_reason(overruns));
        if reason.is_some() {
            self.overruns_seen = overruns;
        }
        Ok(reason)
    }

    /// The reason to leave when the receiver dropped frames since the last
    /// check or leave. Aeron's receiver takes a frame only up to its last
    /// status message plus half the term (`aeron_publication_image.c`) and
    /// counts every frame past that as "Flow control over runs". Such a
    /// stream is silent until the image times out, and the viewer then reads
    /// a lag of 0, so the count is the only sign of it.
    fn overrun_reason(&self, overruns: i64) -> Option<String> {
        let dropped = overruns
            .checked_sub(self.overruns_seen)
            .filter(|n| *n > 0)?;
        Some(format!(
            "its driver dropped {dropped} frames beyond its receiver window (it took too long to read, and a stream its driver stops taking is silent): left the stream, rejoining at the live position in {} s",
            self.backoff.wait().as_secs()
        ))
    }

    /// The reason to leave from the lag. A lag past its bound counts on
    /// [`LEAVE_AFTER_CHECKS`] checks in a row before the viewer leaves, and a
    /// check inside the bound starts the count again; a receiver at the edge
    /// of its window leaves on the first check.
    fn lag_reason(&mut self, lag: Option<Lag>) -> Option<String> {
        let Some(lag) = lag else {
            self.over_bound = 0;
            return None;
        };
        self.over_bound += 1;
        if !lag.at_edge && self.over_bound < LEAVE_AFTER_CHECKS {
            return None;
        }
        self.over_bound = 0;
        let Lag {
            bytes,
            bound,
            window,
            at_edge,
        } = lag;
        let when = if at_edge {
            "at the edge of the window, where its driver drops frames".to_owned()
        } else {
            format!("on {LEAVE_AFTER_CHECKS} checks in a row")
        };
        Some(format!(
            "behind by {bytes} bytes (more than {bound}, half the receiver window of {window}) {when}: left the stream, rejoining at the live position in {} s",
            self.backoff.wait().as_secs()
        ))
    }

    /// Read what has arrived, up to about `max_bytes`, reassembled. First,
    /// at most every few milliseconds, check the lag: a viewer behind by
    /// more than its bound closes its subscription without reading the
    /// backlog (said in [`Batch::left`]) and joins again later, at the live
    /// position. Bytes the driver never received and filled with padding are
    /// counted in [`Batch::skipped`].
    ///
    /// # Errors
    ///
    /// [`TapError::Viewer`] when Aeron fails a poll or a new subscription.
    pub fn poll(&mut self, max_bytes: usize) -> Result<Batch, TapError> {
        let mut batch = self.receive(max_bytes)?;
        // After the read, on every path, so a gap's bytes reach the caller
        // in the same batch as the first messages beyond it.
        self.count_gap_fills(&mut batch);
        Ok(batch)
    }

    /// Leave the stream for `why`, cutting what was being reassembled, and
    /// join again after a wait that doubles each time.
    fn leave(&mut self, why: String, batch: &mut Batch) -> Result<(), TapError> {
        if let Some(s) = self.subscription.take() {
            s.close().map_err(aeron_error)?;
        }
        self.assemblers.cut(&mut batch.broken);
        batch.left.push(why);
        self.rejoin_at = Some(self.backoff.left(Instant::now()));
        Ok(())
    }

    /// Why the stream must end for lack of shared memory, if it must: the
    /// free space, checked at most once in `space_every`.
    fn space_failure(&mut self) -> Option<String> {
        // An image seen for the first time is checked at once: its term is the
        // publisher's to choose, and it can take three of them.
        let term = self.term_bytes;
        if term == self.space_terms
            && self
                .space_checked
                .is_some_and(|c| c.elapsed() < self.space_every)
        {
            return None;
        }
        self.space_checked = Some(Instant::now());
        self.space_terms = term;
        let need = self
            .keep_free
            .saturating_add(IMAGE_TERMS.saturating_mul(term));
        short_of_space(&self.dir, need).map(|why| {
            let terms = if term > 0 {
                format!(
                    ", the margin of {} MiB and {IMAGE_TERMS} terms of {} MiB across active images",
                    self.keep_free >> 20,
                    term >> 20
                )
            } else {
                String::new()
            };
            format!("stopped to keep the driver's shared memory from filling: {why}{terms}")
        })
    }

    /// [`Viewer::poll`] without the count of filled gaps.
    fn receive(&mut self, max_bytes: usize) -> Result<Batch, TapError> {
        if let Some(why) = self.failure.fatal() {
            return Err(TapError::Viewer(why));
        }
        if let Some(why) = self.space_failure() {
            return Err(TapError::Viewer(why));
        }
        let mut batch = Batch::default();
        if let Some(at) = self.rejoin_at {
            if Instant::now() < at {
                return Ok(batch);
            }
            self.room_to_join()?;
            match self.subscribe() {
                Ok(s) => {
                    self.rejoin_at = None;
                    self.rejoin_tries = 0;
                    self.backoff.joined(Instant::now());
                    self.subscription = Some(s);
                }
                // Its driver is still closing the endpoint the viewer left
                // (seen on a busy machine): Aeron says to retry, so wait a
                // moment and join again instead of ending the stream, but
                // only REJOIN_ATTEMPTS times: past that it is a fault.
                Err(e) if retry_later(&e) => {
                    self.rejoin_tries += 1;
                    if self.rejoin_tries >= REJOIN_ATTEMPTS {
                        self.rejoin_tries = 0;
                        return Err(TapError::Viewer(format!(
                            "gave up joining again after {REJOIN_ATTEMPTS} tries {} ms apart: {e}",
                            RETRY_AFTER.as_millis()
                        )));
                    }
                    self.rejoin_at = Some(Instant::now() + RETRY_AFTER);
                    return Ok(batch);
                }
                Err(e) => {
                    self.rejoin_tries = 0;
                    return Err(aeron_error(e));
                }
            }
        }
        if self.checked.is_none_or(|c| c.elapsed() >= self.check_every) {
            self.checked = Some(Instant::now());
            if let Some(why) = self.channel_failure() {
                return Err(TapError::Viewer(why));
            }
            self.backoff.settle(Instant::now());
            if let Some(why) = self.lagging()? {
                self.leave(why, &mut batch)?;
                return Ok(batch);
            }
            if let Some(why) = self.space_failure() {
                return Err(TapError::Viewer(why));
            }
        }
        let Some(subscription) = &self.subscription else {
            return Ok(batch);
        };
        Self::receive_fragments(subscription, &mut self.assemblers, max_bytes, &mut batch)?;
        Ok(batch)
    }

    fn receive_fragments(
        subscription: &AeronSubscription,
        assemblers: &mut Assemblers,
        max_bytes: usize,
        batch: &mut Batch,
    ) -> Result<(), TapError> {
        let max_bytes = max_bytes.min(crate::budget::POLL);
        let mut read = 0_usize;
        let mut fragments = 0;
        let mut broken = 0_u64;
        let mut out: Vec<Captured> = Vec::new();
        let mut empty = 0_u8;
        while read < max_bytes && fragments < FRAGMENTS {
            let before = read;
            let remaining = (max_bytes - read).div_ceil(usize::from(ALIGN) + CAPTURE_ENTRY_BYTES);
            let limit = (FRAGMENTS - fragments).min(remaining);
            let mut full = false;
            subscription
                .controlled_poll_fragments(
                    |bytes: &[u8], header| {
                        let span =
                            (bytes.len() + FRAME_HEADER_BYTES).next_multiple_of(usize::from(ALIGN));
                        let cost = span + CAPTURE_ENTRY_BYTES;
                        if read > 0 && cost > max_bytes.saturating_sub(read) {
                            full = true;
                            return AERON_ACTION_ABORT;
                        }
                        read += cost;
                        fragments += 1;
                        let Ok(values) = header.get_values() else {
                            return AERON_ACTION_CONTINUE;
                        };
                        let frame = values.frame();
                        let length = i64::from(frame.frame_length());
                        let next = header.position();
                        let mask = i64::from(ALIGN) - 1;
                        let at = next - ((length + mask) & !mask);
                        let session = frame.session_id();
                        if let Some((position, whole)) = assemblers.push(
                            session,
                            (at, next),
                            frame.flags(),
                            bytes.to_vec(),
                            &mut broken,
                        ) {
                            read =
                                read.saturating_add(whole.capacity().saturating_sub(bytes.len()));
                            out.push(Captured {
                                position,
                                session_id: session,
                                stream_id: frame.stream_id(),
                                bytes: whole,
                            });
                        }
                        AERON_ACTION_CONTINUE
                    },
                    limit,
                )
                .map_err(aeron_error)?;
            if full {
                break;
            }
            // A poll that only crosses the padding frame a publisher writes at
            // the end of a term delivers nothing, with the next term's frames
            // waiting: one empty poll is not the end, two in a row are.
            if read == before {
                empty += 1;
                if empty == 2 {
                    break;
                }
            } else {
                empty = 0;
            }
        }
        batch.messages = out;
        batch.broken = batch.broken.saturating_add(broken);
        batch.oversize += assemblers.take_oversize();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        Backoff, ChannelStatus, ClientErrors, REJOIN_AFTER, REJOIN_AFTER_MOST, SETTLED,
        errored_channel, same_namespace,
    };

    #[test]
    fn failed_native_start_removes_its_unready_cnc() -> Result<(), Box<dyn std::error::Error>> {
        let _serial = super::EMBEDDED_TESTS.lock()?;
        let dir = super::fresh_dir(Some(&std::env::temp_dir()))?;
        std::fs::create_dir(&dir)?;
        let start = super::Reservation::register(&dir)?;
        let mut header = [0; 48];
        header[32..40].copy_from_slice(&super::now_ms().to_le_bytes());
        header[40..48].copy_from_slice(&i64::from(std::process::id()).to_le_bytes());
        std::fs::write(dir.join("cnc.dat"), header)?;
        drop(start);
        assert!(!dir.exists());
        Ok(())
    }

    /// Aeron stamps a driver's start with its own clock, which on Linux reads
    /// up to two kernel ticks behind the wall clock.
    #[test]
    fn a_driver_that_starts_at_once_is_ours_and_an_older_or_foreign_one_is_not()
    -> Result<(), Box<dyn std::error::Error>> {
        let _serial = super::EMBEDDED_TESTS.lock()?;
        let dir = super::fresh_dir(Some(&std::env::temp_dir()))?;
        let pid = i64::from(std::process::id());
        for _ in 0..1_000 {
            std::fs::create_dir(&dir)?;
            let start = super::Reservation::register(&dir)?;
            let stamped = super::Aeron::epoch_clock();
            let since = start.pending.since_ms;
            assert!(
                start.pending.matches(pid, stamped),
                "stamped {} ms before the reservation",
                since - stamped
            );
            assert!(!start.pending.matches(pid, since - 1));
            assert!(!start.pending.matches(pid + 1, stamped));
        }
        assert!(!dir.exists());
        Ok(())
    }

    #[test]
    fn forced_shutdown_sees_the_reservation_before_native_init()
    -> Result<(), Box<dyn std::error::Error>> {
        let _serial = super::EMBEDDED_TESTS.lock()?;
        let dir = super::fresh_dir(Some(&std::env::temp_dir()))?;
        let result = super::Embedded::start_notifying(&dir, super::abandon);
        assert!(result.is_err_and(|e| e.to_string().contains("reservation disappeared")));
        assert!(!dir.exists());
        Ok(())
    }

    #[test]
    fn f03_ipc_backlog_respects_the_viewer_frame_budget() -> Result<(), Box<dyn std::error::Error>>
    {
        use super::*;

        let _serial = EMBEDDED_TESTS.lock()?;
        let dir = fresh_dir(Some(&std::env::temp_dir()))?;
        let driver = Embedded::start(&dir)?;
        crate::safe::allow("the isolated IPC viewer fixture")?;
        let claim = Claim::take(&dir)?;
        let channel = c"aeron:ipc".to_owned();
        let mut viewer = Viewer::attach(&dir, channel, 123, String::new(), claim)?;
        viewer.subscription = Some(viewer.subscribe()?);
        let publication =
            viewer
                .aeron
                .add_publication(&viewer.channel, 123, Duration::from_secs(5))?;
        let until = Instant::now() + Duration::from_secs(5);
        let mut sent = 0;
        while Instant::now() < until && sent < 16 {
            if publication.offer(&[7]).is_ok() {
                sent += 1;
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert_eq!(sent, 16);
        let batch = viewer.receive(128)?;
        drop(publication);
        drop(viewer);
        drop(driver);
        assert!(
            (1..=2).contains(&batch.messages.len()),
            "{} messages",
            batch.messages.len()
        );
        Ok(())
    }

    #[test]
    fn f07_live_heartbeat_survives_a_failed_counter_read() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = std::env::temp_dir().join(format!("ergo-pulse-test-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let now = super::now_ms();
        let mut bytes = vec![0; 128 + 8192 + 768 + 513];
        bytes[..4].copy_from_slice(&512_i32.to_le_bytes());
        bytes[4..8].copy_from_slice(&(8192_i32 + 768).to_le_bytes());
        bytes[12..16].copy_from_slice(&513_i32.to_le_bytes());
        bytes[24..32].copy_from_slice(&10_000_000_000_i64.to_le_bytes());
        bytes[32..40].copy_from_slice(&now.to_le_bytes());
        bytes[40..48].copy_from_slice(&i64::from(std::process::id()).to_le_bytes());
        bytes[8960..8968].copy_from_slice(&now.to_le_bytes());
        std::fs::write(dir.join("cnc.dat"), bytes)?;
        let pulse = crate::snapshot::pulse(&dir);
        let full = crate::snapshot::read(&dir, now);
        let live = super::live_driver(&dir);
        std::fs::remove_dir_all(dir)?;
        assert_eq!(pulse?.heartbeat_ms, now);
        assert!(full.is_err());
        assert!(live, "cleanup classified a fresh driver as inactive");
        Ok(())
    }

    /// On Linux a process that cannot read its namespace (no `/proc`) stamps
    /// `none`, the same for every process, so `none` proves nothing there; a
    /// namespace stamp proves only itself. Where there are no namespaces
    /// `none` is all there is.
    #[test]
    fn a_stamp_of_none_proves_a_namespace_only_where_there_are_none() {
        assert!(!same_namespace("none", "none", true));
        assert!(same_namespace("none", "none", false));
        assert!(same_namespace("pid:[4026531836]", "pid:[4026531836]", true));
        assert!(!same_namespace("pid:[1]", "pid:[2]", true));
        assert!(!same_namespace("none", "pid:[2]", true));
    }

    /// Each further leave doubles the wait up to the cap, and a viewer that
    /// stayed joined [`SETTLED`] starts again at the first wait: all on a
    /// clock the test hands in, so nothing sleeps.
    #[test]
    fn the_wait_doubles_to_its_cap_and_starts_again_after_a_settled_join() {
        let t0 = Instant::now();
        let mut backoff = Backoff::new(t0);
        let mut now = t0;
        let mut waits = Vec::new();
        for _ in 0..8 {
            let at = backoff.left(now);
            waits.push(at.duration_since(now).as_secs());
            now = at;
            backoff.joined(now);
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32]);
        assert_eq!(Duration::from_secs(waits[0]), REJOIN_AFTER);
        assert_eq!(Duration::from_secs(waits[7]), REJOIN_AFTER_MOST);

        // One tick short of settled: still the cap.
        let one_short = Duration::from_millis(29_999);
        assert!(one_short < SETTLED);
        let almost = now + one_short;
        backoff.settle(almost);
        assert_eq!(backoff.left(almost).duration_since(almost).as_secs(), 32);
        backoff.joined(almost);

        // Settled exactly: back to the first wait, then doubling again.
        let settled = almost + SETTLED;
        backoff.settle(settled);
        let at = backoff.left(settled);
        assert_eq!(at.duration_since(settled), REJOIN_AFTER);
        backoff.joined(at);
        assert_eq!(backoff.left(at).duration_since(at).as_secs(), 2);
    }

    /// Aeron raises non-fatal errors too (its buffer to the driver was full
    /// once); one that came earlier must not hide the fatal one after it.
    #[test]
    fn a_transient_error_does_not_hide_the_fatal_one_after_it() {
        let errors = ClientErrors::default();
        errors.record(1004, "client to driver buffer full");
        assert_eq!(errors.fatal(), None, "a transient error ended the viewer");
        // Aeron's keepalive failure: once with no code yet, once with 1000.
        errors.record(0, "MediaDriver keepalive: age=4000ms > timeout=1000ms");
        errors.record(1000, "MediaDriver keepalive: age=4000ms > timeout=1000ms");
        let said = errors.fatal().unwrap_or_default();
        assert!(said.contains("MediaDriver"), "{said:?}");
        assert!(said.contains("1000"), "{said:?}");
        assert!(!said.contains("buffer full"), "{said:?}");
        // A later fatal error replaces an earlier one.
        errors.record(1002, "service interval exceeded");
        assert!(errors.fatal().unwrap_or_default().contains("1002"));
    }

    /// What the archive reader adds to a failed request: the fatal error when
    /// there is one, else how many errors the client raised, else nothing.
    #[cfg(feature = "archive")]
    #[test]
    fn the_summary_says_the_fatal_error_else_the_count_else_nothing() {
        let errors = ClientErrors::default();
        assert_eq!(errors.summary(), None);
        errors.record(1004, "client to driver buffer full");
        errors.record(5, "something else");
        assert_eq!(errors.summary().as_deref(), Some("client errors raised: 2"));
        errors.record(1000, "MediaDriver keepalive");
        assert!(errors.summary().unwrap_or_default().contains("1000"));
    }

    /// -1 is two things in Aeron: `ERRORED`, and `NO_ID_ALLOCATED` for a
    /// subscription with no status counter (every IPC and spy subscription of
    /// the C driver). Only the first, on a UDP subscription that has a
    /// counter, is an error.
    #[test]
    fn minus_one_without_a_counter_or_off_udp_is_not_an_errored_channel() {
        let none = ChannelStatus::NoStatus;
        assert!(errored_channel(none, true, true));
        assert!(
            !errored_channel(none, false, true),
            "no counter: NO_ID_ALLOCATED"
        );
        assert!(
            !errored_channel(none, true, false),
            "not a UDP subscription"
        );
        assert!(!errored_channel(none, false, false));
        for ok in [
            ChannelStatus::Initialising,
            ChannelStatus::Active,
            ChannelStatus::Closing,
        ] {
            assert!(!errored_channel(ok, true, true), "status {ok:?}");
        }
    }

    /// What Aeron 1.54.4's C client sends to the error handler is the
    /// conductor's own failures: 11 (generic: its work failed, an image that
    /// cannot be mapped for one) and 1000 to 1002 (finished). The driver's
    /// replies to a command (invalid channel 1, unknown subscription 2,
    /// endpoint error 4, no storage space 12) never reach the handler: they
    /// are the `Err` of `add_subscription`, so they are counted here, not
    /// fatal. A full buffer or "try again" is counted too.
    #[test]
    fn only_the_conductors_own_failures_end_the_viewer() {
        for code in [11, 1000, 1001, 1002] {
            let errors = ClientErrors::default();
            errors.record(code, "x");
            assert!(
                errors.fatal().is_some(),
                "code {code} was counted, not fatal"
            );
        }
        for code in [0, 1, 2, 3, 4, 5, 7, 10, 12, 1003, 1004] {
            let errors = ClientErrors::default();
            errors.record(code, "x");
            assert_eq!(errors.fatal(), None, "code {code} ended the viewer");
        }
    }
}
