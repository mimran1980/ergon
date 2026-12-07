//! `ergo-aeron-tools`: Aeron media driver views read from the driver's `CnC`
//! file, with no Aeron client and no subscription, so the driver and its
//! publishers cannot notice the viewer (attached mode, spec 8.7).
//!
//! This library is the front-end-free core (spec 5.1): plain-data
//! [`Snapshot`]s, the [`Monitor`] view state changed only by
//! [`Monitor::apply`], the key table, the health line, and every tab as a
//! text table or JSON, the log inspector ([`log`]), the gated write
//! actions ([`actions`]) with their action log ([`action_log`]) and the
//! terminal UI's confirm flow ([`writer`]), embedded mode's own driver and guarded receiver
//! ([`embedded`], an exception to "no client"), the archive readers
//! ([`archive_dir`] reads files; [`archive`]'s read-only control session is
//! the other exception) and the history of what was used ([`history`]). The
//! [`interpret`] module says what the Messages tab's values mean. Also here:
//! the replay of an archive recording back to the tool (`archive::replay`,
//! with the `archive` feature), the Recordings tab's detection of an archive
//! from the driver's counters, what each counter means ([`counter_docs`]) and
//! links to ([`explain`], [`links`]). The
//! `ergo-aeron` binary adds a command line (`cli` feature) and a terminal UI
//! (`tui` feature); neither holds behaviour. The colour and icon roles both
//! draw with are the `style` module, which is presentation, not core, and
//! needs the `cli` feature.
//!
//! # Features
//!
//! | Feature | Default | Adds | Needs to build |
//! |---|---|---|---|
//! | `cli` | yes | the `ergo-aeron` binary's subcommands | |
//! | `tui` | yes | the terminal UI (turns on `cli`) | |
//! | `static` | yes | Aeron's C linked into the binary | `CMake`, a C compiler, libclang |
//! | `archive` | yes | the archive control reader (`recordings`, `recording`, `replay`, `--control`) | a JDK 17 or newer, and network the first time (Aeron's Gradle) |
//! | `http` | no | schemas from HTTPS URLs | the platform's TLS library (OpenSSL headers on Linux) |
//!
//! Without `static` the Aeron C is still built from source (`CMake`, a C
//! compiler, libclang) and the program needs `libaeron` on the loader path.
//! `java-tests` and `test-seams` are for this crate's own tests.
//! A library user who wants only the core sets `default-features = false` and
//! adds the features wanted.
//!
//! # Writing
//!
//! Everything reads, except [`actions::ACTIONS`]. A write needs `--write` and
//! `--confirm` naming the target instance, and [`actions::gate`] is the only
//! way to get the [`Approved`] the writing function takes.
//!
//! # Example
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

// The test seams read environment variables that change what the tool does
// (a stuck output lock, a panic, interrupted opens). A release build, which
// `--all-features` or `--all-targets` would give them through the crate's own
// dev-dependency, must never carry them. This also rules out
// `cargo test --release` for this crate: its tests run with debug assertions.
#[cfg(all(feature = "test-seams", not(debug_assertions)))]
compile_error!(
    "feature `test-seams` is for the crate's own tests and may not be in a release build. \
     `--all-targets`, `--example` and `cargo test --release` turn it on through the \
     crate's dev-dependencies: build the product with \
     `cargo build --release -p ergo-aeron-tools --bin ergo-aeron` (no examples, tests or \
     benches), and run the examples and the tests in the debug profile"
);

pub mod action_log;
pub mod actions;
pub mod archive;
#[cfg(feature = "cli")]
mod archive_cli;
pub mod archive_dir;
pub mod budget;
pub mod builtin;
#[cfg(feature = "cli")]
pub mod cli;
mod clients;
pub(crate) mod cnc;
pub mod counter_docs;
pub mod embedded;
pub mod explain;
pub mod filter;
pub(crate) mod guard;
pub mod health;
pub mod help;
pub mod history;
pub mod interpret;
pub mod keys;
pub mod links;
pub mod log;
pub mod messages;
pub mod monitor;
pub mod safe;
pub mod schema_env;
pub mod snapshot;
pub mod streams;
#[cfg(feature = "cli")]
pub mod style;
pub mod tables;
pub mod tap;
#[cfg(feature = "tui")]
pub mod tui;
#[cfg(feature = "tui")]
mod tui_writer;
pub mod writer;

pub use actions::{ACTIONS, Access, ActionInfo, Approved, Refusal, gate, require_write};
pub use health::{Built, Health, Verdict, judge, version_guard};
pub use keys::{Binding, Hint, KEYS, Key, KeyMap};
pub use monitor::{Action, Monitor, PickKind, Picker, Preview, Screen};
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
