//! The archive tabs' offline source (spec 9.2): an Aeron Archive's directory
//! read as files.
//!
//! `ArchiveTool`'s read commands: `describe`, `describe-all`,
//! `count-entries`, `capacity`, `pid`, `errors`, `dump`, and a `verify` that
//! reports and changes nothing.
//!
//! Every file is untrusted input. Each is opened read-only, with no-follow
//! and non-blocking flags, and refused unless the opened descriptor is a
//! regular file, so a symbolic link, a FIFO or a device in the directory is
//! named and skipped, never followed or waited on. Files are read with
//! positioned reads into buffers of checked length, never mapped, so a file
//! that shrinks under the reader is an error, not a `SIGBUS`. Every length
//! in a file is checked before it is used, one catalogue entry is read (and
//! then parsed from that one copy) at a time, and output is produced entry
//! by entry, so memory stays bounded by the longest entry rather than the
//! catalogue. Nothing here opens a file for writing.
//!
//! Layouts are those of Aeron 1.54.3 (`Catalog.java`, `ArchiveMarkFile.java`,
//! `RecordingReader.java`, `aeron-archive-codecs.xml`,
//! `aeron-archive-mark-codecs.xml`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

use serde::{Serialize, Serializer};

use crate::snapshot::ErrorEntry;
use crate::tables::clean;

/// The catalogue's file name.
pub const CATALOG_FILE: &str = "archive.catalog";
/// The mark file's name.
pub const MARK_FILE: &str = "archive-mark.dat";
/// A file naming the directory that holds the mark file, when that is not
/// the archive directory.
pub const MARK_LINK_FILE: &str = "archive-mark.lnk";
/// A segment file's suffix: `<recording id>-<segment base position>.rec`.
pub const SEGMENT_SUFFIX: &str = ".rec";
/// A position that is not set (a recording still being written has no stop
/// position).
pub const NULL_POSITION: i64 = -1;
/// The longest descriptor this reader accepts. Aeron's are an 80-byte block
/// and three channel strings, a few kilobytes at most.
pub const MAX_DESCRIPTOR: u64 = 1 << 20;
/// The longest error log this reader walks (Aeron's default is 1 MiB).
pub const MAX_ERROR_LOG: u64 = 64 << 20;
/// The most segment files listed; past it the listing stops with a note.
pub const MAX_SEGMENTS: usize = 1_000_000;

/// `CatalogHeader` and `RecordingDescriptorHeader` block lengths.
const CATALOG_HEADER: u64 = 32;
const ENTRY_HEADER: u64 = 32;
/// `RecordingDescriptor`'s block, then three `varAsciiEncoding` strings.
const DESCRIPTOR_BLOCK: usize = 80;
const VAR_HEADER: usize = 4;
/// Entries of a catalogue whose header has no alignment (an old one) start here.
const DEFAULT_ALIGNMENT: u64 = 1024;
/// `Catalog.MAX_CATALOG_LENGTH`.
const MAX_CATALOG: u64 = 0x7FFF_FFFF;
/// `ArchiveMarkFile.MAJOR_VERSION`: the catalogue's version major must match.
const ARCHIVE_MAJOR: i32 = 3;
/// `ArchiveMarkFile.HEADER_LENGTH`, the most of a mark file read as header.
const MARK_HEADER_MAX: u64 = 8 * 1024;
/// `MarkFileHeader`'s block length, template id and schema id.
const MARK_BLOCK: usize = 128;
const MARK_TEMPLATE: u16 = 200;
const MARK_SCHEMA: u16 = 100;
/// The longest link file read.
const MAX_LINK: u64 = 4096;
/// An error log entry's header (`DistinctErrorLog`) and its alignment.
const ERROR_HEADER: u64 = 24;
const ERROR_ALIGN: u64 = 8;
/// The longest error text kept from one entry; the rest is cut with a note.
const MAX_ERROR_TEXT: u64 = 1 << 20;
/// An Aeron data frame header, frame alignment and the segment's page size.
const FRAME_HEADER: u64 = 32;
const FRAME_ALIGN: i64 = 32;
const PAGE: i64 = 4096;
/// Term lengths Aeron allows.
const TERM_MIN: i32 = 64 * 1024;
const TERM_MAX: i32 = 1024 * 1024 * 1024;
const TYPE_PAD: u16 = 0;
const TYPE_DATA: u16 = 1;

/// Why an archive directory, or a file in it, could not be read.
///
/// Printed on one line with every control character made visible: paths
/// and file contents come from the archive.
#[derive(Debug, thiserror::Error)]
pub enum DirError {
    /// A file could not be opened or read, or holds a value Aeron never writes.
    #[error("cannot read {}: {}", clean(.path), clean(.reason))]
    File {
        /// The file.
        path: String,
        /// Why.
        reason: String,
    },
    /// No catalogue entry has this recording id.
    #[error("no recording {0} in the catalogue")]
    NoRecording(i64),
}

fn bad(path: &str, reason: impl std::fmt::Display) -> DirError {
    DirError::File {
        path: path.to_owned(),
        reason: reason.to_string(),
    }
}

/// Open `path` for reading only, and return the file and its length.
///
/// No-follow (a symbolic link is refused), non-blocking (a FIFO cannot hang
/// the open), and refused unless the opened descriptor is a regular file.
///
/// # Errors
///
/// [`DirError::File`] naming the path and why.
pub fn open_read_only(path: &Path) -> Result<(File, u64), DirError> {
    let shown = path.display().to_string();
    let fd = crate::tap::open_nofollow(path).map_err(|e| {
        if e == rustix::io::Errno::LOOP {
            bad(
                &shown,
                "a symbolic link (refused: an archive's files are read where they are)",
            )
        } else {
            bad(&shown, std::io::Error::from(e))
        }
    })?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(|e| bad(&shown, e))?;
    if !meta.is_file() {
        return Err(bad(&shown, "not a regular file"));
    }
    Ok((file, meta.len()))
}

fn read_exact_at(file: &File, path: &str, at: u64, buf: &mut [u8]) -> Result<(), DirError> {
    file.read_exact_at(buf, at).map_err(|e| {
        bad(
            path,
            format_args!("reading {} bytes at {at}: {e}", buf.len()),
        )
    })
}

fn i32_at(b: &[u8], at: usize) -> i32 {
    crate::tap::le_i32(b, at)
}

fn i64_at(b: &[u8], at: usize) -> i64 {
    crate::tap::le_i64(b, at)
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    let mut a = [0; 2];
    if let Some(s) = b.get(at..at + 2) {
        a.copy_from_slice(s);
    }
    u16::from_le_bytes(a)
}

const fn align_up(n: u64, to: u64) -> u64 {
    n.div_ceil(to).saturating_mul(to)
}

/// Aeron's semantic version as `major.minor.patch`.
#[must_use]
pub fn semver(v: i32) -> String {
    format!("{}.{}.{}", (v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF)
}

/// The catalogue's header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CatalogHeader {
    /// The archive's semantic version.
    pub version: i32,
    /// The header's own length field.
    pub length: i32,
    /// The id the next recording gets.
    pub next_recording_id: i64,
    /// Entry alignment (0 in an old catalogue).
    pub alignment: i32,
}

/// A catalogue entry's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Marked unusable.
    Invalid,
    /// Usable.
    Valid,
    /// Deleted.
    Deleted,
    /// A value Aeron does not write.
    Unknown(i32),
}

impl State {
    const fn of(v: i32) -> Self {
        match v {
            0 => Self::Invalid,
            1 => Self::Valid,
            2 => Self::Deleted,
            other => Self::Unknown(other),
        }
    }
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid => f.write_str("INVALID"),
            Self::Valid => f.write_str("VALID"),
            Self::Deleted => f.write_str("DELETED"),
            Self::Unknown(v) => write!(f, "UNKNOWN({v})"),
        }
    }
}

impl Serialize for State {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// One catalogue entry: its header and its `RecordingDescriptor`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Descriptor {
    /// Where the entry starts in the catalogue.
    pub offset: u64,
    /// The entry header's descriptor length (padding included).
    pub length: i32,
    /// The entry's state.
    pub state: StateField,
    /// The entry header's checksum field.
    pub checksum: i32,
    /// Control session that started the recording.
    pub control_session_id: i64,
    /// Correlation id of the request that started it.
    pub correlation_id: i64,
    /// Recording id.
    pub recording_id: i64,
    /// Start, ms since the epoch.
    pub start_timestamp: i64,
    /// Stop, ms since the epoch (-1 while recording).
    pub stop_timestamp: i64,
    /// First recorded position.
    pub start_position: i64,
    /// Position after the last recorded byte (-1 while recording).
    pub stop_position: i64,
    /// The image's initial term id.
    pub initial_term_id: i32,
    /// Bytes per segment file.
    pub segment_file_length: i32,
    /// Term length of the recorded stream.
    pub term_buffer_length: i32,
    /// MTU of the recorded stream.
    pub mtu_length: i32,
    /// Session id.
    pub session_id: i32,
    /// Stream id.
    pub stream_id: i32,
    /// Channel without session-specific parameters.
    pub stripped_channel: String,
    /// Channel as given to the archive.
    pub original_channel: String,
    /// Where the stream came from (`aeron:ipc`, or a source address).
    pub source_identity: String,
}

/// [`State`] with a default, so [`Descriptor`] can derive `Default`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct StateField(pub State);

impl Default for StateField {
    fn default() -> Self {
        Self(State::Invalid)
    }
}

impl Descriptor {
    /// The entry's state.
    #[must_use]
    pub const fn state(&self) -> State {
        self.state.0
    }

    /// Recorded bytes: stop minus start, `None` while recording.
    #[must_use]
    pub fn recorded(&self) -> Option<i64> {
        (self.stop_position != NULL_POSITION)
            .then(|| self.stop_position.saturating_sub(self.start_position))
    }

    /// The descriptor as `ArchiveTool` prints it: Aeron's generated
    /// `RecordingDescriptorDecoder.toString()`, every field `name=value`
    /// between `|`.
    #[must_use]
    pub fn java_line(&self) -> String {
        format!(
            "[RecordingDescriptor](sbeTemplateId=22|sbeSchemaId=101|sbeSchemaVersion=14|sbeBlockLength=80):controlSessionId={}|correlationId={}|recordingId={}|startTimestamp={}|stopTimestamp={}|startPosition={}|stopPosition={}|initialTermId={}|segmentFileLength={}|termBufferLength={}|mtuLength={}|sessionId={}|streamId={}|strippedChannel='{}'|originalChannel='{}'|sourceIdentity='{}'",
            self.control_session_id,
            self.correlation_id,
            self.recording_id,
            self.start_timestamp,
            self.stop_timestamp,
            self.start_position,
            self.stop_position,
            self.initial_term_id,
            self.segment_file_length,
            self.term_buffer_length,
            self.mtu_length,
            self.session_id,
            self.stream_id,
            clean(&self.stripped_channel),
            clean(&self.original_channel),
            clean(&self.source_identity),
        )
    }
}

/// An archive's catalogue, opened read-only.
#[derive(Debug)]
pub struct Catalog {
    file: File,
    path: String,
    /// The header.
    pub header: CatalogHeader,
    /// The file's length, as Java's `capacity` reports it.
    pub capacity: u64,
    first: u64,
    alignment: u64,
}

impl Catalog {
    /// Open `dir`'s catalogue and read its header.
    ///
    /// # Errors
    ///
    /// [`DirError::File`] when it cannot be opened, is shorter than its
    /// header or longer than Aeron allows, has a version major other than
    /// Aeron 1.54's (3), or an alignment Aeron never writes.
    pub fn open(dir: &Path) -> Result<Self, DirError> {
        let path = dir.join(CATALOG_FILE);
        let shown = path.display().to_string();
        let (file, capacity) = open_read_only(&path)?;
        if capacity < CATALOG_HEADER {
            return Err(bad(
                &shown,
                format_args!("{capacity} bytes, shorter than its 32-byte header"),
            ));
        }
        if capacity > MAX_CATALOG {
            return Err(bad(
                &shown,
                format_args!("{capacity} bytes, longer than Aeron's limit of {MAX_CATALOG}"),
            ));
        }
        let mut h = [0_u8; 32];
        read_exact_at(&file, &shown, 0, &mut h)?;
        let header = CatalogHeader {
            version: i32_at(&h, 0),
            length: i32_at(&h, 4),
            next_recording_id: i64_at(&h, 8),
            alignment: i32_at(&h, 16),
        };
        if (header.version >> 16) & 0xFF != ARCHIVE_MAJOR {
            return Err(bad(
                &shown,
                format_args!(
                    "incompatible catalogue version {} (this reads version {ARCHIVE_MAJOR}.x, Aeron 1.54)",
                    semver(header.version)
                ),
            ));
        }
        let (first, alignment) = if header.alignment == 0 {
            (DEFAULT_ALIGNMENT, DEFAULT_ALIGNMENT)
        } else {
            let a = u64::try_from(header.alignment).unwrap_or(0);
            if !(8..=MAX_DESCRIPTOR).contains(&a) || !a.is_power_of_two() {
                return Err(bad(
                    &shown,
                    format_args!(
                        "entry alignment {} (Aeron writes a power of two)",
                        header.alignment
                    ),
                ));
            }
            (CATALOG_HEADER, a)
        };
        Ok(Self {
            file,
            path: shown,
            header,
            capacity,
            first,
            alignment,
        })
    }

    /// The catalogue's path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The entries in file order, every state, as `Catalog.forEach` walks
    /// them: until an entry whose length is not positive. An entry that
    /// cannot be read ends the walk with its error.
    #[must_use]
    pub const fn entries(&self) -> Entries<'_> {
        Entries {
            catalog: self,
            offset: self.first,
            done: false,
        }
    }

    /// The entry of `recording_id`, any state.
    ///
    /// # Errors
    ///
    /// [`DirError::NoRecording`], or the error of an entry that cannot be
    /// read before it is found.
    pub fn find(&self, recording_id: i64) -> Result<Descriptor, DirError> {
        for entry in self.entries() {
            let d = entry?;
            if d.recording_id == recording_id {
                return Ok(d);
            }
        }
        Err(DirError::NoRecording(recording_id))
    }

    /// `ArchiveTool count-entries`: the number of VALID entries.
    ///
    /// # Errors
    ///
    /// The error of an entry that cannot be read.
    pub fn count_valid(&self) -> Result<u64, DirError> {
        let mut n = 0;
        for entry in self.entries() {
            if entry?.state() == State::Valid {
                n += 1;
            }
        }
        Ok(n)
    }

    fn read_entry(&self, offset: u64) -> Result<Option<(Descriptor, u64)>, DirError> {
        let p = &self.path;
        if offset.saturating_add(ENTRY_HEADER) > self.capacity {
            return Ok(None);
        }
        let mut len = [0_u8; 4];
        read_exact_at(&self.file, p, offset, &mut len)?;
        let length = i32::from_le_bytes(len);
        if length <= 0 {
            return Ok(None);
        }
        let body = u64::try_from(length).unwrap_or(0);
        let least = (DESCRIPTOR_BLOCK + 3 * VAR_HEADER) as u64;
        if !(least..=MAX_DESCRIPTOR).contains(&body) {
            return Err(bad(
                p,
                format_args!(
                    "entry at {offset}: descriptor length {length} (a descriptor is {least} to {MAX_DESCRIPTOR} bytes)"
                ),
            ));
        }
        let end = offset + ENTRY_HEADER + body;
        if end > self.capacity {
            return Err(bad(
                p,
                format_args!(
                    "entry at {offset}: descriptor length {length} runs past the end of the catalogue"
                ),
            ));
        }
        let mut buf = vec![0_u8; usize::try_from(ENTRY_HEADER + body).unwrap_or(0)];
        read_exact_at(&self.file, p, offset, &mut buf)?;
        // Parsed from this one copy only: a live archive may rewrite the file.
        if i32_at(&buf, 0) != length {
            return Err(bad(
                p,
                format_args!("entry at {offset} changed while it was read"),
            ));
        }
        let b = buf.get(32..).unwrap_or_default();
        let mut at = DESCRIPTOR_BLOCK;
        let mut text = |name: &str| -> Result<String, DirError> {
            let n = b
                .get(at..at + VAR_HEADER)
                .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
                .ok_or_else(|| bad(p, format_args!("entry at {offset}: {name} has no length")))?;
            let start = at + VAR_HEADER;
            let bytes = usize::try_from(n)
                .ok()
                .and_then(|n| start.checked_add(n))
                .and_then(|stop| b.get(start..stop))
                .ok_or_else(|| {
                    bad(
                        p,
                        format_args!(
                            "entry at {offset}: {name} length {n} runs past its descriptor"
                        ),
                    )
                })?;
            at = start + bytes.len();
            Ok(String::from_utf8_lossy(bytes).into_owned())
        };
        let stripped_channel = text("strippedChannel")?;
        let original_channel = text("originalChannel")?;
        let source_identity = text("sourceIdentity")?;
        let d = Descriptor {
            offset,
            length,
            state: StateField(State::of(i32_at(&buf, 4))),
            checksum: i32_at(&buf, 8),
            control_session_id: i64_at(b, 0),
            correlation_id: i64_at(b, 8),
            recording_id: i64_at(b, 16),
            start_timestamp: i64_at(b, 24),
            stop_timestamp: i64_at(b, 32),
            start_position: i64_at(b, 40),
            stop_position: i64_at(b, 48),
            initial_term_id: i32_at(b, 56),
            segment_file_length: i32_at(b, 60),
            term_buffer_length: i32_at(b, 64),
            mtu_length: i32_at(b, 68),
            session_id: i32_at(b, 72),
            stream_id: i32_at(b, 76),
            stripped_channel,
            original_channel,
            source_identity,
        };
        let frame = align_up(ENTRY_HEADER + body, self.alignment);
        Ok(Some((d, offset.saturating_add(frame))))
    }
}

/// The catalogue's entries, read one at a time.
#[derive(Debug)]
pub struct Entries<'a> {
    catalog: &'a Catalog,
    offset: u64,
    done: bool,
}

impl Iterator for Entries<'_> {
    type Item = Result<Descriptor, DirError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.catalog.read_entry(self.offset) {
            Ok(Some((d, next))) => {
                self.offset = next;
                Some(Ok(d))
            }
            Ok(None) => {
                self.done = true;
                None
            }
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
}

/// The archive's mark file header (`MarkFileHeader`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Mark {
    /// Where it was read, for showing (lossy for a name that is not UTF-8).
    pub path: String,
    /// Where it was read, for opening again.
    #[serde(skip)]
    file: PathBuf,
    /// Whether `archive-mark.lnk` named its directory.
    pub linked: bool,
    /// The archive's semantic version (0 until the archive has started).
    pub version: i32,
    /// Last activity, ms since the epoch.
    pub activity_timestamp: i64,
    /// Start, ms since the epoch.
    pub start_timestamp: i64,
    /// The archive's process id.
    pub pid: i64,
    /// Control stream id.
    pub control_stream_id: i32,
    /// Local (IPC) control stream id.
    pub local_control_stream_id: i32,
    /// Recording events stream id.
    pub events_stream_id: i32,
    /// Where the error log starts.
    pub header_length: i32,
    /// The error log's length.
    pub error_buffer_length: i32,
    /// The archive id (mark file version 2 and later).
    pub archive_id: Option<i64>,
    /// Control channel.
    pub control_channel: String,
    /// Local control channel.
    pub local_control_channel: String,
    /// Recording events channel.
    pub events_channel: String,
    /// The aeron directory of the archive's media driver.
    pub aeron_directory: String,
}

impl Mark {
    /// Read `dir`'s mark file header, from the directory `archive-mark.lnk`
    /// names when that file is there (as `ArchiveTool` does).
    ///
    /// # Errors
    ///
    /// [`DirError::File`] when the link or mark file cannot be opened, or
    /// is shorter than its header, or a channel length runs past the header.
    pub fn open(dir: &Path) -> Result<Self, DirError> {
        let (mark_dir, linked) = mark_dir(dir)?;
        let path = mark_dir.join(MARK_FILE);
        let shown = path.display().to_string();
        let (file, len) = open_read_only(&path)?;
        let n = len.min(MARK_HEADER_MAX);
        if n < (MARK_BLOCK + 8) as u64 {
            return Err(bad(
                &shown,
                format_args!("{len} bytes, shorter than its header"),
            ));
        }
        let mut b = vec![0_u8; usize::try_from(n).unwrap_or(0)];
        read_exact_at(&file, &shown, 0, &mut b)?;
        let framed = u16_at(&b, 2) == MARK_TEMPLATE && u16_at(&b, 4) == MARK_SCHEMA;
        let (at, block, acting) = if framed {
            (8, usize::from(u16_at(&b, 0)), u16_at(&b, 6))
        } else {
            (0, MARK_BLOCK, u16::from(i32_at(&b, 44) > 0))
        };
        if block < MARK_BLOCK {
            return Err(bad(
                &shown,
                format_args!("header block length {block}, shorter than 128"),
            ));
        }
        let h = b.get(at..).unwrap_or_default();
        let mut pos = block;
        let mut text = |name: &str| -> Result<String, DirError> {
            let n = h
                .get(pos..pos + VAR_HEADER)
                .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
                .ok_or_else(|| bad(&shown, format_args!("{name} has no length in the header")))?;
            let start = pos + VAR_HEADER;
            let bytes = usize::try_from(n)
                .ok()
                .and_then(|n| start.checked_add(n))
                .and_then(|stop| h.get(start..stop))
                .ok_or_else(|| {
                    bad(
                        &shown,
                        format_args!("{name} length {n} runs past the header"),
                    )
                })?;
            pos = start + bytes.len();
            Ok(String::from_utf8_lossy(bytes).into_owned())
        };
        let control_channel = text("controlChannel")?;
        let local_control_channel = text("localControlChannel")?;
        let events_channel = text("eventsChannel")?;
        let aeron_directory = text("aeronDirectory")?;
        Ok(Self {
            path: shown,
            file: path,
            linked,
            version: i32_at(h, 0),
            activity_timestamp: i64_at(h, 8),
            start_timestamp: i64_at(h, 16),
            pid: i64_at(h, 24),
            control_stream_id: i32_at(h, 32),
            local_control_stream_id: i32_at(h, 36),
            events_stream_id: i32_at(h, 40),
            header_length: i32_at(h, 44),
            error_buffer_length: i32_at(h, 48),
            archive_id: (acting >= 2).then(|| i64_at(h, 56)),
            control_channel,
            local_control_channel,
            events_channel,
            aeron_directory,
        })
    }

    /// The archive's distinct-error log, oldest first, and notes on entries
    /// that could not be read.
    ///
    /// # Errors
    ///
    /// [`DirError::File`] when the mark file cannot be reopened, or its
    /// error log does not fit in it.
    pub fn errors(&self) -> Result<(Vec<ErrorEntry>, Vec<String>), DirError> {
        let shown = &self.path;
        let (file, len) = open_read_only(&self.file)?;
        let (Ok(start), Ok(size)) = (
            u64::try_from(self.header_length),
            u64::try_from(self.error_buffer_length),
        ) else {
            return Err(bad(shown, "a negative error log offset or length"));
        };
        if start == 0 {
            return Ok((
                Vec::new(),
                vec!["this mark file has no error log (version 0)".into()],
            ));
        }
        if size > MAX_ERROR_LOG || start.saturating_add(size) > len {
            return Err(bad(
                shown,
                format_args!(
                    "error log of {size} bytes at {start} does not fit a {len}-byte file (or is over {MAX_ERROR_LOG})"
                ),
            ));
        }
        let mut entries = Vec::new();
        let mut notes = Vec::new();
        let mut offset = 0;
        while offset + ERROR_HEADER <= size {
            let mut h = [0_u8; 24];
            read_exact_at(&file, shown, start + offset, &mut h)?;
            let length = i32_at(&h, 0);
            if length == 0 {
                break;
            }
            let Some(l) = u64::try_from(length)
                .ok()
                .filter(|l| (ERROR_HEADER..=size - offset).contains(l))
            else {
                notes.push(format!(
                    "error log entry at {offset} has length {length}: the rest is not read"
                ));
                break;
            };
            let text_len = (l - ERROR_HEADER).min(MAX_ERROR_TEXT);
            if text_len < l - ERROR_HEADER {
                notes.push(format!(
                    "error log entry at {offset}: text cut at {MAX_ERROR_TEXT} bytes"
                ));
            }
            let mut text = vec![0_u8; usize::try_from(text_len).unwrap_or(0)];
            read_exact_at(&file, shown, start + offset + ERROR_HEADER, &mut text)?;
            entries.push(ErrorEntry {
                count: i32_at(&h, 4),
                last_ms: i64_at(&h, 8),
                first_ms: i64_at(&h, 16),
                message: String::from_utf8_lossy(&text).into_owned(),
            });
            offset += align_up(l, ERROR_ALIGN);
        }
        Ok((entries, notes))
    }
}

/// The directory holding the mark file: the one `archive-mark.lnk` names,
/// else `dir`.
fn mark_dir(dir: &Path) -> Result<(PathBuf, bool), DirError> {
    let link = dir.join(MARK_LINK_FILE);
    match std::fs::symlink_metadata(&link) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((dir.to_path_buf(), false));
        }
        _ => {}
    }
    let shown = link.display().to_string();
    let (file, len) = open_read_only(&link)?;
    if len > MAX_LINK {
        return Err(bad(
            &shown,
            format_args!("{len} bytes, longer than a path ({MAX_LINK})"),
        ));
    }
    let mut b = vec![0_u8; usize::try_from(len).unwrap_or(0)];
    read_exact_at(&file, &shown, 0, &mut b)?;
    let named = String::from_utf8_lossy(&b).trim().to_owned();
    if named.is_empty() || named.chars().any(char::is_control) {
        return Err(bad(&shown, "names no usable directory"));
    }
    Ok((PathBuf::from(named), true))
}

/// One segment file of the directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Segment {
    /// Recording id, from the name.
    pub recording_id: i64,
    /// Position of the segment's first byte, from the name.
    pub base_position: i64,
    /// The file name.
    pub file: String,
    /// Its length (Aeron sets every segment to its full length).
    pub length: u64,
    /// Bytes the file system has allocated to it (a segment is sparse until written).
    pub allocated: u64,
}

/// The directory's segment files, by recording id then position, and notes
/// on entries skipped: a name Aeron would not write, or a symbolic link,
/// FIFO or directory named like a segment.
///
/// # Errors
///
/// [`DirError::File`] when the directory cannot be listed.
pub fn segments(dir: &Path) -> Result<(Vec<Segment>, Vec<String>), DirError> {
    let shown = dir.display().to_string();
    let mut found = Vec::new();
    let mut notes = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| bad(&shown, e))? {
        let entry = entry.map_err(|e| bad(&shown, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(SEGMENT_SUFFIX) else {
            continue;
        };
        // `DirEntry::file_type` and `metadata` do not follow a symbolic link.
        let kind = entry.file_type().map_err(|e| bad(&shown, e))?;
        if !kind.is_file() {
            notes.push(format!("{}: not a regular file, skipped", clean(&name)));
            continue;
        }
        let parsed = stem
            .split_once('-')
            .and_then(|(id, base)| Some((id.parse::<i64>().ok()?, base.parse::<i64>().ok()?)));
        let Some((recording_id, base_position)) = parsed.filter(|&(id, base)| id >= 0 && base >= 0)
        else {
            notes.push(format!(
                "{}: not a segment file name, skipped",
                clean(&name)
            ));
            continue;
        };
        if found.len() == MAX_SEGMENTS {
            notes.push(format!(
                "more than {MAX_SEGMENTS} segment files: the rest are not listed"
            ));
            break;
        }
        let meta = entry.metadata().map_err(|e| bad(&shown, e))?;
        found.push(Segment {
            recording_id,
            base_position,
            file: name,
            length: meta.len(),
            allocated: meta.blocks().saturating_mul(512),
        });
    }
    found.sort_by_key(|s| (s.recording_id, s.base_position));
    Ok((found, notes))
}

/// One frame of a recording, read from its segment files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RecordedFrame {
    /// The recording's position of the frame.
    pub position: i64,
    /// The segment file it was read from.
    pub file: String,
    /// The frame's offset in that file.
    pub file_offset: u64,
    /// Frame length (header included).
    pub frame_length: i32,
    /// Frame type: 0 padding, 1 data.
    pub frame_type: u16,
    /// Flags (0x80 begin, 0x40 end).
    pub flags: u8,
    /// Term offset in the header.
    pub term_offset: i32,
    /// Session id in the header.
    pub session_id: i32,
    /// Stream id in the header.
    pub stream_id: i32,
    /// Term id in the header.
    pub term_id: i32,
    /// Reserved value in the header.
    pub reserved_value: i64,
    /// The first bytes of the payload (up to the dump limit).
    #[serde(serialize_with = "hex")]
    pub payload: Vec<u8>,
    /// The payload's whole length.
    pub payload_length: usize,
}

fn hex<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(&hex_string(b))
}

/// `bytes` as lower-case hex pairs.
#[must_use]
pub fn hex_string(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

impl RecordedFrame {
    /// What `ArchiveTool dump` prints for the frame's type: `DATA`,
    /// `PADDING`, a fragment marker, or the unexpected type.
    #[must_use]
    pub fn kind(&self) -> String {
        match self.frame_type {
            TYPE_PAD => "PADDING".into(),
            TYPE_DATA => match self.flags & 0xC0 {
                0xC0 => "DATA".into(),
                0x80 => "DATA BEGIN_FRAGMENT".into(),
                0x40 => "DATA END_FRAGMENT".into(),
                _ => "DATA middle fragment".into(),
            },
            t => format!("type {t}"),
        }
    }
}

/// A recording's frames, read in order from its segment files as
/// `RecordingReader` reads them: from the start position to the stop
/// position (or, while recording, to the first empty frame).
#[derive(Debug)]
pub struct Frames<'a> {
    dir: &'a Path,
    d: Descriptor,
    term: i64,
    segment: i64,
    position: i64,
    limit: Option<i64>,
    segment_base: i64,
    open: Option<(File, String, u64)>,
    dump: usize,
    done: bool,
    /// Set when the walk met an empty frame: where.
    ended_at: Option<i64>,
}

/// Check a descriptor's term and segment lengths before any position
/// arithmetic uses them.
fn lengths(d: &Descriptor) -> Result<(i64, i64), String> {
    let t = d.term_buffer_length;
    let s = d.segment_file_length;
    if !(TERM_MIN..=TERM_MAX).contains(&t) || t.count_ones() != 1 {
        return Err(format!(
            "term length {t} (Aeron allows a power of two from 64 KiB to 1 GiB)"
        ));
    }
    if s < t || s.count_ones() != 1 {
        return Err(format!(
            "segment file length {s} (Aeron writes a power of two, at least the term length {t})"
        ));
    }
    if d.start_position < 0 || d.start_position % FRAME_ALIGN != 0 {
        return Err(format!(
            "start position {} (not a frame-aligned, non-negative position)",
            d.start_position
        ));
    }
    Ok((i64::from(t), i64::from(s)))
}

/// `name` of the segment of recording `id` starting at `base`.
#[must_use]
pub fn segment_name(id: i64, base: i64) -> String {
    format!("{id}-{base}{SEGMENT_SUFFIX}")
}

/// The base position of the segment holding `position` (`Archive.segmentFileBasePosition`).
const fn segment_base(start: i64, position: i64, term: i64, segment: i64) -> i64 {
    let start_term_base = start - (start & (term - 1));
    let length_from_base = position - start_term_base;
    let segments = length_from_base - (length_from_base & (segment - 1));
    start_term_base + segments
}

impl<'a> Frames<'a> {
    /// The frames of `d` in the archive directory `dir`, each payload cut to
    /// `dump` bytes.
    ///
    /// # Errors
    ///
    /// The reason, when the descriptor's lengths or positions are ones Aeron
    /// never writes.
    pub fn new(dir: &'a Path, d: &Descriptor, dump: usize) -> Result<Self, String> {
        let (term, segment) = lengths(d)?;
        let limit = (d.stop_position != NULL_POSITION).then_some(d.stop_position);
        if limit.is_some_and(|l| l < d.start_position || l % FRAME_ALIGN != 0) {
            return Err(format!(
                "stop position {} (before the start, or not frame-aligned)",
                d.stop_position
            ));
        }
        Ok(Self {
            dir,
            d: d.clone(),
            term,
            segment,
            position: d.start_position,
            limit,
            segment_base: segment_base(d.start_position, d.start_position, term, segment),
            open: None,
            dump,
            done: false,
            ended_at: None,
        })
    }

    /// The reason, when the frames ended at an empty frame before the
    /// recording's stop position. `RecordingReader` stops there without a word;
    /// the data the catalogue promises is missing.
    #[must_use]
    pub fn ended_early(&self) -> Option<String> {
        let (at, stop) = self.ended_at.zip(self.limit)?;
        (at < stop).then(|| format!("the data ends at {at}, before the stop position {stop}"))
    }

    fn file(&mut self) -> Result<&(File, String, u64), String> {
        let name = segment_name(self.d.recording_id, self.segment_base);
        if self.open.as_ref().is_none_or(|(_, n, _)| *n != name) {
            let (file, len) = open_read_only(&self.dir.join(&name)).map_err(|e| e.to_string())?;
            self.open = Some((file, name, len));
        }
        self.open.as_ref().ok_or_else(|| "segment not open".into())
    }

    fn read(&mut self) -> Result<Option<RecordedFrame>, String> {
        if self.limit.is_some_and(|l| self.position >= l) {
            return Ok(None);
        }
        let (term, segment, base, position) =
            (self.term, self.segment, self.segment_base, self.position);
        let in_segment = position - base;
        if !(0..segment).contains(&in_segment) {
            self.segment_base = segment_base(self.d.start_position, position, term, segment);
            return self.read();
        }
        let at = u64::try_from(in_segment).unwrap_or(0);
        let dump = self.dump;
        let (file, name, len) = self.file()?;
        let name = name.clone();
        if at + FRAME_HEADER > *len {
            return Err(format!(
                "{name}: no frame header at offset {at} (the file is {len} bytes)"
            ));
        }
        let mut h = [0_u8; 32];
        file.read_exact_at(&mut h, at)
            .map_err(|e| format!("{name}: reading the frame header at {at}: {e}"))?;
        let frame_length = i32_at(&h, 0);
        if frame_length <= 0 {
            // `RecordingReader` stops at an empty frame.
            self.ended_at = Some(position);
            return Ok(None);
        }
        let term_offset_now = position & (term - 1);
        let aligned = i64::from(frame_length).saturating_add(FRAME_ALIGN - 1) & !(FRAME_ALIGN - 1);
        if i64::from(frame_length) < 32 || term_offset_now + aligned > term {
            return Err(format!(
                "{name}: frame at position {position} has length {frame_length} (shorter than its header, or past its term)"
            ));
        }
        let payload_length = usize::try_from(frame_length - 32).unwrap_or(0);
        // Never more than the bound, whatever `dump` asks: the payload and its
        // text are held together, and a frame may claim a term's length.
        let take = payload_length.min(dump).min(crate::log::DUMP_MAX);
        let mut payload = vec![0_u8; take];
        file.read_exact_at(&mut payload, at + FRAME_HEADER)
            .map_err(|e| {
                format!(
                    "{name}: reading {take} payload bytes at {}: {e}",
                    at + FRAME_HEADER
                )
            })?;
        let frame = RecordedFrame {
            position,
            file: name,
            file_offset: at,
            frame_length,
            frame_type: u16_at(&h, 6),
            flags: h[5],
            term_offset: i32_at(&h, 8),
            session_id: i32_at(&h, 12),
            stream_id: i32_at(&h, 16),
            term_id: i32_at(&h, 20),
            reserved_value: i64_at(&h, 24),
            payload,
            payload_length,
        };
        self.position = position.saturating_add(aligned);
        Ok(Some(frame))
    }
}

impl Iterator for Frames<'_> {
    type Item = Result<RecordedFrame, String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let r = self.read().transpose();
        if !matches!(r, Some(Ok(_))) {
            self.done = true;
        }
        r
    }
}

/// One line of `verify`: a recording and what was found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Recording id.
    pub recording_id: i64,
    /// `true` when Java's `verify` would mark it INVALID.
    pub error: bool,
    /// What `ArchiveTool verify` prints for it, then what Java would change
    /// that this read-only check did not.
    pub message: String,
}

/// Options of [`verify`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerifyOptions {
    /// Check every segment file of each recording, not only the last (`-a`).
    pub all_segments: bool,
    /// Only this recording.
    pub recording_id: Option<i64>,
}

/// `ArchiveTool verify`'s checks, read-only: the same findings, but no entry
/// is marked and no file is truncated or written.
///
/// Where Java would change something it is said in the finding's message. The
/// second part is the notes on segment files that were skipped ([`segments`]),
/// which no finding names: a recording can look as if it held less data than
/// it does.
///
/// # Errors
///
/// [`DirError`] when the segment listing or an entry cannot be read, or the
/// recording asked for is not in the catalogue.
pub fn verify(
    dir: &Path,
    catalog: &Catalog,
    options: VerifyOptions,
) -> Result<(Vec<Finding>, Vec<String>), DirError> {
    let (segs, notes) = segments(dir)?;
    let mut by_id: BTreeMap<i64, Vec<&Segment>> = BTreeMap::new();
    for s in &segs {
        by_id.entry(s.recording_id).or_default().push(s);
    }
    let mut out = Vec::new();
    let mut found = false;
    for entry in catalog.entries() {
        let d = entry?;
        if options.recording_id.is_some_and(|id| id != d.recording_id) {
            continue;
        }
        found = true;
        let files = by_id.get(&d.recording_id).map_or(&[][..], Vec::as_slice);
        out.push(verify_one(dir, &d, files, options.all_segments));
    }
    match options.recording_id {
        Some(id) if !found => Err(DirError::NoRecording(id)),
        _ => Ok((out, notes)),
    }
}

fn verify_one(dir: &Path, d: &Descriptor, files: &[&Segment], all: bool) -> Finding {
    let id = d.recording_id;
    let err = |message: String| Finding {
        recording_id: id,
        error: true,
        message: format!("(recordingId={id}) ERR: {message}"),
    };
    let state = d.state();
    if !matches!(state, State::Valid | State::Invalid) {
        return Finding {
            recording_id: id,
            error: false,
            message: format!("(recordingId={id}) skipping: {state}"),
        };
    }
    let (start, stop) = (d.start_position, d.stop_position);
    if start < 0 {
        return err(format!("Negative startPosition={start}"));
    }
    if start % FRAME_ALIGN != 0 {
        return err(format!("Non-aligned startPosition={start}"));
    }
    if stop != NULL_POSITION {
        if stop < start {
            return err(format!(
                "Invariant violation stopPosition={stop} is before startPosition={start}"
            ));
        }
        if stop % FRAME_ALIGN != 0 {
            return err(format!("Non-aligned stopPosition={stop}"));
        }
    }
    let (term, segment) = match lengths(d) {
        Ok(l) => l,
        Err(e) => return err(e),
    };
    let max = files.iter().max_by_key(|s| s.base_position);
    let (computed, straddle) = match max {
        None => (start, None),
        Some(m) => {
            let max_position = m.base_position.saturating_add(segment - 1);
            if start > max_position || stop > max_position {
                return err(format!(
                    "Invariant violation: startPosition={start} and/or stopPosition={stop} exceed max segment file position={max_position}"
                ));
            }
            match stop_in(dir, d, m, term, segment) {
                Ok(found) => found,
                Err(e) => return err(e),
            }
        }
    };
    if let Some(m) = max {
        let check: Vec<&&Segment> = if all { files.iter().collect() } else { vec![m] };
        for s in check {
            if let Err((file, why)) = check_segment(dir, d, s, term, segment) {
                return Finding {
                    recording_id: id,
                    error: true,
                    message: format!("(recordingId={id}, file={file}) ERR: {why}"),
                };
            }
        }
    }
    let mut message = format!("(recordingId={id}) OK");
    if computed != stop {
        let _ = write!(
            message,
            " (stop position {stop} in the catalogue, the data ends at {computed}: Java's verify would write {computed})"
        );
    }
    if let Some(note) = straddle {
        let _ = write!(message, " ({note})");
    }
    if state == State::Invalid && !files.is_empty() {
        message.push_str(" (INVALID in the catalogue: Java's verify would mark it VALID)");
    }
    Finding {
        recording_id: id,
        error: false,
        message,
    }
}

/// Where the data of the last segment `m` ends (`Catalog.computeStopPosition`),
/// or why it cannot be read, with a note when the last frame straddles a page
/// with an empty page after the straddle. Java's verify then asks whether to
/// truncate the file there, and prints OK either way: it marks nothing INVALID.
fn stop_in(
    dir: &Path,
    d: &Descriptor,
    m: &Segment,
    term: i64,
    segment: i64,
) -> Result<(i64, Option<String>), String> {
    let start = d.start_position;
    let start_term_offset = start & (term - 1);
    let start_term_base = start - start_term_offset;
    let mut offset = if m.base_position == start_term_base {
        start_term_offset
    } else {
        0
    };
    let path = dir.join(&m.file);
    let (file, len) = open_read_only(&path).map_err(|e| e.to_string())?;
    let limit = i64::try_from(len).unwrap_or(i64::MAX).min(segment);
    let mut last: Option<(i64, i64)> = None;
    while offset < limit {
        let at = u64::try_from(offset).unwrap_or(0);
        if at + 4 > len {
            break;
        }
        let mut l = [0_u8; 4];
        file.read_exact_at(&mut l, at)
            .map_err(|e| format!("{}: {e}", m.file))?;
        let length = i32::from_le_bytes(l);
        if length <= 0 {
            break;
        }
        let aligned = i64::from(length).saturating_add(FRAME_ALIGN - 1) & !(FRAME_ALIGN - 1);
        last = Some((offset, aligned));
        offset = offset.saturating_add(aligned);
    }
    let straddle = last.and_then(|(at, aligned)| {
        let straddles = at / PAGE != (at + aligned - 1) / PAGE;
        (straddles && !pages_after_straddle_hold_data(&file, at, aligned, len)).then(|| {
            format!(
                "the last fragment of {} straddles a page boundary with no data after it: Java's verify asks whether to truncate the file at offset {at}",
                clean(&path.display().to_string())
            )
        })
    });
    let stop = (m.base_position.saturating_add(offset.min(limit))).max(start);
    Ok((stop, straddle))
}

/// `Catalog.hasDataInAllPagesAfterStraddle`: every page the fragment reaches
/// after its first holds a non-zero byte.
fn pages_after_straddle_hold_data(file: &File, at: i64, aligned: i64, len: u64) -> bool {
    let end = at.saturating_add(aligned);
    let mut page = (at / PAGE + 1) * PAGE;
    while page < end {
        let stop = (page + PAGE).min(end);
        let size = u64::try_from(stop - page).unwrap_or(0);
        let from = u64::try_from(page).unwrap_or(0);
        if from + size > len {
            return false;
        }
        let mut b = vec![0_u8; usize::try_from(size).unwrap_or(0)];
        if file.read_exact_at(&mut b, from).is_err() || b.iter().all(|&x| x == 0) {
            return false;
        }
        page += PAGE;
    }
    true
}

/// `ArchiveTool.isInvalidSegmentFile`: every frame header in segment `s`
/// carries the term offset, term id and stream id its position implies. The
/// error is the file's path and what is wrong with it.
fn check_segment(
    dir: &Path,
    d: &Descriptor,
    s: &Segment,
    term: i64,
    segment: i64,
) -> Result<(), (String, String)> {
    let path = dir.join(&s.file);
    let shown = path.display().to_string();
    let (file, len) = open_read_only(&path).map_err(|e| (shown.clone(), e.to_string()))?;
    let limit = u64::try_from(segment).unwrap_or(0).min(len);
    let start = d.start_position;
    let start_term_offset = start & (term - 1);
    let start_term_base = start - start_term_offset;
    let bits = term.trailing_zeros();
    let mut offset = if s.base_position == start_term_base {
        u64::try_from(start_term_offset).unwrap_or(0)
    } else {
        0
    };
    let mut position = s
        .base_position
        .saturating_add(i64::try_from(offset).unwrap_or(0));
    loop {
        let mut h = [0_u8; 32];
        if offset + FRAME_HEADER > len || file.read_exact_at(&mut h, offset).is_err() {
            return Err((shown, "failed to read fragment header".into()));
        }
        let frame_length = i32_at(&h, 0);
        if frame_length == 0 {
            return Ok(());
        }
        #[allow(clippy::cast_possible_truncation)] // Aeron's term id arithmetic wraps
        let term_id = ((position >> bits) as i32).wrapping_add(d.initial_term_id);
        let term_offset = i32::try_from(position & (term - 1)).unwrap_or(-1);
        let (got_offset, got_term, got_stream) = (i32_at(&h, 8), i32_at(&h, 20), i32_at(&h, 16));
        if got_offset != term_offset || got_term != term_id || got_stream != d.stream_id {
            return Err((
                shown,
                format!(
                    "fragment termOffset={got_offset} (expected={term_offset}), termId={got_term} (expected={term_id}), streamId={got_stream} (expected={})",
                    d.stream_id
                ),
            ));
        }
        let aligned = u64::try_from(
            i64::from(frame_length).saturating_add(FRAME_ALIGN - 1) & !(FRAME_ALIGN - 1),
        )
        .unwrap_or(0);
        if aligned < FRAME_HEADER || offset + aligned > len {
            return Err((
                shown,
                format!(
                    "failed to read {} byte(s) of data at offset {}",
                    aligned.saturating_sub(FRAME_HEADER),
                    offset + FRAME_HEADER
                ),
            ));
        }
        offset += aligned;
        position = position.saturating_add(i64::try_from(aligned).unwrap_or(0));
        if offset >= limit {
            return Ok(());
        }
    }
}

/// Free and total bytes of the file system holding `dir`, for the caller.
///
/// # Errors
///
/// [`DirError::File`] when the file system cannot be asked.
pub fn free_space(dir: &Path) -> Result<(u64, u64), DirError> {
    let s = crate::tap::retry_bounded(|| rustix::fs::statvfs(dir))
        .map_err(|e| bad(&dir.display().to_string(), std::io::Error::from(e)))?;
    Ok((
        s.f_bavail.saturating_mul(s.f_frsize),
        s.f_blocks.saturating_mul(s.f_frsize),
    ))
}

/// The recordings table's columns: name, width and whether it is right-aligned.
///
/// Each width is the longest its field can print, so a row is printed the
/// moment its entry is read (the table never holds the catalogue).
pub const RECORDING_COLUMNS: [(&str, usize, bool); 11] = [
    ("recording", 20, true),
    ("state", 10, false),
    ("stream", 11, true),
    ("session", 11, true),
    ("start pos", 20, true),
    ("stop pos", 20, true),
    ("bytes", 20, true),
    ("started (UTC)", 23, false),
    ("stopped (UTC)", 23, false),
    ("source", 24, false),
    ("channel", 0, false),
];

/// One line of a fixed-width table: each cell [`clean`]ed and padded to its
/// column's width, the last left as it is.
#[must_use]
pub fn fixed_line<S: AsRef<str>>(columns: &[(&str, usize, bool)], cells: &[S]) -> String {
    fixed_line_with(columns, cells, |_, cell| cell.to_owned())
}

/// [`fixed_line`] with each cleaned cell (column index, text) passed through
/// `dress`.
///
/// `dress` may add colour: the padding is computed from the plain text and
/// kept outside what `dress` returns, so a dressed line aligns like a plain one.
#[must_use]
pub fn fixed_line_with<S: AsRef<str>>(
    columns: &[(&str, usize, bool)],
    cells: &[S],
    dress: impl Fn(usize, &str) -> String,
) -> String {
    let mut out = String::new();
    for (i, (cell, &(_, width, right))) in cells.iter().zip(columns).enumerate() {
        let cell = clean(cell.as_ref());
        let fill = " ".repeat(width.saturating_sub(cell.chars().count()));
        let shown = dress(i, &cell);
        if i > 0 {
            out.push_str("  ");
        }
        if i + 1 == columns.len() {
            out.push_str(&shown);
        } else if right {
            out.push_str(&fill);
            out.push_str(&shown);
        } else {
            out.push_str(&shown);
            out.push_str(&fill);
        }
    }
    out.trim_end().to_owned()
}

/// A fixed-width table's header line.
#[must_use]
pub fn fixed_header(columns: &[(&str, usize, bool)]) -> String {
    let names: Vec<&str> = columns.iter().map(|c| c.0).collect();
    fixed_line(columns, &names)
}

fn time_cell(ms: i64) -> String {
    if ms == NULL_POSITION {
        "-".into()
    } else {
        crate::tables::utc(ms)
    }
}

fn position_cell(p: i64) -> String {
    if p == NULL_POSITION {
        "-".into()
    } else {
        p.to_string()
    }
}

/// A descriptor's cells, in [`RECORDING_COLUMNS`] order.
#[must_use]
pub fn recording_cells(d: &Descriptor) -> Vec<String> {
    vec![
        d.recording_id.to_string(),
        d.state().to_string(),
        d.stream_id.to_string(),
        d.session_id.to_string(),
        d.start_position.to_string(),
        position_cell(d.stop_position),
        d.recorded().map_or_else(|| "-".into(), |b| b.to_string()),
        time_cell(d.start_timestamp),
        time_cell(d.stop_timestamp),
        d.source_identity.clone(),
        d.original_channel.clone(),
    ]
}

/// A descriptor as one line of the recordings table.
#[must_use]
pub fn recording_row(d: &Descriptor) -> String {
    fixed_line(&RECORDING_COLUMNS, &recording_cells(d))
}

/// The segments table's columns.
pub const SEGMENT_COLUMNS: [(&str, usize, bool); 5] = [
    ("recording", 20, true),
    ("base position", 20, true),
    ("length", 20, true),
    ("on disk", 20, true),
    ("file", 0, false),
];

/// A segment as one line of the segments table.
#[must_use]
pub fn segment_row(s: &Segment) -> String {
    fixed_line(
        &SEGMENT_COLUMNS,
        &[
            s.recording_id.to_string(),
            s.base_position.to_string(),
            s.length.to_string(),
            s.allocated.to_string(),
            s.file.clone(),
        ],
    )
}

/// The dump's frame columns.
pub const FRAME_COLUMNS: [(&str, usize, bool); 9] = [
    ("position", 20, true),
    ("frame length", 12, true),
    ("kind", 20, false),
    ("term offset", 11, true),
    ("term id", 11, true),
    ("session", 11, true),
    ("stream", 11, true),
    ("reserved", 20, true),
    ("payload (hex)", 0, false),
];

/// A frame as one line of the dump.
#[must_use]
pub fn frame_row(f: &RecordedFrame) -> String {
    let mut payload = hex_string(&f.payload);
    if f.payload.len() < f.payload_length {
        let _ = write!(payload, " .. ({} bytes)", f.payload_length);
    }
    fixed_line(
        &FRAME_COLUMNS,
        &[
            f.position.to_string(),
            f.frame_length.to_string(),
            f.kind(),
            f.term_offset.to_string(),
            f.term_id.to_string(),
            f.session_id.to_string(),
            f.stream_id.to_string(),
            f.reserved_value.to_string(),
            payload,
        ],
    )
}

/// The catalogue header and mark file as `field`/`value` rows, every value
/// [`clean`]ed.
#[must_use]
pub fn mark_fields(mark: Option<&Mark>, catalog: Option<&Catalog>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(c) = catalog {
        out.push(("catalogue".into(), c.path().to_owned()));
        out.push(("catalogue version".into(), semver(c.header.version)));
        out.push(("catalogue capacity".into(), c.capacity.to_string()));
        out.push((
            "next recording id".into(),
            c.header.next_recording_id.to_string(),
        ));
    }
    if let Some(m) = mark {
        let path = if m.linked {
            format!("{} (named by {MARK_LINK_FILE})", m.path)
        } else {
            m.path.clone()
        };
        out.push(("mark file".into(), path));
        out.push(("archive version".into(), semver(m.version)));
        out.push(("pid".into(), m.pid.to_string()));
        out.push((
            "archive id".into(),
            m.archive_id.map_or_else(|| "-".into(), |a| a.to_string()),
        ));
        out.push(("started (UTC)".into(), time_cell(m.start_timestamp)));
        out.push(("activity (UTC)".into(), time_cell(m.activity_timestamp)));
        out.push((
            "control".into(),
            format!("{} stream {}", m.control_channel, m.control_stream_id),
        ));
        out.push((
            "local control".into(),
            format!(
                "{} stream {}",
                m.local_control_channel, m.local_control_stream_id
            ),
        ));
        out.push((
            "events".into(),
            format!("{} stream {}", m.events_channel, m.events_stream_id),
        ));
        out.push(("aeron dir".into(), m.aeron_directory.clone()));
    }
    out.into_iter().map(|(k, v)| (k, clean(&v))).collect()
}

/// One read of the archive volume for C5: what each recording's segment
/// files hold and the volume's free space, at a time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DiskRead {
    /// When it was read, ms since the epoch.
    pub taken_ms: i64,
    /// Free bytes on the volume (for an unprivileged writer).
    pub free_bytes: u64,
    /// The volume's size.
    pub total_bytes: u64,
    /// Each recording's use, then segment files of no entry (id -1).
    pub recordings: Vec<DiskUse>,
}

/// One recording's disk use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DiskUse {
    /// Recording id (-1 for segment files no catalogue entry names).
    pub recording_id: i64,
    /// Stream id (-1 when unknown).
    pub stream_id: i32,
    /// Segment files.
    pub segments: u64,
    /// Recorded bytes (stop minus start), `None` while recording.
    pub recorded: Option<i64>,
    /// Bytes allocated to its segment files.
    pub on_disk: u64,
}

/// Read the archive volume for C5.
///
/// # Errors
///
/// [`DirError`] when the catalogue, the segment listing or the volume
/// cannot be read.
pub fn disk_read(
    dir: &Path,
    catalog: &Catalog,
    now_ms: i64,
) -> Result<(DiskRead, Vec<String>), DirError> {
    let (segs, notes) = segments(dir)?;
    let mut by_id: BTreeMap<i64, DiskUse> = BTreeMap::new();
    for entry in catalog.entries() {
        let d = entry?;
        by_id.insert(
            d.recording_id,
            DiskUse {
                recording_id: d.recording_id,
                stream_id: d.stream_id,
                segments: 0,
                recorded: d.recorded(),
                on_disk: 0,
            },
        );
    }
    let mut orphans = DiskUse {
        recording_id: -1,
        stream_id: -1,
        ..DiskUse::default()
    };
    for s in &segs {
        let u = by_id.get_mut(&s.recording_id).unwrap_or(&mut orphans);
        u.segments += 1;
        u.on_disk = u.on_disk.saturating_add(s.allocated);
    }
    let (free_bytes, total_bytes) = free_space(dir)?;
    let mut recordings: Vec<DiskUse> = by_id.into_values().collect();
    if orphans.segments > 0 {
        recordings.push(orphans);
    }
    Ok((
        DiskRead {
            taken_ms: now_ms,
            free_bytes,
            total_bytes,
            recordings,
        },
        notes,
    ))
}

/// One row of C5.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct DiskRow {
    /// `volume`, `stream N`, `recording N` or `segments of no entry`.
    pub what: String,
    /// Recordings counted.
    pub recordings: u64,
    /// Segment files.
    pub segments: u64,
    /// Recorded bytes (`None` when one of them is still recording).
    pub recorded: Option<i64>,
    /// Bytes allocated on disk.
    pub on_disk: u64,
    /// Free bytes on the volume.
    pub free: Option<u64>,
    /// The volume's size.
    pub size: Option<u64>,
    /// Growth of the bytes on disk per second, between two reads.
    pub growth_per_s: Option<f64>,
    /// Free bytes divided by the growth, when it grows.
    pub seconds_until_full: Option<u64>,
}

/// C5 as rows: the volume (free, size, bytes on disk, growth per second
/// between `before` and `now`, time until full), then each stream, then each
/// recording.
#[must_use]
pub fn disk_rows(now: &DiskRead, before: Option<&DiskRead>) -> Vec<DiskRow> {
    let total = |r: &DiskRead| {
        r.recordings
            .iter()
            .map(|u| u.on_disk)
            .fold(0_u64, u64::saturating_add)
    };
    #[allow(clippy::cast_precision_loss)] // a rate for display
    let growth = before.and_then(|b| {
        let dt = now.taken_ms.saturating_sub(b.taken_ms);
        (dt > 0).then(|| (total(now) as f64 - total(b) as f64) * 1000.0 / dt as f64)
    });
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // a time for display; positive by the filter
    let until_full = growth
        .filter(|g| *g > 0.0)
        .map(|g| (now.free_bytes as f64 / g) as u64);
    let entries = || now.recordings.iter().filter(|u| u.recording_id >= 0);
    let mut rows = vec![DiskRow {
        what: "volume".into(),
        recordings: entries().count() as u64,
        segments: now.recordings.iter().map(|u| u.segments).sum(),
        recorded: None,
        on_disk: total(now),
        free: Some(now.free_bytes),
        size: Some(now.total_bytes),
        growth_per_s: growth,
        seconds_until_full: until_full,
    }];
    let mut streams: BTreeMap<i32, DiskRow> = BTreeMap::new();
    for u in entries() {
        let r = streams.entry(u.stream_id).or_insert_with(|| DiskRow {
            what: format!("stream {}", u.stream_id),
            recorded: Some(0),
            ..DiskRow::default()
        });
        r.recordings += 1;
        r.segments += u.segments;
        r.on_disk = r.on_disk.saturating_add(u.on_disk);
        r.recorded = r.recorded.zip(u.recorded).map(|(a, b)| a.saturating_add(b));
    }
    rows.extend(streams.into_values());
    rows.extend(now.recordings.iter().map(|u| DiskRow {
        what: if u.recording_id < 0 {
            "segments of no entry".into()
        } else {
            format!("recording {}", u.recording_id)
        },
        recordings: u64::from(u.recording_id >= 0),
        segments: u.segments,
        recorded: u.recorded,
        on_disk: u.on_disk,
        ..DiskRow::default()
    }));
    rows
}

/// C5's columns.
pub const DISK_COLUMNS: [(&str, usize, bool); 9] = [
    ("what", 28, false),
    ("recordings", 10, true),
    ("segments", 10, true),
    ("recorded", 20, true),
    ("on disk", 20, true),
    ("free", 20, true),
    ("size", 20, true),
    ("growth B/s", 14, true),
    ("until full", 0, false),
];

/// A C5 row as a table line.
#[must_use]
pub fn disk_line(r: &DiskRow) -> String {
    let opt = |v: Option<String>| v.unwrap_or_else(|| "-".into());
    fixed_line(
        &DISK_COLUMNS,
        &[
            r.what.clone(),
            r.recordings.to_string(),
            r.segments.to_string(),
            opt(r.recorded.map(|v| v.to_string())),
            r.on_disk.to_string(),
            opt(r.free.map(|v| v.to_string())),
            opt(r.size.map(|v| v.to_string())),
            opt(r.growth_per_s.map(|g| format!("{g:.0}"))),
            opt(r.seconds_until_full.map(duration)),
        ],
    )
}

/// The most entries the Archive dir tab holds; the status line says when
/// there are more (`archive-dir` prints them all).
pub const MAX_TAB_ROWS: usize = 100_000;

/// The Archive dir tab as read now: every entry with its bytes on disk.
///
/// Also a status line (catalogue, archive pid, the volume's free space,
/// growth since `before`, time until full), and the disk read to pass as
/// `before` next time.
#[must_use]
pub fn dir_tab(
    dir: &Path,
    before: Option<&DiskRead>,
    now_ms: i64,
) -> (crate::tables::Table, String, Option<DiskRead>) {
    let mut columns: Vec<&'static str> = RECORDING_COLUMNS.iter().map(|c| c.0).collect();
    let mut numeric: Vec<bool> = RECORDING_COLUMNS.iter().map(|c| c.2).collect();
    columns.push("on disk");
    numeric.push(true);
    let mut table = crate::tables::Table {
        columns,
        numeric,
        rows: Vec::new(),
    };
    let catalog = match Catalog::open(dir) {
        Ok(c) => c,
        Err(e) => return (table, e.to_string(), None),
    };
    let (disk, disk_error) = match disk_read(dir, &catalog, now_ms) {
        Ok((d, _)) => (Some(d), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let on_disk_by_id: BTreeMap<i64, u64> = disk.as_ref().map_or_else(BTreeMap::new, |r| {
        r.recordings
            .iter()
            .map(|u| (u.recording_id, u.on_disk))
            .collect()
    });
    let mut more = false;
    let mut failed = None;
    for entry in catalog.entries() {
        match entry {
            Ok(d) if table.rows.len() < MAX_TAB_ROWS => {
                let on_disk = on_disk_by_id
                    .get(&d.recording_id)
                    .map_or_else(|| "-".into(), u64::to_string);
                let mut cells: Vec<String> = recording_cells(&d).iter().map(|c| clean(c)).collect();
                cells.push(on_disk);
                table.rows.push(cells);
            }
            Ok(_) => {
                more = true;
                break;
            }
            Err(e) => {
                failed = Some(e.to_string());
                break;
            }
        }
    }
    let (pid, mark_error) = match Mark::open(dir) {
        Ok(m) => (m.pid.to_string(), None),
        Err(e) => ("-".into(), Some(e.to_string())),
    };
    let mut status = format!(
        "archive dir {}  pid {pid}  {} entries",
        dir.display(),
        table.rows.len()
    );
    if more {
        let _ = write!(status, " (the first {MAX_TAB_ROWS})");
    }
    if let Some(d) = &disk
        && let Some(v) = disk_rows(d, before).first()
    {
        let _ = write!(
            status,
            "  free {} of {}",
            bytes(v.free.unwrap_or(0)),
            bytes(v.size.unwrap_or(0))
        );
        if let Some(g) = v.growth_per_s {
            let _ = write!(status, "  growth {g:.0} B/s");
        }
        if let Some(t) = v.seconds_until_full {
            let _ = write!(status, "  full in {}", duration(t));
        }
    }
    if let Some(e) = mark_error {
        let _ = write!(status, "  mark file: {e}");
    }
    if let Some(e) = disk_error {
        let _ = write!(status, "  disk: {e}");
    }
    if let Some(e) = failed {
        let _ = write!(status, "  {e}");
    }
    (table, clean(&status), disk)
}

/// `n` bytes in the largest unit (powers of 1024) that leaves at least 1:
/// `512 B`, `1.5 KiB`, `830.6 GiB`.
#[must_use]
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut unit = 0;
    #[allow(clippy::cast_precision_loss)] // a size for display
    let mut v = n as f64;
    while v >= 1024.0 && unit + 1 < UNITS.len() {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

/// `secs` as `1d 2h`, `3h 4m`, `5m 6s` or `7s`.
#[must_use]
pub fn duration(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}
