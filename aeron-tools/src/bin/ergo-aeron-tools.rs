//! `ergo-aeron-tools`: a subcommand prints and exits; none opens the terminal UI.

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;
use ergo_aeron_tools::cli::{Args, Command, keeps_no_state, report, run_remembering};
use ergo_aeron_tools::history::{self, History};
use ergo_aeron_tools::{safe, style};

fn main() -> ExitCode {
    let mut args = Args::parse();
    if let Err(e) = args.validate_schema_flags() {
        report(e);
        return ExitCode::from(2);
    }
    // Safe mode is decided once, before anything else, and has no way back.
    if let Some(safe) = safe::detect(args.safe, |name| std::env::var_os(name), &safe::host_name()) {
        safe::engage(safe);
    }
    if let Some(safe) = safe::engaged() {
        if !matches!(args.command, Some(Command::K8s(_))) {
            banner(&args, safe);
        }
        // A refusal is decided before the state directory is read or made.
        if let Some(why) = ergo_aeron_tools::cli::safe_mode_refusal(&args, args.command.as_ref()) {
            report(why);
            return ExitCode::from(2);
        }
    }
    // An embedded driver must be closed (and its directory removed), a
    // replay's subscription closed, the terminal UI's screen given back, and
    // what a followed stream lost said, on SIGINT, SIGTERM and SIGHUP too:
    // the handler asks the loops to stop.
    if (args.embedded
        || matches!(
            args.command,
            None | Some(
                Command::K8s(_) | Command::Replay { .. } | Command::Messages { follow: true, .. }
            )
        ))
        && let Err(e) = ctrlc::set_handler(interrupt)
    {
        report(format_args!("cannot handle interrupts: {e}"));
        return ExitCode::from(2);
    }
    if let Some(Command::K8s(options)) = &args.command {
        return match k8s(&args, options) {
            Ok(status) => ExitCode::from(u8::try_from(status).unwrap_or(2)),
            Err(e) => {
                report(e);
                ExitCode::from(2)
            }
        };
    }
    // `--no-history` and `driver terminate` (dry run, refused or sent) leave
    // the history alone: it is neither read nor written. A real `terminate`
    // that passes the gate still writes its action log, unless
    // `--action-log` moves it.
    let stateless = args.no_history || keeps_no_state(args.command.as_ref());
    let mut history = if stateless {
        History::off()
    } else {
        history::default_path().map_or_else(History::off, |p| History::load(&p))
    };
    let terminal = io::stdout().is_terminal();
    // The terminal UI resolves its own look; a command is dressed only on a
    // terminal or when colour is forced. `driver terminate` prints plain text
    // and never uses the look, so it skips the font probe too.
    if args.command.is_some() && !keeps_no_state(args.command.as_ref()) {
        args.look = Some(style::resolve(args.color, args.icons, terminal, stateless));
    }
    let status = match &args.command {
        None => screen(&args, terminal, &mut history),
        Some(command) => run_remembering(
            &args,
            command,
            &mut io::stdout().lock(),
            terminal,
            &mut history,
        )
        .unwrap_or_else(|e| {
            report(e);
            2
        }),
    };
    for notice in history.notices() {
        report(notice);
    }
    ExitCode::from(u8::try_from(status).unwrap_or(2))
}

fn k8s(args: &Args, options: &ergo_aeron_tools::k8s::Options) -> Result<i32, String> {
    use ergo_aeron_tools::cli::{builtin, snapshot_schemas};
    use ergo_aeron_tools::k8s::Snapshotter;
    if args.embedded
        || args.write
        || args.control.is_some()
        || args.aeron_dir.is_some()
        || args.archive_dir.is_some()
        || args.watch.is_some()
    {
        return Err("k8s uses a passive local snapshot; incompatible flags: --embedded, --write, --control, --aeron-dir, --archive-dir, --watch".into());
    }
    let terminal = io::stdout().is_terminal();
    let interactive = terminal && io::stdin().is_terminal();
    let set = snapshot_schemas(args)?;
    let builtin = builtin(args)?;
    let mut snapshotter = Snapshotter::new(options.clone(), interactive)?;
    let snapshot = snapshotter.take(interactive, |line| report(line))?;
    for line in &snapshot.notes {
        report(line);
    }
    for (name, catalogue) in [("local", &set.catalogue), ("built-in", &builtin)] {
        if let Some(catalogue) = catalogue {
            let ids = catalogue
                .schemas()
                .map(|schema| format!("{} ({})", schema.id, schema.package))
                .collect::<Vec<_>>()
                .join(", ");
            report(format_args!("{name} schemas: {ids}"));
        }
    }
    if !set.sources.is_empty() {
        report(format_args!(
            "local schema files: {}",
            set.sources.join(", ")
        ));
    }
    let initial = snapshot.dir.clone();
    let result = if let Some(seconds) = options.refresh {
        snapshotter
            .refresh(std::time::Duration::from_secs(seconds), &snapshot)
            .map_err(|e| e.to_string())
            .and_then(|refresh| {
                snapshot_view(
                    args,
                    options,
                    snapshot,
                    (set, builtin),
                    Some(refresh),
                    interactive,
                )
            })
    } else {
        snapshot_view(args, options, snapshot, (set, builtin), None, interactive)
    };
    let retained = result
        .as_ref()
        .map_or(initial.as_path(), |(_, path)| path.as_path());
    report(format_args!("Snapshot retained at {}", retained.display()));
    result.map(|(status, _)| status)
}

type SnapshotSchemas = (
    ergo_aeron_tools::cli::SchemaSet,
    Option<std::sync::Arc<ergo_sbe_inspect::Catalogue>>,
);

fn snapshot_view(
    args: &Args,
    options: &ergo_aeron_tools::k8s::Options,
    snapshot: ergo_aeron_tools::k8s::Captured,
    schemas: SnapshotSchemas,
    refresh: Option<ergo_aeron_tools::k8s::Refresh>,
    interactive: bool,
) -> Result<(i32, std::path::PathBuf), String> {
    #[cfg(feature = "tui")]
    if interactive && args.format.is_none() {
        return snapshot_tui(args, options, &snapshot, schemas, refresh).map(|path| (0, path));
    }
    let _ = (options, schemas);
    let _ = interactive;
    print_snapshots(args, snapshot, refresh.as_ref())
}

fn print_snapshots(
    args: &Args,
    mut snapshot: ergo_aeron_tools::k8s::Captured,
    refresh: Option<&ergo_aeron_tools::k8s::Refresh>,
) -> Result<(i32, std::path::PathBuf), String> {
    loop {
        let result = ergo_aeron_tools::cli::print_snapshot(args, &mut io::stdout().lock(), || {
            ergo_aeron_tools::read(&snapshot.dir, snapshot.taken_ms)
        });
        let status = match result {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Ok((0, snapshot.dir)),
            Err(e) => return Err(e.to_string()),
            Ok(status) => status,
        };
        let Some(updates) = refresh.filter(|_| status == 0) else {
            return Ok((status, snapshot.dir));
        };
        loop {
            if ergo_aeron_tools::embedded::interrupted() {
                return Ok((0, snapshot.dir));
            }
            let stopped = updates.is_finished();
            match updates.poll(|result| match result {
                Ok(next) => {
                    for line in &next.notes {
                        report(line);
                    }
                    snapshot = next;
                    true
                }
                Err(why) => {
                    report(format_args!("snapshot refresh failed: {why}"));
                    false
                }
            }) {
                Some(true) => break,
                Some(false) => (),
                None if stopped => return Ok((2, snapshot.dir)),
                None => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        }
    }
}

#[cfg(feature = "tui")]
fn snapshot_tui(
    args: &Args,
    options: &ergo_aeron_tools::k8s::Options,
    snapshot: &ergo_aeron_tools::k8s::Captured,
    (set, builtin): SnapshotSchemas,
    refresh: Option<ergo_aeron_tools::k8s::Refresh>,
) -> Result<std::path::PathBuf, String> {
    use ergo_aeron_tools::tui::{Open, Session, run_refreshing};
    use ergo_aeron_tools::{Built, Monitor, Tab};
    let tabs = if snapshot.archive.is_some() {
        &[Tab::ArchiveDir][..]
    } else {
        &[]
    };
    let mut monitor = Monitor::new(Built::linked())
        .with_archive_tabs(tabs)
        .with_archive_controls(args.archive_streams, args.archive_control.clone())
        .with_safe(safe::engaged().cloned());
    monitor.set_snapshot(snapshot.taken_ms);
    let sources = set.sources.clone();
    let interpreter = ergo_aeron_tools::cli::interpreter(args).map_err(|e| e.to_string())?;
    let monitor = with_readings(monitor, (set, builtin, interpreter));
    let mut history = History::off();
    let session = Session {
        dir: snapshot.dir.as_path(),
        embedded: None,
        interval: std::time::Duration::from_millis(args.interval.max(50)),
        open: options
            .log_stream
            .map(|stream| Open::Stream(stream, options.log_session)),
        schemas: sources,
        history: &mut history,
        control: None,
        archive_dir: snapshot.archive.as_deref(),
        look: style::resolve_tui(args.color, args.icons, true),
    };
    run_refreshing(session, monitor, refresh).map_err(|e| e.to_string())
}

/// One line on standard error, never on standard output, when production
/// marked this run: red on a terminal that takes colour. A command that reads
/// the live log files says so as well; it asks nothing, so it still pipes.
fn banner(args: &Args, safe: &safe::Safe) {
    if safe.production().is_none() {
        return;
    }
    let mut line = format!(
        "ergo-aeron-tools: {} safe mode is on; off: {}.",
        safe.mark(),
        safe::OFF
    );
    if matches!(
        args.command,
        Some(Command::Messages { .. } | Command::Log { file: None, .. })
    ) {
        line.push_str(
            " This command reads the live log files: passive (no client, no subscription), it uses memory and shows production data.",
        );
    }
    let tty = io::stderr().is_terminal();
    let red = style::color_enabled(args.color, tty, &|k| std::env::var(k).ok());
    let line = ergo_aeron_tools::tables::clean(&line);
    let _ = if red {
        writeln!(io::stderr(), "\x1b[1;31m{line}\x1b[0m")
    } else {
        writeln!(io::stderr(), "{line}")
    };
}

/// How long an interrupted run has to stop by itself.
const STOP_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// The signal handler, run on a thread of its own: ask the loops to stop, and
/// end the process if they have not. A write to a pipe or terminal nobody
/// reads never returns to see the request.
fn interrupt() {
    ergo_aeron_tools::embedded::interrupt();
    std::thread::sleep(STOP_WITHIN);
    // shortcut: a stuck run says nothing more; make the output writes
    // interruptible if that ever matters. Its embedded driver's directory
    // goes first, so it holds no shared memory afterwards.
    ergo_aeron_tools::embedded::abandon();
    // The terminal UI, if it holds the terminal, gives it back first; the
    // exit does not wait for it for long.
    #[cfg(feature = "tui")]
    ergo_aeron_tools::tui::give_back_within(RESTORE_WITHIN);
    std::process::exit(130);
}

/// How long the forced exit waits for the terminal to be given back.
#[cfg(feature = "tui")]
const RESTORE_WITHIN: std::time::Duration = std::time::Duration::from_millis(500);

/// The terminal UI, only on a terminal: never screen codes into a pipe.
fn screen(args: &Args, terminal: bool, history: &mut History) -> i32 {
    let names = ergo_aeron_tools::cli::subcommands();
    if !terminal || !cfg!(feature = "tui") {
        report(format_args!(
            "the terminal UI needs a terminal on stdout; use a subcommand: {}",
            names.join(", ")
        ));
        return 2;
    }
    tui(args, history)
}

/// What the Messages tab opens on at start: `--stream`, in `--channel` if given.
#[cfg(feature = "tui")]
fn start_on(args: &Args) -> Option<ergo_aeron_tools::tui::Open> {
    use ergo_aeron_tools::tui::Open;
    match (&args.channel, args.stream) {
        (Some(uri), Some(stream)) => Some(Open::Channel {
            uri: uri.clone(),
            stream,
            session: args.session,
        }),
        (None, Some(stream)) => Some(Open::Stream(stream, args.session)),
        _ => None,
    }
}

#[cfg(feature = "tui")]
fn tui(args: &Args, history: &mut History) -> i32 {
    use ergo_aeron_tools::history::{Entry, Kind};
    use ergo_aeron_tools::{Built, Monitor, monitor::Mode, now_ms, tui::Session};
    if args.channel.is_some() && !args.embedded {
        report("a channel is joined in embedded mode only: add --embedded");
        return 2;
    }
    if let Some(uri) = &args.channel
        && let Err(why) = ergo_aeron_tools::embedded::viewer_channel(uri, None)
    {
        report(why);
        return 2;
    }
    // Schemas load (and URLs fetch) before the screen takes the terminal, and
    // so do the rules that say what the values mean.
    let (set, builtin, interpreter) = match readings(args) {
        Ok(v) => v,
        Err(e) => {
            report(e);
            return 2;
        }
    };
    let embedded = if args.embedded {
        let Some(e) = ergo_aeron_tools::cli::start_embedded(args) else {
            return 2;
        };
        Some(e)
    } else {
        None
    };
    let Some(dir) = driver_dir(args, embedded.as_ref()) else {
        return 2;
    };
    // Refuse before the screen opens when there is no driver to read, unless
    // an archive directory is to be read: it needs no driver.
    if let Err(e) = ergo_aeron_tools::read(&dir, now_ms())
        && args.archive_dir.is_none()
    {
        report(e);
        return 2;
    }
    if embedded.is_none() {
        history.remember(Entry {
            kind: Kind::AeronDir,
            value: dir.display().to_string(),
            stream: None,
            schemas: Vec::new(),
            at_ms: now_ms(),
        });
    }
    let Some((control, archive_tabs)) = archive_sources(args, history) else {
        return 2;
    };
    let mut monitor = Monitor::new(Built::linked())
        .with_mouse(!args.no_mouse)
        .with_history(history.entries().to_vec())
        .with_archive_tabs(&archive_tabs)
        .with_archive_controls(args.archive_streams, args.archive_control.clone())
        .with_safe(safe::engaged().cloned())
        .with_connect_defaults(args.control_stream, args.control_response.clone());
    if let Some(given) = &control {
        monitor = monitor.with_control(given.clone());
    }
    let sources = set.sources.clone();
    monitor = with_readings(monitor, (set, builtin, interpreter));
    if let Some(name) = args.tab.as_deref() {
        monitor.select_named(name);
    }
    if args.write {
        let writes = writes(args, &dir);
        // Never on the tool's own driver: --aeron-dir names another.
        monitor = match &embedded {
            Some(own) => monitor.with_writes_beside(writes, own.dir()),
            None => monitor.with_writes(writes),
        };
    }
    if embedded.is_some() {
        monitor = monitor.with_mode(if args.aeron_dir.is_some() {
            Mode::Both
        } else {
            Mode::Embedded
        });
    }
    let session = Session {
        dir: dir.as_path(),
        embedded: embedded
            .as_ref()
            .map(ergo_aeron_tools::embedded::Embedded::dir),
        interval: std::time::Duration::from_millis(args.interval.max(50)),
        open: start_on(args),
        schemas: sources,
        history,
        control,
        archive_dir: args.archive_dir.as_deref(),
        look: style::resolve_tui(args.color, args.icons, args.no_history),
    };
    let status = match ergo_aeron_tools::tui::run(session, monitor) {
        Ok(()) => 0,
        Err(e) => {
            report(e);
            2
        }
    };
    history.save();
    status
}

/// `monitor` decoding with the schemas and rules [`readings`] loaded.
#[cfg(feature = "tui")]
fn with_readings(
    mut monitor: ergo_aeron_tools::Monitor,
    (set, builtin, interpreter): Readings,
) -> ergo_aeron_tools::Monitor {
    if let Some(c) = set.catalogue {
        monitor = monitor.with_schemas(c);
    }
    if let Some(note) = set.note {
        monitor.note(note);
    }
    if let Some(b) = builtin {
        monitor = monitor.with_builtin_schemas(b);
    }
    if let Some(i) = interpreter {
        monitor = monitor.with_interpreter(i);
    }
    monitor
}

/// What `--write` lets the terminal UI write to, and where it logs it.
#[cfg(feature = "tui")]
fn writes(args: &Args, dir: &std::path::Path) -> ergo_aeron_tools::writer::Writes {
    ergo_aeron_tools::writer::Writes {
        dir: dir.to_path_buf(),
        log: args
            .action_log
            .clone()
            .or_else(ergo_aeron_tools::action_log::default_path),
        // `driver terminate --wait`'s default.
        wait: std::time::Duration::from_secs(5),
    }
}

/// The schemas the messages are decoded with, and the rules that say what
/// their values mean.
#[cfg(feature = "tui")]
type Readings = (
    ergo_aeron_tools::cli::SchemaSet,
    Option<std::sync::Arc<ergo_sbe_inspect::Catalogue>>,
    Option<std::sync::Arc<ergo_aeron_tools::interpret::Interpreter>>,
);

/// The user's and the built-in schemas the messages are decoded with, and
/// the rules that say what their values mean.
///
/// A converters file that cannot be read, or a rule that is not valid, is an
/// error naming the file: the screen never opens without saying so.
#[cfg(feature = "tui")]
fn readings(args: &Args) -> Result<Readings, String> {
    let set = ergo_aeron_tools::cli::schema_set(args)?;
    let builtin = ergo_aeron_tools::cli::builtin(args)?;
    let interpreter = ergo_aeron_tools::cli::interpreter(args).map_err(|e| e.to_string())?;
    Ok((set, builtin, interpreter))
}

/// The driver's directory the tabs read: the embedded driver's own, or the
/// one `--aeron-dir` names.
#[cfg(feature = "tui")]
fn driver_dir(
    args: &Args,
    embedded: Option<&ergo_aeron_tools::embedded::Embedded>,
) -> Option<std::path::PathBuf> {
    match (&args.aeron_dir, embedded) {
        (None, Some(e)) => Some(e.dir().to_path_buf()),
        _ => match ergo_aeron_tools::cli::dir(args) {
            Ok(d) => Some(d),
            Err(e) => {
                report(e);
                None
            }
        },
    }
}

/// The archive tabs `--control` and `--archive-dir` ask for, and the control
/// session's settings, both remembered in the history; `None` when the
/// control channel is refused (the reason is reported).
#[cfg(feature = "tui")]
fn archive_sources(
    args: &Args,
    history: &mut History,
) -> Option<(
    Option<ergo_aeron_tools::archive::Control>,
    Vec<ergo_aeron_tools::Tab>,
)> {
    use ergo_aeron_tools::Tab;
    use ergo_aeron_tools::archive::Control;
    use ergo_aeron_tools::history::{Entry, Kind};
    let control = ergo_aeron_tools::cli::control(args);
    if let Some(Err(e)) = control.as_ref().map(Control::check) {
        report(e);
        return None;
    }
    if args.embedded
        && let Some(Err(e)) = control.as_ref().map(Control::check_embedded)
    {
        report(e);
        return None;
    }
    if control.is_some() && cfg!(not(feature = "archive")) {
        report(ergo_aeron_tools::archive::NO_READER);
        return None;
    }
    let mut tabs = Vec::new();
    if let Some(c) = &control {
        tabs.push(Tab::Recordings);
        // The history leaves out a control channel with a key that is not Aeron's.
        history.remember(Entry {
            kind: Kind::Control,
            value: c.channel.clone(),
            stream: Some(c.stream_id),
            schemas: Vec::new(),
            at_ms: ergo_aeron_tools::now_ms(),
        });
    }
    if let Some(dir) = &args.archive_dir {
        tabs.push(Tab::ArchiveDir);
        history.remember(Entry {
            kind: Kind::ArchiveDir,
            value: dir.display().to_string(),
            stream: None,
            schemas: Vec::new(),
            at_ms: ergo_aeron_tools::now_ms(),
        });
    }
    Some((control, tabs))
}

#[cfg(not(feature = "tui"))]
const fn tui(_args: &Args, _history: &mut History) -> i32 {
    2
}
