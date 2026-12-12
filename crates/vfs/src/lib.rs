//! The trapezium virtual filesystem: an in-memory tree of directories and files.
//!
//! Paths are absolute and `/`-separated. `.` and `..` are resolved lexically (`..` at the root stays
//! at the root), so no path can name anything outside the tree. There are no symlinks yet.
//!
//! A [`Vfs`] is cheap to clone: clones share storage until one of them is written to. That lets a
//! reader (the module resolver, say) hold a consistent snapshot while the sandbox keeps changing.
//!
//! Every write is checked against [`Limits`] before anything changes, so a guest can't use more
//! host memory than the sandbox was given.

use std::collections::BTreeMap;
use std::sync::Arc;

/// Errors from filesystem operations. Each carries the normalized path it's about.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VfsError {
    #[error("no such file or directory: {0}")]
    NotFound(String),
    #[error("not a directory: {0}")]
    NotADirectory(String),
    #[error("is a directory: {0}")]
    IsADirectory(String),
    #[error("invalid path: {0:?}")]
    InvalidPath(String),
    #[error("file exists: {0}")]
    AlreadyExists(String),
    #[error("directory not empty: {0}")]
    NotEmpty(String),
    #[error("name too long: {0:?}")]
    NameTooLong(String),
    /// A write would exceed [`Limits::max_bytes`] or [`Limits::max_files`].
    #[error("no space left in the sandbox filesystem: {0}")]
    NoSpace(String),
}

/// Longest accepted path, in bytes (Linux `PATH_MAX`).
pub const MAX_PATH: usize = 4096;
/// Longest accepted file name, in bytes (Linux `NAME_MAX`).
pub const MAX_NAME: usize = 255;

/// How much a filesystem may hold. Checked before every change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Total bytes in all files.
    pub max_bytes: u64,
    /// Files and directories, not counting `/`.
    pub max_files: u64,
}

impl Limits {
    /// No limits (host-side use and tests).
    pub const UNLIMITED: Self = Self {
        max_bytes: u64::MAX,
        max_files: u64::MAX,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::UNLIMITED
    }
}

/// What a path names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
}

/// What [`Vfs::metadata`] returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub kind: Kind,
    /// File size in bytes; 0 for directories.
    pub len: u64,
    /// Last modification, in milliseconds since the Unix epoch.
    pub modified_ms: u64,
}

/// One entry of [`Vfs::read_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub kind: Kind,
}

/// A file or directory, with its modification time in milliseconds since the Unix epoch.
#[derive(Clone, Debug)]
enum Entry {
    Dir { mtime: u64 },
    File { bytes: Arc<[u8]>, mtime: u64 },
}

impl Entry {
    fn mtime(&self) -> u64 {
        match self {
            Self::Dir { mtime } | Self::File { mtime, .. } => *mtime,
        }
    }

    fn set_mtime(&mut self, to: u64) {
        match self {
            Self::Dir { mtime } | Self::File { mtime, .. } => *mtime = to,
        }
    }
}

/// The time new entries get until the host sets one with [`Vfs::set_now`]: 2000-01-01T00:00:00Z.
/// Fixed, so a filesystem without a clock stays deterministic; after 1980, so zip writers accept it.
pub const DEFAULT_TIME_MS: u64 = 946_684_800_000;

/// An in-memory filesystem. The root `/` always exists.
#[derive(Clone, Debug)]
pub struct Vfs {
    /// Keyed by normalized absolute path. Every ancestor of an entry is a `Dir` entry.
    entries: Arc<BTreeMap<String, Entry>>,
    limits: Limits,
    /// Sum of all file sizes.
    bytes: u64,
    /// Entries other than `/`.
    nodes: u64,
    /// The time changes are stamped with (ms since the Unix epoch).
    now: u64,
}

impl Default for Vfs {
    fn default() -> Self {
        Self::new()
    }
}

/// Normalize an absolute path: collapse `//`, drop `.`, resolve `..` lexically.
///
/// # Errors
///
/// [`VfsError::InvalidPath`] if `path` isn't absolute or contains a NUL byte,
/// [`VfsError::NameTooLong`] past [`MAX_PATH`] or [`MAX_NAME`].
pub fn normalize(path: &str) -> Result<String, VfsError> {
    if !path.starts_with('/') || path.contains('\0') {
        return Err(VfsError::InvalidPath(path.to_owned()));
    }
    if path.len() > MAX_PATH {
        return Err(VfsError::NameTooLong(truncated(path)));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name if name.len() > MAX_NAME => return Err(VfsError::NameTooLong(truncated(name))),
            name => parts.push(name),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

/// Long names are cut down before they go into an error message.
fn truncated(s: &str) -> String {
    let end = (0..=s.len().min(64))
        .rev()
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(0);
    format!("{}…", &s[..end])
}

/// The parent of a normalized path (`None` for `/`).
fn parent(path: &str) -> Option<&str> {
    match path.rfind('/') {
        Some(0) if path.len() > 1 => Some("/"),
        Some(0) | None => None,
        Some(i) => Some(&path[..i]),
    }
}

/// The prefix every descendant of `dir` starts with.
fn child_prefix(dir: &str) -> String {
    if dir == "/" {
        "/".to_owned()
    } else {
        format!("{dir}/")
    }
}

impl Vfs {
    /// An empty filesystem containing only `/`, without limits.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(Limits::UNLIMITED)
    }

    /// An empty filesystem containing only `/`, holding at most `limits`.
    #[must_use]
    pub fn with_limits(limits: Limits) -> Self {
        let mut entries = BTreeMap::new();
        entries.insert(
            "/".to_owned(),
            Entry::Dir {
                mtime: DEFAULT_TIME_MS,
            },
        );
        Self {
            entries: Arc::new(entries),
            limits,
            bytes: 0,
            nodes: 0,
            now: DEFAULT_TIME_MS,
        }
    }

    /// Set the time later changes are stamped with (ms since the Unix epoch). The host calls this
    /// with its clock (a fake one in deterministic mode) before serving guest calls.
    pub fn set_now(&mut self, ms: u64) {
        self.now = ms;
    }

    /// Set the modification time of `path` (`utimes`).
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`].
    pub fn set_modified(&mut self, path: &str, ms: u64) -> Result<(), VfsError> {
        let path = normalize(path)?;
        if !self.entries.contains_key(&path) {
            return Err(VfsError::NotFound(path));
        }
        if let Some(entry) = Arc::make_mut(&mut self.entries).get_mut(&path) {
            entry.set_mtime(ms);
        }
        Ok(())
    }

    /// Stamp the directory containing `path` as modified now.
    fn touch_parent(&mut self, path: &str) {
        let now = self.now;
        if let Some(dir) = parent(path)
            && let Some(entry) = Arc::make_mut(&mut self.entries).get_mut(dir)
        {
            entry.set_mtime(now);
        }
    }

    /// The limits writes are checked against.
    #[must_use]
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Change the limits. Existing contents stay even if they exceed them; later writes that would
    /// grow past the limits fail.
    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    /// Fail with [`VfsError::NoSpace`] unless `bytes` more bytes and `nodes` more entries fit.
    fn reserve(&self, path: &str, bytes: u64, nodes: u64) -> Result<(), VfsError> {
        let over_bytes = self
            .bytes
            .checked_add(bytes)
            .is_none_or(|b| b > self.limits.max_bytes);
        let over_nodes = self
            .nodes
            .checked_add(nodes)
            .is_none_or(|n| n > self.limits.max_files);
        if (bytes > 0 && over_bytes) || (nodes > 0 && over_nodes) {
            return Err(VfsError::NoSpace(path.to_owned()));
        }
        Ok(())
    }

    /// Bytes that can still be written before [`Limits::max_bytes`].
    #[must_use]
    pub fn free_bytes(&self) -> u64 {
        self.limits.max_bytes.saturating_sub(self.bytes)
    }

    /// Fail with [`VfsError::NoSpace`] unless a new file of `bytes` at `path` would fit, before
    /// anything is read into memory for it (an installer unpacking an archive entry whose header
    /// claims any size). Conservative for a file that replaces one already there.
    ///
    /// # Errors
    ///
    /// [`VfsError::NoSpace`] past [`Limits::max_bytes`] or [`Limits::max_files`].
    pub fn ensure_room(&self, path: &str, bytes: u64) -> Result<(), VfsError> {
        self.reserve(path, bytes, 1)
    }

    /// The directory `path` must exist (for creating something inside it).
    fn require_dir(&self, path: &str) -> Result<(), VfsError> {
        match self.entries.get(path) {
            Some(Entry::Dir { .. }) => Ok(()),
            Some(Entry::File { .. }) => Err(VfsError::NotADirectory(path.to_owned())),
            None => Err(VfsError::NotFound(path.to_owned())),
        }
    }

    /// Create `path` and any missing parents. Succeeds if it's already a directory.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotADirectory`] if `path` or one of its ancestors is a file,
    /// [`VfsError::NoSpace`] past [`Limits::max_files`].
    pub fn create_dir_all(&mut self, path: &str) -> Result<(), VfsError> {
        let path = normalize(path)?;
        let mut missing = Vec::new();
        let mut cur = Some(path.as_str());
        while let Some(p) = cur {
            match self.entries.get(p) {
                Some(Entry::Dir { .. }) => break,
                Some(Entry::File { .. }) => return Err(VfsError::NotADirectory(p.to_owned())),
                None => missing.push(p.to_owned()),
            }
            cur = parent(p);
        }
        self.reserve(&path, 0, missing.len() as u64)?;
        self.nodes += missing.len() as u64;
        let now = self.now;
        let entries = Arc::make_mut(&mut self.entries);
        for p in &missing {
            entries.insert(p.clone(), Entry::Dir { mtime: now });
        }
        if let Some(top) = missing.last() {
            self.touch_parent(top);
        }
        Ok(())
    }

    /// Create the directory `path`. Its parent must exist.
    ///
    /// # Errors
    ///
    /// [`VfsError::AlreadyExists`] if anything is at `path`, [`VfsError::NotFound`] /
    /// [`VfsError::NotADirectory`] for the parent, [`VfsError::NoSpace`].
    pub fn create_dir(&mut self, path: &str) -> Result<(), VfsError> {
        let path = normalize(path)?;
        if self.entries.contains_key(&path) {
            return Err(VfsError::AlreadyExists(path));
        }
        if let Some(dir) = parent(&path) {
            self.require_dir(dir)?;
        }
        self.reserve(&path, 0, 1)?;
        self.nodes += 1;
        Arc::make_mut(&mut self.entries).insert(path.clone(), Entry::Dir { mtime: self.now });
        self.touch_parent(&path);
        Ok(())
    }

    /// Create or replace the file at `path`. Its parent directory must exist.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`] if the parent doesn't exist, [`VfsError::NotADirectory`] if it's a
    /// file, [`VfsError::IsADirectory`] if `path` is a directory, [`VfsError::NoSpace`].
    pub fn write(&mut self, path: &str, bytes: impl Into<Arc<[u8]>>) -> Result<(), VfsError> {
        let path = normalize(path)?;
        let bytes = bytes.into();
        let old = self.file_for_write(&path)?;
        let old_len = old.as_ref().map_or(0, |b| b.len() as u64);
        self.reserve(
            &path,
            (bytes.len() as u64).saturating_sub(old_len),
            u64::from(old.is_none()),
        )?;
        self.bytes = self.bytes - old_len + bytes.len() as u64;
        self.nodes += u64::from(old.is_none());
        Arc::make_mut(&mut self.entries).insert(
            path.clone(),
            Entry::File {
                bytes,
                mtime: self.now,
            },
        );
        if old.is_none() {
            self.touch_parent(&path);
        }
        Ok(())
    }

    /// Create the file at `path`, failing if anything is already there.
    ///
    /// # Errors
    ///
    /// [`VfsError::AlreadyExists`], and as [`Vfs::write`].
    pub fn create_new(&mut self, path: &str, bytes: impl Into<Arc<[u8]>>) -> Result<(), VfsError> {
        let normalized = normalize(path)?;
        if self.entries.contains_key(&normalized) {
            return Err(VfsError::AlreadyExists(normalized));
        }
        self.write(&normalized, bytes)
    }

    /// Append to the file at `path`, creating it if needed.
    ///
    /// # Errors
    ///
    /// As [`Vfs::write`].
    pub fn append(&mut self, path: &str, bytes: &[u8]) -> Result<(), VfsError> {
        let path = normalize(path)?;
        let Some(old) = self.file_for_write(&path)? else {
            return self.write(&path, bytes.to_vec());
        };
        self.reserve(&path, bytes.len() as u64, 0)?;
        let mut joined = Vec::with_capacity(old.len() + bytes.len());
        joined.extend_from_slice(&old);
        joined.extend_from_slice(bytes);
        self.write(&path, joined)
    }

    /// Resize the file at `path`, dropping bytes or zero-filling.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`], [`VfsError::IsADirectory`], [`VfsError::NoSpace`].
    pub fn truncate(&mut self, path: &str, len: u64) -> Result<(), VfsError> {
        let path = normalize(path)?;
        let old = self.read(&path)?;
        let old_len = old.len() as u64;
        if len == old_len {
            return Ok(());
        }
        self.reserve(&path, len.saturating_sub(old_len), 0)?;
        let new_len = usize::try_from(len).map_err(|_| VfsError::NoSpace(path.clone()))?;
        let mut bytes = old.to_vec();
        bytes.resize(new_len, 0);
        self.write(&path, bytes)
    }

    /// The current file at `path` (`None` if nothing is there), after checking that a file may be
    /// written there.
    fn file_for_write(&self, path: &str) -> Result<Option<Arc<[u8]>>, VfsError> {
        let Some(dir) = parent(path) else {
            return Err(VfsError::IsADirectory(path.to_owned()));
        };
        self.require_dir(dir)?;
        match self.entries.get(path) {
            Some(Entry::Dir { .. }) => Err(VfsError::IsADirectory(path.to_owned())),
            Some(Entry::File { bytes, .. }) => Ok(Some(Arc::clone(bytes))),
            None => Ok(None),
        }
    }

    /// The contents of the file at `path`.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`], or [`VfsError::IsADirectory`].
    pub fn read(&self, path: &str) -> Result<Arc<[u8]>, VfsError> {
        let path = normalize(path)?;
        match self.entries.get(&path) {
            Some(Entry::File { bytes, .. }) => Ok(Arc::clone(bytes)),
            Some(Entry::Dir { .. }) => Err(VfsError::IsADirectory(path)),
            None => Err(VfsError::NotFound(path)),
        }
    }

    /// What `path` is.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`] if nothing is there.
    pub fn metadata(&self, path: &str) -> Result<Metadata, VfsError> {
        let path = normalize(path)?;
        match self.entries.get(&path) {
            Some(entry @ Entry::File { bytes, .. }) => Ok(Metadata {
                kind: Kind::File,
                len: bytes.len() as u64,
                modified_ms: entry.mtime(),
            }),
            Some(entry @ Entry::Dir { .. }) => Ok(Metadata {
                kind: Kind::Dir,
                len: 0,
                modified_ms: entry.mtime(),
            }),
            None => Err(VfsError::NotFound(path)),
        }
    }

    /// Whether anything exists at `path`.
    #[must_use]
    pub fn exists(&self, path: &str) -> bool {
        self.metadata(path).is_ok()
    }

    /// The entries directly inside the directory `path`, sorted by name.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`], or [`VfsError::NotADirectory`].
    pub fn read_dir(&self, path: &str) -> Result<Vec<DirEntry>, VfsError> {
        let path = normalize(path)?;
        match self.entries.get(&path) {
            Some(Entry::Dir { .. }) => {}
            Some(Entry::File { .. }) => return Err(VfsError::NotADirectory(path)),
            None => return Err(VfsError::NotFound(path)),
        }
        let prefix = child_prefix(&path);
        Ok(self
            .entries
            .range(prefix.clone()..)
            .take_while(|(p, _)| p.starts_with(&prefix))
            .filter_map(|(p, entry)| {
                let name = &p[prefix.len()..];
                (!name.is_empty() && !name.contains('/')).then(|| DirEntry {
                    name: name.to_owned(),
                    kind: match entry {
                        Entry::Dir { .. } => Kind::Dir,
                        Entry::File { .. } => Kind::File,
                    },
                })
            })
            .collect())
    }

    /// Remove `path` and everything below it. Removing `/` empties the filesystem.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`] if nothing is there.
    pub fn remove_all(&mut self, path: &str) -> Result<(), VfsError> {
        let path = normalize(path)?;
        if !self.entries.contains_key(&path) {
            return Err(VfsError::NotFound(path));
        }
        let prefix = child_prefix(&path);
        let entries = Arc::make_mut(&mut self.entries);
        let (mut bytes, mut nodes) = (0, 0);
        entries.retain(|p, e| {
            let keep = !p.starts_with(&prefix) || p == "/";
            if !keep {
                bytes += entry_len(e);
                nodes += 1;
            }
            keep
        });
        if path != "/"
            && let Some(e) = entries.remove(&path)
        {
            bytes += entry_len(&e);
            nodes += 1;
        }
        self.bytes -= bytes;
        self.nodes -= nodes;
        self.touch_parent(&path);
        Ok(())
    }

    /// Remove the file at `path` (`unlink`).
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`], or [`VfsError::IsADirectory`].
    pub fn remove_file(&mut self, path: &str) -> Result<(), VfsError> {
        let path = normalize(path)?;
        match self.entries.get(&path) {
            Some(Entry::File { .. }) => self.remove_all(&path),
            Some(Entry::Dir { .. }) => Err(VfsError::IsADirectory(path)),
            None => Err(VfsError::NotFound(path)),
        }
    }

    /// Remove the empty directory at `path` (`rmdir`).
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`], [`VfsError::NotADirectory`], [`VfsError::NotEmpty`], or
    /// [`VfsError::InvalidPath`] for `/`.
    pub fn remove_dir(&mut self, path: &str) -> Result<(), VfsError> {
        let path = normalize(path)?;
        match self.entries.get(&path) {
            Some(Entry::Dir { .. }) if path == "/" => Err(VfsError::InvalidPath(path)),
            Some(Entry::Dir { .. }) if self.has_children(&path) => Err(VfsError::NotEmpty(path)),
            Some(Entry::Dir { .. }) => self.remove_all(&path),
            Some(Entry::File { .. }) => Err(VfsError::NotADirectory(path)),
            None => Err(VfsError::NotFound(path)),
        }
    }

    fn has_children(&self, dir: &str) -> bool {
        let prefix = child_prefix(dir);
        self.entries
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(p, _)| p.starts_with(&prefix))
    }

    /// Move `from` (a file, or a directory with everything below it) to `to`, like `rename(2)`:
    /// a file replaces a file, a directory replaces an empty directory.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`] for `from` or `to`'s parent, [`VfsError::IsADirectory`] /
    /// [`VfsError::NotADirectory`] when the kinds differ, [`VfsError::NotEmpty`] for a non-empty
    /// target directory, [`VfsError::InvalidPath`] to move `/` or a directory into itself.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), VfsError> {
        let from = normalize(from)?;
        let to = normalize(to)?;
        let Some(source) = self.entries.get(&from).cloned() else {
            return Err(VfsError::NotFound(from));
        };
        if from == to {
            return Ok(());
        }
        if from == "/" || to.starts_with(&child_prefix(&from)) {
            return Err(VfsError::InvalidPath(to));
        }
        let Some(dir) = parent(&to) else {
            return Err(VfsError::InvalidPath(to));
        };
        self.require_dir(dir)?;
        match (&source, self.entries.get(&to)) {
            (Entry::File { .. }, Some(Entry::Dir { .. })) => {
                return Err(VfsError::IsADirectory(to));
            }
            (Entry::Dir { .. }, Some(Entry::File { .. })) => {
                return Err(VfsError::NotADirectory(to));
            }
            (Entry::Dir { .. }, Some(Entry::Dir { .. })) if self.has_children(&to) => {
                return Err(VfsError::NotEmpty(to));
            }
            (_, Some(_)) => self.remove_all(&to)?,
            (_, None) => {}
        }
        let prefix = child_prefix(&from);
        let entries = Arc::make_mut(&mut self.entries);
        let moved: Vec<String> = entries
            .range(prefix.clone()..)
            .take_while(|(p, _)| p.starts_with(&prefix))
            .map(|(p, _)| p.clone())
            .collect();
        for old in moved {
            if let Some(entry) = entries.remove(&old) {
                entries.insert(format!("{to}/{}", &old[prefix.len()..]), entry);
            }
        }
        entries.remove(&from);
        entries.insert(to.clone(), source);
        self.touch_parent(&from);
        self.touch_parent(&to);
        Ok(())
    }

    /// Total size of all files, in bytes.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.bytes
    }

    /// Number of files and directories, not counting `/`.
    #[must_use]
    pub fn node_count(&self) -> u64 {
        self.nodes
    }
}

fn entry_len(entry: &Entry) -> u64 {
    match entry {
        Entry::File { bytes: b, .. } => b.len() as u64,
        Entry::Dir { .. } => 0,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize("/a//b/./c/").unwrap(), "/a/b/c");
        assert_eq!(normalize("/a/../../b").unwrap(), "/b");
        assert_eq!(normalize("/..").unwrap(), "/");
        assert!(normalize("relative").is_err());
        assert!(normalize("/a\0b").is_err());
    }

    #[test]
    fn writes_reads_and_lists() {
        let mut fs = Vfs::new();
        fs.create_dir_all("/w/src").unwrap();
        fs.write("/w/src/a.txt", b"hi".as_slice()).unwrap();
        fs.write("/w/b.txt", b"x".as_slice()).unwrap();
        assert_eq!(&*fs.read("/w/src/../src/a.txt").unwrap(), b"hi");
        assert_eq!(
            fs.read_dir("/w").unwrap(),
            vec![
                DirEntry {
                    name: "b.txt".into(),
                    kind: Kind::File
                },
                DirEntry {
                    name: "src".into(),
                    kind: Kind::Dir
                },
            ]
        );
        assert_eq!(fs.read_dir("/").unwrap().len(), 1);
        assert_eq!(
            fs.metadata("/w/src/a.txt").unwrap(),
            Metadata {
                kind: Kind::File,
                len: 2,
                modified_ms: DEFAULT_TIME_MS
            }
        );
        assert_eq!(fs.total_bytes(), 3);
    }

    #[test]
    fn stamps_modification_times() {
        let mut fs = Vfs::new();
        let mtime = |fs: &Vfs, p: &str| fs.metadata(p).unwrap().modified_ms;
        fs.set_now(1_000);
        fs.create_dir_all("/a/b").unwrap();
        assert_eq!(
            (mtime(&fs, "/"), mtime(&fs, "/a"), mtime(&fs, "/a/b")),
            (1_000, 1_000, 1_000)
        );
        fs.set_now(2_000);
        fs.write("/a/b/f", b"1".as_slice()).unwrap();
        assert_eq!(
            (mtime(&fs, "/a/b/f"), mtime(&fs, "/a/b"), mtime(&fs, "/a")),
            (2_000, 2_000, 1_000)
        );
        // Rewriting a file changes it, not its directory.
        fs.set_now(3_000);
        fs.append("/a/b/f", b"2").unwrap();
        assert_eq!((mtime(&fs, "/a/b/f"), mtime(&fs, "/a/b")), (3_000, 2_000));
        // Renames keep the moved entry's time and stamp both directories.
        fs.set_now(4_000);
        fs.rename("/a/b/f", "/a/g").unwrap();
        assert_eq!(
            (mtime(&fs, "/a/g"), mtime(&fs, "/a/b"), mtime(&fs, "/a")),
            (3_000, 4_000, 4_000)
        );
        fs.set_now(5_000);
        fs.remove_file("/a/g").unwrap();
        assert_eq!(mtime(&fs, "/a"), 5_000);
        fs.set_modified("/a", 42).unwrap();
        assert_eq!(mtime(&fs, "/a"), 42);
        assert_eq!(
            fs.set_modified("/nope", 1),
            Err(VfsError::NotFound("/nope".into()))
        );
    }

    #[test]
    fn reports_errors() {
        let mut fs = Vfs::new();
        assert_eq!(
            fs.write("/nope/a", b"".as_slice()),
            Err(VfsError::NotFound("/nope".into()))
        );
        fs.write("/f", b"".as_slice()).unwrap();
        assert_eq!(
            fs.write("/f/a", b"".as_slice()),
            Err(VfsError::NotADirectory("/f".into()))
        );
        assert_eq!(
            fs.create_dir_all("/f/g"),
            Err(VfsError::NotADirectory("/f".into()))
        );
        assert_eq!(fs.read("/"), Err(VfsError::IsADirectory("/".into())));
        assert_eq!(
            fs.write("/", b"".as_slice()),
            Err(VfsError::IsADirectory("/".into()))
        );
        fs.create_dir_all("/d").unwrap();
        assert_eq!(
            fs.write("/d", b"".as_slice()),
            Err(VfsError::IsADirectory("/d".into()))
        );
        assert_eq!(fs.read_dir("/f"), Err(VfsError::NotADirectory("/f".into())));
        assert_eq!(fs.read_dir("/x"), Err(VfsError::NotFound("/x".into())));
        assert!(!fs.exists("/x"));
    }

    #[test]
    fn removes_trees_without_touching_siblings() {
        let mut fs = Vfs::new();
        fs.create_dir_all("/a/b").unwrap();
        fs.create_dir_all("/ab").unwrap();
        fs.write("/a/b/c", b"1".as_slice()).unwrap();
        fs.remove_all("/a").unwrap();
        assert!(!fs.exists("/a/b/c") && !fs.exists("/a"));
        assert!(fs.exists("/ab"));
        assert_eq!(fs.remove_all("/a"), Err(VfsError::NotFound("/a".into())));
        fs.remove_all("/").unwrap();
        assert!(fs.exists("/"));
        assert!(fs.read_dir("/").unwrap().is_empty());
    }

    #[test]
    fn clones_are_snapshots() {
        let mut fs = Vfs::new();
        fs.write("/a", b"1".as_slice()).unwrap();
        let snapshot = fs.clone();
        fs.write("/a", b"2".as_slice()).unwrap();
        assert_eq!(&*snapshot.read("/a").unwrap(), b"1");
        assert_eq!(&*fs.read("/a").unwrap(), b"2");
    }

    /// The counters must always match the tree.
    fn assert_counts(fs: &Vfs) {
        let bytes: u64 = fs.entries.values().map(entry_len).sum();
        assert_eq!(fs.total_bytes(), bytes);
        assert_eq!(fs.node_count(), fs.entries.len() as u64 - 1);
    }

    #[test]
    fn creates_appends_truncates() {
        let mut fs = Vfs::new();
        fs.create_dir("/d").unwrap();
        assert_eq!(
            fs.create_dir("/d"),
            Err(VfsError::AlreadyExists("/d".into()))
        );
        assert_eq!(fs.create_dir("/x/y"), Err(VfsError::NotFound("/x".into())));
        fs.append("/d/log", b"a").unwrap();
        fs.append("/d/log", b"bc").unwrap();
        assert_eq!(&*fs.read("/d/log").unwrap(), b"abc");
        assert_eq!(
            fs.create_new("/d/log", b"".as_slice()),
            Err(VfsError::AlreadyExists("/d/log".into()))
        );
        fs.create_new("/d/new", b"n".as_slice()).unwrap();
        fs.truncate("/d/log", 1).unwrap();
        assert_eq!(&*fs.read("/d/log").unwrap(), b"a");
        fs.truncate("/d/log", 3).unwrap();
        assert_eq!(&*fs.read("/d/log").unwrap(), b"a\0\0");
        assert_eq!(
            fs.truncate("/d", 0),
            Err(VfsError::IsADirectory("/d".into()))
        );
        assert_eq!(
            fs.append("/d", b"x"),
            Err(VfsError::IsADirectory("/d".into()))
        );
        assert_counts(&fs);
    }

    #[test]
    fn removes_files_and_empty_dirs() {
        let mut fs = Vfs::new();
        fs.create_dir_all("/d/e").unwrap();
        fs.write("/d/f", b"12".as_slice()).unwrap();
        assert_eq!(
            fs.remove_file("/d"),
            Err(VfsError::IsADirectory("/d".into()))
        );
        assert_eq!(
            fs.remove_dir("/d/f"),
            Err(VfsError::NotADirectory("/d/f".into()))
        );
        assert_eq!(fs.remove_dir("/d"), Err(VfsError::NotEmpty("/d".into())));
        assert_eq!(fs.remove_dir("/"), Err(VfsError::InvalidPath("/".into())));
        assert_eq!(
            fs.remove_file("/nope"),
            Err(VfsError::NotFound("/nope".into()))
        );
        fs.remove_file("/d/f").unwrap();
        fs.remove_dir("/d/e").unwrap();
        fs.remove_dir("/d").unwrap();
        assert!(fs.read_dir("/").unwrap().is_empty());
        assert_counts(&fs);
    }

    #[test]
    fn renames_like_posix() {
        let mut fs = Vfs::new();
        fs.create_dir_all("/a/sub").unwrap();
        fs.write("/a/sub/f", b"1".as_slice()).unwrap();
        fs.write("/a/g", b"22".as_slice()).unwrap();
        fs.create_dir_all("/ab").unwrap();
        // A directory moves with everything below it; `/ab` (a sibling sharing the prefix) stays.
        fs.rename("/a", "/b").unwrap();
        assert_eq!(&*fs.read("/b/sub/f").unwrap(), b"1");
        assert!(!fs.exists("/a") && !fs.exists("/a/sub/f") && fs.exists("/ab"));
        // A file replaces a file.
        fs.write("/b/h", b"333".as_slice()).unwrap();
        fs.rename("/b/h", "/b/g").unwrap();
        assert_eq!(&*fs.read("/b/g").unwrap(), b"333");
        assert_counts(&fs);
        // Kinds must match; a directory only replaces an empty one.
        assert_eq!(
            fs.rename("/b/g", "/ab"),
            Err(VfsError::IsADirectory("/ab".into()))
        );
        assert_eq!(
            fs.rename("/ab", "/b/g"),
            Err(VfsError::NotADirectory("/b/g".into()))
        );
        assert_eq!(fs.rename("/ab", "/b"), Err(VfsError::NotEmpty("/b".into())));
        fs.create_dir("/empty").unwrap();
        fs.rename("/ab", "/empty").unwrap();
        assert!(!fs.exists("/ab") && fs.exists("/empty"));
        // Not into itself, not `/`, not to a missing parent, not from nothing.
        assert_eq!(
            fs.rename("/b", "/b/sub/x"),
            Err(VfsError::InvalidPath("/b/sub/x".into()))
        );
        assert_eq!(
            fs.rename("/", "/z"),
            Err(VfsError::InvalidPath("/z".into()))
        );
        assert_eq!(
            fs.rename("/b", "/no/x"),
            Err(VfsError::NotFound("/no".into()))
        );
        assert_eq!(
            fs.rename("/no", "/x"),
            Err(VfsError::NotFound("/no".into()))
        );
        fs.rename("/b", "/b").unwrap();
        assert_counts(&fs);
    }

    #[test]
    fn reports_room_before_anything_is_written() {
        let mut fs = Vfs::with_limits(Limits {
            max_bytes: 10,
            max_files: 2,
        });
        assert_eq!(fs.free_bytes(), 10);
        fs.write("/a", vec![0; 8]).unwrap();
        assert_eq!(fs.free_bytes(), 2);
        assert!(fs.ensure_room("/b", 2).is_ok());
        assert_eq!(fs.ensure_room("/b", 3), Err(VfsError::NoSpace("/b".into())));
        fs.write("/b", Vec::new()).unwrap();
        // No room for another file, whatever its size.
        assert_eq!(fs.ensure_room("/c", 0), Err(VfsError::NoSpace("/c".into())));
    }

    #[test]
    fn enforces_limits_before_changing_anything() {
        let mut fs = Vfs::with_limits(Limits {
            max_bytes: 10,
            max_files: 3,
        });
        fs.create_dir("/d").unwrap();
        fs.write("/d/a", vec![0; 8]).unwrap();
        assert_eq!(
            fs.write("/d/b", vec![0; 3]),
            Err(VfsError::NoSpace("/d/b".into()))
        );
        assert!(!fs.exists("/d/b"));
        // Replacing a file only counts the difference.
        fs.write("/d/a", vec![0; 10]).unwrap();
        assert_eq!(
            fs.append("/d/a", b"x"),
            Err(VfsError::NoSpace("/d/a".into()))
        );
        assert_eq!(
            fs.truncate("/d/a", 11),
            Err(VfsError::NoSpace("/d/a".into()))
        );
        fs.truncate("/d/a", 2).unwrap();
        fs.write("/d/b", vec![0; 3]).unwrap();
        // Three entries: /d, /d/a, /d/b.
        assert_eq!(fs.create_dir("/e"), Err(VfsError::NoSpace("/e".into())));
        assert_eq!(
            fs.create_dir_all("/e/f"),
            Err(VfsError::NoSpace("/e/f".into()))
        );
        assert!(!fs.exists("/e"));
        fs.remove_all("/d").unwrap();
        assert_eq!((fs.total_bytes(), fs.node_count()), (0, 0));
        fs.create_dir_all("/x/y/z").unwrap();
        assert_counts(&fs);
    }

    #[test]
    fn limits_names_and_paths() {
        let long = "n".repeat(MAX_NAME + 1);
        assert!(matches!(
            normalize(&format!("/{long}")),
            Err(VfsError::NameTooLong(_))
        ));
        assert!(normalize(&format!("/{}", "n".repeat(MAX_NAME))).is_ok());
        let deep = "/ab".repeat(MAX_PATH / 3 + 1);
        assert!(matches!(normalize(&deep), Err(VfsError::NameTooLong(_))));
        let err = normalize(&format!("/{}", "é".repeat(200))).unwrap_err();
        assert!(err.to_string().len() < 120, "{err}");
    }
}
