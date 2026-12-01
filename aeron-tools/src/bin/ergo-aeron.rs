//! `ergo-aeron`: a subcommand prints and exits; none opens the terminal UI.

use std::io::{self, IsTerminal};
use std::process::ExitCode;

use clap::Parser;
use ergo_aeron_tools::cli::{Args, report, run_remembering};
use ergo_aeron_tools::history::{self, History};

fn main() -> ExitCode {
    let args = Args::parse();
    // An embedded driver must be closed (and its directory removed) on
    // SIGINT, SIGTERM and SIGHUP too: the handler only asks the loops to stop.
    if args.embedded
        && let Err(e) = ctrlc::set_handler(ergo_aeron_tools::embedded::interrupt)
    {
        report(format_args!(
            "cannot handle interrupts, so no embedded driver: {e}"
        ));
        return ExitCode::from(2);
    }
    let mut history = if args.no_history {
        History::off()
    } else {
        history::default_path().map_or_else(History::off, |p| History::load(&p))
    };
    let terminal = io::stdout().is_terminal();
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

/// The terminal UI, only on a terminal: never screen codes into a pipe.
fn screen(args: &Args, terminal: bool, history: &mut History) -> i32 {
    let names = ergo_aeron_tools::cli::subcommands();
    if args.write {
        report(
            "the terminal UI has no write actions yet; --write is for `ergo-aeron driver terminate`",
        );
        return 2;
    }
    if !terminal || !cfg!(feature = "tui") {
        report(format_args!(
            "the terminal UI needs a terminal on stdout; use a subcommand: {}",
            names.join(", ")
        ));
        return 2;
    }
    tui(args, history)
}

#[cfg(feature = "tui")]
fn tui(args: &Args, history: &mut History) -> i32 {
    use ergo_aeron_tools::history::{Entry, Kind};
    use ergo_aeron_tools::monitor::Mode;
    use ergo_aeron_tools::tui::{Open, Session};
    use ergo_aeron_tools::{Built, Monitor, now_ms};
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
    // Schemas load (and URLs fetch) before the screen takes the terminal.
    let catalogue = match ergo_aeron_tools::cli::schemas(args) {
        Ok(c) => c,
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
    let dir = match (&args.aeron_dir, &embedded) {
        (None, Some(e)) => e.dir().to_path_buf(),
        _ => match ergo_aeron_tools::cli::dir(args) {
            Ok(d) => d,
            Err(e) => {
                report(e);
                return 2;
            }
        },
    };
    // Refuse before the screen opens when there is no driver to read.
    if let Err(e) = ergo_aeron_tools::read(&dir, now_ms()) {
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
    let mut monitor = Monitor::new(Built::linked()).with_history(history.entries().to_vec());
    if let Some(c) = catalogue {
        monitor = monitor.with_schemas(c);
    }
    if embedded.is_some() {
        // Stats from --aeron-dir when it is given, else from the own driver.
        monitor = monitor.with_mode(if args.aeron_dir.is_some() {
            Mode::Both
        } else {
            Mode::Embedded
        });
    }
    let open = match (&args.channel, args.stream) {
        (Some(uri), Some(stream)) => Some(Open::Channel {
            uri: uri.clone(),
            stream,
            session: args.session,
        }),
        (None, Some(stream)) => Some(Open::Stream(stream, args.session)),
        _ => None,
    };
    let session = Session {
        dir: &dir,
        embedded: embedded
            .as_ref()
            .map(ergo_aeron_tools::embedded::Embedded::dir),
        interval: std::time::Duration::from_millis(args.interval.max(50)),
        open,
        schemas: args.schema.clone(),
        history,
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

#[cfg(not(feature = "tui"))]
const fn tui(_args: &Args, _history: &mut History) -> i32 {
    2
}
