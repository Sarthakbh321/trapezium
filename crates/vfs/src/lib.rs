//! The trapezium virtual filesystem: an in-memory tree of directories and files.
//!
//! Paths are absolute and `/`-separated. `.` and `..` are resolved lexically (`..` at the root stays
//! at the root), so no path can name anything outside the tree. There are no symlinks yet.
//!
//! A [`Vfs`] is cheap to clone: clones share storage until one of them is written to. That lets a
//! reader (the module resolver, say) hold a consistent snapshot while the sandbox keeps changing.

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
}

/// One entry of [`Vfs::read_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
enum Entry {
    Dir,
    File(Arc<[u8]>),
}

/// An in-memory filesystem. The root `/` always exists.
#[derive(Clone, Debug)]
pub struct Vfs {
    /// Keyed by normalized absolute path. Every ancestor of an entry is a `Dir` entry.
    entries: Arc<BTreeMap<String, Entry>>,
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
/// [`VfsError::InvalidPath`] if `path` isn't absolute or contains a NUL byte.
pub fn normalize(path: &str) -> Result<String, VfsError> {
    if !path.starts_with('/') || path.contains('\0') {
        return Err(VfsError::InvalidPath(path.to_owned()));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    Ok(format!("/{}", parts.join("/")))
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
    /// An empty filesystem containing only `/`.
    #[must_use]
    pub fn new() -> Self {
        let mut entries = BTreeMap::new();
        entries.insert("/".to_owned(), Entry::Dir);
        Self {
            entries: Arc::new(entries),
        }
    }

    /// Create `path` and any missing parents. Succeeds if it's already a directory.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotADirectory`] if `path` or one of its ancestors is a file.
    pub fn create_dir_all(&mut self, path: &str) -> Result<(), VfsError> {
        let path = normalize(path)?;
        let mut missing = Vec::new();
        let mut cur = Some(path.as_str());
        while let Some(p) = cur {
            match self.entries.get(p) {
                Some(Entry::Dir) => break,
                Some(Entry::File(_)) => return Err(VfsError::NotADirectory(p.to_owned())),
                None => missing.push(p.to_owned()),
            }
            cur = parent(p);
        }
        let entries = Arc::make_mut(&mut self.entries);
        for p in missing {
            entries.insert(p, Entry::Dir);
        }
        Ok(())
    }

    /// Create or replace the file at `path`. Its parent directory must exist.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`] if the parent doesn't exist, [`VfsError::NotADirectory`] if it's a
    /// file, [`VfsError::IsADirectory`] if `path` is a directory.
    pub fn write(&mut self, path: &str, bytes: impl Into<Arc<[u8]>>) -> Result<(), VfsError> {
        let path = normalize(path)?;
        let Some(dir) = parent(&path) else {
            return Err(VfsError::IsADirectory(path));
        };
        match self.entries.get(dir) {
            Some(Entry::Dir) => {}
            Some(Entry::File(_)) => return Err(VfsError::NotADirectory(dir.to_owned())),
            None => return Err(VfsError::NotFound(dir.to_owned())),
        }
        if let Some(Entry::Dir) = self.entries.get(&path) {
            return Err(VfsError::IsADirectory(path));
        }
        Arc::make_mut(&mut self.entries).insert(path, Entry::File(bytes.into()));
        Ok(())
    }

    /// The contents of the file at `path`.
    ///
    /// # Errors
    ///
    /// [`VfsError::NotFound`], or [`VfsError::IsADirectory`].
    pub fn read(&self, path: &str) -> Result<Arc<[u8]>, VfsError> {
        let path = normalize(path)?;
        match self.entries.get(&path) {
            Some(Entry::File(bytes)) => Ok(Arc::clone(bytes)),
            Some(Entry::Dir) => Err(VfsError::IsADirectory(path)),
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
            Some(Entry::File(bytes)) => Ok(Metadata {
                kind: Kind::File,
                len: bytes.len() as u64,
            }),
            Some(Entry::Dir) => Ok(Metadata {
                kind: Kind::Dir,
                len: 0,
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
            Some(Entry::Dir) => {}
            Some(Entry::File(_)) => return Err(VfsError::NotADirectory(path)),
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
                        Entry::Dir => Kind::Dir,
                        Entry::File(_) => Kind::File,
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
        entries.retain(|p, _| !p.starts_with(&prefix));
        entries.remove(&path);
        entries.insert("/".to_owned(), Entry::Dir);
        Ok(())
    }

    /// Total size of all files, in bytes.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.entries
            .values()
            .map(|e| match e {
                Entry::File(b) => b.len() as u64,
                Entry::Dir => 0,
            })
            .sum()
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
                len: 2
            }
        );
        assert_eq!(fs.total_bytes(), 3);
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
}
