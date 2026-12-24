//! A terminal UI whose terminal is gone must end, never spin (safety rows 7,
//! `TUI-ORPHAN-SPIN`): the pty hangs up, or the process is told to stop.
//!
//! Each test runs the binary under a terminal that `script` makes, records
//! its process id, and stops that process itself, by id, whatever the
//! outcome: a tool that does not end is the bug these tests look for, and a
//! test must not leave one behind.

#![cfg(all(feature = "tui", unix))]

mod common;

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::Fixture;

/// How long a stop may take: the signal handler gives a run five seconds to
/// stop by itself and then ends it.
const BOUND: Duration = Duration::from_secs(8);

/// Whether process `pid` is still there (and not a zombie waiting for its
/// parent).
fn alive(pid: u32) -> bool {
    let state = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    !state.is_empty() && !state.starts_with('Z')
}

/// The terminal device `pid` runs on, as a path.
fn tty_of(pid: u32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "tty=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!name.is_empty() && !name.starts_with('?')).then(|| format!("/dev/{name}"))
}

/// Whether the terminal at `tty` is in canonical mode (`Some(true)`), or raw
/// (`Some(false)`), as `stty` reads it from another process; `None` when it
/// cannot be read (the terminal is gone).
fn canonical(tty: &str) -> Option<bool> {
    let flag = if cfg!(target_os = "macos") {
        "-f"
    } else {
        "-F"
    };
    let out = Command::new("stty").args([flag, tty, "-a"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.contains(&"icanon") {
        Some(true)
    } else if words.contains(&"-icanon") {
        Some(false)
    } else {
        None
    }
}

fn signal(name: &str, pid: u32) {
    let _ = Command::new("kill")
        .args([&format!("-{name}"), &pid.to_string()])
        .status();
}

/// The binary running under a terminal, and what it has drawn.
struct Run {
    script: Child,
    /// The binary's own process id: `sh` writes it, then becomes the binary.
    pid: u32,
    out: Arc<Mutex<Vec<u8>>>,
    /// Set when the reader thread has read the terminal's last byte.
    eof: Arc<AtomicBool>,
}

impl Run {
    /// Start the binary on the driver in `dir`. With `deaf`, SIGHUP is
    /// ignored first, as it is under `nohup` and in many test runners: the
    /// only sign that the terminal went is then the terminal itself.
    fn start(dir: &Path, deaf: bool) -> Result<Self, Box<dyn std::error::Error>> {
        Self::start_with(dir, deaf, &[], &[], "label")
    }

    /// [`Self::start`], with `args` after the driver's directory and `env`
    /// set for the run.
    fn start_with(
        dir: &Path,
        deaf: bool,
        args: &[&str],
        env: &[(&str, &str)],
        ready: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        use std::io::Read as _;
        let bin = std::env::var_os("ERGO_AERON_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_ergo-aeron-tools").into());
        let pidfile = dir.with_extension("pid");
        let _ = std::fs::remove_file(&pidfile);
        let dyld = ["DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"]
            .map(|name| std::env::var(name).unwrap_or_default());
        let line = [
            "sh",
            "-c",
            "echo $$ > \"$3\"; [ \"$4\" = deaf ] && trap '' HUP; stty rows 50 cols 200; \
             [ -z \"$1\" ] || export DYLD_LIBRARY_PATH=\"$1\"; \
             [ -z \"$2\" ] || export DYLD_FALLBACK_LIBRARY_PATH=\"$2\"; shift 4; exec \"$@\"",
            "sh",
            &dyld[0],
            &dyld[1],
            &pidfile.display().to_string(),
            if deaf { "deaf" } else { "keen" },
            &bin.to_string_lossy(),
            "--no-history",
            "--aeron-dir",
            &dir.display().to_string(),
        ]
        .into_iter()
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let mut script = Command::new("script");
        if cfg!(target_os = "macos") {
            script.args(["-q", "/dev/null"]).args(&line);
        } else {
            let quoted: Vec<String> = line
                .iter()
                .map(|a| format!("'{}'", a.replace('\'', "'\\''")))
                .collect();
            script.args(["-qfec", &quoted.join(" "), "/dev/null"]);
        }
        let mut child = script
            .envs(env.iter().copied())
            .env("TERM", "xterm-256color")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child.stdout.take().ok_or("no stdout")?;
        let out = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&out);
        let eof = Arc::new(AtomicBool::new(false));
        let ended = Arc::clone(&eof);
        std::thread::spawn(move || {
            let mut buf = [0_u8; 4096];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut all) = seen.lock() {
                    all.extend_from_slice(&buf[..n]);
                }
            }
            ended.store(true, Ordering::SeqCst);
        });
        let mut run = Self {
            script: child,
            pid: 0,
            out,
            eof,
        };
        let until = Instant::now() + Duration::from_secs(8);
        run.pid = loop {
            if let Some(pid) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|t| t.trim().parse().ok())
            {
                break pid;
            }
            if Instant::now() > until {
                return Err("the binary never started".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        // The first screen: the terminal UI is up and has taken the terminal.
        run.wait_for(ready, Duration::from_secs(8))?;
        Ok(run)
    }

    /// Type `keys` at the terminal.
    fn send(&mut self, keys: &[u8]) -> TestResult {
        use std::io::Write as _;
        let stdin = self.script.stdin.as_mut().ok_or("no stdin")?;
        stdin.write_all(keys)?;
        stdin.flush()?;
        Ok(())
    }

    fn text(&self) -> String {
        self.out
            .lock()
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    }

    fn wait_for(&self, what: &str, within: Duration) -> TestResult {
        let until = Instant::now() + within;
        while Instant::now() < until {
            if self.text().contains(what) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(format!("never drew {what:?}: {:?}", self.text()).into())
    }

    /// Wait until everything the terminal wrote has been read: the process
    /// may be gone while its last bytes are still on their way.
    fn wait_for_eof(&self, within: Duration) -> TestResult {
        let until = Instant::now() + within;
        while !self.eof.load(Ordering::SeqCst) {
            if Instant::now() > until {
                return Err("the terminal's output never ended".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    /// Whether the binary ended within `within`.
    fn ended_within(&self, within: Duration) -> bool {
        let until = Instant::now() + within;
        while Instant::now() < until {
            if !alive(self.pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        !alive(self.pid)
    }
}

impl Drop for Run {
    /// Stop what is left, by process id only, and check it is gone.
    fn drop(&mut self) {
        if self.pid != 0 && alive(self.pid) {
            signal("KILL", self.pid);
        }
        let _ = self.script.kill();
        let _ = self.script.wait();
        if self.pid != 0 {
            let until = Instant::now() + Duration::from_secs(5);
            while alive(self.pid) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!alive(self.pid), "process {} is still running", self.pid);
        }
    }
}

/// The check that stdout is still a terminal ends the loop, with no signal at
/// all: a run orphaned without a SIGHUP (its terminal taken away from it
/// another way) saw only the terminal go. The seam makes the check say "gone"
/// after a second; deleting the check from the loop fails this test. (The
/// test below the next cannot show it: `ctrlc` replaces an ignored SIGHUP with
/// its own handler, so that run ends through the handler.)
#[test]
fn the_ui_ends_by_itself_when_stdout_stops_being_a_terminal() -> TestResult {
    let fx = Fixture::start("orphan-not-a-tty")?;
    let run = Run::start_with(
        &fx.dir,
        false,
        &[],
        &[("ERGO_AERON_TEST_TERMINAL_GONE_MS", "1000")],
        "label",
    )?;
    assert!(
        run.ended_within(BOUND),
        "the terminal UI still runs {BOUND:?} after stdout stopped being a terminal"
    );
    assert_left_the_screen(&run);
    Ok(())
}

/// A terminal that hangs up, with SIGHUP ignored (what `nohup` leaves): the
/// terminal UI saw only the terminal go, and it spun at 60 to 90% of a core
/// for hours. `ctrlc` takes SIGHUP over from the ignore, so the run ends
/// through its handler (the test above covers the terminal check itself).
#[test]
fn a_terminal_that_hangs_up_ends_the_ui_even_when_sighup_is_ignored() -> TestResult {
    let fx = Fixture::start("orphan-hup")?;
    let mut run = Run::start(&fx.dir, true)?;
    // The terminal's controlling side goes: the pty hangs up.
    run.script.kill()?;
    run.script.wait()?;
    assert!(
        run.ended_within(BOUND),
        "the terminal UI still runs {BOUND:?} after its terminal went"
    );
    Ok(())
}

/// A terminal that hangs up in the ordinary way (the kernel's SIGHUP): the
/// screen is given back before the run ends.
#[test]
fn a_hangup_signal_ends_the_ui_and_gives_the_screen_back() -> TestResult {
    let fx = Fixture::start("orphan-sighup")?;
    let run = Run::start(&fx.dir, false)?;
    signal("HUP", run.pid);
    assert!(
        run.ended_within(BOUND),
        "the terminal UI ignored SIGHUP for {BOUND:?}"
    );
    assert_left_the_screen(&run);
    Ok(())
}

#[test]
fn a_termination_signal_ends_the_ui_and_gives_the_screen_back() -> TestResult {
    let fx = Fixture::start("orphan-sigterm")?;
    let run = Run::start(&fx.dir, false)?;
    signal("TERM", run.pid);
    assert!(
        run.ended_within(BOUND),
        "the terminal UI ignored SIGTERM for {BOUND:?}"
    );
    assert_left_the_screen(&run);
    Ok(())
}

#[test]
fn an_interrupt_signal_ends_the_ui_and_gives_the_screen_back() -> TestResult {
    let fx = Fixture::start("orphan-sigint")?;
    let run = Run::start(&fx.dir, false)?;
    signal("INT", run.pid);
    assert!(
        run.ended_within(BOUND),
        "the terminal UI ignored SIGINT for {BOUND:?}"
    );
    assert_left_the_screen(&run);
    Ok(())
}

/// A panic on the screen thread: ratatui's hook gives the screen back and
/// prints the message, and the mouse is given back too, or the shell would get
/// a report for every click and scroll.
#[test]
fn a_panic_leaves_neither_the_screen_nor_the_mouse_captured() -> TestResult {
    panic_gives_everything_back("orphan-panic", "ERGO_AERON_TEST_PANIC", "test panic")
}

/// The same for a panic before the event loop's own guard exists, where the
/// feeds are opened: the screen is taken and the mouse captured by then.
#[test]
fn a_panic_while_the_feeds_open_leaves_neither_the_screen_nor_the_mouse_captured() -> TestResult {
    panic_gives_everything_back(
        "orphan-panic-early",
        "ERGO_AERON_TEST_PANIC_EARLY",
        "test early panic",
    )
}

/// Run with the panic seam `var` set, and check the terminal after the
/// panic `message`: screen and mouse given back.
fn panic_gives_everything_back(name: &str, var: &str, message: &str) -> TestResult {
    let fx = Fixture::start(name)?;
    let run = Run::start_with(&fx.dir, false, &[], &[(var, "1")], "")?;
    assert!(run.ended_within(BOUND), "the panicked run did not end");
    run.wait_for_eof(Duration::from_secs(5))?;
    let text = run.text();
    let panic_at = text
        .find(message)
        .ok_or_else(|| format!("no panic text: {text:?}"))?;
    let after = &text[panic_at..];
    assert!(
        after.contains("\x1b[?1000l"),
        "the mouse was left captured after the panic: {text:?}"
    );
    assert!(
        text.contains("\x1b[?1049l"),
        "the screen was not given back"
    );
    Ok(())
}

/// A screen thread stuck writing to a terminal nobody reads (an ssh session
/// that stalled, a `kubectl exec` stream that stopped) holds standard output's
/// lock for ever. The forced exit's give-back needs that lock: it must wait
/// for it only a moment, then end the run. (A real stalled pty cannot show
/// it: macOS keeps a process that exits with output waiting to be read in the
/// exiting state, and the signal can land on the blocked thread itself and
/// free it.)
#[test]
fn a_signalled_ui_ends_although_its_output_lock_is_held_for_ever() -> TestResult {
    let fx = Fixture::start("orphan-lock")?;
    let (_ctx, aeron) = fx.client()?;
    let _publication = aeron.add_publication(c"aeron:ipc", 1001, Duration::from_secs(5))?;
    let run = Run::start_with(
        &fx.dir,
        false,
        &["--stream", "1001"],
        &[("ERGO_AERON_TEST_STDOUT_STUCK", "1")],
        // The seam says so once its thread holds the lock.
        "[stdout-lock-held]",
    )?;
    signal("TERM", run.pid);
    assert!(
        run.ended_within(BOUND),
        "the terminal UI was still running {BOUND:?} after SIGTERM, its output lock held"
    );
    Ok(())
}

/// The same, for the terminal's mode: raw mode is given back first, with a
/// system call that needs no lock, so a forced exit while the output lock is
/// held never leaves the shell with no line editing and no echo. The test
/// reads the terminal's mode from outside while the give-back waits for the
/// lock (it waits up to half a second before the run ends).
#[test]
fn a_signalled_ui_gives_back_raw_mode_although_its_output_lock_is_held() -> TestResult {
    let fx = Fixture::start("orphan-lock-raw")?;
    let (_ctx, aeron) = fx.client()?;
    let _publication = aeron.add_publication(c"aeron:ipc", 1001, Duration::from_secs(5))?;
    let run = Run::start_with(
        &fx.dir,
        false,
        &["--stream", "1001"],
        &[("ERGO_AERON_TEST_STDOUT_STUCK", "1")],
        "[stdout-lock-held]",
    )?;
    let tty = tty_of(run.pid).ok_or("no terminal for the run")?;
    assert_eq!(
        canonical(&tty),
        Some(false),
        "the UI is not raw while it runs"
    );
    signal("TERM", run.pid);
    let until = Instant::now() + BOUND;
    let mut given_back = false;
    while alive(run.pid) && Instant::now() < until && !given_back {
        given_back = canonical(&tty) == Some(true);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        given_back,
        "the terminal was still raw when the run ended, its output lock held"
    );
    assert!(run.ended_within(BOUND), "the run did not end");
    Ok(())
}

/// A reader thread that is slow to stop (a viewer still opening takes up to
/// about 15 s) must not keep the terminal raw: the screen
/// is given back first, then the feeds are waited for, so a run that is ended
/// after its five seconds still leaves a usable terminal.
#[test]
fn the_screen_is_given_back_before_a_slow_reader_is_waited_for() -> TestResult {
    let fx = Fixture::start("orphan-slow-stop")?;
    let (_ctx, aeron) = fx.client()?;
    let _publication = aeron.add_publication(c"aeron:ipc", 1001, Duration::from_secs(5))?;
    // The reader's stop takes 20 s, well past the five the signal handler allows.
    let run = Run::start_with(
        &fx.dir,
        false,
        &["--stream", "1001"],
        &[("ERGO_AERON_TEST_FEED_STOP_MS", "20000")],
        // The Messages tab has opened the stream's tap.
        "(publication)",
    )?;
    signal("TERM", run.pid);
    let until = Instant::now() + Duration::from_secs(3);
    while !run.text().contains("\x1b[?1049l") && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = run.text();
    assert!(
        text.contains("\x1b[?1049l"),
        "the screen was not given back within 3 s while a reader was still stopping: {text:?}"
    );
    Ok(())
}

/// The same, for a feed that is swapped for another inside the loop (a second
/// `w` on a recording while the first replay is still connecting): the screen
/// thread waits for the old reader with the terminal raw, where Ctrl-C is only
/// a key, so only a signal from outside ends it. The handler's forced exit
/// must give the screen back first.
#[test]
fn the_screen_is_given_back_when_a_feed_swapped_inside_the_loop_is_slow_to_stop() -> TestResult {
    let fx = Fixture::start("orphan-swap")?;
    let (_ctx, aeron) = fx.client()?;
    let _publication = aeron.add_publication(c"aeron:ipc", 1001, Duration::from_secs(5))?;
    let mut run = Run::start_with(
        &fx.dir,
        false,
        &["--stream", "1001"],
        &[("ERGO_AERON_TEST_FEED_STOP_MS", "20000")],
        "(publication)",
    )?;
    // `w` on the Messages tab picks a stream; Enter takes the first: the tap
    // on show is swapped, and its reader's stop takes 20 s.
    run.send(b"w")?;
    std::thread::sleep(Duration::from_millis(500));
    run.send(b"\r")?;
    std::thread::sleep(Duration::from_millis(500));
    signal("TERM", run.pid);
    // The handler's five seconds and the give-back, with room to spare on a
    // loaded machine, and under the 20 s the reader's stop takes.
    let until = Instant::now() + Duration::from_secs(9);
    while !run.text().contains("\x1b[?1049l") && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = run.text();
    assert!(
        text.contains("\x1b[?1049l"),
        "the screen was not given back within 9 s of SIGTERM with a feed swap in progress: {text:?}"
    );
    assert!(run.ended_within(BOUND), "the run did not end");
    Ok(())
}

/// What the terminal got last: the alternate screen left, so the shell it
/// returns to is usable.
fn assert_left_the_screen(run: &Run) {
    // The output thread may trail the process by a moment.
    let until = Instant::now() + Duration::from_secs(3);
    while !run.text().contains("\x1b[?1049l") && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = run.text();
    assert!(
        text.contains("\x1b[?1049l"),
        "the alternate screen was not left: {text:?}"
    );
}
