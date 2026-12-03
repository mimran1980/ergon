//! T15 and `driver terminate` (spec 8.1, 8.5, D11): every write action is
//! refused unless both `--write` and `--confirm ID` are given, the ID
//! repeating the target's; with both, terminate asks the driver to stop
//! through its `CnC` file and reports whether it did.
//!
//! Every driver here is a throwaway one this test starts in its own
//! directory under the test scratch, and every command names that
//! directory: nothing here can reach a driver the test did not start.

#![cfg(feature = "cli")]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::action_log;
use ergo_aeron_tools::actions::{Target, request_termination};
use ergo_aeron_tools::log::LOG;
use ergo_aeron_tools::snapshot::{Pulse, pulse};
use ergo_aeron_tools::{ACTIONS, Access, Refusal, gate, read};

fn run(args: &[&str]) -> Result<std::process::Output, std::io::Error> {
    common::ergo_aeron().args(args).output()
}

/// A throwaway driver whose termination validator allows any request; the
/// flag says whether one arrived (its termination hook ran).
fn allowing(name: &str) -> Result<(Fixture, Arc<AtomicBool>), Box<dyn std::error::Error>> {
    let asked = Arc::new(AtomicBool::new(false));
    let hook = Arc::clone(&asked);
    let fx = Fixture::start_with(name, move |ctx| {
        ctx.set_driver_termination_validator(Some(|_: &mut [u8]| true))?;
        ctx.set_driver_termination_hook(Some(move || hook.store(true, Ordering::SeqCst)))?;
        Ok(())
    })?;
    Ok((fx, asked))
}

#[test]
fn t15_without_write_and_a_matching_confirm_every_action_is_refused() -> TestResult {
    let (fx, asked) = allowing("write-refused")?;
    let dir = fx.dir.display().to_string();
    let p = pulse(&fx.dir)?;
    let token = p.confirm_token();
    let bare_pid = p.pid.to_string();
    let other_start = format!("{}@{}", p.pid, p.start_ms + 1);
    let other_pid = format!("{}@{}", p.pid + 1, p.start_ms);
    // The table the gate reads: a new action is walked here too.
    assert!(!ACTIONS.is_empty());
    for action in ACTIONS.iter().map(|a| a.command) {
        assert!(ACTIONS.iter().all(|a| a.access == Access::Write));
        for (extra, words) in [
            (vec![], "--write"),
            (vec!["--confirm", token.as_str()], "--write"),
            (vec!["--write"], "--confirm"),
            // A bare pid (1 in every container) and a bare 1 are refused,
            // and the refusal prints the token that would be accepted.
            (
                vec!["--write", "--confirm", bare_pid.as_str()],
                "does not match",
            ),
            (vec!["--write", "--confirm", "1"], "does not match"),
            (
                vec!["--write", "--confirm", other_start.as_str()],
                "does not match",
            ),
            (
                vec!["--write", "--confirm", other_pid.as_str()],
                "does not match",
            ),
            (vec!["--write", "--confirm", ""], "does not match"),
        ] {
            let mut args = action.to_vec();
            args.extend(["--aeron-dir", dir.as_str(), "--wait", "100"]);
            args.extend(&extra);
            let out = run(&args)?;
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
            assert!(err.contains("refused"), "{args:?}: {err}");
            assert!(err.contains(words), "{args:?}: {err}");
            if extra.contains(&"--write") {
                assert!(
                    err.contains(&format!("--confirm {token}")),
                    "{args:?}: {err}"
                );
            }
            assert!(out.stdout.is_empty(), "{args:?}");
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !asked.load(Ordering::SeqCst),
        "a refused action reached the driver"
    );
    let s = read(&fx.dir, ergo_aeron_tools::now_ms())?;
    assert!(s.heartbeat_age_ms() < 2_000, "the driver stopped");
    Ok(())
}

/// Every command word path of the command line, subcommands of subcommands
/// included (clap's own `help` left out).
fn command_paths(command: &clap::Command, path: &[String], out: &mut Vec<Vec<String>>) {
    for sub in command.get_subcommands() {
        if sub.get_name() == "help" {
            continue;
        }
        let mut here = path.to_vec();
        here.push(sub.get_name().to_owned());
        out.push(here.clone());
        command_paths(sub, &here, out);
    }
}

/// The commands that only read the driver, a stream's log or the screen: each
/// one a person decided needs no gate. A new subcommand anywhere in the tree
/// is neither here nor in `ACTIONS` until someone decides which it is.
const READS: [&[&str]; 24] = [
    &["counters"],
    &["streams"],
    &["errors"],
    &["loss"],
    &["driver"],
    &["log"],
    &["messages"],
    &["health"],
    &["snapshot"],
    // An archive's control session: read requests only (`archive::READ_REQUESTS`).
    &["recordings"],
    &["recording"],
    &["recording-lag"],
    // A replay to the tool itself: the archive reads, nothing it holds changes.
    &["replay"],
    // An archive directory's files, opened read-only.
    &["archive-dir"],
    &["archive-dir", "describe"],
    &["archive-dir", "describe-all"],
    &["archive-dir", "count-entries"],
    &["archive-dir", "capacity"],
    &["archive-dir", "pid"],
    &["archive-dir", "errors"],
    &["archive-dir", "dump"],
    &["archive-dir", "verify"],
    &["archive-dir", "segments"],
    &["archive-dir", "disk"],
];

/// The commands that write only the tool's own history file under the user's
/// state directory, never a driver, an archive or a log: decided to need no
/// gate, which is for what the tool does to the thing it looks at.
const OWN_FILE: [&[&str]; 2] = [&["history"], &["history", "clear"]];

/// T15, the other way: every command of the whole tree is a gated action or
/// a decided read (or writes only the tool's own history file), so none can
/// skip the gate by being left out of it, however deep it sits.
#[test]
fn t15_every_subcommand_is_a_gated_action_or_a_decided_read() {
    use clap::CommandFactory;
    let mut paths = Vec::new();
    command_paths(&ergo_aeron_tools::cli::Args::command(), &[], &mut paths);
    for path in &paths {
        let words: Vec<&str> = path.iter().map(String::as_str).collect();
        let action = ACTIONS.iter().any(|a| a.command == words.as_slice());
        let read = READS.contains(&words.as_slice());
        let own = OWN_FILE.contains(&words.as_slice());
        assert!(
            u8::from(action) + u8::from(read) + u8::from(own) == 1,
            "`ergo-aeron {}` must be in exactly one of ACTIONS, READS and OWN_FILE (action: {action}, read: {read}, own file: {own})",
            words.join(" ")
        );
    }
    // And no entry names a command that is not there.
    for action in &ACTIONS {
        assert!(
            paths.iter().any(|p| p == action.command),
            "{} is in ACTIONS but not on the command line",
            action.name()
        );
    }
    for words in READS.into_iter().chain(OWN_FILE) {
        assert!(
            paths.iter().any(|p| p == words),
            "{words:?} is in READS or OWN_FILE but not on the command line"
        );
    }
}

#[test]
fn t21_the_gate_on_the_core_alone() -> TestResult {
    let driver = Pulse {
        pid: 42,
        start_ms: 1_700_000_000_000,
        heartbeat_ms: 0,
        client_liveness_timeout_ns: 0,
    };
    let token = "42@1700000000000";
    assert_eq!(driver.confirm_token(), token);
    let driver = Target::driver(&driver);
    assert_eq!(driver.token(), token);
    for action in &ACTIONS {
        let name = action.name();
        assert!(matches!(
            gate(action, false, Some(token), &driver, Path::new("unused")),
            Err(Refusal::ReadOnly { action }) if action == name
        ));
        assert!(matches!(
            gate(action, true, None, &driver, Path::new("unused")),
            Err(Refusal::NoConfirm { token: t, .. }) if t == token
        ));
        // A bare pid or 1 (every container's pid), another start time or
        // pid, odd spacing or zeros, and nothing at all.
        for given in [
            "42",
            "1",
            "1@1700000000000",
            "42@1700000000001",
            "41@1700000000000",
            "042@1700000000000",
            "42@1700000000000 ",
            " 42@1700000000000",
            "42@",
            "@1700000000000",
            "",
        ] {
            assert!(
                matches!(
                    gate(action, true, Some(given), &driver, Path::new("unused")),
                    Err(Refusal::Mismatch { token: t, .. }) if t == token
                ),
                "{given:?}"
            );
        }
        let approved = gate(action, true, Some(token), &driver, Path::new("unused"))?;
        assert_eq!(
            (approved.command(), approved.target()),
            (action.command, &driver)
        );
        // A read has nothing to approve, so it can never yield a token.
        assert!(matches!(
            gate(&LOG, true, Some(token), &driver, Path::new("unused")),
            Err(Refusal::NotAWrite { .. })
        ));
        assert!(matches!(
            gate(&LOG, false, None, &driver, Path::new("unused")),
            Err(Refusal::NotAWrite { .. })
        ));
    }
    Ok(())
}

/// The write itself checks the driver again: an approval for another start
/// time reaches nobody, and the same driver's own approval does.
#[test]
fn a_driver_that_changed_since_the_confirmation_gets_no_request() -> TestResult {
    let (fx, asked) = allowing("write-changed")?;
    let real = pulse(&fx.dir)?;
    let restarted = Pulse {
        start_ms: real.start_ms + 1,
        ..real
    };
    let action = ACTIONS.first().ok_or("no action")?;
    let logs = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("write-changed-{}", std::process::id()));
    let approve = |p: &Pulse, name: &str| {
        let target = Target::driver(p);
        let approved = gate(action, true, Some(&target.token()), &target, &fx.dir)?;
        action_log::intent(&logs.join(name), approved)
    };
    let (_, sent) = request_termination(approve(&restarted, "wrong.log")?);
    let err = sent
        .err()
        .ok_or("a request was sent to a driver that was not the confirmed one")?;
    assert!(
        err.to_string().contains("no longer the one confirmed"),
        "{err}"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !asked.load(Ordering::SeqCst),
        "the request reached the driver"
    );
    // The same driver, confirmed as itself, is asked.
    let (_, sent) = request_termination(approve(&real, "right.log")?);
    sent?;
    let until = Instant::now() + Duration::from_secs(5);
    while !asked.load(Ordering::SeqCst) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        asked.load(Ordering::SeqCst),
        "the confirmed driver was not asked"
    );
    Ok(())
}

#[test]
fn the_embedded_driver_of_the_tool_itself_is_not_written_to() -> TestResult {
    let scratch =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("write-own-{}", std::process::id()));
    std::fs::create_dir(&scratch)?;
    let log = scratch.join("actions.log").display().to_string();
    let own = scratch.join("own").display().to_string();
    let embedded = |extra: &[&str]| -> Result<(Option<i32>, String), std::io::Error> {
        let mut args = vec!["driver", "terminate", "--embedded", "--embedded-dir", &own];
        args.extend(["--write", "--confirm", "1@1", "--action-log", &log]);
        args.extend(extra);
        let out = run(&args)?;
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        Ok((out.status.code(), err))
    };
    // Its own driver, whether or not --aeron-dir names the same directory:
    // refused, and no token for it is offered.
    for extra in [&[][..], &["--aeron-dir", &own][..]] {
        let (code, err) = embedded(extra)?;
        assert_eq!(code, Some(2), "{err}");
        assert!(err.contains("no writes to the tool's own"), "{err}");
        assert!(!err.contains("--confirm"), "a token was offered: {err}");
    }
    // Another driver, named by --aeron-dir, is gated as without --embedded.
    let (fx, asked) = allowing("write-beside")?;
    let other = fx.dir.display().to_string();
    let (code, err) = embedded(&["--aeron-dir", &other])?;
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("does not match"), "{err}");
    assert!(!Path::new(&log).exists());
    assert!(!asked.load(Ordering::SeqCst));
    Ok(())
}

/// Between the last re-check and the write, Aeron opens `cnc.dat` again by
/// path, so a driver that exits and is replaced in that gap gets the request.
/// The command's help says so, and what a script does about it.
#[test]
fn the_terminate_help_names_the_race_and_what_a_script_does_about_it() -> TestResult {
    let out = run(&["driver", "terminate", "--help"])?;
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout)?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for needle in [
        "opens `cnc.dat` again by path",
        "exit and another starts in the same directory",
        "dedicated to one driver",
        "check afterwards",
    ] {
        assert!(help.contains(needle), "the help lacks {needle:?}: {help}");
    }
    Ok(())
}

/// The token is what `ergo-aeron driver --format json` shows, so the book's
/// recipe builds it from the same fields.
#[test]
fn the_token_is_pid_at_start_ms_from_the_driver_json() -> TestResult {
    let fx = Fixture::start("write-token")?;
    let d = fx.dir.display().to_string();
    let out = run(&["driver", "--aeron-dir", &d, "--format", "json"])?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let token = format!(
        "{}@{}",
        json["driver"]["pid"].as_i64().ok_or("no pid")?,
        json["driver"]["start_ms"].as_i64().ok_or("no start_ms")?
    );
    assert_eq!(token, pulse(&fx.dir)?.confirm_token());
    Ok(())
}

#[test]
fn terminate_with_write_and_confirm_stops_a_driver_that_allows_it() -> TestResult {
    let (fx, asked) = allowing("write-allow")?;
    let dir = fx.dir.clone();
    let token = pulse(&dir)?.confirm_token();
    // Stand in for a standalone driver, whose termination hook closes it.
    let seen = Arc::clone(&asked);
    let closer = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        while !seen.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(fx);
    });
    let d = dir.display().to_string();
    let out = run(&[
        "driver",
        "terminate",
        "--aeron-dir",
        &d,
        "--write",
        "--confirm",
        &token,
        "--wait",
        "5000",
    ])?;
    closer.join().map_err(|_| "closer panicked")?;
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        asked.load(Ordering::SeqCst),
        "no request reached the driver"
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{text} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("requested") && text.contains("stopped"),
        "{text}"
    );
    assert!(read(&dir, 0).is_err(), "the driver is still there");
    Ok(())
}

#[test]
fn terminate_on_a_driver_that_denies_it_says_it_still_runs() -> TestResult {
    // Aeron's default validator denies every request.
    let fx = Fixture::start("write-deny")?;
    let d = fx.dir.display().to_string();
    let token = pulse(&fx.dir)?.confirm_token();
    let out = run(&[
        "driver",
        "terminate",
        "--aeron-dir",
        &d,
        "--write",
        "--confirm",
        &token,
        "--wait",
        "300",
    ])?;
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("still running"), "{err}");
    assert!(err.contains("AERON_DRIVER_TERMINATION_VALIDATOR"), "{err}");
    let s = read(&fx.dir, ergo_aeron_tools::now_ms())?;
    assert!(s.heartbeat_age_ms() < 2_000, "the driver stopped");
    Ok(())
}

#[test]
fn terminate_with_no_driver_creates_nothing() -> TestResult {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-write-none");
    let d = dir.display().to_string();
    let out = run(&[
        "driver",
        "terminate",
        "--aeron-dir",
        &d,
        "--write",
        "--confirm",
        "1",
    ])?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("cannot read the Aeron driver"), "{err}");
    assert!(!dir.exists(), "a directory was made");
    Ok(())
}

#[test]
fn the_terminal_ui_takes_write_and_still_needs_a_terminal() -> TestResult {
    let out = run(&["--write"])?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("needs a terminal"), "{err}");
    Ok(())
}

/// A copy of a live driver's `cnc.dat` whose heartbeat has stopped moving,
/// with a liveness timeout of `liveness_ms`: what a paused driver (a frozen
/// cgroup, a VM pause, `SIGSTOP`) leaves in its directory, since nobody
/// updates the copy. Returns the copy's directory and the driver's confirm
/// token.
fn paused(
    name: &str,
    liveness_ms: u64,
) -> Result<(Fixture, std::path::PathBuf, String), Box<dyn std::error::Error>> {
    let fx = Fixture::start_with(name, |ctx| {
        ctx.set_client_liveness_timeout_ns(liveness_ms * 1_000_000)?;
        Ok(())
    })?;
    let copy = fx.frozen(name)?;
    let token = pulse(&copy)?.confirm_token();
    Ok((fx, copy, token))
}

#[test]
fn a_paused_driver_is_not_reported_stopped() -> TestResult {
    // A 6 s liveness timeout: the binary must start within it of the freeze
    // for the heartbeat to count as fresh, and a loaded machine once took
    // 2.5 s to do that against 2 s.
    let (_fx, copy, token) = paused("write-paused", 6_000)?;
    let d = copy.display().to_string();
    // The request is sent (the heartbeat is fresh), nobody answers, and the
    // heartbeat goes stale during the wait while the files stay.
    let out = run(&[
        "driver",
        "terminate",
        "--aeron-dir",
        &d,
        "--write",
        "--confirm",
        &token,
        "--wait",
        "8000",
    ])?;
    let err = String::from_utf8_lossy(&out.stderr);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text} {err}");
    assert!(text.contains("requested"), "{text}");
    assert!(!text.contains("stopped"), "{text}");
    assert!(err.contains("not responding"), "{err}");
    Ok(())
}

#[test]
fn a_driver_whose_heartbeat_was_stale_before_the_request_gets_none() -> TestResult {
    let (_fx, copy, token) = paused("write-dead-before", 2_000)?;
    std::thread::sleep(Duration::from_millis(2_400));
    let d = copy.display().to_string();
    let out = run(&[
        "driver",
        "terminate",
        "--aeron-dir",
        &d,
        "--write",
        "--confirm",
        &token,
        "--wait",
        "300",
    ])?;
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains("not running before the request"), "{err}");
    assert!(err.contains("nothing was sent"), "{err}");
    assert!(out.stdout.is_empty(), "something was reported as sent");
    Ok(())
}

/// Run the binary with its standard output already closed at the reader's
/// end, as `cmd | (exec 0<&-; true)` leaves it.
fn run_stdout_closed(args: &[&str]) -> Result<std::process::Output, std::io::Error> {
    let mut child = common::ergo_aeron()
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    drop(child.stdout.take());
    child.wait_with_output()
}

#[test]
fn a_closed_stdout_never_turns_a_running_driver_into_exit_0() -> TestResult {
    // Aeron's default validator denies, so the driver keeps running: the
    // result must stay 1 although every status line hits a closed pipe.
    let fx = Fixture::start("write-closed-stdout")?;
    let d = fx.dir.display().to_string();
    let token = pulse(&fx.dir)?.confirm_token();
    let started = Instant::now();
    let out = run_stdout_closed(&[
        "driver",
        "terminate",
        "--aeron-dir",
        &d,
        "--write",
        "--confirm",
        &token,
        "--wait",
        "600",
    ])?;
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("still running"), "{err}");
    assert!(
        started.elapsed() >= Duration::from_millis(600),
        "it returned before the wait ended: {:?}",
        started.elapsed()
    );
    Ok(())
}

#[test]
fn a_closed_stdout_still_reports_a_driver_that_did_stop() -> TestResult {
    let (fx, asked) = allowing("write-closed-stdout-allow")?;
    let dir = fx.dir.clone();
    let token = pulse(&dir)?.confirm_token();
    let closer = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        while !asked.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(fx);
    });
    let d = dir.display().to_string();
    let out = run_stdout_closed(&[
        "driver",
        "terminate",
        "--aeron-dir",
        &d,
        "--write",
        "--confirm",
        &token,
        "--wait",
        "5000",
    ])?;
    closer.join().map_err(|_| "closer panicked")?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(read(&dir, 0).is_err(), "the driver is still there");
    Ok(())
}
