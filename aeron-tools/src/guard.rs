//! Checks on a driver's files before Aeron's C readers see them.
//!
//! Aeron's C code trusts the lengths a driver file carries: a counter's
//! label length, an error log entry's length and a loss report entry's
//! channel and source lengths go straight into pointer arithmetic, and
//! rusteron builds a slice from them. A negative length aborts the reader and
//! a long one reads past the mapping. A driver never writes such a value, but
//! this tool reads files it does not control (a copy in a support bundle, a
//! damaged disk), so each length is checked here, by reading the same bytes
//! the C code is about to read, and a file that lies is refused or noted
//! instead of read.
//!
//! The checks read only what the C readers read, up to the first unused
//! counter record or empty entry, so a normal driver costs a few kilobytes.
//! A file that changes between this check and the read is a live driver
//! (which writes valid lengths); a second writer that corrupts it in that
//! instant is not covered.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// Bytes before the first buffer of `cnc.dat` (`AERON_CNC_VERSION_AND_META_DATA_LENGTH`).
const HEADER: u64 = 128;
/// One counter metadata record (`aeron_counter_metadata_descriptor_t`).
const RECORD: usize = 512;
/// One counter value descriptor (`aeron_counter_value_descriptor_t`), two
/// cache lines; the value itself is its first 8 bytes.
const VALUE: u64 = 128;
/// Where a record keeps its label length, and its label.
const LABEL_LENGTH_AT: usize = 128;
const LABEL_AT: usize = 132;
/// The longest label a record holds.
const MAX_LABEL: usize = RECORD - LABEL_AT;
const UNUSED: i32 = 0;
const ALLOCATED: i32 = 1;
/// An error log entry's header (`aeron_error_log_entry_t`), and its alignment.
const ERROR_HEADER: u64 = 24;
const ERROR_ALIGN: u64 = 8;
/// A loss report entry's fixed part (`aeron_loss_reporter_entry_t`), and its alignment.
const LOSS_HEADER: u64 = 40;
const LOSS_ALIGN: u64 = 64;

/// A counter whose label is not UTF-8.
#[derive(Debug)]
pub struct BadLabel {
    /// Counter id.
    pub id: i32,
    /// The label with each bad byte replaced by U+FFFD.
    pub text: String,
}

/// The ring buffer trailer (`aeron_rb_descriptor_t`) and its smallest
/// capacity, a record header (`aeron_mpsc_rb_init`).
const RING_TRAILER: i32 = 768;
const RING_MIN_CAPACITY: u32 = 8;

/// Whether a to-driver buffer of `length` bytes is a ring buffer Aeron
/// accepts: its capacity (the length less the trailer) is a power of two, at
/// least a record header. When it is not, Aeron cannot read the heartbeat.
#[must_use]
pub fn ring_buffer_valid(length: i32) -> bool {
    u32::try_from(length.saturating_sub(RING_TRAILER))
        .is_ok_and(|c| c >= RING_MIN_CAPACITY && c.is_power_of_two())
}

fn io(e: &std::io::Error) -> String {
    e.to_string()
}

/// The `cnc.dat` buffer lengths, in file order.
struct Lengths {
    to_driver: u64,
    to_clients: u64,
    metadata: u64,
    values: u64,
    errors: u64,
}

fn lengths(file: &mut File) -> Result<Lengths, String> {
    let mut head = [0_u8; 24];
    file.seek(SeekFrom::Start(0)).map_err(|e| io(&e))?;
    file.read_exact(&mut head).map_err(|e| io(&e))?;
    let at = |i: usize| {
        let mut b = [0; 4];
        b.copy_from_slice(&head[4 * i..4 * i + 4]);
        u64::try_from(i32::from_le_bytes(b)).map_err(|_| "a buffer length is negative".to_owned())
    };
    Ok(Lengths {
        to_driver: at(1)?,
        to_clients: at(2)?,
        metadata: at(3)?,
        values: at(4)?,
        errors: at(5)?,
    })
}

/// Check every allocated counter record of `dir`'s `cnc.dat`: its label
/// length must fit its record, and its value must fit the values buffer.
/// Returns the counters whose label is not UTF-8.
///
/// # Errors
///
/// The reason, when a label length is outside `0..=380`, a counter's value
/// runs past the values buffer, or the file cannot be read.
pub fn counters(dir: &Path) -> Result<Vec<BadLabel>, String> {
    let mut file = File::open(dir.join("cnc.dat")).map_err(|e| io(&e))?;
    let l = lengths(&mut file)?;
    if l.metadata % RECORD as u64 != 0 {
        return Err("the counter metadata is not a whole number of records".into());
    }
    file.seek(SeekFrom::Start(HEADER + l.to_driver + l.to_clients))
        .map_err(|e| io(&e))?;
    let mut records = BufReader::new(file);
    let mut bad = Vec::new();
    let mut record = [0_u8; RECORD];
    for id in 0..i32::try_from(l.metadata / RECORD as u64).unwrap_or(i32::MAX) {
        records.read_exact(&mut record).map_err(|e| io(&e))?;
        let int = |at: usize| {
            let mut b = [0; 4];
            b.copy_from_slice(&record[at..at + 4]);
            i32::from_le_bytes(b)
        };
        match int(0) {
            UNUSED => break,
            ALLOCATED => {}
            _ => continue,
        }
        // The reader reads each visited record's value at
        // `values + id * 128` (`AERON_COUNTER_OFFSET(id)`), so the slot
        // `(id + 1) * 128` must lie inside the values buffer.
        let slot = u64::try_from(id)
            .ok()
            .and_then(|id| id.checked_add(1))
            .and_then(|end| end.checked_mul(VALUE))
            .ok_or_else(|| "a counter id overflows its value slot".to_owned())?;
        if slot > l.values {
            return Err(format!(
                "counter {id} has value slot {slot} bytes in, beyond the {}-byte counter values buffer",
                l.values
            ));
        }
        let length = usize::try_from(int(LABEL_LENGTH_AT))
            .ok()
            .filter(|n| *n <= MAX_LABEL)
            .ok_or_else(|| {
                format!(
                    "counter {id} has label length {}, outside 0 to {MAX_LABEL}",
                    int(LABEL_LENGTH_AT)
                )
            })?;
        let label = &record[LABEL_AT..LABEL_AT + length];
        if std::str::from_utf8(label).is_err() {
            bad.push(BadLabel {
                id,
                text: String::from_utf8_lossy(label).into_owned(),
            });
        }
    }
    Ok(bad)
}

/// A file read at arbitrary offsets, each read inside its length.
struct Bounded {
    file: File,
    len: u64,
}

impl Bounded {
    fn int(&mut self, at: u64, width: u64) -> Result<[u8; 8], String> {
        if at.checked_add(width).is_none_or(|end| end > self.len) {
            return Err(format!("an entry runs past the end of the file at {at}"));
        }
        let mut b = [0_u8; 8];
        self.file.seek(SeekFrom::Start(at)).map_err(|e| io(&e))?;
        self.file
            .read_exact(&mut b[..usize::try_from(width).unwrap_or(0)])
            .map_err(|e| io(&e))?;
        Ok(b)
    }

    fn i32_at(&mut self, at: u64) -> Result<i32, String> {
        let b = self.int(at, 4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64_at(&mut self, at: u64) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.int(at, 8)?))
    }
}

const fn align(n: u64, to: u64) -> u64 {
    n.div_ceil(to).saturating_mul(to)
}

/// Check the entries of `dir`'s `cnc.dat` error log: each must fit the log.
///
/// # Errors
///
/// The reason, when an entry's length is shorter than its header or runs
/// past the log, or the file cannot be read.
pub fn error_log(dir: &Path) -> Result<(), String> {
    let mut file = File::open(dir.join("cnc.dat")).map_err(|e| io(&e))?;
    let l = lengths(&mut file)?;
    let start = HEADER + l.to_driver + l.to_clients + l.metadata + l.values;
    let len = file.metadata().map_err(|e| io(&e))?.len();
    let mut log = Bounded { file, len };
    let mut offset = 0;
    while offset < l.errors {
        let length = log.i32_at(start + offset)?;
        if length == 0 {
            break;
        }
        let length = u64::try_from(length)
            .ok()
            .filter(|n| (ERROR_HEADER..=l.errors - offset).contains(n))
            .ok_or_else(|| format!("entry at {offset} has length {length}"))?;
        offset += align(length, ERROR_ALIGN);
    }
    Ok(())
}

/// Check the entries of the loss report `path`: each channel and source
/// must fit the report. A report that is not there is not an error.
///
/// # Errors
///
/// The reason, when an entry's channel or source length is negative or runs
/// past the report, or the file cannot be read.
pub fn loss_report(path: &Path) -> Result<(), String> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(&e)),
    };
    let len = file.metadata().map_err(|e| io(&e))?.len();
    let mut report = Bounded { file, len };
    let mut offset = 0;
    while offset < len {
        if report.i64_at(offset)? <= 0 {
            break;
        }
        let channel_at = offset + LOSS_HEADER;
        let channel = u64::try_from(report.i32_at(channel_at)?)
            .map_err(|_| format!("entry at {offset} has a negative channel length"))?;
        let source_at = align(channel_at.saturating_add(4).saturating_add(channel), 4);
        let source = u64::try_from(report.i32_at(source_at)?)
            .map_err(|_| format!("entry at {offset} has a negative source length"))?;
        let end = source_at.saturating_add(4).saturating_add(source);
        if end > len {
            return Err(format!("entry at {offset} runs past the end of the report"));
        }
        offset += align(end - offset, LOSS_ALIGN);
    }
    Ok(())
}
