//! `ergo-aeron-tools`: Aeron media driver views read from the driver's `CnC`
//! file, with no Aeron client and no subscription, so the driver and its
//! publishers cannot notice the viewer (attached mode, spec 8.7).
//!
//! This library is the front-end-free core (spec 5.1): plain-data
//! [`Snapshot`]s, the [`Monitor`] view state changed only by
//! [`Monitor::apply`], the key table, the health line, and every tab as a
//! text table or JSON, the log inspector ([`log`]), the gated write
//! actions ([`actions`]), embedded mode's own driver and guarded receiver
//! ([`embedded`], the one exception to "no client") and the history of
//! what was used ([`history`]). The `ergo-aeron` binary adds a command line (`cli`
//! feature) and a terminal UI (`tui` feature); neither holds behaviour.
//!
//! ```no_run
//! use ergo_aeron_tools::{Monitor, Built, Tab, read, default_dir};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let dir = default_dir()?;
//! let mut monitor = Monitor::new(Built::linked());
//! monitor.update(read(dir.as_ref(), 0)?);
//! print!("{}", monitor.screen().table.render());
//! # Ok(())
//! # }
//! ```

pub mod actions;
#[cfg(feature = "cli")]
pub mod cli;
pub mod embedded;
pub mod fuzzy;
pub(crate) mod guard;
pub mod health;
pub mod history;
pub mod keys;
pub mod log;
pub mod messages;
pub mod monitor;
pub mod snapshot;
pub mod streams;
pub mod tables;
pub mod tap;
#[cfg(feature = "tui")]
pub mod tui;

pub use actions::{ACTIONS, Access, ActionInfo, Approved, Refusal, gate, require_write};
pub use health::{Built, Health, Verdict, judge, version_guard};
pub use keys::{Binding, KEYS, Key, KeyMap};
pub use monitor::{Action, Monitor, Preview, Screen};
pub use snapshot::{Counter, Driver, ErrorEntry, LossEntry, Snapshot, default_dir, now_ms, read};
pub use streams::{Stream, streams};
pub use tables::{Source, TABS, Tab, TabInfo, Table, json, snapshot_json, table};

/// Why a driver could not be read.
///
/// Printed on one line with every control character made visible: the
/// directory comes from the command line or the environment, and Aeron's
/// text spans lines.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// No readable `CnC` file in the directory, or an incompatible one.
    #[error("cannot read the Aeron driver at {}: {}", tables::clean(.dir), line(.reason))]
    Open {
        /// The aeron directory.
        dir: String,
        /// Aeron's reason.
        reason: String,
    },
    /// Aeron itself failed (building its default context).
    #[error("aeron: {}", line(.0))]
    Aeron(String),
}

/// Aeron's multi-line error text on one line, joined with spaces, with
/// every control character made visible ([`tables::clean`]).
pub(crate) fn line(text: &str) -> String {
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    tables::clean(&joined)
}
