//! A read-only, in-memory store of engine assets (Pyodide's files, guest modules).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// Something that serves engine assets by path. The engine calls this for every asset read and
/// module load: in-process from [`Assets`], or over IPC from inside a locked-down worker.
pub trait AssetSource {
    /// The bytes of `path`, or `None` if there is no such asset.
    fn read(&self, path: &str) -> Option<Arc<[u8]>>;
}

impl AssetSource for Assets {
    fn read(&self, path: &str) -> Option<Arc<[u8]>> {
        self.get(path).cloned()
    }
}

/// Read-only files the engine may read, keyed by absolute virtual path (`/assets/pyodide/...`).
///
/// The host fills this before the engine starts. Guests can read assets but never write them, and no
/// asset path maps to a host path.
#[derive(Clone, Debug)]
pub struct Assets {
    files: Arc<BTreeMap<String, Arc<[u8]>>>,
    cwd: String,
}

impl Assets {
    /// An empty store whose working directory is `/`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            files: Arc::default(),
            cwd: "/".into(),
        }
    }

    /// Set the directory that relative asset paths resolve against (like a d8 shell's cwd).
    pub fn set_cwd(&mut self, dir: &str) {
        self.cwd = format!("{}/", dir.trim_end_matches('/'));
    }

    /// Add (or replace) a file. `path` must be absolute.
    pub fn insert(&mut self, path: impl Into<String>, bytes: impl Into<Arc<[u8]>>) {
        let path = path.into();
        debug_assert!(path.starts_with('/'), "asset paths are absolute");
        Arc::make_mut(&mut self.files).insert(path, bytes.into());
    }

    /// Add every regular file directly inside `dir` under the virtual directory `prefix`.
    /// Runs on the host before the engine starts.
    ///
    /// # Errors
    ///
    /// Any error reading `dir` or its files.
    pub fn insert_dir(&mut self, prefix: &str, dir: &Path) -> std::io::Result<()> {
        let prefix = prefix.trim_end_matches('/');
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                self.insert(format!("{prefix}/{name}"), std::fs::read(entry.path())?);
            }
        }
        Ok(())
    }

    /// The bytes of `path`, if present. Relative paths resolve against the working directory.
    pub fn get(&self, path: &str) -> Option<&Arc<[u8]>> {
        if path.starts_with('/') {
            self.files.get(path)
        } else {
            self.files.get(&format!("{}{path}", self.cwd))
        }
    }

    /// Total size of all assets in bytes.
    pub fn total_bytes(&self) -> usize {
        self.files.values().map(|b| b.len()).sum()
    }
}

impl Default for Assets {
    fn default() -> Self {
        Self::new()
    }
}
