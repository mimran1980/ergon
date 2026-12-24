//! History (spec 8.8): the aeron directories, streams, channels and schema
//! sources used before, so they are easier to open again.
//!
//! One file, `history.json`, under the user's state directory
//! (`$XDG_STATE_HOME/ergo-aeron/`, else `~/.local/state/ergo-aeron/`, on
//! macOS too), owner-only. It is state the tool writes, not a file to edit.
//! Bounded, newest first. It holds names only: never schema text, never a
//! message, and never a URL with user information, a query or a fragment
//! (where a credential would sit). Read back, it is untrusted input: a file
//! that is corrupt, too large or unreadable is ignored with one notice, and
//! a directory that cannot be written turns history off with one notice.
//! Neither ever stops the tool.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::tables::{Table, clean};

/// Entries kept; the oldest go first.
pub const MAX_ENTRIES: usize = 200;
/// Schema sources kept per stream or channel.
pub const MAX_SCHEMAS: usize = 64;
/// The largest history file read; a larger one is ignored.
pub const MAX_FILE: u64 = 1 << 20;
/// The longest value kept (a path or a URI); a longer one is not remembered.
const MAX_VALUE: usize = 4096;

/// What an entry names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// An attached driver's aeron directory.
    AeronDir,
    /// A stream of an attached driver: `value` is its aeron directory.
    Stream,
    /// A channel URI joined in embedded mode, as typed.
    Channel,
    /// A schema source: a file, a directory or a URL.
    Schema,
    /// An archive directory read offline.
    ArchiveDir,
    /// An archive's control request channel: `stream` is its control
    /// stream id. Kept only when every parameter is an Aeron URI key
    /// ([`aeron_uri_keys_only`]), so nothing typed as a credential is stored.
    Control,
}

impl Kind {
    /// How the kind is written in tables and JSON.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::AeronDir => "aeron-dir",
            Self::Stream => "stream",
            Self::Channel => "channel",
            Self::Schema => "schema",
            Self::ArchiveDir => "archive-dir",
            Self::Control => "control",
        }
    }
}

/// The parameter keys of an Aeron 1.54.4 channel URI (`aeron_uri.h`).
const AERON_URI_KEYS: [&str; 40] = [
    "reliable",
    "ttl",
    "endpoint",
    "interface",
    "control",
    "control-mode",
    "init-term-id",
    "term-id",
    "term-offset",
    "alias",
    "term-length",
    "linger",
    "mtu",
    "sparse",
    "eos",
    "tether",
    "tags",
    "session-id",
    "group",
    "rejoin",
    "fc",
    "gtag",
    "cc",
    "ssc",
    "ats",
    "so-sndbuf",
    "so-rcvbuf",
    "so-tos",
    "rcv-wnd",
    "media-rcv-ts-offset",
    "channel-rcv-ts-offset",
    "channel-snd-ts-offset",
    "response-correlation-id",
    "nak-delay",
    "untethered-window-limit-timeout",
    "untethered-linger-timeout",
    "untethered-resting-timeout",
    "max-resend",
    "stream-id",
    "pub-wnd",
];

/// Whether `uri` is an `aeron:` URI whose every parameter key is Aeron's own.
///
/// A control channel is remembered only then: any other key might be where
/// a credential was typed, so the channel is left out.
#[must_use]
pub fn aeron_uri_keys_only(uri: &str) -> bool {
    redact(uri).1.is_empty() && uri.starts_with("aeron:")
}

/// `uri` safe to print, and the values hidden from it.
///
/// The value of every parameter whose key is not one of Aeron's (where a
/// credential might have been typed) becomes `***`. Text that echoes `uri`
/// is cleaned of the hidden values with [`hide`].
#[must_use]
pub fn redact(uri: &str) -> (String, Vec<String>) {
    let Some((head, params)) = uri.split_once('?') else {
        return (uri.to_owned(), Vec::new());
    };
    let mut hidden = Vec::new();
    let shown: Vec<String> = params
        .split('|')
        .map(|p| match p.split_once('=') {
            Some((k, _)) if AERON_URI_KEYS.contains(&k) => p.to_owned(),
            Some((k, v)) => {
                if !v.is_empty() {
                    hidden.push(v.to_owned());
                }
                format!("{k}=***")
            }
            None if p.is_empty() => String::new(),
            None => {
                hidden.push(p.to_owned());
                "***".to_owned()
            }
        })
        .collect();
    (format!("{head}?{}", shown.join("|")), hidden)
}

/// `text` with every one of `hidden` replaced by `***`.
#[must_use]
pub fn hide(text: &str, hidden: &[String]) -> String {
    hidden
        .iter()
        .fold(text.to_owned(), |t, h| t.replace(h.as_str(), "***"))
}

/// One remembered thing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// What it is.
    pub kind: Kind,
    /// The directory, URI or schema source.
    pub value: String,
    /// The stream id, for a stream or a channel.
    #[serde(default)]
    pub stream: Option<i32>,
    /// The schema sources last loaded with this stream or channel.
    #[serde(default)]
    pub schemas: Vec<String>,
    /// When it was last used, in milliseconds since the epoch.
    #[serde(default)]
    pub at_ms: i64,
}

impl Entry {
    /// Whether `self` and `other` name the same thing (when used aside).
    fn same(&self, other: &Self) -> bool {
        self.kind == other.kind && self.value == other.value && self.stream == other.stream
    }
}

/// The file as stored.
#[derive(Default, Serialize, Deserialize)]
struct File {
    entries: Vec<Entry>,
}

/// The history file's path, or `None` with neither directory.
///
/// `$XDG_STATE_HOME/ergo-aeron/history.json` when `state_home` is an
/// absolute path (the XDG rule: anything else is ignored), else
/// `$HOME/.local/state/ergo-aeron/history.json`.
#[must_use]
pub fn path_from(state_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let base = state_home
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            home.filter(|h| !h.is_empty())
                .map(|h| Path::new(h).join(".local").join("state"))
        })?;
    Some(base.join("ergo-aeron").join("history.json"))
}

/// [`path_from`] with this process's `XDG_STATE_HOME` and `HOME`.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    path_from(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Whether `value` may hold a credential: a URL with user information, a
/// query or a fragment. Such a value is never written.
fn secret(value: &str) -> bool {
    let Some((_, rest)) = value.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    authority.contains('@') || rest.contains('?') || rest.contains('#')
}

/// Whether `value` is fit to keep: short, no control character, no credential.
fn keepable(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_VALUE
        && !value.chars().any(char::is_control)
        && !secret(value)
}

/// The history: what is remembered, and the notices about the file.
#[derive(Clone, Debug, Default)]
pub struct History {
    /// Where it is saved; `None` when history is off.
    path: Option<PathBuf>,
    entries: Vec<Entry>,
    notices: Vec<String>,
    /// Something was remembered or cleared since the last write: a run that
    /// changed nothing writes nothing.
    changed: bool,
}

impl History {
    /// History that reads and writes nothing (`--no-history`).
    #[must_use]
    pub fn off() -> Self {
        Self::default()
    }

    /// Read the history at `path`. A missing file is an empty history; one
    /// that is corrupt, larger than [`MAX_FILE`] or unreadable is ignored
    /// with one notice. Never fails.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let mut history = Self {
            path: Some(path.to_path_buf()),
            ..Self::default()
        };
        match read(path) {
            Ok(entries) => history.entries = entries,
            Err(Some(why)) => history
                .notices
                .push(clean(&format!("history {} ignored: {why}", path.display()))),
            Err(None) => {}
        }
        history
    }

    /// Whether history is on (a path, and no write has failed).
    #[must_use]
    pub const fn is_on(&self) -> bool {
        self.path.is_some()
    }

    /// The entries, newest first.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// One line per problem with the file, safe to print.
    #[must_use]
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// Remember `entry` as the newest: an entry naming the same thing is
    /// replaced. A value or schema source that may hold a credential (a URL
    /// with user information, a query or a fragment), holds a control
    /// character or is very long is left out.
    pub fn remember(&mut self, mut entry: Entry) {
        if !self.is_on()
            || !keepable(&entry.value)
            || (entry.kind == Kind::Control && !aeron_uri_keys_only(&entry.value))
        {
            return;
        }
        entry.schemas.retain(|s| keepable(s));
        entry.schemas.truncate(MAX_SCHEMAS);
        self.entries.retain(|e| !e.same(&entry));
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_ENTRIES);
        self.changed = true;
    }

    /// The schema sources last used with `stream` of `value` (an aeron
    /// directory or a channel), or none.
    #[must_use]
    pub fn schemas_for(&self, kind: Kind, value: &str, stream: i32) -> &[String] {
        self.entries
            .iter()
            .find(|e| e.kind == kind && e.value == value && e.stream == Some(stream))
            .map_or(&[], |e| e.schemas.as_slice())
    }

    /// Forget everything (the file is rewritten empty on [`Self::save`]).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.changed = true;
    }

    /// Write the history, owner-only (directory 0700, file 0600), through a
    /// temporary file of its own renamed into place, so a reader never sees a
    /// torn file. Two runs saving at once: the last wins, whole (it writes
    /// what it read at its start plus its own entries). A failure turns
    /// history off for the rest of the run with one notice. Nothing is
    /// written (the file and its directory are not even made) when nothing
    /// was remembered or cleared since the history was read or last saved.
    pub fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if !self.changed {
            return;
        }
        match write(&path, &self.entries) {
            Ok(()) => self.changed = false,
            Err(e) => {
                self.path = None;
                self.notices.push(clean(&format!(
                    "history is off: cannot write {}: {e}",
                    path.display()
                )));
            }
        }
    }

    /// The entries as a table: kind, value, stream, schemas, last used.
    #[must_use]
    pub fn table(&self) -> Table {
        table(self.entries.iter())
    }

    /// The entries as JSON values, one per entry, newest first.
    #[must_use]
    pub fn json(&self) -> Vec<serde_json::Value> {
        self.entries
            .iter()
            .map(|e| {
                json!({
                    "kind": e.kind.name(),
                    "value": clean(&e.value),
                    "stream": e.stream,
                    "schemas": e.schemas.iter().map(|s| clean(s)).collect::<Vec<_>>(),
                    "at_ms": e.at_ms,
                })
            })
            .collect()
    }
}

/// Whether the schema source `source` is a path that is no longer there (a
/// URL is never called missing: it is only checked when fetched).
#[must_use]
pub fn missing(source: &str) -> bool {
    !source.contains("://") && !Path::new(source).exists()
}

/// `entries` as the history table and the picker draw them; a schema source
/// that is no longer there says `schema (missing)`.
#[must_use]
pub fn table<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Table {
    Table {
        columns: vec!["kind", "value", "stream", "schemas", "last used ms"],
        numeric: vec![false, false, true, false, true],
        rows: entries
            .into_iter()
            .map(|e| {
                vec![
                    if e.kind == Kind::Schema && missing(&e.value) {
                        "schema (missing)".to_owned()
                    } else {
                        e.kind.name().to_owned()
                    },
                    clean(&e.value),
                    e.stream.map_or_else(String::new, |s| s.to_string()),
                    clean(&e.schemas.join(" ")),
                    e.at_ms.to_string(),
                ]
            })
            .collect(),
    }
}

/// The entries in `path`; `Err(None)` when there is no file, `Err(Some)`
/// with the reason when it cannot be used.
fn read(path: &Path) -> Result<Vec<Entry>, Option<String>> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(None),
        Err(e) => return Err(Some(e.to_string())),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Some(e.to_string()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_FILE {
        return Err(Some(format!("larger than {MAX_FILE} bytes")));
    }
    let stored: File = serde_json::from_slice(&bytes).map_err(|e| Some(e.to_string()))?;
    let mut entries = stored.entries;
    entries.retain(|e| keepable(&e.value));
    entries.truncate(MAX_ENTRIES);
    Ok(entries)
}

#[cfg(unix)]
pub(crate) fn create_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
pub(crate) fn create_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// A new file at `path`, which must not exist (never followed through a
/// link, never truncated), readable by its owner only.
#[cfg(unix)]
fn create_new_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_new_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// The temporary files this process has made, to give each a name of its own.
static TEMPORARIES: AtomicU64 = AtomicU64::new(0);

/// How many names to try before giving up on a temporary file.
const TEMPORARY_TRIES: u32 = 16;

/// Write `text` to a new file beside `path` and return its name: the name
/// holds this process's id and a count, the file is created exclusively, so
/// two saves never share one and a file that is already there is never
/// touched.
fn write_temporary(path: &Path, text: &[u8]) -> std::io::Result<PathBuf> {
    for _ in 0..TEMPORARY_TRIES {
        let n = TEMPORARIES.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.{}-{n}.tmp", std::process::id()));
        let mut file = match create_new_file(&tmp) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        // The file is ours, so it is ours to remove if the write fails.
        let written = file.write_all(text).and_then(|()| file.sync_all());
        drop(file);
        return match written {
            Ok(()) => Ok(tmp),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        };
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no unused temporary file name",
    ))
}

fn write(path: &Path, entries: &[Entry]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        create_dir(dir)?;
    }
    let text = serde_json::to_vec_pretty(&File {
        entries: entries.to_vec(),
    })
    .map_err(std::io::Error::other)?;
    let tmp = write_temporary(path, &text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}
