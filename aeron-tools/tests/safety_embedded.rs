//! An embedded driver leaves nothing behind in shared memory: not when its
//! run is ended because it did not stop, and not for ever after a kill.

#![cfg(all(feature = "cli", unix))]

mod common;

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::now_ms;
use ergo_aeron_tools::embedded::{Embedded, OWNER_FILE, owner_stamp, sweep};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

fn scratch(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "safety-{name}-{}-{}",
        std::process::id(),
        now_ms()
    ))
}

/// What a killed run left is removed; anything that may be in use, or that
/// the tool did not name, stays.
#[test]
fn only_the_directories_of_processes_that_are_gone_are_swept() -> TestResult {
    let base = scratch("sweep");
    std::fs::create_dir(&base)?;
    let mut ended = Command::new("true").spawn()?;
    let gone = ended.id();
    ended.wait()?;
    let old = now_ms() - 120_000;
    let make = |name: String| -> std::io::Result<PathBuf> {
        let dir = base.join(name);
        std::fs::create_dir(&dir)?;
        std::fs::write(dir.join("loss-report.dat"), [0; 64])?;
        Ok(dir)
    };
    let left = make(format!("ergo-aeron-embedded-{gone}-{old}"))?;
    // What `Embedded::start` writes: the owner's PID namespace.
    std::fs::write(left.join(OWNER_FILE), owner_stamp())?;
    // A process that is gone in this namespace proves nothing about one in
    // another (it looks gone there too, and a stopped driver does not beat):
    // a directory is swept only when its owner was in this namespace.
    let foreign = make(format!("ergo-aeron-embedded-{gone}-{}", old - 3))?;
    std::fs::write(foreign.join(OWNER_FILE), "pid:[0]")?;
    let unmarked = make(format!("ergo-aeron-embedded-{gone}-{}", old - 4))?;
    let kept = [
        make(format!("ergo-aeron-embedded-{}-{old}", std::process::id()))?,
        make(format!("ergo-aeron-embedded-{gone}-{}", now_ms()))?,
        make(format!("ergo-aeron-embedded-{gone}-{old}-notes"))?,
        make("aeron".to_owned())?,
        foreign,
        unmarked,
    ];
    let link = base.join(format!("ergo-aeron-embedded-{gone}-{}", old - 1));
    std::os::unix::fs::symlink(&kept[3], &link)?;
    // A live driver in a directory whose named process looks gone (another
    // PID namespace sharing the memory).
    let beating = base.join(format!("ergo-aeron-embedded-{gone}-{}", old - 2));
    let driver = Embedded::start(&beating)?;
    assert_eq!(
        std::fs::read_to_string(beating.join(OWNER_FILE))?,
        owner_stamp()
    );
    let until = Instant::now() + Duration::from_secs(5);
    while ergo_aeron_tools::read(&beating, now_ms()).is_err() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(sweep(&base), std::slice::from_ref(&left));
    assert!(!left.exists());
    assert!(kept.iter().all(|d| d.join("loss-report.dat").exists()));
    assert!(link.exists() && beating.exists());
    drop(driver);
    std::fs::remove_dir_all(&base)?;
    Ok(())
}

/// A run stuck writing to a pipe nobody reads is ended 5 s after a signal;
/// its driver's directory goes with it.
#[test]
fn a_run_ended_because_it_did_not_stop_removes_its_directory() -> TestResult {
    let dir = scratch("stuck");
    let (reader, mut writer) = io::pipe()?;
    // Fill stdout before the child inherits it. Pipe capacity varies with
    // the OS and the load, and --watch has a minimum sampling interval.
    let flags = fcntl_getfl(&writer)?;
    fcntl_setfl(&writer, flags | OFlags::NONBLOCK)?;
    for bytes in [&[0_u8; 512][..], &[0_u8][..]] {
        loop {
            match writer.write(bytes) {
                Ok(0) => return Err("pipe write made no progress".into()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
    }
    fcntl_setfl(&writer, flags)?;
    let mut child = common::ergo_aeron_tools()
        .arg("--embedded")
        .arg("--embedded-dir")
        .arg(&dir)
        .args(["counters", "--watch", "0.01"])
        .stdout(Stdio::from(writer))
        .stderr(Stdio::null())
        .spawn()?;
    let ready_by = Instant::now() + Duration::from_secs(15);
    while ergo_aeron_tools::read(&dir, now_ms()).is_err() {
        if let Some(status) = child.try_wait()? {
            return Err(
                format!("embedded command exited before the driver was ready: {status}").into(),
            );
        }
        if Instant::now() >= ready_by {
            child.kill()?;
            child.wait()?;
            return Err("embedded driver did not become ready within 15 s".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()?
            .success()
    );
    let until = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= until {
            child.kill()?;
            child.wait()?;
            return Err("still running 15 s after SIGINT".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(reader);
    assert_eq!(status.code(), Some(130), "it was not stuck");
    assert!(!dir.exists(), "{} was left behind", dir.display());
    Ok(())
}
