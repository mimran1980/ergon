//! T17: what the `ergo-aeron` chapters show (`book/src/ergo-aeron/`) is these
//! files, compared with the checked-in copies after this test rebuilds them
//! from a hand-built driver read: the command outputs are what the command
//! line's own code (`cli::run_with`) prints for it, the rest come from the
//! tab, key and help tables and the terminal's drawing. A tab,
//! key, flag or column that changes fails here until the files are
//! regenerated with `ERGO_AERON_BLESS=1`.

#![cfg(feature = "tui")]

mod common;

use std::fmt::Write as _;
use std::path::PathBuf;

use clap::{CommandFactory, Parser};
use common::{BUILT, TestResult, healthy, position, set};
use ergo_aeron_tools::cli::{Args, run_with};
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, KEYS, Monitor, Snapshot, TABS};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/book")
}

/// Compare `text` with the checked-in `name`, or rewrite it when blessing.
fn check(name: &str, text: &str) -> TestResult {
    let path = dir().join(name);
    if std::env::var_os("ERGO_AERON_BLESS").is_some() {
        std::fs::create_dir_all(dir())?;
        std::fs::write(&path, text)?;
        return Ok(());
    }
    let want = std::fs::read_to_string(&path)
        .map_err(|e| format!("{}: {e} (run with ERGO_AERON_BLESS=1)", path.display()))?;
    assert_eq!(
        text, want,
        "{name} changed: check it, then run with ERGO_AERON_BLESS=1"
    );
    Ok(())
}

/// A driver with one IPC stream held by a slow subscriber, a network
/// publication with a spy, and one rising watched counter.
fn sample() -> (Snapshot, Snapshot) {
    let mut before = healthy(1_764_400_000_000);
    let ipc = (77, 1001);
    let udp = (5, 2002);
    let ch = "aeron:udp?endpoint=10.0.0.1:40123";
    let spy = format!("aeron-spy:{ch}");
    before.counters.extend([
        position(50, 1, 5, ipc, "aeron:ipc?term-length=65536", 98_304),
        position(51, 12, 5, ipc, "aeron:ipc?term-length=65536", 97_920),
        position(52, 4, 7, ipc, "aeron:ipc", 65_536),
        position(53, 4, 9, ipc, "aeron:ipc", 97_920),
        position(60, 1, 11, udp, ch, 1_179_648),
        position(61, 12, 11, udp, ch, 1_048_576),
        position(62, 2, 11, udp, ch, 1_046_528),
        position(63, 9, 11, udp, ch, 1_179_648),
        position(64, 4, 13, udp, &spy, 1_040_384),
    ]);
    set(&mut before, 0, 1_046_528);
    let mut now = before.clone();
    now.taken_ms += 1_000;
    now.driver.heartbeat_ms += 1_000;
    set(&mut now, 0, 1_048_576);
    set(&mut now, 18, 3);
    (before, now)
}

#[test]
fn the_parity_and_key_tables() -> TestResult {
    let mut parity =
        String::from("| Tab | Subcommand | Aeron 1.54.3 tool | Shows |\n|---|---|---|---|\n");
    for t in TABS {
        writeln!(
            parity,
            "| {} | `{}` | {} | {} |",
            t.title, t.subcommand, t.aeron_tool, t.about
        )?;
    }
    check("parity.md", &parity)?;
    // The commands that are not tabs: the log inspector and the actions.
    let mut tools = String::from(
        "| Command | Aeron 1.54.3 tool | Access | Needs `--confirm` | What it does |\n|---|---|---|---|---|\n",
    );
    // What each write changes on disk and whether it can be undone (T17).
    let mut writes = String::from(
        "| Action | Reversible | Creates | Deletes | Frees | Grows |\n|---|---|---|---|---|---|\n",
    );
    let yes_no = |yes| if yes { "yes" } else { "no" };
    for a in std::iter::once(&ergo_aeron_tools::log::LOG).chain(&ergo_aeron_tools::ACTIONS) {
        let forms: Vec<&str> = a.tokens.iter().map(|t| t.form()).collect();
        let confirm = if a.access == ergo_aeron_tools::Access::Write {
            format!("the {} {}", a.target, forms.join(" or "))
        } else {
            "no".to_owned()
        };
        writeln!(
            tools,
            "| `{}` | {} | {:?} | {} | {} |",
            a.name(),
            a.aeron_tool,
            a.access,
            confirm,
            a.about
        )?;
        if a.access == ergo_aeron_tools::Access::Write {
            writeln!(
                writes,
                "| `{}` | {} | {} | {} | {} | {} |",
                a.name(),
                yes_no(a.reversible),
                yes_no(a.creates),
                a.deletes,
                a.frees,
                a.grows
            )?;
        }
    }
    check("tools.md", &tools)?;
    check("writes.md", &writes)?;
    let mut keys = String::from("| Action | Vim | Plain |\n|---|---|---|\n");
    for b in KEYS {
        let vim: Vec<String> = b
            .vim
            .iter()
            .map(|seq| format!("`{}`", seq.iter().map(|k| k.name()).collect::<String>()))
            .collect();
        let plain: Vec<String> = b.plain.iter().map(|k| format!("`{}`", k.name())).collect();
        writeln!(
            keys,
            "| {} | {} | {} |",
            b.help,
            vim.join(" "),
            plain.join(" ")
        )?;
    }
    check("keys.md", &keys)
}

#[test]
fn the_command_line_help() -> TestResult {
    check("help.txt", &Args::command().render_help().to_string())
}

/// What `ergo-aeron <words>` prints on a terminal, given a driver that
/// answers with `reads`, one per read the command makes: the command line's
/// own code path, not the core's tables called by hand. It must exit with
/// `want`.
fn command_line(
    words: &[&str],
    reads: Vec<Snapshot>,
    want: i32,
) -> Result<String, Box<dyn std::error::Error>> {
    let args = Args::try_parse_from(std::iter::once("ergo-aeron").chain(words.iter().copied()))?;
    let command = args.command.as_ref().ok_or("no subcommand")?;
    let mut reads = reads.into_iter();
    let mut out = Vec::new();
    let status = run_with(&args, command, &mut out, true, || {
        reads.next().ok_or_else(|| {
            ergo_aeron_tools::Error::Aeron("the command read more than the test gave it".into())
        })
    })?;
    assert_eq!(status, want, "{words:?}");
    Ok(format!(
        "$ ergo-aeron {}\n{}",
        words.join(" "),
        String::from_utf8(out)?
    ))
}

#[test]
fn every_tab_as_a_table() -> TestResult {
    let (before, now) = sample();
    check(
        "streams.txt",
        &command_line(&["streams", "--format", "table"], vec![now.clone()], 0)?,
    )?;
    // One run has no read before it, so every rate is `-`.
    check(
        "counters.txt",
        &command_line(
            &["counters", "--stream", "1001", "--format", "table"],
            vec![now.clone()],
            0,
        )?,
    )?;
    // `health` is two reads, `--between` (default 1000 ms) apart; ALARM exits 1.
    check(
        "health.txt",
        &command_line(&["health", "--format", "table"], vec![before, now], 1)?,
    )
}

/// `ergo-aeron messages` on a real driver whose IPC stream 1001 holds two
/// car messages (kept by a subscriber that has not polled), run as the
/// built binary, in the compact format and as counts per type.
#[test]
fn the_messages_command() -> TestResult {
    use std::time::Duration;
    let root = env!("CARGO_MANIFEST_DIR");
    let fx = common::driver::Fixture::start("book-messages")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let none = rusteron_client::Handlers::NONE;
    let _sub = aeron.add_subscription(uri, 1001, none, none, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, 1001, Duration::from_secs(5))?;
    let car = std::fs::read(format!("{root}/../sbe/inspect/tests/book/car.bin"))?;
    for _ in 0..2 {
        while p.offer(&car).is_err() {}
    }
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value >= 320))?;
    let dir = fx.dir.display().to_string();
    let schema = format!("{root}/../sbe/tests/fixtures/schemas/car.xml");
    let out = common::ergo_aeron()
        .args([
            "messages",
            "--aeron-dir",
            &dir,
            "--stream",
            "1001",
            "--schema",
            &schema,
        ])
        .args(["--format", "compact"])
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = format!(
        "$ ergo-aeron messages --stream 1001 --schema car.xml --format compact\n{}",
        String::from_utf8(out.stdout)?
    );
    check("messages.txt", &text)
}

/// `ergo-aeron log` on a copy of a real driver's log: an IPC stream with
/// its session and term ids pinned in the channel, so the output repeats,
/// holding two car messages. The copy has a relative name, so no local
/// path reaches the book.
#[test]
fn the_log_command() -> TestResult {
    use std::time::Duration;
    let root = env!("CARGO_MANIFEST_DIR");
    let fx = common::driver::Fixture::start("book-log")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536|session-id=77|init-term-id=0|term-id=0|term-offset=0";
    let none = rusteron_client::Handlers::NONE;
    let _sub = aeron.add_subscription(c"aeron:ipc", 1001, none, none, Duration::from_secs(5))?;
    let p = aeron.add_exclusive_publication(uri, 1001, Duration::from_secs(5))?;
    let car = std::fs::read(format!("{root}/../sbe/inspect/tests/book/car.bin"))?;
    for _ in 0..2 {
        while p.offer(&car).is_err() {}
    }
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value >= 320))?;
    let log = std::fs::read_dir(fx.dir.join("publications"))?
        .next()
        .ok_or("no publication log")??
        .path();
    let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-book-log");
    std::fs::create_dir_all(&scratch)?;
    std::fs::copy(&log, scratch.join("stream-1001.logbuffer"))?;
    let words = [
        "log",
        "--file",
        "stream-1001.logbuffer",
        "--dump",
        "16",
        "--format",
        "table",
    ];
    let out = common::ergo_aeron()
        .args(words)
        .current_dir(&scratch)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = format!(
        "$ ergo-aeron {}\n{}",
        words.join(" "),
        String::from_utf8(out.stdout)?
    );
    check("log.txt", &text)
}

/// The Messages tab on three car messages and one no schema reads, the
/// second car's preview open and searched for `speed: \d+`.
#[test]
fn the_messages_screen() -> TestResult {
    let root = env!("CARGO_MANIFEST_DIR");
    let car = std::fs::read(format!("{root}/../sbe/inspect/tests/book/car.bin"))?;
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .path(format!("{root}/../sbe/tests/fixtures/schemas/car.xml"))?
        .build()?;
    let (before, _) = sample();
    let mut m = Monitor::new(BUILT).with_schemas(std::sync::Arc::new(catalogue));
    m.update(before);
    m.tapped("stream 1001 session 77 aeron:ipc?term-length=65536 (publication)".into());
    let at = TABS
        .iter()
        .position(|t| t.tab == ergo_aeron_tools::Tab::Messages)
        .ok_or("no Messages tab")?;
    m.apply(Action::SelectTab(at));
    let payloads = [car.clone(), vec![0xca, 0xfe, 0x00, 0x01], car.clone(), car];
    let messages = payloads
        .iter()
        .enumerate()
        .map(|(i, b)| ergo_aeron_tools::tap::Captured {
            position: 160 * i64::try_from(i).unwrap_or(0),
            session_id: 77,
            stream_id: 1001,
            bytes: b.clone(),
        })
        .collect();
    let batch = ergo_aeron_tools::tap::Batch {
        messages,
        ..ergo_aeron_tools::tap::Batch::default()
    };
    m.take(batch, 1_764_400_000_250);
    m.apply(Action::Top);
    m.apply(Action::Down);
    m.apply(Action::Down);
    m.apply(Action::Open);
    m.apply(Action::Search);
    for c in "speed: \\d+".chars() {
        m.key(ergo_aeron_tools::Key::Char(c));
    }
    m.key(ergo_aeron_tools::Key::Enter);
    let (width, height) = (150, 20);
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..height {
        let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
        writeln!(text, "{}", line.trim_end())?;
    }
    check("screen-messages.txt", &text)
}

#[test]
fn the_streams_screen() -> TestResult {
    let (before, now) = sample();
    let mut m = Monitor::new(BUILT);
    m.update(before);
    m.update(now);
    m.apply(Action::SelectTab(1));
    let (width, height) = (176, 8);
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..height {
        let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
        writeln!(text, "{}", line.trim_end())?;
    }
    check("screen-streams.txt", &text)
}

#[test]
fn the_guarded_viewer_channel() -> TestResult {
    use ergo_aeron_tools::embedded::viewer_channel;
    let mut text = String::new();
    for typed in [
        "aeron:udp?endpoint=192.0.2.10:40456|control=192.0.2.1:40457",
        "aeron:udp?endpoint=192.0.2.10:40456|control=192.0.2.1:40457|reliable=true|tether=true|gtag=7",
        "aeron:udp?endpoint=224.0.1.1:40456|interface=192.0.2.10|fc=min",
        "aeron:ipc",
    ] {
        writeln!(text, "typed:   {typed}")?;
        match viewer_channel(typed, None) {
            Ok(joined) => writeln!(text, "joined:  {joined}")?,
            Err(why) => writeln!(text, "refused: {why}")?,
        }
        writeln!(text)?;
    }
    check("viewer-channel.txt", &text)
}

#[test]
fn the_history_command() -> TestResult {
    use ergo_aeron_tools::history::{Entry, History, Kind};
    let state = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("book-history");
    let file = state.join("ergo-aeron").join("history.json");
    let mut h = History::load(&file);
    h.clear();
    let entry = |kind, value: &str, stream, schemas: &[&str], at_ms| Entry {
        kind,
        value: value.into(),
        stream,
        schemas: schemas.iter().map(|s| (*s).to_owned()).collect(),
        at_ms,
    };
    h.remember(entry(
        Kind::AeronDir,
        "/dev/shm/aeron",
        None,
        &[],
        1_764_400_000_000,
    ));
    // Relative to the repository root, where the command runs.
    let car = "sbe/tests/fixtures/schemas/car.xml";
    h.remember(entry(
        Kind::Schema,
        "schemas/old.xml",
        None,
        &[],
        1_764_400_000_500,
    ));
    h.remember(entry(Kind::Schema, car, None, &[], 1_764_400_001_000));
    h.remember(entry(
        Kind::Stream,
        "/dev/shm/aeron",
        Some(1001),
        &[car],
        1_764_400_001_000,
    ));
    h.remember(entry(
        Kind::Channel,
        "aeron:udp?endpoint=192.0.2.10:40456|control=192.0.2.1:40457",
        Some(2002),
        &[car],
        1_764_400_002_000,
    ));
    h.save();
    let out = common::ergo_aeron()
        .env("XDG_STATE_HOME", &state)
        .current_dir(format!("{}/..", env!("CARGO_MANIFEST_DIR")))
        .args(["history", "--format", "table"])
        .output()?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    check("history.txt", &String::from_utf8(out.stdout)?)
}

/// The archive chapter's outputs: the binary on the Java-made fixture
/// archive (`tests/archive/fixture/`), named `fixture` from its parent so no
/// absolute path is printed, and recording lag from a hand-built read.
#[test]
fn the_archive_outputs() -> TestResult {
    let archive = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/archive");
    for (name, args) in [
        ("archive-dir.txt", &[][..]),
        (
            "archive-dump.txt",
            &["dump", "--limit", "2", "--dump", "16"],
        ),
        ("archive-verify.txt", &["verify"]),
    ] {
        let out = common::ergo_aeron()
            .current_dir(&archive)
            .args(["--archive-dir", "fixture", "archive-dir"])
            .args(args)
            .args(["--format", "table"])
            .output()?;
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        check(name, &String::from_utf8(out.stdout)?)?;
    }
    let mut s = healthy(1_764_400_000_000);
    s.counters.extend([
        position(70, 12, 21, (88, 3001), "aeron:ipc", 1_310_720),
        ergo_aeron_tools::Counter {
            id: 71,
            type_id: 100,
            value: 1_277_952,
            label: "rec-pos: 7 88 3001 aeron:ipc - archiveId=42".into(),
            stream: None,
        },
    ]);
    let mut text =
        ergo_aeron_tools::archive_dir::fixed_header(&ergo_aeron_tools::archive::LAG_COLUMNS);
    text.push('\n');
    for l in ergo_aeron_tools::archive::lags(&s) {
        text.push_str(&ergo_aeron_tools::archive::lag_line(&l));
        text.push('\n');
    }
    check("recording-lag.txt", &text)
}
