//! bashkit's `FileSystem` as host calls: the same requests guest code makes, answered by the host
//! from the sandbox's VFS (and checked there).

use std::io::{Error as IoError, ErrorKind as IoKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bashkit::{DirEntry, FileSystem, FileSystemExt, FileType, Metadata, async_trait};
use trapezium_ipc::{Call, CallError, ErrorCode, FileKind, Reply, WriteMode, decode_dir};

use crate::Link;

type Result<T> = bashkit::Result<T>;

pub(crate) struct HostFs {
    link: Link,
}

impl HostFs {
    pub(crate) fn new(link: Link) -> Self {
        Self { link }
    }

    fn call(&self, call: Call, body: Vec<u8>) -> Result<(Reply, Vec<u8>)> {
        self.link
            .call(move |host| host.call(call, &body))
            .ok_or_else(|| IoError::other("the sandbox filesystem is not available"))?
            .map_err(io_error)
    }

    fn done(&self, call: Call, body: Vec<u8>) -> Result<()> {
        match self.call(call, body)? {
            (Reply::Done {}, _) => Ok(()),
            (other, _) => Err(unexpected(&other)),
        }
    }

    fn stat_path(&self, path: String) -> Result<Metadata> {
        let executable = is_package_bin(&path);
        match self.call(Call::Stat { path }, Vec::new())? {
            (
                Reply::Stat {
                    file_kind,
                    size,
                    mtime_ms,
                },
                _,
            ) => Ok(metadata(file_kind, size, mtime_ms, executable)),
            (other, _) => Err(unexpected(&other)),
        }
    }
}

fn path_str(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| IoError::new(IoKind::InvalidInput, "path is not UTF-8").into())
}

fn unexpected(reply: &Reply) -> bashkit::Error {
    IoError::other(format!("unexpected reply from the host: {reply:?}")).into()
}

fn io_error(e: CallError) -> bashkit::Error {
    let kind = match e.code {
        ErrorCode::NotFound => IoKind::NotFound,
        ErrorCode::NotADirectory => IoKind::NotADirectory,
        ErrorCode::IsADirectory => IoKind::IsADirectory,
        ErrorCode::AlreadyExists => IoKind::AlreadyExists,
        ErrorCode::NotEmpty => IoKind::DirectoryNotEmpty,
        ErrorCode::NameTooLong => IoKind::InvalidFilename,
        ErrorCode::NoSpace => IoKind::StorageFull,
        ErrorCode::NetworkDenied => IoKind::PermissionDenied,
        ErrorCode::Network => IoKind::Other,
        ErrorCode::Invalid | ErrorCode::Module => IoKind::InvalidInput,
    };
    IoError::new(kind, e.message).into()
}

/// Whether `path` is in a `node_modules/.bin` directory: the commands npm installs. The VFS has
/// no permission bits, and these are the files the shell must find on `PATH` and run.
fn is_package_bin(path: &str) -> bool {
    std::path::Path::new(path)
        .parent()
        .is_some_and(|dir| dir.ends_with("node_modules/.bin"))
}

fn metadata(kind: FileKind, size: u64, mtime_ms: u64, executable: bool) -> Metadata {
    let time = UNIX_EPOCH + Duration::from_millis(mtime_ms);
    let (file_type, mode) = match kind {
        FileKind::File if executable => (FileType::File, 0o755),
        FileKind::File => (FileType::File, 0o644),
        FileKind::Dir => (FileType::Directory, 0o755),
    };
    Metadata {
        file_type,
        size,
        mode,
        modified: time,
        created: time,
        ..Metadata::default()
    }
}

#[async_trait]
impl FileSystemExt for HostFs {}

#[async_trait]
impl FileSystem for HostFs {
    async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        match self.call(
            Call::ReadFile {
                path: path_str(path)?,
            },
            Vec::new(),
        )? {
            (Reply::File {}, body) => Ok(body),
            (other, _) => Err(unexpected(&other)),
        }
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let call = Call::WriteFile {
            path: path_str(path)?,
            mode: WriteMode::Truncate,
        };
        self.done(call, content.to_vec())
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let call = Call::WriteFile {
            path: path_str(path)?,
            mode: WriteMode::Append,
        };
        self.done(call, content.to_vec())
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        let call = Call::Mkdir {
            path: path_str(path)?,
            recursive,
        };
        self.done(call, Vec::new())
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        let path = path_str(path)?;
        if recursive {
            return self.done(Call::RemoveAll { path }, Vec::new());
        }
        let call = if self.stat_path(path.clone())?.file_type == FileType::Directory {
            Call::Rmdir { path }
        } else {
            Call::Unlink { path }
        };
        self.done(call, Vec::new())
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        self.stat_path(path_str(path)?)
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        let dir = path_str(path)?;
        let body = match self.call(Call::ReadDir { path: dir.clone() }, Vec::new())? {
            (Reply::Dir {}, body) => body,
            (other, _) => return Err(unexpected(&other)),
        };
        let base = dir.trim_end_matches('/');
        decode_dir(&body)
            .into_iter()
            .map(|(_, name)| {
                let metadata = self.stat_path(format!("{base}/{name}"))?;
                Ok(DirEntry { name, metadata })
            })
            .collect()
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        match self.call(
            Call::Stat {
                path: path_str(path)?,
            },
            Vec::new(),
        ) {
            Ok(_) => Ok(true),
            Err(bashkit::Error::Io(e)) if e.kind() == IoKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let call = Call::Rename {
            from: path_str(from)?,
            to: path_str(to)?,
        };
        self.done(call, Vec::new())
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        let bytes = self.read_file(from).await?;
        self.write_file(to, &bytes).await
    }

    async fn symlink(&self, _target: &Path, _link: &Path) -> Result<()> {
        Err(IoError::new(IoKind::Unsupported, "symbolic links aren't supported").into())
    }

    async fn read_link(&self, _path: &Path) -> Result<PathBuf> {
        Err(IoError::new(IoKind::InvalidInput, "not a symbolic link").into())
    }

    async fn chmod(&self, path: &Path, _mode: u32) -> Result<()> {
        // The VFS has no permission bits; succeed for paths that exist.
        self.stat(path).await.map(|_| ())
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
        let mtime_ms = time
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let call = Call::SetTimes {
            path: path_str(path)?,
            mtime_ms,
        };
        self.done(call, Vec::new())
    }
}
