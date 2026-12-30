//! A file changes while the tool reads it (safety row 10): cut short, shrunk,
//! replaced by rename, overwritten with garbage or zeros. The tool reads what
//! is there or says it could not; it is never killed by a signal (a mapped
//! file that shrinks raises SIGBUS), never panics and never aborts.
//!
//! Each case runs the command many times against a file that a second thread
//! keeps changing and putting back, and counts the runs that ended badly.

#![cfg(all(feature = "cli", unix))]

mod common;

use std::os::unix::fs::FileExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::{Built, Monitor, now_ms, read};

/// What happens to the file, again and again.
#[derive(Clone, Debug)]
enum Change {
    /// Cut to this many bytes (the file grows back as zeros).
    Cut(u64),
    /// Another file of these bytes renamed over it.
    Replace(Vec<u8>),
    /// These bytes written over its start, in place.
    Fill(Vec<u8>),
}

/// `n` bytes that look like nothing in particular, the same each time.
fn garbage(n: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15_u64;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[0]
        })
        .collect()
}

/// The ways to change a file of `len` bytes.
fn changes(len: usize) -> Vec<Change> {
    let half = u64::try_from(len / 2).unwrap_or(0);
    vec![
        Change::Cut(0),
        Change::Cut(100),
        Change::Cut(4096.min(half)),
        Change::Cut(half),
        Change::Replace(garbage(100)),
        Change::Replace(vec![0; len]),
        Change::Replace(garbage(len)),
        Change::Fill(vec![0; len]),
        Change::Fill(garbage(len)),
    ]
}

/// Change `path` as `change` says, and put `original` back, until `stop`.
fn churn(path: &Path, change: &Change, original: &[u8], stop: &AtomicBool) {
    let tmp = path.with_extension("churn");
    let full = u64::try_from(original.len()).unwrap_or(0);
    while !stop.load(Ordering::Relaxed) {
        match change {
            Change::Cut(to) => {
                if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
                    let _ = f.set_len(*to);
                }
            }
            Change::Replace(bytes) => {
                if std::fs::write(&tmp, bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, path);
                }
            }
            Change::Fill(bytes) => {
                if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
                    let _ = f.write_all_at(bytes, 0);
                }
            }
        }
        std::thread::yield_now();
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
            let _ = f.set_len(full);
            let _ = f.write_all_at(original, 0);
        }
        std::thread::yield_now();
    }
    let _ = std::fs::remove_file(&tmp);
    if let Ok(f) = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
    {
        let _ = f.set_len(full);
        let _ = f.write_all_at(original, 0);
    }
}

/// How a run that ended badly ended: by a signal, by a panic (101) or by a
/// status the tool never exits with.
fn bad_end(out: &std::process::Output) -> Option<String> {
    if let Some(signal) = out.status.signal() {
        return Some(format!("signal {signal}"));
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("panicked") {
        return Some(format!("panic: {}", stderr.lines().next().unwrap_or("")));
    }
    match out.status.code() {
        Some(0..=2) => None,
        other => Some(format!("status {other:?}")),
    }
}

/// Run `command` against `file` under every [`Change`], and name the runs
/// that ended badly.
fn survives(file: &Path, command: impl Fn() -> Command + Sync) -> std::io::Result<Vec<String>> {
    let original = std::fs::read(file)?;
    let mut bad = Vec::new();
    for change in changes(original.len()) {
        let stop = Arc::new(AtomicBool::new(false));
        let churner = {
            let (file, change, original, stop) = (
                file.to_owned(),
                change.clone(),
                original.clone(),
                Arc::clone(&stop),
            );
            std::thread::spawn(move || churn(&file, &change, &original, &stop))
        };
        // Health reads twice, one second apart. Give each reader at most
        // three runs so all 25 fit in three rounds without cutting the
        // interval or dropping trials on a busy host.
        let mut trials = [const { Ok(None) }; 25];
        std::thread::scope(|scope| {
            for (reader, runs) in trials.chunks_mut(3).enumerate() {
                let home = common::state_home().join(reader.to_string());
                let command = &command;
                scope.spawn(move || {
                    for run in runs {
                        *run = command()
                            .env("XDG_STATE_HOME", &home)
                            .output()
                            .map(|out| bad_end(&out));
                    }
                });
            }
        });
        stop.store(true, Ordering::Relaxed);
        churner
            .join()
            .map_err(|_| std::io::Error::other("file churner panicked"))?;
        for run in trials {
            if let Some(why) = run? {
                bad.push(format!("{change:?}: {why}"));
            }
        }
    }
    // Whatever the changes left, the file is as it was.
    assert_eq!(
        std::fs::read(file)?,
        original,
        "{} was not put back",
        file.display()
    );
    Ok(bad)
}

fn tool(dir: &Path, args: &[&str]) -> Command {
    let mut command = common::ergo_aeron_tools();
    command.arg("--aeron-dir").arg(dir).args(args);
    command
}

#[test]
fn a_reader_that_cannot_start_is_not_a_successful_trial() -> TestResult {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("change-launch");
    std::fs::write(&file, b"original")?;
    let attempts = AtomicUsize::new(0);
    let result = survives(&file, || {
        if attempts.fetch_add(1, Ordering::Relaxed) == 24 {
            Command::new(file.join("missing"))
        } else {
            Command::new("true")
        }
    });
    assert_eq!(std::fs::read(&file)?, b"original");
    assert_eq!(attempts.load(Ordering::Relaxed), 25);
    assert!(result.is_err(), "the last reader never ran");
    Ok(())
}

#[test]
fn a_cnc_file_that_changes_while_it_is_read_never_kills_the_tool() -> TestResult {
    let fx = Fixture::start("change-cnc")?;
    let dir = fx.frozen("change-cnc-copy")?;
    for args in [
        &["snapshot"][..],
        &["counters"],
        &["errors"],
        &["driver"],
        &["health"],
        &["streams"],
    ] {
        let bad = survives(&dir.join("cnc.dat"), || tool(&dir, args))?;
        assert!(bad.is_empty(), "{args:?}: {bad:?}");
    }
    Ok(())
}

#[test]
fn a_loss_report_that_changes_while_it_is_read_never_kills_the_tool() -> TestResult {
    let fx = Fixture::start("change-loss")?;
    let dir = fx.frozen("change-loss-copy")?;
    for args in [&["loss"][..], &["snapshot"], &["health"]] {
        let bad = survives(&dir.join("loss-report.dat"), || tool(&dir, args))?;
        assert!(bad.is_empty(), "{args:?}: {bad:?}");
    }
    Ok(())
}

/// The terminal UI reads the same way on every refresh: whatever happens to
/// the file, a refresh gives a snapshot or an error for the status line, and
/// the screen draws.
#[test]
fn the_terminal_ui_refresh_survives_a_file_that_changes() -> TestResult {
    let fx = Fixture::start("change-tui")?;
    let dir = fx.frozen("change-tui-copy")?;
    for file in ["cnc.dat", "loss-report.dat"] {
        let path = dir.join(file);
        let original = std::fs::read(&path)?;
        for change in changes(original.len()) {
            let stop = Arc::new(AtomicBool::new(false));
            let churner = {
                let (path, change, original, stop) = (
                    path.clone(),
                    change.clone(),
                    original.clone(),
                    Arc::clone(&stop),
                );
                std::thread::spawn(move || churn(&path, &change, &original, &stop))
            };
            let mut monitor = Monitor::new(Built::linked());
            for _ in 0..60 {
                match read(&dir, now_ms()) {
                    Ok(s) => monitor.update(s),
                    Err(e) => monitor.failed(e.to_string()),
                }
                let _ = monitor.screen().table.render();
            }
            stop.store(true, Ordering::Relaxed);
            let _ = churner.join();
        }
    }
    Ok(())
}

/// A log of three 64 KiB terms of 1 KiB frames, in `dir`.
fn log_file(dir: &Path) -> std::io::Result<PathBuf> {
    const TERM: usize = 64 << 10;
    const FRAME: usize = 1056;
    std::fs::create_dir_all(dir)?;
    let mut bytes = vec![0_u8; 3 * TERM + 4096];
    for term in 0..3 {
        for n in 0..TERM / FRAME {
            let at = term * TERM + n * FRAME;
            bytes[at..at + 4].copy_from_slice(&1056_i32.to_le_bytes());
            bytes[at + 6] = 1;
        }
    }
    let meta = 3 * TERM;
    for (off, v) in [
        (268, 32),
        (272, 1408),
        (276, 65536),
        (280, 4096),
        (284, 32768),
    ] {
        bytes[meta + off..meta + off + 4].copy_from_slice(&i32::to_le_bytes(v));
    }
    let path = dir.join("changing.logbuffer");
    std::fs::write(&path, bytes)?;
    Ok(path)
}

#[test]
fn a_term_log_that_changes_while_it_is_read_never_kills_the_tool() -> TestResult {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("change-log");
    let path = log_file(&dir)?;
    for extra in [&["--format", "json"][..], &["--dump-all"]] {
        let bad = survives(&path, || {
            let mut c = common::ergo_aeron_tools();
            c.arg("log").arg("--file").arg(&path).args(extra);
            c
        })?;
        assert!(bad.is_empty(), "{extra:?}: {bad:?}");
    }
    Ok(())
}

/// A copy of the archive fixture in a scratch directory of its own.
fn archive_copy(name: &str) -> std::io::Result<PathBuf> {
    let to = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("change-archive-{name}"));
    std::fs::create_dir_all(&to)?;
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/archive/fixture");
    for e in std::fs::read_dir(from)? {
        let e = e?;
        std::fs::write(to.join(e.file_name()), std::fs::read(e.path())?)?;
    }
    Ok(to)
}

#[test]
fn an_archive_directory_that_changes_while_it_is_read_never_kills_the_tool() -> TestResult {
    let dir = archive_copy("files")?;
    let mut names: Vec<_> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.file_name()))
        .collect();
    names.sort();
    assert!(!names.is_empty(), "the archive fixture is empty");
    for name in names {
        let file = dir.join(&name);
        if !file.is_file() {
            continue;
        }
        for args in [&[][..], &["dump"], &["verify"]] {
            let bad = survives(&file, || {
                let mut c = common::ergo_aeron_tools();
                c.arg("--archive-dir")
                    .arg(&dir)
                    .arg("archive-dir")
                    .args(args);
                c
            })?;
            assert!(bad.is_empty(), "{name:?} {args:?}: {bad:?}");
        }
    }
    Ok(())
}
