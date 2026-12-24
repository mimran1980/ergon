//! Schemas found without flags: the directory `ERGON_SCHEMA_DIR` names.
//!
//! When no `--schema` is given, the `*.xml` files of that directory, and of
//! its `aeron/` directory, are the schemas. An explicit `--schema` always
//! wins, and a directory that cannot be used is a warning, never an error.
//!
//! The directory is read with bounds: a few files, each of a bounded size and
//! all of them together of a bounded total (8 MiB, far below the 256 MiB a pod
//! is given, because parsing takes many times the size of the text), looked
//! for in two directories only, so a wrong value (`/`, a data directory)
//! cannot make the tool read much. Each file is read once, through a reader
//! that stops at the bound, so a file that grows while it is read is cut and
//! skipped. Links are followed, because a Kubernetes `ConfigMap` volume is
//! made of them; only regular files are read, so a FIFO or a device named
//! `*.xml` is skipped, never waited for. A schema is one file: an
//! `xi:include` in it is not followed.

use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// The environment variable that names the schema directory.
pub const ENV: &str = "ERGON_SCHEMA_DIR";

/// The most schema files read from it.
pub const MAX_FILES: usize = 64;

/// The largest schema file read, in bytes.
pub const MAX_FILE_BYTES: u64 = 4 << 20;

/// The most schema text read in all, in bytes: 8 MiB, which holds a 1 MiB
/// `ConfigMap` eight times over and is a small part of a pod's memory limit
/// (the `DaemonSet`'s is 256 MiB).
pub const MAX_TOTAL_BYTES: u64 = 8 << 20;

/// The most directory entries looked at in each of its two directories.
const MAX_ENTRIES: usize = 4096;

/// Where the schemas of a run come from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    /// The schema sources to load: the `--schema` values, or the files found
    /// under `ERGON_SCHEMA_DIR`.
    pub sources: Vec<String>,
    /// The directory the files were found in, when they came from the
    /// environment.
    pub dir: Option<PathBuf>,
    /// One line for the screen when the schemas came from the environment:
    /// `schemas: DIR from ERGON_SCHEMA_DIR, N files`. It counts the files
    /// found; the caller makes it again with [`label`] once it knows how many
    /// loaded.
    pub label: Option<String>,
    /// What was skipped or why nothing was loaded, one line each.
    pub warnings: Vec<String>,
}

/// The line that says where the schemas came from: `files` of them, found
/// in `dir`.
#[must_use]
pub fn label(dir: &Path, files: usize) -> String {
    format!("schemas: {} from {ENV}, {files} files", dir.display())
}

/// The text of the schema file `file`, at most `room` bytes of it.
///
/// Never more than [`MAX_FILE_BYTES`]: a regular file, opened without waiting,
/// and read through a reader that stops at the bound, so a file that changed
/// since it was listed cannot be read whole.
///
/// # Errors
///
/// Why it was not read: not a regular file, over the file limit or the
/// total's `room`, not UTF-8, or an I/O error.
pub fn read(file: &Path, room: u64) -> Result<String, String> {
    use rustix::fs::{Mode, OFlags};
    // Read-only, and without waiting: a FIFO swapped in since the listing
    // must not block the open.
    let fd = rustix::fs::open(
        file,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    let handle = std::fs::File::from(fd);
    if !handle.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular file".into());
    }
    let limit = MAX_FILE_BYTES.min(room);
    let mut text = String::new();
    let got = handle
        .take(limit.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if u64::try_from(got).unwrap_or(u64::MAX) > limit {
        return Err(if room < MAX_FILE_BYTES {
            format!(
                "the schemas would be over {} MiB in all",
                MAX_TOTAL_BYTES >> 20
            )
        } else {
            format!("over the {MAX_FILE_BYTES} byte limit")
        });
    }
    Ok(text)
}

/// The schemas to load: `explicit` (the `--schema` values) when there are any,
/// else what `env` (the value of `ERGON_SCHEMA_DIR`) names.
#[must_use]
pub fn resolve(explicit: &[String], env: Option<&OsStr>) -> Resolved {
    if !explicit.is_empty() {
        return Resolved {
            sources: explicit.to_vec(),
            ..Resolved::default()
        };
    }
    env.filter(|v| !v.is_empty())
        .map_or_else(Resolved::default, |dir| scan(Path::new(dir)))
}

/// The schema files under `dir` and `dir/aeron`, with the line that names
/// them.
#[must_use]
pub fn scan(dir: &Path) -> Resolved {
    let mut found = Resolved::default();
    let mut files: Vec<PathBuf> = Vec::new();
    for sub in [dir.to_path_buf(), dir.join("aeron")] {
        match list(&sub) {
            Ok((mut more, cut)) => {
                if cut {
                    found.warnings.push(format!(
                        "{}: only the first {MAX_ENTRIES} entries were looked at",
                        sub.display()
                    ));
                }
                files.append(&mut more);
            }
            // The `aeron/` directory is optional.
            Err(_) if sub != dir => {}
            Err(why) => {
                found.warnings.push(format!(
                    "{ENV}={}: {why}; no schemas loaded from it",
                    dir.display()
                ));
                return found;
            }
        }
    }
    if files.len() > MAX_FILES {
        found.warnings.push(format!(
            "{ENV}={}: {} schema files, only the first {MAX_FILES} are loaded",
            dir.display(),
            files.len()
        ));
        files.truncate(MAX_FILES);
    }
    let mut total = 0_u64;
    for file in files {
        match usable(&file) {
            Ok(len) if total.saturating_add(len) > MAX_TOTAL_BYTES => {
                found.warnings.push(format!(
                    "{}: {len} bytes would make the schemas over {} MiB in all; skipped",
                    file.display(),
                    MAX_TOTAL_BYTES >> 20
                ));
            }
            Ok(len) => {
                total += len;
                found.sources.push(file.display().to_string());
            }
            Err(why) => found
                .warnings
                .push(format!("{}: {why}; skipped", file.display())),
        }
    }
    if found.sources.is_empty() {
        found.warnings.push(format!(
            "{ENV}={}: no usable *.xml schema file in it; no schemas loaded from it",
            dir.display()
        ));
    } else {
        found.label = Some(label(dir, found.sources.len()));
        found.dir = Some(dir.to_path_buf());
    }
    found
}

/// The `*.xml` entries of `dir` (not hidden ones: a `ConfigMap` volume keeps
/// every file a second time under `..data`), sorted, from at most
/// [`MAX_ENTRIES`] entries looked at (chosen before the cut, not after it),
/// and whether there were more.
pub(crate) fn list(dir: &Path) -> Result<(Vec<PathBuf>, bool), String> {
    let mut entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read it: {e}"))?;
    let mut files: Vec<PathBuf> = entries
        .by_ref()
        .take(MAX_ENTRIES)
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|x| x.eq_ignore_ascii_case("xml"))
                && !p
                    .file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|n| n.starts_with('.'))
        })
        .collect();
    files.sort();
    Ok((files, entries.next().is_some()))
}

/// The size of `file` when it is a regular file of a size worth reading.
fn usable(file: &Path) -> Result<u64, String> {
    let meta = std::fs::metadata(file).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{} bytes, over the {MAX_FILE_BYTES} limit",
            meta.len()
        ));
    }
    Ok(meta.len())
}
