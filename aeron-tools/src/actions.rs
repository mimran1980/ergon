//! Write actions (spec 9.3, decision D11): one table, one gate, one log.
//!
//! The table lists every action that changes something, and the gate reads
//! it. An action runs only when the tool was started with `--write` and
//! given a confirm token naming the target instance as previewed
//! (`PID@START_MS` for a driver: its pid, which is 1 in every container, and
//! its start time from the `CnC` file); anything else is refused before any
//! file is opened for writing.
//!
//! The gate is not a convention: [`gate`] is the only way to get an
//! [`Approved`], [`crate::action_log::intent`] the only way to turn one into
//! a [`Logged`], and the function that writes takes a [`Logged`]. The command
//! line and the terminal UI both run [`terminate`].

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::action_log::{self, Logged, Record};
use crate::snapshot::{Pulse, now_ms, pulse};
use crate::tables::clean;

/// What an action may do to the driver or archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Access {
    /// Reads only.
    Read,
    /// Changes or stops something: gated.
    Write,
}

/// One action of the table.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ActionInfo {
    /// Its command words (`ergo-aeron driver terminate`).
    pub command: &'static [&'static str],
    /// The Aeron 1.54.3 tool it stands in for.
    pub aeron_tool: &'static str,
    /// Its access level.
    pub access: Access,
    /// The kind of thing it acts on.
    pub target: &'static str,
    /// The token forms `--confirm` takes for it; empty for a read.
    pub tokens: &'static [TokenKind],
    /// Whether another action undoes it.
    pub reversible: bool,
    /// Whether it creates something that was not there.
    pub creates: bool,
    /// What it deletes from disk.
    pub deletes: &'static str,
    /// What disk it frees.
    pub frees: &'static str,
    /// What it makes grow.
    pub grows: &'static str,
    /// What it does.
    pub about: &'static str,
}

impl ActionInfo {
    /// The command words joined, as typed.
    #[must_use]
    pub fn name(&self) -> String {
        self.command.join(" ")
    }
}

/// `driver terminate`.
pub const TERMINATE: ActionInfo = ActionInfo {
    command: &["driver", "terminate"],
    aeron_tool: "DriverTool terminate",
    access: Access::Write,
    target: "driver",
    tokens: &[TokenKind::Driver],
    reversible: false,
    creates: false,
    deletes: "nothing on disk; in-flight data of the driver's clients is lost",
    frees: "nothing",
    grows: "nothing",
    about: "asks the driver to stop, through its CnC file; the driver's termination validator decides, and Aeron's default denies",
};

/// The action table: every action that writes. The gate and the book's
/// table both read it, so a new action cannot skip the gate (T15).
pub const ACTIONS: [ActionInfo; 1] = [TERMINATE];

/// The forms a confirm token takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TokenKind {
    /// A driver instance.
    Driver,
    /// One recording of one archive.
    Recording,
    /// Two recordings of one archive.
    TwoRecordings,
    /// A subscription, replication or replay id the archive gave.
    ArchiveObject,
    /// A request that has no id yet, named by a digest of all of it.
    NewRequest,
}

impl TokenKind {
    /// How the token is written.
    #[must_use]
    pub const fn form(self) -> &'static str {
        match self {
            Self::Driver => "PID@START_MS",
            Self::Recording => "RECORDING_ID@ARCHIVE_ID",
            Self::TwoRecordings => "SRC_ID:DST_ID@ARCHIVE_ID",
            Self::ArchiveObject => "ID@ARCHIVE_ID",
            Self::NewRequest => "NEW-XXXXXXXX@ARCHIVE_ID",
        }
    }
}

/// The instance an action was previewed on: what its confirm token names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A driver: its pid and start time.
    Driver {
        /// Process id.
        pid: i64,
        /// Start time, ms since the epoch.
        start_ms: i64,
    },
    /// A recording.
    Recording {
        /// Recording id.
        id: i64,
        /// The archive's id.
        archive_id: i64,
    },
    /// Two recordings.
    Recordings {
        /// Source recording id.
        src: i64,
        /// Destination recording id.
        dst: i64,
        /// The archive's id.
        archive_id: i64,
    },
    /// A subscription, replication or replay.
    ArchiveObject {
        /// The id the archive gave.
        id: i64,
        /// The archive's id.
        archive_id: i64,
    },
    /// A request with no id yet.
    NewRequest {
        /// [`request_digest`] of the whole request.
        digest: u32,
        /// The archive's id.
        archive_id: i64,
    },
}

impl Target {
    /// The driver a read found.
    #[must_use]
    pub const fn driver(p: &Pulse) -> Self {
        Self::Driver {
            pid: p.pid,
            start_ms: p.start_ms,
        }
    }

    /// The form of its token.
    #[must_use]
    pub const fn kind(&self) -> TokenKind {
        match self {
            Self::Driver { .. } => TokenKind::Driver,
            Self::Recording { .. } => TokenKind::Recording,
            Self::Recordings { .. } => TokenKind::TwoRecordings,
            Self::ArchiveObject { .. } => TokenKind::ArchiveObject,
            Self::NewRequest { .. } => TokenKind::NewRequest,
        }
    }

    /// The text `--confirm` must repeat.
    #[must_use]
    pub fn token(&self) -> String {
        match *self {
            Self::Driver { pid, start_ms } => format!("{pid}@{start_ms}"),
            Self::Recording { id, archive_id } | Self::ArchiveObject { id, archive_id } => {
                format!("{id}@{archive_id}")
            }
            Self::Recordings {
                src,
                dst,
                archive_id,
            } => format!("{src}:{dst}@{archive_id}"),
            Self::NewRequest { digest, archive_id } => format!("NEW-{digest:08x}@{archive_id}"),
        }
    }
}

/// The digest of a request that has no id yet.
///
/// FNV-1a 32 over the command words and each field's name and value, in the
/// order given, each with its length first: the same on every run and
/// platform, and different when text moves from one part to the next. It
/// tells one previewed request from another; it is not a signature.
#[must_use]
pub fn request_digest(command: &[&str], fields: &[(&str, &str)]) -> u32 {
    let command = command.join(" ");
    let parts = std::iter::once(command.as_str())
        .chain(fields.iter().flat_map(|&pair| <[&str; 2]>::from(pair)));
    let mut hash = 0x811c_9dc5_u32;
    for part in parts {
        let len = u64::try_from(part.len()).unwrap_or(u64::MAX).to_le_bytes();
        for &byte in len.iter().chain(part.as_bytes()) {
            hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
        }
    }
    hash
}

/// Why an action was refused. Nothing was sent.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The tool is read-only: no `--write`.
    #[error(
        "{action} writes: refused without --write (ergo-aeron is read-only unless given --write)"
    )]
    ReadOnly {
        /// The action.
        action: String,
    },
    /// No `--confirm`.
    #[error(
        "{action}: refused without --confirm {form}; to confirm this {target}: --confirm {token}"
    )]
    NoConfirm {
        /// The action.
        action: String,
        /// The token's form.
        form: &'static str,
        /// The kind of thing it acts on.
        target: &'static str,
        /// The token that confirms the instance found.
        token: String,
    },
    /// `--confirm` names another target (a bare pid, say: it is 1 in every
    /// container).
    #[error(
        "{action}: refused: --confirm {given:?} does not match the {target} found; to confirm this {target}: --confirm {token}"
    )]
    Mismatch {
        /// The action.
        action: String,
        /// The token given.
        given: String,
        /// The kind of thing it acts on.
        target: &'static str,
        /// The token that confirms the instance found.
        token: String,
    },
    /// The action only reads: there is nothing to confirm, and no
    /// [`Approved`] to give.
    #[error("{action} does not write, so it has no gate to pass")]
    NotAWrite {
        /// The action.
        action: String,
    },
    /// A target, or an approval, of a kind the action does not take.
    #[error("{action}: refused: this approval or target is for another action; nothing was sent")]
    WrongTarget {
        /// The action.
        action: String,
    },
    /// The driver is not the one that was previewed and confirmed.
    #[error(
        "refused: the driver there is no longer the one confirmed (found {found}, confirmed {confirmed}); nothing was sent"
    )]
    Changed {
        /// The token of what is there now.
        found: String,
        /// The token that was confirmed.
        confirmed: String,
    },
    /// The driver's heartbeat is already stale: there is nobody to ask.
    #[error(
        "refused: driver pid {pid} is not running before the request: its heartbeat is {age_ms} ms old (liveness timeout {liveness_ms} ms); nothing was sent"
    )]
    NotRunning {
        /// Its pid.
        pid: i64,
        /// Milliseconds since its heartbeat.
        age_ms: i64,
        /// Its liveness timeout, ms.
        liveness_ms: i64,
    },
    /// No path for the action log.
    #[error(
        "refused: no path for the action log (no XDG_STATE_HOME or HOME): give --action-log PATH; nothing was sent"
    )]
    NoLog,
    /// The intent line could not be written.
    #[error(
        "refused: the action log {path} cannot be written ({reason}); nothing was sent (--action-log PATH moves it)"
    )]
    Log {
        /// The log's path.
        path: String,
        /// Why.
        reason: String,
    },
    /// The driver could not be read, or the request could not be written.
    #[error("{0}; nothing was sent")]
    Driver(String),
}

/// The gate's yes: proof that `--write` and a matching confirm token were
/// given for one action on one target in one directory.
///
/// Only [`gate`] makes one (its fields are private). The action log turns it
/// into the [`Logged`] the writing call uses up, and that call checks the
/// target again.
///
/// ```compile_fail
/// // No other code can make one, so none can write without the gate.
/// let approved = ergo_aeron_tools::actions::Approved {
///     command: &["driver", "terminate"],
///     target: ergo_aeron_tools::actions::Target::Driver { pid: 1, start_ms: 1 },
///     dir: std::path::PathBuf::new(),
/// };
/// ```
#[derive(Debug)]
pub struct Approved {
    command: &'static [&'static str],
    target: Target,
    dir: PathBuf,
}

impl Approved {
    /// The command words of the action approved.
    #[must_use]
    pub const fn command(&self) -> &'static [&'static str] {
        self.command
    }

    /// The target that was confirmed.
    #[must_use]
    pub const fn target(&self) -> &Target {
        &self.target
    }

    /// The directory of the driver or archive that was confirmed: the one the
    /// log names and the write goes to.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Refuse a write action that was not started with `--write`: the check made
/// before any file is read.
///
/// # Errors
///
/// [`Refusal::ReadOnly`] when `action` writes and `write` is false.
pub fn require_write(action: &ActionInfo, write: bool) -> Result<(), Refusal> {
    if action.access == Access::Write && !write {
        return Err(Refusal::ReadOnly {
            action: action.name(),
        });
    }
    Ok(())
}

/// The gate: may the write `action` run on `target` (what a read of `dir`
/// found), given `--write` (`write`) and `--confirm` (`confirm`)?
///
/// # Errors
///
/// The [`Refusal`]: not a write action; read-only; a target of a kind the
/// action does not take; then a missing or different confirm, which names
/// the token that would confirm `target`.
pub fn gate(
    action: &ActionInfo,
    write: bool,
    confirm: Option<&str>,
    target: &Target,
    dir: &Path,
) -> Result<Approved, Refusal> {
    if action.access != Access::Write {
        return Err(Refusal::NotAWrite {
            action: action.name(),
        });
    }
    require_write(action, write)?;
    // A target of another kind confirms nothing, even with its own token.
    if !action.tokens.contains(&target.kind()) {
        return Err(Refusal::WrongTarget {
            action: action.name(),
        });
    }
    let token = target.token();
    match confirm {
        None => Err(Refusal::NoConfirm {
            action: action.name(),
            form: target.kind().form(),
            target: action.target,
            token,
        }),
        Some(given) if given != token => Err(Refusal::Mismatch {
            action: action.name(),
            given: given.to_owned(),
            target: action.target,
            token,
        }),
        Some(_) => Ok(Approved {
            command: action.command,
            target: target.clone(),
            dir: dir.to_path_buf(),
        }),
    }
}

/// Ask the approved driver to terminate, as `DriverTool terminate` does.
///
/// A terminate command goes on its to-driver ring buffer, which maps `cnc.dat`
/// read-write. The driver's termination validator then allows or ignores
/// it. It takes the [`Logged`] approval of `driver terminate`, and reads the
/// driver's pid and start time again just before it writes: a driver that was
/// restarted since the confirmation gets nothing. (Aeron then maps the file
/// by path once more, so a restart in those microseconds is not excluded; it
/// would still need an allowing validator.)
///
/// Returns the log's [`Record`], for the attempt's result, and whether the
/// request was written.
pub fn request_termination(logged: Logged) -> (Record, Result<(), Refusal>) {
    request_unless(logged, || false)
}

/// [`request_termination`], which sends nothing if `stop` says so.
fn request_unless(logged: Logged, stop: impl Fn() -> bool) -> (Record, Result<(), Refusal>) {
    // An approval is for one action: another driver action's reaches nobody.
    let (record, approved) = logged.for_action(&TERMINATE);
    let sent = approved.and_then(|approved| send_termination(&approved, stop));
    (record, sent)
}

fn send_termination(approved: &Approved, stop: impl Fn() -> bool) -> Result<(), Refusal> {
    crate::safe::allow("driver terminate").map_err(Refusal::Driver)?;
    still_there(&approved.dir, &approved.target)?;
    let path = CString::new(approved.dir.as_os_str().as_encoded_bytes())
        .map_err(|_| Refusal::Driver("the path holds a NUL byte".into()))?;
    // The last thing before the write: a quit or a signal since the confirm
    // (the intent line is on disk by now) still sends nothing.
    if stop() {
        return Err(Refusal::Driver("cancelled before sending".into()));
    }
    match rusteron_client::AeronContext::request_driver_termination(&path, &[]) {
        Ok(n) if n > 0 => Ok(()),
        Ok(_) => Err(Refusal::Driver("no CnC file to send the request to".into())),
        Err(e) => Err(Refusal::Driver(crate::line(&e.to_string()))),
    }
}

/// Read the driver in `dir` again: it must still be `confirmed`.
fn still_there(dir: &Path, confirmed: &Target) -> Result<Pulse, Refusal> {
    let now = pulse(dir).map_err(|e| Refusal::Driver(e.to_string()))?;
    let found = Target::driver(&now);
    if found == *confirmed {
        Ok(now)
    } else {
        Err(Refusal::Changed {
            found: found.token(),
            confirmed: confirmed.token(),
        })
    }
}

/// One attempt at `driver terminate`.
#[derive(Clone, Copy, Debug)]
pub struct Terminate<'a> {
    /// The aeron directory.
    pub dir: &'a Path,
    /// Whether the tool was started with `--write`.
    pub write: bool,
    /// The confirm token given (`--confirm`, or typed in the terminal UI).
    pub confirm: Option<&'a str>,
    /// The driver as read for the preview: what the token names.
    pub previewed: Pulse,
    /// The action log; `None` when there is no path for it.
    pub log: Option<&'a Path>,
    /// How long to wait for the driver to stop.
    pub wait: Duration,
}

/// How a write ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing was sent (exit status 2).
    Refused(Refusal),
    /// Confirmed done (exit status 0).
    Done(String),
    /// Sent and not confirmed: partial or unknown (exit status 1).
    Unconfirmed(String),
}

/// A write's outcome and its log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// How it ended.
    pub outcome: Outcome,
    /// The log that holds the attempt; `None` when it was refused before the
    /// intent line, so nothing was written to it.
    pub log: Option<PathBuf>,
    /// Why the result line could not be written, if it could not.
    pub log_failure: Option<String>,
}

/// What an action would do, as read just now: printed or drawn before any
/// confirmation (spec section 4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The dry run's heading.
    pub label: &'static str,
    /// The preview, one line each, safe to print.
    pub lines: Vec<String>,
    /// The token that confirms it.
    pub token: String,
}

/// The preview of `driver terminate` on the driver `previewed`, read from
/// `dir`. `log` is the `--action-log` to repeat on its command line.
#[must_use]
pub fn terminate_plan(dir: &Path, previewed: &Pulse, now_ms: i64, log: Option<&Path>) -> Plan {
    let action = TERMINATE;
    let token = Target::driver(previewed).token();
    let shown = clean(&dir.display().to_string());
    let age_ms = previewed.heartbeat_age_ms(now_ms);
    let stale = if running(previewed, age_ms) {
        ""
    } else {
        " (not running: nothing would be sent)"
    };
    let log = log.map_or_else(String::new, |p| {
        format!(" --action-log {}", word(&clean(&p.display().to_string())))
    });
    // What matters most comes first: a short screen cuts the end.
    let lines = vec![
        format!("action: {} (Aeron: {})", action.name(), action.aeron_tool),
        format!(
            "target: driver pid {}, started {} ms since the epoch, in {shown}",
            previewed.pid, previewed.start_ms
        ),
        "changes: the driver is asked to stop; its termination validator decides (Aeron's default denies)".to_owned(),
        format!("deletes: {}", action.deletes),
        "reversible: no (start the driver again)".to_owned(),
        format!("heartbeat: {age_ms} ms old{stale}"),
        "creates: nothing".to_owned(),
        format!("frees: {}", action.frees),
        format!("grows: {}", action.grows),
        format!("confirm token: {token}"),
        format!(
            "command line: ergo-aeron driver terminate --aeron-dir {}{log} --write --confirm {token}",
            word(&shown)
        ),
    ];
    Plan {
        label: "DRY RUN (prediction; the driver decides)",
        lines,
        token,
    }
}

/// `text` as one shell word.
fn word(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-=:@".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// Whether the driver read as `p`, its heartbeat `age_ms` old, is running.
const fn running(p: &Pulse, age_ms: i64) -> bool {
    p.heartbeat_ms >= 0 && age_ms <= p.liveness_ms()
}

/// `driver terminate`, whole, for every front end: gate, re-read, intent
/// line, request, wait for the driver to stop, result line.
///
/// `stop` (an interrupt, or the screen closing) cancels a request not yet
/// written, and ends the wait early for one that is; `sent` is called once
/// the request is written.
#[must_use]
pub fn terminate(t: &Terminate<'_>, stop: impl Fn() -> bool, sent: impl FnOnce()) -> Report {
    // Before the intent line: a refused write leaves no trace of an attempt.
    if let Err(why) = crate::safe::allow("driver terminate") {
        return Report {
            outcome: Outcome::Refused(Refusal::Driver(why)),
            log: None,
            log_failure: None,
        };
    }
    let logged = match approve(t) {
        Ok(logged) => logged,
        Err(why) => {
            return Report {
                outcome: Outcome::Refused(why),
                log: None,
                log_failure: None,
            };
        }
    };
    let (record, request) = request_unless(logged, &stop);
    let log = record.path().to_path_buf();
    let outcome = if let Err(why) = request {
        Outcome::Refused(why)
    } else {
        sent();
        wait_for_stop(t, stop)
    };
    let (result, detail) = match &outcome {
        Outcome::Refused(why) => ("refused", why.to_string()),
        Outcome::Done(text) => ("done", text.clone()),
        Outcome::Unconfirmed(text) => ("unconfirmed", text.clone()),
    };
    let log_failure = record.result(result, &detail).err().map(|e| e.to_string());
    Report {
        outcome,
        log: Some(log),
        log_failure,
    }
}

/// Everything before the write: the gate on what was previewed, a fresh read
/// that must find the same running driver, then the intent line.
fn approve(t: &Terminate<'_>) -> Result<Logged, Refusal> {
    let approved = gate(
        &TERMINATE,
        t.write,
        t.confirm,
        &Target::driver(&t.previewed),
        t.dir,
    )?;
    let now = still_there(t.dir, approved.target())?;
    // A driver that has not beaten within its liveness timeout is not
    // running: there is nobody to ask, and nothing is sent to a dead ring.
    let age_ms = now.heartbeat_age_ms(now_ms());
    if !running(&now, age_ms) {
        return Err(Refusal::NotRunning {
            pid: now.pid,
            age_ms,
            liveness_ms: now.liveness_ms(),
        });
    }
    action_log::intent(t.log.ok_or(Refusal::NoLog)?, approved)
}

/// The request is in the driver's ring: wait for it to stop.
fn wait_for_stop(t: &Terminate<'_>, stop: impl Fn() -> bool) -> Outcome {
    let pid = t.previewed.pid;
    let started = Instant::now();
    loop {
        let state = liveness(t.dir, &t.previewed);
        if state == Liveness::Stopped {
            return Outcome::Done(format!("driver pid {pid} has stopped"));
        }
        if started.elapsed() >= t.wait {
            return Outcome::Unconfirmed(not_stopped(pid, t.wait.as_millis(), state));
        }
        if stop() {
            // Never leave it looking as if nothing was sent.
            return Outcome::Unconfirmed(format!(
                "interrupted while waiting: termination was requested of driver pid {pid} and is not confirmed; it may still stop, so check with `ergo-aeron driver` before starting another driver in the same directory"
            ));
        }
        crate::embedded::nap(Duration::from_millis(20));
    }
}

/// The line for a driver that did not stop within the wait: only a stopped
/// driver is done, so each other state says what it is.
fn not_stopped(pid: i64, wait_ms: u128, state: Liveness) -> String {
    match state {
        Liveness::NotResponding { age_ms } => format!(
            "driver pid {pid} is not responding after {wait_ms} ms: its heartbeat is {age_ms} ms old, but its files are still there, so it may be paused, not stopped; check before starting another driver in the same directory"
        ),
        Liveness::Unknown => format!(
            "cannot tell whether driver pid {pid} stopped after {wait_ms} ms: its CnC file is there but cannot be read"
        ),
        Liveness::Running | Liveness::Stopped => format!(
            "driver pid {pid} is still running after {wait_ms} ms: its termination validator may deny the request (Aeron's default; start the driver with AERON_DRIVER_TERMINATION_VALIDATOR=allow to allow it)"
        ),
    }
}

/// What a look at the aeron directory says about the driver that was asked
/// to stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liveness {
    /// It stopped: its `CnC` file is gone, its heartbeat was cleared (a clean
    /// close), or another driver started there. The only outcome that counts
    /// as stopped.
    Stopped,
    /// Its heartbeat is fresh: it runs.
    Running,
    /// Its heartbeat is older than its liveness timeout but nothing says it
    /// stopped: it may be paused (a frozen cgroup, a VM pause, a debugger).
    NotResponding {
        /// Milliseconds since the heartbeat.
        age_ms: i64,
    },
    /// The `CnC` file is there but could not be read.
    Unknown,
}

/// Judge the driver `before` was read as, from a read of its header `after`
/// (`None` when it failed) at `now_ms`, and whether its `cnc.dat` is
/// `files_gone`. Pure, so every branch is tested.
#[must_use]
pub const fn classify(
    before: &Pulse,
    after: Option<&Pulse>,
    now_ms: i64,
    files_gone: bool,
) -> Liveness {
    let Some(after) = after else {
        return if files_gone {
            Liveness::Stopped
        } else {
            Liveness::Unknown
        };
    };
    if after.heartbeat_ms < 0 || after.start_ms != before.start_ms || after.pid != before.pid {
        return Liveness::Stopped;
    }
    let age_ms = after.heartbeat_age_ms(now_ms);
    if age_ms > after.liveness_ms() {
        Liveness::NotResponding { age_ms }
    } else {
        Liveness::Running
    }
}

/// Look at the driver in `dir` now: [`classify`] on a read of its header.
#[must_use]
pub fn liveness(dir: &Path, before: &Pulse) -> Liveness {
    // A permission error is not "gone": it stays Unknown.
    let files_gone = matches!(dir.join("cnc.dat").try_exists(), Ok(false));
    classify(before, pulse(dir).ok().as_ref(), now_ms(), files_gone)
}
