//! The driver's `CnC` file and loss report, read with `pread`, never mapped.
//!
//! Aeron's C reader maps the file. A mapping reads the file's pages as
//! memory, so a file that another process cuts short, replaces or truncates
//! while it is read kills the reader with SIGBUS, and no check made before the
//! read closes that window. Reading by offset instead makes every change an
//! error value: a short read says the file changed, and nothing is held open
//! or mapped after the read. The layouts are those of Aeron 1.54.3
//! (`aeron_cnc_file_descriptor.h`, `aeron_counters_manager.h`,
//! `aeron_distinct_error_log.h`, `aeron_loss_reporter.h`).

use std::fs::File;
use std::os::unix::fs::FileExt as _;
use std::path::Path;

use crate::snapshot::{ErrorEntry, LossEntry};
use crate::tap::open_regular;

/// What Aeron's C reader says of a file that is not ready: this tool never
/// waits for one.
pub const NOT_READY: &str = "Timed out waiting for CnC file to become available after 0ms";

/// Bytes before the first buffer.
const HEADER: u64 = 128;
/// The header fields read: version, five lengths, liveness timeout, start
/// time, pid.
const FIELDS: usize = 48;
/// This tool's `CnC` version, `0.2.0` (`AERON_CNC_VERSION`).
const BUILT_MAJOR: i32 = 0;
/// A counter metadata record, and the offsets in it.
const RECORD_BYTES: usize = 512;
const RECORD: u64 = RECORD_BYTES as u64;
const KEY_AT: usize = 16;
const KEY_LEN: usize = 112;
const LABEL_LENGTH_AT: usize = 128;
const LABEL_AT: usize = 132;
/// A counter value descriptor: the value, registration id and owner id.
const VALUE_BYTES: usize = 128;
const VALUE: u64 = VALUE_BYTES as u64;
/// The ring buffer trailer, and where its consumer heartbeat sits in it.
const RING_TRAILER: u64 = 768;
const HEARTBEAT_AT: u64 = 640;
/// An error log entry's header, and the alignment of its entries.
const ERROR_HEADER: u64 = 24;
const ERROR_ALIGN: u64 = 8;
/// A loss report entry's fixed part, and the alignment of its entries.
const LOSS_HEADER: u64 = 40;
const LOSS_ALIGN: u64 = 64;
/// The most of the error log or loss report one read walks: a log a driver
/// has filled is a megabyte or so, and a file that claims more is not read
/// further (the cut is noted by the caller).
pub const WALK_MAX: u64 = 16 << 20;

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

fn le_i32(b: &[u8], at: usize) -> i32 {
    b.get(at..at + 4)
        .and_then(|s| <[u8; 4]>::try_from(s).ok())
        .map_or(0, i32::from_le_bytes)
}

fn le_i64(b: &[u8], at: usize) -> i64 {
    b.get(at..at + 8)
        .and_then(|s| <[u8; 8]>::try_from(s).ok())
        .map_or(0, i64::from_le_bytes)
}

/// `composed` as Aeron prints a semantic version.
fn semantic(composed: i32) -> String {
    format!(
        "{}.{}.{}",
        (composed >> 16) & 0xff,
        (composed >> 8) & 0xff,
        composed & 0xff
    )
}

impl Cnc {
    /// Open `dir`'s `cnc.dat` and read its header.
    ///
    /// # Errors
    ///
    /// The reason, in Aeron's words where it has them: no file, a file too
    /// short for its header or its buffers, a version this tool was not built
    /// for, a negative length, or a read that failed.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("cnc.dat");
        let file = match open_regular(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(NOT_READY.into()),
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
                semantic(BUILT_MAJOR << 16 | 2 << 8),
                semantic(version)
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
        Ok(cnc)
    }

    /// Where a section begins: the buffers follow the header in order.
    const fn metadata_at(&self) -> u64 {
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
        let capacity = self
            .to_driver
            .checked_sub(RING_TRAILER)
            .ok_or_else(|| "cannot read the driver heartbeat".to_owned())?;
        let mut b = [0_u8; 8];
        self.read(HEADER + capacity + HEARTBEAT_AT, &mut b)?;
        Ok(i64::from_le_bytes(b))
    }

    /// Every allocated counter, in id order, up to the first unused record.
    ///
    /// # Errors
    ///
    /// A read failed: the file changed under it.
    pub fn counters(&self) -> Result<Vec<Record>, String> {
        // A block of records and the value slots of the same ids at a time,
        // so a driver with thousands of counters costs a few reads.
        const BLOCK: u64 = 64;
        let mut out = Vec::new();
        let records = self.metadata / RECORD;
        let values_at = self.metadata_at() + self.metadata;
        let mut base = 0_u64;
        while base < records {
            let n = BLOCK.min(records - base);
            let mut meta = vec![0_u8; usize::try_from(n * RECORD).map_err(|e| e.to_string())?];
            self.read(self.metadata_at() + base * RECORD, &mut meta)?;
            let in_buffer = (n * VALUE).min(self.values.saturating_sub(base * VALUE));
            let mut slots = vec![0_u8; usize::try_from(in_buffer).map_err(|e| e.to_string())?];
            self.read(values_at + base * VALUE, &mut slots)?;
            let (chunks, _) = meta.as_chunks::<RECORD_BYTES>();
            for (i, record) in chunks.iter().enumerate() {
                match le_i32(record, 0) {
                    0 => return Ok(out),
                    1 => {
                        let id = i32::try_from(base + u64::try_from(i).map_err(|e| e.to_string())?)
                            .map_err(|e| e.to_string())?;
                        let label_len = usize::try_from(le_i32(record, LABEL_LENGTH_AT))
                            .unwrap_or(0)
                            .min(RECORD_BYTES - LABEL_AT);
                        let at = i * VALUE_BYTES;
                        let slot = slots.get(at..at + VALUE_BYTES).ok_or_else(|| {
                            format!("counter {id} has its value beyond the values buffer")
                        })?;
                        out.push(Record {
                            id,
                            type_id: le_i32(record, 4),
                            value: le_i64(slot, 0),
                            registration_id: le_i64(slot, 8),
                            owner_id: le_i64(slot, 16),
                            key: record[KEY_AT..KEY_AT + KEY_LEN].to_vec(),
                            label: record[LABEL_AT..LABEL_AT + label_len].to_vec(),
                        });
                    }
                    _ => {}
                }
            }
            base += n;
        }
        Ok(out)
    }

    /// The error log's entries, and whether the walk stopped at
    /// [`WALK_MAX`] before the log's end.
    ///
    /// # Errors
    ///
    /// An entry runs past the log, or a read failed.
    pub fn errors(&self) -> Result<(Vec<ErrorEntry>, bool), String> {
        let start = self.metadata_at() + self.metadata + self.values;
        let mut out = Vec::new();
        let mut offset = 0_u64;
        let mut cut = false;
        while offset + ERROR_HEADER <= self.errors {
            if offset >= WALK_MAX {
                cut = true;
                break;
            }
            let mut head = [0_u8; 24];
            self.read(start + offset, &mut head)?;
            let length = le_i32(&head, 0);
            if length == 0 {
                break;
            }
            let length = u64::try_from(length)
                .ok()
                .filter(|n| (ERROR_HEADER..=(self.errors - offset).min(WALK_MAX)).contains(n))
                .ok_or_else(|| format!("entry at {offset} has length {length}"))?;
            let mut text =
                vec![0_u8; usize::try_from(length - ERROR_HEADER).map_err(|e| e.to_string())?];
            self.read(start + offset + ERROR_HEADER, &mut text)?;
            out.push(ErrorEntry {
                count: le_i32(&head, 4),
                first_ms: le_i64(&head, 16),
                last_ms: le_i64(&head, 8),
                message: String::from_utf8_lossy(&text).into_owned(),
            });
            offset += length.next_multiple_of(ERROR_ALIGN);
        }
        Ok((out, cut))
    }
}

/// When the driver in `dir` started, ms since the epoch, as its `cnc.dat` says
/// now; `None` when the file will not say (not there, too short, changed).
pub fn start_ms(dir: &Path) -> Option<i64> {
    let file = open_regular(&dir.join("cnc.dat")).ok()?;
    let mut b = [0_u8; 8];
    file.read_exact_at(&mut b, 32).ok()?;
    Some(i64::from_le_bytes(b))
}

/// The loss report at `path`, and whether the walk stopped at [`WALK_MAX`].
/// A report that is not there is an empty one.
///
/// # Errors
///
/// An entry runs past the report, or a read failed.
pub fn losses(path: &Path) -> Result<(Vec<LossEntry>, bool), String> {
    let file = match open_regular(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), false)),
        Err(e) => return Err(e.to_string()),
    };
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let read = |at: u64, buf: &mut [u8]| file.read_exact_at(buf, at).map_err(|e| changed(&e));
    let mut out = Vec::new();
    let mut offset = 0_u64;
    let mut cut = false;
    while offset + LOSS_HEADER + 4 <= len {
        if offset >= WALK_MAX {
            cut = true;
            break;
        }
        let mut head = [0_u8; 44];
        read(offset, &mut head)?;
        if le_i64(&head, 0) <= 0 {
            break;
        }
        let channel_len = u64::try_from(le_i32(&head, 40))
            .map_err(|_| format!("entry at {offset} has a negative channel length"))?;
        let source_at = (offset + LOSS_HEADER + 4 + channel_len).next_multiple_of(4);
        let mut source_len = [0_u8; 4];
        read(source_at, &mut source_len)?;
        let source_len = u64::try_from(i32::from_le_bytes(source_len))
            .map_err(|_| format!("entry at {offset} has a negative source length"))?;
        let end = source_at + 4 + source_len;
        if end > len || end - offset > WALK_MAX {
            return Err(format!("entry at {offset} runs past the end of the report"));
        }
        let mut channel = vec![0_u8; usize::try_from(channel_len).map_err(|e| e.to_string())?];
        read(offset + LOSS_HEADER + 4, &mut channel)?;
        let mut source = vec![0_u8; usize::try_from(source_len).map_err(|e| e.to_string())?];
        read(source_at + 4, &mut source)?;
        out.push(LossEntry {
            count: le_i64(&head, 0),
            bytes: le_i64(&head, 8),
            first_ms: le_i64(&head, 16),
            last_ms: le_i64(&head, 24),
            session_id: le_i32(&head, 32),
            stream_id: le_i32(&head, 36),
            channel: String::from_utf8_lossy(&channel).into_owned(),
            source: String::from_utf8_lossy(&source).into_owned(),
        });
        offset += (end - offset).next_multiple_of(LOSS_ALIGN);
    }
    Ok((out, cut))
}
