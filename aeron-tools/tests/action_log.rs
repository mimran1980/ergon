//! The write gate and its action log: every write needs the gate's approval
//! and an intent line on disk first; every refusal sends nothing and writes
//! nothing; one intent and one result line per approved attempt.
//!
//! Every driver here is a throwaway one this test starts in its own
//! directory, and every command names that directory and its own log.

#![cfg(all(feature = "cli", unix))]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::action_log::{self, Logged};
use ergo_aeron_tools::actions::{
    Outcome, TERMINATE, Target, Terminate, TokenKind, request_termination, terminate,
};
use ergo_aeron_tools::snapshot::{Pulse, pulse};
use ergo_aeron_tools::{ActionInfo, Refusal, gate};

/// A throwaway driver that allows termination; the count says how many
/// requests reached it.
fn allowing(name: &str) -> Result<(Fixture, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let asked = Arc::new(AtomicUsize::new(0));
    let hook = Arc::clone(&asked);
    let fx = Fixture::start_with(name, move |ctx| {
        ctx.set_driver_termination_validator(Some(|_: &mut [u8]| true))?;
        ctx.set_driver_termination_hook(Some(move || {
            hook.fetch_add(1, Ordering::SeqCst);
        }))?;
        Ok(())
    })?;
    Ok((fx, asked))
}

fn nobody_was_asked(asked: &AtomicUsize) {
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "a request reached the driver"
    );
}

/// A new, empty scratch directory named after `name`.
fn scratch(name: &str) -> Result<PathBuf, std::io::Error> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("gate-{name}-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

/// The log's lines, each one JSON.
fn lines(log: &Path) -> Result<Vec<serde_json::Value>, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(log)?;
    assert!(text.ends_with('\n'), "{text:?}");
    text.lines()
        .map(|l| serde_json::from_str(l).map_err(Into::into))
        .collect()
}

fn run(args: &[&str]) -> Result<(Option<i32>, String, String), std::io::Error> {
    let out = common::ergo_aeron_tools().args(args).output()?;
    Ok((
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// `driver terminate` on `dir` logging to `log`, plus `extra`.
fn cli(
    dir: &Path,
    log: &Path,
    extra: &[&str],
) -> Result<(Option<i32>, String, String), std::io::Error> {
    let dir = dir.display().to_string();
    let log = log.display().to_string();
    let mut args = vec![
        "driver",
        "terminate",
        "--aeron-dir",
        &dir,
        "--action-log",
        &log,
        "--wait",
        "200",
    ];
    args.extend(extra);
    run(&args)
}

#[test]
fn w11_one_intent_and_one_result_line_per_approved_attempt() -> TestResult {
    // Aeron's default validator denies: the request is sent and unconfirmed.
    let fx = Fixture::start("log-two-lines")?;
    let log = scratch("two-lines")?.join("sub/actions.log");
    let token = pulse(&fx.dir)?.confirm_token();
    let (code, _, err) = cli(&fx.dir, &log, &["--write", "--confirm", &token])?;
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains(&log.display().to_string()), "{err}");
    let got = lines(&log)?;
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0]["phase"], "intent");
    assert_eq!(got[1]["phase"], "result");
    for line in &got {
        assert_eq!(line["action"], "driver terminate");
        assert_eq!(line["target"], token.as_str());
        assert_eq!(line["dir"], fx.dir.display().to_string().as_str());
        assert_eq!(line["attempt"], got[0]["attempt"]);
        assert!(line["at_ms"].as_i64().is_some_and(|t| t > 0), "{line}");
    }
    assert_eq!(got[1]["outcome"], "unconfirmed");
    assert_eq!(std::fs::metadata(&log)?.permissions().mode() & 0o777, 0o600);
    // A second attempt appends; --no-history does not turn the log off.
    let (code, _, err) = cli(
        &fx.dir,
        &log,
        &["--write", "--confirm", &token, "--no-history"],
    )?;
    assert_eq!(code, Some(1), "{err}");
    let again = lines(&log)?;
    assert_eq!(again.len(), 4, "{again:?}");
    assert_eq!(again[..2], got[..], "the earlier lines changed");
    Ok(())
}

#[test]
fn w11_the_default_log_is_under_the_state_directory() -> TestResult {
    let fx = Fixture::start("log-default")?;
    let state = scratch("state")?;
    let token = pulse(&fx.dir)?.confirm_token();
    let dir = fx.dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .args(["driver", "terminate", "--aeron-dir", &dir, "--write"])
        .args(["--confirm", &token, "--wait", "100"])
        .output()?;
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(lines(&state.join("ergo-aeron/actions.log"))?.len(), 2);
    Ok(())
}

#[test]
fn only_an_approved_write_creates_a_log() -> TestResult {
    let (fx, asked) = allowing("log-none")?;
    let log = scratch("none")?.join("actions.log");
    let token = pulse(&fx.dir)?.confirm_token();
    for (extra, code) in [
        (vec![], 2),
        (vec!["--confirm", token.as_str()], 2),
        (vec!["--write"], 2),
        (vec!["--write", "--confirm", "1"], 2),
        (vec!["--dry-run"], 0),
        // A dry run never acts, whatever else is given.
        (vec!["--dry-run", "--write", "--confirm", token.as_str()], 0),
    ] {
        let (got, _, err) = cli(&fx.dir, &log, &extra)?;
        assert_eq!(got, Some(code), "{extra:?}: {err}");
        assert!(!log.exists(), "{extra:?} wrote a log");
    }
    let dir = fx.dir.display().to_string();
    let shown = log.display().to_string();
    let (code, _, err) = run(&["driver", "--aeron-dir", &dir, "--action-log", &shown])?;
    assert_eq!(code, Some(0), "{err}");
    assert!(!log.exists(), "a read wrote a log");
    nobody_was_asked(&asked);
    Ok(())
}

#[test]
fn dry_run_prints_the_prediction_the_token_and_the_command() -> TestResult {
    let (fx, asked) = allowing("log-dry")?;
    let log = scratch("dry")?.join("actions.log");
    let token = pulse(&fx.dir)?.confirm_token();
    let (code, out, err) = cli(&fx.dir, &log, &["--dry-run"])?;
    assert_eq!(code, Some(0), "{err}");
    let command = format!(
        "ergo-aeron-tools driver terminate --aeron-dir {} --action-log {} --write --confirm {token}",
        fx.dir.display(),
        log.display()
    );
    for needle in [
        "DRY RUN (prediction; the driver decides)",
        "DriverTool terminate",
        "reversible: no",
        "deletes: nothing on disk",
        token.as_str(),
        command.as_str(),
    ] {
        assert!(out.contains(needle), "no {needle:?} in {out}");
    }
    // `--write` without `--confirm`: the same, on standard error, exit 2.
    let (code, out2, err) = cli(&fx.dir, &log, &["--write"])?;
    assert_eq!(code, Some(2), "{err}");
    assert!(out2.is_empty(), "{out2}");
    assert!(err.contains("DRY RUN") && err.contains(&command), "{err}");
    nobody_was_asked(&asked);
    Ok(())
}

#[test]
fn wd7_a_log_that_cannot_be_written_refuses_the_action() -> TestResult {
    let (fx, asked) = allowing("log-unwritable")?;
    let token = pulse(&fx.dir)?.confirm_token();
    let dir = scratch("unwritable")?;
    // A directory, a link, a file that is not an action log (the tool must
    // never append to someone's data), a device, and a read-only file.
    let data = dir.join("data.rec");
    std::fs::write(&data, b"\x01\x02 someone's data")?;
    // Private, so it is refused for what it holds and not for its mode.
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o600))?;
    let link = dir.join("link.log");
    std::os::unix::fs::symlink(dir.join("target.log"), &link)?;
    let read_only = dir.join("read-only.log");
    std::fs::write(&read_only, b"")?;
    std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o400))?;
    let under_a_file = data.join("actions.log");
    let before = std::fs::read(&data)?;
    for log in [
        &dir,
        &data,
        &link,
        &read_only,
        &under_a_file,
        &PathBuf::from("/dev/null"),
    ] {
        let (code, out, err) = cli(&fx.dir, log, &["--write", "--confirm", &token])?;
        assert_eq!(code, Some(2), "{}: {out} {err}", log.display());
        assert!(
            err.contains("refused") && err.contains("action log"),
            "{err}"
        );
        assert!(err.contains("nothing was sent"), "{err}");
        assert!(out.is_empty(), "{out}");
    }
    assert_eq!(std::fs::read(&data)?, before);
    assert!(!dir.join("target.log").exists(), "the link was followed");
    // Neither --action-log nor a home to default to.
    let aeron = fx.dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .env_remove("XDG_STATE_HOME")
        .env_remove("HOME")
        .args(["driver", "terminate", "--aeron-dir", &aeron, "--write"])
        .args(["--confirm", &token])
        .output()?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--action-log"), "{err}");
    nobody_was_asked(&asked);
    Ok(())
}

#[test]
fn a_torn_line_does_not_swallow_the_next_one() -> TestResult {
    let fx = Fixture::start("log-torn")?;
    let log = scratch("torn")?.join("actions.log");
    std::fs::write(&log, b"{\"at_ms\":1,\"attempt\":\"torn")?;
    std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o600))?;
    let token = pulse(&fx.dir)?.confirm_token();
    let (code, _, err) = cli(&fx.dir, &log, &["--write", "--confirm", &token])?;
    assert_eq!(code, Some(1), "{err}");
    let text = std::fs::read_to_string(&log)?;
    let all: Vec<&str> = text.lines().collect();
    assert_eq!(all.len(), 3, "{text}");
    assert!(
        serde_json::from_str::<serde_json::Value>(all[1]).is_ok(),
        "{text}"
    );
    Ok(())
}

#[test]
fn a_log_others_can_read_or_write_is_not_appended_to() -> TestResult {
    let (fx, asked) = allowing("log-open-mode")?;
    let token = pulse(&fx.dir)?.confirm_token();
    let dir = scratch("open-mode")?;
    let line = b"{\"at_ms\":1}\n";
    for mode in [0o644, 0o640, 0o620, 0o602] {
        let log = dir.join(format!("{mode:o}.log"));
        std::fs::write(&log, line)?;
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(mode))?;
        let (code, out, err) = cli(&fx.dir, &log, &["--write", "--confirm", &token])?;
        assert_eq!(code, Some(2), "{mode:o}: {out} {err}");
        assert!(err.contains("nothing was sent"), "{err}");
        assert_eq!(std::fs::read(&log)?, line, "{mode:o}");
    }
    nobody_was_asked(&asked);
    Ok(())
}

/// A new log's name is on disk only once its directory is synced: when that
/// cannot be done, nothing is sent. A directory that can be written but not
/// read shows it.
#[test]
fn a_new_log_whose_directory_cannot_be_synced_refuses_the_action() -> TestResult {
    let (fx, asked) = allowing("log-dir-sync")?;
    let token = pulse(&fx.dir)?.confirm_token();
    let dir = scratch("dir-sync")?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o300))?;
    let got = cli(
        &fx.dir,
        &dir.join("actions.log"),
        &["--write", "--confirm", &token],
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let (code, out, err) = got?;
    assert_eq!(code, Some(2), "{out} {err}");
    assert!(err.contains("nothing was sent"), "{err}");
    nobody_was_asked(&asked);
    Ok(())
}

/// A copy of a driver's files made read-only, put back on drop so the
/// scratch can be cleared.
struct ReadOnly(PathBuf);

impl ReadOnly {
    fn make(dir: PathBuf) -> Result<Self, std::io::Error> {
        for entry in std::fs::read_dir(&dir)? {
            std::fs::set_permissions(entry?.path(), std::fs::Permissions::from_mode(0o444))?;
        }
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555))?;
        Ok(Self(dir))
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn w2_each_refusal_is_typed_and_comes_before_any_open_for_write() -> TestResult {
    let fx = Fixture::start_with("log-w2", |ctx| {
        ctx.set_client_liveness_timeout_ns(2_000_000_000)?;
        Ok(())
    })?;
    let frozen = ReadOnly::make(fx.frozen(&format!("w2-{}", std::process::id()))?)?;
    let dir = frozen.0.as_path();
    let p = pulse(dir)?;
    let token = p.confirm_token();
    let log = dir.join("actions.log");
    let restarted = Pulse {
        start_ms: p.start_ms - 1,
        ..p
    };
    let old = restarted.confirm_token();
    let attempt = |write, confirm: Option<&str>, previewed, log: Option<&Path>| {
        let report = terminate(
            &Terminate {
                dir,
                write,
                confirm,
                previewed,
                log,
                wait: Duration::ZERO,
            },
            || false,
            || {},
        );
        assert!(report.log.is_none(), "{report:?}");
        match report.outcome {
            Outcome::Refused(why) => Ok(why),
            other => Err(format!("not refused: {other:?}")),
        }
    };
    let at = Some(log.as_path());
    assert!(matches!(
        attempt(false, Some(&token), p, at)?,
        Refusal::ReadOnly { .. }
    ));
    assert!(matches!(
        attempt(true, None, p, at)?,
        Refusal::NoConfirm { .. }
    ));
    assert!(matches!(
        attempt(true, Some("1"), p, at)?,
        Refusal::Mismatch { .. }
    ));
    // Confirmed against a preview of a driver that is no longer there.
    assert!(matches!(
        attempt(true, Some(&old), restarted, at)?,
        Refusal::Changed { .. }
    ));
    // Everything approved, but no log: no path, or one that cannot be made.
    assert!(matches!(
        attempt(true, Some(&token), p, None)?,
        Refusal::NoLog
    ));
    assert!(matches!(
        attempt(true, Some(&token), p, at)?,
        Refusal::Log { .. }
    ));
    // The copy's heartbeat does not move: past the timeout, nobody to ask.
    std::thread::sleep(Duration::from_millis(2_400));
    assert!(matches!(
        attempt(true, Some(&token), p, at)?,
        Refusal::NotRunning { .. }
    ));
    assert!(!log.exists());
    Ok(())
}

/// A write action of a later phase, as far as the gate is concerned.
const fn other(command: &'static [&'static str], tokens: &'static [TokenKind]) -> ActionInfo {
    ActionInfo {
        command,
        tokens,
        ..TERMINATE
    }
}

#[test]
fn an_approval_for_another_action_or_target_reaches_no_driver() -> TestResult {
    let (fx, asked) = allowing("log-other")?;
    let dir = scratch("other")?;
    let p = pulse(&fx.dir)?;
    let driver = Target::driver(&p);
    let purge = other(&["recording", "purge"], &[TokenKind::Recording]);
    let recording = Target::Recording {
        id: p.pid,
        archive_id: p.start_ms,
    };
    let lookalike = other(&["driver", "reboot"], &[TokenKind::Driver]);
    for (n, (action, target)) in [(purge, recording.clone()), (lookalike, driver.clone())]
        .into_iter()
        .enumerate()
    {
        let approved = gate(&action, true, Some(&target.token()), &target, &fx.dir)?;
        let logged: Logged = action_log::intent(&dir.join(format!("{n}.log")), approved)?;
        let (_, sent) = request_termination(logged);
        assert!(matches!(sent, Err(Refusal::WrongTarget { .. })), "{sent:?}");
    }
    // The gate itself refuses a target of a kind the action does not name,
    // even with that target's own token.
    assert!(matches!(
        gate(
            &TERMINATE,
            true,
            Some(&recording.token()),
            &recording,
            &fx.dir
        ),
        Err(Refusal::WrongTarget { .. })
    ));
    assert!(matches!(
        gate(&purge, true, Some(&driver.token()), &driver, &fx.dir),
        Err(Refusal::WrongTarget { .. })
    ));
    nobody_was_asked(&asked);
    Ok(())
}

/// The directory is part of the approval: the log names it and the request
/// goes there, so neither can be given another one.
#[test]
fn the_log_and_the_request_use_the_approved_directory() -> TestResult {
    let (fx, asked) = allowing("log-approved-dir")?;
    let (_other, other_asked) = allowing("log-another-dir")?;
    let log = scratch("approved-dir")?.join("actions.log");
    let target = Target::driver(&pulse(&fx.dir)?);
    let approved = gate(&TERMINATE, true, Some(&target.token()), &target, &fx.dir)?;
    assert_eq!(approved.dir(), fx.dir);
    let (record, sent) = request_termination(action_log::intent(&log, approved)?);
    sent?;
    record.result("done", "test")?;
    for line in lines(&log)? {
        assert_eq!(line["dir"], fx.dir.display().to_string().as_str());
    }
    // Wait for the driver to take the request, then a little longer for a second.
    let until = Instant::now() + Duration::from_secs(5);
    while asked.load(Ordering::SeqCst) == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(other_asked.load(Ordering::SeqCst), 0);
    Ok(())
}

/// Only the action log makes a [`Logged`], only [`gate`] an approval, and
/// only one source file sends the request: a source scan, so another way
/// round them fails here.
/// Whether `text` holds a way to change a file.
fn writes_a_file(text: &str) -> bool {
    // Opening to write (std, then rustix flags, which may sit on a line of
    // their own), a writable mapping, and changing a file by name or size.
    [
        "OpenOptions",
        "File::create",
        "File::options",
        "fs::write(",
        "OFlags::WRONLY",
        "OFlags::RDWR",
        "OFlags::CREATE",
        "OFlags::APPEND",
        "OFlags::TRUNC",
        "ProtFlags::WRITE",
        "PROT_WRITE",
        "MmapMut",
        "map_mut(",
        "rename(",
        "renameat",
        "remove_file",
        "unlink(",
        "unlinkat",
        "set_len",
        "ftruncate",
        "fs::copy",
    ]
    .iter()
    .any(|w| text.contains(w))
}

/// The files under `src` whose text `found` matches, as paths from `src`.
fn scan(src: &Path, found: fn(&str) -> bool) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut names = Vec::new();
    let mut dirs = vec![src.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                dirs.push(path);
            } else if found(&std::fs::read_to_string(&path)?) {
                names.push(path.strip_prefix(src)?.display().to_string());
            }
        }
    }
    names.sort();
    Ok(names)
}

#[test]
fn the_scan_sees_every_way_to_change_a_file_in_any_directory() -> TestResult {
    let ways = [
        "std::fs::OpenOptions::new()",
        "File::create_new(path)",
        "File::options().write(true)",
        "std::fs::write(path, b)",
        "rustix::fs::open(\n    path,\n    OFlags::WRONLY | OFlags::CLOEXEC,\n    mode,\n)",
        "openat(dir, name, OFlags::RDWR, mode)",
        "open(path, OFlags::CREATE, mode)",
        "open(path, OFlags::APPEND, mode)",
        "open(path, OFlags::TRUNC, mode)",
        "mmap(p, len, ProtFlags::READ | ProtFlags::WRITE, flags, fd, 0)",
        "MmapMut::map_mut(&file)",
        "std::fs::rename(&a, &b)",
        "rustix::fs::renameat(a, b, c, d)",
        "std::fs::remove_file(path)",
        "rustix::fs::unlinkat(dir, name, flags)",
        "file.set_len(0)",
        "rustix::fs::ftruncate(&fd, 0)",
        "std::fs::copy(a, b)",
    ];
    for way in ways {
        assert!(writes_a_file(way), "missed: {way}");
    }
    for reading in [
        "#[serde(rename = \"type\")]",
        "#[serde(rename_all = \"kebab-case\")]",
        "OFlags::RDONLY | OFlags::NOFOLLOW",
        "mmap(p, len, ProtFlags::READ, flags, fd, 0)",
        "File::open(path)",
    ] {
        assert!(!writes_a_file(reading), "not a write: {reading}");
    }
    let src = scratch("scan")?;
    std::fs::create_dir(src.join("bin"))?;
    std::fs::write(src.join("bin/tool.rs"), "std::fs::remove_file(p)")?;
    assert_eq!(scan(&src, writes_a_file)?, ["bin/tool.rs"]);
    Ok(())
}

#[test]
fn one_file_sends_the_request_and_few_open_a_file_for_writing() -> TestResult {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let sends = scan(&src, |text| text.contains("request_driver_termination("))?;
    let writes = scan(&src, writes_a_file)?;
    assert_eq!(sends, ["actions.rs"]);
    // These files are owned by the tool: history, action log, icon cache,
    // the embedded driver's owner mark, and newly created local snapshots.
    assert_eq!(
        writes,
        [
            "action_log.rs",
            "embedded.rs",
            "history.rs",
            "k8s/transfer.rs",
            "style.rs"
        ]
    );
    Ok(())
}
