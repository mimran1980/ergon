//! Bounded, deterministic schema discovery and file reads.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use crate::CatalogueError;

const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 4096;
/// Maximum SBE roots considered for loading over a directory scan.
pub const MAX_SCHEMAS: usize = 64;
const MAX_PATTERN_BYTES: usize = 256;
/// Maximum bytes read for one file.
pub const MAX_FILE_BYTES: u64 = 4 << 20;
/// Maximum schema text considered for loading over a directory scan.
pub const MAX_SCHEMA_BYTES: u64 = 8 << 20;
/// Maximum XML bytes read over a directory scan, including unrelated files.
pub const MAX_DISCOVERY_BYTES: u64 = 32 << 20;

/// Collect all candidates within the limits before choosing their load order.
pub fn candidates(
    dir: &Path,
    recursive: bool,
    pattern: Option<&str>,
) -> Result<Vec<PathBuf>, CatalogueError> {
    if pattern.is_some_and(|p| {
        p.is_empty() || p.len() > MAX_PATTERN_BYTES || p.contains(std::path::is_separator)
    }) {
        return Err(unsupported(
            dir,
            "the glob must be a non-empty basename pattern of at most 256 bytes",
        ));
    }
    let mut directories = vec![(dir.to_path_buf(), 1)];
    let mut files = Vec::new();
    let mut entries_seen = 0;
    while let Some((parent, depth)) = directories.pop() {
        for entry in std::fs::read_dir(&parent).map_err(|e| io(&parent, e))? {
            entries_seen += 1;
            if entries_seen > MAX_ENTRIES {
                return Err(unsupported(
                    dir,
                    format!("{MAX_ENTRIES} entry limit exceeded"),
                ));
            }
            let entry = entry.map_err(|e| io(&parent, e))?;
            if is_volume_copy(&entry.file_name()) {
                continue;
            }
            let path = entry.path();
            if entry.file_type().map_err(|e| io(&path, e))?.is_dir() || shows_volume_folder(&path) {
                if recursive {
                    if depth == MAX_DEPTH {
                        return Err(unsupported(
                            dir,
                            format!("{MAX_DEPTH} directory level limit exceeded"),
                        ));
                    }
                    directories.push((path, depth + 1));
                }
            } else if matches_name(&path, pattern) {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// A Kubernetes volume (a `ConfigMap` mount, say) keeps its files under
/// `..data` and `..<timestamp>` and shows each through a visible link. A scan
/// that enters those reads every file again.
pub fn is_volume_copy(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"..")
}

/// A volume shows a subfolder (`items` paths) as a link into `..data`. It is
/// the one folder link a scan enters: what it leads to stays inside the volume
/// and is skipped under its own name, so nothing is read twice.
fn shows_volume_folder(path: &Path) -> bool {
    std::fs::read_link(path).is_ok_and(|to| {
        matches!(to.components().next(), Some(Component::Normal(first)) if is_volume_copy(first))
    }) && path.is_dir()
}

fn matches_name(path: &Path, pattern: Option<&str>) -> bool {
    pattern.map_or_else(
        || {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
        },
        |pattern| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| matches_glob(name, pattern))
        },
    )
}

/// Keep one retry point at the latest star, so consecutive stars and
/// repeated literals take at most pattern length times name length.
fn matches_glob(mut name: &str, mut pattern: &str) -> bool {
    let mut star: Option<(&str, &str)> = None;
    while let Some(c) = name.chars().next() {
        if let Some(rest) = pattern.strip_prefix('*') {
            star = Some((name, rest));
            pattern = rest;
        } else if let Some(next) = pattern.chars().next().filter(|&p| p == '?' || p == c) {
            pattern = &pattern[next.len_utf8()..];
            name = &name[c.len_utf8()..];
        } else if let Some((retry, rest)) = star
            && let Some(first) = retry.chars().next()
        {
            name = &retry[first.len_utf8()..];
            pattern = rest;
            star = Some((name, rest));
        } else {
            return false;
        }
    }
    pattern.bytes().all(|b| b == b'*')
}

/// A scanned directory, held open so that no read can leave it.
pub struct Root {
    #[cfg(unix)]
    handle: std::os::fd::OwnedFd,
    path: PathBuf,
}

impl Root {
    pub fn open(dir: &Path) -> Result<Self, CatalogueError> {
        let path = dir.canonicalize().map_err(|e| io(dir, e))?;
        #[cfg(unix)]
        let handle = open(&path, true).map_err(|e| io(dir, e))?.into();
        Ok(Self {
            #[cfg(unix)]
            handle,
            path,
        })
    }

    /// [`read`] one scanned entry. A link is followed only while it stays in
    /// the directory, as a Kubernetes `ConfigMap` mount's `name -> ..data/name`
    /// does. Errors name `file`, not where it leads.
    pub fn read(&self, file: &Path, room: &mut u64) -> Result<String, CatalogueError> {
        let target = file.canonicalize().map_err(|e| io(file, e))?;
        let inside = target
            .strip_prefix(&self.path)
            .map_err(|_| unsupported(file, "the link leaves the scanned directory"))?;
        let opened = self.open_beneath(inside).map_err(|e| io(file, e))?;
        read_open(opened, file, room)
    }

    /// Open component by component from the held handle, following no link, so
    /// a directory swapped after the check above cannot redirect the read.
    #[cfg(unix)]
    fn open_beneath(&self, inside: &Path) -> std::io::Result<File> {
        use rustix::fs::{Mode, OFlags, openat};
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut dir = self.handle.try_clone()?;
        let mut names = inside.components().peekable();
        while let Some(name) = names.next() {
            if names.peek().is_none() {
                let flags = flags | OFlags::NONBLOCK;
                return Ok(File::from(openat(
                    &dir,
                    name.as_os_str(),
                    flags,
                    Mode::empty(),
                )?));
            }
            let flags = flags | OFlags::DIRECTORY;
            dir = openat(&dir, name.as_os_str(), flags, Mode::empty())?;
        }
        Err(std::io::ErrorKind::IsADirectory.into())
    }

    #[cfg(not(unix))]
    fn open_beneath(&self, inside: &Path) -> std::io::Result<File> {
        open(&self.path.join(inside), true)
    }
}

/// Read at most the smaller of the file and remaining discovery limits, plus
/// one byte to detect growth. Charge the bytes read even if they are invalid XML.
pub fn read(path: &Path, room: &mut u64, no_follow: bool) -> Result<String, CatalogueError> {
    let file = open(path, no_follow).map_err(|e| io(path, e))?;
    read_open(file, path, room)
}

fn read_open(file: File, path: &Path, room: &mut u64) -> Result<String, CatalogueError> {
    let meta = file.metadata().map_err(|e| io(path, e))?;
    if !meta.is_file() {
        return Err(unsupported(path, "expected a regular schema file"));
    }
    let limit = MAX_FILE_BYTES.min(*room);
    let reason = if *room < MAX_FILE_BYTES {
        "32 MiB XML discovery byte limit exceeded (use --glob to narrow the scan)"
    } else {
        "4 MiB per-file byte limit exceeded"
    };
    if meta.len() > limit {
        return Err(unsupported(path, reason));
    }
    let mut bytes = Vec::new();
    let result = file.take(limit + 1).read_to_end(&mut bytes);
    let read = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    *room = room.saturating_sub(read);
    result.map_err(|e| io(path, e))?;
    if read > limit {
        return Err(unsupported(path, reason));
    }
    String::from_utf8(bytes).map_err(|_| unsupported(path, "schema must be UTF-8"))
}

#[cfg(unix)]
fn open(path: &Path, no_follow: bool) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    if no_follow {
        flags |= OFlags::NOFOLLOW;
    }
    Ok(File::from(rustix::fs::open(path, flags, Mode::empty())?))
}

#[cfg(not(unix))]
fn open(path: &Path, no_follow: bool) -> std::io::Result<File> {
    if no_follow && std::fs::symlink_metadata(path)?.is_symlink() {
        return Err(std::io::Error::other("schema symlink"));
    }
    File::open(path)
}

fn io(path: &Path, source: std::io::Error) -> CatalogueError {
    CatalogueError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn unsupported(path: &Path, reason: impl Into<String>) -> CatalogueError {
    CatalogueError::Unsupported {
        name: path.display().to_string(),
        reason: reason.into(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Path, Root};

    /// The walk from the held directory follows no link, so a directory swapped
    /// for one after the containment check cannot redirect a read.
    #[test]
    fn the_walk_refuses_a_linked_directory() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = std::env::temp_dir().join(format!("sbe-inspect-walk-{}", std::process::id()));
        std::fs::create_dir_all(scratch.join("real"))?;
        std::fs::write(scratch.join("real/a.xml"), "x")?;
        std::os::unix::fs::symlink("real", scratch.join("link"))?;
        let root = Root::open(&scratch)?;
        root.open_beneath(Path::new("real/a.xml"))?;
        assert!(root.open_beneath(Path::new("link/a.xml")).is_err());
        std::fs::remove_dir_all(scratch)?;
        Ok(())
    }
}
