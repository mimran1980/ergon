//! A stalled output never keeps a driver's file open: a log the driver
//! deletes holds its shared memory until the last reader closes it.

#![cfg(all(feature = "cli", any(target_os = "linux", target_os = "macos")))]

mod common;

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::Fixture;

/// The files process `pid` holds open or mapped.
#[cfg(target_os = "linux")]
fn held(pid: u32) -> std::io::Result<String> {
    let mut all = std::fs::read_to_string(format!("/proc/{pid}/maps"))?;
    for fd in std::fs::read_dir(format!("/proc/{pid}/fd"))? {
        if let Ok(to) = std::fs::read_link(fd?.path()) {
            all.push_str(&to.to_string_lossy());
            all.push('\n');
        }
    }
    Ok(all)
}

#[cfg(target_os = "macos")]
fn held(pid: u32) -> std::io::Result<String> {
    let out = std::process::Command::new("lsof")
        .args(["-p", &pid.to_string(), "-Fn"])
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Kills the child however the test ends.
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Run the tool with `args`, read one byte of what it prints and no more,
/// and wait until it holds no file under `dir` (it is then blocked on the
/// full pipe); the files it still holds after ten seconds are the failure.
fn lets_go(args: &[&str], dir: &Path) -> TestResult {
    let dir = dir.canonicalize()?.display().to_string();
    let mut child = Killed(
        common::ergo_aeron_tools()
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut first = [0_u8];
    child
        .0
        .stdout
        .as_mut()
        .ok_or("no stdout")?
        .read_exact(&mut first)?;
    // Long enough for the pipe to fill.
    std::thread::sleep(Duration::from_secs(1));
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            child.0.try_wait()?.is_none(),
            "it ended: its output did not fill the pipe"
        );
        let open: Vec<String> = held(child.0.id())?
            .lines()
            .filter(|l| l.contains(&dir))
            .map(str::to_owned)
            .collect();
        if open.is_empty() {
            return Ok(());
        }
        assert!(Instant::now() < until, "still held: {open:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A log of three 64 KiB terms of 1 KiB frames.
fn log_file() -> std::io::Result<PathBuf> {
    const TERM: usize = 64 << 10;
    const FRAME: usize = 1056;
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("safety-files-log");
    std::fs::create_dir_all(&dir)?;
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
    let path = dir.join("held.logbuffer");
    std::fs::write(&path, bytes)?;
    Ok(path)
}

#[test]
fn log_holds_no_file_while_its_output_is_stalled() -> TestResult {
    let path = log_file()?;
    let shown = path.display().to_string();
    lets_go(
        &["log", "--file", &shown, "--format", "json"],
        path.parent().ok_or("no parent")?,
    )
}

#[test]
fn messages_holds_no_file_while_its_output_is_stalled() -> TestResult {
    const URI: &std::ffi::CStr = c"aeron:ipc?term-length=1m";
    let fx = Fixture::start("safety-held")?;
    let (_ctx, aeron) = fx.client()?;
    // A subscriber that never polls keeps what is published retained.
    let _sub = aeron.add_subscription(URI, 3001, Duration::from_secs(5))?;
    let p = aeron.add_publication(URI, 3001, Duration::from_secs(5))?;
    let mut sent = 0;
    let until = Instant::now() + Duration::from_secs(5);
    while sent < 2000 {
        match p.offer(&[7_u8; 100]) {
            Ok(_) => sent += 1,
            Err(e) if e.is_retryable() && Instant::now() < until => std::thread::yield_now(),
            Err(e) => return Err(format!("offer: {e:?}").into()),
        }
    }
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= 2000 * 160)
    })?;
    let dir = fx.dir.display().to_string();
    for follow in [&["--follow"][..], &[]] {
        let mut args = vec!["--aeron-dir", &dir, "messages", "--stream", "3001"];
        args.extend(follow);
        lets_go(&args, &fx.dir)?;
    }
    Ok(())
}

/// The listing of held files sees a file this process holds: without that, a
/// listing that shows nothing (an `lsof` that fails) would make every check
/// in this file pass.
#[test]
fn the_listing_of_held_files_sees_a_file_that_is_held() -> TestResult {
    let path = log_file()?;
    let open = std::fs::File::open(&path)?;
    let canonical = path.canonicalize()?.display().to_string();
    let listing = held(std::process::id())?;
    assert!(
        listing.lines().any(|l| l.contains(&canonical)),
        "the listing does not show {canonical}"
    );
    drop(open);
    Ok(())
}

/// The files of `dir` that process `pid` holds.
fn held_under(pid: u32, dir: &str) -> std::io::Result<Vec<String>> {
    Ok(held(pid)?
        .lines()
        .filter(|l| l.contains(dir))
        .map(str::to_owned)
        .collect())
}

/// Fill stderr without a filler thread that could resume writing when the
/// test drains it. Return the byte count so the real diagnostic can be read.
fn full_pipe() -> io::Result<(io::PipeReader, io::PipeWriter, u64)> {
    let (read, mut write) = io::pipe()?;
    let flags = rustix::fs::fcntl_getfl(&write)?;
    rustix::fs::fcntl_setfl(&write, flags | rustix::fs::OFlags::NONBLOCK)?;
    let mut filled = 0;
    for bytes in [&[b'x'; 4096][..], b"x"] {
        loop {
            match write.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => filled += u64::try_from(n).unwrap_or(0),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
    }
    rustix::fs::fcntl_setfl(&write, flags)?;
    Ok((read, write, filled))
}

fn wait_for_message(child: &mut Child) -> TestResult {
    let stdout = child.stdout.as_mut().ok_or("no stdout")?;
    let flags = rustix::fs::fcntl_getfl(&stdout)?;
    rustix::fs::fcntl_setfl(&stdout, flags | rustix::fs::OFlags::NONBLOCK)?;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match stdout.read_exact(&mut [0]) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("the tap did not print a message: {e}").into()),
        }
    }
}

/// A report on a stderr nobody reads (a full pipe) blocks the tool: when the
/// stream ends, it holds no file of the driver while it waits there.
#[test]
fn messages_holds_no_file_while_its_report_that_the_stream_closed_is_stalled() -> TestResult {
    const URI: &std::ffi::CStr = c"aeron:ipc?term-length=1m";
    let fx = Fixture::start("safety-closed")?;
    let (ctx, aeron) = fx.client()?;
    let sub = aeron.add_subscription(URI, 3003, Duration::from_secs(5))?;
    let p = aeron.add_publication(URI, 3003, Duration::from_secs(5))?;
    let until = Instant::now() + Duration::from_secs(5);
    while p.offer(&[7_u8; 100]).is_err() {
        assert!(Instant::now() < until, "offer");
    }
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value > 0))?;
    let (mut unread, stderr, filled) = full_pipe()?;
    let dir = fx.dir.display().to_string();
    let mut child = Killed(
        common::ergo_aeron_tools()
            .args([
                "--aeron-dir",
                &dir,
                "messages",
                "--stream",
                "3003",
                "--follow",
                "--no-history",
            ])
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()?,
    );
    let canonical = fx.dir.canonicalize()?.display().to_string();
    // A printed message proves the tap is following. Its idle polls close
    // their files, so observing an open descriptor cannot signal readiness.
    wait_for_message(&mut child.0)?;
    std::thread::sleep(Duration::from_millis(100));
    let until = Instant::now() + Duration::from_secs(10);
    while !held_under(child.0.id(), &canonical)?.is_empty() {
        assert!(
            Instant::now() < until,
            "the idle tap kept the driver's files"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    drop((p, sub, aeron, ctx));
    fx.wait_for(|s| !s.counters.iter().any(|c| c.type_id == 12))?;
    // Long enough for many idle polls (50 ms apart at most) to notice the
    // closure and reach the report, which cannot finish into the full pipe.
    // There is no portable way to see a process blocked in `write`, so it is
    // held to this: alive and holding no file for the whole window, and the
    // report appears only once the pipe is drained.
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        assert!(child.0.try_wait()?.is_none(), "it ended with a full stderr");
        let open = held_under(child.0.id(), &canonical)?;
        assert!(open.is_empty(), "still held at its report: {open:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        io::copy(&mut (&mut unread).take(filled), &mut io::sink())?,
        filled
    );
    let until = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.0.try_wait()? {
            break status;
        }
        assert!(Instant::now() < until, "did not exit after draining stderr");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut report = String::new();
    unread.read_to_string(&mut report)?;
    assert!(status.success(), "{status}: {report}");
    assert!(report.contains("the stream has closed"), "{report}");
    Ok(())
}
