//! `sbe-inspect`: decode SBE messages in a pipe with schemas given at run
//! time, and pass through unchanged whatever it cannot decode.

mod compat;

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::ExitCode;

use ergo_sbe_inspect::filter::{self, DEFAULT_MAX_BUFFER, Format, Input, Options, Outcome};
use ergo_sbe_inspect::{Catalogue, CatalogueBuilder, CatalogueError, Framing};

const USAGE: &str = "\
usage: sbe-inspect [SCHEMA_FILE|DIR|URL]... [OPTIONS] < INPUT
       sbe-inspect compat OLD NEW

compat compares two local SBE XML schemas without reading stdin. It exits
0 for compatible layouts, 1 for a wire break, 2 for unknown or error.

Decodes the SBE messages on stdin with the given schemas (files, directories
walked for *.xml, and https:// URLs). Input it cannot decode is written
unchanged when stdout is not a terminal, and shown as text or hex on one.

options:
  --format pretty|compact|json  how a decoded message is printed (default:
                                pretty on a terminal, compact otherwise)
  --input auto|bin|lines        auto (default): lines when the input's first
                                line is text, else bin
  --framing auto|NAME           fix the framing of bin input and of decoded
                                runs, by the name it is printed with, e.g.
                                'aeron-frame', 'back-to-back', 'sofh big-endian',
                                'length-prefix u32 little-endian payload-only',
                                'skip-then 10 + single'
  --strict                      exit 1 when any input was not recognised
  --lenient                     recover safe schema duplicates and skip bad
                                files during a --schema-dir scan
  --schema-dir DIR              load schemas from a bounded directory scan
  --recursive                   scan subdirectories of --schema-dir
  --glob PATTERN                match basenames with * and ? (default: *.xml)
  --max-buffer BYTES            most bytes held for an incomplete record
                                (default 4194304)
  --allow-http                  fetch http:// schema URLs too (http feature)
  --offline                     read schema URLs from the cache only (http
                                feature)
  -h, --help                    print this text
  -V, --version                 print the version

exit status: 0 done, even when nothing decoded; 1 with --strict when some input
was not recognised; 2 bad arguments, a schema that does not load, or an I/O
error.
";

const VERSION: &str = concat!("sbe-inspect ", env!("CARGO_PKG_VERSION"), "\n");

/// The parsed command line.
struct Args {
    sources: Vec<OsString>,
    schema: SchemaOptions,
    format: Option<Format>,
    input: Input,
    framing: Option<Framing>,
    strict: bool,
    max_buffer: usize,
    allow_http: bool,
    offline: bool,
}

#[derive(Default)]
struct SchemaOptions {
    dir: Option<PathBuf>,
    recursive: bool,
    glob: Option<String>,
    lenient: bool,
}

fn main() -> ExitCode {
    let mut command = std::env::args_os().skip(1).peekable();
    if command.next_if(|arg| arg == "compat").is_some() {
        return match compat::run(&command.collect::<Vec<_>>()) {
            Ok(code) => code,
            Err(message) => {
                warn(&message);
                ExitCode::from(2)
            }
        };
    }
    let args = match parse(command) {
        Ok(ControlFlow::Continue(args)) => args,
        Ok(ControlFlow::Break(text)) => {
            // A closed stdout is not worth an error.
            let _ = io::stdout().write_all(text.as_bytes());
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            warn(&message);
            let _ = write!(io::stderr(), "\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let catalogue = match load(&args) {
        Ok(catalogue) => catalogue,
        Err(e) => {
            warn(&explain(&e));
            if args.sources.iter().any(|s| is_data(s)) {
                warn("message bytes are read from standard input: sbe-inspect SCHEMA < FILE");
            }
            return ExitCode::from(2);
        }
    };
    for skipped in catalogue.skipped() {
        warn(&format!(
            "skipped {}: {}",
            skipped.path.display(),
            skipped.reason
        ));
    }
    let terminal = io::stdout().is_terminal();
    let options = Options {
        format: args.format.unwrap_or(if terminal {
            Format::Pretty
        } else {
            Format::Compact
        }),
        input: args.input,
        framing: args.framing.clone(),
        terminal,
        max_buffer: args.max_buffer,
    };
    let run = filter::run(
        &catalogue,
        &options,
        io::stdin().lock(),
        io::stdout().lock(),
    );
    if let Ok(Outcome { undescribed: u, .. }) = &run
        && u.messages > 0
    {
        warn(&format!(
            "{} message{} came out unchanged, holding bytes the schema does not describe (wire version {}): is a newer schema missing?",
            u.messages,
            if u.messages == 1 { "" } else { "s" },
            u.wire_version
        ));
    }
    if matches!(&run, Ok(o) if o.hex_dump) {
        warn(
            "the input looks like a hex dump, which is not decoded: give the bytes (`xxd -r` for xxd output) or each message as one run of hex",
        );
    }
    match run {
        Ok(outcome) if args.strict && outcome.unrecognised > 0 => {
            let what = match outcome.input {
                Input::Lines => "lines with nothing decoded",
                Input::Bin | Input::Auto => "bytes not recognised",
            };
            warn(&format!("--strict: {} {what}", outcome.unrecognised));
            ExitCode::from(1)
        }
        Ok(_) => ExitCode::SUCCESS,
        // The reader went away (`| head`): not an error.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            warn(&e.to_string());
            ExitCode::from(2)
        }
    }
}

/// Diagnostics go to stderr only; if stderr is gone there is nowhere left.
/// File names and schema text in them are untrusted: every control
/// character is escaped, newlines too, so one message is one line and cannot
/// forge another.
fn warn(message: &str) {
    let escaped: String = message
        .chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect();
    let _ = writeln!(io::stderr(), "sbe-inspect: {escaped}");
}

/// `Break` holds a text to print in place of a run.
fn parse(
    mut it: impl Iterator<Item = OsString>,
) -> Result<ControlFlow<&'static str, Args>, String> {
    let mut args = Args {
        sources: Vec::new(),
        schema: SchemaOptions::default(),
        format: None,
        input: Input::Auto,
        framing: None,
        strict: false,
        max_buffer: DEFAULT_MAX_BUFFER,
        allow_http: false,
        offline: false,
    };
    while let Some(arg) = it.next() {
        let Some(text) = arg.to_str().filter(|t| t.starts_with('-')) else {
            args.sources.push(arg);
            continue;
        };
        let (flag, inline) = match text.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (text, None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| it.next().and_then(|v| v.into_string().ok()))
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "-h" | "--help" => return Ok(ControlFlow::Break(USAGE)),
            "-V" | "--version" => return Ok(ControlFlow::Break(VERSION)),
            "--format" => {
                args.format = Some(match value()?.as_str() {
                    "pretty" => Format::Pretty,
                    "compact" => Format::Compact,
                    "json" => Format::Json,
                    other => return Err(format!("unknown --format {other:?}")),
                });
            }
            "--input" => {
                args.input = match value()?.as_str() {
                    "auto" => Input::Auto,
                    "bin" => Input::Bin,
                    "lines" => Input::Lines,
                    other => return Err(format!("unknown --input {other:?}")),
                };
            }
            "--framing" => {
                let name = value()?;
                args.framing = if name == "auto" {
                    None
                } else {
                    Some(
                        filter::parse_framing(&name)
                            .ok_or_else(|| format!("unknown --framing {name:?}"))?,
                    )
                };
            }
            "--max-buffer" => {
                let text = value()?;
                args.max_buffer = text
                    .parse()
                    .ok()
                    .filter(|&n: &usize| n > 0)
                    .ok_or_else(|| format!("--max-buffer {text:?} is not a positive number"))?;
            }
            "--strict" if inline.is_none() => args.strict = true,
            "--lenient" if inline.is_none() => args.schema.lenient = true,
            "--schema-dir" if args.schema.dir.is_none() => {
                args.schema.dir = Some(PathBuf::from(value()?));
            }
            "--recursive" if inline.is_none() => args.schema.recursive = true,
            "--glob" if args.schema.glob.is_none() => args.schema.glob = Some(value()?),
            "--allow-http" if inline.is_none() => args.allow_http = true,
            "--offline" if inline.is_none() => args.offline = true,
            _ => return Err(format!("unknown option {text:?}")),
        }
    }
    if args.schema.dir.is_none() {
        if args.schema.recursive || args.schema.glob.is_some() {
            return Err("--recursive and --glob require --schema-dir".into());
        }
        if args.sources.is_empty() {
            return Err("no schema given".into());
        }
    }
    Ok(ControlFlow::Continue(args))
}

/// A source that names a URL rather than a file.
fn url_of(source: &OsStr) -> Option<&str> {
    source.to_str().filter(|s| s.contains("://"))
}

/// A regular file whose first character is not XML's `<`: message bytes given
/// where a schema goes.
fn is_data(source: &OsStr) -> bool {
    use std::io::Read as _;
    let mut start = Vec::new();
    std::fs::metadata(source).is_ok_and(|m| m.is_file())
        && std::fs::File::open(source)
            .and_then(|f| f.take(64).read_to_end(&mut start))
            .is_ok()
        && start
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(&start)
            .trim_ascii_start()
            .first()
            .is_some_and(|&b| b != b'<')
}

fn load(args: &Args) -> Result<Catalogue, CatalogueError> {
    let mut builder = Catalogue::builder().lenient(args.schema.lenient);
    for source in &args.sources {
        builder = match url_of(source) {
            Some(url) => load_url(builder, url, args)?,
            None => builder.path(source)?,
        };
        for warning in builder.take_warnings() {
            warn(&format!("warning: {warning}"));
        }
    }
    if let Some(dir) = &args.schema.dir {
        let result = builder.add_directory(
            dir,
            args.schema.recursive,
            args.schema.glob.as_deref(),
            |path, result| match result {
                Ok(()) => warn(&format!("loaded {}", path.display())),
                Err(error) => warn(&format!("skipped {error}")),
            },
        );
        for warning in builder.take_warnings() {
            warn(&format!("warning: {warning}"));
        }
        result?;
    }
    builder.build()
}

#[cfg(feature = "http")]
fn load_url(
    builder: CatalogueBuilder,
    url: &str,
    args: &Args,
) -> Result<CatalogueBuilder, CatalogueError> {
    let fetch = ergo_sbe_inspect::Fetch {
        allow_http: args.allow_http,
        offline: args.offline,
        cache_dir: cache_dir(args.offline),
        ..ergo_sbe_inspect::Fetch::default()
    };
    builder.url(url, &fetch)
}

#[cfg(not(feature = "http"))]
fn load_url(
    _builder: CatalogueBuilder,
    url: &str,
    _args: &Args,
) -> Result<CatalogueBuilder, CatalogueError> {
    Err(CatalogueError::Unsupported {
        name: url.to_string(),
        reason: "this sbe-inspect was built without the `http` feature".into(),
    })
}

/// `$XDG_CACHE_HOME/sbe-inspect`, else `$HOME/.cache/sbe-inspect`; created
/// when online. A cache that cannot be made is a notice, not a failure.
#[cfg(feature = "http")]
fn cache_dir(offline: bool) -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".cache")))?;
    let dir = base.join("sbe-inspect");
    if !offline && let Err(e) = std::fs::create_dir_all(&dir) {
        warn(&format!("no schema cache at {}: {e}", dir.display()));
        return None;
    }
    Some(dir)
}

/// The error, with the flag that changes it where there is one.
fn explain(e: &CatalogueError) -> String {
    #[cfg(feature = "http")]
    if let CatalogueError::Fetch {
        source: ergo_sbe_inspect::FetchError::PlainHttp,
        ..
    } = e
    {
        return format!("{e} (pass --allow-http)");
    }
    e.to_string()
}
