//! The action log: an intent line before every approved write, its result
//! after it, in one append-only file readable by its owner only.
//!
//! [`intent`] is the only way to a [`Logged`], and every function that writes
//! to a driver or an archive takes one, so nothing is written that is not
//! first on disk here. A line is one JSON object: the action, its target
//! token and the directory, never a credential or a payload. `--no-history`
//! does not touch it.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::OFlags;
use rustix::process::geteuid;
use serde::Serialize;

use crate::actions::{ActionInfo, Approved, Refusal};
use crate::history;
use crate::snapshot::now_ms;
use crate::tables::clean;

/// How every line starts: what tells an action log from other data.
const HEAD: &[u8; 9] = b"{\"at_ms\":";

/// One line of the log; `at_ms` stays first ([`HEAD`]).
#[derive(Serialize)]
struct Line<'a> {
    at_ms: i64,
    attempt: &'a str,
    phase: &'a str,
    action: &'a str,
    target: &'a str,
    dir: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a str>,
}

/// An approved write whose intent line is on disk: what a function that
/// writes takes, and uses up.
///
/// ```compile_fail
/// // No other code can make one, so none can write without a log line.
/// fn forge(
///     approved: ergo_aeron_tools::actions::Approved,
///     record: ergo_aeron_tools::action_log::Record,
/// ) -> ergo_aeron_tools::action_log::Logged {
///     ergo_aeron_tools::action_log::Logged { approved, record }
/// }
/// ```
#[derive(Debug)]
pub struct Logged {
    approved: Approved,
    record: Record,
}

impl Logged {
    /// Use up the approval for `expected`: it is given only to the action it
    /// was made for. The [`Record`] comes back either way, for the result.
    pub(crate) fn for_action(self, expected: &ActionInfo) -> (Record, Result<Approved, Refusal>) {
        let Self { approved, record } = self;
        let approved = if approved.command() == expected.command
            && expected.tokens.contains(&approved.target().kind())
        {
            Ok(approved)
        } else {
            Err(Refusal::WrongTarget {
                action: expected.name(),
            })
        };
        (record, approved)
    }
}

/// The open log, waiting for the result of the attempt whose intent it holds.
#[derive(Debug)]
pub struct Record {
    file: File,
    path: PathBuf,
    attempt: String,
    action: String,
    target: String,
    dir: String,
}

impl Record {
    /// The log's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append the attempt's result.
    ///
    /// # Errors
    ///
    /// The line could not be written or synced.
    pub fn result(mut self, outcome: &str, detail: &str) -> io::Result<()> {
        self.append("result", Some(outcome), Some(&clean(detail)))
    }

    /// One line in one write, so two runs' lines do not interleave, then to
    /// disk.
    fn append(
        &mut self,
        phase: &str,
        outcome: Option<&str>,
        detail: Option<&str>,
    ) -> io::Result<()> {
        let mut line = serde_json::to_vec(&Line {
            at_ms: now_ms(),
            attempt: &self.attempt,
            phase,
            action: &self.action,
            target: &self.target,
            dir: &self.dir,
            outcome,
            detail,
        })
        .map_err(io::Error::other)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.sync_data()
    }
}

/// The default log: `actions.log` beside the history file
/// (`$XDG_STATE_HOME/ergo-aeron/`, else `~/.local/state/ergo-aeron/`).
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    history::default_path().map(|p| p.with_file_name("actions.log"))
}

/// Write the intent line of `approved`, naming the directory it was approved
/// for, to the log at `path`, and sync it.
///
/// # Errors
///
/// [`Refusal::Log`] when the line cannot be written: the action is refused.
pub fn intent(path: &Path, approved: Approved) -> Result<Logged, Refusal> {
    let refused = |e: io::Error| Refusal::Log {
        path: clean(&path.display().to_string()),
        reason: crate::line(&e.to_string()),
    };
    let mut record = Record {
        file: open(path).map_err(refused)?,
        path: path.to_path_buf(),
        attempt: format!("{}-{}", now_ms(), std::process::id()),
        action: approved.command().join(" "),
        target: approved.target().token(),
        dir: clean(&approved.dir().display().to_string()),
    };
    record.append("intent", None, None).map_err(refused)?;
    Ok(Logged { approved, record })
}

/// Whether a log of this owner and mode is this user's alone: another user
/// who can write it can forge what happened, one who can read it learns it.
fn private_to(owner: u32, mode: u32, euid: u32) -> io::Result<()> {
    if owner != euid {
        Err(io::Error::other("it belongs to another user"))
    } else if mode & 0o077 != 0 {
        Err(io::Error::other(
            "its group or others have access to it (chmod 600 makes it private)",
        ))
    } else {
        Ok(())
    }
}

/// Open the log to append to, making it (owner only) if it is not there.
///
/// Never through a link, and never anything but a regular file that is this
/// user's alone ([`private_to`]) and is empty or already an action log: a
/// mistyped `--action-log` must not append to someone's data. A new log's
/// directory is synced too, so its name is on disk before the write.
fn open(path: &Path) -> io::Result<File> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        history::create_dir(parent)?;
    }
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(flags.bits().cast_signed())
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    private_to(meta.uid(), meta.mode(), geteuid().as_raw())?;
    // Empty: just made here, or by a run that did not get this far.
    if meta.len() == 0 {
        File::open(parent.unwrap_or_else(|| Path::new(".")))?.sync_all()?;
    } else {
        let mut head = [0; HEAD.len()];
        if file.read_exact_at(&mut head, 0).is_err() || &head != HEAD {
            return Err(io::Error::other(
                "it holds something that is not an action log",
            ));
        }
        // A line cut short (a full disk, a crash) must not swallow the next.
        let mut last = [0];
        file.read_exact_at(&mut last, meta.len() - 1)?;
        if last != *b"\n" {
            file.write_all(b"\n")?;
        }
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{TERMINATE, Target, TokenKind, gate};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_approval_is_handed_out_only_for_its_own_action() -> TestResult {
        let scratch = std::env::temp_dir().join(format!(
            "ergo-aeron-tools-for-action-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let target = Target::Driver {
            pid: 1,
            start_ms: 2,
        };
        let logged = || -> Result<Logged, Refusal> {
            let token = target.token();
            let approved = gate(&TERMINATE, true, Some(&token), &target, &scratch)?;
            intent(&scratch.join("actions.log"), approved)
        };
        let purge = ActionInfo {
            command: &["recording", "purge"],
            tokens: &[TokenKind::Recording],
            ..TERMINATE
        };
        let reboot = ActionInfo {
            command: &["driver", "reboot"],
            ..TERMINATE
        };
        // Same words, another kind of target.
        let retargeted = ActionInfo {
            tokens: &[TokenKind::Recording],
            ..TERMINATE
        };
        for other in [purge, reboot, retargeted] {
            let (_, got) = logged()?.for_action(&other);
            assert!(matches!(got, Err(Refusal::WrongTarget { .. })), "{got:?}");
        }
        let (_, got) = logged()?.for_action(&TERMINATE);
        assert_eq!(got?.command(), TERMINATE.command);
        std::fs::remove_dir_all(&scratch)?;
        Ok(())
    }

    #[test]
    fn only_a_log_private_to_its_owner_is_appended_to() {
        for mode in [0o100_600, 0o100_400, 0o100_700] {
            assert!(private_to(501, mode, 501).is_ok(), "{mode:o}");
        }
        for mode in [0o100_640, 0o100_604, 0o100_620, 0o100_602, 0o100_610] {
            assert!(private_to(501, mode, 501).is_err(), "{mode:o}");
        }
        // Another user's file, even one only that user can read; root too.
        assert!(private_to(502, 0o100_600, 501).is_err());
        assert!(private_to(501, 0o100_600, 0).is_err());
    }
}
