use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{FileExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::process::Kubectl;
use super::{Options, Target, validate_path};
use crate::cnc::Cnc;

const MIB: u64 = 1 << 20;
const HEAD: u64 = 4096;
const WINDOW: u64 = 8192;
const SCAN_LIMIT: u64 = 2 * MIB;
const ARCHIVE_FILE: u64 = 16 * MIB;
const DISK_BUDGET: u64 = 64 * MIB;
const MAX_LOGICAL: u64 = 4 << 30;
const CNC: &str = "cnc.dat";
const LOSS: &str = "loss-report.dat";

// Scripts are fixed. Paths and lengths are positional arguments, never
// interpolated into a script. No TTY, stdin, remote temp file or redirection to
// a driver file. A probe of /dev/null also checks the dd flags (BusyBox varies).
const PROBE: &str = r#"
set -eu
only=$1; shift
for tool in sh head tail dd stat tar tr; do
    if command -v "$tool" >/dev/null 2>&1; then printf '%s ' "$tool"; fi
done
printf '\n'
runtime=
if [ "$only" = no ]; then
    if command -v head >/dev/null 2>&1 && command -v tr >/dev/null 2>&1; then
        runtime=$(head -c 16384 /proc/1/cmdline 2>/dev/null | tr '\000' '\n' |
            while IFS= read -r arg; do
                case "$arg" in (-Daeron.dir=/*) printf '%s' "${arg#*=}"; break ;; esac
            done)
    fi
    user=${USER:-${LOGNAME:-}}
    if [ -z "$user" ] && command -v id >/dev/null 2>&1; then user=$(id -un 2>/dev/null || :); fi
    set -- "${AERON_DIR:-}" "$runtime" "/dev/shm/aeron-$user" "/tmp/aeron-$user" "$@"
fi
for dir do
    case "$dir" in /*) ;; *) continue ;; esac
    cnc="$dir/cnc.dat"
    if [ -e "$cnc" ] && { [ ! -f "$cnc" ] || [ -L "$cnc" ] || [ ! -r "$cnc" ]; }; then
        printf '%s\n' "$cnc: expected a readable regular file (check permissions)" >&2
        exit 1
    fi
    if [ -f "$cnc" ]; then
        printf '%s\n' "$dir"
        stat -c %s "$cnc" 2>/dev/null || printf '0\n'
        loss="$dir/loss-report.dat"
        if [ -f "$loss" ] && [ ! -L "$loss" ] && [ -r "$loss" ]; then
            stat -c %s "$loss" 2>/dev/null || printf '0\n'
        else
            printf '0\n'
        fi
        if dd if=/dev/null iflag=nonblock,skip_bytes,count_bytes bs=65536 skip=0 count=1 >/dev/null 2>&1 ||
           { command -v dd >/dev/null 2>&1 && tail -c +1 /dev/null >/dev/null 2>&1 &&
             head -c 1 /dev/null >/dev/null 2>&1; }; then
            printf 'ranges\n'
        fi
        exit 0
    fi
done
"#;

const RANGES: &str = r#"
set -eu
reader=tail
if dd if=/dev/null iflag=nonblock,skip_bytes,count_bytes bs=65536 skip=0 count=1 >/dev/null 2>&1; then
    reader=dd
fi
while [ "$#" -gt 0 ]; do
    file=$1 offset=$2 size=$3; shift 3
    if [ ! -f "$file" ] || [ -L "$file" ] || [ ! -r "$file" ]; then
        printf '%s\n' "$file: no longer a readable regular file" >&2; exit 1
    fi
    if [ "$reader" = dd ]; then
        dd if="$file" iflag=nonblock,skip_bytes,count_bytes bs=65536 skip="$offset" count="$size" 2>/dev/null
    elif [ "$offset" = 0 ]; then
        head -c "$size" "$file"
    else
        skip=$((offset / 4096)) rem=$((offset % 4096))
        blocks=$(((rem + size + 4095) / 4096))
        dd if="$file" bs=4096 skip="$skip" count="$blocks" 2>/dev/null |
            tail -c "+$((rem + 1))" | head -c "$size"
    fi
done
"#;

fn shell(name: &str, script: &str) -> Vec<String> {
    ["sh", "-c", script, name]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

pub(super) enum Discovery {
    Ranges(Ranged),
    Tar(String),
}

pub(super) struct Ranged {
    pub dir: String,
    cnc_size: u64,
    loss_size: u64,
}

pub(super) fn probe(
    kubectl: &impl Kubectl,
    target: &Target,
    paths: &[String],
    explicit: bool,
) -> Result<Discovery, String> {
    let mut command = shell("probe", PROBE);
    command.push(if explicit { "yes" } else { "no" }.into());
    command.extend_from_slice(paths);
    let result = target.exec(kubectl, command, 4096, false)?;
    let text = std::str::from_utf8(&result).map_err(|e| e.to_string())?;
    let mut lines = text.lines();
    let tools = lines.next().ok_or("shell probe returned no tools")?;
    let dir = lines.next().ok_or_else(|| format!("no cnc.dat at the candidate paths or in AERON_DIR, the PID 1 command line or the user's Aeron directories (tools: {tools})"))?;
    validate_path(dir)?;
    let (cnc_size, loss_size) = (size_line(lines.next())?, size_line(lines.next())?);
    if cnc_size > MAX_LOGICAL {
        return Err(format!(
            "cnc.dat exceeds the {MAX_LOGICAL} byte logical size limit"
        ));
    }
    if lines.next() == Some("ranges") && cnc_size > 0 {
        return Ok(Discovery::Ranges(Ranged {
            dir: dir.into(),
            cnc_size,
            loss_size,
        }));
    }
    if tools.split_whitespace().any(|tool| tool == "tar") {
        return Ok(Discovery::Tar(dir.into()));
    }
    Err(format!(
        "found cnc.dat at {dir}, but the ranged reader or stat failed, and tar is missing (tools: {tools})"
    ))
}

fn size_line(value: Option<&str>) -> Result<u64, String> {
    value
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "invalid remote file size".into())
}

fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

#[derive(Clone, Copy)]
struct Range<'a> {
    path: &'a str,
    at: u64,
    len: u64,
}

impl<'a> Range<'a> {
    const fn new(path: &'a str, at: u64, len: u64) -> Self {
        Self { path, at, len }
    }
}

fn read_ranges(
    kubectl: &impl Kubectl,
    target: &Target,
    ranges: &[Range<'_>],
) -> Result<Vec<u8>, String> {
    let mut command = shell("ranges", RANGES);
    let mut size = 0_u64;
    for range in ranges {
        if range.len != 0 {
            target.source_allowed(range.path)?;
            command.extend([
                range.path.to_owned(),
                range.at.to_string(),
                range.len.to_string(),
            ]);
            size += range.len;
        }
    }
    if size > DISK_BUDGET {
        return Err("combined ranges exceed the transfer limit".into());
    }
    if size == 0 {
        return Ok(Vec::new());
    }
    let limit = to_usize(size)?;
    let bytes = target.exec(kubectl, command, limit, false)?;
    if bytes.len() != limit {
        return Err(format!(
            "short range read: expected {limit} bytes, got {}; the driver file may have changed",
            bytes.len()
        ));
    }
    Ok(bytes)
}

fn to_usize(n: u64) -> Result<usize, String> {
    usize::try_from(n).map_err(|e| e.to_string())
}

fn space(path: &Path, needed: u64) -> Result<(), String> {
    let fs =
        rustix::fs::statvfs(path).map_err(|e| format!("cannot check snapshot disk space: {e}"))?;
    let free = fs.f_bavail.saturating_mul(fs.f_frsize);
    if free < needed {
        return Err(format!(
            "not enough space for snapshot: need {needed} bytes, have {free}"
        ));
    }
    Ok(())
}

fn file(path: &Path, len: u64) -> Result<File, String> {
    let handle = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    handle
        .set_len(len)
        .map_err(|e| format!("cannot size {}: {e}", path.display()))?;
    Ok(handle)
}

fn put(file: &File, offset: u64, bytes: &[u8]) -> Result<(), String> {
    file.write_all_at(bytes, offset)
        .map_err(|e| format!("cannot write snapshot: {e}"))
}

impl Ranged {
    pub(super) fn copy(
        &self,
        kubectl: &impl Kubectl,
        target: &Target,
        options: &Options,
        dest: &Path,
        archive_hints: &[String],
        notes: &mut Vec<String>,
    ) -> Result<Option<PathBuf>, String> {
        space(dest, DISK_BUDGET)?;
        self.statistics(kubectl, target, dest, notes)?;
        if let Some(stream) = options.log_stream {
            copy_log(
                kubectl,
                target,
                dest,
                &self.dir,
                stream,
                options.log_session,
            )?;
        }
        if options.archive {
            return copy_archive(kubectl, target, dest, options, archive_hints).map(Some);
        }
        Ok(None)
    }

    fn statistics(
        &self,
        kubectl: &impl Kubectl,
        target: &Target,
        dest: &Path,
        notes: &mut Vec<String>,
    ) -> Result<(), String> {
        let remote = join(&self.dir, CNC);
        let loss_path = join(&self.dir, LOSS);
        let header = read_ranges(
            kubectl,
            target,
            &[Range::new(&remote, 0, HEAD.min(self.cnc_size))],
        )?;
        if header.len() < 48 {
            return Err("short cnc.dat header".into());
        }
        let cnc_file = file(&dest.join(CNC), self.cnc_size)?;
        // The 4 KiB probe overlaps the command ring. Keep only CnC fields,
        // along with the heartbeat and data ranges written below.
        put(&cnc_file, 0, &header[..48])?;
        let cnc = Cnc::open(dest)?;
        let [_, metadata, values, errors] = cnc.lengths();
        let [meta_at, heartbeat_at] = [cnc.metadata_at(), cnc.heartbeat_offset()?];
        let values_at = meta_at + metadata;
        let mut windows = [
            Window::new(Kind::Counters, &remote, meta_at, metadata),
            Window::new(Kind::Errors, &remote, values_at + values, errors),
            Window::new(Kind::Loss, &loss_path, 0, self.loss_size),
        ];
        let heartbeat = Range::new(&remote, heartbeat_at, 8);
        let mut next = Some(heartbeat);
        loop {
            let ranges: Vec<_> = next
                .into_iter()
                .chain(windows.iter().filter_map(Window::next))
                .collect();
            if ranges.is_empty() {
                break;
            }
            let bytes = read_ranges(kubectl, target, &ranges)?;
            let mut rest = bytes.as_slice();
            if next.take().is_some() {
                let (pulse, tail) = rest.split_at(8);
                put(&cnc_file, heartbeat_at, pulse)?;
                rest = tail;
            }
            for window in &mut windows {
                if let Some(range) = window.next() {
                    let (data, tail) = rest.split_at(to_usize(range.len)?);
                    window.extend(data)?;
                    rest = tail;
                }
            }
        }
        let [metadata, errors, loss] = windows;
        let need_values = metadata.scan.live * crate::cnc::VALUE;
        if need_values > values {
            return Err("a counter has its value beyond the values buffer".into());
        }
        let end = read_ranges(
            kubectl,
            target,
            &[
                Range::new(&remote, values_at, need_values),
                Range::new(&remote, 0, 48),
            ],
        )?;
        let (counter_values, identity) = end.split_at(to_usize(need_values)?);
        if identity != &header[..48] {
            return Err("cnc.dat changed during the snapshot; try again".into());
        }
        put(&cnc_file, values_at, counter_values)?;
        metadata.write(&cnc_file, notes)?;
        errors.write(&cnc_file, notes)?;
        if self.loss_size > 0 {
            let loss_file = file(&dest.join(LOSS), loss.scan.used as u64)?;
            loss.write(&loss_file, notes)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Counters,
    Errors,
    Loss,
}

struct Window<'a> {
    kind: Kind,
    range: Range<'a>,
    data: Vec<u8>,
    scan: Scan,
}

impl<'a> Window<'a> {
    const fn new(kind: Kind, path: &'a str, at: u64, len: u64) -> Self {
        Self {
            kind,
            range: Range::new(path, at, len),
            data: Vec::new(),
            scan: Scan {
                live: 0,
                used: 0,
                done: false,
            },
        }
    }

    /// The most of this file region a capture copies. Counters get every slot
    /// a read scans: a shorter copy would end in empty slots and read as
    /// complete.
    const fn limit(&self) -> u64 {
        match self.kind {
            Kind::Counters => crate::cnc::COUNTER_SCAN_SLOTS * crate::cnc::RECORD_BYTES as u64,
            Kind::Errors | Kind::Loss => SCAN_LIMIT,
        }
    }

    fn next(&self) -> Option<Range<'a>> {
        let got = self.data.len() as u64;
        let remaining = self.range.len.min(self.limit()).saturating_sub(got);
        (!self.scan.done && remaining > 0).then(|| {
            Range::new(
                self.range.path,
                self.range.at + got,
                remaining.min(got.max(WINDOW)),
            )
        })
    }

    fn extend(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.data.extend_from_slice(bytes);
        self.scan = match self.kind {
            Kind::Counters => scan_counters(&self.data),
            Kind::Errors | Kind::Loss => scan_records(self.kind, &self.data, self.range.len)?,
        };
        Ok(())
    }

    fn write(&self, file: &File, notes: &mut Vec<String>) -> Result<(), String> {
        if !self.scan.done && self.range.len > self.limit() {
            notes.push(format!(
                "{:?}: stopped scanning after {} bytes; remaining records are omitted",
                self.kind,
                self.limit()
            ));
        }
        put(file, self.range.at, &self.data[..self.scan.used])
    }
}

#[derive(Default)]
struct Scan {
    live: u64,
    used: usize,
    done: bool,
}

fn scan_counters(bytes: &[u8]) -> Scan {
    let mut scan = Scan::default();
    for record in bytes.as_chunks::<{ crate::cnc::RECORD_BYTES }>().0 {
        match le_i32(record, 0) {
            Some(0) => {
                scan.done = true;
                break;
            }
            Some(1) => scan.live = (scan.used / crate::cnc::RECORD_BYTES + 1) as u64,
            _ => (),
        }
        scan.used += crate::cnc::RECORD_BYTES;
    }
    scan
}

fn le_i32(data: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn scan_records(kind: Kind, bytes: &[u8], len: u64) -> Result<Scan, String> {
    let mut scan = Scan::default();
    let size = bytes.len();
    let mut at = 0;
    let (header, align) = match kind {
        Kind::Loss => (44, 64),
        _ => (24, 8),
    };
    while at + header <= size {
        let data = &bytes[at..];
        let raw_end = match kind {
            Kind::Loss => loss_end(data)?,
            _ => le_i32(data, 0)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("negative error entry length")
                .map(Some)?,
        };
        let Some(length) = raw_end else { break };
        if length == 0 {
            scan.done = true;
            break;
        }
        if length < header || (at as u64).saturating_add(length as u64) > len {
            return Err(format!("{kind:?} entry at {at} exceeds the file region"));
        }
        if at + length > size {
            break;
        }
        scan.used = at + length;
        at += length.next_multiple_of(align);
    }
    Ok(scan)
}

fn loss_end(data: &[u8]) -> Result<Option<usize>, String> {
    let head: [u8; 8] = data[..8]
        .try_into()
        .map_err(|_| "short loss report entry")?;
    if i64::from_le_bytes(head) <= 0 {
        return Ok(Some(0));
    }
    let length = |at| {
        le_i32(data, at)
            .map(usize::try_from)
            .transpose()
            .map_err(|_| "negative loss report string length".to_owned())
    };
    let Some(channel) = length(40)? else {
        return Ok(None);
    };
    let source_at = (44 + channel).next_multiple_of(4);
    Ok(length(source_at)?.map(|source| source_at + 4 + source))
}

const STAT: &str = r#"
set -eu
for file do
    if [ -f "$file" ] && [ ! -L "$file" ] && [ -r "$file" ]; then
        stat -c %s "$file"
    else
        printf 'missing\n'
    fi
done
"#;

fn file_sizes(
    kubectl: &impl Kubectl,
    target: &Target,
    paths: &[String],
) -> Result<Vec<Option<u64>>, String> {
    for path in paths {
        target.source_allowed(path)?;
    }
    let mut command = shell("sizes", STAT);
    command.extend_from_slice(paths);
    let bytes = target.exec(kubectl, command, 4096, false)?;
    let lines: Vec<_> = std::str::from_utf8(&bytes)
        .map_err(|e| e.to_string())?
        .lines()
        .collect();
    if lines.len() != paths.len() {
        return Err("file size probe did not return one result per file".into());
    }
    lines
        .into_iter()
        .map(|line| {
            if line == "missing" {
                Ok(None)
            } else {
                size_line(Some(line)).map(Some)
            }
        })
        .collect()
}

fn copy_log(
    kubectl: &impl Kubectl,
    target: &Target,
    dest: &Path,
    remote_dir: &str,
    stream: i32,
    session: Option<i32>,
) -> Result<(), String> {
    use crate::log::Log;
    let snapshot = crate::read(dest, crate::now_ms()).map_err(|e| e.to_string())?;
    let (relative, position, registration) =
        crate::tap::snapshot_log(&snapshot, stream, session, None).map_err(|e| e.to_string())?;
    let remote = join(
        remote_dir,
        relative.to_str().ok_or("invalid log buffer path")?,
    );
    let sizes = file_sizes(kubectl, target, std::slice::from_ref(&remote))?;
    let len = sizes
        .first()
        .copied()
        .flatten()
        .filter(|n| (HEAD..=MAX_LOGICAL).contains(n))
        .ok_or("requested logbuffer is absent or exceeds the logical size limit")?;
    let footer_at = len - HEAD;
    let footer = read_ranges(kubectl, target, &[Range::new(&remote, footer_at, HEAD)])?;
    let local = dest.join(relative);
    fs::create_dir_all(local.parent().ok_or("invalid local log directory")?)
        .map_err(|e| e.to_string())?;
    let out = file(&local, len)?;
    put(&out, footer_at, &footer)?;
    let log = Log::open(&local).map_err(|e| e.to_string())?;
    let meta = log.metadata();
    if meta.correlation_id != registration {
        return Err("logbuffer does not match the counter's registration".into());
    }
    let mut ranges = log_tail(&remote, meta, position)?;
    ranges.push(Range::new(&remote, footer_at, HEAD));
    let data = read_ranges(kubectl, target, &ranges)?;
    let mut rest = data.as_slice();
    for range in &ranges[..ranges.len() - 1] {
        let (bytes, tail) = rest.split_at(to_usize(range.len)?);
        put(&out, range.at, bytes)?;
        rest = tail;
    }
    // The tail positions can move. Their term ids and the identity/layout
    // fields must still describe the same log.
    if [4..8, 12..16, 20..24, 256..288]
        .into_iter()
        .any(|r| footer[r.clone()] != rest[r])
    {
        return Err("logbuffer rolled over or was replaced during the snapshot; try again".into());
    }
    Ok(())
}

fn log_tail<'a>(
    path: &'a str,
    meta: &crate::log::Metadata,
    end: i64,
) -> Result<Vec<Range<'a>>, String> {
    if end < 0 || end % 32 != 0 {
        return Err("counter position is not a valid Aeron frame boundary".into());
    }
    let term = meta.term_length;
    // The oldest bytes may have been overwritten on short terms.
    let oldest = (end / term - 2).max(0) * term;
    let mut from = end.saturating_sub(crate::tap::SNAPSHOT_TAIL).max(oldest);
    let mut ranges = Vec::new();
    while from < end {
        let count = from / term;
        let partition = count % 3;
        let index = usize::try_from(partition).map_err(|e| e.to_string())?;
        let tail = &meta.tails[index];
        #[allow(clippy::cast_possible_truncation)] // Aeron term ids wrap
        let expect = meta.initial_term_id.wrapping_add(count as i32);
        let offset = from % term;
        let len = (end - from).min(term - offset);
        if tail.term_id == expect && tail.term_offset.min(term) >= offset + len {
            let at = u64::try_from(partition * term + offset).map_err(|e| e.to_string())?;
            ranges.push(Range::new(
                path,
                at,
                u64::try_from(len).map_err(|e| e.to_string())?,
            ));
        }
        from += len;
    }
    if end != 0 && ranges.is_empty() {
        return Err("the logbuffer no longer holds the counter position; try again".into());
    }
    Ok(ranges)
}

const ARCHIVE_PROBE: &str = r#"
set -eu
only=$1; shift
if [ "$only" = no ]; then
    set -- "${AERON_ARCHIVE_DIR:-}" "$@"
fi
for dir do
    case "$dir" in /*) ;; *) continue ;; esac
    if [ -f "$dir/archive.catalog" ] && [ ! -L "$dir/archive.catalog" ] && [ -r "$dir/archive.catalog" ]; then
        printf '%s\n' "$dir"
        exit 0
    fi
done
exit 1
"#;

fn copy_archive(
    kubectl: &impl Kubectl,
    target: &Target,
    dest: &Path,
    options: &Options,
    hints: &[String],
) -> Result<PathBuf, String> {
    use crate::archive_dir::{CATALOG_FILE, MARK_FILE};
    let mut command = shell("archive", ARCHIVE_PROBE);
    command.push(
        if options.remote_archive_dir.is_some() || target.restricted_mounts.is_some() {
            "yes"
        } else {
            "no"
        }
        .into(),
    );
    let operands = command.len();
    command.extend(
        hints
            .iter()
            .filter(|dir| target.source_allowed(&join(dir, CATALOG_FILE)).is_ok())
            .cloned(),
    );
    if command.len() == operands && target.restricted_mounts.is_some() {
        return Err("no permitted archive directory was found".into());
    }
    let bytes = target.exec(kubectl, command, 2048, false)
        .map_err(|e| format!("cannot find archive.catalog (tried AERON_ARCHIVE_DIR and {}); use --remote-archive-dir: {e}", hints.join(", ")))?;
    let remote = std::str::from_utf8(&bytes)
        .map_err(|e| e.to_string())?
        .trim_end_matches('\n');
    validate_path(remote)?;
    let names: Vec<_> = [CATALOG_FILE, MARK_FILE]
        .into_iter()
        .chain(options.recording_segment.as_deref())
        .collect();
    let paths: Vec<_> = names.iter().map(|name| join(remote, name)).collect();
    let sizes = file_sizes(kubectl, target, &paths)?;
    let mut ranges = Vec::new();
    let mut files = Vec::new();
    for ((name, path), size) in names.into_iter().zip(&paths).zip(sizes) {
        let Some(len) = size else {
            if name == MARK_FILE {
                continue;
            }
            return Err(format!("archive file {name} is missing or unreadable"));
        };
        if len > ARCHIVE_FILE {
            return Err(format!(
                "archive file {name} exceeds the {ARCHIVE_FILE} byte limit"
            ));
        }
        files.push((name, len));
        ranges.push(Range::new(path, 0, len));
    }
    let data = read_ranges(kubectl, target, &ranges)?;
    let mut rest = data.as_slice();
    let local = dest.join("archive");
    fs::create_dir(&local).map_err(|e| e.to_string())?;
    for (name, len) in files {
        let (bytes, tail) = rest.split_at(to_usize(len)?);
        put(&file(&local.join(name), len)?, 0, bytes)?;
        rest = tail;
    }
    Ok(local)
}

const TAR_BLOCK: usize = 512;
const TAR_SAMPLE: usize = (1 << 20) + TAR_BLOCK;
const TAR_CONSENT: u64 = 8 * MIB;

pub(super) struct Tar {
    pub dir: String,
    cnc: Sample,
}

struct Sample {
    size: u64,
    prefix: Vec<u8>,
    bytes_per_second: f64,
}

fn tar_command(dir: &str, name: &str) -> Vec<String> {
    ["tar", "-cf", "-", "--no-recursion", "-C", dir, name]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn tar_sample(
    kubectl: &impl Kubectl,
    target: &Target,
    dir: &str,
    name: &str,
) -> Result<Option<Sample>, String> {
    target.source_allowed(&join(dir, name))?;
    let start = Instant::now();
    let bytes = match target.exec(kubectl, tar_command(dir, name), TAR_SAMPLE, true) {
        Ok(bytes) => bytes,
        Err(why) if why.contains("No such file or directory") => return Ok(None),
        Err(why) => return Err(why),
    };
    let size = tar_size(&bytes, name)?;
    let sampled = bytes.len().saturating_sub(TAR_BLOCK).min(to_usize(size)?);
    let bytes_per_second = f64::from(u32::try_from(sampled).map_err(|e| e.to_string())?)
        / start.elapsed().as_secs_f64().max(0.001);
    Ok(Some(Sample {
        size,
        prefix: bytes[TAR_BLOCK..TAR_BLOCK + sampled.min(48)].to_vec(),
        bytes_per_second,
    }))
}

fn tar_size(bytes: &[u8], name: &str) -> Result<u64, String> {
    let h = bytes.get(..TAR_BLOCK).ok_or("short tar header")?;
    let nul = h[..100].iter().position(|c| *c == 0).unwrap_or(100);
    if &h[..nul] != name.as_bytes() || !matches!(h[156], b'0' | 0) {
        return Err(format!("tar must return a regular file named {name}"));
    }
    let octal = |field: &[u8]| -> Result<u64, String> {
        let field = std::str::from_utf8(field)
            .map_err(|e| e.to_string())?
            .trim_matches(['\0', ' ']);
        u64::from_str_radix(field, 8).map_err(|e| format!("invalid tar header: {e}"))
    };
    let expected = octal(&h[148..156])?;
    let actual: u64 = h[..148]
        .iter()
        .chain(&h[156..])
        .map(|b| u64::from(*b))
        .sum::<u64>()
        + 8 * 32;
    if actual != expected {
        return Err("invalid tar header checksum".into());
    }
    let size = octal(&h[124..136])?;
    if size > DISK_BUDGET {
        return Err(format!("{name} exceeds the {DISK_BUDGET} byte tar limit"));
    }
    Ok(size)
}

impl Sample {
    fn describe(&self, name: &str, notice: &mut dyn FnMut(&str)) -> Result<(), String> {
        let bytes = f64::from(u32::try_from(self.size).map_err(|e| e.to_string())?);
        let estimated = bytes / self.bytes_per_second.max(1.0);
        let mib = if self.size.is_multiple_of(MIB) {
            (self.size / MIB).to_string()
        } else {
            format!("{:.2}", bytes / f64::from(1_u32 << 20))
        };
        notice(&format!(
            "Whole-file tar fallback for {name}: {mib} MiB ({} bytes), estimated {estimated:.1} s at the sampled rate.",
            self.size
        ));
        Ok(())
    }

    fn write(
        &self,
        kubectl: &impl Kubectl,
        target: &Target,
        dir: &str,
        dest: &Path,
        name: &str,
    ) -> Result<(), String> {
        target.source_allowed(&join(dir, name))?;
        // tar may pad the final block to its record size.
        let bytes = target.exec(
            kubectl,
            tar_command(dir, name),
            to_usize(self.size)? + (32 << 10),
            false,
        )?;
        if tar_size(&bytes, name)? != self.size || !bytes[TAR_BLOCK..].starts_with(&self.prefix) {
            return Err(format!(
                "{name} changed between the tar sample and transfer"
            ));
        }
        let data = bytes
            .get(TAR_BLOCK..TAR_BLOCK + to_usize(self.size)?)
            .ok_or("short tar transfer")?;
        put(&file(&dest.join(name), self.size)?, 0, data)
    }
}

impl Tar {
    pub(super) fn probe(
        kubectl: &impl Kubectl,
        target: &Target,
        dir: String,
    ) -> Result<Option<Self>, String> {
        Ok(tar_sample(kubectl, target, &dir, CNC)?.map(|cnc| Self { dir, cnc }))
    }

    pub(super) fn copy(
        self,
        kubectl: &impl Kubectl,
        target: &Target,
        yes: bool,
        dest: &Path,
        notice: &mut dyn FnMut(&str),
    ) -> Result<bool, String> {
        self.cnc.describe(CNC, notice)?;
        consent(self.cnc.size, yes)?;
        let loss = tar_sample(kubectl, target, &self.dir, LOSS)?;
        if let Some(loss) = &loss {
            loss.describe(LOSS, notice)?;
        }
        let total = self.cnc.size + loss.as_ref().map_or(0, |sample| sample.size);
        consent(total, yes)?;
        space(dest, total)?;
        self.cnc.write(kubectl, target, &self.dir, dest, CNC)?;
        if let Some(loss) = &loss {
            loss.write(kubectl, target, &self.dir, dest, LOSS)?;
        }
        Ok(loss.is_some())
    }
}

fn consent(total: u64, yes: bool) -> Result<(), String> {
    if total > DISK_BUDGET {
        return Err(format!(
            "combined files exceed the {DISK_BUDGET} byte tar limit"
        ));
    }
    if total > TAR_CONSENT && !yes {
        return Err("whole-file tar transfer above 8 MiB requires --yes".into());
    }
    Ok(())
}
