//! `ergo-aeron-tools log` memory (review fix SF3): the table and the JSON both
//! print frame by frame, so memory stays flat however long the log. Checked
//! on a 192 MiB log of 1 KiB frames, whose old table form held about five
//! times the file in memory, by sampling the binary's resident size.

#![cfg(feature = "cli")]

mod common;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::TestResult;

/// Three terms of 64 MiB: a 192 MiB log.
const TERM: usize = 64 << 20;
/// A frame of 32 header bytes and 1 KiB of payload, already 32-aligned.
const FRAME: usize = 1056;
/// Whole frames in a term; the 768 bytes left over stay zero and end the walk.
const PER_TERM: usize = TERM / FRAME;
/// What the binary may hold at once: its own footprint, one read chunk and a
/// row. The old table form reached over a gigabyte on this log.
const LIMIT_KIB: u64 = 64 * 1024;

/// A log file of three full terms of 1 KiB frames, written term by term.
fn big_log() -> Result<PathBuf, std::io::Error> {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-log-big.logbuffer");
    let mut term = vec![0_u8; TERM];
    for n in 0..PER_TERM {
        let at = n * FRAME;
        let put = |term: &mut Vec<u8>, off: usize, b: &[u8]| {
            term[at + off..at + off + b.len()].copy_from_slice(b);
        };
        put(
            &mut term,
            0,
            &i32::try_from(FRAME).unwrap_or(0).to_le_bytes(),
        );
        put(&mut term, 5, &[0xC0]);
        put(&mut term, 6, &1_u16.to_le_bytes());
        put(&mut term, 8, &i32::try_from(at).unwrap_or(0).to_le_bytes());
        put(&mut term, 12, &9_i32.to_le_bytes());
        put(&mut term, 16, &1001_i32.to_le_bytes());
        put(&mut term, 32, &[0x5A; FRAME - 32]);
    }
    let mut meta = vec![0_u8; 4096];
    let put = |meta: &mut Vec<u8>, off: usize, b: &[u8]| {
        meta[off..off + b.len()].copy_from_slice(b);
    };
    put(&mut meta, 256, &77_i64.to_le_bytes()); // correlation id
    put(&mut meta, 268, &32_i32.to_le_bytes()); // default header length
    put(&mut meta, 272, &1408_i32.to_le_bytes()); // MTU
    put(
        &mut meta,
        276,
        &i32::try_from(TERM).unwrap_or(0).to_le_bytes(),
    );
    put(&mut meta, 280, &4096_i32.to_le_bytes()); // page size
    put(
        &mut meta,
        284,
        &(i32::try_from(TERM).unwrap_or(0) / 2).to_le_bytes(),
    );
    put(&mut meta, 128, &i64::MAX.to_le_bytes()); // end of stream
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path)?);
    for _ in 0..3 {
        file.write_all(&term)?;
    }
    file.write_all(&meta)?;
    file.flush()?;
    Ok(path)
}

/// Run `log` on `path` in `format`; its output is counted and dropped.
/// Returns the lines printed and the largest resident size seen, in KiB.
fn run(path: &str, format: &str) -> Result<(u64, u64), Box<dyn std::error::Error>> {
    let mut child = common::ergo_aeron_tools()
        .args(["log", "--file", path, "--format", format])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id().to_string();
    let said = common::drain(child.stderr.take().ok_or("no stderr")?);
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let reader = std::thread::spawn(move || -> std::io::Result<u64> {
        let mut lines = 0;
        let mut buf = vec![0_u8; 1 << 16];
        loop {
            let n = stdout.read(&mut buf)?;
            if n == 0 {
                return Ok(lines);
            }
            for &b in &buf[..n] {
                lines += u64::from(b == b'\n');
            }
        }
    });
    let mut peak = 0_u64;
    let until = Instant::now() + Duration::from_secs(300);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        assert!(Instant::now() < until, "log did not finish in 300 s");
        let ps = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()?;
        if let Ok(kib) = String::from_utf8_lossy(&ps.stdout).trim().parse::<u64>() {
            peak = peak.max(kib);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let lines = reader.join().map_err(|_| "reader panicked")??;
    let err = String::from_utf8(said.join().map_err(|_| "stderr thread")??)?;
    assert!(status.success(), "{status}: {err}");
    Ok((lines, peak))
}

#[test]
fn a_192_mib_log_of_1_kib_frames_prints_in_flat_memory() -> TestResult {
    let path = big_log()?;
    let shown = path.display().to_string();
    // Per term, every whole frame and the zero slot that ends it.
    let rows = 3 * (PER_TERM as u64 + 1);
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let (lines, peak) = run(&shown, "json")?;
        assert_eq!(lines, 1 + rows, "json lines");
        assert!(peak < LIMIT_KIB, "json: {peak} KiB resident");
        let (lines, peak) = run(&shown, "table")?;
        // The metadata table (15 rows and its header), a blank line, the
        // frames header, then the rows.
        let meta = 16;
        assert_eq!(lines, meta + 1 + 1 + rows, "table lines");
        assert!(peak < LIMIT_KIB, "table: {peak} KiB resident");
        Ok(())
    })();
    std::fs::remove_file(&path)?;
    result
}
