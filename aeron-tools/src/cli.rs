//! The command line (spec 8.5): one subcommand per tab, printing the core's
//! table or JSON. Formatting lives in the core; this only parses and prints.

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use ergo_sbe_inspect::{Catalogue, CatalogueBuilder};
use serde::Serialize;
use serde_json::json;

use crate::actions::{ACTIONS, Liveness, gate, liveness, require_write};
use crate::embedded::Embedded;
use crate::health::{Built, Verdict, judge};
use crate::history::{Entry, History, Kind};
use crate::log::{DEFAULT_DUMP, Log, Options};
use crate::messages::{Decoded, Messages};
use crate::snapshot::{Snapshot, default_dir, now_ms, pulse, read};
use crate::tables::{Source, Tab, clean, json, snapshot_json, table};
use crate::tap::{Start, Tap, TapError};

/// `ergo-aeron`: Aeron driver counters, streams, errors and loss, read from
/// the driver's files with no Aeron client. With no subcommand on a
/// terminal it opens the terminal UI.
#[derive(Debug, Parser)]
#[command(name = "ergo-aeron", version, about, long_about = None)]
pub struct Args {
    /// The driver's aeron directory (default: `AERON_DIR`, else Aeron's default).
    #[arg(long, global = true)]
    pub aeron_dir: Option<PathBuf>,
    /// Output format (default: table on a terminal, json in a pipe).
    #[arg(long, global = true, value_enum)]
    pub format: Option<Format>,
    /// Print again every this many seconds, with rates, until interrupted (not `health`).
    #[arg(long, global = true, value_name = "SECONDS")]
    pub watch: Option<f64>,
    /// An SBE schema for the Messages tab: a file, a directory of `*.xml`,
    /// or an HTTPS URL (with the `http` feature). Repeat for more.
    #[arg(long, global = true, value_name = "FILE|DIR|URL")]
    pub schema: Vec<String>,
    /// Terminal UI: milliseconds between reads.
    #[arg(long, default_value_t = 1000, value_name = "MS")]
    pub interval: u64,
    /// Terminal UI: open on this stream's messages.
    #[arg(long, value_name = "STREAM_ID")]
    pub stream: Option<i32>,
    /// Terminal UI: with --stream, this session of it.
    #[arg(long, value_name = "SESSION_ID", requires = "stream")]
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
    /// Allow write actions (`driver terminate`); each also needs --confirm.
    /// Without it ergo-aeron only reads.
    #[arg(long, global = true)]
    pub write: bool,
    /// What to print; none opens the terminal UI.
    #[command(subcommand)]
    pub command: Option<Command>,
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
    /// `messages`: each message indented, one field per line.
    Pretty,
    /// `messages`: each message as a 4-byte little-endian length and its
    /// bytes, for `sbe-inspect` (never to a terminal).
    Raw,
}

/// The subcommands; each tab of [`crate::TABS`] has one.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Every counter: value, change per second (with --watch) and label (`AeronStat`).
    Counters {
        /// Only counters of this type id (0: the driver's system counters).
        #[arg(long = "type", value_name = "TYPE_ID")]
        type_id: Option<i32>,
        /// Only stream counters of this stream id.
        #[arg(long)]
        stream: Option<i32>,
        /// Only stream counters whose channel contains this text.
        #[arg(long)]
        channel: Option<String>,
    },
    /// One row per stream: positions, backlog, slowest subscriber, headroom.
    Streams,
    /// The driver's distinct errors (`ErrorStat`).
    Errors,
    /// The driver's loss report (`LossStat`).
    Loss,
    /// Pid, versions, buffer lengths and heartbeat age (`DriverTool`).
    Driver {
        /// An action on the driver (needs --write and --confirm).
        #[command(subcommand)]
        action: Option<DriverAction>,
    },
    /// A stream's log file as it lies: metadata, term tails and every frame
    /// header (`LogInspector`).
    Log {
        /// The stream id (default: the only stream on the driver).
        #[arg(long, conflicts_with = "file")]
        stream: Option<i32>,
        /// The session id, when the stream has several.
        #[arg(long, conflicts_with = "file")]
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
        /// Skip empty frame slots instead of ending each term at the first.
        #[arg(long)]
        scan_over_zeroes: bool,
    },
    /// One stream's messages, read from its log file with no subscription
    /// (the publisher cannot notice), decoded with --schema. Starts with what
    /// the driver still keeps. With --embedded --channel: joined as a guarded
    /// receiver through the tool's own driver instead.
    Messages {
        /// The stream id (default: the only stream on the driver).
        #[arg(long)]
        stream: Option<i32>,
        /// The session id, when the stream has several.
        #[arg(long)]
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
        /// Keep reading new messages until interrupted.
        #[arg(long)]
        follow: bool,
        /// Print the count, rate and size per message type instead (C6).
        #[arg(long, conflicts_with = "follow")]
        counts: bool,
    },
    /// The directories, streams, channels and schema sources used before,
    /// newest first; `history clear` forgets them.
    History {
        /// What to do with the history.
        #[command(subcommand)]
        action: Option<HistoryAction>,
    },
    /// One verdict from two reads; exit status 1 when it is ALARM.
    Health {
        /// Milliseconds between the two reads.
        #[arg(long, default_value_t = 1000, value_name = "MS")]
        between: u64,
    },
    /// Everything as one JSON document, for a support bundle.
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
    /// with `ergo-aeron driver` that it is the driver you meant that stopped.
    Terminate {
        /// The driver's pid and start time, `PID@START_MS`, from
        /// `ergo-aeron driver --format json` (`.driver.pid`, `.driver.start_ms`).
        /// A bare pid is refused: it is 1 in every container.
        #[arg(long, value_name = "PID@START_MS")]
        confirm: Option<String>,
        /// Milliseconds to wait for the driver to stop.
        #[arg(long, default_value_t = 5000, value_name = "MS")]
        wait: u64,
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
            Self::Driver { action: Some(_) }
            | Self::Log { .. }
            | Self::Health { .. }
            | Self::History { .. }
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

fn filter(command: &Command, mut s: Snapshot) -> Snapshot {
    if let Command::Counters {
        type_id,
        stream,
        channel,
    } = command
    {
        s.retain_counters(*type_id, *stream, channel.as_deref());
    }
    s
}

/// Print `message` on standard error as one `ergo-aeron:` line. Every
/// control character in it (a directory name, Aeron's text) is made visible,
/// so nothing a file or the environment holds can move the cursor.
pub fn report(message: impl std::fmt::Display) {
    let _ = writeln!(io::stderr(), "ergo-aeron: {}", clean(&message.to_string()));
}

/// Run `command` against the driver in the aeron directory, writing to `out`.
///
/// Returns the exit status: 0, 1 when `health` is ALARM, 2 when the driver
/// cannot be read or the arguments do not fit the command. A closed pipe ends
/// the run quietly with 0.
///
/// # Errors
///
/// Any write error other than a closed pipe.
pub fn run<W: Write>(
    args: &Args,
    command: &Command,
    out: &mut W,
    terminal: bool,
) -> io::Result<i32> {
    run_remembering(args, command, out, terminal, &mut History::off())
}

/// Start the embedded driver `--embedded` asks for, telling the user where
/// it runs and that it may be a live receiver; `None` when it did not start
/// (the reason is reported on standard error).
#[must_use]
pub fn start_embedded(args: &Args) -> Option<Embedded> {
    let dir = match &args.embedded_dir {
        Some(d) => d.clone(),
        None => crate::embedded::fresh_dir(None).map_err(report).ok()?,
    };
    let embedded = Embedded::start(&dir).map_err(report).ok()?;
    report(format_args!(
        "embedded driver in {} (the tool's own, removed on exit) [LIVE RECEIVER]: a stream joined with --channel has this tool as a receiver",
        dir.display()
    ));
    Some(embedded)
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

/// [`run`], remembering what was used in `history` (spec 8.8).
///
/// It remembers the aeron directory read, the stream or channel read by
/// `messages` and its schema sources, and runs `history` itself. With
/// `--embedded` the tool's own driver runs for the length of the command
/// (and its directory is removed after).
///
/// # Errors
///
/// Any write error other than a closed pipe.
pub fn run_remembering<W: Write>(
    args: &Args,
    command: &Command,
    out: &mut W,
    terminal: bool,
    history: &mut History,
) -> io::Result<i32> {
    if let Command::History { action } = command {
        return show_history(args, action.as_ref(), out, terminal, history);
    }
    let channel = match command {
        Command::Messages { channel, .. } => channel.as_deref(),
        _ => None,
    };
    // Refused before any driver starts.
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
    let embedded = if args.embedded {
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
        Format::Table => out.write_all(history.table().render().as_bytes()),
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
    } = command
    {
        let query = Query {
            stream: *stream,
            session: *session,
            channel: channel.as_deref().zip(embedded.map(Embedded::dir)),
            follow: *follow,
            counts: *counts,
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
            log(args, &dir, source, options, out, terminal)
        }
        Command::Driver {
            action: Some(DriverAction::Terminate { confirm, wait }),
        } => terminate(args, &dir, confirm.as_deref(), *wait, out),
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
    options: Options,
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
    let opened = match source {
        LogSource::File(path) => Log::open(path).map_err(|e| e.to_string()),
        LogSource::Stream(stream, session) => read(dir, now_ms())
            .map_err(|e| e.to_string())
            .and_then(|s| {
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
    let meta = log.metadata().clone();
    if format == Format::Json {
        writeln!(out, "{}", json!({ "metadata": meta }))?;
    } else {
        out.write_all(crate::log::metadata_table(&meta).render().as_bytes())?;
        writeln!(out)?;
    }
    // Each frame is printed as it is read, so memory stays flat however long
    // the log: the table's columns have fixed widths for that.
    if format == Format::Table {
        writeln!(out, "{}", crate::log::frames_header())?;
    }
    for index in 0..3 {
        for frame in log.frames(index, options) {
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
    }
    out.flush()?;
    Ok(0)
}

/// One line of `log --format json` after the metadata.
#[derive(Serialize)]
struct FrameLine<'a> {
    frame: &'a crate::log::Frame,
}

/// `driver terminate`: gate, request, then wait up to `wait_ms` for the
/// driver to stop. 0 only when it stopped (its files gone, its heartbeat
/// cleared or another driver started there); 1 when it still runs, does not
/// answer or cannot be read; 2 when refused.
fn terminate<W: Write>(
    args: &Args,
    dir: &std::path::Path,
    confirm: Option<&str>,
    wait_ms: u64,
    out: &mut W,
) -> io::Result<i32> {
    let Some(action) = ACTIONS
        .iter()
        .find(|a| a.command == ["driver", "terminate"])
    else {
        report("driver terminate is not in the action table");
        return Ok(2);
    };
    // Read-only is refused before the driver's files are even read.
    if let Err(refused) = require_write(action, args.write) {
        report(refused);
        return Ok(2);
    }
    let before = match pulse(dir) {
        Ok(p) => p,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    let pid = before.pid;
    let approved = match gate(action, args.write, confirm, &before) {
        Ok(a) => a,
        Err(refused) => {
            report(refused);
            return Ok(2);
        }
    };
    // A driver that has not beaten within its liveness timeout is not
    // running: there is nobody to ask, and nothing is sent to a dead ring.
    let age_ms = before.heartbeat_age_ms(now_ms());
    if before.heartbeat_ms < 0 || age_ms > before.liveness_ms() {
        report(format_args!(
            "driver pid {pid} is not running before the request: its heartbeat is {age_ms} ms old (liveness timeout {} ms); nothing was sent",
            before.liveness_ms()
        ));
        return Ok(2);
    }
    if let Err(e) = crate::actions::request_termination(dir, approved) {
        report(e);
        return Ok(2);
    }
    // The status lines never decide the result: a reader that closed the
    // pipe must not turn a driver that still runs into exit 0.
    let _ = writeln!(
        out,
        "termination requested of driver pid {pid} in {}",
        clean(&dir.display().to_string())
    )
    .and_then(|()| out.flush());
    let until = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        let state = liveness(dir, &before);
        if state == Liveness::Stopped {
            let _ = writeln!(out, "driver pid {pid} has stopped").and_then(|()| out.flush());
            return Ok(0);
        }
        if Instant::now() >= until {
            report(not_stopped(pid, wait_ms, state));
            return Ok(1);
        }
        if crate::embedded::interrupted() {
            // The request is already in the driver's ring: say so, never
            // leave it looking as if nothing was sent.
            report(format_args!(
                "interrupted while waiting: termination was requested of driver pid {pid} and is not confirmed; it may still stop, so check with `ergo-aeron driver` before starting another driver in the same directory"
            ));
            return Ok(1);
        }
        crate::embedded::nap(Duration::from_millis(20));
    }
}

/// The line for a driver that did not stop within the wait: only a stopped
/// driver is exit 0, so each other state says what it is.
fn not_stopped(pid: i64, wait_ms: u64, state: Liveness) -> String {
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

/// The schemas `--schema` names, or `None` when it names none. Files that a
/// directory holds but that do not load are reported on standard error.
///
/// # Errors
///
/// Why a schema did not load.
pub fn schemas(args: &Args) -> Result<Option<Arc<Catalogue>>, String> {
    catalogue(&args.schema)
}

/// The schemas `sources` name (files, directories of `*.xml`, HTTPS URLs
/// with the `http` feature), or `None` when there are none. Files that a
/// directory holds but that do not load are reported on standard error.
///
/// # Errors
///
/// Why a schema did not load.
pub fn catalogue(sources: &[String]) -> Result<Option<Arc<Catalogue>>, String> {
    if sources.is_empty() {
        return Ok(None);
    }
    let mut builder = Catalogue::builder();
    for source in sources {
        builder = if source.contains("://") {
            url(builder, source)?
        } else {
            builder.path(source).map_err(|e| e.to_string())?
        };
    }
    let catalogue = builder.build().map_err(|e| e.to_string())?;
    for skipped in catalogue.skipped() {
        report(format_args!(
            "skipped {}: {}",
            skipped.path.display(),
            skipped.reason
        ));
    }
    Ok(Some(Arc::new(catalogue)))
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
        "{url}: this ergo-aeron was built without the `http` feature, so schemas load from files only"
    ))
}

/// Polls, a millisecond apart, with no progress after which `messages`
/// without `--follow` stops: longer than the tap's wait on a zero frame.
const STALL_POLLS: u32 = 50;

/// What `messages` was asked for.
struct Query<'a> {
    stream: Option<i32>,
    session: Option<i32>,
    /// Embedded mode: the channel as typed, and the tool's own driver.
    channel: Option<(&'a str, &'a std::path::Path)>,
    follow: bool,
    counts: bool,
}

/// What `messages` lost, said on standard error at most once a second.
struct Losses {
    /// Bytes skipped (cleaned before read) and fragmented messages cut.
    lost: (u64, u64),
    /// Messages the reader thread's queue dropped (the output was slow).
    dropped: u64,
    told: Instant,
}

impl Default for Losses {
    fn default() -> Self {
        Self {
            lost: (0, 0),
            dropped: 0,
            told: Instant::now(),
        }
    }
}

impl Losses {
    /// Count what `batch` lost and say so when it is time (always, for a
    /// run that does not follow); every leave of a viewer is said at once.
    fn take(&mut self, batch: &crate::tap::Batch, follow: bool) {
        self.lost.0 += batch.skipped;
        self.lost.1 += batch.broken;
        self.dropped += batch.dropped;
        for why in &batch.left {
            report(why);
        }
        let due = self.told.elapsed() >= Duration::from_secs(1);
        if self.dropped > 0 && due {
            report(format_args!(
                "dropped {} messages: the output did not keep up (the receiver did)",
                self.dropped
            ));
            self.dropped = 0;
            self.told = Instant::now();
        }
        if self.lost != (0, 0) && (due || !follow) {
            report(format_args!(
                "fell behind: skipped {} bytes the driver had already cleaned ({} fragmented messages cut)",
                self.lost.0, self.lost.1
            ));
            self.lost = (0, 0);
            self.told = Instant::now();
        }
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
/// `history`; the reason, reported, when it cannot be opened.
fn open_reader(
    args: &Args,
    q: &Query<'_>,
    dir: &std::path::Path,
    history: &mut History,
) -> Result<Reader, ()> {
    let (reader, kind, value, stream) = if let Some((uri, own)) = q.channel {
        let Some(stream) = q.stream else {
            report("a channel needs --stream N");
            return Err(());
        };
        if !q.follow {
            report("a receiver has nothing retained to print: add --follow");
            return Err(());
        }
        // Refused channels were reported before the driver started; the
        // feed's own failures (client, subscription) arrive on its first poll.
        let feed = crate::tap::Feed::viewer(own, uri, stream, q.session);
        (Reader::Viewer(feed), Kind::Channel, uri.to_owned(), stream)
    } else {
        let s = read(dir, now_ms()).map_err(|e| report(hinted(args, e)))?;
        let stream = pick(&s, q.stream).map_err(report)?;
        let tap = Tap::open(dir, &s, stream, q.session, Start::Retained).map_err(report)?;
        (
            Reader::Tap(Box::new(tap)),
            Kind::Stream,
            dir.display().to_string(),
            stream,
        )
    };
    if args.schema.is_empty() {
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
    Ok(reader)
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
    if args.watch.is_some() {
        report("messages has --follow, not --watch");
        return Ok(2);
    }
    let catalogue = match schemas(args) {
        Ok(c) => c,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    let Ok(mut reader) = open_reader(args, q, dir, history) else {
        return Ok(2);
    };
    // Remembered now: a --follow run ends by interrupt or a closed pipe.
    history.save();
    let mut held = Messages::new(catalogue);
    held.rate(now_ms());
    let mut header = true;
    let mut losses = Losses::default();
    // Without --follow: what the stream held when the run began, so up to
    // that head, or until the tap makes no progress for a while (a frame
    // still being written there).
    let end = match &mut reader {
        Reader::Tap(tap) => match tap.head() {
            Ok(h) => h,
            Err(e) => {
                report(e);
                return Ok(2);
            }
        },
        Reader::Viewer(_) => i64::MAX,
    };
    let position = |r: &Reader| match r {
        Reader::Tap(t) => t.position(),
        Reader::Viewer(_) => 0,
    };
    let mut still = 0;
    while !crate::embedded::interrupted() {
        let before = position(&reader);
        let batch = match reader.poll(1 << 20) {
            Ok(b) => b,
            Err(TapError::Gone) => {
                report("the stream has closed");
                break;
            }
            Err(e) => {
                report(e);
                return Ok(2);
            }
        };
        let idle = batch.is_empty();
        still = if position(&reader) == before {
            still + 1
        } else {
            0
        };
        losses.take(&batch, q.follow);
        if q.counts {
            held.take(batch, now_ms());
        } else {
            let seen = now_ms();
            let decoded: Vec<Decoded> = batch
                .messages
                .into_iter()
                .map(|m| crate::messages::decode(held.catalogue(), m, seen))
                .collect();
            print_messages(held.catalogue(), &decoded, format, &mut header, out)?;
        }
        out.flush()?;
        if !q.follow && (position(&reader) >= end || still >= STALL_POLLS) {
            break;
        }
        if idle {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    if q.counts {
        held.rate(now_ms());
        print_counts(&held, format, out)?;
    }
    Ok(0)
}

/// The per-type counts (C6): a table, or one JSON object per type.
fn print_counts<W: Write>(held: &Messages, format: Format, out: &mut W) -> io::Result<()> {
    let t = held.types();
    if format == Format::Json {
        for row in &t.rows {
            let v: serde_json::Map<String, serde_json::Value> = t
                .columns
                .iter()
                .zip(row)
                .map(|(c, v)| ((*c).to_owned(), json!(v)))
                .collect();
            writeln!(out, "{}", serde_json::Value::Object(v))?;
        }
    } else {
        out.write_all(t.render().as_bytes())?;
    }
    out.flush()
}

fn print_messages<W: Write>(
    catalogue: Option<&Catalogue>,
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
                writeln!(out, "{}", crate::messages::json(catalogue, d))?;
            }
        }
        Format::Compact => {
            for d in decoded {
                writeln!(out, "{}", d.line)?;
            }
        }
        Format::Pretty => {
            for d in decoded {
                for line in crate::messages::preview(catalogue, d) {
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
    if matches!(
        command,
        Command::Messages { .. }
            | Command::Log { .. }
            | Command::Driver { action: Some(_) }
            | Command::History { .. }
    ) {
        report("messages, log, history and driver actions do not run on driver reads alone");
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
        let Ok(before) = read_or_report() else {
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
        let health = judge(
            Some(&before),
            &now,
            None::<&std::collections::HashMap<i32, i64>>,
            built,
        );
        match format {
            Format::Json => writeln!(out, "{}", json!(health))?,
            // Refused above: compact, pretty and raw are for messages.
            Format::Table | Format::Compact | Format::Pretty | Format::Raw => {
                writeln!(out, "{health}")?;
            }
        }
        out.flush()?;
        return Ok(i32::from(health.verdict == Verdict::Alarm));
    }
    let mut previous: Option<Snapshot> = None;
    loop {
        let Ok(now) = read_or_report().map(|s| filter(command, s)) else {
            return Ok(2);
        };
        let src = Source {
            now: &now,
            previous: previous.as_ref(),
            mark: None,
        };
        match (command.tab(), format) {
            (Some(tab), Format::Json) => {
                for v in json(tab, src) {
                    writeln!(out, "{v}")?;
                }
            }
            (Some(tab), Format::Table | Format::Compact | Format::Pretty | Format::Raw) => {
                if previous.is_some() {
                    writeln!(out)?;
                }
                out.write_all(table(tab, src).render().as_bytes())?;
            }
            (None, _) => {
                writeln!(out, "{}", snapshot_json(&now, previous.as_ref(), built))?;
            }
        }
        out.flush()?;
        let Some(seconds) = args.watch else {
            return Ok(0);
        };
        let seconds = if seconds.is_finite() {
            seconds.clamp(0.1, 86_400.0)
        } else {
            1.0
        };
        crate::embedded::nap(Duration::from_secs_f64(seconds));
        if crate::embedded::interrupted() {
            return Ok(0);
        }
        previous = Some(now);
    }
}
