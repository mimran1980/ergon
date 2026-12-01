//! A `cnc.dat` or loss report that lies about its own lengths must never
//! reach Aeron's C readers, which pass the lengths on unchecked (a negative
//! one aborts, a long one reads past the mapping). Each case is a copy of a
//! live driver's file with bytes changed, read by the binary so that a crash
//! shows as a status, not as a dead test run.

#![cfg(feature = "cli")]

mod common;

use std::path::Path;

use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::{Verdict, judge, read};

/// `AERON_CNC_VERSION_AND_META_DATA_LENGTH`: two cache lines.
const HEADER: usize = 128;
/// One counter record (`aeron_counter_metadata_descriptor_t`).
const RECORD: usize = 512;
/// Where a record keeps its label length, and its label.
const LABEL_LENGTH: usize = 128;
const LABEL: usize = 132;

/// A driver's `cnc.dat` bytes and where its sections start.
struct Cnc {
    bytes: Vec<u8>,
}

impl Cnc {
    fn of(fx: &Fixture) -> Result<Self, std::io::Error> {
        Ok(Self {
            bytes: std::fs::read(fx.dir.join("cnc.dat"))?,
        })
    }

    fn length(&self, field: usize) -> usize {
        usize::try_from(self.i32_at(4 + 4 * field)).unwrap_or(0)
    }

    fn i32_at(&self, at: usize) -> i32 {
        let mut b = [0; 4];
        b.copy_from_slice(&self.bytes[at..at + 4]);
        i32::from_le_bytes(b)
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn metadata(&self) -> usize {
        HEADER + self.length(0) + self.length(1)
    }

    fn errors(&self) -> usize {
        self.metadata() + self.length(2) + self.length(3)
    }

    /// The `index`th counter record.
    fn record(&self, index: usize) -> usize {
        self.metadata() + index * RECORD
    }

    /// Write the file into a directory of its own and return it.
    fn save(&self, fx: &Fixture, name: &str) -> Result<String, Box<dyn std::error::Error>> {
        let dir = fx.frozen(name)?;
        std::fs::write(dir.join("cnc.dat"), &self.bytes)?;
        Ok(dir.display().to_string())
    }

    /// Rebuild this file as `records` allocated counters with empty labels, a
    /// values buffer of `value_bytes` bytes and no error log, truncated to
    /// exactly the declared sum. The header and both ring buffers keep their
    /// real bytes, so the cnc version and the heartbeat stay valid.
    fn counters_only(&mut self, records: usize, value_bytes: usize) {
        let driver = self.length(0);
        let clients = self.length(1);
        let mut bytes = self.bytes[..HEADER + driver + clients].to_vec();
        let metadata_len = records * RECORD;
        bytes[12..16].copy_from_slice(&i32::try_from(metadata_len).unwrap_or(0).to_le_bytes());
        bytes[16..20].copy_from_slice(&i32::try_from(value_bytes).unwrap_or(0).to_le_bytes());
        bytes[20..24].copy_from_slice(&0_i32.to_le_bytes());
        let metadata_at = bytes.len();
        bytes.resize(metadata_at + metadata_len + value_bytes, 0);
        for i in 0..records {
            let at = metadata_at + i * RECORD;
            bytes[at..at + 4].copy_from_slice(&1_i32.to_le_bytes());
        }
        self.bytes = bytes;
    }
}

fn run(args: &[&str]) -> Result<std::process::Output, std::io::Error> {
    common::ergo_aeron().args(args).output()
}

/// The binary refused the directory: status 2, nothing on stdout, one line
/// on stderr that names `why`.
fn refused(args: &[&str], why: &str) -> TestResult {
    let out = run(args)?;
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
    assert_eq!(out.stdout, b"", "{args:?}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains(why), "{why:?} not in {err}");
    Ok(())
}

#[test]
fn a_label_length_outside_its_record_is_refused_not_read() -> TestResult {
    let fx = Fixture::start("hostile-label")?;
    for (name, length) in [("minus", -1), ("past", 381), ("huge", i32::MAX)] {
        let mut cnc = Cnc::of(&fx)?;
        cnc.put(cnc.record(3) + LABEL_LENGTH, &length.to_le_bytes());
        let dir = cnc.save(&fx, &format!("hostile-label-{name}"))?;
        refused(&["counters", "--aeron-dir", &dir], "label length")?;
    }
    Ok(())
}

#[test]
fn a_label_length_in_an_unused_record_is_not_read() -> TestResult {
    let fx = Fixture::start("hostile-unused")?;
    let mut cnc = Cnc::of(&fx)?;
    let first_unused = cnc.i32_at(cnc.metadata());
    assert_eq!(first_unused, 1, "record 0 is allocated");
    cnc.put(cnc.record(46) + LABEL_LENGTH, &i32::MAX.to_le_bytes());
    let dir = cnc.save(&fx, "hostile-unused")?;
    let out = run(&["counters", "--aeron-dir", &dir, "--type", "0"])?;
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stdout)?.lines().count(), 46);
    Ok(())
}

#[test]
fn a_label_that_is_not_utf8_is_shown_marked_and_warns() -> TestResult {
    let fx = Fixture::start("hostile-utf8")?;
    let mut cnc = Cnc::of(&fx)?;
    let at = cnc.record(0);
    cnc.put(at + LABEL_LENGTH, &3_i32.to_le_bytes());
    cnc.put(at + LABEL, &[0xff, 0xfe, b'x']);
    let dir = cnc.save(&fx, "hostile-utf8")?;
    let s = read(Path::new(&dir), common::driver::now_ms())?;
    let label = &s.counters[0].label;
    assert!(
        label.contains('\u{fffd}') && label.ends_with('x'),
        "{label:?}"
    );
    assert!(
        s.notes
            .iter()
            .any(|n| n.contains("counter 0") && n.contains("UTF-8")),
        "{:?}",
        s.notes
    );
    // A heartbeat this old is not the subject: judge it as if just read.
    let mut now = s;
    now.taken_ms = now.driver.heartbeat_ms;
    let h = judge(
        None,
        &now,
        None::<&std::collections::HashMap<i32, i64>>,
        common::BUILT,
    );
    assert_eq!(h.verdict, Verdict::Warn, "{:?}", h.reasons);
    assert!(
        h.reasons.iter().any(|r| r.contains("UTF-8")),
        "{:?}",
        h.reasons
    );
    Ok(())
}

#[test]
fn a_driver_heartbeat_that_cannot_be_read_is_not_a_gone_driver() -> TestResult {
    let fx = Fixture::start("hostile-heartbeat")?;
    let mut cnc = Cnc::of(&fx)?;
    // The to-driver ring buffer's capacity (length less its trailer) must be
    // a power of two; 8 bytes less is not. The to-clients buffer takes the 8
    // bytes, so every later section stays where it was.
    let (driver, clients) = (cnc.length(0), cnc.length(1));
    let shift = |n: usize, by: i64| i32::try_from(i64::try_from(n).unwrap_or(0) + by).unwrap_or(0);
    cnc.put(4, &shift(driver, -8).to_le_bytes());
    cnc.put(8, &shift(clients, 8).to_le_bytes());
    let dir = cnc.save(&fx, "hostile-heartbeat")?;
    for sub in ["driver", "snapshot"] {
        refused(
            &[sub, "--aeron-dir", &dir],
            "cannot read the driver heartbeat",
        )?;
    }
    refused(
        &["health", "--aeron-dir", &dir, "--between", "0"],
        "cannot read the driver heartbeat",
    )
}

#[test]
fn a_driver_that_closed_cleanly_is_a_gone_driver_not_an_unreadable_one() -> TestResult {
    let fx = Fixture::start("hostile-closed")?;
    let mut cnc = Cnc::of(&fx)?;
    // The conductor writes -1 into the ring buffer's heartbeat when it
    // closes; that field is 640 bytes into the 768-byte trailer that ends the
    // to-driver buffer.
    cnc.put(HEADER + cnc.length(0) - 128, &(-1_i64).to_le_bytes());
    let dir = cnc.save(&fx, "hostile-closed")?;
    let out = run(&[
        "health",
        "--aeron-dir",
        &dir,
        "--between",
        "0",
        "--format",
        "table",
    ])?;
    let text = String::from_utf8(out.stdout)?;
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.starts_with("ALARM\n"), "{text}");
    assert!(text.contains("driver gone"), "{text}");
    Ok(())
}

#[test]
fn an_error_log_entry_longer_than_the_log_is_noted_not_read() -> TestResult {
    let fx = Fixture::start("hostile-errors")?;
    for (name, length) in [("minus", -5), ("short", 3), ("past", i32::MAX)] {
        let mut cnc = Cnc::of(&fx)?;
        let at = cnc.errors();
        cnc.put(at, &length.to_le_bytes());
        cnc.put(at + 4, &1_i32.to_le_bytes());
        let dir = cnc.save(&fx, &format!("hostile-errors-{name}"))?;
        let out = run(&["snapshot", "--aeron-dir", &dir])?;
        assert_eq!(out.status.code(), Some(0), "{name}");
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(v["errors"], serde_json::json!([]), "{name}");
        assert!(
            v["notes"].to_string().contains("error log"),
            "{name}: {}",
            v["notes"]
        );
    }
    Ok(())
}

#[test]
fn a_counter_value_past_the_values_buffer_is_refused_not_read() -> TestResult {
    let fx = Fixture::start("hostile-values")?;
    let mut cnc = Cnc::of(&fx)?;
    // 4000 allocated records (512 bytes each) whose value slots the reader
    // visits, but no values buffer to hold them.
    cnc.counters_only(4000, 0);
    let dir = cnc.save(&fx, "hostile-values")?;
    refused(&["counters", "--aeron-dir", &dir], "counter values buffer")
}

#[test]
fn a_values_buffer_one_byte_short_of_the_last_slot_is_refused() -> TestResult {
    let fx = Fixture::start("hostile-values-short")?;
    let mut cnc = Cnc::of(&fx)?;
    // The same 4000 records, but the values buffer is one byte short of the
    // last slot (`(id + 1) * 128 - 1`): the last record's value no longer
    // fits, so the read must be refused, not read past the buffer.
    cnc.counters_only(4000, 4000 * 128 - 1);
    let dir = cnc.save(&fx, "hostile-values-short")?;
    refused(&["counters", "--aeron-dir", &dir], "counter values buffer")
}

#[test]
fn a_counter_value_inside_a_sized_values_buffer_is_read() -> TestResult {
    let fx = Fixture::start("hostile-values-ok")?;
    let mut cnc = Cnc::of(&fx)?;
    // The same 4000 records, with a values buffer exactly wide enough for
    // the last one (`(id + 1) * 128`): the read must still work.
    cnc.counters_only(4000, 4000 * 128);
    let dir = cnc.save(&fx, "hostile-values-ok")?;
    let out = run(&["counters", "--aeron-dir", &dir])?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Every allocated record is one counter line on stdout (json in a pipe).
    let stdout = String::from_utf8(out.stdout)?;
    assert_eq!(
        stdout.lines().count(),
        4000,
        "expected one counter line per allocated record:\n{stdout}"
    );
    Ok(())
}

#[test]
fn a_loss_report_entry_longer_than_the_report_is_noted_not_read() -> TestResult {
    let fx = Fixture::start("hostile-loss")?;
    let cnc = Cnc::of(&fx)?;
    for (name, length) in [("minus", -5), ("past", i32::MAX)] {
        let dir = cnc.save(&fx, &format!("hostile-loss-{name}"))?;
        // One entry (observation count 1), then a channel length that lies.
        let mut report = vec![0_u8; 256];
        report[..8].copy_from_slice(&1_i64.to_le_bytes());
        report[40..44].copy_from_slice(&length.to_le_bytes());
        std::fs::write(Path::new(&dir).join("loss-report.dat"), report)?;
        let out = run(&["snapshot", "--aeron-dir", &dir])?;
        assert_eq!(out.status.code(), Some(0), "{name}");
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(v["losses"], serde_json::json!([]), "{name}");
        assert!(
            v["notes"].to_string().contains("loss report"),
            "{name}: {}",
            v["notes"]
        );
    }
    Ok(())
}
