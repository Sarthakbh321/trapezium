//! The host folders `import_file` may read from and `save_file` may write to. Everything here runs
//! in the host process on the host's real disk, so each path is checked against the folders after
//! symlinks are resolved, and only regular files are opened.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Which host folders the tools may touch. Empty by default: no host access at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostAccess {
    /// Folders `import_file` may read from, resolved.
    read: Vec<PathBuf>,
    /// The folder `save_file` writes into, resolved.
    output: Option<PathBuf>,
}

/// A folder given to [`HostAccess::new`] that can't be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostAccessError {
    #[error("{0} isn't a folder")]
    NotAFolder(PathBuf),
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
}

impl HostAccess {
    /// Allow reading from the folders in `read` (and everything under them) and writing into
    /// `output`. Each must be an existing folder; symlinks to folders are resolved here, once.
    ///
    /// # Errors
    ///
    /// A folder that doesn't exist or isn't a folder.
    pub fn new<P: AsRef<Path>>(
        read: impl IntoIterator<Item = P>,
        output: Option<P>,
    ) -> Result<Self, HostAccessError> {
        let read = read
            .into_iter()
            .map(|p| folder(p.as_ref()))
            .collect::<Result<_, _>>()?;
        let output = output.map(|p| folder(p.as_ref())).transpose()?;
        Ok(Self { read, output })
    }

    /// The folders `import_file` may read from.
    #[must_use]
    pub fn read_folders(&self) -> &[PathBuf] {
        &self.read
    }

    /// The folder `save_file` writes into.
    #[must_use]
    pub fn output_folder(&self) -> Option<&Path> {
        self.output.as_deref()
    }

    /// The file `path` names, if it's inside a read folder once symlinks are resolved. `~` is the
    /// home folder; a relative path is relative to the first read folder.
    pub(crate) fn readable(&self, path: &str) -> Result<PathBuf, String> {
        let first = self
            .read
            .first()
            .ok_or_else(|| "no host folders are allowed".to_owned())?;
        let given = expand_home(path);
        let joined = if given.is_absolute() {
            given
        } else {
            first.join(given)
        };
        let resolved = joined.canonicalize().map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => format!("{} doesn't exist on the host", joined.display()),
            _ => format!("{}: {e}", joined.display()),
        })?;
        if !self.read.iter().any(|root| resolved.starts_with(root)) {
            return Err(format!(
                "{} is outside the folders this server may read from ({})",
                resolved.display(),
                list(&self.read)
            ));
        }
        Ok(resolved)
    }

    /// Where `name` goes in the output folder. `name` is a relative path without `..`; missing
    /// folders on the way are created, and a symlink on the way is refused, so the file can't land
    /// outside the output folder.
    pub(crate) fn writable(&self, name: &str, overwrite: bool) -> Result<PathBuf, String> {
        let root = self
            .output
            .as_ref()
            .ok_or_else(|| "no output folder is set".to_owned())?;
        let relative = Path::new(name);
        if name.is_empty()
            || !relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(format!(
                "{name:?} must be a relative path inside the output folder, without \"..\""
            ));
        }
        let mut dir = root.clone();
        let mut parts = relative.components().peekable();
        while let Some(part) = parts.next() {
            let next = dir.join(part);
            if parts.peek().is_none() {
                return match std::fs::symlink_metadata(&next) {
                    Ok(meta) if meta.is_file() && overwrite => Ok(next),
                    Ok(meta) if meta.is_file() => Err(format!(
                        "{} already exists; set overwrite to replace it",
                        next.display()
                    )),
                    Ok(_) => Err(format!(
                        "{} exists and isn't a regular file",
                        next.display()
                    )),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(next),
                    Err(e) => Err(format!("{}: {e}", next.display())),
                };
            }
            match std::fs::symlink_metadata(&next) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => {
                    return Err(format!(
                        "{} isn't a folder (symlinks aren't followed)",
                        next.display()
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::create_dir(&next)
                    .map_err(|e| format!("couldn't create {}: {e}", next.display()))?,
                Err(e) => return Err(format!("{}: {e}", next.display())),
            }
            dir = next;
        }
        Err(format!("{name:?} names no file"))
    }
}

/// Open `path` for reading if it is a regular file, without following a symlink or blocking on a
/// FIFO swapped in since it was resolved. Returns the file and its size.
pub(crate) fn open_regular(path: &Path) -> Result<(File, u64), String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .map_err(|e| format!("couldn't open {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "{} isn't a regular file; only files can be imported",
            path.display()
        ));
    }
    Ok((file, meta.len()))
}

/// Write `bytes` to `dest` through a temporary file next to it, so a failure leaves nothing
/// half-written. Without `overwrite`, an existing `dest` is never replaced, even one created since
/// it was checked.
pub(crate) fn write_atomically(dest: &Path, bytes: &[u8], overwrite: bool) -> Result<(), String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = dest.parent().ok_or_else(|| "no parent folder".to_owned())?;
    let name = dest
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let temp = dir.join(format!(
        ".{name}.{}-{}.trapezium-partial",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()));
    let placed = written.and_then(|()| {
        if overwrite {
            std::fs::rename(&temp, dest)
        } else {
            // A hard link fails if `dest` exists, where a rename would replace it.
            std::fs::hard_link(&temp, dest).and_then(|()| std::fs::remove_file(&temp))
        }
    });
    placed.map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        match e.kind() {
            io::ErrorKind::AlreadyExists => format!(
                "{} already exists; set overwrite to replace it",
                dest.display()
            ),
            _ => format!("couldn't write {}: {e}", dest.display()),
        }
    })
}

fn folder(path: &Path) -> Result<PathBuf, HostAccessError> {
    let resolved = expand_home(&path.to_string_lossy())
        .canonicalize()
        .map_err(|e| HostAccessError::Io {
            path: path.to_owned(),
            message: e.to_string(),
        })?;
    if !resolved.is_dir() {
        return Err(HostAccessError::NotAFolder(path.to_owned()));
    }
    Ok(resolved)
}

fn expand_home(path: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (path.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

fn list(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn access(read: &Path, output: &Path) -> HostAccess {
        HostAccess::new([read], Some(output)).unwrap()
    }

    #[test]
    fn folders_must_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("f");
        std::fs::write(&file, "x").unwrap();
        assert!(matches!(
            HostAccess::new([&file], None),
            Err(HostAccessError::NotAFolder(_))
        ));
        assert!(matches!(
            HostAccess::new([&tmp.path().join("missing")], None),
            Err(HostAccessError::Io { .. })
        ));
    }

    #[test]
    fn reads_stay_inside_allowed_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let allowed = tmp.path().join("allowed");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(allowed.join("sub")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(allowed.join("sub/a.txt"), "a").unwrap();
        std::fs::write(outside.join("secret"), "s").unwrap();
        symlink(outside.join("secret"), allowed.join("link")).unwrap();
        let host = access(&allowed, &tmp.path().join("allowed"));

        let ok = host.readable("sub/a.txt").unwrap();
        assert!(ok.ends_with("sub/a.txt"));
        assert_eq!(
            host.readable(&allowed.join("sub/a.txt").to_string_lossy())
                .unwrap(),
            ok
        );
        // A symlink out, `..` out, and an absolute path elsewhere are all refused.
        assert!(host.readable("link").unwrap_err().contains("outside"));
        assert!(
            host.readable("../outside/secret")
                .unwrap_err()
                .contains("outside")
        );
        assert!(
            host.readable(&outside.join("secret").to_string_lossy())
                .unwrap_err()
                .contains("outside")
        );
        assert!(host.readable("nope").unwrap_err().contains("doesn't exist"));
        assert!(
            HostAccess::default()
                .readable("a")
                .unwrap_err()
                .contains("no host folders")
        );
    }

    #[test]
    fn special_files_are_not_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        // Opening a FIFO for reading would block forever without O_NONBLOCK.
        assert!(open_regular(&fifo).unwrap_err().contains("regular file"));
        assert!(open_regular(tmp.path()).is_err());
        let file = tmp.path().join("f");
        std::fs::write(&file, "hello").unwrap();
        assert_eq!(open_regular(&file).unwrap().1, 5);
        symlink(&file, tmp.path().join("link")).unwrap();
        assert!(open_regular(&tmp.path().join("link")).is_err());
    }

    #[test]
    fn writes_stay_inside_the_output_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&out).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, out.join("escape")).unwrap();
        let host = access(tmp.path(), &out);

        let dest = host.writable("reports/q1.pdf", false).unwrap();
        assert!(dest.starts_with(out.canonicalize().unwrap()));
        assert!(out.join("reports").is_dir());
        for bad in ["../x", "/etc/passwd", "a/../../x", "", "."] {
            assert!(host.writable(bad, false).is_err(), "{bad}");
        }
        assert!(
            host.writable("escape/x", false)
                .unwrap_err()
                .contains("symlinks")
        );
        assert!(
            !elsewhere.join("x").exists() && std::fs::read_dir(&elsewhere).unwrap().count() == 0
        );
        assert!(host.writable("escape", true).is_err());
        assert!(
            HostAccess::default()
                .writable("a", false)
                .unwrap_err()
                .contains("no output")
        );
    }

    #[test]
    fn atomic_writes_never_clobber_by_default() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("a.txt");
        write_atomically(&dest, b"one", false).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"one");
        assert!(
            write_atomically(&dest, b"two", false)
                .unwrap_err()
                .contains("already exists")
        );
        assert_eq!(std::fs::read(&dest).unwrap(), b"one");
        write_atomically(&dest, b"three", true).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"three");
        // No temporary files are left behind.
        let names: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a.txt"]);
    }
}
