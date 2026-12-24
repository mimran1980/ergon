//! A lifecycle model check of the live-system rule: `ergo-aeron-tools` must be safe
//! beside a running Aeron driver. It never causes an out-of-memory kill, never
//! stalls the driver or back-pressures a publisher, and by default is no Aeron
//! client, reads only, and holds no file once the driver is gone.
//!
//! Every sequence of up to three actions (below) is run in a clean sandbox
//! directory of its own, in a fixed order with no randomness, against a real
//! media driver and the real `ergo-aeron-tools` binary under a pseudo terminal. The
//! properties are judged on the whole resulting state, twice: when the actions
//! are done (tools still running), and after the tools were stopped.
//!
//! Actions: `DriverUp` and `DriverDown` (the driver the tool watches; down
//! leaves its directory behind, as a crashed driver does), `Passive` (the
//! terminal UI on that driver), `Attach` (the same with `--control`, which
//! opens an Aeron client; only with the `archive` feature), `Embedded` (the UI
//! with its own driver, in a directory inside the sandbox), `Detach` (`c`, then
//! Enter, on the attached UI), `Kill` (SIGKILL of the oldest running tool),
//! `Stop` (SIGTERM of it, and wait for it to end) and `DryRun`
//! (`driver terminate --dry-run --write`). A tool of a kind that was killed or
//! stopped may be started again (the restart). An action that cannot apply (a
//! second driver, a detach with nothing attached) is not generated. A hard
//! kill of the driver is not modelled (it runs in the test process); its stop
//! leaves its directory, as a crash does.
//!
//! Properties, each one a named function in [`properties`]:
//!
//! 1. `no_process_left_behind`: after the stop, no process of the sequence
//!    (by sandbox or driver path in its command line) is left, and every tool
//!    that was not killed ended on SIGTERM with exit status 0 (`script` passes
//!    on its child's status; a panic, an abort or a signal death is a
//!    violation, and a `script` that never reports a status is one too).
//! 2. `no_file_held_after_the_driver_is_gone`: a running tool holds no file
//!    open or mapped under a driver directory whose driver stopped, within
//!    6 s, for an attached tool too (measured: under 0.6 s; its reader used
//!    to keep them for the rest of a 10 s connect wait, and now watches the
//!    driver's heartbeat while it connects).
//! 3. `writes_stay_inside_the_sandbox`: the tool's `HOME`, state directory,
//!    temporary directory and working directory are inside the sandbox, and
//!    nothing appears there except its own embedded driver's directory.
//! 4. `passive_modes_add_no_file_to_the_live_driver`: with no `Attach` in the
//!    sequence, the driver directory holds the files it started with.
//! 5. `passive_modes_send_nothing_to_the_driver`: with no `Attach` in the
//!    sequence, the to-driver ring buffer's tail and correlation counter (read
//!    with `pread` from `cnc.dat`) never moved from what they were when the
//!    driver started, and (Linux) no tool maps its `cnc.dat` for writing. A
//!    client that only connects has no counter, but it takes a correlation id
//!    (measured: the correlation counter moves at the connect, the tail does
//!    not within 10 s).
//! 6. `passive_modes_create_no_client`: with no `Attach` in the sequence, the
//!    driver never showed a client heartbeat counter.
//! 7. `clients_never_exceed_the_attached_tools`: the driver's clients are at
//!    most the attached tools that still run and are not detached (a killed
//!    tool's client may stay until the driver times it out); a detach or a
//!    graceful stop leaves none of its own. A driver that is up and cannot be
//!    read is a violation, never zero clients.
//! 8. `a_dry_run_changes_nothing`: the dry run exits 0, prints the driver's
//!    pid, and leaves the driver's pid and start, its directory's files and
//!    the sandbox as they were, and the driver still running (judged by the
//!    tool's own liveness rule). The dry run does not pass `--no-history`: it
//!    must not save the history file, which the sandbox check would report
//!    (it did, until AERO-DRYRUN-HISTORY was fixed).
//! 9. `memory_stays_bounded`: each running tool's resident set is at most
//!    [`RSS_CEILING_KIB`] (one sample per judgement, not a peak).
//! 10. `an_embedded_driver_is_removed_on_a_graceful_stop`: an embedded tool
//!     made the directory it was given, and after SIGTERM that directory is
//!     gone (a killed tool leaves it, inside the sandbox, by necessity).
//! 11. `no_tool_dies_by_itself`: a tool that is not running was killed or sent
//!     SIGTERM by the test; one that ended with neither is a crash, and a kill
//!     or stop with no running tool to aim at is an error, not a skip.
//! 12. `the_evidence_could_be_read`: no directory or process table the run
//!     needed failed to read (each such error is a violation, not an empty
//!     answer).
//!
//! The test signals only a process it started and still holds. A signal to a
//! pid first checks that the pid still has the start time and command line it
//! had when the tool was recorded (`Proc`: on macOS `ps`'s start time, on
//! Linux the start ticks and the command line from `/proc`), so a reused pid
//! is never signalled. Pid 0, 1, the runner's own pid and group, and anything
//! outside the signed 32-bit range are refused, and a pid read from a pidfile
//! is recorded only once its command line names the tool's own directory and
//! `script`, which started it, has not exited. A process group is signalled
//! only for a test-made `sh` that is still an unreaped child (its pid, so its
//! group's, cannot be reused before it is waited for), with no identity check.
//! Every signal goes through one function, `kill_target`, which logs what it
//! sent, so a test can see what was and was not signalled. Paths with white
//! space are refused up front (a command line cannot be matched against them).
//! A run killed with SIGKILL leaves its sandboxes under the test scratch, and
//! on Linux a failed sequence's driver directory is released from `/dev/shm`
//! once its file names are saved in the kept sandbox.
//! Evidence that cannot be read (`ps`, `/proc`, `lsof` failing) is a violation
//! or a typed `Unavailable`, never "nothing found"; a `ps` that fails is never
//! "the process is gone".
//!
//! Evidence for property 2: `/proc/<pid>/{fd,maps}` on Linux, `lsof -p` on
//! macOS (measured: it does not list a file already unlinked, so the driver's
//! directory is left in place when the driver stops, as after a crash). On any
//! other platform the check reports [`Held::Unavailable`] and the test asserts
//! that is the expected answer for the platform, so a missing `lsof` where it
//! is expected fails. Writes (property 3) are judged only where the tool can be
//! made to write: through the environment it is given; a write to an absolute
//! path elsewhere is not observed.
//!
//! The negative tests feed the property functions deliberately broken states
//! and assert that each one is reported.

#![cfg(all(feature = "tui", unix))]

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::{Fixture, driver_root};
use ergo_aeron_tools::actions::{Liveness, classify};
use ergo_aeron_tools::snapshot::{Pulse, pulse};
use ergo_aeron_tools::{now_ms, read};

/// The most resident memory one tool may use, in KiB. The `DaemonSet`'s limit
/// for the tool is 256 MiB; this is half of it.
const RSS_CEILING_KIB: u64 = 128 * 1024;

/// How long a tool may take to end on SIGTERM (its own forced exit is at 5 s;
/// the bound leaves room for a loaded machine).
const STOP_BOUND: Duration = Duration::from_secs(12);

const KILL_BOUND: Duration = Duration::from_secs(10);

/// How long a stopped driver's files may stay held by a tool before it counts
/// (its read interval is 100 ms; measured release: under 0.6 s, for an
/// attached tool too; the bound is for a loaded machine). It is below the
/// 10 s connect wait on purpose: an attached tool watches the driver's
/// heartbeat while it connects. The model's driver has no archive, so the
/// attached tool is always in that wait; a tool already inside a request on
/// an open session is not covered here (the live archive is the java lane's).
const RELEASE_GRACE: Duration = Duration::from_secs(6);

/// Sequences run at once. Each is a driver and up to three tools on a
/// pseudo terminal each: small (the largest tool measured 16.5 MiB resident),
/// and few enough to run on a 16 GB machine beside a build.
const WORKERS: usize = 4;

const MAX_LEN: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    DriverUp,
    DriverDown,
    Passive,
    #[cfg(feature = "archive")]
    Attach,
    Embedded,
    #[cfg(feature = "archive")]
    Detach,
    Kill,
    Stop,
    DryRun,
}

/// The actions, in the order sequences are generated.
const ACTIONS: &[Action] = &[
    Action::DriverUp,
    Action::DriverDown,
    Action::Passive,
    #[cfg(feature = "archive")]
    Action::Attach,
    Action::Embedded,
    #[cfg(feature = "archive")]
    Action::Detach,
    Action::Kill,
    Action::Stop,
    Action::DryRun,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Passive,
    Attach,
    Embedded,
}

/// What a sequence has done so far, without running anything: enough to say
/// which action can come next.
#[derive(Clone, Debug, Default)]
struct Shape {
    driver: bool,
    tools: Vec<ToolShape>,
}

#[derive(Clone, Copy, Debug)]
struct ToolShape {
    kind: Kind,
    alive: bool,
    #[cfg_attr(
        not(feature = "archive"),
        expect(dead_code, reason = "only `Detach` reads it")
    )]
    detached: bool,
}

impl Shape {
    fn applies(&self, action: Action) -> bool {
        // One tool of a kind at a time; a killed one may be started again.
        let started = |k: Kind| self.tools.iter().any(|t| t.kind == k && t.alive);
        match action {
            Action::DriverUp => !self.driver,
            Action::DriverDown | Action::DryRun => self.driver,
            Action::Passive => self.driver && !started(Kind::Passive),
            #[cfg(feature = "archive")]
            Action::Attach => self.driver && !started(Kind::Attach),
            Action::Embedded => !started(Kind::Embedded),
            #[cfg(feature = "archive")]
            Action::Detach => self
                .tools
                .iter()
                .any(|t| t.kind == Kind::Attach && t.alive && !t.detached),
            Action::Kill | Action::Stop => self.tools.iter().any(|t| t.alive),
        }
    }

    fn apply(&mut self, action: Action) {
        let tool = |kind| ToolShape {
            kind,
            alive: true,
            detached: false,
        };
        match action {
            Action::DriverUp => self.driver = true,
            Action::DriverDown => self.driver = false,
            Action::Passive => self.tools.push(tool(Kind::Passive)),
            #[cfg(feature = "archive")]
            Action::Attach => self.tools.push(tool(Kind::Attach)),
            Action::Embedded => self.tools.push(tool(Kind::Embedded)),
            #[cfg(feature = "archive")]
            Action::Detach => {
                if let Some(t) = self
                    .tools
                    .iter_mut()
                    .find(|t| t.kind == Kind::Attach && t.alive && !t.detached)
                {
                    t.detached = true;
                }
            }
            Action::Kill | Action::Stop => {
                if let Some(t) = self.tools.iter_mut().find(|t| t.alive) {
                    t.alive = false;
                }
            }
            Action::DryRun => {}
        }
    }
}

/// Every applicable sequence of one to [`MAX_LEN`] actions, shortest first,
/// in the order of [`ACTIONS`].
fn sequences() -> Vec<Vec<Action>> {
    let mut all = Vec::new();
    let mut level = vec![(Vec::new(), Shape::default())];
    for _ in 0..MAX_LEN {
        let mut next = Vec::new();
        for (done, shape) in &level {
            for &action in ACTIONS.iter().filter(|a| shape.applies(**a)) {
                let mut seq: Vec<Action> = done.clone();
                seq.push(action);
                let mut shape = shape.clone();
                shape.apply(action);
                next.push((seq, shape));
            }
        }
        all.extend(next.iter().map(|(s, _)| s.clone()));
        level = next;
    }
    all
}

/// Which files a process holds under a directory, or why that cannot be read.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Held {
    Checked(Vec<String>),
    Unavailable(String),
}

const fn held_facility_expected() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
}

/// The files process `pid` holds open or mapped whose path starts with `root`.
fn held_under(pid: u32, root: &Path) -> Held {
    // The path as given and as the system names it (a symlinked temp
    // directory is listed under its real path).
    let mut roots = vec![root.to_string_lossy().into_owned()];
    if let Ok(real) = std::fs::canonicalize(root) {
        roots.push(real.to_string_lossy().into_owned());
    }
    let under = |path: &str| roots.iter().any(|r| path.starts_with(r.as_str()));
    if cfg!(target_os = "linux") {
        let mut found = Vec::new();
        let fds = match std::fs::read_dir(format!("/proc/{pid}/fd")) {
            Ok(fds) => fds,
            Err(e) => return Held::Unavailable(format!("/proc/{pid}/fd: {e}")),
        };
        for entry in fds.flatten() {
            if let Ok(target) = std::fs::read_link(entry.path()) {
                let target = target.to_string_lossy().into_owned();
                if under(&target) {
                    found.push(format!("fd {target}"));
                }
            }
        }
        let maps = match std::fs::read_to_string(format!("/proc/{pid}/maps")) {
            Ok(maps) => maps,
            Err(e) => return Held::Unavailable(format!("/proc/{pid}/maps: {e}")),
        };
        found.extend(
            maps.lines()
                .filter(|l| roots.iter().any(|r| l.contains(r.as_str())))
                .map(|l| format!("map {l}")),
        );
        return Held::Checked(found);
    }
    if cfg!(target_os = "macos") {
        // `-b`: never stat a mount point that may be dead (a hung network
        // mount would hang the test); `-w`: no warnings on stderr.
        let mut command = Command::new("lsof");
        command.args(["-b", "-w", "-p", &pid.to_string(), "-Fn"]);
        let out = match run_bounded(command, COMMAND_BOUND) {
            Ok(out) => out,
            Err(e) => return Held::Unavailable(format!("lsof: {e}")),
        };
        return lsof_held(
            out.status.code(),
            &String::from_utf8_lossy(&out.stdout),
            &String::from_utf8_lossy(&out.stderr),
            &roots,
        );
    }
    Held::Unavailable("no /proc and no lsof facility on this platform".into())
}

/// What `lsof -p <pid> -Fn` printed, judged: the files under any of `roots`.
fn lsof_held(code: Option<i32>, stdout: &str, stderr: &str, roots: &[String]) -> Held {
    if code != Some(0) {
        return Held::Unavailable(format!("lsof exited {code:?}: {stderr}"));
    }
    // A live process always has a working directory and an executable: a
    // listing with no file at all was not read.
    let files: Vec<&str> = stdout.lines().filter_map(|l| l.strip_prefix('n')).collect();
    if files.is_empty() {
        return Held::Unavailable(format!("lsof listed no file: {stdout}{stderr}"));
    }
    Held::Checked(
        files
            .into_iter()
            .filter(|n| roots.iter().any(|r| n.starts_with(r.as_str())))
            .map(str::to_owned)
            .collect(),
    )
}

/// The lines of a `/proc/<pid>/maps` text that map a `cnc.dat` under any of
/// `roots` with write permission: the way an Aeron client holds the file.
fn writable_cnc_maps(maps: &str, roots: &[String]) -> Vec<String> {
    maps.lines()
        .filter(|line| {
            let mut fields = line.split_whitespace();
            let permissions = fields.nth(1).unwrap_or("");
            let path = fields.skip(3).collect::<Vec<_>>().join(" ");
            let path = path.strip_suffix(" (deleted)").unwrap_or(&path);
            permissions.as_bytes().get(1) == Some(&b'w')
                && roots
                    .iter()
                    .any(|r| path.strip_prefix(r.as_str()) == Some("/cnc.dat"))
        })
        .map(str::to_owned)
        .collect()
}

/// [`writable_cnc_maps`] for process `pid` and the driver directory `dir`
/// (Linux: `/proc`).
fn cnc_write_maps(pid: u32, dir: &Path) -> Result<Vec<String>, String> {
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps"))
        .map_err(|e| format!("/proc/{pid}/maps: {e}"))?;
    let mut roots = vec![dir.to_string_lossy().into_owned()];
    if let Ok(real) = std::fs::canonicalize(dir) {
        roots.push(real.to_string_lossy().into_owned());
    }
    Ok(writable_cnc_maps(&maps, &roots))
}

/// The to-driver ring buffer's tail position and correlation counter.
type Marks = (i64, i64);

/// The to-driver ring buffer's [`Marks`], read from `dir`'s `cnc.dat` with
/// `pread` (the file is never mapped or written here). Every Aeron client
/// takes a correlation id when it connects and sends requests through the
/// tail, but the driver lists a client (a counter) only once it asks for a
/// resource, so a client that only connects shows here and not in the
/// counters.
fn ring_tail(dir: &Path) -> Result<Marks, String> {
    use std::os::unix::fs::FileExt as _;
    // The file's header (128 bytes) holds the buffer lengths, the to-driver
    // buffer first (an i32 at byte 4); its ring buffer's trailer is the last
    // 768 bytes of it, with the tail position 128 bytes in and the
    // correlation counter 512 bytes in (`aeron_rb.h`).
    const HEADER: u64 = 128;
    const TRAILER: u64 = 768;
    const TAIL_AT: u64 = 128;
    const CORRELATION_AT: u64 = 512;
    let path = dir.join("cnc.dat");
    let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let at = |offset: u64, buf: &mut [u8]| {
        file.read_exact_at(buf, offset)
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    let mut length = [0_u8; 4];
    at(4, &mut length)?;
    let length = u64::try_from(i32::from_le_bytes(length))
        .map_err(|_| "the to-driver buffer length is negative".to_owned())?;
    let capacity = length
        .checked_sub(TRAILER)
        .filter(|c| *c > 0)
        .ok_or("the to-driver buffer is shorter than its trailer")?;
    let word = |offset: u64| -> Result<i64, String> {
        let mut bytes = [0_u8; 8];
        at(HEADER + capacity + offset, &mut bytes)?;
        Ok(i64::from_le_bytes(bytes))
    };
    Ok((word(TAIL_AT)?, word(CORRELATION_AT)?))
}

/// What a tool of `kind` holds under the stopped driver's `dir` once it has
/// had its grace. It counts as released only when it holds nothing on two
/// reads 300 ms apart (a reader that connects again would map the files
/// again); evidence that cannot be read ends the wait at once.
fn released(proc: &Proc, kind: Kind, dir: &Path) -> Held {
    let began = Instant::now();
    let held = released_by(
        || held_under(proc.pid, dir),
        || proc.running(),
        RELEASE_GRACE,
        Duration::from_millis(300),
    );
    println!("lifecycle: {kind:?} released after {:?}", began.elapsed());
    held
}

/// [`released`] with its two sources given: `read` the held files, and `up`
/// (the tool is still the recorded process). `gap` separates the two empty
/// reads.
fn released_by(
    mut read: impl FnMut() -> Held,
    mut up: impl FnMut() -> bool,
    grace: Duration,
    gap: Duration,
) -> Held {
    let until = Instant::now() + grace;
    let gone = || Held::Unavailable("the tool is no longer the recorded process".into());
    loop {
        // A tool that ended mid-wait has empty /proc entries or a zombie's
        // files: that is not a release.
        if !up() {
            return gone();
        }
        let held = read();
        let empty = held == Held::Checked(Vec::new());
        if empty {
            std::thread::sleep(gap);
            if !up() {
                return gone();
            }
            let again = read();
            if again == held {
                return held;
            }
            if matches!(again, Held::Unavailable(_)) || Instant::now() >= until {
                return again;
            }
        } else if matches!(held, Held::Unavailable(_)) || Instant::now() >= until {
            return held;
        } else {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Run `command` in the sandbox: its home, state, temporary and working
/// directories inside it, and every variable the tool reads that could point
/// elsewhere removed.
fn sandbox_env(command: &mut Command, sandbox: &Path) {
    for name in [
        "NO_COLOR",
        "CLICOLOR_FORCE",
        "CLICOLOR",
        "ERGO_AERON_SAFE",
        "ERGO_AERON_PROD",
        "NODE_NAME",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "AERON_DIR",
        "AERON_CONGESTIONCONTROL_SUPPLIER",
        "ERGO_AERON_CONVERTERS",
        "ERGO_AERON_ICONS",
        "ERGO_AERON_SCHEMAS",
        "ERGON_SCHEMA_DIR",
    ] {
        command.env_remove(name);
    }
    command
        .current_dir(sandbox.join("cwd"))
        .env("ERGO_AERON_PROD_PATTERNS", "")
        .env("HOME", sandbox.join("home"))
        .env("XDG_STATE_HOME", sandbox.join("home").join("state"))
        .env("TMPDIR", sandbox.join("tmp"));
}

/// Fails when `path` holds white space.
fn no_white_space(path: &Path) -> Result<(), String> {
    let text = path.to_string_lossy();
    if text.chars().any(char::is_whitespace) {
        return Err(format!(
            "the path {text:?} holds white space: a tool's command line could not be matched against it"
        ));
    }
    Ok(())
}

/// How long a read-only helper command (`ps`, `lsof`, the dry run) may take.
const COMMAND_BOUND: Duration = Duration::from_secs(60);

/// Run `command` and give its output, or say it did not finish within
/// `within` (and kill it). Its output is drained on threads, so a command
/// that prints a lot never blocks on a full pipe.
fn run_bounded(mut command: Command, within: Duration) -> Result<std::process::Output, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("a piped stream was not there".to_owned());
    };
    let stdout = common::drain(out);
    let stderr = common::drain(err);
    let until = Instant::now() + within;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let read = |h: std::thread::JoinHandle<std::io::Result<Vec<u8>>>| {
                    h.join()
                        .map_err(|_| "a reader thread panicked".to_owned())?
                        .map_err(|e| e.to_string())
                };
                return Ok(std::process::Output {
                    status,
                    stdout: read(stdout)?,
                    stderr: read(stderr)?,
                });
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("did not finish within {within:?}"));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// What `ps` printed for a command, or why that cannot be trusted. Exit 1
/// with no output is how `ps -p` says "no such process"; any other exit, or
/// output with exit 1, is an error.
fn ps_result(code: Option<i32>, stdout: &str, stderr: &str) -> Result<String, String> {
    match code {
        Some(0) => Ok(stdout.to_owned()),
        Some(1) if stdout.trim().is_empty() && stderr.trim().is_empty() => Ok(String::new()),
        other => Err(format!(
            "ps exited {other:?} after {} line(s) on stdout; stderr: {}",
            stdout.lines().count(),
            stderr.trim()
        )),
    }
}

/// What a whole-table `ps` printed: there is always a process, so exit 0 with
/// rows is the only good answer.
fn ps_listing_result(code: Option<i32>, stdout: &str, stderr: &str) -> Result<String, String> {
    match code {
        Some(0) if !stdout.trim().is_empty() => Ok(stdout.to_owned()),
        other => Err(format!(
            "ps exited {other:?} with {} line(s) on stdout; stderr: {}",
            stdout.lines().count(),
            stderr.trim()
        )),
    }
}

/// Run `ps` with `args` and judge it with `judge`. Wide output (`-ww`): a
/// command line is never cut at the terminal's width.
fn ps_with(
    args: &[&str],
    judge: fn(Option<i32>, &str, &str) -> Result<String, String>,
) -> Result<String, String> {
    let mut command = Command::new("ps");
    command.arg("-ww").args(args);
    let out = run_bounded(command, COMMAND_BOUND).map_err(|e| format!("ps: {e}"))?;
    judge(
        out.status.code(),
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
    )
}

/// Run `ps` for one pid and judge it with [`ps_result`].
fn ps(args: &[&str]) -> Result<String, String> {
    ps_with(args, ps_result)
}

/// The state letters and the start time (in clock ticks since boot) from the
/// text of `/proc/<pid>/stat`. The name in it is in parentheses and may hold
/// spaces and parentheses itself, so the fields are counted after the last
/// `)`: the state is the first, the start time the twentieth.
fn parse_proc_stat(text: &str) -> Option<(String, u64)> {
    let (_, after) = text.rsplit_once(')')?;
    let mut fields = after.split_whitespace();
    let state = fields.next()?.to_owned();
    let start = fields.nth(18)?.parse().ok()?;
    Some((state, start))
}

/// The identity of a Linux process from its start ticks and the bytes of its
/// `/proc/<pid>/cmdline` (arguments end in NUL): the same shape as the line
/// `ps` gives, a start time then the whole command line.
fn proc_identity(start: u64, cmdline: &[u8]) -> String {
    let args: Vec<_> = cmdline
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(String::from_utf8_lossy)
        .collect();
    format!("{start} {}", args.join(" "))
}

/// [`ps_row`] from `/proc`, where `ps`'s start time (derived from the boot
/// time) is not a stable identity: the start ticks are. A process that is
/// gone is `None`; any other failure to read is an error.
fn proc_row(pid: u32) -> Result<Option<(String, String)>, String> {
    let read = |name: &str| match std::fs::read(format!("/proc/{pid}/{name}")) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        // ESRCH: the process ended after the file was opened.
        Err(e) if e.raw_os_error() == Some(3) => Ok(None),
        Err(e) => Err(format!("/proc/{pid}/{name}: {e}")),
    };
    let (Some(table_row), Some(cmdline)) = (read("stat")?, read("cmdline")?) else {
        return Ok(None);
    };
    let (state, start) = parse_proc_stat(&String::from_utf8_lossy(&table_row))
        .ok_or_else(|| format!("/proc/{pid}/stat: unexpected format"))?;
    Ok(Some((state, proc_identity(start, &cmdline))))
}

/// Process `pid`'s state letters and its start time and command line, or
/// `None` when there is no such process.
fn ps_row(pid: u32) -> Result<Option<(String, String)>, String> {
    if cfg!(target_os = "linux") {
        return proc_row(pid);
    }
    let text = ps(&["-o", "stat=,lstart=,command=", "-p", &pid.to_string()])?;
    let row = text.trim();
    if row.is_empty() {
        return Ok(None);
    }
    let (stat, rest) = row.split_once(char::is_whitespace).unwrap_or((row, ""));
    Ok(Some((stat.to_owned(), rest.trim().to_owned())))
}

fn rss_kib(pid: u32) -> Result<u64, String> {
    let text = ps(&["-o", "rss=", "-p", &pid.to_string()])?;
    text.trim()
        .parse()
        .map_err(|e| format!("rss {text:?}: {e}"))
}

/// Every signal the test sends, as (signal, target); a negative target is a
/// process group. The seam that lets a test see what was, and was not, sent.
static SENT: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());

fn signals_sent_to(target: i64) -> usize {
    SENT.lock()
        .map_or(0, |l| l.iter().filter(|(_, t)| *t == target).count())
}

/// Whether `pid` may be signalled at all: not 0 (the caller's group), not 1
/// (init), and a value `kill` reads as a pid (the signed 32-bit range; above
/// it a pid wraps to a negative "group" or "everyone").
const fn valid_pid(pid: u32) -> bool {
    pid > 1 && pid <= i32::MAX.cast_unsigned()
}

/// The runner's own process group, as `ps` names it (`None` when it cannot be
/// read, which refuses every group signal rather than risk its own).
fn own_group() -> Option<u32> {
    static GROUP: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *GROUP.get_or_init(|| {
        ps(&["-o", "pgid=", "-p", &std::process::id().to_string()])
            .ok()
            .and_then(|text| text.trim().parse().ok())
    })
}

/// Whether `target` (a pid, or minus a process group) may be signalled: a
/// valid pid by [`valid_pid`], and not the runner itself or its group (or the
/// pid that is its group's id). A group's signal needs the runner's own group
/// to be known, to tell them apart.
fn signalable(target: i64) -> bool {
    let id = target.unsigned_abs();
    if !u32::try_from(id).is_ok_and(valid_pid) || id == u64::from(std::process::id()) {
        return false;
    }
    own_group().map_or(target > 0, |group| id != u64::from(group))
}

/// The one place a signal is sent: `target` is a pid, or minus a process
/// group. Whether it was sent and succeeded; a target no process of ours can
/// be is refused before anything is sent or logged.
fn kill_target(name: &str, target: i64) -> bool {
    if !signalable(target) {
        return false;
    }
    if let Ok(mut sent) = SENT.lock() {
        sent.push((name.to_owned(), target));
    }
    Command::new("kill")
        .args(["-s", name, "--", &target.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether the process `row` (from `ps`) is the recorded one and running:
/// `Ok(false)` only when it is certainly gone or is another process; a `ps`
/// that failed is an error, never "gone".
fn state_of(row: Result<Option<(String, String)>, String>, identity: &str) -> Result<bool, String> {
    match row? {
        Some((stat, found)) => Ok(!stat.starts_with('Z') && found == identity),
        None => Ok(false),
    }
}

/// Whether `identity` (a command line with its start time) is a tool this
/// test spawned: it carries `--no-history`, names the tool's own directory as
/// a whole word, and is not the wrapper shell, whose own command line holds
/// the same arguments until its `exec` (it carries [`WRAPPER_SCRIPT`]).
fn is_spawned_tool(identity: &str, dir: &Path) -> bool {
    let dir = dir.to_string_lossy();
    !identity.contains(WRAPPER_SCRIPT)
        && identity.contains("--no-history")
        && identity.split_whitespace().any(|w| w == dir)
}

/// A process the test started, with what it looked like when it was known to
/// be ours (its start time and command line): a pid alone can be reused once
/// the process is reaped, so a signal goes only to a pid that still has this
/// identity, checked at the moment of the signal.
#[derive(Clone, Debug, Default)]
struct Proc {
    pid: u32,
    identity: String,
}

impl Proc {
    fn of(pid: u32) -> Result<Self, String> {
        if !valid_pid(pid) {
            return Err(format!("{pid} cannot be one of our processes"));
        }
        match ps_row(pid)? {
            Some((stat, identity)) if !stat.starts_with('Z') => Ok(Self { pid, identity }),
            _ => Err(format!("process {pid} is not running")),
        }
    }

    /// Whether it is still the process that was recorded (and not a zombie).
    fn state(&self) -> Result<bool, String> {
        if !valid_pid(self.pid) {
            return Ok(false);
        }
        state_of(ps_row(self.pid), &self.identity)
    }

    /// Certainly running: a `ps` that fails answers no, so nothing is
    /// signalled on a guess.
    fn running(&self) -> bool {
        self.state() == Ok(true)
    }

    /// Certainly gone: a `ps` that fails does not count as gone.
    fn gone(&self) -> bool {
        self.state() == Ok(false)
    }

    /// Signal it, only if [`Self::running`] holds just before; whether it was
    /// signalled.
    fn signal(&self, name: &str) -> bool {
        self.running() && kill_target(name, i64::from(self.pid))
    }
}

/// The lines of a `ps -axo pid=,stat=,command=` listing that are running
/// processes (not zombies, not `me`) mentioning any of `needles`.
fn mentions(listing: &str, needles: &[String], me: &str) -> Vec<String> {
    listing
        .lines()
        .map(str::trim)
        .filter(|l| {
            let mut parts = l.split_whitespace();
            let (pid, stat) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            pid != me && !stat.starts_with('Z') && needles.iter().any(|n| l.contains(n.as_str()))
        })
        .map(str::to_owned)
        .collect()
}

/// The running processes whose command line holds any of `needles`; a `ps`
/// that fails is reported as a process, so it can never read as "none".
fn processes_mentioning(needles: &[String]) -> Vec<String> {
    match ps_with(&["-axo", "pid=,stat=,command="], ps_listing_result) {
        Ok(text) => mentions(&text, needles, &std::process::id().to_string()),
        Err(e) => vec![e],
    }
}

/// Every path under `dir` (relative, directories with a trailing `/`), sorted,
/// or why some part of it could not be read. A `dir` that does not exist is an
/// empty listing only where `missing_ok` says so; below it, a name that
/// vanishes while it is walked (a live driver removes files) is skipped, and
/// any other error is returned.
fn try_listing(dir: &Path, missing_ok: bool) -> Result<BTreeSet<String>, String> {
    fn walk(root: &Path, at: &Path, into: &mut BTreeSet<String>) -> Result<(), String> {
        let entries = match std::fs::read_dir(at) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && at != root => return Ok(()),
            Err(e) => return Err(format!("{}: {e}", at.display())),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", at.display())),
            };
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string();
            let is_dir = match entry.file_type() {
                Ok(t) => t.is_dir(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            };
            if is_dir {
                into.insert(format!("{rel}/"));
                walk(root, &path, into)?;
            } else {
                into.insert(rel);
            }
        }
        Ok(())
    }
    let mut all = BTreeSet::new();
    match walk(dir, dir, &mut all) {
        Ok(()) => Ok(all),
        Err(_) if missing_ok && matches!(dir.try_exists(), Ok(false)) => Ok(all),
        Err(e) => Err(e),
    }
}

/// Client heartbeat counters on the driver in `dir`.
fn clients(dir: &Path) -> Option<usize> {
    try_clients(dir).ok()
}

/// [`clients`], with why it could not be read.
fn try_clients(dir: &Path) -> Result<usize, String> {
    read(dir, now_ms())
        .map(|s| s.counters.iter().filter(|c| c.type_id == 11).count())
        .map_err(|e| e.to_string())
}

/// Wait until `ok` holds, for up to `within`, looking every 20 ms.
fn wait_until(within: Duration, ok: impl FnMut() -> bool) -> bool {
    wait_every(within, Duration::from_millis(20), ok)
}

fn wait_every(within: Duration, every: Duration, mut ok: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + within;
    loop {
        if ok() {
            return true;
        }
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(every);
    }
}

/// Wait until `proc` is certainly gone (a failing `ps` is not gone). It looks
/// every 100 ms: each look is a `ps`, and four sequences run at once.
fn wait_gone(proc: &Proc, within: Duration) -> bool {
    wait_every(within, Duration::from_millis(100), || proc.gone())
}

/// The shell script that starts a tool: it writes its own pid, sizes the
/// terminal (a child process, so the pid is the shell's for a moment), then
/// becomes the tool with `exec`. Its text is in the shell's own command line
/// until the `exec`, which is how a recorded pid can be told from the tool.
const WRAPPER_SCRIPT: &str = "echo $$ > \"$3\"; stty rows 50 cols 200; \
     [ -z \"$1\" ] || export DYLD_LIBRARY_PATH=\"$1\"; \
     [ -z \"$2\" ] || export DYLD_FALLBACK_LIBRARY_PATH=\"$2\"; shift 3; exec \"$@\"";

/// The binary on a pseudo terminal, and what it has drawn.
struct Tool {
    kind: Kind,
    script: Child,
    /// The tool itself (a grandchild of the test, under `script`).
    proc: Proc,
    out: Arc<Mutex<Vec<u8>>>,
    killed: bool,
    /// The test sent it SIGTERM.
    term_sent: bool,
    detached: bool,
    /// Its own driver's directory, for [`Kind::Embedded`].
    emb: Option<PathBuf>,
    /// The signal-stop ended it within [`STOP_BOUND`] (set at the stop).
    ended_on_term: Option<bool>,
    /// What `script` exited with once the tool ended: `script` passes on its
    /// child's status, and the tool is the child (the shell `exec`s it).
    script_status: Option<std::process::ExitStatus>,
}

/// Why `status`, the exit of a tool that was sent SIGTERM, is not a clean
/// stop: anything but 0 (a crash, a panic, a signal death).
fn exit_problem(status: std::process::ExitStatus) -> Option<String> {
    match (status.code(), status.success()) {
        (_, true) => None,
        (Some(code), false) => Some(format!("exited with status {code}")),
        (None, false) => Some(format!("ended abnormally ({status})")),
    }
}

/// The binary's arguments for a tool of `kind`, and its own driver's
/// directory for [`Kind::Embedded`]. A read every 100 ms, no history file.
fn arguments(world: &Path, kind: Kind, tag: &str, driver: &Path) -> (Vec<String>, Option<PathBuf>) {
    let mut args = vec!["--no-history".to_owned(), "--interval".into(), "100".into()];
    let mut emb = None;
    match kind {
        Kind::Passive => args.extend(["--aeron-dir".into(), driver.display().to_string()]),
        Kind::Attach => args.extend([
            "--aeron-dir".into(),
            driver.display().to_string(),
            "--control".into(),
            "aeron:ipc".into(),
        ]),
        Kind::Embedded => {
            let dir = world.join(format!("emb-{tag}"));
            args.extend([
                "--embedded".into(),
                "--embedded-dir".into(),
                dir.display().to_string(),
            ]);
            emb = Some(dir);
        }
    }
    (args, emb)
}

/// `script` running `line` on a pseudo terminal, with the status of `line`
/// as its own. macOS takes the command as arguments; util-linux takes one
/// string for `$SHELL -c` (`-e`: pass on the child's status), so the line is
/// quoted for it.
fn script_command(line: &[String]) -> Command {
    let mut script = Command::new("script");
    if cfg!(target_os = "macos") {
        script.args(["-q", "/dev/null"]).args(line);
    } else {
        let quoted: Vec<String> = line
            .iter()
            .map(|a| format!("'{}'", a.replace('\'', "'\\''")))
            .collect();
        script.args(["-qfec", &quoted.join(" "), "/dev/null"]);
    }
    script
}

impl Tool {
    fn start(
        world: &Path,
        kind: Kind,
        tag: &str,
        driver: &Path,
        stand_in: Option<&Path>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        use std::io::Read as _;
        let bin = stand_in.map_or_else(
            || {
                std::env::var_os("ERGO_AERON_BIN")
                    .unwrap_or_else(|| env!("CARGO_BIN_EXE_ergo-aeron-tools").into())
            },
            |p| p.as_os_str().to_owned(),
        );
        let pidfile = world.join(format!("{tag}.pid"));
        let dyld = ["DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"]
            .map(|name| std::env::var(name).unwrap_or_default());
        let (args, emb) = arguments(world, kind, tag, driver);
        let line = [
            "sh".to_owned(),
            "-c".into(),
            WRAPPER_SCRIPT.into(),
            "sh".into(),
            dyld[0].clone(),
            dyld[1].clone(),
            pidfile.display().to_string(),
            bin.to_string_lossy().into_owned(),
        ]
        .into_iter()
        .chain(args)
        .collect::<Vec<_>>();
        let mut script = script_command(&line);
        sandbox_env(&mut script, world);
        let mut child = script
            .env("SHELL", "/bin/sh")
            .env("TERM", "xterm-256color")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child.stdout.take().ok_or("no stdout")?;
        let out = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&out);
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
        });
        let mut tool = Self {
            kind,
            script: child,
            proc: Proc::default(),
            out,
            killed: false,
            term_sent: false,
            detached: false,
            emb,
            ended_on_term: None,
            script_status: None,
        };
        let mut pid = 0;
        let started = wait_until(Duration::from_secs(8), || {
            // Whole line only: a half-written number is another pid.
            std::fs::read_to_string(&pidfile)
                .ok()
                .filter(|t| t.ends_with('\n'))
                .and_then(|t| t.trim().parse().ok())
                .map(|p| pid = p)
                .is_some()
        });
        if !started {
            return Err("the binary never started".into());
        }
        // Recorded only once the shell has become the binary (its command
        // line names the tool's own directory) while `script` is still there
        // to have started it: a pid that is not that, or whose parent is
        // gone, may be any process. Until then a drop signals nothing.
        let want = tool.emb.clone().unwrap_or_else(|| driver.to_path_buf());
        let mut script_ended = false;
        wait_every(Duration::from_secs(8), Duration::from_millis(100), || {
            script_ended = !matches!(tool.script.try_wait(), Ok(None));
            if script_ended {
                return true;
            }
            tool.proc = Proc::of(pid)
                .ok()
                .filter(|p| is_spawned_tool(&p.identity, &want))
                .unwrap_or_default();
            tool.proc.pid != 0
        });
        if script_ended {
            return Err("`script` ended before the tool could be recorded".into());
        }
        if tool.proc.pid == 0 {
            return Err(format!("pid {pid} never became the tool").into());
        }
        if !wait_until(Duration::from_secs(20), || tool.text().contains("label")) {
            return Err(format!("the first screen never drew: {:?}", tool.text()).into());
        }
        Ok(tool)
    }

    /// What the screen drew, without escape sequences or white space: the
    /// terminal UI draws only the cells that changed, so a phrase has cursor
    /// moves where its spaces are.
    fn text(&self) -> String {
        let raw = self
            .out
            .lock()
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let mut plain = String::with_capacity(raw.len());
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                if chars.next() == Some('[') {
                    for end in chars.by_ref() {
                        if ('@'..='~').contains(&end) {
                            break;
                        }
                    }
                }
            } else if !c.is_whitespace() {
                plain.push(c);
            }
        }
        plain
    }

    #[cfg(feature = "archive")]
    fn send(&mut self, keys: &[u8]) -> TestResult {
        use std::io::Write as _;
        let stdin = self.script.stdin.as_mut().ok_or("no stdin")?;
        stdin.write_all(keys)?;
        stdin.flush()?;
        Ok(())
    }

    fn running(&self) -> bool {
        self.proc.running()
    }

    /// Keep `script`'s exit status once it has ended (`try_wait` reaps it).
    fn note_exit(&mut self) {
        if self.script_status.is_none()
            && let Ok(Some(status)) = self.script.try_wait()
        {
            self.script_status = Some(status);
        }
    }
}

impl Drop for Tool {
    fn drop(&mut self) {
        self.proc.signal("KILL");
        let _ = self.script.kill();
        let _ = self.script.wait();
    }
}

/// What the properties judge: the whole state of one sequence, as observed.
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a plain record of independent observations, one per property input"
)]
struct State {
    /// The actions run, for the messages.
    sequence: String,
    stopped: bool,
    driver_dir: PathBuf,
    driver_up: bool,
    /// The driver directory's files when its driver last started.
    driver_files_at_start: BTreeSet<String>,
    driver_files_now: BTreeSet<String>,
    ever_attached: bool,
    /// The most client heartbeat counters the driver showed after any action.
    clients_max: usize,
    /// The driver was up and its clients could not be counted at some point.
    client_read_failed: bool,
    driver_up_at_read: bool,
    /// The driver's client counters now (`None`: the driver is not readable).
    clients_now: Option<usize>,
    /// The to-driver ring buffer's marks when the live driver started (what a
    /// client's connect or request would advance, with or without a counter).
    ring_start: Option<Marks>,
    /// The marks at the start and when they were last seen to differ.
    ring_moved: Option<(Marks, Marks)>,
    tools: Vec<ToolState>,
    sandbox_files: BTreeSet<String>,
    /// Command lines of processes of this sequence still running.
    leftover: Vec<String>,
    /// What the dry run changed, one line each.
    dry_run_delta: Vec<String>,
    /// Evidence the run could not read (a directory, a process table): each
    /// is a violation, never an empty answer.
    read_errors: Vec<String>,
}

#[derive(Clone, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a plain record of independent observations, one per property input"
)]
struct ToolState {
    kind: Kind,
    running: bool,
    killed: bool,
    detached: bool,
    rss_kib: Option<u64>,
    /// Files held under the driver's directory (for a tool that reads it).
    held: Option<Held>,
    emb_dir_exists: Option<bool>,
    ended_on_term: Option<bool>,
    /// It is no longer running, and neither the test's kill nor its stop ended it.
    died_alone: bool,
    /// Why the stop was not a clean exit (its status was not 0, or `script`
    /// never reported one); `None` for a tool not stopped by SIGTERM.
    exit_problem: Option<String>,
    /// Writable mappings of the live driver's `cnc.dat` (Linux): a tool that
    /// maps it for writing is an Aeron client, with or without a counter.
    cnc_write_maps: Vec<String>,
}

/// Counts of what the run saw, so the test can tell it did not run empty.
#[derive(Default)]
struct Seen {
    sequences: AtomicUsize,
    live_held_checks: AtomicUsize,
    attach_clients: AtomicUsize,
    rss_samples: AtomicUsize,
    max_rss_kib: AtomicUsize,
    dry_runs: AtomicUsize,
    graceful_stops: AtomicUsize,
    /// Tools that ended on SIGTERM with exit status 0.
    clean_exits: AtomicUsize,
    /// Sequences with no `Attach` whose driver's ring buffer was watched
    /// while a tool ran.
    ring_watched: AtomicUsize,
}

/// The driver's header, its directory's files and the sandbox's files, at one
/// moment (`pulse` is `None` when the header cannot be read).
#[derive(Clone, Debug)]
struct Observed {
    pulse: Option<Pulse>,
    driver_files: BTreeSet<String>,
    sandbox: BTreeSet<String>,
}

/// What the dry-run command did: its exit and what it printed.
#[derive(Clone, Debug)]
struct Ran {
    success: bool,
    stdout: String,
}

/// A directory's files with their bytes.
type Files = Vec<(String, Vec<u8>)>;

/// The names in `set` that `skip` does not leave out.
fn compared(set: &BTreeSet<String>, skip: impl Fn(&str) -> bool) -> BTreeSet<&str> {
    set.iter()
        .map(String::as_str)
        .filter(|f| !skip(f))
        .collect()
}

/// Which tools ran beside a dry run: what they legitimately change is left
/// out of the before and after comparison, and nothing else is.
#[derive(Clone, Copy, Debug, Default)]
struct Beside {
    /// An embedded tool runs: its own driver directory in the sandbox changes.
    embedded: bool,
    /// An attached tool runs: its client adds and removes files under the
    /// driver directory.
    client: bool,
}

/// Whether `stdout` says `driver pid <pid>` with that whole number (pid 412
/// is not pid 4121).
fn says_driver_pid(stdout: &str, pid: i64) -> bool {
    let said = format!("driver pid {pid}");
    stdout.match_indices(&said).any(|(at, _)| {
        !stdout[at + said.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    })
}

/// What a dry run got wrong, one line each: it must run, say it is a dry run
/// and name the driver, leave the driver alive and the same one, and touch
/// neither the driver's files nor the sandbox (leaving out what the tools
/// beside it, `beside`, change on their own).
fn dry_run_findings(
    before: &Observed,
    after: &Observed,
    ran: &Result<Ran, String>,
    now: i64,
    beside: Beside,
) -> Vec<String> {
    let mut found = Vec::new();
    // The driver it must name; a driver that could not be read before the
    // run gives nothing to compare with.
    let named = before.pulse.map(|p| p.pid);
    match (ran, named) {
        (Err(e), _) => found.push(format!("cannot run: {e}")),
        (Ok(r), _) if !r.success || !r.stdout.contains("DRY RUN") => {
            found.push(format!("exit success {}: {}", r.success, r.stdout));
        }
        (Ok(r), Some(pid)) if !says_driver_pid(&r.stdout, pid) => {
            found.push(format!(
                "the output never says `driver pid {pid}`: {}",
                r.stdout
            ));
        }
        (Ok(_), None) => found.push("the driver could not be read before the run".into()),
        (Ok(_), Some(_)) => {}
    }
    let ids = |o: &Observed| o.pulse.map(|p| (p.pid, p.start_ms));
    if ids(before) != ids(after) || after.pulse.is_none() {
        found.push(format!(
            "driver identity {:?} -> {:?}",
            ids(before),
            ids(after)
        ));
    }
    // Same pid and start time is also what a driver that was stopped keeps
    // (its heartbeat is cleared, or goes stale): it must still be running.
    if let Some(was) = &before.pulse {
        let live = classify(was, after.pulse.as_ref(), now, false);
        if live != Liveness::Running {
            found.push(format!("the driver is no longer running: {live:?}"));
        }
    }
    // An attached tool's client adds and removes files below the driver
    // directory's top level; an embedded tool's own driver lives in the
    // sandbox. Only those are left out of the comparison.
    let client = |f: &str| beside.client && f.contains('/');
    let embedded = |f: &str| beside.embedded && f.starts_with("emb-embedded");
    if compared(&before.driver_files, client) != compared(&after.driver_files, client) {
        found.push("the driver directory's files changed".into());
    }
    let (was, is) = (
        compared(&before.sandbox, embedded),
        compared(&after.sandbox, embedded),
    );
    if was != is {
        found.push(format!(
            "the sandbox changed: {:?}",
            is.symmetric_difference(&was)
        ));
    }
    found
}

/// One sequence in its own sandbox, with what it started.
struct World {
    sandbox: PathBuf,
    id: String,
    /// Dropped first (fields drop in order): the tools end before the driver
    /// they read does, so a panic never leaves one watching a gone driver.
    tools: Vec<Tool>,
    driver: Option<Fixture>,
    driver_dir: PathBuf,
    ups: usize,
    state: State,
    /// A program to run in place of the binary (the tests of the model).
    stand_in: Option<PathBuf>,
}

/// The name of sequence `index` in the scratch: this run's process id and
/// start time (a pid alone is reused, and failed runs keep their sandboxes).
fn sequence_id(index: usize) -> String {
    static RUN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let run = RUN.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{}-{nanos:x}", std::process::id())
    });
    format!("lc{run}-{index}")
}

fn world_for(index: usize, sequence: &[Action]) -> Result<World, Box<dyn std::error::Error>> {
    let id = sequence_id(index);
    // In the test scratch on every platform (a failing sequence keeps its
    // sandbox for a look, and that must never be in memory).
    let sandbox = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aeron-tools-{id}-box"));
    let driver_dir = driver_root().join(format!("aeron-tools-{id}-{}", std::process::id()));
    no_white_space(&sandbox)?;
    no_white_space(&driver_dir)?;
    // A fresh directory only: one that exists (kept from a failed run) holds
    // files this run did not write.
    std::fs::create_dir(&sandbox)?;
    for sub in ["home", "cwd", "tmp"] {
        std::fs::create_dir(sandbox.join(sub))?;
    }
    Ok(World {
        state: State {
            sequence: format!("{sequence:?}"),
            driver_dir: driver_dir.clone(),
            ..State::default()
        },
        sandbox,
        id,
        driver: None,
        driver_dir,
        ups: 0,
        tools: Vec::new(),
        stand_in: None,
    })
}

impl World {
    fn run(&mut self, action: Action, seen: &Seen) -> TestResult {
        match action {
            Action::DriverUp => {
                self.ups += 1;
                // A stopped driver leaves its directory, as a crashed one does.
                let fx = Fixture::start_with(&self.id, |ctx| {
                    ctx.set_dir_delete_on_shutdown(false)?;
                    Ok(())
                })?;
                self.driver_dir.clone_from(&fx.dir);
                self.state.driver_dir.clone_from(&fx.dir);
                self.state.driver_files_at_start = self.list(&fx.dir.clone(), false);
                // A new driver is a new file: its own baseline (a move seen
                // on an earlier driver stays noted).
                self.state.ring_start = ring_tail(&fx.dir)
                    .inspect_err(|e| self.state.read_errors.push(format!("ring tail: {e}")))
                    .ok();
                self.driver = Some(fx);
            }
            Action::DriverDown => self.driver = None,
            Action::Passive => self.start(Kind::Passive, "passive")?,
            #[cfg(feature = "archive")]
            Action::Attach => {
                self.start(Kind::Attach, "attach")?;
                self.state.ever_attached = true;
                // The opt-in action does open a client: otherwise the "no
                // client" properties would hold of any tool.
                if !wait_until(Duration::from_secs(20), || {
                    clients(&self.driver_dir).is_some_and(|n| n > 0)
                }) {
                    return Err("the attached tool never opened a client".into());
                }
                seen.attach_clients.fetch_add(1, Ordering::SeqCst);
            }
            Action::Embedded => self.start(Kind::Embedded, "embedded")?,
            #[cfg(feature = "archive")]
            Action::Detach => self.detach()?,
            Action::Kill => {
                // The model says a tool runs; if none does, one died alone,
                // and that is the finding, not a no-op.
                let Some(tool) = self.tools.iter_mut().find(|t| t.running()) else {
                    return Err("no running tool to kill (one died on its own)".into());
                };
                if !tool.proc.signal("KILL") {
                    return Err(
                        "SIGKILL was not sent: the tool is no longer the recorded process".into(),
                    );
                }
                tool.killed = true;
                let proc = tool.proc.clone();
                if !wait_gone(&proc, KILL_BOUND) {
                    return Err("SIGKILL did not end the tool".into());
                }
            }
            Action::Stop => {
                let Some(tool) = self.tools.iter_mut().find(|t| t.running()) else {
                    return Err("no running tool to stop (one died on its own)".into());
                };
                if !tool.proc.signal("TERM") {
                    return Err(
                        "SIGTERM was not sent: the tool is no longer the recorded process".into(),
                    );
                }
                tool.term_sent = true;
                let proc = tool.proc.clone();
                let ended = wait_gone(&proc, STOP_BOUND);
                tool.ended_on_term = Some(ended);
                if ended {
                    seen.graceful_stops.fetch_add(1, Ordering::SeqCst);
                }
            }
            Action::DryRun => {
                self.dry_run();
                seen.dry_runs.fetch_add(1, Ordering::SeqCst);
            }
        }
        self.state.driver_up = self.driver.is_some();
        self.sample_clients();
        Ok(())
    }

    /// Note the driver's client count; a driver that is up and cannot be
    /// read is a finding, never a zero.
    fn sample_clients(&mut self) {
        if self.driver.is_none() {
            return;
        }
        match clients(&self.driver_dir) {
            Some(n) => self.state.clients_max = self.state.clients_max.max(n),
            None => self.state.client_read_failed = true,
        }
        match (self.state.ring_start, ring_tail(&self.driver_dir)) {
            (Some(start), Ok(now)) if now != start => self.state.ring_moved = Some((start, now)),
            (_, Err(e)) => self.state.read_errors.push(format!("ring tail: {e}")),
            _ => {}
        }
    }

    fn start(&mut self, kind: Kind, tag: &str) -> TestResult {
        let tag = format!("{tag}{}", self.tools.len());
        let tool = Tool::start(
            &self.sandbox,
            kind,
            &tag,
            &self.driver_dir,
            self.stand_in.as_deref(),
        )?;
        self.tools.push(tool);
        Ok(())
    }

    #[cfg(feature = "archive")]
    fn detach(&mut self) -> TestResult {
        let dir = self.driver_dir.clone();
        let up = self.driver.is_some();
        let Some(tool) = self
            .tools
            .iter_mut()
            .find(|t| t.kind == Kind::Attach && t.running() && !t.detached)
        else {
            return Err("no running attached tool to detach (it died on its own)".into());
        };
        tool.send(b"c")?;
        if !wait_until(Duration::from_secs(15), || {
            tool.text().contains("DetachtheAeronclient")
        }) {
            return Err(format!("no detach box: {:?}", tool.text()).into());
        }
        let clients_before = clients(&dir);
        tool.send(b"\r")?;
        tool.detached = true;
        // The detach is done when the client is gone from the driver: a kill
        // straight after it would otherwise catch the tool mid-close.
        if up {
            let before = clients_before.ok_or("the driver's clients could not be counted")?;
            if !wait_every(Duration::from_secs(10), Duration::from_millis(50), || {
                clients(&dir).is_some_and(|n| n < before)
            }) {
                return Err("the detach never closed the client".into());
            }
        }
        Ok(())
    }

    /// What `dir` holds; a directory that cannot be read is a finding
    /// (`missing_ok`: a driver directory that was never made is empty).
    fn list(&mut self, dir: &Path, missing_ok: bool) -> BTreeSet<String> {
        try_listing(dir, missing_ok).unwrap_or_else(|e| {
            self.state.read_errors.push(format!("listing {e}"));
            BTreeSet::new()
        })
    }

    /// What the dry run's neighbours look like now.
    fn observed(&mut self) -> Observed {
        let (driver_dir, sandbox) = (self.driver_dir.clone(), self.sandbox.clone());
        Observed {
            pulse: pulse(&driver_dir).ok(),
            driver_files: self.list(&driver_dir, self.ups == 0),
            sandbox: self.list(&sandbox, false),
        }
    }

    /// `driver terminate --dry-run`, and what it changed.
    fn dry_run(&mut self) {
        let beside = Beside {
            embedded: self
                .tools
                .iter()
                .any(|t| t.kind == Kind::Embedded && t.running()),
            client: self
                .tools
                .iter()
                .any(|t| t.kind == Kind::Attach && t.running()),
        };
        let before = self.observed();
        let mut command = common::ergo_aeron_tools();
        sandbox_env(&mut command, &self.sandbox);
        command.arg("--aeron-dir").arg(&self.driver_dir).args([
            "--write",
            "driver",
            "terminate",
            "--dry-run",
        ]);
        let out = run_bounded(command, COMMAND_BOUND);
        let after = self.observed();
        let ran = out.map(|o| Ran {
            success: o.status.success(),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        });
        self.state
            .dry_run_delta
            .extend(dry_run_findings(&before, &after, &ran, now_ms(), beside));
    }

    /// Fill in what the properties read about the running tools.
    fn observe(&mut self, seen: &Seen) {
        // A closed client leaves the driver's list a moment later: wait for
        // the count to reach what is allowed, for a bounded time. A tool
        // that is not detached and runs, or was killed (it could not close
        // its client), may have one.
        let allowed = self
            .tools
            .iter()
            .filter(|t| t.kind == Kind::Attach && !t.detached && (t.killed || t.running()))
            .count();
        if self.driver.is_some() {
            wait_until(Duration::from_secs(10), || {
                clients(&self.driver_dir).is_some_and(|n| n <= allowed)
            });
        }
        self.sample_clients();
        self.state.driver_up_at_read = self.driver.is_some();
        self.state.clients_now = self.driver.as_ref().and_then(|_| {
            try_clients(&self.driver_dir)
                .inspect_err(|e| println!("lifecycle: clients unreadable: {e}"))
                .ok()
        });
        let (driver_dir, sandbox) = (self.driver_dir.clone(), self.sandbox.clone());
        self.state.driver_files_now = self.list(&driver_dir, self.ups == 0);
        self.state.sandbox_files = self.list(&sandbox, false);
        let driver_gone = self.driver.is_none() && self.ups > 0;
        let dir = self.driver_dir.clone();
        let (stopped, driver_up) = (self.state.stopped, self.driver.is_some());
        for tool in &mut self.tools {
            tool.note_exit();
        }
        let mut errors = Vec::new();
        let tools = self
            .tools
            .iter()
            .map(|t| {
                let first = t.proc.state();
                if let Err(e) = &first {
                    errors.push(format!("the state of a {:?} tool: {e}", t.kind));
                }
                let reads_driver = t.kind != Kind::Embedded;
                let held = (first == Ok(true) && driver_gone && reads_driver)
                    .then(|| released(&t.proc, t.kind, &dir));
                if held.is_some() {
                    seen.live_held_checks.fetch_add(1, Ordering::SeqCst);
                }
                let rss_kib = if first == Ok(true) {
                    rss_kib(t.proc.pid).ok()
                } else {
                    None
                };
                if let Some(kib) = rss_kib {
                    seen.rss_samples.fetch_add(1, Ordering::SeqCst);
                    seen.max_rss_kib
                        .fetch_max(usize::try_from(kib).unwrap_or(usize::MAX), Ordering::SeqCst);
                }
                // Those reads can take seconds: a tool that ended meanwhile is
                // not running now, and was not running for them.
                let second = t.proc.state();
                if let Err(e) = &second {
                    errors.push(format!("the state of a {:?} tool afterwards: {e}", t.kind));
                }
                let running = first == Ok(true) && second == Ok(true);
                let emb_dir_exists = t.emb.as_ref().and_then(|d| {
                    d.try_exists()
                        .inspect_err(|e| errors.push(format!("{}: {e}", d.display())))
                        .ok()
                });
                // A tool that ended on SIGTERM must have exited with 0. Until
                // `script` has reported (it follows its child), the status is
                // not known yet; after the stop, a missing one is a finding.
                let exit_problem = (t.term_sent && !t.killed && t.ended_on_term == Some(true))
                    .then(|| match t.script_status {
                        Some(status) => exit_problem(status),
                        None if stopped => Some("`script` reported no exit status".to_owned()),
                        None => None,
                    })
                    .flatten();
                let cnc_write_maps = if cfg!(target_os = "linux")
                    && running
                    && driver_up
                    && t.kind != Kind::Attach
                {
                    cnc_write_maps(t.proc.pid, &dir).unwrap_or_else(|e| {
                        errors.push(e);
                        Vec::new()
                    })
                } else {
                    Vec::new()
                };
                ToolState {
                    kind: t.kind,
                    running,
                    killed: t.killed,
                    detached: t.detached,
                    rss_kib,
                    held,
                    emb_dir_exists,
                    ended_on_term: t.ended_on_term,
                    died_alone: !running && !t.killed && !t.term_sent,
                    exit_problem,
                    cnc_write_maps,
                }
            })
            .collect();
        self.state.tools = tools;
        self.state.read_errors.extend(errors);
    }

    /// SIGTERM every running tool and see that it ends. A tool that was
    /// already gone, with no kill or term from the test, died alone and is
    /// not counted as a graceful stop.
    fn stop(&mut self, seen: &Seen) {
        for tool in self.tools.iter_mut().filter(|t| t.running()) {
            tool.term_sent = tool.proc.signal("TERM") || tool.term_sent;
        }
        for tool in &mut self.tools {
            if tool.killed || !tool.term_sent || tool.ended_on_term.is_some() {
                continue;
            }
            let proc = tool.proc.clone();
            let ended = wait_gone(&proc, STOP_BOUND);
            tool.ended_on_term = Some(ended);
            if ended {
                seen.graceful_stops.fetch_add(1, Ordering::SeqCst);
            }
        }
        // `script` leaves once its child has: wait for it, so the process
        // listing below does not catch it on its way out.
        for tool in &mut self.tools {
            wait_until(Duration::from_secs(8), || {
                tool.note_exit();
                tool.script_status.is_some()
            });
            if tool.term_sent
                && !tool.killed
                && tool
                    .script_status
                    .is_some_and(|s| exit_problem(s).is_none())
            {
                seen.clean_exits.fetch_add(1, Ordering::SeqCst);
            }
        }
        // Only now is whatever is left a leftover; the Drop kills it.
        self.driver = None;
        self.state.stopped = true;
        self.state.leftover = processes_mentioning(&[
            self.sandbox.display().to_string(),
            self.driver_dir.display().to_string(),
        ]);
        self.observe(seen);
    }
}

/// Whether `dir` is in memory (`/dev/shm`): a kept directory there is RAM
/// until the machine restarts.
fn is_shared_memory(dir: &Path) -> bool {
    dir.starts_with("/dev/shm")
}

/// Run one sequence and return every violation, each naming the sequence.
fn judge_sequence(index: usize, sequence: &[Action], seen: &Seen) -> Vec<String> {
    judge_sequence_with(index, sequence, seen, None)
}

/// [`judge_sequence`], with `stand_in` (a program) run instead of the binary:
/// the way the model's own tests give it a tool that misbehaves.
fn judge_sequence_with(
    index: usize,
    sequence: &[Action],
    seen: &Seen,
    stand_in: Option<&Path>,
) -> Vec<String> {
    let mut world = match world_for(index, sequence) {
        Ok(w) => w,
        Err(e) => return vec![format!("{sequence:?}: cannot set up: {e}")],
    };
    world.stand_in = stand_in.map(Path::to_path_buf);
    let mut out = Vec::new();
    for &action in sequence {
        if let Err(e) = world.run(action, seen) {
            out.push(format!("{sequence:?}: {action:?} failed: {e}"));
            break;
        }
    }
    world.observe(seen);
    if !world.state.ever_attached && world.state.ring_start.is_some() && !world.tools.is_empty() {
        seen.ring_watched.fetch_add(1, Ordering::SeqCst);
    }
    out.extend(properties::judge(&world.state));
    world.stop(seen);
    out.extend(properties::judge(&world.state));
    // Keep the sandbox of a failing sequence for a look; remove a clean one.
    if out.is_empty() {
        drop(world.tools);
        let _ = std::fs::remove_dir_all(&world.sandbox);
        let _ = std::fs::remove_dir_all(&world.driver_dir);
    } else if is_shared_memory(&world.driver_dir) {
        // The driver's directory is memory here: keep its file names beside
        // the sandbox, and free the memory (the tools and the driver first).
        let names = try_listing(&world.driver_dir, true)
            .map_or_else(|e| e, |set| set.into_iter().collect::<Vec<_>>().join("\n"));
        let _ = std::fs::write(world.sandbox.join("driver-files.txt"), names);
        drop(world.tools);
        drop(world.driver);
        let _ = std::fs::remove_dir_all(&world.driver_dir);
    }
    seen.sequences.fetch_add(1, Ordering::SeqCst);
    out
}

/// A property paired with its function's name, so the two cannot drift apart.
macro_rules! property {
    ($name:ident) => {
        (stringify!($name), $name)
    };
}

mod properties {
    use std::path::Path;

    use super::{Held, Kind, RSS_CEILING_KIB, State};

    /// A property: what it says in a line, and its judgement of a state.
    pub type Property = (&'static str, fn(&State) -> Vec<String>);

    /// Every property, in the order of the module docs.
    pub const ALL: &[Property] = &[
        property!(no_process_left_behind),
        property!(no_file_held_after_the_driver_is_gone),
        property!(writes_stay_inside_the_sandbox),
        property!(passive_modes_add_no_file_to_the_live_driver),
        property!(passive_modes_send_nothing_to_the_driver),
        property!(passive_modes_create_no_client),
        property!(clients_never_exceed_the_attached_tools),
        property!(a_dry_run_changes_nothing),
        property!(memory_stays_bounded),
        property!(an_embedded_driver_is_removed_on_a_graceful_stop),
        property!(no_tool_dies_by_itself),
        property!(the_evidence_could_be_read),
    ];

    /// Every property's violations of `state`, each prefixed with the
    /// sequence and the property's name.
    pub fn judge(state: &State) -> Vec<String> {
        ALL.iter()
            .flat_map(|(name, check)| {
                check(state)
                    .into_iter()
                    .map(move |why| format!("{}: {name}: {why}", state.sequence))
            })
            .collect()
    }

    /// After the stop, nothing of the sequence runs, and every tool that was
    /// not killed ended on SIGTERM.
    pub fn no_process_left_behind(state: &State) -> Vec<String> {
        if !state.stopped {
            return Vec::new();
        }
        let mut found: Vec<String> = state
            .leftover
            .iter()
            .map(|p| format!("still running: {p}"))
            .collect();
        found.extend(
            state
                .tools
                .iter()
                .filter(|t| t.ended_on_term == Some(false))
                .map(|t| format!("a {:?} tool did not end on SIGTERM in time", t.kind)),
        );
        found.extend(state.tools.iter().filter_map(|t| {
            t.exit_problem
                .as_ref()
                .map(|why| format!("a {:?} tool did not exit cleanly on SIGTERM: {why}", t.kind))
        }));
        found
    }

    /// A running tool holds no file under a stopped driver's directory.
    pub fn no_file_held_after_the_driver_is_gone(state: &State) -> Vec<String> {
        let mut found = Vec::new();
        for tool in state
            .tools
            .iter()
            .filter_map(|t| t.held.as_ref().map(|h| (t.kind, h)))
        {
            match tool.1 {
                Held::Checked(files) => found.extend(
                    files
                        .iter()
                        .take(3)
                        .map(|f| format!("a {:?} tool still holds {f}", tool.0)),
                ),
                Held::Unavailable(why) if super::held_facility_expected() => {
                    found.push(format!("no evidence where it is expected: {why}"));
                }
                Held::Unavailable(_) => {}
            }
        }
        found
    }

    /// Only the tool's own embedded driver's directory, the pid files of the
    /// test, and the empty directories the tool was given appear.
    pub fn writes_stay_inside_the_sandbox(state: &State) -> Vec<String> {
        state
            .sandbox_files
            .iter()
            .filter(|f| {
                let top_pid = !f.contains('/')
                    && Path::new(f.as_str())
                        .extension()
                        .is_some_and(|e| e == "pid");
                // The embedded driver's directory, only for an embedded tool.
                let own_driver = f.starts_with("emb-embedded")
                    && state.tools.iter().any(|t| t.kind == Kind::Embedded);
                !(top_pid || matches!(f.as_str(), "home/" | "cwd/" | "tmp/") || own_driver)
            })
            .map(|f| format!("{f} appeared in the sandbox"))
            .collect()
    }

    /// With no client opened on purpose, the driver's directory gains no file.
    pub fn passive_modes_add_no_file_to_the_live_driver(state: &State) -> Vec<String> {
        if state.ever_attached || !state.driver_up {
            return Vec::new();
        }
        state
            .driver_files_now
            .difference(&state.driver_files_at_start)
            .map(|f| format!("{f} was added to the driver's directory"))
            .collect()
    }

    /// With no `Attach`, nothing a client would send reached the driver: its
    /// to-driver ring buffer's tail and correlation counter did not move, and
    /// no tool mapped its `cnc.dat` for writing. This sees a connect-only
    /// client, which has no counter (the driver lists a client once it asks
    /// for a resource).
    pub fn passive_modes_send_nothing_to_the_driver(state: &State) -> Vec<String> {
        if state.ever_attached {
            return Vec::new();
        }
        let mut found = Vec::new();
        if let Some((from, to)) = state.ring_moved {
            found.push(format!(
                "the to-driver ring buffer's (tail, correlation) moved from {from:?} to {to:?}"
            ));
        }
        found.extend(state.tools.iter().flat_map(|t| {
            t.cnc_write_maps
                .iter()
                .map(move |m| format!("a {:?} tool maps cnc.dat for writing: {m}", t.kind))
        }));
        found
    }

    /// With no `Attach`, no client heartbeat counter ever showed.
    pub fn passive_modes_create_no_client(state: &State) -> Vec<String> {
        if state.ever_attached {
            return Vec::new();
        }
        let mut found = Vec::new();
        if state.client_read_failed {
            found.push("the driver's clients could not be counted".to_owned());
        }
        if state.clients_max > 0 {
            found.push(format!("the driver showed {} client(s)", state.clients_max));
        }
        found
    }

    /// The driver's clients are at most the attached tools not detached that
    /// run or were killed (SIGKILL cannot close a client; the driver times it
    /// out). A driver that is up and cannot be read is a violation, not zero
    /// clients, and so is a count that failed at any point.
    pub fn clients_never_exceed_the_attached_tools(state: &State) -> Vec<String> {
        let allowed = state
            .tools
            .iter()
            .filter(|t| t.kind == Kind::Attach && !t.detached && (t.running || t.killed))
            .count();
        let mut found = Vec::new();
        match state.clients_now {
            Some(n) if n > allowed => found.push(format!(
                "{n} client(s) on the driver, {allowed} attached tool(s) may have one"
            )),
            None if state.driver_up_at_read => {
                found.push("the driver is up and its clients cannot be counted".into());
            }
            _ => {}
        }
        if state.ever_attached && state.client_read_failed {
            found.push("the driver's clients could not be counted at some point".into());
        }
        found
    }

    /// The dry run changed nothing it was watched for.
    pub fn a_dry_run_changes_nothing(state: &State) -> Vec<String> {
        state.dry_run_delta.clone()
    }

    /// No running tool's resident set is over the ceiling.
    pub fn memory_stays_bounded(state: &State) -> Vec<String> {
        state
            .tools
            .iter()
            .filter_map(|t| match t.rss_kib {
                Some(r) if r > RSS_CEILING_KIB => Some(format!(
                    "a {:?} tool uses {r} KiB, over {RSS_CEILING_KIB} KiB",
                    t.kind
                )),
                None if t.running => Some(format!(
                    "the memory of a running {:?} tool could not be read",
                    t.kind
                )),
                _ => None,
            })
            .collect()
    }

    /// A tool that ended with no signal from the test crashed or quit.
    pub fn no_tool_dies_by_itself(state: &State) -> Vec<String> {
        state
            .tools
            .iter()
            .filter(|t| t.died_alone)
            .map(|t| format!("a {:?} tool ended with no signal from the test", t.kind))
            .collect()
    }

    /// Every directory and process table the run needed could be read.
    pub fn the_evidence_could_be_read(state: &State) -> Vec<String> {
        state
            .read_errors
            .iter()
            .map(|e| format!("could not read: {e}"))
            .collect()
    }

    /// While an embedded tool runs, its own driver directory exists (a tool
    /// that ignored the directory it was given would otherwise pass); after
    /// SIGTERM that directory is gone.
    pub fn an_embedded_driver_is_removed_on_a_graceful_stop(state: &State) -> Vec<String> {
        let mut found: Vec<String> = state
            .tools
            .iter()
            .filter(|t| {
                t.kind == Kind::Embedded
                    && !t.running
                    && !t.killed
                    && t.emb_dir_exists == Some(true)
            })
            .map(|_| "the embedded driver's directory is still there".to_owned())
            .collect();
        found.extend(
            state
                .tools
                .iter()
                .filter(|t| {
                    t.kind == Kind::Embedded && t.running && t.emb_dir_exists == Some(false)
                })
                .map(|_| "the embedded driver never made the directory it was given".to_owned()),
        );
        found
    }
}

#[test]
fn every_sequence_of_up_to_three_actions_keeps_the_live_system_rule() -> TestResult {
    let began = Instant::now();
    let all = sequences();
    println!(
        "lifecycle: {} sequences of up to {MAX_LEN} actions from {} actions",
        all.len(),
        ACTIONS.len()
    );
    let seen = Seen::default();
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::<(usize, Vec<String>)>::new());
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(sequence) = all.get(i) else { break };
                    let out = judge_sequence(i, sequence, &seen);
                    if !out.is_empty()
                        && let Ok(mut f) = found.lock()
                    {
                        f.push((i, out));
                    }
                }
            });
        }
    });
    let mut found = found.into_inner().map_err(|_| "poisoned")?;
    found.sort();
    println!(
        "lifecycle: judged {} sequences in {:?}; live held-file checks {}, attach clients seen {}, rss samples {} (largest {} KiB, ceiling {RSS_CEILING_KIB} KiB), dry runs {}, graceful stops {} (clean exits {}), passive sequences with the ring buffer watched {}",
        seen.sequences.load(Ordering::SeqCst),
        began.elapsed(),
        seen.live_held_checks.load(Ordering::SeqCst),
        seen.attach_clients.load(Ordering::SeqCst),
        seen.rss_samples.load(Ordering::SeqCst),
        seen.max_rss_kib.load(Ordering::SeqCst),
        seen.dry_runs.load(Ordering::SeqCst),
        seen.graceful_stops.load(Ordering::SeqCst),
        seen.clean_exits.load(Ordering::SeqCst),
        seen.ring_watched.load(Ordering::SeqCst),
    );
    let lines: Vec<String> = found.into_iter().flat_map(|(_, v)| v).collect();
    assert!(
        lines.is_empty(),
        "{} violations:\n{}",
        lines.len(),
        lines.join("\n")
    );
    // The run was not empty: every kind of evidence was gathered.
    assert_eq!(seen.sequences.load(Ordering::SeqCst), all.len());
    assert!(
        seen.live_held_checks.load(Ordering::SeqCst) > 0,
        "no tool was judged after a driver went"
    );
    assert!(
        seen.rss_samples.load(Ordering::SeqCst) > 0,
        "no memory was measured"
    );
    assert!(seen.dry_runs.load(Ordering::SeqCst) > 0, "no dry run ran");
    assert!(
        seen.graceful_stops.load(Ordering::SeqCst) > 0,
        "no tool was stopped"
    );
    assert_eq!(
        seen.clean_exits.load(Ordering::SeqCst),
        seen.graceful_stops.load(Ordering::SeqCst),
        "a graceful stop did not report a clean exit"
    );
    assert!(
        seen.ring_watched.load(Ordering::SeqCst) > 0,
        "no passive sequence had its ring buffer watched"
    );
    #[cfg(feature = "archive")]
    assert!(
        seen.attach_clients.load(Ordering::SeqCst) > 0,
        "no attach opened a client"
    );
    Ok(())
}

/// A state in which every property holds.
fn clean_state() -> State {
    State {
        sequence: "[broken]".into(),
        driver_dir: PathBuf::from("/driver"),
        ..State::default()
    }
}

/// A healthy running tool of `kind`.
const fn healthy_tool(kind: Kind) -> ToolState {
    ToolState {
        kind,
        running: true,
        killed: false,
        detached: false,
        rss_kib: Some(1),
        held: None,
        emb_dir_exists: None,
        ended_on_term: Some(true),
        died_alone: false,
        exit_problem: None,
        cnc_write_maps: Vec::new(),
    }
}

/// Evidence the run could not read, and the client count's two
/// loose ends (a detach then kill must not excuse a client; a failed count
/// counts when a tool was attached).
fn broken_states_four() -> Vec<(properties::Property, State)> {
    use properties::*;
    let base = clean_state();
    vec![
        (
            property!(the_evidence_could_be_read),
            State {
                read_errors: vec!["ps exited Some(2)".into()],
                ..base.clone()
            },
        ),
        (
            property!(clients_never_exceed_the_attached_tools),
            State {
                clients_now: Some(1),
                driver_up_at_read: true,
                ever_attached: true,
                tools: vec![ToolState {
                    running: false,
                    killed: true,
                    detached: true,
                    ..healthy_tool(Kind::Attach)
                }],
                ..base.clone()
            },
        ),
        (
            property!(clients_never_exceed_the_attached_tools),
            State {
                client_read_failed: true,
                ever_attached: true,
                ..base
            },
        ),
    ]
}

/// More broken states, for properties that fail in more than one way: a
/// graceful stop that left a client, a driver that cannot be read, a tool that
/// died on its own, a memory figure that could not be read, and evidence that
/// is missing where it is expected.
fn broken_states_three() -> Vec<(properties::Property, State)> {
    use properties::*;
    let base = clean_state();
    let tool = healthy_tool;
    vec![
        (
            property!(no_process_left_behind),
            State {
                stopped: true,
                tools: vec![ToolState {
                    running: true,
                    ended_on_term: Some(false),
                    ..tool(Kind::Passive)
                }],
                ..base.clone()
            },
        ),
        (
            property!(clients_never_exceed_the_attached_tools),
            State {
                clients_now: Some(1),
                driver_up: true,
                tools: vec![ToolState {
                    running: false,
                    ..tool(Kind::Attach)
                }],
                ever_attached: true,
                ..base.clone()
            },
        ),
        (
            property!(clients_never_exceed_the_attached_tools),
            State {
                clients_now: None,
                driver_up: true,
                driver_up_at_read: true,
                ..base.clone()
            },
        ),
        (
            property!(no_tool_dies_by_itself),
            State {
                tools: vec![ToolState {
                    running: false,
                    died_alone: true,
                    ..tool(Kind::Passive)
                }],
                ..base.clone()
            },
        ),
        (
            property!(memory_stays_bounded),
            State {
                tools: vec![ToolState {
                    rss_kib: None,
                    ..tool(Kind::Passive)
                }],
                ..base.clone()
            },
        ),
        (
            property!(no_file_held_after_the_driver_is_gone),
            State {
                tools: vec![ToolState {
                    held: Some(Held::Unavailable("lsof exited 1".into())),
                    ..tool(Kind::Passive)
                }],
                ..base
            },
        ),
    ]
}

/// Broken states for the first properties: a leftover process, a held file, a
/// stray write, a file added to the driver, a client no one asked for.
fn broken_states_one() -> Vec<(properties::Property, State)> {
    use properties::*;
    let base = clean_state();
    let tool = healthy_tool;
    vec![
        (
            property!(no_process_left_behind),
            State {
                stopped: true,
                leftover: vec!["123 S ergo-aeron-tools".into()],
                ..base.clone()
            },
        ),
        (
            property!(no_file_held_after_the_driver_is_gone),
            State {
                tools: vec![ToolState {
                    held: Some(Held::Checked(vec!["/driver/cnc.dat".into()])),
                    ..tool(Kind::Passive)
                }],
                ..base.clone()
            },
        ),
        (
            property!(writes_stay_inside_the_sandbox),
            State {
                sandbox_files: ["home/state/ergo-aeron/history.json".to_owned()].into(),
                ..base.clone()
            },
        ),
        (
            property!(passive_modes_add_no_file_to_the_live_driver),
            State {
                driver_files_at_start: ["cnc.dat".to_owned()].into(),
                driver_files_now: ["cnc.dat".to_owned(), "tool.log".to_owned()].into(),
                driver_up: true,
                ..base.clone()
            },
        ),
        (
            property!(passive_modes_create_no_client),
            State {
                clients_max: 1,
                ..base
            },
        ),
    ]
}

/// Broken states for the rest: too many clients, a dry run that changed
/// something, too much memory, an embedded driver left behind.
fn broken_states_two() -> Vec<(properties::Property, State)> {
    use properties::*;
    let base = clean_state();
    let tool = healthy_tool;
    vec![
        (
            property!(clients_never_exceed_the_attached_tools),
            State {
                clients_now: Some(1),
                driver_up: true,
                tools: vec![ToolState {
                    detached: true,
                    ..tool(Kind::Attach)
                }],
                ever_attached: true,
                ..base.clone()
            },
        ),
        (
            property!(a_dry_run_changes_nothing),
            State {
                dry_run_delta: vec!["the sandbox changed".into()],
                ..base.clone()
            },
        ),
        (
            property!(memory_stays_bounded),
            State {
                tools: vec![ToolState {
                    rss_kib: Some(RSS_CEILING_KIB + 1),
                    ..tool(Kind::Passive)
                }],
                ..base.clone()
            },
        ),
        (
            property!(an_embedded_driver_is_removed_on_a_graceful_stop),
            State {
                stopped: true,
                tools: vec![ToolState {
                    running: false,
                    emb_dir_exists: Some(true),
                    ..tool(Kind::Embedded)
                }],
                ..base
            },
        ),
    ]
}

/// A passive tool that acts as a client without a counter, and a stop that
/// was not a clean exit.
fn broken_states_five() -> Vec<(properties::Property, State)> {
    use properties::*;
    let base = clean_state();
    vec![
        (
            property!(passive_modes_send_nothing_to_the_driver),
            State {
                driver_up: true,
                ring_start: Some((0, 0)),
                ring_moved: Some(((0, 0), (0, 1))),
                ..base.clone()
            },
        ),
        (
            property!(passive_modes_send_nothing_to_the_driver),
            State {
                tools: vec![ToolState {
                    cnc_write_maps: vec!["7f00 rw-s 0 08:01 9 /d/cnc.dat".into()],
                    ..healthy_tool(Kind::Passive)
                }],
                ..base.clone()
            },
        ),
        (
            property!(an_embedded_driver_is_removed_on_a_graceful_stop),
            State {
                tools: vec![ToolState {
                    emb_dir_exists: Some(false),
                    ..healthy_tool(Kind::Embedded)
                }],
                ..base.clone()
            },
        ),
        (
            property!(no_process_left_behind),
            State {
                stopped: true,
                tools: vec![ToolState {
                    running: false,
                    exit_problem: Some("exited with 101".into()),
                    ..healthy_tool(Kind::Passive)
                }],
                ..base
            },
        ),
    ]
}

#[test]
fn the_properties_report_a_deliberately_broken_state() {
    use properties::*;
    let mut broken = broken_states_one();
    broken.extend(broken_states_two());
    broken.extend(broken_states_three());
    broken.extend(broken_states_four());
    broken.extend(broken_states_five());
    for (name, _) in ALL {
        assert!(
            broken.iter().any(|((n, _), _)| n == name),
            "{name} has no negative case"
        );
    }
    for ((name, check), state) in &broken {
        assert!(
            !check(state).is_empty(),
            "{name} did not report its broken state"
        );
        assert!(
            !judge(state).is_empty(),
            "judge did not report {name}'s broken state"
        );
    }
    assert_eq!(judge(&clean_state()), Vec::<String>::new());
}

/// A throwaway process of the test's own, in its own process group so its
/// `sleep` child goes with it, whose command line holds `tag`.
struct Sleeper {
    child: Child,
    /// The shell as it was when its command line held the tag.
    proc: Proc,
    ended: bool,
}

/// A shell with a `sleep 30` child, whose command line holds `tag`, in a
/// process group of its own.
fn spawn_group(tag: &str) -> Result<Child, std::io::Error> {
    use std::os::unix::process::CommandExt as _;
    Command::new("sh")
        .args(["-c", "sleep 30; :", tag])
        .process_group(0)
        .spawn()
}

/// Kill the whole group of `child` (an unreaped child: its pid, and so its
/// group's, cannot be given to another process until it is waited for, even
/// while it shows as a zombie), then reap it.
fn reap_group(child: &mut Child) {
    let _ = kill_target("KILL", -i64::from(child.id()));
    let _ = child.kill();
    let _ = child.wait();
}

impl Sleeper {
    fn start(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let mut child = spawn_group(tag)?;
        // Recorded once the fork has become the shell with the tag.
        let mut proc = None;
        wait_every(Duration::from_secs(5), Duration::from_millis(100), || {
            proc = Proc::of(child.id())
                .ok()
                .filter(|p| p.identity.contains(tag));
            proc.is_some()
        });
        let Some(proc) = proc else {
            reap_group(&mut child);
            return Err("the sleeper never showed its command line".into());
        };
        Ok(Self {
            child,
            proc,
            ended: false,
        })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Kill the whole group and reap the shell, once: after the reap the pid
    /// may be another process's, so an ended sleeper signals nothing.
    fn end(&mut self) {
        if self.ended {
            return;
        }
        reap_group(&mut self.child);
        self.ended = true;
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        self.end();
    }
}

/// A pid whose process was reaped can be given to another process, so
/// a signal goes only to a pid that still has the identity it had when the
/// test started it. A stale record signals nothing.
#[test]
fn a_stale_pid_is_never_signalled() -> TestResult {
    let tag = format!("/lc-stale-{}", std::process::id());
    let mut first = Sleeper::start(&format!("{tag}-a"))?;
    let second = Sleeper::start(&format!("{tag}-b"))?;
    let mut recorded = Proc::of(first.pid())?;
    assert!(recorded.running());
    first.end();
    assert!(
        !recorded.running(),
        "an ended process still counts as running"
    );
    assert!(!recorded.signal("KILL"), "signalled a process that is gone");
    // The pid now belongs to another process, as after a reuse.
    recorded.pid = second.pid();
    assert!(
        !recorded.running(),
        "another process counted as the recorded one"
    );
    assert!(
        !recorded.signal("KILL"),
        "signalled a process it did not start"
    );
    let other = Proc::of(second.pid())?;
    assert!(
        other.running(),
        "the second process was killed by a stale signal"
    );
    assert!(other.signal("KILL"));
    assert!(wait_gone(&other, Duration::from_secs(5)));
    Ok(())
}

/// A process group is signalled once, while its shell is the
/// recorded one. A sleeper that already ended (and was reaped, so its pid may
/// belong to another process) is never signalled again, by `end` or by drop.
#[test]
fn an_ended_sleeper_signals_nothing_more() -> TestResult {
    let mut sleeper = Sleeper::start(&format!("/lc-ended-{}", std::process::id()))?;
    let group = -i64::from(sleeper.pid());
    sleeper.end();
    let after_end = signals_sent_to(group);
    assert_eq!(after_end, 1, "the group was not signalled exactly once");
    sleeper.end();
    drop(sleeper);
    assert_eq!(
        signals_sent_to(group),
        after_end,
        "a signal went to a reaped group"
    );
    Ok(())
}

/// Pid 0, 1 and anything outside the signed 32-bit range are
/// never signalled, however the call is made (they reach `kill` as "every
/// process", init, or a wrapped negative group).
#[test]
fn pid_0_pid_1_and_out_of_range_targets_are_never_signalled() -> TestResult {
    let big = i64::from(i32::MAX) + 1;
    for target in [0, 1, -1, big, -big, i64::MIN] {
        assert!(!kill_target("KILL", target), "{target} was signalled");
        assert_eq!(signals_sent_to(target), 0, "{target} reached the kill");
    }
    assert!(Proc::of(0).is_err());
    assert!(Proc::of(1).is_err(), "pid 1 was recorded as ours");
    assert!(Proc::of(u32::try_from(big)?).is_err());
    // A record forged for init, with init's own identity, still signals nothing.
    let (_, identity) = ps_row(1)?.ok_or("no pid 1")?;
    let forged = Proc { pid: 1, identity };
    assert!(!forged.signal("KILL"), "init was signalled");
    assert_eq!(signals_sent_to(1), 0);
    Ok(())
}

/// The dry run's output names the driver by its whole pid.
#[test]
fn a_driver_pid_is_matched_as_a_whole_number() {
    let said = "DRY RUN\ntarget: driver pid 4121, started 1 ms\n";
    assert!(says_driver_pid(said, 4121));
    assert!(!says_driver_pid(said, 412), "pid 412 matched pid 4121");
    assert!(!says_driver_pid(said, 21));
    assert!(says_driver_pid("driver pid 412", 412));
    assert!(says_driver_pid("driver pid 412\n", 412));
}

/// The runner's own pid and process group (and the pid that is its group's
/// id) are never signalled: the runner is not a process it started.
#[test]
fn the_runners_own_pid_and_group_are_never_signalled() {
    let me = i64::from(std::process::id());
    assert!(!signalable(me), "the runner's own pid is a target");
    assert!(
        !signalable(-me),
        "the runner's own pid as a group is a target"
    );
    let group = own_group().map(i64::from);
    assert!(group.is_some(), "the runner's process group is unknown");
    if let Some(group) = group {
        assert!(!signalable(-group), "the runner's own group is a target");
        assert!(
            !signalable(group),
            "the pid of the runner's group is a target"
        );
    }
}

/// The pid read from the pidfile is recorded only if its command
/// line is the tool's (its directory as a whole word), not another process
/// that took the pid.
#[test]
fn only_a_command_line_naming_the_tools_directory_is_a_spawned_tool() {
    let dir = Path::new("/x/aeron-tools-lc1-0-box/emb-embedded0");
    let ours = "Tue Dec  8 09:00:00 2026 /bin/ergo-aeron-tools --no-history --embedded-dir \
                /x/aeron-tools-lc1-0-box/emb-embedded0";
    assert!(is_spawned_tool(ours, dir));
    assert!(!is_spawned_tool("Tue Dec  8 09:00:00 2026 sleep 30", dir));
    assert!(!is_spawned_tool(
        "Tue Dec  8 09:00:00 2026 /bin/ergo-aeron-tools --no-history --aeron-dir /other",
        dir
    ));
    assert!(!is_spawned_tool(
        "Tue Dec  8 09:00:00 2026 /bin/ergo-aeron-tools --no-history --aeron-dir \
         /x/aeron-tools-lc1-0-box/emb-embedded01",
        dir
    ));
    assert!(!is_spawned_tool("", dir));
}

/// Until its `exec`, the wrapper shell's own command line holds
/// the tool's flags and directory (they are its arguments); it is not the
/// tool, and recording it would leave a record that stops matching at the
/// `exec`. Built from the real wrapper script.
#[test]
fn the_wrapper_shell_before_its_exec_is_not_the_spawned_tool() {
    let dir = Path::new("/x/aeron-tools-lc1-0-box/emb-embedded0");
    let args = format!(
        "/bin/ergo-aeron-tools --no-history --interval 100 --embedded-dir {}",
        dir.display()
    );
    let wrapper = format!(
        "Tue Dec  8 09:00:00 2026 sh -c {WRAPPER_SCRIPT} sh /l /m /x/aeron-tools-lc1-0-box/a.pid {args}"
    );
    assert!(
        !is_spawned_tool(&wrapper, dir),
        "the wrapper shell was taken for the tool"
    );
    let tool = format!("Tue Dec  8 09:00:00 2026 {args}");
    assert!(is_spawned_tool(&tool, dir), "the tool itself was refused");
}

/// The members of process group `pgid` that are not zombies, one line each.
fn group_members(pgid: u32) -> Result<Vec<String>, String> {
    let table = ps_with(&["-axo", "pid=,pgid=,stat=,command="], ps_listing_result)?;
    Ok(table
        .lines()
        .map(str::trim)
        .filter(|l| {
            let mut f = l.split_whitespace();
            let (_, group, stat) = (f.next(), f.next(), f.next().unwrap_or("Z"));
            group.and_then(|g| g.parse::<u32>().ok()) == Some(pgid) && !stat.starts_with('Z')
        })
        .map(str::to_owned)
        .collect())
}

/// A sleeper whose shell died alone (it shows as a zombie, not
/// yet reaped) still loses its `sleep 30` when it ends: the unreaped child
/// still owns its pid, so its group is signalled.
#[test]
fn a_sleeper_whose_shell_died_alone_still_loses_its_sleep() -> TestResult {
    let tag = format!("/lc-orphan-{}", std::process::id());
    // The guard ends the group even when an assertion below fails first.
    let mut sleeper = Sleeper::start(&tag)?;
    let pgid = sleeper.pid();
    let every = Duration::from_millis(100);
    let started = wait_every(Duration::from_secs(5), every, || {
        group_members(pgid).is_ok_and(|m| m.iter().any(|l| l.contains("sleep 30")))
    });
    assert!(started, "the sleep never started");
    sleeper.child.kill()?;
    let zombie = wait_every(
        Duration::from_secs(5),
        every,
        || matches!(ps_row(pgid), Ok(Some((stat, _))) if stat.starts_with('Z')),
    );
    assert!(zombie, "the shell did not become a zombie");
    sleeper.end();
    let gone = wait_every(Duration::from_secs(5), every, || {
        group_members(pgid).is_ok_and(|m| m.is_empty())
    });
    assert!(gone, "the sleep was orphaned: {:?}", group_members(pgid));
    Ok(())
}

/// A whole-table `ps` that failed, or printed nothing, is an error;
/// exit 1 with a message on stderr is an error even for one pid.
#[test]
fn a_failing_process_table_is_an_error() {
    assert!(ps_result(Some(1), "", "ps: bad option").is_err());
    assert_eq!(ps_result(Some(1), "", ""), Ok(String::new()));
    assert!(ps_listing_result(Some(1), "", "").is_err());
    assert!(ps_listing_result(Some(1), "", "ps: error").is_err());
    assert!(ps_listing_result(Some(0), "", "").is_err());
    assert!(ps_listing_result(Some(0), "  1 Ss init\n", "").is_ok());
}

/// A command line longer than a terminal is whole in the identity.
#[test]
fn a_long_command_line_is_whole_in_the_recorded_identity() -> TestResult {
    let tag = format!("/lc-long-{}-{}", std::process::id(), "x".repeat(400));
    let sleeper = Sleeper::start(&tag)?;
    assert!(sleeper.proc.identity.ends_with(&tag), "cut short");
    Ok(())
}

/// A `ps` that failed is an error, never "the process is gone".
#[test]
fn a_ps_that_failed_is_not_a_process_that_is_gone() {
    let id = "Tue Dec  8 09:00:00 2026 cmd";
    assert_eq!(state_of(Err("boom".into()), id), Err("boom".into()));
    assert_eq!(state_of(Ok(None), id), Ok(false));
    assert_eq!(state_of(Ok(Some(("S+".into(), id.into()))), id), Ok(true));
    assert_eq!(state_of(Ok(Some(("Z".into(), id.into()))), id), Ok(false));
    assert_eq!(
        state_of(Ok(Some(("S".into(), "other".into()))), id),
        Ok(false)
    );
}

/// `lsof` that exited non-zero, was ended by a signal, or listed no
/// file at all is `Unavailable`; only a clean listing is evidence.
#[test]
fn a_failed_or_empty_lsof_is_unavailable() {
    let roots = vec!["/drv".to_owned()];
    let listed = "p42\nfcwd\nn/home\nftxt\nn/bin/x\n";
    for (code, out) in [
        (Some(1), listed),
        (Some(0), "p42\n"),
        (Some(0), ""),
        (None, listed),
    ] {
        let held = lsof_held(code, out, "", &roots);
        assert!(
            matches!(held, Held::Unavailable(_)),
            "{code:?} {out:?}: {held:?}"
        );
    }
    assert_eq!(
        lsof_held(Some(0), listed, "", &roots),
        Held::Checked(vec![])
    );
    assert_eq!(
        lsof_held(Some(0), "p42\nn/home\nn/drv/cnc.dat\n", "", &roots),
        Held::Checked(vec!["/drv/cnc.dat".to_owned()])
    );
}

/// A directory that cannot be read is an error, not an empty
/// listing; a missing one is empty only where that is allowed.
#[test]
fn an_unreadable_directory_is_an_error_not_an_empty_listing() -> TestResult {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("lc-unreadable-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let file = root.join("a-file");
    std::fs::write(&file, b"x")?;
    let not_a_dir = try_listing(&file, true);
    let present = try_listing(&root, false);
    std::fs::remove_dir_all(&root)?;
    assert!(not_a_dir.is_err(), "a file read as an empty directory");
    assert_eq!(present, Ok(["a-file".to_owned()].into()));
    assert!(try_listing(&root, false).is_err(), "a missing directory");
    assert_eq!(try_listing(&root, true), Ok(BTreeSet::new()));
    Ok(())
}

/// A tool that is gone (or whose evidence cannot be read) never
/// counts as having released the driver's files.
#[test]
fn a_tool_that_is_gone_or_unreadable_never_counts_as_released() {
    let grace = Duration::from_millis(300);
    let gap = Duration::from_millis(5);
    let none = || Held::Checked(Vec::new());
    let gone = released_by(none, || false, grace, gap);
    assert!(matches!(gone, Held::Unavailable(_)), "{gone:?}");
    let mut reads = 0;
    let unreadable = released_by(
        || {
            reads += 1;
            if reads == 1 {
                Held::Checked(Vec::new())
            } else {
                Held::Unavailable("lsof failed".into())
            }
        },
        || true,
        grace,
        gap,
    );
    assert!(matches!(unreadable, Held::Unavailable(_)), "{unreadable:?}");
    assert_eq!(reads, 2, "an unreadable second read was retried");
    let mut checks = 0;
    let died = released_by(
        none,
        || {
            checks += 1;
            checks < 2
        },
        grace,
        gap,
    );
    assert!(matches!(died, Held::Unavailable(_)), "{died:?}");
    assert_eq!(released_by(none, || true, grace, gap), none());
    let held = Held::Checked(vec!["fd /d/x".to_owned()]);
    assert_eq!(released_by(|| held.clone(), || true, grace, gap), held);
}

/// Beside an embedded or attached tool a dry run is compared without
/// what those tools change themselves, and with everything else.
#[test]
fn a_dry_run_beside_tools_ignores_only_what_they_change_themselves() {
    let now = 1_800_000_000_000;
    let ok = Ok(Ran {
        success: true,
        stdout: "DRY RUN (prediction)\ntarget: driver pid 4121, started 1 ms\n".into(),
    });
    let before = observed_with(Some(healthy_pulse(now)));
    let mut tools = before.clone();
    tools.sandbox.insert("emb-embedded0/cnc.dat".into());
    tools.driver_files.insert("publications/1.logbuffer".into());
    let findings =
        |after: &Observed, beside: Beside| dry_run_findings(&before, after, &ok, now, beside);
    let has = |found: &[String], what: &str| found.iter().any(|f| f.contains(what));
    let alone = findings(&tools, Beside::default());
    assert!(
        has(&alone, "sandbox") && has(&alone, "driver directory"),
        "{alone:?}"
    );
    let emb = findings(
        &tools,
        Beside {
            embedded: true,
            client: false,
        },
    );
    assert!(
        !has(&emb, "sandbox") && has(&emb, "driver directory"),
        "{emb:?}"
    );
    let client = findings(
        &tools,
        Beside {
            embedded: false,
            client: true,
        },
    );
    assert!(
        has(&client, "sandbox") && !has(&client, "driver directory"),
        "{client:?}"
    );
    let both = Beside {
        embedded: true,
        client: true,
    };
    assert_eq!(findings(&tools, both), Vec::<String>::new());
    // What a dry run itself would write is still seen beside both.
    let mut bad = before.clone();
    bad.driver_files.insert("history.json".into());
    bad.sandbox.insert("home/history.json".into());
    let seen = findings(&bad, both);
    assert!(
        has(&seen, "sandbox") && has(&seen, "driver directory"),
        "{seen:?}"
    );
}

/// A run that could not read its evidence, and an attached tool's
/// client that stays after a detach and a kill or whose count failed, are
/// reported.
#[test]
fn unreadable_evidence_and_loose_client_counts_are_reported() {
    for ((name, check), state) in &broken_states_four() {
        assert!(!check(state).is_empty(), "{name} did not report");
    }
}

/// A gracefully stopped attached tool that left its client, and a
/// driver that cannot be read, are violations, not passes.
#[test]
fn a_stopped_attach_tool_that_left_a_client_and_an_unreadable_driver_are_reported() {
    let cases = broken_states_three();
    for (prop, state) in cases
        .iter()
        .filter(|((n, _), _)| *n == "clients_never_exceed_the_attached_tools")
    {
        assert!(
            !(prop.1)(state).is_empty(),
            "not reported: {:?}",
            state.clients_now
        );
    }
}

/// A tool that ended with no signal, and a memory figure that could
/// not be read for a running tool, are violations.
#[test]
fn a_tool_that_died_by_itself_and_an_unreadable_memory_figure_are_reported() {
    let cases = broken_states_three();
    for (prop, state) in cases
        .iter()
        .filter(|((n, _), _)| matches!(*n, "no_tool_dies_by_itself" | "memory_stays_bounded"))
    {
        assert!(!(prop.1)(state).is_empty(), "{} not reported", prop.0);
    }
}

/// Evidence that cannot be read is typed `Unavailable`, never an empty
/// pass, and it is a violation where the platform has the facility.
#[test]
fn evidence_that_cannot_be_read_is_unavailable_and_a_violation() {
    // A pid that cannot exist (above every pid limit).
    let held = held_under(2_000_000_000, Path::new("/"));
    assert!(matches!(held, Held::Unavailable(_)), "{held:?}");
    let cases = broken_states_three();
    for (prop, state) in cases
        .iter()
        .filter(|((n, _), _)| *n == "no_file_held_after_the_driver_is_gone")
    {
        assert!(!(prop.1)(state).is_empty(), "not reported");
    }
}

/// A driver directory reached through a symlink is the same directory.
#[test]
fn files_held_under_a_symlinked_path_are_found() -> TestResult {
    let fx = Fixture::start("lc-symlink")?;
    let alias =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("lc-alias-{}", std::process::id()));
    let _ = std::fs::remove_file(&alias);
    std::os::unix::fs::symlink(&fx.dir, &alias)?;
    let found = held_under(std::process::id(), &alias);
    std::fs::remove_file(&alias)?;
    match found {
        Held::Checked(files) => assert_ne!(files.len(), 0, "nothing found through the alias"),
        Held::Unavailable(why) => assert!(!held_facility_expected(), "{why}"),
    }
    Ok(())
}

const fn healthy_pulse(now: i64) -> Pulse {
    Pulse {
        pid: 4121,
        start_ms: now - 60_000,
        heartbeat_ms: now - 5,
        client_liveness_timeout_ns: 10_000_000_000,
    }
}

fn observed_with(pulse: Option<Pulse>) -> Observed {
    Observed {
        pulse,
        driver_files: ["cnc.dat".to_owned()].into(),
        sandbox: ["home/".to_owned()].into(),
    }
}

/// A dry run that left the driver stopped (same pid and start, heartbeat
/// cleared or stale), or that never named the driver, is reported.
#[test]
fn a_dry_run_that_stopped_the_driver_or_never_named_it_is_reported() {
    let now = 1_800_000_000_000;
    let ok = Ok(Ran {
        success: true,
        stdout: "DRY RUN (prediction)\ntarget: driver pid 4121, started 1 ms\n".into(),
    });
    let before = observed_with(Some(healthy_pulse(now)));
    assert_eq!(
        dry_run_findings(&before, &before, &ok, now, Beside::default()),
        Vec::<String>::new()
    );
    let cleared = observed_with(Some(Pulse {
        heartbeat_ms: -1,
        ..healthy_pulse(now)
    }));
    assert!(
        !dry_run_findings(&before, &cleared, &ok, now, Beside::default()).is_empty(),
        "a cleared heartbeat passed"
    );
    let stale = observed_with(Some(Pulse {
        heartbeat_ms: now - 60_000,
        ..healthy_pulse(now)
    }));
    assert!(
        !dry_run_findings(&before, &stale, &ok, now, Beside::default()).is_empty(),
        "a stale heartbeat passed"
    );
    let nameless = Ok(Ran {
        success: true,
        stdout: "DRY RUN (prediction)\n".into(),
    });
    assert!(
        !dry_run_findings(&before, &before, &nameless, now, Beside::default()).is_empty(),
        "a dry run that never named the driver passed"
    );
    let unread = observed_with(None);
    assert_ne!(
        dry_run_findings(&unread, &unread, &ok, now, Beside::default()).len(),
        0
    );
}

/// A zombie is never a leftover however `ps` pads its columns, and a
/// `ps` that fails is an error, not an empty listing.
#[test]
fn ps_output_is_parsed_by_columns_and_a_failing_ps_is_an_error() {
    let needles = ["/box".to_owned()];
    let listing = "  100   Z   sh -c x /box\n  101 S+  tool /box\n  102 R   other\n";
    let found = mentions(listing, &needles, "1");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("101"));
    assert_eq!(ps_result(Some(1), "", ""), Ok(String::new()));
    assert!(ps_result(Some(2), "", "usage").is_err());
    assert!(ps_result(None, "", "").is_err());
    assert!(ps_result(Some(1), "text", "").is_err());
    assert_eq!(ps_result(Some(0), "a\n", ""), Ok("a\n".into()));
}

/// The evidence sources see what they are meant to see: a process that holds
/// the driver's files, a client, a process named by a path, a memory figure.
/// Without this, a source that always said "nothing" would pass every
/// sequence.
#[test]
fn the_evidence_sources_see_what_they_are_meant_to_see() -> TestResult {
    let fx = Fixture::start("lc-evidence")?;
    // This test process runs the driver: it holds the driver's files.
    match held_under(std::process::id(), &fx.dir) {
        Held::Checked(files) => {
            assert!(held_facility_expected(), "evidence where none is expected");
            assert!(
                !files.is_empty(),
                "this process's own driver files were not seen"
            );
        }
        Held::Unavailable(why) => {
            assert!(
                !held_facility_expected(),
                "no evidence where it is expected: {why}"
            );
        }
    }
    if held_facility_expected() {
        assert_eq!(
            held_under(std::process::id(), Path::new("/no/such/dir")),
            Held::Checked(Vec::new())
        );
    }
    assert_eq!(clients(&fx.dir), Some(0));
    {
        // The driver lists a client once it has asked for something.
        let (_ctx, aeron) = fx.client()?;
        let _publication = aeron.add_publication(c"aeron:ipc", 1001, Duration::from_secs(5))?;
        assert!(
            wait_until(Duration::from_secs(5), || clients(&fx.dir) == Some(1)),
            "{:?}",
            clients(&fx.dir)
        );
    }
    assert!(wait_until(Duration::from_secs(5), || clients(&fx.dir) == Some(0)));
    let needle = format!("/lc-needle-{}", std::process::id());
    let mut sleeper = Sleeper::start(&needle)?;
    assert_eq!(processes_mentioning(std::slice::from_ref(&needle)).len(), 1);
    sleeper.end();
    assert!(wait_every(
        Duration::from_secs(8),
        Duration::from_millis(100),
        || processes_mentioning(std::slice::from_ref(&needle)).is_empty()
    ));
    assert!(rss_kib(std::process::id()).is_ok_and(|k| k > 0));
    Ok(())
}

/// Reading a driver's files never writes them: a frozen copy is byte for byte
/// the same after every read-only command.
#[test]
fn read_only_commands_leave_a_driver_directory_byte_identical() -> TestResult {
    let fx = Fixture::start("lc-frozen")?;
    let frozen = fx.frozen(&format!("lc-frozen-copy-{}", std::process::id()))?;
    // The commands run in a sandbox of their own, as the tools do.
    let sandbox = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("aeron-tools-lc-frozen-box-{}", std::process::id()));
    for sub in ["home", "cwd", "tmp"] {
        std::fs::create_dir_all(sandbox.join(sub))?;
    }
    let bytes = |dir: &Path| -> Result<Files, Box<dyn std::error::Error>> {
        let mut all = Vec::new();
        for name in try_listing(dir, false)? {
            if !name.ends_with('/') {
                all.push((name.clone(), std::fs::read(dir.join(&name))?));
            }
        }
        Ok(all)
    };
    let before = bytes(&frozen)?;
    assert_ne!(before.len(), 0, "no files were read");
    for command in ["counters", "streams", "errors", "loss", "driver"] {
        let mut cmd = common::ergo_aeron_tools();
        sandbox_env(&mut cmd, &sandbox);
        let out = cmd
            .args(["--no-history", "--aeron-dir"])
            .arg(&frozen)
            .arg(command)
            .output()?;
        assert!(
            out.status.code().is_some_and(|c| c <= 1),
            "{command}: {out:?}"
        );
    }
    assert_eq!(bytes(&frozen)?, before, "a read changed the driver's files");
    assert_eq!(
        try_listing(&sandbox, false)?.len(),
        3,
        "a read wrote into its sandbox"
    );
    // Own scratch, made above.
    std::fs::remove_dir_all(&sandbox)?;
    std::fs::remove_dir_all(&frozen)?;
    Ok(())
}

/// A stop is clean only on exit status 0: a tool that panics (101), aborts or
/// dies on a signal when it is told to stop has not stopped gracefully.
#[test]
fn a_stop_that_did_not_exit_with_zero_is_a_problem() {
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::ExitStatus;
    assert_eq!(exit_problem(ExitStatus::from_raw(0)), None);
    assert!(exit_problem(ExitStatus::from_raw(101 << 8)).is_some_and(|why| why.contains("101")));
    assert!(
        exit_problem(ExitStatus::from_raw(11)).is_some(),
        "a death by signal is not a clean exit"
    );
}

/// Removes the scratch of the sequence `index` run by a test of the model.
fn forget(index: usize) {
    let id = sequence_id(index);
    let _ = std::fs::remove_dir_all(
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aeron-tools-{id}-box")),
    );
    let _ = std::fs::remove_dir_all(
        driver_root().join(format!("aeron-tools-{id}-{}", std::process::id())),
    );
}

/// Writes an executable shell program `body` under the test scratch.
fn stand_in(name: &str, body: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("aeron-tools-lc-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{name}.sh"));
    std::fs::write(&path, format!("#!/bin/sh\n{body}"))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// The whole path, end to end: a tool that panics when it is told to stop
/// (exit 101) is reported, though it did end within the bound.
#[test]
fn a_tool_that_exits_badly_on_sigterm_is_reported() -> TestResult {
    let program = stand_in(
        "bad-exit",
        "trap 'exit 101' TERM\necho label\nwhile :; do sleep 0.2; done\n",
    )?;
    let seen = Seen::default();
    let sequence = [Action::DriverUp, Action::Passive, Action::Stop];
    let found = judge_sequence_with(1000, &sequence, &seen, Some(&program));
    forget(1000);
    assert!(
        found
            .iter()
            .any(|l| l.contains("no_process_left_behind") && l.contains("did not exit cleanly")),
        "{found:?}"
    );
    Ok(())
}

/// The whole path, end to end: a tool that writes a file beside its sandbox's
/// directories (it was given none there) is reported by the write property.
#[test]
fn a_tool_that_writes_outside_its_directories_is_reported() -> TestResult {
    let program = stand_in(
        "leaky",
        "trap 'exit 0' TERM\necho label\ntouch \"$TMPDIR/../stray\"\nwhile :; do sleep 0.2; done\n",
    )?;
    let seen = Seen::default();
    let found = judge_sequence_with(
        1004,
        &[Action::DriverUp, Action::Passive],
        &seen,
        Some(&program),
    );
    forget(1004);
    assert!(
        found
            .iter()
            .any(|l| l.contains("writes_stay_inside_the_sandbox") && l.contains("stray")),
        "{found:?}"
    );
    Ok(())
}

/// A tool that exits 0 on SIGTERM is not reported for its exit.
#[test]
fn a_tool_that_exits_zero_on_sigterm_is_not_reported() -> TestResult {
    let program = stand_in(
        "good-exit",
        "trap 'exit 0' TERM\necho label\nwhile :; do sleep 0.2; done\n",
    )?;
    let seen = Seen::default();
    let sequence = [Action::DriverUp, Action::Passive, Action::Stop];
    let found = judge_sequence_with(1001, &sequence, &seen, Some(&program));
    forget(1001);
    assert!(
        !found.iter().any(|l| l.contains("did not exit cleanly")),
        "{found:?}"
    );
    Ok(())
}

/// A failing `ps`'s error says what failed and how much it printed, never the
/// table itself: other jobs' command lines may be in it, and this error ends
/// up in logs.
#[test]
fn a_failing_ps_error_never_carries_the_process_table() {
    let table = "  42 Ss /secret/argv-token\n";
    for result in [
        ps_result(Some(2), table, "boom"),
        ps_result(Some(1), table, ""),
        ps_listing_result(Some(2), table, "boom"),
    ] {
        let why = result.err().unwrap_or_default();
        assert!(!why.is_empty(), "a failing ps was not an error");
        assert!(!why.contains("secret"), "the process table leaked: {why}");
    }
}

/// A sandbox that already exists (kept from an earlier failed run, or another
/// sequence's) is never reused: its old files would be taken for new ones.
#[test]
fn a_sandbox_is_never_reused() -> TestResult {
    let first = world_for(1003, &[Action::DriverUp])?;
    let second = world_for(1003, &[Action::DriverUp]);
    let reused = second.is_ok();
    drop(first);
    drop(second);
    forget(1003);
    assert!(!reused, "a sandbox that exists was reused");
    Ok(())
}

/// A driver directory under `/dev/shm` is memory, and is released when its
/// sequence failed; one under the test scratch is not.
#[test]
fn a_directory_under_dev_shm_is_memory() {
    assert!(is_shared_memory(Path::new("/dev/shm/aeron-tools-x")));
    assert!(!is_shared_memory(Path::new("/dev/shmx/aeron-tools-x")));
    assert!(!is_shared_memory(Path::new(env!("CARGO_TARGET_TMPDIR"))));
}

/// A path with white space cannot be told from several arguments in the
/// recorded command line: refused up front, with the reason.
#[test]
fn a_directory_path_with_white_space_is_refused_up_front() {
    assert!(no_white_space(Path::new("/tmp/a b/c")).is_err());
    assert!(no_white_space(Path::new("/tmp/ab/c")).is_ok());
}

/// A command that hangs is reported after its bound, and killed; one that
/// ends gives its output.
#[test]
fn a_command_that_hangs_is_reported_not_waited_for() -> TestResult {
    let began = Instant::now();
    let mut hang = Command::new("sleep");
    hang.arg("5");
    let result = run_bounded(hang, Duration::from_millis(300));
    assert!(
        result
            .as_ref()
            .err()
            .is_some_and(|e| e.contains("did not finish")),
        "{result:?}"
    );
    assert!(began.elapsed() < Duration::from_secs(3), "it waited for it");
    let mut quick = Command::new("echo");
    quick.arg("hi");
    let out = run_bounded(quick, Duration::from_secs(10))?;
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
    Ok(())
}

/// The Linux identity of a process is read from `/proc/<pid>/stat` and
/// `cmdline`: a name with spaces and parentheses does not shift the fields, a
/// short or odd text is refused, and the command line keeps its arguments.
#[test]
fn a_linux_process_identity_comes_from_proc_stat_and_cmdline() {
    let stat = "42 (my (odd) name) S 1 42 42 0 -1 4194304 100 0 0 0 1 1 0 0 20 0 1 0 987654 1000 10 18446744073709551615 1 1 0\n";
    assert_eq!(parse_proc_stat(stat), Some(("S".to_owned(), 987_654)));
    assert_eq!(parse_proc_stat("42 (x) S 1 2"), None);
    assert_eq!(parse_proc_stat("no parentheses"), None);
    assert_eq!(
        proc_identity(987_654, b"/bin/sh\0-c\0a b\0--no-history\0"),
        "987654 /bin/sh -c a b --no-history"
    );
    // The same process reads the same identity twice, whatever the clock does.
    assert_eq!(
        proc_identity(7, b"x\0"),
        proc_identity(7, b"x\0"),
        "an identity changed between reads"
    );
}

/// On Linux the identity of a running process is its `/proc` start ticks and
/// its whole command line.
#[test]
fn a_running_process_has_a_stable_identity() -> TestResult {
    let sleeper = Sleeper::start(&format!("/lc-ident-{}", std::process::id()))?;
    let first = Proc::of(sleeper.pid())?;
    std::thread::sleep(Duration::from_millis(1200));
    assert!(first.running(), "the recorded process did not match itself");
    if cfg!(target_os = "linux") {
        let (_, identity) = proc_row(sleeper.pid())?.ok_or("no row")?;
        assert!(
            identity
                .split(' ')
                .next()
                .is_some_and(|t| t.parse::<u64>().is_ok())
        );
        assert!(identity.contains("/lc-ident-"));
    }
    Ok(())
}

/// A writable mapping of the live driver's `cnc.dat` is found; a read-only
/// one, another file and another directory are not.
#[test]
fn a_writable_mapping_of_the_live_cnc_file_is_found() {
    let roots = vec!["/dev/shm/d".to_owned()];
    let maps = "7f00-7f10 rw-s 00000000 00:2a 9 /dev/shm/d/cnc.dat\n\
                7f10-7f20 r--s 00000000 00:2a 9 /dev/shm/d/cnc.dat\n\
                7f20-7f30 rw-s 00000000 00:2a 9 /dev/shm/d-2/cnc.dat\n\
                7f30-7f40 rw-s 00000000 00:2a 9 /dev/shm/d/loss-report.dat\n\
                7f40-7f50 rw-s 00000000 00:2a 9 /dev/shm/d/cnc.dat (deleted)\n";
    let found = writable_cnc_maps(maps, &roots);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|l| l.contains("rw-s")));
}

/// The detector sees what the client counter misses: an Aeron client that
/// only connects (it asks for no resource) has no counter, yet it takes a
/// correlation id from the to-driver ring buffer, and an idle driver's marks
/// hold still. Measured: its keepalives alone do not advance the tail within
/// 10 s, so the correlation counter is what shows it.
#[test]
fn a_connect_only_client_has_no_counter_but_moves_the_ring_tail() -> TestResult {
    let fx = Fixture::start("lc-ring")?;
    let start = ring_tail(&fx.dir)?;
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(ring_tail(&fx.dir)?, start, "an idle driver's tail moved");
    let began = Instant::now();
    let (_context, _aeron) = fx.client()?;
    let moved = wait_until(Duration::from_secs(10), || {
        ring_tail(&fx.dir).is_ok_and(|t| t != start)
    });
    println!(
        "lifecycle: a connect-only client moved the tail: {moved}, after {:?}",
        began.elapsed()
    );
    assert!(
        moved,
        "a connected client did not move the ring buffer's marks"
    );
    assert_eq!(
        clients(&fx.dir),
        Some(0),
        "a connect-only client has a counter: the ring buffer check is not needed"
    );
    Ok(())
}

/// A connect-only client beside a passive sequence is reported by the ring
/// buffer property, and the counter property does not see it: without the
/// ring buffer check this regression would pass.
#[test]
fn a_connect_only_client_in_a_passive_sequence_is_reported() -> TestResult {
    let seen = Seen::default();
    let mut world = world_for(1002, &[Action::DriverUp])?;
    world.run(Action::DriverUp, &seen)?;
    let (context, aeron) = world.driver.as_ref().ok_or("no driver")?.client()?;
    world.sample_clients();
    world.observe(&seen);
    let found = properties::judge(&world.state);
    drop(aeron);
    drop(context);
    drop(world);
    forget(1002);
    assert!(
        found
            .iter()
            .any(|l| l.contains("passive_modes_send_nothing_to_the_driver")),
        "{found:?}"
    );
    assert!(
        !found
            .iter()
            .any(|l| l.contains("passive_modes_create_no_client")),
        "the counter property saw a client with no counter: {found:?}"
    );
    Ok(())
}

/// An attached tool lets go of a stopped driver's files as fast as a passive
/// one (within [`RELEASE_GRACE`]). The model's driver has no archive, so the
/// attached tool's reader is always in its 10 s connect wait, and must look at
/// the driver's heartbeat while it waits. Repeated, because a reader that does
/// not look holds the files on only some runs. The bound is the wait inside
/// [`released`] itself (it gives up with the files still held once
/// [`RELEASE_GRACE`] has passed), so no second timing check follows it: the
/// release is measured to its first empty read, and the 300 ms re-read after
/// it must not count against the grace.
#[cfg(feature = "archive")]
#[test]
fn an_attached_tool_releases_a_stopped_drivers_files_at_once() -> TestResult {
    const RUNS: usize = 6;
    let seen = Seen::default();
    for run in 0..RUNS {
        let index = 1100 + run;
        let mut world = world_for(
            index,
            &[Action::DriverUp, Action::Attach, Action::DriverDown],
        )?;
        for action in [Action::DriverUp, Action::Attach, Action::DriverDown] {
            world.run(action, &seen)?;
        }
        let attached = world.tools.first().ok_or("no attached tool")?;
        let began = Instant::now();
        let held = released(&attached.proc, Kind::Attach, &world.driver_dir);
        let waited = began.elapsed();
        println!("lifecycle: attach run {run} held {held:?} for {waited:?}");
        assert_eq!(
            held,
            Held::Checked(Vec::new()),
            "run {run} still holds files after {waited:?} (passive bound {RELEASE_GRACE:?})"
        );
        drop(world);
        forget(index);
    }
    Ok(())
}
