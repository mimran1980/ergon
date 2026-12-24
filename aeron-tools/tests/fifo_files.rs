//! A driver's file that is a FIFO, or a link to one, must never hang the
//! tool: opening a FIFO for reading waits for a writer that never comes. The
//! tool says it cannot read the file, within a bound.

#![cfg(all(feature = "cli", unix))]

mod common;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::Fixture;

/// How long a run may take: a hang is the failure these tests look for.
const BOUND: Duration = Duration::from_secs(10);

fn mkfifo(path: &Path) -> std::io::Result<()> {
    let status = std::process::Command::new("mkfifo").arg(path).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("mkfifo failed"))
    }
}

/// A fresh scratch directory.
fn scratch(name: &str) -> std::io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fifo-files-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Put a FIFO at `dir/file`: itself, or behind a symbolic link.
fn plant(dir: &Path, file: &str, through_link: bool) -> std::io::Result<()> {
    let at = dir.join(file);
    if through_link {
        let real = dir.join(format!("{file}.fifo"));
        mkfifo(&real)?;
        std::os::unix::fs::symlink(&real, &at)
    } else {
        mkfifo(&at)
    }
}

/// Run the tool with `args`; it must end within [`BOUND`]. A run still going
/// is stopped by its process id and is the failure. Returns the exit code.
fn ends(dir: &Path, args: &[&str]) -> Result<Option<i32>, Box<dyn std::error::Error>> {
    let mut child = common::ergo_aeron_tools()
        .arg("--aeron-dir")
        .arg(dir)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let until = Instant::now() + BOUND;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code());
        }
        if Instant::now() >= until {
            child.kill()?;
            child.wait()?;
            return Err(format!("`{args:?}` still waiting after {BOUND:?}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_cnc_file_that_is_a_fifo_or_a_link_to_one_is_refused_not_waited_for() -> TestResult {
    for through_link in [false, true] {
        let dir = scratch(&format!("cnc-{through_link}"))?;
        plant(&dir, "cnc.dat", through_link)?;
        for args in [&["snapshot"][..], &["driver"], &["health"], &["loss"]] {
            assert_eq!(ends(&dir, args)?, Some(2), "{args:?} link {through_link}");
        }
    }
    Ok(())
}

#[test]
fn a_loss_report_that_is_a_fifo_or_a_link_to_one_is_noted_not_waited_for() -> TestResult {
    let fx = Fixture::start("fifo-loss")?;
    for through_link in [false, true] {
        // A copy made over a FIFO a run before would wait for a reader.
        let name = format!("fifo-loss-{through_link}");
        let old = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aeron-tools-{name}"));
        if old.exists() {
            std::fs::remove_dir_all(&old)?;
        }
        let dir = fx.frozen(&name)?;
        std::fs::remove_file(dir.join("loss-report.dat"))?;
        plant(&dir, "loss-report.dat", through_link)?;
        for args in [&["snapshot"][..], &["loss"], &["health"]] {
            let code = ends(&dir, args)?;
            assert!(
                matches!(code, Some(0..=2)),
                "{args:?} link {through_link}: {code:?}"
            );
        }
    }
    Ok(())
}
