//! The Archive dir tab's offline reader and `ergo-aeron-tools archive-dir`.
//!
//! * T16: on the Java-made fixture archive (`tests/archive/fixture/`, made by
//!   the java lane), the tool reads what `ArchiveTool` printed for it
//!   (`tests/archive/java/`): every descriptor field, states, counts, the
//!   mark file, and every frame's position, length and bytes.
//! * Read-only: every `archive-dir` command on a copy made read-only (files
//!   0444, directory 0555) succeeds and leaves every byte and modification
//!   time as it was.
//! * Hostile input: catalogue, mark file, segment and frame lengths that
//!   Aeron never writes, FIFOs and symbolic links, each refused or noted
//!   with exit 2 and one line, never a panic, a hang or a read past a file.

#![allow(missing_docs)]

mod common;

use std::collections::BTreeMap;
use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

use common::TestResult;
use ergo_aeron_tools::archive_dir::{Catalog, DiskRead, DiskUse, Mark, bytes, dir_tab, disk_rows};

fn manifest(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

fn scratch(name: &str) -> PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("archive-{name}-{}-{n}", std::process::id()))
}

/// A copy of the fixture in a fresh directory.
fn fixture_copy(name: &str) -> Result<PathBuf, Box<dyn Error>> {
    let to = scratch(name);
    std::fs::create_dir_all(&to)?;
    for e in std::fs::read_dir(manifest("tests/archive/fixture"))? {
        let e = e?;
        std::fs::copy(e.path(), to.join(e.file_name()))?;
    }
    Ok(to)
}

fn run(dir: &Path, args: &[&str]) -> Result<Output, Box<dyn Error>> {
    Ok(common::ergo_aeron_tools()
        .arg("--archive-dir")
        .arg(dir)
        .arg("archive-dir")
        .args(args)
        .output()?)
}

fn json_lines(o: &Output) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
    Ok(String::from_utf8(o.stdout.clone())?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

fn java(stem: &str) -> Result<String, Box<dyn Error>> {
    Ok(std::fs::read_to_string(manifest(&format!(
        "tests/archive/java/{stem}.txt"
    )))?)
}

/// The `name=value` pairs of a Java SBE `toString` line, values unquoted.
fn pairs(line: &str) -> BTreeMap<String, String> {
    let body = line.split_once("):").map_or(line, |(_, b)| b);
    body.split('|')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.trim_matches('\'').to_owned()))
        .collect()
}

/// `camelCase` to `snake_case`.
fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Each Java descriptor line's fields equal the tool's JSON for it.
fn same_descriptors(java_lines: &[&str], ours: &[serde_json::Value]) {
    assert_eq!(java_lines.len(), ours.len(), "entry count");
    for (j, o) in java_lines.iter().zip(ours) {
        let (line, state) = j
            .rsplit_once('|')
            .filter(|(_, s)| !s.contains('='))
            .map_or((*j, None), |(l, s)| (l, Some(s)));
        let p = pairs(line);
        assert_eq!(p.len(), 16, "{line}");
        for (k, v) in &p {
            let ours = &o[snake(k)];
            let text = ours
                .as_str()
                .map_or_else(|| ours.to_string(), str::to_owned);
            assert_eq!(&text, v, "field {k}");
        }
        if let Some(s) = state {
            assert_eq!(o["state"], s);
        }
    }
}

fn descriptor_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| l.starts_with("[RecordingDescriptor]"))
        .collect()
}

#[test]
fn t16_describe_reads_what_archive_tool_printed() -> TestResult {
    let dir = manifest("tests/archive/fixture");
    for (stem, args) in [
        ("describe", &["describe"][..]),
        ("describe-all", &["describe-all"]),
        ("describe-0", &["describe", "0"]),
    ] {
        let o = run(&dir, &[args, &["--format", "json"]].concat())?;
        assert!(
            o.status.success(),
            "{stem}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let java = java(stem)?;
        same_descriptors(&descriptor_lines(&java), &json_lines(&o)?);
    }
    // The fixture holds a VALID, an INVALID and an empty VALID recording.
    let all = json_lines(&run(&dir, &["describe-all", "--format", "json"])?)?;
    let states: Vec<&str> = all.iter().filter_map(|d| d["state"].as_str()).collect();
    assert_eq!(states, ["VALID", "INVALID", "VALID"]);
    Ok(())
}

#[test]
fn t16_counts_pid_capacity_mark_and_errors_match_archive_tool() -> TestResult {
    let dir = manifest("tests/archive/fixture");
    let one = |args: &[&str]| -> Result<String, Box<dyn Error>> {
        let o = run(&dir, &[args, &["--format", "table"]].concat())?;
        assert!(o.status.success(), "{args:?}");
        Ok(String::from_utf8(o.stdout)?)
    };
    assert_eq!(one(&["count-entries"])?, java("count-entries")?);
    assert_eq!(one(&["pid"])?, java("pid")?);
    let describe = java("describe")?;
    let capacity = describe
        .lines()
        .find_map(|l| l.strip_prefix("Catalog capacity in bytes: "))
        .ok_or("no capacity line")?;
    assert_eq!(one(&["capacity"])?.trim(), capacity);
    // The mark file as Java decoded it.
    let java_mark = pairs(
        describe
            .lines()
            .find(|l| l.starts_with("[MarkFileHeader]"))
            .ok_or("no mark line")?,
    );
    let mark = Mark::open(&dir)?;
    let ours = serde_json::to_value(&mark)?;
    for (k, v) in &java_mark {
        let ours = &ours[snake(k)];
        let text = ours
            .as_str()
            .map_or_else(|| ours.to_string(), str::to_owned);
        assert_eq!(&text, v, "mark field {k}");
    }
    // Java printed "0 distinct errors observed" for the archive's log.
    assert!(java("errors")?.contains("\n0 distinct errors observed\n"));
    let o = run(&dir, &["errors", "--format", "json"])?;
    assert!(o.status.success());
    assert_eq!(String::from_utf8(o.stdout)?, "");
    Ok(())
}

/// Java's dump: per frame, its position, payload offset and length, then a
/// hex table of the payload.
fn java_frames(dump: &str) -> Vec<(i64, usize, Vec<u8>)> {
    let mut out: Vec<(i64, usize, Vec<u8>)> = Vec::new();
    for line in dump.lines() {
        if let Some(rest) = line.strip_prefix("Frame at position [") {
            let (pos, rest) = rest.split_once(']').unwrap_or_default();
            let Some(len) = rest.rsplit_once("length = ").map(|(_, l)| l) else {
                continue;
            };
            out.push((
                pos.parse().unwrap_or(-1),
                len.parse().unwrap_or(0),
                Vec::new(),
            ));
        } else if line.starts_with('|')
            && line.len() > 11
            && line.as_bytes()[9] == b'|'
            && let Some(last) = out.last_mut()
        {
            let hex = &line[11..line.len().min(11 + 48)];
            last.2.extend(
                hex.split_whitespace()
                    .filter_map(|h| u8::from_str_radix(h, 16).ok()),
            );
        }
    }
    out
}

#[test]
fn t16_dump_reads_every_frame_archive_tool_did() -> TestResult {
    let dir = manifest("tests/archive/fixture");
    let o = run(&dir, &["dump", "--format", "json"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let lines = json_lines(&o)?;
    let ours: Vec<(i64, usize, Vec<u8>)> = lines
        .iter()
        .filter_map(|v| v.get("frame"))
        .map(|f| {
            let hex = f["payload"].as_str().unwrap_or_default();
            let bytes = (0..hex.len() / 2)
                .filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
                .collect();
            (
                f["position"].as_i64().unwrap_or(-1),
                usize::try_from(f["payload_length"].as_u64().unwrap_or(0)).unwrap_or(0),
                bytes,
            )
        })
        .collect();
    let java = java_frames(&java("dump")?);
    assert_eq!(
        java.len(),
        5,
        "the fixture's VALID recording 0 has five frames"
    );
    assert_eq!(ours, java);
    // Recording 1 is INVALID and recording 2 empty: both noted, as Java does.
    let notes: Vec<&str> = lines.iter().filter_map(|v| v["note"].as_str()).collect();
    assert_eq!(notes, ["skipping data: INVALID", "Recording is empty"]);
    Ok(())
}

#[test]
fn t16_verify_reports_what_archive_tool_verify_found_and_marks_nothing() -> TestResult {
    let dir = fixture_copy("verify")?;
    let before = std::fs::read(dir.join("archive.catalog"))?;
    let o = run(&dir, &["verify", "--format", "table"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let text = String::from_utf8(o.stdout)?;
    // Java printed `OK` for each; it would also have marked INVALID 1 VALID,
    // which this verify says and does not do.
    let java = java("verify")?;
    assert_eq!(text.lines().count(), java.lines().count(), "{text}");
    for (ours, theirs) in text.lines().zip(java.lines()) {
        assert!(ours.starts_with(theirs), "{ours} vs {theirs}");
    }
    assert!(text.contains(
        "(recordingId=1) OK (INVALID in the catalogue: Java's verify would mark it VALID)"
    ));
    assert_eq!(std::fs::read(dir.join("archive.catalog"))?, before);
    Ok(())
}

/// Each file's bytes and modification time, by name.
type Files = BTreeMap<String, (Vec<u8>, std::time::SystemTime)>;

/// Every file's bytes and modification time.
fn snapshot_files(dir: &Path) -> Result<Files, Box<dyn Error>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        out.insert(
            e.file_name().to_string_lossy().into_owned(),
            (std::fs::read(e.path())?, e.metadata()?.modified()?),
        );
    }
    Ok(out)
}

const EVERY_READ: [&[&str]; 13] = [
    &[],
    &["describe"],
    &["describe", "0"],
    &["describe-all"],
    &["count-entries"],
    &["capacity"],
    &["pid"],
    &["errors"],
    &["dump"],
    &["verify"],
    &["verify", "-a"],
    &["segments"],
    &["disk", "--between", "10"],
];

#[test]
fn every_archive_dir_command_works_on_a_read_only_copy_and_changes_nothing() -> TestResult {
    let dir = fixture_copy("read-only")?;
    for e in std::fs::read_dir(&dir)? {
        std::fs::set_permissions(e?.path(), std::fs::Permissions::from_mode(0o444))?;
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555))?;
    let before = snapshot_files(&dir)?;
    std::thread::sleep(Duration::from_millis(20));
    for args in EVERY_READ {
        for format in ["table", "json"] {
            let o = run(&dir, &[args, &["--format", format]].concat())?;
            assert!(
                o.status.success(),
                "{args:?} {format}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        }
    }
    assert_eq!(snapshot_files(&dir)?, before);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// A catalogue: a 32-byte header (version 3.1.0, alignment 64) then `entries`.
fn catalogue(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0_u8; 32];
    b[0..4].copy_from_slice(&((3_i32 << 16) | (1 << 8)).to_le_bytes());
    b[4..8].copy_from_slice(&32_i32.to_le_bytes());
    b[16..20].copy_from_slice(&64_i32.to_le_bytes());
    // As `Catalog`: entries from offset 32, each padded to a multiple of the
    // alignment (the offsets themselves are not aligned).
    for e in entries {
        b.extend_from_slice(e);
        b.resize(b.len() + (64 - e.len() % 64) % 64, 0);
    }
    b.resize(b.len().max(4096), 0);
    b
}

/// One entry: header (length, state VALID) and a descriptor of recording
/// `id` with channel `channel`; `length` overrides the header's length and
/// `channel_length` the channel's.
fn entry(id: i64, channel: &str, length: Option<i32>, channel_length: Option<u32>) -> Vec<u8> {
    let mut d = vec![0_u8; 80];
    d[16..24].copy_from_slice(&id.to_le_bytes());
    d[48..56].copy_from_slice(&(-1_i64).to_le_bytes());
    d[60..64].copy_from_slice(&65536_i32.to_le_bytes());
    d[64..68].copy_from_slice(&65536_i32.to_le_bytes());
    d[76..80].copy_from_slice(&7_i32.to_le_bytes());
    for (i, text) in [channel, channel, "aeron:ipc"].iter().enumerate() {
        let len = u32::try_from(text.len()).unwrap_or(0);
        let n = if i == 0 {
            channel_length.unwrap_or(len)
        } else {
            len
        };
        d.extend_from_slice(&n.to_le_bytes());
        d.extend_from_slice(text.as_bytes());
    }
    let mut e = vec![0_u8; 32];
    let body = i32::try_from(d.len()).unwrap_or(0);
    e[0..4].copy_from_slice(&length.unwrap_or(body).to_le_bytes());
    e[4..8].copy_from_slice(&1_i32.to_le_bytes());
    e.extend_from_slice(&d);
    e
}

fn hostile(name: &str, catalogue: &[u8]) -> Result<PathBuf, Box<dyn Error>> {
    let dir = scratch(name);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("archive.catalog"), catalogue)?;
    Ok(dir)
}

/// Exit 2, one line on stderr containing `why`, and no escape character.
fn refused(o: &Output, why: &str) {
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "stderr: {err}");
    assert!(err.contains(why), "{why:?} not in {err:?}");
    assert_eq!(err.trim_end().lines().count(), 1, "{err}");
    assert!(!o.stdout.contains(&0x1b) && !o.stderr.contains(&0x1b));
}

#[test]
fn hostile_catalogues_are_refused_with_one_line() -> TestResult {
    let ok = entry(0, "aeron:ipc", None, None);
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("short", vec![0; 16], "shorter than its 32-byte header"),
        (
            "version",
            {
                let mut c = catalogue(std::slice::from_ref(&ok));
                c[2] = 9;
                c
            },
            "incompatible catalogue version",
        ),
        (
            "alignment",
            {
                let mut c = catalogue(std::slice::from_ref(&ok));
                c[16..20].copy_from_slice(&48_i32.to_le_bytes());
                c
            },
            "entry alignment 48",
        ),
        (
            "huge-entry",
            catalogue(&[entry(0, "aeron:ipc", Some(i32::MAX), None)]),
            "descriptor length 2147483647",
        ),
        (
            "tiny-entry",
            catalogue(&[entry(0, "aeron:ipc", Some(40), None)]),
            "descriptor length 40",
        ),
        (
            "past-end",
            {
                let mut c = catalogue(std::slice::from_ref(&ok));
                c.truncate(32 + 40);
                c
            },
            "runs past the end of the catalogue",
        ),
        (
            "channel-length",
            catalogue(&[entry(0, "aeron:ipc", None, Some(u32::MAX))]),
            "strippedChannel length 4294967295 runs past its descriptor",
        ),
    ];
    for (name, bytes, why) in cases {
        let dir = hostile(name, &bytes)?;
        for args in [
            &["describe-all"][..],
            &["dump"],
            &["verify"],
            &["count-entries"],
        ] {
            let o = run(&dir, &[args, &["--format", "json"]].concat())?;
            refused(&o, why);
        }
    }
    // A negative length ends the walk, as Java's does: no error.
    let dir = hostile("negative", &catalogue(&[ok, entry(1, "x", Some(-5), None)]))?;
    let o = run(&dir, &["describe-all", "--format", "json"])?;
    assert!(o.status.success());
    assert_eq!(json_lines(&o)?.len(), 1);
    Ok(())
}

#[test]
fn control_characters_from_the_catalogue_never_reach_the_terminal() -> TestResult {
    let dir = hostile(
        "escape",
        &catalogue(&[entry(0, "aeron:ipc\u{1b}[2J\u{9b}x", None, None)]),
    )?;
    let o = run(&dir, &["describe-all", "--format", "table"])?;
    assert!(o.status.success());
    let text = String::from_utf8(o.stdout)?;
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{9b}'),
        "{text:?}"
    );
    assert!(text.contains("aeron:ipc?[2J?x"));
    Ok(())
}

#[test]
fn fifos_links_and_directories_are_refused_at_once() -> TestResult {
    let dir = scratch("fifo");
    std::fs::create_dir_all(&dir)?;
    let fifo = dir.join("archive.catalog");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()?
            .success()
    );
    let start = Instant::now();
    refused(&run(&dir, &["describe-all"])?, "not a regular file");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "a FIFO held the reader"
    );

    let dir = scratch("link");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("real"),
        catalogue(&[entry(0, "aeron:ipc", None, None)]),
    )?;
    std::os::unix::fs::symlink(dir.join("real"), dir.join("archive.catalog"))?;
    refused(&run(&dir, &["describe-all"])?, "a symbolic link");

    let dir = scratch("dir");
    std::fs::create_dir_all(dir.join("archive.catalog"))?;
    refused(&run(&dir, &["describe-all"])?, "not a regular file");

    // Segment-named FIFOs and links are skipped with a note, never opened.
    let dir = fixture_copy("segment-fifo")?;
    assert!(
        std::process::Command::new("mkfifo")
            .arg(dir.join("9-0.rec"))
            .status()?
            .success()
    );
    std::os::unix::fs::symlink(dir.join("0-0.rec"), dir.join("8-0.rec"))?;
    std::fs::write(dir.join("x-y.rec"), b"")?;
    let o = run(&dir, &["segments", "--format", "json"])?;
    assert!(o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("9-0.rec: not a regular file, skipped"),
        "{err}"
    );
    assert!(
        err.contains("8-0.rec: not a regular file, skipped"),
        "{err}"
    );
    assert!(
        err.contains("x-y.rec: not a segment file name, skipped"),
        "{err}"
    );
    assert_eq!(json_lines(&o)?.len(), 3);
    Ok(())
}

#[test]
fn hostile_mark_files_and_error_logs_are_refused_or_noted() -> TestResult {
    let fixture = manifest("tests/archive/fixture/archive-mark.dat");
    let mark = std::fs::read(&fixture)?;
    // Too short.
    let dir = fixture_copy("mark-short")?;
    std::fs::write(dir.join("archive-mark.dat"), &mark[..100])?;
    refused(&run(&dir, &["pid"])?, "shorter than its header");
    // A channel length past the header.
    let dir = fixture_copy("mark-channel")?;
    let mut m = mark.clone();
    m[8 + 128..8 + 132].copy_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(dir.join("archive-mark.dat"), &m)?;
    refused(
        &run(&dir, &["pid"])?,
        "controlChannel length 4294967295 runs past the header",
    );
    // An error log said to be longer than the file.
    let dir = fixture_copy("mark-errors")?;
    let mut m = mark.clone();
    m[8 + 48..8 + 52].copy_from_slice(&i32::MAX.to_le_bytes());
    std::fs::write(dir.join("archive-mark.dat"), &m)?;
    refused(&run(&dir, &["errors"])?, "does not fit");
    // An error entry with a length past the log: noted, the rest not read.
    let dir = fixture_copy("mark-entry")?;
    let mut m = mark;
    m[8192..8196].copy_from_slice(&(-3_i32).to_le_bytes());
    std::fs::write(dir.join("archive-mark.dat"), &m)?;
    let o = run(&dir, &["errors", "--format", "json"])?;
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("error log entry at 0 has length -3"));
    // A link file naming a directory with no mark file.
    let dir = fixture_copy("mark-link")?;
    std::fs::write(dir.join("archive-mark.lnk"), b"no-such-dir\n")?;
    refused(&run(&dir, &["pid"])?, "no-such-dir");
    Ok(())
}

#[test]
fn hostile_segments_end_the_dump_of_their_recording_with_a_reason() -> TestResult {
    // A frame whose length runs past its term.
    let dir = fixture_copy("frame-length")?;
    let mut seg = std::fs::read(dir.join("0-0.rec"))?;
    seg[64..68].copy_from_slice(&70_000_i32.to_le_bytes());
    std::fs::write(dir.join("0-0.rec"), &seg)?;
    let o = run(&dir, &["dump", "--format", "json"])?;
    assert_eq!(o.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&o.stderr)
            .contains("has length 70000 (shorter than its header, or past its term)")
    );
    // One frame read before it.
    assert_eq!(
        json_lines(&o)?
            .iter()
            .filter(|v| v.get("frame").is_some())
            .count(),
        1
    );
    // A segment cut short.
    let dir = fixture_copy("segment-short")?;
    std::fs::write(
        dir.join("0-0.rec"),
        &std::fs::read(dir.join("0-0.rec"))?[..100],
    )?;
    let o = run(&dir, &["dump", "--format", "json"])?;
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("0-0.rec"));
    // A segment missing.
    let dir = fixture_copy("segment-missing")?;
    std::fs::rename(dir.join("0-0.rec"), dir.join("0-0.rec.moved"))?;
    let o = run(&dir, &["dump"])?;
    assert_eq!(o.status.code(), Some(2));
    let o = run(&dir, &["verify"])?;
    assert!(
        o.status.success(),
        "no segment: Java's verify computes the stop from the start"
    );
    Ok(())
}

#[test]
fn verify_finds_what_java_verify_would_mark_invalid() -> TestResult {
    // A stop position that is not frame-aligned.
    let mut e = entry(0, "aeron:ipc", None, None);
    e[32 + 48..32 + 56].copy_from_slice(&33_i64.to_le_bytes());
    let dir = hostile("verify-align", &catalogue(&[e]))?;
    let o = run(&dir, &["verify", "--format", "table"])?;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(o.stdout)?.trim(),
        "(recordingId=0) ERR: Non-aligned stopPosition=33"
    );
    // A frame header with the wrong stream id.
    let dir = fixture_copy("verify-stream")?;
    let mut seg = std::fs::read(dir.join("0-0.rec"))?;
    seg[16..20].copy_from_slice(&999_i32.to_le_bytes());
    std::fs::write(dir.join("0-0.rec"), &seg)?;
    let o = run(&dir, &["verify", "--format", "table"])?;
    assert_eq!(o.status.code(), Some(1));
    let text = String::from_utf8(o.stdout)?;
    assert!(text.contains("streamId=999 (expected=1001)"), "{text}");
    // Java's prefix: `(recordingId=N, file=F) ERR: fragment ...`.
    assert!(
        text.starts_with("(recordingId=0, file=") && text.contains("0-0.rec) ERR: fragment "),
        "{text}"
    );
    Ok(())
}

/// A segment file of recording 0 (the `entry` helper's: stream 7, term id 0,
/// 64 KiB terms and segments) holding `frames` as `(offset, length)`, each with
/// the header fields its position implies and zeros for a payload.
fn segment_with_frames(frames: &[(usize, i32)]) -> Vec<u8> {
    let mut seg = vec![0_u8; 65536];
    for &(at, length) in frames {
        seg[at..at + 4].copy_from_slice(&length.to_le_bytes());
        seg[at + 8..at + 12].copy_from_slice(&i32::try_from(at).unwrap_or(0).to_le_bytes());
        seg[at + 16..at + 20].copy_from_slice(&7_i32.to_le_bytes());
    }
    seg
}

/// A directory holding recording 0 with catalogue stop position `stop` and the
/// segment file `seg`.
fn one_recording(name: &str, stop: i64, seg: &[u8]) -> Result<PathBuf, Box<dyn Error>> {
    let mut e = entry(0, "aeron:ipc", None, None);
    e[32 + 48..32 + 56].copy_from_slice(&stop.to_le_bytes());
    let dir = hostile(name, &catalogue(&[e]))?;
    std::fs::write(dir.join("0-0.rec"), seg)?;
    Ok(dir)
}

#[test]
fn archive_dump_frames_release_the_segment_between_rows() -> TestResult {
    use ergo_aeron_tools::archive_dir::Frames;

    let dir = one_recording(
        "purged-between-frames",
        64,
        &segment_with_frames(&[(0, 32), (32, 32)]),
    )?;
    let d = Catalog::open(&dir)?.find(0)?;
    let mut frames = Frames::new(&dir, &d, 0)?;
    assert_eq!(frames.next().ok_or("first frame missing")??.position, 0);
    std::fs::remove_file(dir.join("0-0.rec"))?;
    assert!(frames.next().is_some_and(|frame| frame.is_err()));
    Ok(())
}

#[test]
fn archive_errors_charge_decoded_text_and_report_table_cut() -> TestResult {
    let dir = fixture_copy("error-budget")?;
    let path = dir.join("archive-mark.dat");
    let mut mark = std::fs::read(&path)?;
    mark.truncate(8192);
    let mut push = |text: &[u8]| -> TestResult {
        mark.extend(i32::try_from(24 + text.len())?.to_le_bytes());
        mark.extend(1_i32.to_le_bytes());
        mark.extend([0; 16]);
        mark.extend(text);
        mark.resize(mark.len().next_multiple_of(8), 0);
        Ok(())
    };
    for _ in 0..10_000 {
        push(b"small archive error")?;
    }
    for _ in 0..20 {
        push(&vec![0xff; 1 << 20])?;
    }
    let len = i32::try_from(mark.len() - 8192)?;
    mark[56..60].copy_from_slice(&len.to_le_bytes());
    std::fs::write(&path, mark)?;

    let (entries, notes) = Mark::open(&dir)?.errors()?;
    assert!(entries.len() >= 10_000);
    assert!(entries.iter().map(|e| e.message.len()).sum::<usize>() < 16 << 20);
    assert!(
        notes.iter().any(|n| n.contains("partial data")),
        "{notes:?}"
    );
    let out = run(&dir, &["errors", "--format", "table"])?;
    assert!(out.status.success());
    let stderr = std::str::from_utf8(&out.stderr)?;
    assert!(stderr.contains("table output"), "{stderr}");
    Ok(())
}

#[test]
fn archive_tab_partial_status_comes_from_scan_results() -> TestResult {
    use ergo_aeron_tools::{Monitor, Tab};

    let root = fixture_copy("tab-status")?;
    let dir = root.join("partial data");
    std::fs::create_dir(&dir)?;
    for name in ["archive.catalog", "archive-mark.dat"] {
        std::fs::copy(root.join(name), dir.join(name))?;
    }
    let mut monitor = Monitor::new(common::BUILT).with_archive_tabs(&[Tab::ArchiveDir]);
    assert!(monitor.select_named("archive-dir"));
    // The refresh a complete scan sends carries no partial note, through the
    // same path as the one that follows.
    monitor.take_archive_with_notes(first_update(&dir)?);
    assert_eq!(monitor.screen().partial, Vec::<String>::new());

    // Count every directory entry toward the scan, including non-segments.
    for n in 0..20_000 {
        std::fs::File::create(dir.join(format!("unrelated-{n}")))?;
    }
    let (_, status, _) = dir_tab(&dir, None, 2);
    assert!(status.contains("partial data: archive segment"), "{status}");
    // The one-shot `verify` has no such cap: it reads every entry.
    let o = run(&dir, &["verify"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    monitor.take_archive_with_notes(first_update(&dir)?);
    assert!(
        monitor
            .screen()
            .partial
            .iter()
            .any(|note| note.contains("archive segment scan"))
    );
    std::fs::remove_dir_all(root)?;
    Ok(())
}

/// The first refresh the Archive dir tab's reader sends for `dir`, with its
/// partial-data notes.
fn first_update(dir: &Path) -> Result<ergo_aeron_tools::archive::TabUpdate, Box<dyn Error>> {
    let feed = ergo_aeron_tools::archive::ArchiveFeed::start(
        dir,
        None,
        Some(dir),
        Duration::from_millis(50),
    );
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(update) = feed.take_update() {
            return Ok(update);
        }
        assert!(Instant::now() < until, "archive refresh did not arrive");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn verify_notes_a_straddling_last_fragment_it_does_not_call_it_invalid() -> TestResult {
    // Java's verify asks whether to truncate a last fragment that straddles a
    // page boundary with an empty page after it; whatever the answer it marks
    // nothing INVALID and prints OK. Frames at 0 (2976 bytes) and 2976 (6000
    // bytes, ending at 8992): the 4 KiB page after the first page is all zeros.
    let seg = segment_with_frames(&[(0, 2976), (2976, 6000)]);
    let dir = one_recording("verify-straddle", 8992, &seg)?;
    let o = run(&dir, &["verify", "--format", "json"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let lines = json_lines(&o)?;
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["error"], false);
    let message = lines[0]["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("(recordingId=0) OK") && message.contains("straddles a page boundary"),
        "{message}"
    );
    Ok(())
}

#[test]
fn a_dump_that_ends_before_the_stop_position_says_so() -> TestResult {
    // Three frames' worth of zeros after two frames: the catalogue says the
    // recording stopped at 4096. Java's reader stops at the empty frame
    // without a word; this one reports it and exits 2.
    let seg = segment_with_frames(&[(0, 1024), (1024, 1024)]);
    let dir = one_recording("dump-short", 4096, &seg)?;
    let o = run(&dir, &["dump", "--format", "json"])?;
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "{err}");
    assert!(
        err.contains("the data ends at 2048, before the stop position 4096"),
        "{err}"
    );
    assert_eq!(
        json_lines(&o)?
            .iter()
            .filter(|v| v.get("frame").is_some())
            .count(),
        2
    );
    // A recording whose data reaches the stop position is quiet, and so is
    // a dump cut short by --limit.
    let dir = one_recording("dump-whole", 2048, &seg)?;
    for args in [&["dump"][..], &["dump", "--limit", "1"]] {
        let o = run(&dir, args)?;
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    // Cut short by --limit on the recording that does end early: no report.
    let dir = one_recording("dump-short-limit", 4096, &seg)?;
    let o = run(&dir, &["dump", "--limit", "1"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    Ok(())
}

/// Row 9: a frame the segment claims as 10 MiB long is shown at most 8 MiB,
/// however large a `--dump` is asked for.
#[test]
fn dump_never_holds_more_of_a_frame_than_the_bound_whatever_dump_asks() -> TestResult {
    let mut e = entry(0, "aeron:ipc", None, None);
    let term = 16_i32 << 20;
    e[32 + 48..32 + 56].copy_from_slice(&(10_i64 << 20).to_le_bytes());
    e[32 + 60..32 + 64].copy_from_slice(&term.to_le_bytes());
    e[32 + 64..32 + 68].copy_from_slice(&term.to_le_bytes());
    let dir = hostile("dump-big-frame", &catalogue(&[e]))?;
    let mut seg = vec![0_u8; usize::try_from(term)?];
    seg[0..4].copy_from_slice(&(10_i32 << 20).to_le_bytes());
    seg[16..20].copy_from_slice(&7_i32.to_le_bytes());
    std::fs::write(dir.join("0-0.rec"), &seg)?;
    let o = run(&dir, &["dump", "--format", "json", "--dump", "100000000"])?;
    let frame = json_lines(&o)?
        .into_iter()
        .find_map(|v| v.get("frame").cloned())
        .ok_or("no frame")?;
    let text = frame.to_string();
    assert!(
        text.len() < 2 * (8 << 20) + 4096,
        "{} bytes of one frame",
        text.len()
    );
    assert_eq!(frame["payload_length"], (10 << 20) - 32);
    Ok(())
}

#[test]
fn the_error_log_is_read_from_the_file_the_mark_was_opened_from_not_from_its_shown_name()
-> TestResult {
    // `path` is for showing: a directory name that is not UTF-8 shows lossily,
    // and the log must still be read from the real file.
    let mut mark = Mark::open(&manifest("tests/archive/fixture"))?;
    mark.path = "not-the-real-path".into();
    let (errors, notes) = mark.errors()?;
    assert!(notes.is_empty(), "{notes:?}");
    let real = Mark::open(&manifest("tests/archive/fixture"))?.errors()?.0;
    assert_eq!(errors, real);
    Ok(())
}

#[test]
fn the_archive_dir_tab_says_why_a_figure_is_missing() -> TestResult {
    let dir = fixture_copy("tab-errors")?;
    std::fs::rename(dir.join("archive-mark.dat"), dir.join("moved.dat"))?;
    // Searchable but not listable: the catalogue opens, the segments cannot be listed.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o311))?;
    let (table, status, disk) = dir_tab(&dir, None, 1);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))?;
    assert_eq!(table.rows.len(), 3);
    assert!(disk.is_none());
    assert!(status.contains("pid -"), "{status}");
    assert!(
        status.contains("mark file: ") && status.contains("archive-mark.dat"),
        "{status}"
    );
    assert!(status.contains("disk: "), "{status}");
    Ok(())
}

#[test]
fn archive_refresh_bounds_catalogue_text_and_directory_entries() -> TestResult {
    let entries: Vec<_> = (0..16)
        .map(|i| entry(i, &"c".repeat(256 * 1024), None, None))
        .collect();
    let dir = hostile("catalogue-budget", &catalogue(&entries))?;
    let (table, status, disk) = dir_tab(&dir, None, 1);
    std::fs::remove_dir_all(&dir)?;
    assert!((1..entries.len()).contains(&table.rows.len()), "{status}");
    assert!(status.contains("partial catalogue"), "{status}");
    assert!(status.contains("partial disk totals"), "{status}");
    assert!(disk.is_some());

    let dir = fixture_copy("segment-budget")?;
    for i in 0..8193 {
        std::fs::File::create_new(dir.join(format!("skipped-{i}.rec")))?;
    }
    let (_, status, disk) = dir_tab(&dir, disk.as_ref(), 1001);
    std::fs::remove_dir_all(&dir)?;
    assert!(status.contains("directory entry limit"), "{status}");
    assert!(status.contains("partial disk totals"), "{status}");
    assert!(!status.contains("growth"), "{status}");
    assert!(status.len() < 1024, "{status}");
    assert!(disk.is_some());
    Ok(())
}

#[test]
fn verify_says_which_segment_files_it_skipped() -> TestResult {
    let dir = fixture_copy("verify-skipped")?;
    std::os::unix::fs::symlink(dir.join("0-0.rec"), dir.join("0-65536.rec"))?;
    let o = run(&dir, &["verify"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("0-65536.rec: not a regular file, skipped"),
        "{err}"
    );
    Ok(())
}

#[test]
fn the_catalogue_is_read_one_entry_at_a_time() -> TestResult {
    // 2000 entries, each with a 1 KiB channel: read and printed entry by
    // entry, the output's first line comes before the walk ends (checked
    // here as: every entry printed, in order).
    let entries: Vec<Vec<u8>> = (0..2000)
        .map(|i| entry(i, &"c".repeat(1024), None, None))
        .collect();
    let dir = hostile("many", &catalogue(&entries))?;
    let o = run(&dir, &["describe-all", "--format", "json"])?;
    assert!(o.status.success());
    let ids: Vec<i64> = json_lines(&o)?
        .iter()
        .filter_map(|v| v["recording_id"].as_i64())
        .collect();
    assert_eq!(ids, (0..2000).collect::<Vec<_>>());
    let c = Catalog::open(&dir)?;
    assert_eq!(c.entries().count(), 2000);
    Ok(())
}

#[test]
fn disk_use_has_the_volume_each_stream_each_recording_and_time_until_full() -> TestResult {
    let dir = manifest("tests/archive/fixture");
    let o = run(&dir, &["disk", "--between", "10", "--format", "json"])?;
    assert!(o.status.success());
    let rows = json_lines(&o)?;
    let what: Vec<&str> = rows.iter().filter_map(|r| r["what"].as_str()).collect();
    assert_eq!(
        what,
        [
            "volume",
            "stream 1001",
            "stream 1002",
            "stream 1003",
            "recording 0",
            "recording 1",
            "recording 2"
        ]
    );
    assert_eq!(rows[4]["recorded"], 352);
    assert_eq!(rows[5]["recorded"], 3104);
    assert_eq!(rows[6]["recorded"], 0);
    assert!(rows[0]["free"].as_u64().is_some_and(|f| f > 0));
    // Nothing grew between the two reads.
    assert_eq!(rows[0]["seconds_until_full"], serde_json::Value::Null);
    // Growth and time until full, from two reads a second apart.
    let read = |ms, on_disk| DiskRead {
        taken_ms: ms,
        free_bytes: 1_000_000,
        total_bytes: 2_000_000,
        recordings: vec![DiskUse {
            recording_id: 0,
            stream_id: 5,
            segments: 1,
            recorded: None,
            on_disk,
        }],
        ..DiskRead::default()
    };
    let rows = disk_rows(&read(2000, 6000), Some(&read(1000, 2000)));
    assert_eq!(rows[0].growth_per_s, Some(4000.0));
    assert_eq!(rows[0].seconds_until_full, Some(250));
    assert_eq!(rows[1].what, "stream 5");
    assert_eq!(
        rows[1].recorded, None,
        "a recording still running has no total"
    );
    // The Archive dir tab: every entry with its bytes on disk, and the
    // volume on its status line.
    let (table, status, disk) = dir_tab(&dir, None, 1);
    assert_eq!(table.rows.len(), 3);
    assert_eq!(table.columns.last(), Some(&"on disk"));
    assert!(status.contains(" 3 entries  free "), "{status}");
    assert!(disk.is_some());
    assert_eq!(
        [bytes(512), bytes(1536), bytes(3 << 30)],
        ["512 B", "1.5 KiB", "3.0 GiB"]
    );
    Ok(())
}

/// A catalogue of `n` recordings of long channels: about 570 bytes of the
/// tab's scan budget each, so 20,000 of them are more than a refresh reads.
fn long_archive(name: &str, n: i64) -> Result<PathBuf, Box<dyn Error>> {
    let entries: Vec<Vec<u8>> = (0..n)
        .map(|id| {
            let channel = format!(
                "aeron:udp?endpoint=host-{id}.example.internal:40123|alias=recording-{id}|term-length=16m"
            );
            entry(id, &channel, None, None)
        })
        .collect();
    hostile(name, &catalogue(&entries))
}

/// `n` empty segment files of recording `id`.
fn add_segments(dir: &Path, id: i64, n: i64) -> TestResult {
    for k in 0..n {
        std::fs::File::create(dir.join(format!("{id}-{}.rec", k * 65536)))?;
    }
    Ok(())
}

#[test]
fn a_segment_the_scan_did_not_reach_is_never_called_an_orphan() -> TestResult {
    // The tab's catalogue scan stops part-way: a segment of a recording past
    // the cut belongs to a valid recording, and "no entry" would invite an
    // operator to delete it.
    let dir = long_archive("cut-orphan", 20_000)?;
    add_segments(&dir, 19_999, 1)?;
    let (_, status, disk) = dir_tab(&dir, None, 1);
    assert!(status.contains("not checked: scan limit"), "{status}");
    let disk = disk.ok_or("no disk read")?;
    assert!(
        disk.recordings.iter().all(|u| u.recording_id != -1),
        "{:?}",
        disk.recordings.last()
    );
    let rows = disk_rows(&disk, None);
    assert!(rows.iter().all(|r| r.what != "segments of no entry"));
    let unchecked: Vec<_> = rows
        .iter()
        .filter(|r| r.what == "segments not checked: scan limit")
        .collect();
    assert_eq!(unchecked.len(), 1, "{rows:?}");
    assert_eq!(unchecked[0].segments, 1);

    // A scan that reached every entry still names a segment of no entry.
    let dir = fixture_copy("orphan-complete")?;
    add_segments(&dir, 99, 1)?;
    let (_, status, disk) = dir_tab(&dir, None, 1);
    assert!(!status.contains("not checked"), "{status}");
    let rows = disk_rows(&disk.ok_or("no disk read")?, None);
    assert!(
        rows.iter()
            .any(|r| r.what == "segments of no entry" && r.segments == 1),
        "{rows:?}"
    );
    Ok(())
}

#[test]
fn the_one_shot_commands_read_a_directory_of_any_size() -> TestResult {
    // The caps on directory entries and catalogue bytes bound the passive
    // tab's refresh. A command that runs once has no refresh to bound.
    let dir = fixture_copy("one-shot-big")?;
    let had = std::fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".rec"))
        .count();
    add_segments(&dir, 7, 9_000)?;
    let o = run(&dir, &["verify"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!String::from_utf8_lossy(&o.stderr).contains("partial data"));
    let o = run(&dir, &["segments", "--format", "json"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(json_lines(&o)?.len(), had + 9_000);
    let o = run(&dir, &["disk", "--between", "0", "--format", "json"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!String::from_utf8_lossy(&o.stderr).contains("partial data"));
    let rows = json_lines(&o)?;
    let no_entry = rows
        .iter()
        .find(|r| r["what"] == "segments of no entry")
        .ok_or("no orphan row")?;
    assert_eq!(no_entry["segments"], 9_000);

    // Twenty thousand recordings, more than the tab reads of a catalogue.
    let dir = long_archive("one-shot-catalogue", 20_000)?;
    let o = run(&dir, &["disk", "--between", "0", "--format", "json"])?;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!String::from_utf8_lossy(&o.stderr).contains("partial data"));
    assert_eq!(json_lines(&o)?[0]["recordings"], 20_000);
    Ok(())
}

#[test]
fn a_one_shot_scan_past_its_memory_says_what_it_did_not_list() -> TestResult {
    use ergo_aeron_tools::archive_dir::{
        Limits, VerifyOptions, disk_read_with, segments_with, verify_with,
    };

    let dir = fixture_copy("one-shot-small")?;
    add_segments(&dir, 8, 200)?;
    // About two hundred bytes of room: a few segments, not the 200.
    let small = Limits::one_shot(1024);
    let (found, notes) = segments_with(&dir, small)?;
    assert!(!found.is_empty() && found.len() < 200, "{}", found.len());
    assert!(
        notes.iter().any(|n| n.starts_with("partial data")),
        "{notes:?}"
    );
    let catalog = Catalog::open(&dir)?;
    let verified = verify_with(&dir, &catalog, VerifyOptions::default(), small);
    assert!(
        verified.is_err_and(|e| e.to_string().contains("partial data")),
        "a partial listing must not be verified as whole"
    );
    // A catalogue entry costs the disk read a record; with room for one, the
    // others are not checked, and their segments are not "of no entry".
    let (read, notes) = disk_read_with(&dir, &catalog, 1, Limits::one_shot(200))?;
    assert!(
        notes.iter().any(|n| n.starts_with("partial data")),
        "{notes:?}"
    );
    let rows = disk_rows(&read, None);
    assert!(
        rows.iter().all(|r| r.what != "segments of no entry"),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.what.contains("not checked")),
        "{rows:?}"
    );
    Ok(())
}

#[test]
fn a_command_past_its_memory_says_partial_data_on_stdout_and_stderr_and_exits_2() -> TestResult {
    let dir = fixture_copy("one-shot-cli-small")?;
    add_segments(&dir, 8, 200)?;
    // Room for a few segments, or for one recording's disk use.
    let small = |args: &[&str], kept: &str| -> Result<Output, Box<dyn Error>> {
        Ok(common::ergo_aeron_tools()
            .env("ERGO_AERON_TEST_ONE_SHOT_KEPT", kept)
            .arg("--archive-dir")
            .arg(&dir)
            .arg("archive-dir")
            .args(args)
            .output()?)
    };
    let last = |o: &Output| -> Result<serde_json::Value, Box<dyn Error>> {
        json_lines(o)?.pop().ok_or_else(|| "no output".into())
    };
    let o = small(&["segments", "--format", "json"], "1024")?;
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("partial data"));
    assert_eq!(
        last(&o)?["partial"],
        true,
        "a consumer of stdout must see it"
    );
    refused(&small(&["verify"], "1024")?, "partial data");
    let o = small(&["disk", "--between", "0", "--format", "json"], "200")?;
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("partial data"));
    assert_eq!(last(&o)?["partial"], true);
    assert!(
        json_lines(&o)?
            .iter()
            .all(|r| r["what"] != "segments of no entry")
    );
    Ok(())
}

#[test]
fn verify_prints_each_recording_as_it_checks_it() -> TestResult {
    // Two good entries, then one that cannot be read: what was checked before
    // it is shown, then the reason, with exit 2.
    let dir = hostile(
        "verify-stream",
        &catalogue(&[
            entry(0, "aeron:ipc", None, None),
            entry(1, "aeron:ipc", None, None),
            entry(2, "aeron:ipc", Some(5), None),
        ]),
    )?;
    let o = run(&dir, &["verify"])?;
    assert_eq!(o.status.code(), Some(2));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains("recordingId=0") && out.contains("recordingId=1"),
        "{out}"
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("descriptor length 5"));
    Ok(())
}

#[test]
fn a_large_catalogue_cannot_overfill_the_verify_collector() -> TestResult {
    use ergo_aeron_tools::archive_dir::{Limits, VerifyOptions, verify_with};

    let dir = long_archive("verify-collect-limit", 20_000)?;
    let catalog = Catalog::open(&dir)?;
    let options = VerifyOptions::default();
    let room = Limits::one_shot(4096);
    let mut count = 0;
    ergo_aeron_tools::archive_dir::verify_each(&dir, &catalog, options, room, |_| count += 1)?;
    assert_eq!(count, 20_000);
    let result = verify_with(&dir, &catalog, options, room);
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.to_string().contains("retained verify findings")),
        "expected the collector to refuse a partial result, got {:?}",
        result.map(|(findings, _)| findings.len())
    );
    Ok(())
}

#[test]
fn verify_exits_quietly_when_its_pipe_closes() -> TestResult {
    let dir = manifest("tests/archive/fixture");
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let output = common::ergo_aeron_tools()
        .arg("--no-history")
        .arg("--archive-dir")
        .arg(dir)
        .args(["archive-dir", "verify"])
        .stdout(writer)
        .output()?;
    let stderr = std::str::from_utf8(&output.stderr)?;
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    Ok(())
}

#[test]
fn verify_all_segments_stops_at_a_failed_output() -> TestResult {
    use clap::Parser;
    use ergo_aeron_tools::archive_dir::verify_segment_opens;
    use ergo_aeron_tools::cli::{ArchiveDirAction, Args, Command, run};
    use std::io::{self, Write};

    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let dir = fixture_copy("verify-closed-output")?;
    let args = Args::try_parse_from([
        "ergo-aeron-tools",
        "--no-history",
        "--archive-dir",
        dir.to_str().ok_or("non-UTF-8 fixture path")?,
        "archive-dir",
        "verify",
        "--all-segments",
    ])?;
    let command = args.command.as_ref().ok_or("missing verify command")?;

    let first = Command::ArchiveDir {
        action: Some(ArchiveDirAction::Verify {
            id: Some(0),
            all_segments: true,
        }),
    };
    let before = verify_segment_opens();
    assert_eq!(run(&args, &first, &mut io::sink(), false)?, 0);
    let first_opens = verify_segment_opens() - before;
    assert!(first_opens > 0, "the probe must see recording 0's segment");

    let before = verify_segment_opens();
    assert_eq!(run(&args, command, &mut io::sink(), false)?, 0);
    assert!(
        verify_segment_opens() - before > first_opens,
        "the probe must see the later segments when output succeeds"
    );

    let before = verify_segment_opens();
    assert_eq!(run(&args, command, &mut Closed, false)?, 0);
    assert_eq!(
        verify_segment_opens() - before,
        first_opens,
        "opened a later segment after output failed"
    );
    Ok(())
}

#[test]
fn a_broken_catalogue_entry_makes_the_tab_say_partial_data() -> TestResult {
    use ergo_aeron_tools::{Monitor, Tab};

    // Two good entries, then one whose length no descriptor has: the rows
    // admitted so far stay, and the screen says the table is a prefix.
    let dir = hostile(
        "broken-entry",
        &catalogue(&[
            entry(0, "aeron:ipc", None, None),
            entry(1, "aeron:ipc", None, None),
            entry(2, "aeron:ipc", Some(5), None),
        ]),
    )?;
    std::fs::copy(
        manifest("tests/archive/fixture/archive-mark.dat"),
        dir.join("archive-mark.dat"),
    )?;
    let (table, status, _) = dir_tab(&dir, None, 1);
    assert_eq!(table.rows.len(), 2);
    assert!(status.contains("partial data: catalogue"), "{status}");
    assert!(!status.contains("disk: cannot read"), "{status}");
    let mut monitor = Monitor::new(common::BUILT).with_archive_tabs(&[Tab::ArchiveDir]);
    assert!(monitor.select_named("archive-dir"));
    monitor.take_archive_with_notes(first_update(&dir)?);
    assert!(
        monitor
            .screen()
            .partial
            .iter()
            .any(|note| note.contains("catalogue")),
        "{:?}",
        monitor.screen().partial
    );
    // The one-shot reads still refuse such a catalogue, with its reason.
    refused(
        &run(&dir, &["disk", "--between", "0"])?,
        "descriptor length 5",
    );
    Ok(())
}

mod props {
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        /// Any bytes as a catalogue and mark file: no panic, and the walk
        /// ends within the file.
        #[test]
        fn any_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..8192), seed in any::<u64>()) {
            let dir = super::scratch(&format!("prop-{seed}"));
            std::fs::create_dir_all(&dir).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let mut catalogue = bytes.clone();
            if catalogue.len() >= 32 {
                catalogue[0..4].copy_from_slice(&((3_i32 << 16) | (1 << 8)).to_le_bytes());
            }
            std::fs::write(dir.join("archive.catalog"), &catalogue).map_err(|e| TestCaseError::fail(e.to_string()))?;
            std::fs::write(dir.join("archive-mark.dat"), &bytes).map_err(|e| TestCaseError::fail(e.to_string()))?;
            if let Ok(c) = ergo_aeron_tools::archive_dir::Catalog::open(&dir) {
                let n = c.entries().take(10_000).count();
                prop_assert!(n <= bytes.len() / 32 + 1);
            }
            if let Ok(m) = ergo_aeron_tools::archive_dir::Mark::open(&dir) {
                let _ = m.errors();
            }
        }
    }

    /// A catalogue of well-formed entries (a valid header, alignment and
    /// lengths), as bytes.
    fn catalogue(align: u64, entries: &[(Vec<u8>, Vec<Vec<u8>>)]) -> Vec<u8> {
        let first = if align == 0 { 1024 } else { 32 };
        let step = if align == 0 { 1024 } else { align };
        let mut b = vec![0_u8; first];
        b[0..4].copy_from_slice(&((3_i32 << 16) | (1 << 8)).to_le_bytes());
        b[4..8].copy_from_slice(&32_i32.to_le_bytes());
        b[16..20].copy_from_slice(&i32::try_from(align).unwrap_or(0).to_le_bytes());
        for (block, channels) in entries {
            let mut body = block.clone();
            for c in channels {
                body.extend_from_slice(&u32::try_from(c.len()).unwrap_or(0).to_le_bytes());
                body.extend_from_slice(c);
            }
            let start = b.len();
            b.extend_from_slice(&i32::try_from(body.len()).unwrap_or(0).to_le_bytes());
            b.extend_from_slice(&1_i32.to_le_bytes());
            b.resize(start + 32, 0);
            b.extend_from_slice(&body);
            let used = u64::try_from(b.len() - start).unwrap_or(0);
            b.resize(
                start + usize::try_from(used.div_ceil(step) * step).unwrap_or(0),
                0,
            );
        }
        b.resize(b.len() + 64, 0);
        b
    }

    /// A mark file with a well-formed header (framed, version 2) and error log.
    fn mark(errors: &[(i32, i64, i64, Vec<u8>)]) -> Vec<u8> {
        let mut log = Vec::new();
        for (count, last, first, text) in errors {
            let at = log.len();
            log.extend_from_slice(&i32::try_from(24 + text.len()).unwrap_or(0).to_le_bytes());
            log.extend_from_slice(&count.to_le_bytes());
            log.extend_from_slice(&last.to_le_bytes());
            log.extend_from_slice(&first.to_le_bytes());
            log.extend_from_slice(text);
            log.resize(at + (24 + text.len()).div_ceil(8) * 8, 0);
        }
        let mut b = vec![0_u8; 1024];
        b[0..2].copy_from_slice(&128_u16.to_le_bytes());
        b[2..4].copy_from_slice(&200_u16.to_le_bytes());
        b[4..6].copy_from_slice(&100_u16.to_le_bytes());
        b[6..8].copy_from_slice(&2_u16.to_le_bytes());
        b[8 + 44..8 + 48].copy_from_slice(&1024_i32.to_le_bytes());
        b[8 + 48..8 + 52].copy_from_slice(&i32::try_from(log.len()).unwrap_or(0).to_le_bytes());
        b.extend_from_slice(&log);
        b
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        /// Well-formed headers and entries, then a few corrupted bytes: the
        /// walks past the header checks never panic, and with no corruption
        /// they find everything that was written.
        #[test]
        fn corrupted_well_formed_files_never_panic(
            align in prop::sample::select(vec![0_u64, 8, 64, 1024]),
            entries in proptest::collection::vec(
                (
                    proptest::collection::vec(any::<u8>(), 80),
                    proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..24), 3),
                ),
                0..6,
            ),
            errors in proptest::collection::vec(
                (any::<i32>(), any::<i64>(), any::<i64>(), proptest::collection::vec(any::<u8>(), 0..40)),
                0..6,
            ),
            flips in proptest::collection::vec((any::<u16>(), any::<u8>()), 0..8),
            seed in any::<u64>(),
        ) {
            let dir = super::scratch(&format!("prop-wf-{seed}"));
            std::fs::create_dir_all(&dir).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let (mut cat, mut mk) = (catalogue(align, &entries), mark(&errors));
            for (at, v) in &flips {
                for file in [&mut cat, &mut mk] {
                    let i = usize::from(*at) % file.len();
                    file[i] ^= v;
                }
            }
            std::fs::write(dir.join("archive.catalog"), &cat).map_err(|e| TestCaseError::fail(e.to_string()))?;
            std::fs::write(dir.join("archive-mark.dat"), &mk).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let opened = ergo_aeron_tools::archive_dir::Catalog::open(&dir);
            let marked = ergo_aeron_tools::archive_dir::Mark::open(&dir);
            if flips.is_empty() {
                prop_assert!(opened.is_ok() && marked.is_ok(), "{opened:?} {marked:?}");
            }
            if let Ok(c) = opened {
                let mut n = 0;
                for d in c.entries().take(1000).flatten() {
                    n += 1;
                    let _ = ergo_aeron_tools::archive_dir::Frames::new(&dir, &d, 16)
                        .map(|f| f.take(4).count());
                }
                let _ = ergo_aeron_tools::archive_dir::verify(&dir, &c, ergo_aeron_tools::archive_dir::VerifyOptions::default());
                if flips.is_empty() {
                    prop_assert_eq!(n, entries.len());
                }
            }
            if let Ok(m) = marked {
                let found = m.errors();
                if flips.is_empty() {
                    prop_assert_eq!(found.map(|(e, _)| e.len()).ok(), Some(errors.len()));
                }
            }
        }
    }
}
