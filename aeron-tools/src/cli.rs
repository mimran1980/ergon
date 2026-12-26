//! The command line (spec 8.5): one subcommand per tab, printing the core's
//! table or JSON. Formatting lives in the core; this only parses and prints.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use ergo_sbe_inspect::{Catalogue, CatalogueBuilder};
use serde::Serialize;
use serde_json::json;

use crate::actions::{Outcome, Refusal, TERMINATE, Terminate, require_write, terminate_plan};
use crate::embedded::Embedded;
use crate::health::{Built, Verdict, driver_liveness, judge_delta};
use crate::history::{Entry, History, Kind};
use crate::interpret::{self, Interpreter};
use crate::log::{DEFAULT_DUMP, Log, Options};
use crate::messages::{Decoded, Messages, Schemas};
use crate::snapshot::{Delta, Snapshot, default_dir, now_ms, pulse, read};
use crate::streams::ArchiveStreams;
use crate::style::{ColorWhen, IconChoice, Look, health_text, render_table, write_rows};
use crate::tables::{Output, TABS, Tab, clean, headers};
use crate::tap::{Start, Tap, TapError};

/// `ergo-aeron-tools`: Aeron driver counters, streams, errors and loss, read from
/// the driver's files with no Aeron client. With no subcommand on a
/// terminal it opens the terminal UI.
#[allow(clippy::struct_excessive_bools)] // independent switches from the command line
#[derive(Debug, Parser)]
#[command(name = "ergo-aeron-tools", version, about, long_about = None)]
pub struct Args {
    /// The driver's aeron directory (default: `AERON_DIR`, else Aeron's default).
    #[arg(long, global = true)]
    pub aeron_dir: Option<PathBuf>,
    /// Output format (default: table on a terminal, json in a pipe).
    #[arg(long, global = true, value_enum)]
    pub format: Option<Format>,
    /// Print again every this many seconds, with rates, until interrupted or, for the driver commands, until the driver is gone (exit 1) (not `health`).
    #[arg(long, global = true, value_name = "SECONDS")]
    pub watch: Option<f64>,
    /// An SBE schema for the Messages tab: a file, a directory of `*.xml`,
    /// or an HTTPS URL (with the `http` feature). Repeat for more. With none
    /// given through either schema flag, use `ERGON_SCHEMA_DIR` and its
    /// `aeron/` subdirectory.
    #[arg(long, global = true, value_name = "FILE|DIR|URL")]
    pub schema: Vec<String>,
    /// Scan a local directory for self-contained SBE schemas within startup limits.
    #[arg(long, global = true, value_name = "DIR")]
    pub schema_dir: Option<PathBuf>,
    /// Scan subdirectories of --schema-dir.
    #[arg(long, global = true)]
    pub recursive: bool,
    /// Match schema basenames with * and ? (default: *.xml).
    #[arg(long, global = true, value_name = "PATTERN")]
    pub glob: Option<String>,
    /// Recover safe schema duplicates and continue a --schema-dir scan past bad files.
    #[arg(long, global = true)]
    pub lenient: bool,
    /// Do not name Aeron Archive and Cluster messages with the built-in
    /// schemas. They are used only for their own schema ids, and a --schema
    /// file with the same id wins.
    #[arg(long, global = true)]
    pub no_builtin_schemas: bool,
    /// Show what the decoded values mean, beside the raw value: a timestamp
    /// as a date, a price as a decimal. A guess is marked with a `?`. The
    /// terminal UI shows them without it (`i` hides them).
    #[arg(long, global = true)]
    pub interpret: bool,
    /// A converters file: the rules that say what a value means (TOML). It
    /// asks for the interpretation too. The environment variable
    /// `ERGO_AERON_CONVERTERS` names one when this is not given.
    #[arg(long, global = true, value_name = "FILE")]
    pub converters: Option<PathBuf>,
    /// Terminal UI: milliseconds between reads.
    #[arg(long, default_value_t = 1000, value_name = "MS")]
    pub interval: u64,
    /// Terminal UI: start without capturing the mouse, so the terminal
    /// selects text (`M` turns capture on and off while running).
    #[arg(long)]
    pub no_mouse: bool,
    /// Terminal UI: open on this tab (a tab this run does not show is
    /// ignored).
    #[arg(
        long,
        value_name = "TAB",
        conflicts_with = "stream",
        value_parser = clap::builder::PossibleValuesParser::new(TABS.iter().map(|t| t.subcommand))
    )]
    pub tab: Option<String>,
    /// Terminal UI: open on this stream's messages. An ids-only tap prefers a local publication to an image of the same session.
    #[arg(long, value_name = "STREAM_ID", allow_negative_numbers = true)]
    pub stream: Option<i32>,
    /// Terminal UI: with --stream, this session of it.
    #[arg(
        long,
        value_name = "SESSION_ID",
        requires = "stream",
        allow_negative_numbers = true
    )]
    pub session: Option<i32>,
    /// Terminal UI, embedded mode: join --stream on this channel URI.
    #[arg(long, value_name = "URI", requires = "stream")]
    pub channel: Option<String>,
    /// Start a media driver of the tool's own, in a new directory removed on
    /// exit, to join streams named by --channel as a receiver (never
    /// started silently). Its stats tabs show that driver unless --aeron-dir
    /// names another.
    #[arg(long, global = true)]
    pub embedded: bool,
    /// Embedded mode: the new directory for its driver; must not exist
    /// (default: a fresh one beside Aeron's default directory).
    #[arg(long, global = true, value_name = "DIR", requires = "embedded")]
    pub embedded_dir: Option<PathBuf>,
    /// Read and write no history (directories, streams, channels and schema
    /// sources used before).
    #[arg(long, global = true)]
    pub no_history: bool,
    /// Colour and icons on tables and `health`, never on json (`auto`: a terminal, off with `NO_COLOR`, on with `CLICOLOR_FORCE`; `never` is plain)
    #[arg(long, global = true, value_enum, default_value_t = ColorWhen::Auto)]
    pub color: ColorWhen,
    /// Icon set (`auto`: `ERGO_AERON_ICONS`, else the locale, fonts and terminal; a Nerd Font installed is not one in use, so then pick `emoji`)
    #[arg(long, global = true, value_enum, default_value_t = IconChoice::Auto)]
    pub icons: IconChoice,
    /// The look the binary resolved from the flags, the environment and
    /// whether stdout is a terminal; `None` when [`Self::look`] is to use the
    /// flags alone.
    #[arg(skip)]
    pub look: Option<Look>,
    /// Allow write actions (`driver terminate`); each also needs --confirm
    /// (in the terminal UI, the token typed). Without it ergo-aeron-tools only reads.
    #[arg(long, global = true)]
    pub write: bool,
    /// Safe mode: refuse `driver terminate`, --write, --embedded, --control
    /// (so `recordings` and `recording`), `replay`, `k8s` snapshot exec and
    /// the terminal UI's `c`, whatever else is given; reads, `messages` and `recording-lag`
    /// included, stay on. It is also on with `ERGO_AERON_SAFE` (any value
    /// but empty or 0), with `ERGO_AERON_PROD=REASON`, and when the host name
    /// or `NODE_NAME` holds a part of `ERGO_AERON_PROD_PATTERNS` (comma
    /// separated, default `prod`, empty: no name matching). Nothing here
    /// turns it off. It prevents mistakes; it is not a security boundary.
    #[arg(long, global = true)]
    pub safe: bool,
    /// Where each write's intent and result are logged (default:
    /// `ergo-aeron/actions.log` under `XDG_STATE_HOME`, else
    /// `~/.local/state`). A write that cannot be logged is refused.
    #[arg(long, global = true, value_name = "PATH")]
    pub action_log: Option<PathBuf>,
    /// An Aeron Archive's directory, read as files and never written: the
    /// Archive dir tab and `archive-dir` (the archive may be running or stopped).
    #[arg(long, global = true, value_name = "DIR")]
    pub archive_dir: Option<PathBuf>,
    /// An Aeron Archive's control request channel: the Recordings tab,
    /// `recordings` and `recording`, through a client on the tool's own driver
    /// with --embedded, else on the attached driver. Read requests only.
    #[arg(long, global = true, value_name = "URI")]
    pub control: Option<String>,
    /// The stream id for an active Archive control connection.
    #[arg(long, global = true, value_name = "STREAM_ID", default_value_t = crate::archive::DEFAULT_CONTROL_STREAM)]
    pub control_stream: i32,
    /// Show, sort last or hide identified Archive streams in Streams and the Messages picker.
    /// A local Archive publisher needs a live `archive archiveId=N` heartbeat and an Archive
    /// counter with the same owner and Archive ID. Control requests need a matching pair and
    /// an identified Archive subscriber. A local request publisher must have a live
    /// `archive-client` heartbeat. Hide keeps application streams, unattributed remote response
    /// or event images, replays from application clients, ambiguous rows, warnings and stopped
    /// rows visible.
    #[arg(long, global = true, value_enum, value_name = "MODE", default_value_t)]
    pub archive_streams: crate::streams::ArchiveStreams,
    /// Passive Archive request pair, `STREAM_ID@CHANNEL`. Use an IPC URI or a UDP URI with a
    /// nonzero endpoint. Repeat for independent pairs. Explicit pairs replace `10@aeron:ipc`.
    #[arg(long, global = true, value_name = "PAIR")]
    pub archive_control: Vec<crate::streams::ArchiveControl>,
    /// The channel the archive's responses come back on (default:
    /// `aeron:ipc` for an IPC control channel, else
    /// `aeron:udp?endpoint=localhost:0`).
    #[arg(long, global = true, value_name = "URI")]
    pub control_response: Option<String>,
    /// What to print; none opens the terminal UI.
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Args {
    /// Validate relationships between schema flags after global values
    /// from both sides of the subcommand have been collected.
    ///
    /// # Errors
    ///
    /// The schema source flags conflict, or a directory modifier has no
    /// directory to scan.
    pub fn validate_schema_flags(&self) -> Result<(), clap::Error> {
        use clap::error::ErrorKind;
        if self.schema_dir.is_some() && !self.schema.is_empty() {
            return Err(clap::Error::raw(
                ErrorKind::ArgumentConflict,
                "--schema-dir cannot be combined with --schema",
            ));
        }
        if self.schema_dir.is_none() && (self.recursive || self.glob.is_some()) {
            return Err(clap::Error::raw(
                ErrorKind::MissingRequiredArgument,
                "--recursive and --glob require --schema-dir",
            ));
        }
        Ok(())
    }

    /// How output is dressed: the look the binary resolved, else what the
    /// flags alone say (`--color always` dresses it, anything else is plain),
    /// so a library caller never gets colour it did not ask for.
    #[must_use]
    pub fn look(&self) -> Look {
        self.look
            .unwrap_or_else(|| Look::forced(self.color, self.icons))
    }
}

/// Output formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Aligned columns.
    Table,
    /// One JSON object per line.
    Json,
    /// `messages`: one decoded message per line.
    Compact,
    /// `messages`: indented JSON or one SBE field per line.
    Pretty,
    /// `messages`: each message as a 4-byte little-endian length and its
    /// bytes, for `sbe-inspect` (never to a terminal).
    Raw,
}

/// The subcommands; each tab of [`crate::TABS`] has one.
#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(name = "k8s")]
    /// Take a read-only Kubernetes snapshot via opt-in exec and open it locally. Mode: PASSIVE.
    ///
    /// Live mode is deliberately absent because Kubernetes keeps ephemeral containers
    /// until the pod is deleted. Schemas for this command are local files or directories.
    K8s(crate::k8s::Options),
    /// Every counter: value, change per second (with --watch) and label (`AeronStat`).
    /// Mode: PASSIVE.
    Counters {
        /// Only counters of this type id (0: the driver's system counters).
        #[arg(long = "type", value_name = "TYPE_ID")]
        type_id: Option<i32>,
        /// Only stream counters of this stream id.
        #[arg(long, allow_negative_numbers = true)]
        stream: Option<i32>,
        /// Only stream counters whose channel contains this text.
        #[arg(long)]
        channel: Option<String>,
        /// Explain each counter: what it counts, what its value means,
        /// normal and worrying values, what to check next, its ids and what
        /// it links to (json: `description`, `meaning`, `normal`,
        /// `worrying`, `support`, `related` and more).
        #[arg(long)]
        explain: bool,
    },
    /// One row per stream: positions, backlog, slowest subscriber, headroom.
    /// Mode: PASSIVE.
    Streams,
    /// The driver's distinct errors (`ErrorStat`). Mode: PASSIVE.
    Errors,
    /// The driver's loss report (`LossStat`). Mode: PASSIVE.
    Loss,
    /// Pid, versions, buffer lengths and heartbeat age (`DriverTool`).
    /// Mode: PASSIVE; an action with --write changes the driver (see the
    /// action's help).
    Driver {
        /// An action on the driver (needs --write and --confirm).
        #[command(subcommand)]
        action: Option<DriverAction>,
    },
    /// A stream's log file as it lies: metadata, term tails and every frame
    /// header (`LogInspector`). Mode: PASSIVE.
    Log {
        /// The stream id (default: the only stream on the driver).
        #[arg(long, conflicts_with = "file", allow_negative_numbers = true)]
        stream: Option<i32>,
        /// The session id, when the stream has several.
        #[arg(long, conflicts_with = "file", allow_negative_numbers = true)]
        session: Option<i32>,
        /// A log file to read instead, with no driver (a copy, say).
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
        /// Payload bytes shown per frame, at most (default: 65536).
        #[arg(long, value_name = "BYTES")]
        dump: Option<usize>,
        /// Show every frame's whole payload, however long (a damaged or
        /// hostile log may claim a frame as long as its term).
        #[arg(long, conflicts_with = "dump")]
        dump_all: bool,
        /// Payload as text instead of hex.
        #[arg(long)]
        ascii: bool,
        /// Show up to 256 payload bytes per frame in hex and ASCII.
        #[arg(long, conflicts_with = "ascii")]
        raw: bool,
        /// Skip empty frame slots instead of ending each term at the first.
        #[arg(long)]
        scan_over_zeroes: bool,
    },
    /// One stream's messages, read from its log file with no subscription
    /// (the publisher cannot notice), decoded with --schema. Starts with what
    /// the driver still keeps. With --embedded --channel: joined as a guarded
    /// receiver through the tool's own driver instead. Mode: PASSIVE;
    /// EMBEDDED with --embedded --channel (it can slow a publisher).
    Messages {
        /// The stream id (default: the only stream on the driver).
        #[arg(long, allow_negative_numbers = true)]
        stream: Option<i32>,
        /// The session id, when the stream has several.
        #[arg(long, allow_negative_numbers = true)]
        session: Option<i32>,
        /// Embedded mode: join the stream on this channel URI as a receiver
        /// (needs --embedded, --stream and --follow; `fc=min` is refused).
        #[arg(
            long,
            value_name = "URI",
            requires = "stream",
            conflicts_with = "counts"
        )]
        channel: Option<String>,
        /// Keep reading new messages until interrupted, the stream closes or
        /// the driver is gone (exit 1).
        #[arg(long)]
        follow: bool,
        /// Print the count and average size per message type instead.
        #[arg(long, conflicts_with = "follow")]
        counts: bool,
        /// Show up to 256 bytes per message in hex and ASCII.
        #[arg(long, conflicts_with = "counts")]
        raw: bool,
    },
    /// The recordings an archive lists on its control session (needs
    /// --control): positions, start and stop, stream, session, channel.
    /// Mode: CLIENT (an Aeron client on the live driver and archive; read
    /// requests only).
    Recordings {
        /// Only recordings whose original channel contains this text (needs --stream).
        #[arg(long, requires = "stream")]
        channel: Option<String>,
        /// Only recordings of this stream (needs --channel; `aeron:` matches every channel).
        #[arg(long, requires = "channel", allow_negative_numbers = true)]
        stream: Option<i32>,
        /// The first recording id listed.
        #[arg(long, default_value_t = 0)]
        from: i64,
        /// The most recordings listed (at most 10000 per request).
        #[arg(long, default_value_t = 1000)]
        count: i32,
    },
    /// One recording's descriptor and its four positions (needs --control).
    /// Mode: CLIENT.
    Recording {
        /// The recording id.
        id: i64,
    },
    /// Each active recording's lag behind its stream (C4), from the
    /// archive's driver's counters only: no archive session, no client.
    /// Mode: PASSIVE.
    RecordingLag,
    /// One recording's messages, replayed to this tool through the control
    /// session (needs --control) and decoded with --schema: what it holds
    /// now, or with --follow also what is recorded next. The archive sends it
    /// on the control response channel; nothing it holds changes.
    /// Mode: CLIENT (the replay is a stream the archive publishes to this tool).
    Replay {
        /// The recording id.
        id: i64,
        /// Start at this position, which must be where a frame starts
        /// (default: the recording's start).
        #[arg(long, value_name = "POSITION")]
        from: Option<i64>,
        /// Replay at most this many bytes of the recording.
        #[arg(long, value_name = "BYTES", conflicts_with = "follow")]
        length: Option<i64>,
        /// Keep printing as the recording grows, until it stops or an
        /// interrupt.
        #[arg(long)]
        follow: bool,
    },
    /// An archive directory read as files, never written (needs
    /// --archive-dir): `ArchiveTool`'s read commands. With no action, the
    /// catalogue header, the mark file and every entry. Mode: PASSIVE.
    ArchiveDir {
        /// What to read.
        #[command(subcommand)]
        action: Option<ArchiveDirAction>,
    },
    /// The directories, streams, channels and schema sources used before,
    /// newest first; `history clear` forgets them. Mode: PASSIVE (the tool's
    /// own file, not Aeron's).
    History {
        /// What to do with the history.
        #[command(subcommand)]
        action: Option<HistoryAction>,
    },
    /// One verdict from two reads; exit status 1 when it is ALARM.
    /// Mode: PASSIVE.
    Health {
        /// Milliseconds between the two reads.
        #[arg(long, default_value_t = 1000, value_name = "MS")]
        between: u64,
    },
    /// Everything as one JSON document, for a support bundle. Mode: PASSIVE.
    Snapshot,
}

/// Actions on the driver: each is a row of [`crate::ACTIONS`] and passes
/// [`crate::gate`] first.
#[derive(Debug, Subcommand)]
pub enum DriverAction {
    /// Ask the driver to stop, as `DriverTool terminate` does; needs --write
    /// and --confirm `PID@START_MS`. The driver's termination validator decides
    /// (Aeron's default denies: `AERON_DRIVER_TERMINATION_VALIDATOR=allow`).
    ///
    /// The pid and start time are checked again just before the request is
    /// written, but Aeron then opens `cnc.dat` again by path to write it. In
    /// that gap a driver can exit and another starts in the same directory,
    /// and the new one gets the request. In a script: use the token of this
    /// run, keep the directory dedicated to one driver, and check afterwards
    /// with `ergo-aeron-tools driver` that it is the driver you meant that stopped.
    Terminate {
        /// The driver's pid and start time, `PID@START_MS`, from
        /// `ergo-aeron-tools driver --format json` (`.driver.pid`, `.driver.start_ms`).
        /// A bare pid is refused: it is 1 in every container.
        #[arg(long, value_name = "PID@START_MS")]
        confirm: Option<String>,
        /// Milliseconds to wait for the driver to stop.
        #[arg(long, default_value_t = 5000, value_name = "MS")]
        wait: u64,
        /// Print what would be done and the token that confirms it, then
        /// stop: nothing is sent or logged, whatever else is given.
        #[arg(long)]
        dry_run: bool,
    },
}

/// `archive-dir`'s reads, as `ArchiveTool` names them. Each opens the
/// directory's files read-only and writes nothing.
#[derive(Debug, Subcommand)]
pub enum ArchiveDirAction {
    /// The VALID entries, or entry ID in any state.
    Describe {
        /// One recording id.
        id: Option<i64>,
    },
    /// Every entry, with its state.
    DescribeAll,
    /// How many entries are VALID.
    CountEntries,
    /// The catalogue's capacity in bytes (its file length).
    Capacity,
    /// The archive's pid, from its mark file.
    Pid,
    /// The archive's error log, from its mark file (not the driver's:
    /// `ergo-aeron-tools errors --aeron-dir` reads that).
    Errors,
    /// Each entry, then the frames of each VALID recording from its segment
    /// files.
    Dump {
        /// Frames per recording, at most (default: all, as `ArchiveTool`).
        #[arg(long, value_name = "FRAMES")]
        limit: Option<u64>,
        /// Payload bytes shown per frame, at most (default: 65536).
        #[arg(long, value_name = "BYTES")]
        dump: Option<usize>,
    },
    /// `ArchiveTool verify`'s checks, reporting only: no entry is marked and
    /// no file truncated. Exit status 1 when one would be marked INVALID.
    Verify {
        /// One recording id.
        id: Option<i64>,
        /// Check every segment file, not only each recording's last (`-a`).
        #[arg(short = 'a', long)]
        all_segments: bool,
    },
    /// The segment files, with their length and the bytes allocated to them.
    Segments,
    /// Disk use (C5): free space on the archive's volume, bytes per
    /// recording and per stream, growth between two reads, time until full.
    Disk {
        /// Milliseconds between the two reads.
        #[arg(long, default_value_t = 1000, value_name = "MS")]
        between: u64,
    },
}

/// Actions on the history.
#[derive(Debug, Subcommand)]
pub enum HistoryAction {
    /// Forget everything remembered.
    Clear,
}

impl Command {
    /// The tab this subcommand prints, if it is a tab's.
    #[must_use]
    pub const fn tab(&self) -> Option<Tab> {
        match self {
            Self::Counters { .. } => Some(Tab::Counters),
            Self::Streams => Some(Tab::Streams),
            Self::Errors => Some(Tab::Errors),
            Self::Loss => Some(Tab::Loss),
            Self::Driver { action: None } => Some(Tab::Driver),
            Self::Messages { .. } => Some(Tab::Messages),
            Self::Recordings { .. } => Some(Tab::Recordings),
            Self::Replay { .. } => Some(Tab::Payload),
            Self::ArchiveDir { action: None } => Some(Tab::ArchiveDir),
            Self::Driver { action: Some(_) }
            | Self::Recording { .. }
            | Self::RecordingLag
            | Self::ArchiveDir { action: Some(_) }
            | Self::Log { .. }
            | Self::Health { .. }
            | Self::History { .. }
            | Self::K8s(_)
            | Self::Snapshot => None,
        }
    }
}

/// The subcommand names, in `--help` order.
#[must_use]
pub fn subcommands() -> Vec<String> {
    Args::command()
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .collect()
}

/// The aeron directory to read.
///
/// # Errors
///
/// [`crate::Error::Aeron`] if no directory was given and Aeron cannot work out its default.
pub fn dir(args: &Args) -> Result<PathBuf, crate::Error> {
    args.aeron_dir
        .clone()
        .map_or_else(|| default_dir().map(PathBuf::from), Ok)
}

/// The archive control session `--control` asks for, if it was given.
#[must_use]
pub fn control(args: &Args) -> Option<crate::archive::Control> {
    args.control.clone().map(|channel| crate::archive::Control {
        channel,
        stream_id: args.control_stream,
        response: args.control_response.clone(),
    })
}

/// The whole read, kept for `counters --explain`: a counter's owner and
/// siblings are found in it however the filters cut the list.
fn explained_read(command: &Command, read: &Snapshot) -> Option<Snapshot> {
    matches!(command, Command::Counters { explain: true, .. }).then(|| read.clone())
}

fn filter(command: &Command, mut s: Snapshot) -> Snapshot {
    if let Command::Counters {
        type_id,
        stream,
        channel,
        ..
    } = command
    {
        s.retain_counters(*type_id, *stream, channel.as_deref());
    }
    s
}

/// Print `message` on standard error as one `ergo-aeron-tools:` line.
///
/// Control characters are made visible so text from a file or the environment
/// cannot move the cursor.
pub fn report(message: impl std::fmt::Display) {
    let _ = writeln!(
        io::stderr(),
        "ergo-aeron-tools: {}",
        clean(&message.to_string())
    );
}

/// Say on standard error when the driver `s` was read from is gone: what is
/// printed is then what it left, not live, and the exit status is 1.
pub(crate) fn report_gone(s: &Snapshot) -> bool {
    driver_liveness(s).map_err(report).is_err()
}

/// Run `command` against the driver in the aeron directory, writing to `out`.
///
/// Returns 0 on success, 1 for a `health` ALARM or a passive read of a driver
/// with a cleared or expired heartbeat, and 2 when the driver
/// cannot be read or the arguments do not fit the command. Most commands
/// end quietly with 0 when the pipe closes, including `archive-dir verify`.
///
/// # Errors
///
/// Write errors.
pub fn run<W: Write>(
    args: &Args,
    command: &Command,
    out: &mut W,
    terminal: bool,
) -> io::Result<i32> {
    run_remembering(args, command, out, terminal, &mut History::off())
}

/// What `args` ask for that safe mode turns off, by the name the refusal
/// uses. The calls themselves refuse too ([`crate::safe::allow`]); this is
/// the early, clear answer.
#[must_use]
pub const fn off_in_safe_mode(args: &Args, command: Option<&Command>) -> Option<&'static str> {
    match command {
        Some(Command::Driver { action: Some(_) }) => Some("driver terminate"),
        Some(Command::Replay { .. }) => Some("replay"),
        Some(Command::K8s(_)) => Some("k8s snapshot exec"),
        Some(Command::Recordings { .. } | Command::Recording { .. }) => {
            Some("recordings (they need a client on the live archive)")
        }
        _ if args.write => Some("--write"),
        _ if args.embedded => Some("--embedded"),
        _ if args.control.is_some() => Some("--control"),
        _ => None,
    }
}

/// Engage safe mode when `--safe` asks for it, and say what in `args` it
/// turns off: the refusal to report, if there is one.
#[must_use]
pub fn safe_mode_refusal(args: &Args, command: Option<&Command>) -> Option<String> {
    if args.safe {
        crate::safe::engage(crate::safe::Safe::forced());
    }
    let safe = crate::safe::engaged()?;
    off_in_safe_mode(args, command).map(|what| safe.refusal(what))
}

/// Start the embedded driver `--embedded` asks for, telling the user where
/// it runs and that it may be a live receiver; `None` when it did not start
/// (the reason is reported on standard error).
#[must_use]
pub fn start_embedded(args: &Args) -> Option<Embedded> {
    let dir = if let Some(d) = &args.embedded_dir {
        d.clone()
    } else {
        let dir = crate::embedded::fresh_dir(None).map_err(report).ok()?;
        // Only where this tool names the directories itself.
        for left in dir.parent().map(crate::embedded::sweep).unwrap_or_default() {
            report(format_args!(
                "removed {}, left by an embedded driver whose process is gone",
                left.display()
            ));
        }
        dir
    };
    Embedded::start_notifying(&dir, || {
        report(format_args!(
            "EMBEDDED: embedded driver in {} (the tool's own, removed on exit): a stream joined with --channel has this tool as a receiver, which can slow a publisher that waits for it (one with no other receiver, or one set to fc=min)",
            dir.display()
        ));
    }).map_err(report).ok()
}

/// Why a read of the driver failed, and in attached mode how to get one: no
/// driver is ever started silently (spec 8.7).
fn hinted(args: &Args, e: crate::Error) -> crate::Error {
    match e {
        crate::Error::Open { dir, reason } if !args.embedded => crate::Error::Open {
            dir,
            reason: format!(
                "{reason} (attach to a live driver with --aeron-dir DIR, or join a stream through a driver of the tool's own with --embedded --channel URI --stream N)"
            ),
        },
        other => other,
    }
}

/// Whether `--aeron-dir` names a directory other than the tool's own
/// `--embedded` one, compared by what each resolves to (a link or a `..` does
/// not hide it). A path that cannot be resolved is compared as written.
fn names_another_driver(args: &Args) -> bool {
    let Some(dir) = &args.aeron_dir else {
        return false;
    };
    let Some(own) = &args.embedded_dir else {
        return true;
    };
    match (std::fs::canonicalize(dir), std::fs::canonicalize(own)) {
        (Ok(a), Ok(b)) => a != b,
        _ => dir != own,
    }
}

/// Whether `command` keeps no state: `driver terminate`, whatever it ends with.
///
/// It never prints in colour or icons, and has nothing to remember, so it
/// never reads or writes the history or the icon probe's cache, and never
/// starts an `--embedded` driver. A dry run or a refusal at the gate touches
/// nothing in the state directory; a real run that passes the gate still
/// writes its action log there, unless `--action-log` moves it.
#[must_use]
pub const fn keeps_no_state(command: Option<&Command>) -> bool {
    matches!(
        command,
        Some(
            Command::Driver {
                action: Some(DriverAction::Terminate { .. })
            } | Command::K8s(_)
        )
    )
}

fn library_refusal(args: &Args, command: &Command) -> Option<String> {
    if matches!(command, Command::K8s(_)) {
        return Some("Kubernetes snapshots use the ergo-aeron-tools binary".into());
    }
    safe_mode_refusal(args, Some(command)).or_else(|| {
        // Dropped, it would show another stream than the one asked for.
        args.stream.map(|_| {
            "--stream, --session and --channel go after the command (before it they are the terminal UI's)".into()
        })
    })
}

/// [`run`], remembering what was used in `history` (spec 8.8).
///
/// It remembers the aeron directory read, the stream or channel read by
/// `messages` and its schema sources, and runs `history` itself. With
/// `--embedded` the tool's own driver runs for the length of the command
/// (and its directory is removed after).
///
/// # Errors
///
/// Write errors, including a closed pipe for `archive-dir verify`.
pub fn run_remembering<W: Write>(
    args: &Args,
    command: &Command,
    out: &mut W,
    terminal: bool,
    history: &mut History,
) -> io::Result<i32> {
    if let Some(why) = library_refusal(args, command) {
        report(why);
        return Ok(2);
    }
    if let Command::History { action } = command {
        return show_history(args, action.as_ref(), out, terminal, history);
    }
    // `driver terminate` keeps nothing, the history file included.
    let mut no_history = History::off();
    let history = if keeps_no_state(Some(command)) {
        &mut no_history
    } else {
        history
    };
    // Files only: no driver, attached or embedded, is needed or started.
    if let Command::ArchiveDir { action } = command {
        let status = crate::archive_cli::archive_dir(args, action.as_ref(), out, terminal);
        if let (Some(dir), Ok(0 | 1)) = (&args.archive_dir, &status) {
            history.remember(Entry {
                kind: Kind::ArchiveDir,
                value: dir.display().to_string(),
                stream: None,
                schemas: Vec::new(),
                at_ms: now_ms(),
            });
            history.save();
        }
        return status;
    }
    let channel = match command {
        Command::Messages { channel, .. } => channel.as_deref(),
        _ => None,
    };
    // Refused before any driver starts.
    if args.embedded
        && matches!(
            command,
            Command::Recordings { .. } | Command::Recording { .. } | Command::Replay { .. }
        )
        && let Some(Err(why)) = control(args)
            .as_ref()
            .map(crate::archive::Control::check_embedded)
    {
        report(why);
        return Ok(2);
    }
    if let Some(uri) = channel {
        if !args.embedded {
            report("a channel is joined in embedded mode only: add --embedded");
            return Ok(2);
        }
        if let Err(why) = crate::embedded::viewer_channel(uri, None) {
            report(why);
            return Ok(2);
        }
    }
    // `driver terminate` never uses the tool's own driver, so none is started
    // for it (nor its directories swept), refused or not: it acts on the
    // driver in `--aeron-dir`, and is refused when there is none of another's.
    let terminating = keeps_no_state(Some(command));
    if terminating && args.embedded && !names_another_driver(args) {
        report(crate::writer::OWN_DRIVER);
        return Ok(2);
    }
    let embedded = if args.embedded && !terminating {
        let Some(e) = start_embedded(args) else {
            return Ok(2);
        };
        Some(e)
    } else {
        None
    };
    let dir = match (&args.aeron_dir, &embedded) {
        (None, Some(e)) => e.dir().to_path_buf(),
        _ => match dir(args) {
            Ok(d) => d,
            Err(e) => {
                report(e);
                return Ok(2);
            }
        },
    };
    let status = run_on(
        args,
        command,
        &dir,
        (out, terminal),
        history,
        embedded.as_ref(),
    );
    if embedded.is_none() && matches!(status, Ok(0 | 1)) {
        history.remember(Entry {
            kind: Kind::AeronDir,
            value: dir.display().to_string(),
            stream: None,
            schemas: Vec::new(),
            at_ms: now_ms(),
        });
    }
    history.save();
    // The embedded driver closes, and its directory goes, here.
    drop(embedded);
    status
}

/// Remember an archive's control channel and stream ([`Kind::Control`]); the
/// history leaves out a channel with any key that is not Aeron's.
fn remember_control(history: &mut History, channel: &str, stream: i32) {
    history.remember(Entry {
        kind: Kind::Control,
        value: channel.to_owned(),
        stream: Some(stream),
        schemas: Vec::new(),
        at_ms: now_ms(),
    });
}

/// `history`: the entries as a table or JSON lines, or `history clear`.
fn show_history<W: Write>(
    args: &Args,
    action: Option<&HistoryAction>,
    out: &mut W,
    terminal: bool,
    history: &mut History,
) -> io::Result<i32> {
    if args.no_history || !history.is_on() {
        report("history is off (--no-history, or no XDG_STATE_HOME or HOME to keep it in)");
        return Ok(2);
    }
    if matches!(action, Some(HistoryAction::Clear)) {
        history.clear();
        history.save();
        writeln!(out, "history cleared")?;
        return Ok(0);
    }
    let result = match args.format.unwrap_or(if terminal {
        Format::Table
    } else {
        Format::Json
    }) {
        Format::Json => history.json().iter().try_for_each(|v| writeln!(out, "{v}")),
        Format::Table => {
            out.write_all(render_table(&history.table(), None, &args.look()).as_bytes())
        }
        Format::Compact | Format::Pretty | Format::Raw => {
            report("history prints --format table or json");
            return Ok(2);
        }
    };
    match result.and_then(|()| out.flush()) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
        Err(e) => Err(e),
        Ok(()) => Ok(0),
    }
}

/// Every command but `history`, on the driver in `dir`.
fn run_on<W: Write>(
    args: &Args,
    command: &Command,
    dir: &std::path::Path,
    (out, terminal): (&mut W, bool),
    history: &mut History,
    embedded: Option<&Embedded>,
) -> io::Result<i32> {
    let dir = dir.to_path_buf();
    if let Command::Messages {
        stream,
        session,
        channel,
        follow,
        counts,
        raw,
    } = command
    {
        let query = Query {
            stream: *stream,
            session: *session,
            channel: channel.as_deref().zip(embedded.map(Embedded::dir)),
            follow: *follow,
            counts: *counts,
            raw: *raw,
        };
        return match messages(args, &query, &dir, (out, terminal), history) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
            other => other,
        };
    }
    let result = match command {
        Command::Log {
            stream,
            session,
            file,
            dump,
            dump_all,
            ascii,
            raw,
            scan_over_zeroes,
        } => {
            let options = Options {
                dump: if *dump_all {
                    usize::MAX
                } else {
                    dump.unwrap_or(DEFAULT_DUMP)
                },
                ascii: *ascii,
                scan_over_zeroes: *scan_over_zeroes,
            };
            let source = file
                .as_deref()
                .map_or(LogSource::Stream(*stream, *session), LogSource::File);
            log(args, &dir, source, (options, *raw), out, terminal)
        }
        Command::Driver {
            action:
                Some(DriverAction::Terminate {
                    confirm,
                    wait,
                    dry_run,
                }),
        } => terminate(args, &dir, (confirm.as_deref(), *dry_run, *wait), out),
        Command::Recordings { .. }
        | Command::Recording { .. }
        | Command::RecordingLag
        | Command::Replay { .. } => {
            // The session goes through the tool's own driver when there is one.
            let via = embedded.map_or(dir.as_path(), Embedded::dir);
            let status = crate::archive_cli::online(args, command, (&dir, via), out, terminal);
            if let (Some(channel), Ok(0)) = (&args.control, &status) {
                remember_control(history, channel, args.control_stream);
            }
            status
        }
        _ => {
            return run_with(args, command, out, terminal, || {
                read(&dir, now_ms()).map_err(|e| hinted(args, e))
            });
        }
    };
    match result {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
        other => other,
    }
}

/// Which log `log` reads.
#[derive(Clone, Copy)]
enum LogSource<'a> {
    /// A stream of the driver: stream id, session id.
    Stream(Option<i32>, Option<i32>),
    /// A log file named on the command line.
    File(&'a std::path::Path),
}

/// `log`: the metadata, then every frame of the three terms, as a table or
/// one JSON object per line.
fn log<W: Write>(
    args: &Args,
    dir: &std::path::Path,
    source: LogSource<'_>,
    (options, raw): (Options, bool),
    out: &mut W,
    terminal: bool,
) -> io::Result<i32> {
    let format = args.format.unwrap_or(if terminal {
        Format::Table
    } else {
        Format::Json
    });
    if !matches!(format, Format::Table | Format::Json) || args.watch.is_some() {
        report("log prints --format table or json, once (no --watch)");
        return Ok(2);
    }
    let mut gone = false;
    let opened = match source {
        LogSource::File(path) => Log::open(path).map_err(|e| e.to_string()),
        LogSource::Stream(stream, session) => read(dir, now_ms())
            .map_err(|e| e.to_string())
            .and_then(|s| {
                gone = report_gone(&s);
                let stream = pick(&s, stream)?;
                Log::of_stream(dir, &s, stream, session).map_err(|e| e.to_string())
            }),
    };
    let mut log = match opened {
        Ok(l) => l,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    if matches!(source, LogSource::Stream(..)) {
        log.limit_scan(crate::budget::LOG_SCAN);
    }
    let meta = log.metadata().clone();
    if format == Format::Json {
        writeln!(out, "{}", json!({ "metadata": meta }))?;
    } else {
        let table = crate::log::metadata_table(&meta);
        out.write_all(render_table(&table, None, &args.look()).as_bytes())?;
        writeln!(out)?;
    }
    // Each frame is printed as it is read, so memory stays flat however long
    // the log: the table's columns have fixed widths for that.
    if format == Format::Table {
        writeln!(out, "{}", crate::log::frames_header())?;
    }
    for index in 0..3 {
        for frame in log.frames_with_raw(index, options, raw) {
            let frame = match frame {
                Ok(f) => f,
                Err(e) => {
                    report(e);
                    return Ok(2);
                }
            };
            if format == Format::Json {
                serde_json::to_writer(&mut *out, &FrameLine { frame: &frame })
                    .map_err(io::Error::from)?;
                writeln!(out)?;
            } else {
                writeln!(out, "{}", crate::log::frame_row(&frame))?;
            }
        }
        if log.scan_cut() {
            report_partial(out, Some(format), &[&crate::budget::cut("log scan")])?;
            break;
        }
    }
    out.flush()?;
    Ok(i32::from(gone))
}

/// One line of `log --format json` after the metadata.
#[derive(Serialize)]
struct FrameLine<'a> {
    frame: &'a crate::log::Frame,
}

/// `driver terminate`, given (`--confirm`, `--dry-run`, `--wait`): the
/// preview, else [`crate::actions::terminate`]. 0 only when the driver
/// stopped (or for a dry run); 1 when the request was sent and it still runs,
/// does not answer or cannot be read; 2 when refused, with nothing sent.
fn terminate<W: Write>(
    args: &Args,
    dir: &std::path::Path,
    (confirm, dry_run, wait_ms): (Option<&str>, bool, u64),
    out: &mut W,
) -> io::Result<i32> {
    // Read-only is refused before the driver's files are even read.
    if !dry_run && let Err(refused) = require_write(&TERMINATE, args.write) {
        report(refused);
        return Ok(2);
    }
    let previewed = match pulse(dir) {
        Ok(p) => p,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    let plan = terminate_plan(dir, &previewed, now_ms(), args.action_log.as_deref());
    let preview = std::iter::once(plan.label).chain(plan.lines.iter().map(String::as_str));
    if dry_run {
        for line in preview {
            writeln!(out, "{line}")?;
        }
        return Ok(0);
    }
    let log = args
        .action_log
        .clone()
        .or_else(crate::action_log::default_path);
    let attempt = Terminate {
        dir,
        write: args.write,
        confirm,
        previewed,
        log: log.as_deref(),
        wait: Duration::from_millis(wait_ms),
    };
    // The status lines never decide the result: a reader that closed the
    // pipe must not turn a driver that still runs into exit 0.
    let done = crate::actions::terminate(&attempt, crate::embedded::interrupted, || {
        let _ = writeln!(
            out,
            "termination requested of driver pid {} in {}",
            previewed.pid,
            clean(&dir.display().to_string())
        )
        .and_then(|()| out.flush());
    });
    let status = match &done.outcome {
        Outcome::Done(text) => {
            let _ = writeln!(out, "{text}").and_then(|()| out.flush());
            0
        }
        Outcome::Unconfirmed(text) => {
            report(text);
            1
        }
        Outcome::Refused(why) => {
            report(why);
            // `--write` with no `--confirm` shows what would be confirmed.
            if matches!(why, Refusal::NoConfirm { .. }) {
                for line in preview {
                    let _ = writeln!(io::stderr(), "{line}");
                }
            }
            2
        }
    };
    if let Some(path) = &done.log {
        report(format_args!("action log: {}", path.display()));
    }
    if let Some(why) = &done.log_failure {
        report(format_args!(
            "the result could not be written to the action log: {why}"
        ));
    }
    Ok(status)
}

/// The schemas a run loads and where they came from.
#[derive(Clone, Debug, Default)]
pub struct SchemaSet {
    /// The schemas, or `None` when there are none.
    pub catalogue: Option<Arc<Catalogue>>,
    /// The sources they were loaded from: the `--schema` values, or the files
    /// found under `ERGON_SCHEMA_DIR`.
    pub sources: Vec<String>,
    /// What to tell the user: `schemas: DIR from ERGON_SCHEMA_DIR, N files`,
    /// or, when `ERGON_SCHEMA_DIR` could not be used, why. `None` when the
    /// schemas are the flags' or there are none.
    pub note: Option<String>,
}

/// The schemas `--schema` or `--schema-dir` names. With neither flag, use
/// `ERGON_SCHEMA_DIR` ([`crate::schema_env`]).
///
/// Files that a directory holds but that do not load are reported on
/// standard error. A directory `ERGON_SCHEMA_DIR` names that cannot be used,
/// or a file in it that does not load, is a warning on standard error and in
/// [`SchemaSet::note`], never an error: the run goes on with what loaded.
///
/// # Errors
///
/// Why an explicit schema source or directory scan failed.
pub fn schema_set(args: &Args) -> Result<SchemaSet, String> {
    args.validate_schema_flags().map_err(|e| e.to_string())?;
    if let Some(dir) = &args.schema_dir {
        return directory_schemas(args, dir).map_err(|e| e.to_string());
    }
    let found = crate::schema_env::resolve(
        &args.schema,
        std::env::var_os(crate::schema_env::ENV).as_deref(),
    );
    let mut warnings = found.warnings;
    let mut sources = found.sources;
    let catalogue = if args.schema.is_empty() {
        env_catalogue(&mut sources, &mut warnings, args.lenient)
    } else {
        catalogue_mode(&sources, args.lenient)?
    };
    let label = found
        .dir
        .as_deref()
        .map(|dir| crate::schema_env::label(dir, sources.len()));
    let note = match (&label, catalogue.is_some()) {
        (Some(label), true) => Some(label.clone()),
        _ => warnings.first().cloned(),
    };
    Ok(SchemaSet {
        catalogue,
        sources,
        note,
    })
}

fn directory_schemas(
    args: &Args,
    dir: &Path,
) -> Result<SchemaSet, ergo_sbe_inspect::CatalogueError> {
    let mut builder = Catalogue::builder().lenient(args.lenient);
    let mut sources = Vec::new();
    let scan =
        builder.add_directory(
            dir,
            args.recursive,
            args.glob.as_deref(),
            |path, result| match result {
                Ok(()) => {
                    report(format_args!("loaded {}", path.display()));
                    sources.push(path.display().to_string());
                }
                Err(error) => report(format_args!("skipped {error}")),
            },
        );
    report_schema_warnings(&mut builder);
    scan?;
    let note = format!("schemas: {}, {} files", dir.display(), sources.len());
    Ok(SchemaSet {
        catalogue: Some(Arc::new(builder.build()?)),
        sources,
        note: Some(note),
    })
}

/// Load only bounded local schema files for a Kubernetes snapshot.
///
/// # Errors
///
/// An explicit schema is unreadable, invalid, or over the count or byte caps.
pub fn snapshot_schemas(args: &Args) -> Result<SchemaSet, String> {
    if args.schema_dir.is_some() || args.schema.is_empty() {
        return schema_set(args);
    }
    args.validate_schema_flags().map_err(|e| e.to_string())?;
    if args.schema.iter().any(|source| source.contains("://")) {
        return Err("k8s schemas must be local files or directories".into());
    }
    let builder = catalogue_builder(&args.schema, args.lenient)?;
    let loaded = builder
        .local_sources()
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    let catalogue = finish_catalogue(builder)?;
    Ok(SchemaSet {
        catalogue: Some(catalogue),
        sources: loaded,
        note: None,
    })
}

/// The schemas of the files `ERGON_SCHEMA_DIR` held, each read and parsed
/// once, as files and never as URLs. A file that does not load, or that would
/// take the text past [`crate::schema_env::MAX_TOTAL_BYTES`], is left out of
/// `sources`, with a warning in `warnings`; every warning is reported on
/// standard error. `None` when none loaded.
fn env_catalogue(
    sources: &mut Vec<String>,
    warnings: &mut Vec<String>,
    lenient: bool,
) -> Option<Arc<Catalogue>> {
    let mut builder = Catalogue::builder().lenient(lenient);
    let mut room = crate::schema_env::MAX_TOTAL_BYTES;
    sources.retain(|file| {
        let loaded = crate::schema_env::read(std::path::Path::new(file), room).and_then(|text| {
            builder
                .add_bounded_xml(file, &text)
                .map(|()| text.len())
                .map_err(|e| e.to_string())
        });
        match loaded {
            Ok(len) => {
                room = room.saturating_sub(u64::try_from(len).unwrap_or(u64::MAX));
                true
            }
            Err(why) => {
                warnings.push(format!("{file}: {why}; skipped"));
                false
            }
        }
    });
    for why in warnings.iter() {
        report(format_args!("warning: {why}"));
    }
    report_schema_warnings(&mut builder);
    builder.build().ok().map(Arc::new)
}

/// The schemas a command reads with: [`schema_set`], with where they came from
/// said on standard error when the directory `ERGON_SCHEMA_DIR` named them.
///
/// # Errors
///
/// Why a schema named by `--schema` did not load.
pub fn schemas(args: &Args) -> Result<Option<Arc<Catalogue>>, String> {
    let set = schema_set(args)?;
    if args.schema_dir.is_none()
        && args.schema.is_empty()
        && let Some(note) = set.note.as_deref().filter(|_| set.catalogue.is_some())
    {
        report(note);
    }
    Ok(set.catalogue)
}

/// The built-in Aeron schemas, loaded once; `None` with
/// `--no-builtin-schemas`.
///
/// # Errors
///
/// Why a carried schema did not load.
pub fn builtin(args: &Args) -> Result<Option<Arc<Catalogue>>, String> {
    if args.no_builtin_schemas {
        return Ok(None);
    }
    crate::builtin::catalogue()
        .map(|c| Some(Arc::new(c)))
        .map_err(|e| e.to_string())
}

/// The rules that say what the values mean: `None` when nothing asks for
/// them.
///
/// `--interpret` asks for the standard rules: what the schema says, what the
/// field's name says, and what the value alone says. `--converters FILE` (or
/// the environment variable `ERGO_AERON_CONVERTERS`, the fallback) names a
/// converters file, and asks for the interpretation too.
///
/// # Errors
///
/// Why the converters file could not be read: the error names the file, and
/// the line and the field of a rule that is not valid.
pub fn interpreter(args: &Args) -> Result<Option<Arc<Interpreter>>, interpret::toml::Error> {
    let file = args
        .converters
        .clone()
        .or_else(|| std::env::var_os(interpret::toml::ENV).map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty());
    match file {
        Some(path) => Ok(Some(Arc::new(interpret::toml::from_file(&path)?))),
        None if args.interpret => Ok(Some(Arc::new(Interpreter::standard()))),
        None => Ok(None),
    }
}

/// The schemas `sources` name (files, directories of `*.xml`, HTTPS URLs
/// with the `http` feature), or `None` when there are none. Files that a
/// directory holds but that do not load are reported on standard error.
///
/// # Errors
///
/// Why a schema did not load.
pub fn catalogue(sources: &[String]) -> Result<Option<Arc<Catalogue>>, String> {
    catalogue_mode(sources, false)
}

fn catalogue_mode(sources: &[String], lenient: bool) -> Result<Option<Arc<Catalogue>>, String> {
    if sources.is_empty() {
        return Ok(None);
    }
    finish_catalogue(catalogue_builder(sources, lenient)?).map(Some)
}

fn catalogue_builder(sources: &[String], lenient: bool) -> Result<CatalogueBuilder, String> {
    if sources.len() > crate::schema_env::MAX_FILES {
        return Err(format!(
            "at most {} schema sources are allowed",
            crate::schema_env::MAX_FILES
        ));
    }
    let mut builder = Catalogue::builder().lenient(lenient);
    for source in sources {
        builder = if source.contains("://") {
            url(builder, source)?
        } else {
            builder.bounded_path(source).map_err(|e| e.to_string())?
        };
        report_schema_warnings(&mut builder);
    }
    Ok(builder)
}

fn finish_catalogue(builder: CatalogueBuilder) -> Result<Arc<Catalogue>, String> {
    let catalogue = builder.build().map_err(|e| e.to_string())?;
    for skipped in catalogue.skipped() {
        report(format_args!(
            "skipped {}: {}",
            skipped.path.display(),
            skipped.reason
        ));
    }
    Ok(Arc::new(catalogue))
}

fn report_schema_warnings(builder: &mut CatalogueBuilder) {
    for warning in builder.take_warnings() {
        report(format_args!("warning: {warning}"));
    }
}

#[cfg(feature = "http")]
fn url(builder: CatalogueBuilder, url: &str) -> Result<CatalogueBuilder, String> {
    builder
        .url(url, &ergo_sbe_inspect::Fetch::default())
        .map_err(|e| e.to_string())
}

#[cfg(not(feature = "http"))]
fn url(_builder: CatalogueBuilder, url: &str) -> Result<CatalogueBuilder, String> {
    Err(format!(
        "{url}: this ergo-aeron-tools was built without the `http` feature, so schemas load from files only"
    ))
}

/// Polls, a millisecond apart, with no progress after which `messages`
/// without `--follow` stops: longer than the tap's wait on a zero frame.
const STALL_POLLS: u32 = 50;

/// How often an idle `messages --follow` looks at the driver's heartbeat.
const FOLLOW_PULSE: Duration = Duration::from_secs(1);

/// What `messages` was asked for.
struct Query<'a> {
    stream: Option<i32>,
    session: Option<i32>,
    /// Embedded mode: the channel as typed, and the tool's own driver.
    channel: Option<(&'a str, &'a std::path::Path)>,
    follow: bool,
    counts: bool,
    raw: bool,
}

/// What is said of `n` messages cut for being longer than the budget.
pub(crate) fn over_budget(n: u64) -> String {
    format!(
        "{n} message{} over {} MiB cut",
        if n == 1 { "" } else { "s" },
        crate::budget::MESSAGE >> 20
    )
}

/// What `messages` lost, said on standard error at most once a second.
struct Losses {
    /// Bytes skipped (see [`crate::tap::Batch::skipped`]) and fragmented
    /// messages cut.
    lost: (u64, u64),
    /// Messages cut for being longer than the budget (not for a skip).
    oversize: u64,
    /// Messages the reader thread's queue dropped (the output was slow).
    dropped: u64,
    told: Instant,
    /// Reading through the embedded receiver, which skips for another reason
    /// than a tap of a driver's log does.
    receiver: bool,
}

impl Default for Losses {
    fn default() -> Self {
        Self {
            lost: (0, 0),
            oversize: 0,
            dropped: 0,
            told: Instant::now(),
            receiver: false,
        }
    }
}

impl Losses {
    /// Count what `batch` lost and say so when it is time (always, for a
    /// run that does not follow); every leave of a viewer is said at once.
    fn take(&mut self, batch: &crate::tap::Batch, follow: bool) {
        self.lost.0 += batch.skipped;
        self.lost.1 += batch.broken.saturating_sub(batch.oversize);
        self.oversize += batch.oversize;
        self.dropped += batch.dropped;
        for why in &batch.left {
            report(why);
        }
        let due = self.told.elapsed() >= Duration::from_secs(1);
        if due {
            self.say_dropped();
        }
        if due || !follow {
            self.say_lost();
        }
    }

    /// Whether something counted has not been said yet.
    const fn pending(&self) -> bool {
        self.dropped > 0 || self.lost.0 > 0 || self.lost.1 > 0 || self.oversize > 0
    }

    fn say_dropped(&mut self) {
        if self.dropped > 0 {
            report(format_args!(
                "dropped {} messages: the output did not keep up (the receiver did)",
                self.dropped
            ));
            self.dropped = 0;
            self.told = Instant::now();
        }
    }

    fn say_lost(&mut self) {
        if self.oversize > 0 {
            report(over_budget(self.oversize));
            self.oversize = 0;
            self.told = Instant::now();
        }
        if self.lost != (0, 0) {
            let (what, why) = if self.receiver {
                ("lost", "its driver never received and filled with padding")
            } else {
                ("fell behind", "the driver had already cleaned")
            };
            report(format_args!(
                "{what}: skipped {} bytes {why} ({} fragmented messages cut)",
                self.lost.0, self.lost.1
            ));
            self.lost = (0, 0);
            self.told = Instant::now();
        }
    }
}

/// However the run ends (an interrupt, a closed stream or pipe, an error),
/// what was counted and not yet said is said.
impl Drop for Losses {
    fn drop(&mut self) {
        self.say_dropped();
        self.say_lost();
    }
}

/// Where `messages` reads from.
enum Reader {
    /// The attached driver's log file, passively.
    Tap(Box<Tap>),
    /// A receiver through the embedded driver, polled on a thread of its
    /// own into a bounded queue (spec 8.7): a stalled pipe stalls only this
    /// loop, never the subscription.
    Viewer(crate::tap::Feed),
}

impl Reader {
    /// Close the attached driver's files ([`Tap::release`]); the viewer's
    /// are the tool's own driver's.
    fn release(&mut self) {
        if let Self::Tap(tap) = self {
            tap.release();
        }
    }

    fn position(&self) -> i64 {
        match self {
            Self::Tap(t) => t.position(),
            Self::Viewer(_) => 0,
        }
    }

    /// Whether the attached driver in `dir` is gone, looked at every
    /// [`FOLLOW_PULSE`] since `pulsed` and said once: a killed driver leaves
    /// its files, so its stream never closes.
    fn driver_gone(&mut self, dir: &Path, pulsed: &mut Instant) -> bool {
        if matches!(self, Self::Viewer(_)) || pulsed.elapsed() < FOLLOW_PULSE {
            return false;
        }
        *pulsed = Instant::now();
        let Some(why) = pulse(dir).ok().and_then(|p| p.liveness(now_ms()).err()) else {
            return false;
        };
        self.release();
        report(why);
        true
    }

    /// Whether the attached driver in `dir` closed the stream by shutting down,
    /// said once. It frees the stream first and clears its heartbeat last, so this
    /// waits for that, or for the next heartbeat of a driver that lives on.
    fn closed_by_driver(&self, dir: &Path) -> bool {
        let Self::Tap(tap) = self else {
            return false;
        };
        let since = Instant::now();
        let mut first = None;
        let why = loop {
            let Ok(p) = pulse(dir) else {
                break "the driver's cnc.dat cannot be read any more: driver gone".to_owned();
            };
            if p.start_ms != tap.driver_start_ms() {
                break "another driver has started in its directory: driver gone".to_owned();
            }
            if let Err(why) = p.liveness(now_ms()) {
                break why.to_string();
            }
            if *first.get_or_insert(p.heartbeat_ms) != p.heartbeat_ms
                || since.elapsed() > 2 * FOLLOW_PULSE
            {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        report(why);
        true
    }

    fn poll(&mut self, max: usize) -> Result<crate::tap::Batch, TapError> {
        match self {
            Self::Tap(t) => t.poll(max),
            Self::Viewer(feed) => {
                let mut all = crate::tap::Batch::default();
                for got in feed.drain() {
                    let mut b = got?;
                    all.messages.append(&mut b.messages);
                    all.skipped += b.skipped;
                    all.broken += b.broken;
                    all.oversize += b.oversize;
                    all.dropped += b.dropped;
                    all.left.append(&mut b.left);
                }
                Ok(all)
            }
        }
    }
}

/// The stream to tap: the one asked for, else the driver's only one.
fn pick(s: &Snapshot, asked: Option<i32>) -> Result<i32, String> {
    if let Some(n) = asked {
        return Ok(n);
    }
    let mut ids: Vec<i32> = s
        .counters
        .iter()
        .filter(|c| {
            matches!(
                c.type_id,
                crate::tap::RECEIVER_POSITION | crate::tap::PUBLISHER_POSITION
            )
        })
        .filter_map(|c| c.stream.as_ref().map(|k| k.stream_id))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    match ids.as_slice() {
        [one] => Ok(*one),
        [] => Err("this driver has no stream to read".into()),
        many => Err(format!(
            "name a stream with --stream N; streams here: {}",
            many.iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// `messages`: read the stream's retained messages (and, with `--follow`,
/// new ones until interrupted) and print them, or their counts per type.
/// Open the reader `q` asks for, and remember it (with `schemas`) in
/// `history`; the reason, reported, when it cannot be opened. With it,
/// whether the attached driver is already gone.
fn open_reader(
    args: &Args,
    q: &Query<'_>,
    dir: &std::path::Path,
    history: &mut History,
    partial: &mut Vec<String>,
) -> Result<(Reader, bool), Option<TapError>> {
    let mut gone = false;
    let (reader, kind, value, stream) = if let Some((uri, own)) = q.channel {
        let Some(stream) = q.stream else {
            report("a channel needs --stream N");
            return Err(None);
        };
        if !q.follow {
            report("a receiver has nothing retained to print: add --follow");
            return Err(None);
        }
        // Refused channels were reported before the driver started; the
        // feed's own failures (client, subscription) arrive on its first poll.
        let feed = crate::tap::Feed::viewer(own, uri, stream, q.session);
        (Reader::Viewer(feed), Kind::Channel, uri.to_owned(), stream)
    } else {
        let mut s = read(dir, now_ms()).map_err(|e| {
            report(hinted(args, e));
            None
        })?;
        gone = report_gone(&s);
        partial.extend(
            s.notes
                .drain(..)
                .filter(|n| n.starts_with(crate::budget::PARTIAL)),
        );
        let stream = pick(&s, q.stream).map_err(|why| {
            report(why);
            None
        })?;
        let tap = Tap::open(dir, &s, stream, q.session, Start::Retained).map_err(Some)?;
        (
            Reader::Tap(Box::new(tap)),
            Kind::Stream,
            dir.display().to_string(),
            stream,
        )
    };
    // The variable hides the history's schemas only when its directory gave some.
    if args.schema_dir.is_none()
        && args.schema.is_empty()
        && crate::schema_env::resolve(&[], std::env::var_os(crate::schema_env::ENV).as_deref())
            .sources
            .is_empty()
    {
        let last = history.schemas_for(kind, &value, stream);
        let (gone, there): (Vec<&String>, Vec<&String>) =
            last.iter().partition(|s| crate::history::missing(s));
        if !there.is_empty() {
            let named: Vec<&str> = there.iter().map(|s| s.as_str()).collect();
            let flags: Vec<String> = named.iter().map(|s| format!("--schema {s}")).collect();
            report(format_args!(
                "schemas used with stream {stream} last time: {} (load them with {})",
                named.join(" "),
                flags.join(" ")
            ));
        }
        if !gone.is_empty() {
            let named: Vec<&str> = gone.iter().map(|s| s.as_str()).collect();
            report(format_args!(
                "schemas used with stream {stream} last time, now missing: {}",
                named.join(" ")
            ));
        }
    }
    for source in &args.schema {
        history.remember(Entry {
            kind: Kind::Schema,
            value: source.clone(),
            stream: None,
            schemas: Vec::new(),
            at_ms: now_ms(),
        });
    }
    history.remember(Entry {
        kind,
        value,
        stream: Some(stream),
        schemas: args.schema.clone(),
        at_ms: now_ms(),
    });
    Ok((reader, gone))
}

/// The rules that say what messages mean: a converters file or a schema that
/// cannot be read is an error, never a shrug.
fn message_rules(args: &Args) -> Result<Messages, String> {
    let interpreter = interpreter(args).map_err(|e| e.to_string())?;
    let mut held = Messages::new(schemas(args)?);
    held.set_builtin(builtin(args)?);
    held.set_interpreter(interpreter);
    Ok(held)
}

fn messages<W: Write>(
    args: &Args,
    q: &Query<'_>,
    dir: &std::path::Path,
    (out, terminal): (&mut W, bool),
    history: &mut History,
) -> io::Result<i32> {
    let format = args.format.unwrap_or(if terminal {
        Format::Table
    } else {
        Format::Json
    });
    if format == Format::Raw && terminal {
        report("--format raw writes binary: send it to a pipe or a file");
        return Ok(2);
    }
    if format == Format::Raw && q.raw {
        report("--raw displays hex and ASCII. Choose table, json, compact or pretty");
        return Ok(2);
    }
    if args.watch.is_some() {
        report("messages has --follow, not --watch");
        return Ok(2);
    }
    let mut held = match message_rules(args) {
        Ok(held) => held,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    let mut partial = Vec::new();
    let opened = open_reader(args, q, dir, history, &mut partial);
    let notes: Vec<_> = partial.iter().map(String::as_str).collect();
    report_partial(out, Some(format), &notes)?;
    let (mut reader, mut gone) = match opened {
        Ok(opened) => opened,
        Err(Some(error)) => return tap_error(out, format, &error),
        Err(None) => return Ok(2),
    };
    // Remembered now: a --follow run ends by interrupt or a closed pipe.
    history.save();
    let mut header = true;
    let mut pulsed = Instant::now();
    let mut losses = Losses {
        receiver: q.channel.is_some(),
        ..Losses::default()
    };
    // Without --follow: what the stream held when the run began, so up to
    // that head, or until the tap makes no progress for a while (a frame
    // still being written there).
    let end = match &mut reader {
        Reader::Tap(tap) => match tap.head() {
            Ok(h) => h,
            Err(e) => {
                tap.release();
                return tap_error(out, format, &e);
            }
        },
        Reader::Viewer(_) => i64::MAX,
    };
    let mut still = 0;
    while !crate::embedded::interrupted() {
        let before = reader.position();
        let batch = match reader.poll(1 << 20) {
            Ok(b) => b,
            // A report may block on a stalled standard error: the driver's
            // files are closed first.
            Err(TapError::Gone) => {
                reader.release();
                report("the stream has closed");
                gone = gone || reader.closed_by_driver(dir);
                break;
            }
            Err(e) => {
                reader.release();
                return tap_error(out, format, &e);
            }
        };
        let idle = batch.is_empty();
        still = if reader.position() == before {
            still + 1
        } else {
            0
        };
        // Nothing is held open across a write that may block.
        if !idle || losses.pending() {
            reader.release();
        }
        losses.take(&batch, q.follow);
        if q.counts {
            held.tally(batch);
        } else {
            let what = (held.schemas(), held.interpreter());
            print_batch(what, batch.messages, (format, q.raw), &mut header, out)?;
        }
        out.flush()?;
        if !q.follow && (reader.position() >= end || still >= STALL_POLLS) {
            break;
        }
        if idle {
            gone = gone || reader.driver_gone(dir, &mut pulsed);
            if gone && still >= STALL_POLLS {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    // The totals are written with nothing of the driver's held open.
    reader.release();
    if q.counts {
        print_counts(&held, format, args.look(), out)?;
    }
    Ok(i32::from(gone))
}

fn tap_error(out: &mut impl Write, format: Format, error: &TapError) -> io::Result<i32> {
    if matches!(error, TapError::PartialIpcScan) {
        report_partial(out, Some(format), &[&error.to_string()])?;
        out.flush()?;
    } else {
        report(error);
    }
    Ok(2)
}

fn report_partial(out: &mut impl Write, format: Option<Format>, notes: &[&str]) -> io::Result<()> {
    for note in notes {
        report(note);
    }
    if format == Some(Format::Json) && !notes.is_empty() {
        writeln!(out, "{}", json!({ "partial": true, "notes": notes }))?;
    }
    Ok(())
}

/// The per-type counts (C6): a table, or one JSON object per type.
fn print_counts<W: Write>(
    held: &Messages,
    format: Format,
    look: Look,
    out: &mut W,
) -> io::Result<()> {
    let t = held.types();
    if format == Format::Json {
        for row in &t.rows {
            let v: serde_json::Map<String, serde_json::Value> = t
                .columns
                .iter()
                .zip(&t.numeric)
                .zip(row)
                .map(|((c, &numeric), v)| {
                    let v = if numeric {
                        json!(v.parse::<u64>().ok())
                    } else {
                        json!(v)
                    };
                    ((*c).to_owned(), v)
                })
                .collect();
            writeln!(out, "{}", serde_json::Value::Object(v))?;
        }
    } else {
        out.write_all(render_table(&t, None, &look).as_bytes())?;
    }
    out.flush()
}

/// Decode and print `messages` a few at a time, so a batch is never all
/// decoded at once ([`crate::messages::decode_chunks`]).
pub(crate) fn print_batch<W: Write>(
    (schemas, interpreter): (Schemas<'_>, Option<&Interpreter>),
    messages: Vec<crate::tap::Captured>,
    (format, raw): (Format, bool),
    header: &mut bool,
    out: &mut W,
) -> io::Result<()> {
    let seen_ms = now_ms();
    let print = |decoded: Vec<Decoded>| print_messages(schemas, &decoded, format, header, out);
    if raw {
        crate::messages::raw_chunks(messages, seen_ms).try_for_each(print)
    } else {
        crate::messages::decode_chunks(schemas, interpreter, messages, seen_ms).try_for_each(print)
    }
}

pub(crate) fn print_messages<W: Write>(
    schemas: Schemas<'_>,
    decoded: &[Decoded],
    format: Format,
    header: &mut bool,
    out: &mut W,
) -> io::Result<()> {
    if decoded.is_empty() {
        return Ok(());
    }
    match format {
        Format::Table => {
            let text = crate::messages::table(decoded.iter()).render();
            let skip = usize::from(!*header);
            for line in text.lines().skip(skip) {
                writeln!(out, "{line}")?;
            }
            *header = false;
        }
        Format::Json => {
            for d in decoded {
                writeln!(out, "{}", crate::messages::json(schemas, d))?;
            }
        }
        Format::Compact => {
            for d in decoded {
                writeln!(out, "{}", d.line)?;
            }
        }
        Format::Pretty => {
            for d in decoded {
                for line in crate::messages::preview(schemas, d) {
                    writeln!(out, "{line}")?;
                }
                writeln!(out)?;
            }
        }
        Format::Raw => {
            for d in decoded {
                out.write_all(&crate::messages::raw(d))?;
            }
        }
    }
    Ok(())
}

/// [`run`] against any source of reads: each call of `read` is one read of
/// a driver. `run` reads the files; the book's outputs and the tests feed it
/// fixtures, so what they show is what the command line prints.
///
/// # Errors
///
/// Any write error other than a closed pipe.
pub fn run_with<W: Write>(
    args: &Args,
    command: &Command,
    out: &mut W,
    terminal: bool,
    read: impl FnMut() -> Result<Snapshot, crate::Error>,
) -> io::Result<i32> {
    match print(args, command, out, terminal, read) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
        other => other,
    }
}

/// Print the same JSON as `snapshot`, propagating a closed pipe to callers
/// that need to stop a background refresh.
///
/// # Errors
///
/// An output write or flush failed.
pub fn print_snapshot<W: Write>(
    args: &Args,
    out: &mut W,
    read: impl FnMut() -> Result<Snapshot, crate::Error>,
) -> io::Result<i32> {
    print(args, &Command::Snapshot, out, false, read)
}

/// Whether `command` prints from reads of the driver alone (what
/// [`run_with`] feeds it), not a stream, a log, an archive or an action.
const fn on_reads_alone(command: &Command) -> bool {
    !matches!(
        command,
        Command::Messages { .. }
            | Command::Log { .. }
            | Command::Driver { action: Some(_) }
            | Command::History { .. }
            | Command::Recordings { .. }
            | Command::Recording { .. }
            | Command::RecordingLag
            | Command::Replay { .. }
            | Command::ArchiveDir { .. }
            | Command::K8s(_)
    )
}

fn print<W: Write>(
    args: &Args,
    command: &Command,
    out: &mut W,
    terminal: bool,
    mut read: impl FnMut() -> Result<Snapshot, crate::Error>,
) -> io::Result<i32> {
    let mut read_or_report = || {
        read().map_err(|e| {
            report(e);
            2
        })
    };
    let format = args.format.unwrap_or(if terminal {
        Format::Table
    } else {
        Format::Json
    });
    if !on_reads_alone(command) {
        report(
            "messages, log, history, the archive commands and driver actions do not run on driver reads alone",
        );
        return Ok(2);
    }
    if !matches!(format, Format::Table | Format::Json) {
        report("--format compact, pretty and raw are for messages; use table or json");
        return Ok(2);
    }
    let built = Built::linked();
    if let Command::Health { between } = command {
        if args.watch.is_some() {
            report("health reads twice, --between apart; it has no --watch");
            return Ok(2);
        }
        let Ok(before) = read_or_report().map(|sample| Delta::from(&sample)) else {
            return Ok(2);
        };
        crate::embedded::nap(Duration::from_millis(*between));
        if crate::embedded::interrupted() {
            report("interrupted before the second read: no verdict");
            return Ok(2);
        }
        let Ok(now) = read_or_report() else {
            return Ok(2);
        };
        let health = judge_delta(
            Some(&before),
            &now,
            None::<&std::collections::HashMap<i32, i64>>,
            built,
        );
        match format {
            Format::Json => writeln!(
                out,
                "{}",
                json!({
                    "verdict": health.verdict,
                    "reasons": health.reasons,
                    "dir": now.driver.dir,
                    "pid": now.driver.pid,
                    "heartbeat_age_ms": now.heartbeat_age_ms(),
                })
            )?,
            // Refused above: compact, pretty and raw are for messages.
            Format::Table | Format::Compact | Format::Pretty | Format::Raw => {
                writeln!(out, "{}", health_text(&health, &args.look()))?;
            }
        }
        out.flush()?;
        return Ok(i32::from(health.verdict == Verdict::Alarm));
    }
    let mut previous = None;
    loop {
        let Ok(read) = read_or_report() else {
            return Ok(2);
        };
        // A snapshot carries its own health verdict. A standalone tab prints
        // the rows the dead driver left (the post-mortem), says so on stderr
        // and ends with exit 1, even under --watch.
        let gone = command.tab().is_some() && report_gone(&read);
        let whole = explained_read(command, &read);
        let now = filter(command, read);
        write_sample(
            args,
            command.tab(),
            (out, format),
            &now,
            previous.as_ref(),
            whole.as_ref(),
            built,
        )?;
        if gone {
            return Ok(1);
        }
        let Some(seconds) = args.watch else {
            return Ok(0);
        };
        let seconds = if seconds.is_finite() {
            seconds.clamp(0.1, 86_400.0)
        } else {
            1.0
        };
        previous = Some(Delta::from(&now));
        drop(now);
        drop(whole);
        crate::embedded::nap(Duration::from_secs_f64(seconds));
        if crate::embedded::interrupted() {
            return Ok(0);
        }
    }
}

fn write_sample(
    args: &Args,
    tab: Option<Tab>,
    (out, format): (&mut impl Write, Format),
    now: &Snapshot,
    previous: Option<&Delta>,
    whole: Option<&Snapshot>,
    built: Built,
) -> io::Result<()> {
    let mut data = Output::new(now, tab, previous, None);
    if tab == Some(Tab::Streams) && args.archive_streams != ArchiveStreams::Show {
        let found = data.arrange_archive(args.archive_streams, &args.archive_control);
        if args.archive_streams == ArchiveStreams::Hide && found > 0 {
            let many = if found == 1 { "" } else { "s" };
            report(format!(
                "{found} archive stream{many} hidden (--archive-streams hide)"
            ));
        }
    }
    match (tab, format) {
        (Some(tab), Format::Json) => {
            if whole.is_some() && now.counters.len() > crate::explain::MAX_EXPLAINED {
                report(crate::explain::cut_note(now.counters.len()));
            }
            for (i, mut row) in data.json_rows(tab, false).enumerate() {
                if let Some(w) = whole.filter(|_| i < crate::explain::MAX_EXPLAINED)
                    && let Some(fields) = row.as_object_mut()
                    && let Some(id) = fields.get("id").and_then(serde_json::Value::as_i64)
                    && let Ok(id) = i32::try_from(id)
                {
                    fields.extend(crate::explain::json_fields(w, id));
                }
                serde_json::to_writer(&mut *out, &row)?;
                writeln!(out)?;
            }
        }
        (Some(tab), Format::Table | Format::Compact | Format::Pretty | Format::Raw) => {
            if previous.is_some() {
                writeln!(out)?;
            }
            write_rows(out, &headers(tab), Some(tab), args.look(), || {
                data.cli_rows(tab)
            })?;
            if let Some(w) = whole {
                for block in crate::explain::counter_blocks(now, w) {
                    out.write_all(block.as_bytes())?;
                }
            }
        }
        (None, _) => {
            serde_json::to_writer(&mut *out, &data.bundle(built))?;
            writeln!(out)?;
        }
    }
    let output_note = data.partial.get().then(|| crate::budget::cut("output"));
    let notes: Vec<_> = now
        .notes
        .iter()
        .filter(|n| n.starts_with(crate::budget::PARTIAL))
        .map(String::as_str)
        .chain(output_note.as_deref())
        .collect();
    report_partial(out, tab.map(|_| format), &notes)?;
    if data.clipped.get() {
        report(format_args!(
            "text over {} characters ends in …; --format json prints it whole",
            crate::budget::DISPLAY_WIDTH
        ));
    }
    out.flush()
}
