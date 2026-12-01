//! Write actions (spec 9.3, decision D11): one table, one gate.
//!
//! The table lists every action that changes something, and the gate reads
//! it. An action runs only when the tool was started with `--write` and
//! given `--confirm TOKEN`, the token naming the target instance
//! (`PID@START_MS` for a driver: its pid, which is 1 in every container, and
//! its start time from the `CnC` file); anything else is refused before any
//! file is opened for writing.
//!
//! The gate is not a convention: [`gate`] is the only way to get an
//! [`Approved`], and the function that writes takes one.

use std::ffi::CString;
use std::path::Path;

use serde::Serialize;

use crate::snapshot::{Pulse, now_ms, pulse};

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
    /// What `--confirm` must repeat.
    pub target: &'static str,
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

/// The action table: every action that writes. The gate and the book's
/// table both read it, so a new action cannot skip the gate (T15).
pub const ACTIONS: [ActionInfo; 1] = [ActionInfo {
    command: &["driver", "terminate"],
    aeron_tool: "DriverTool terminate",
    access: Access::Write,
    target: "driver PID@START_MS",
    about: "asks the driver to stop, through its CnC file; the driver's termination validator decides, and Aeron's default denies",
}];

/// Why an action was refused.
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
    #[error("{action}: refused without --confirm {target}; for this driver: --confirm {token}")]
    NoConfirm {
        /// The action.
        action: String,
        /// What the token names.
        target: &'static str,
        /// The token that confirms the instance found.
        token: String,
    },
    /// `--confirm` names another target (a bare pid, say: it is 1 in every
    /// container).
    #[error(
        "{action}: refused: --confirm {given:?} does not match the {target} found; to confirm this driver: --confirm {token}"
    )]
    Mismatch {
        /// The action.
        action: String,
        /// The token given.
        given: String,
        /// What it had to name.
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
}

/// The gate's yes: proof that `--write` and a matching `--confirm` were given.
///
/// Only [`gate`] makes one (its fields are private), it is used up by the
/// call that writes, and that call checks the driver instance again.
///
/// ```compile_fail
/// // No other code can make one, so none can write without the gate.
/// let _ = ergo_aeron_tools::actions::Approved { pid: 1, start_ms: 1 };
/// ```
#[derive(Debug)]
pub struct Approved {
    pid: i64,
    start_ms: i64,
}

impl Approved {
    /// The pid of the driver that was confirmed.
    #[must_use]
    pub const fn pid(&self) -> i64 {
        self.pid
    }

    /// The start time (ms since the epoch) of the driver that was confirmed.
    #[must_use]
    pub const fn start_ms(&self) -> i64 {
        self.start_ms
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

/// The gate: may the write `action` run on the driver `driver` (a read of
/// it), given `--write` (`write`) and `--confirm` (`confirm`)?
///
/// # Errors
///
/// The [`Refusal`]: not a write action; read-only; then a missing or
/// different confirm, which names the token that would confirm `driver`.
pub fn gate(
    action: &ActionInfo,
    write: bool,
    confirm: Option<&str>,
    driver: &Pulse,
) -> Result<Approved, Refusal> {
    if action.access != Access::Write {
        return Err(Refusal::NotAWrite {
            action: action.name(),
        });
    }
    require_write(action, write)?;
    let token = driver.confirm_token();
    match confirm {
        None => Err(Refusal::NoConfirm {
            action: action.name(),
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
            pid: driver.pid,
            start_ms: driver.start_ms,
        }),
    }
}

/// Ask the driver in `dir` to terminate, as `DriverTool terminate` does.
///
/// A terminate command goes on its to-driver ring buffer, which maps `cnc.dat`
/// read-write. The driver's termination validator then allows or ignores
/// it. It takes the [`Approved`] that [`gate`] gives, and reads the driver's
/// pid and start time again just before it writes: a driver that was
/// restarted since the confirmation gets nothing. (Aeron then maps the file
/// by path once more, so a restart in those microseconds is not excluded; it
/// would still need an allowing validator.)
///
/// # Errors
///
/// [`crate::Error::Open`] when there is no `CnC` file to write to, when the
/// driver there is no longer the one that was confirmed, or when Aeron
/// cannot write the command.
// By value on purpose: an approval is used up by the write it allows.
#[allow(clippy::needless_pass_by_value)]
pub fn request_termination(dir: &Path, approved: Approved) -> Result<(), crate::Error> {
    let open = |reason: String| crate::Error::Open {
        dir: dir.display().to_string(),
        reason,
    };
    // The approval is used up here.
    let Approved { pid, start_ms } = approved;
    let now = pulse(dir)?;
    if now.pid != pid || now.start_ms != start_ms {
        return Err(open(format!(
            "the driver there is no longer the one confirmed (found {}, confirmed {pid}@{start_ms}); nothing was sent",
            now.confirm_token(),
        )));
    }
    let path = CString::new(dir.as_os_str().as_encoded_bytes())
        .map_err(|_| open("the path holds a NUL byte".into()))?;
    match rusteron_client::AeronContext::request_driver_termination(&path, &[]) {
        Ok(n) if n > 0 => Ok(()),
        Ok(_) => Err(open("no CnC file to send the request to".into())),
        Err(e) => Err(open(e.to_string())),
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
