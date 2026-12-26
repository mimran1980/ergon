//! The driver's `CnC` file and loss report, read with `pread`, never mapped.
//!
//! Aeron's C reader maps the file. A mapping reads the file's pages as
//! memory, so a file that another process cuts short, replaces or truncates
//! while it is read kills the reader with SIGBUS, and no check made before the
//! read closes that window. Reading by offset instead makes every change an
//! error value: a short read says the file changed, and nothing is held open
//! or mapped after the read. The layouts are those of Aeron 1.54.4
//! (`aeron_cnc_file_descriptor.h`, `aeron_counters_manager.h`,
//! `aeron_distinct_error_log.h`, `aeron_loss_reporter.h`).

use std::fs::File;
use std::os::unix::fs::FileExt as _;
use std::path::Path;

use crate::archive_dir::semver;
use crate::budget::{self, Allowance};
use crate::snapshot::{ErrorEntry, LossEntry};
use crate::tap::{le_i32, le_i64, open_regular};

/// What Aeron's C reader says of a file that is not ready: this tool never
/// waits for one.
pub const NOT_READY: &str = "Timed out waiting for CnC file to become available after 0ms";

/// What is said of a directory with no `cnc.dat`, most often a wrong one.
const NO_DRIVER: &str = "it has no cnc.dat: no driver has run in this directory, or the driver deleted its files when it stopped";

/// Bytes before the first buffer.
const HEADER: u64 = 128;
/// The header fields read: version, five lengths, liveness timeout, start
/// time, pid.
const FIELDS: usize = 48;
/// This tool's `CnC` version, `0.2.0` (`AERON_CNC_VERSION`).
const BUILT_MAJOR: i32 = 0;
/// A counter metadata record, and the offsets in it.
pub const RECORD_BYTES: usize = 512;
const RECORD: u64 = RECORD_BYTES as u64;
const BLOCK_RECORDS: usize = 64;
/// The most counter slots one passive sample examines.
pub const COUNTER_SCAN_SLOTS: u64 = 8192;
const KEY_AT: usize = 16;
const KEY_LEN: usize = 112;
const LABEL_LENGTH_AT: usize = 128;
const LABEL_AT: usize = 132;
/// A counter value descriptor: the value, registration id and owner id.
const VALUE_BYTES: usize = 128;
pub const VALUE: u64 = VALUE_BYTES as u64;
/// The ring buffer trailer, and where its consumer heartbeat sits in it.
const RING_TRAILER: u64 = 768;
const HEARTBEAT_AT: u64 = 640;
/// A ring buffer's smallest capacity, a record header (`aeron_mpsc_rb_init`).
const RING_MIN_CAPACITY: u64 = 8;
/// An error log entry's header, and the alignment of its entries.
const ERROR_HEADER: u64 = 24;
const ERROR_ALIGN: u64 = 8;
/// A loss report entry's fixed part, and the alignment of its entries.
const LOSS_HEADER: u64 = 40;
const LOSS_ALIGN: u64 = 64;

/// One allocated counter as the file holds it.
pub struct Record {
    pub id: i32,
    pub type_id: i32,
    pub value: i64,
    pub registration_id: i64,
    pub owner_id: i64,
    pub key: Vec<u8>,
    pub label: Vec<u8>,
}

/// An open `cnc.dat`, read by offset.
pub struct Cnc {
    file: File,
    /// The `CnC` version the file says.
    pub version: i32,
    to_driver: u64,
    to_clients: u64,
    metadata: u64,
    values: u64,
    errors: u64,
    /// Client liveness timeout, ns.
    pub liveness_ns: i64,
    /// Driver start, ms since the epoch.
    pub start_ms: i64,
    /// Driver process id.
    pub pid: i64,
}

/// A read that came up short or failed: the file was cut or replaced.
fn changed(e: &std::io::Error) -> String {
    format!("the file changed while it was read: {e}")
}

impl Cnc {
    /// PID and start time already written by a native driver that has yet
    /// to publish the ready version. Used only to clean up our own failed
    /// startup. Other readers still require a published version.
    pub(crate) fn initializing_driver(dir: &Path) -> std::io::Result<(i64, i64)> {
        let file = open_regular(&dir.join("cnc.dat"))?;
        let mut header = [0_u8; FIELDS];
        file.read_exact_at(&mut header, 0)?;
        if le_i32(&header, 0) != 0 {
            return Err(std::io::Error::other("the CnC file already has a version"));
        }
        Ok((le_i64(&header, 40), le_i64(&header, 32)))
    }

    /// Open `dir`'s `cnc.dat` and read its header.
    ///
    /// # Errors
    ///
    /// The reason, in Aeron's words where it has them: no file, a file too
    /// short for its header or its buffers, a version this tool was not built
    /// for, a negative length, a nonpositive client liveness timeout, or a
    /// read that failed.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("cnc.dat");
        let file = match open_regular(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(NO_DRIVER.into()),
            Err(e) => {
                return Err(format!(
                    "CnC file could not be read: {}: {e}",
                    path.display()
                ));
            }
        };
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        if len <= HEADER {
            return Err(NOT_READY.into());
        }
        let mut head = [0_u8; FIELDS];
        file.read_exact_at(&mut head, 0).map_err(|e| changed(&e))?;
        let version = le_i32(&head, 0);
        if version == 0 {
            return Err(NOT_READY.into());
        }
        if (version >> 16) & 0xff != BUILT_MAJOR {
            return Err(format!(
                "CnC version not compatible: app={} file={}",
                semver(BUILT_MAJOR << 16 | 2 << 8),
                semver(version)
            ));
        }
        let length = |i: usize| {
            u64::try_from(le_i32(&head, 4 * i))
                .map_err(|_| "a buffer length is negative".to_owned())
        };
        let cnc = Self {
            to_driver: length(1)?,
            to_clients: length(2)?,
            metadata: length(3)?,
            values: length(4)?,
            errors: length(5)?,
            liveness_ns: le_i64(&head, 24),
            start_ms: le_i64(&head, 32),
            pid: le_i64(&head, 40),
            version,
            file,
        };
        let total =
            HEADER + cnc.to_driver + cnc.to_clients + cnc.metadata + cnc.values + cnc.errors;
        if total > len {
            return Err(NOT_READY.into());
        }
        if cnc.liveness_ns <= 0 {
            return Err("the client liveness timeout must be positive".into());
        }
        Ok(cnc)
    }

    /// Where a section begins: the buffers follow the header in order.
    pub(crate) const fn metadata_at(&self) -> u64 {
        HEADER + self.to_driver + self.to_clients
    }

    /// The to-driver buffer's length (its ring buffer's trailer included).
    pub const fn to_driver_length(&self) -> u64 {
        self.to_driver
    }

    /// The other buffer lengths: to-clients, counter metadata, counter
    /// values, error log.
    pub const fn lengths(&self) -> [u64; 4] {
        [self.to_clients, self.metadata, self.values, self.errors]
    }

    fn read(&self, at: u64, buf: &mut [u8]) -> Result<(), String> {
        self.file.read_exact_at(buf, at).map_err(|e| changed(&e))
    }

    /// The driver's heartbeat, ms since the epoch (negative after a clean
    /// close), from the to-driver ring buffer's trailer.
    ///
    /// # Errors
    ///
    /// The buffer is shorter than a ring buffer's trailer, or the read failed.
    pub fn heartbeat_ms(&self) -> Result<i64, String> {
        let mut b = [0_u8; 8];
        self.read(self.heartbeat_offset()?, &mut b)?;
        Ok(i64::from_le_bytes(b))
    }

    pub(crate) fn heartbeat_offset(&self) -> Result<u64, String> {
        let capacity = self
            .to_driver
            .checked_sub(RING_TRAILER)
            .ok_or_else(|| "cannot read the driver heartbeat".to_owned())?;
        Ok(HEADER + capacity + HEARTBEAT_AT)
    }

    /// Visit a bounded prefix of the counter table, returning a note when a
    /// limit is reached. An unused slot within the scan ends it without a note.
    pub(crate) fn counters(
        &self,
        allowance: &mut Allowance,
        mut visit: impl FnMut(Record),
    ) -> Result<Option<String>, String> {
        if !self.metadata.is_multiple_of(RECORD) {
            return Err("the counter metadata is not a whole number of records".into());
        }
        let capacity = self.metadata / RECORD;
        let limit = capacity.min(COUNTER_SCAN_SLOTS);
        let values_at = self.metadata_at() + self.metadata;
        let mut block = vec![0_u8; BLOCK_RECORDS * RECORD_BYTES];
        let mut values = [0_u8; BLOCK_RECORDS * VALUE_BYTES];
        let mut block_at = u64::MAX;
        let mut value_len = 0;
        let mut values_read = false;
        for n in 0..limit {
            let meta_at = self.metadata_at() + n * RECORD;
            if block_at == u64::MAX || n >= block_at + BLOCK_RECORDS as u64 {
                let records = (limit - n).min(BLOCK_RECORDS as u64);
                let len = usize::try_from(records * RECORD).map_err(|e| e.to_string())?;
                self.read(meta_at, &mut block[..len])?;
                block_at = n;
                let bytes = (records * VALUE).min(self.values.saturating_sub(n * VALUE));
                value_len = usize::try_from(bytes).map_err(|e| e.to_string())?;
                values_read = false;
            }
            let in_block = usize::try_from(n - block_at).map_err(|e| e.to_string())?;
            let from = in_block * RECORD_BYTES;
            let record = &block[from..from + RECORD_BYTES];
            let state = le_i32(record, 0);
            if state == 0 {
                return Ok(None);
            }
            if !allowance.take(budget::COUNTER) {
                return Ok(Some(budget::cut("counter metadata")));
            }
            if state != 1 {
                continue;
            }
            let id = i32::try_from(n).map_err(|e| e.to_string())?;
            let max = RECORD_BYTES - LABEL_AT;
            let length = le_i32(record, LABEL_LENGTH_AT);
            let label_len = usize::try_from(length)
                .ok()
                .filter(|n| *n <= max)
                .ok_or_else(|| {
                    format!("counter {id} has label length {length}, outside 0 to {max}")
                })?;
            let type_id = le_i32(record, 4);
            // Stream/client indexes can own copies of both key and label.
            let indexed = if type_id == 0 { 0 } else { budget::COUNTER };
            if !allowance.take(indexed + 12 * label_len) {
                return Ok(Some(budget::cut("counter metadata")));
            }
            let end = (n + 1) * VALUE;
            if end > self.values {
                return Err(format!(
                    "counter {id} has value slot {end} bytes in, beyond the {}-byte counter values buffer",
                    self.values
                ));
            }
            if !values_read {
                self.read(values_at + block_at * VALUE, &mut values[..value_len])?;
                values_read = true;
            }
            let at = in_block * VALUE_BYTES;
            let slot = &values[at..at + VALUE_BYTES];
            visit(Record {
                id,
                type_id,
                value: le_i64(slot, 0),
                registration_id: le_i64(slot, 8),
                owner_id: le_i64(slot, 16),
                key: record[KEY_AT..KEY_AT + KEY_LEN].to_vec(),
                label: record[LABEL_AT..LABEL_AT + label_len].to_vec(),
            });
        }
        Ok((capacity > limit).then(|| {
            format!(
                "{}: counter metadata reached the {COUNTER_SCAN_SLOTS}-slot scan limit (partial counters)",
                budget::PARTIAL
            )
        }))
    }

    /// Read and validate each error on this open file. Return the usable
    /// prefix with the reason when the walk ends early.
    pub(crate) fn errors(&self, allowance: &mut Allowance) -> (Vec<ErrorEntry>, Option<String>) {
        let start = self.metadata_at() + self.metadata + self.values;
        let mut out = Vec::new();
        let result = (|| -> Result<bool, String> {
            let mut offset = 0;
            while offset < self.errors {
                let mut head = [0_u8; 24];
                let available = self.errors - offset;
                if available < 4 {
                    return Err(format!("entry at {offset} has an incomplete length field"));
                }
                let prefix =
                    usize::try_from(available.min(ERROR_HEADER)).map_err(|e| e.to_string())?;
                self.read(start + offset, &mut head[..prefix])?;
                let length = le_i32(&head, 0);
                if length == 0 {
                    break;
                }
                let length = u64::try_from(length)
                    .ok()
                    .filter(|n| (ERROR_HEADER..=available).contains(n))
                    .ok_or_else(|| format!("entry at {offset} has length {length}"))?;
                let bytes = usize::try_from(length - ERROR_HEADER).map_err(|e| e.to_string())?;
                if !allowance.take(report_cost::<ErrorEntry>(bytes)) {
                    return Ok(true);
                }
                let mut text = vec![0_u8; bytes];
                self.read(start + offset + ERROR_HEADER, &mut text)?;
                out.push(ErrorEntry {
                    count: le_i32(&head, 4),
                    first_ms: le_i64(&head, 16),
                    last_ms: le_i64(&head, 8),
                    message: decode(text),
                });
                offset += length.next_multiple_of(ERROR_ALIGN);
            }
            Ok(false)
        })();
        (out, report_note("error log", result))
    }
}

/// Whether a to-driver buffer of `length` bytes is a ring buffer Aeron
/// accepts: its capacity (the length less the trailer) is a power of two, at
/// least a record header. When it is not, Aeron cannot read the heartbeat.
#[must_use]
pub fn ring_buffer_valid(length: i32) -> bool {
    u64::try_from(length)
        .ok()
        .and_then(|l| l.checked_sub(RING_TRAILER))
        .is_some_and(|c| c >= RING_MIN_CAPACITY && c.is_power_of_two())
}

/// When the driver in `dir` started, ms since the epoch, as its `cnc.dat` says
/// now; `None` when the file will not say (not there, too short, changed).
pub fn start_ms(dir: &Path) -> Option<i64> {
    let file = open_regular(&dir.join("cnc.dat")).ok()?;
    let mut b = [0_u8; 8];
    file.read_exact_at(&mut b, 32).ok()?;
    Some(i64::from_le_bytes(b))
}

/// Charge room for the growing entry vector, raw text, UTF-8 replacement
/// (up to triple the bytes, with growth), and a serialized row.
pub const fn report_cost<T>(bytes: usize) -> usize {
    (3 * size_of::<T>() + 64).saturating_add(bytes.saturating_mul(10))
}

pub fn decode(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn report_note(section: &str, result: Result<bool, String>) -> Option<String> {
    match result {
        Ok(false) => None,
        Ok(true) => Some(budget::cut(section)),
        Err(reason) => Some(format!(
            "{}: cannot read the {section}: {reason}",
            budget::PARTIAL
        )),
    }
}

/// Read and validate one prefix of the loss report on the same descriptor.
pub fn losses(path: &Path, allowance: &mut Allowance) -> (Vec<LossEntry>, Option<String>) {
    let mut out = Vec::new();
    let result = (|| -> Result<bool, String> {
        let file = match open_regular(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.to_string()),
        };
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let read = |at: u64, buf: &mut [u8]| {
            if u64::try_from(buf.len()).unwrap_or(u64::MAX) > len.saturating_sub(at) {
                return Err(format!("entry at {at} runs past the end of the report"));
            }
            file.read_exact_at(buf, at).map_err(|e| changed(&e))
        };
        let mut offset = 0_u64;
        while offset < len {
            let mut head = [0_u8; 44];
            read(offset, &mut head[..8])?;
            if le_i64(&head, 0) <= 0 {
                break;
            }
            read(offset + 8, &mut head[8..])?;
            let length = |n: i32, what: &str| {
                usize::try_from(n)
                    .map_err(|_| format!("entry at {offset} has a negative {what} length"))
            };
            let channel_len = length(le_i32(&head, 40), "channel")?;
            let channel_at = offset + LOSS_HEADER + 4;
            let source_at = (channel_at + channel_len as u64).next_multiple_of(4);
            if source_at + 4 > len {
                return Err(format!("entry at {offset} runs past the end of the report"));
            }
            if !allowance.fits(report_cost::<LossEntry>(channel_len)) {
                return Ok(true);
            }
            let mut source_len = [0_u8; 4];
            read(source_at, &mut source_len)?;
            let source_len = length(i32::from_le_bytes(source_len), "source")?;
            let end = source_at + 4 + source_len as u64;
            if end > len {
                return Err(format!("entry at {offset} runs past the end of the report"));
            }
            if !allowance.take(report_cost::<LossEntry>(
                channel_len.saturating_add(source_len),
            )) {
                return Ok(true);
            }
            let mut channel = vec![0_u8; channel_len];
            read(channel_at, &mut channel)?;
            let mut source = vec![0_u8; source_len];
            read(source_at + 4, &mut source)?;
            out.push(LossEntry {
                count: le_i64(&head, 0),
                bytes: le_i64(&head, 8),
                first_ms: le_i64(&head, 16),
                last_ms: le_i64(&head, 24),
                session_id: le_i32(&head, 32),
                stream_id: le_i32(&head, 36),
                channel: decode(channel),
                source: decode(source),
            });
            offset += (end - offset).next_multiple_of(LOSS_ALIGN);
        }
        Ok(false)
    })();
    (out, report_note("loss report", result))
}
