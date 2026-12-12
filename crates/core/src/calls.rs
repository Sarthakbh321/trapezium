//! The host side of guest [`Call`]s: VFS reads and writes, Node module resolution and module
//! loading.
//!
//! The same function serves an in-process engine and a worker over IPC, so both behave the same.
//! Everything here works on the sandbox's VFS and never touches the host filesystem. Writes are
//! checked against the VFS [`Limits`](trapezium_vfs::Limits) before anything changes.

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use oxc_resolver::{FileMetadata, FileSystem, ResolveError, ResolveOptions, ResolverGeneric};
use trapezium_ipc::{
    Call, CallError, ErrorCode, FileKind, HostCalls, ModuleFormat, Reply, ResolveMode, WriteMode,
    encode_dir,
};
use trapezium_vfs::{Kind, Vfs, VfsError};

/// Node's built-in modules that guests can import, with or without the `node:` prefix: the
/// modules the engine's Node API layer serves (generated with it by packages/node-api/build.mjs).
pub static BUILTINS: LazyLock<Vec<String>> = LazyLock::new(|| {
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(include_str!(
        "../../engine/js/generated/node-builtins.json"
    ))
    .map(|modules| modules.keys().cloned().collect())
    .unwrap_or_default()
});

fn vfs_error(e: &VfsError) -> CallError {
    let code = match e {
        VfsError::NotFound(_) => ErrorCode::NotFound,
        VfsError::NotADirectory(_) => ErrorCode::NotADirectory,
        VfsError::IsADirectory(_) => ErrorCode::IsADirectory,
        VfsError::InvalidPath(_) => ErrorCode::Invalid,
        VfsError::AlreadyExists(_) => ErrorCode::AlreadyExists,
        VfsError::NotEmpty(_) => ErrorCode::NotEmpty,
        VfsError::NameTooLong(_) => ErrorCode::NameTooLong,
        VfsError::NoSpace(_) => ErrorCode::NoSpace,
    };
    CallError::new(code, e.to_string())
}

/// Answer one call against `vfs`. `body` is the data for [`Call::WriteFile`].
///
/// # Errors
///
/// The [`CallError`] the guest sees (missing files, a full filesystem, unresolvable modules, TS
/// syntax errors).
pub fn serve(vfs: &mut Vfs, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError> {
    let done = |r: Result<(), VfsError>| {
        r.map(|()| (Reply::Done {}, Vec::new()))
            .map_err(|e| vfs_error(&e))
    };
    match call {
        Call::WriteFile { path, mode } => done(match mode {
            WriteMode::Truncate => vfs.write(&path, body.to_vec()),
            WriteMode::Append => vfs.append(&path, body),
            WriteMode::CreateNew => vfs.create_new(&path, body.to_vec()),
        }),
        Call::Mkdir {
            path,
            recursive: true,
        } => done(vfs.create_dir_all(&path)),
        Call::Mkdir {
            path,
            recursive: false,
        } => done(vfs.create_dir(&path)),
        Call::Unlink { path } => done(vfs.remove_file(&path)),
        Call::Rmdir { path } => done(vfs.remove_dir(&path)),
        Call::RemoveAll { path } => done(vfs.remove_all(&path)),
        Call::Rename { from, to } => done(vfs.rename(&from, &to)),
        Call::Truncate { path, len } => done(vfs.truncate(&path, len)),
        Call::SetTimes { path, mtime_ms } => done(vfs.set_modified(&path, mtime_ms)),
        // Served by the sandbox while it runs a shell script (`Worker::shell`), never from here.
        Call::Install { .. } => Err(CallError::new(
            ErrorCode::Invalid,
            "installs are only served while a shell script runs",
        )),
        Call::Http { .. } => Err(CallError::new(
            ErrorCode::NetworkDenied,
            "no network access here",
        )),
        // Served by the sandbox, which starts a worker for each process (`Worker` serving).
        Call::Spawn { .. } => Err(CallError::new(
            ErrorCode::Invalid,
            "processes can't be started here",
        )),
        call => serve_read(vfs, call),
    }
}

/// The calls that only read.
fn serve_read(vfs: &Vfs, call: Call) -> Result<(Reply, Vec<u8>), CallError> {
    match call {
        Call::Stat { path } => {
            let meta = vfs.metadata(&path).map_err(|e| vfs_error(&e))?;
            let file_kind = match meta.kind {
                Kind::File => FileKind::File,
                Kind::Dir => FileKind::Dir,
            };
            Ok((
                Reply::Stat {
                    file_kind,
                    size: meta.len,
                    mtime_ms: meta.modified_ms,
                },
                Vec::new(),
            ))
        }
        Call::ReadFile { path } => {
            let bytes = vfs.read(&path).map_err(|e| vfs_error(&e))?;
            Ok((Reply::File {}, bytes.to_vec()))
        }
        Call::ReadDir { path } => {
            let entries = vfs.read_dir(&path).map_err(|e| vfs_error(&e))?;
            let body = encode_dir(entries.iter().map(|e| {
                let kind = match e.kind {
                    Kind::File => FileKind::File,
                    Kind::Dir => FileKind::Dir,
                };
                (kind, e.name.as_str())
            }));
            Ok((Reply::Dir {}, body))
        }
        Call::Resolve {
            specifier,
            referrer,
            mode,
        } => contained(|| resolve(vfs, &specifier, &referrer, mode))
            .map(|path| (Reply::Resolved { path }, Vec::new())),
        Call::LoadModule { path } => contained(|| load_module(vfs, &path)),
        Call::WriteFile { .. }
        | Call::Mkdir { .. }
        | Call::Unlink { .. }
        | Call::Rmdir { .. }
        | Call::RemoveAll { .. }
        | Call::Rename { .. }
        | Call::Truncate { .. }
        | Call::SetTimes { .. }
        | Call::Install { .. }
        | Call::Http { .. }
        | Call::Spawn { .. } => Err(CallError::new(ErrorCode::Invalid, "not a read")),
    }
}

/// Run third-party parsing (the resolver, `package.json`) on guest-controlled files. Guests can
/// write any file, so a panic in those crates must become an error for the guest, not take the
/// host down. Guest source is never parsed here: the worker does that (ADR 0027).
fn contained<T>(f: impl FnOnce() -> Result<T, CallError>) -> Result<T, CallError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
        Err(CallError::new(
            ErrorCode::Module,
            "internal error while resolving or loading a module",
        ))
    })
}

/// [`HostCalls`] served in-process from a VFS (engine tests, and the host's own use). Clones share
/// the filesystem, so a caller can keep one to see what the guest wrote.
#[derive(Clone, Debug, Default)]
pub struct VfsCalls {
    vfs: Rc<RefCell<Vfs>>,
}

impl VfsCalls {
    #[must_use]
    pub fn new(vfs: Vfs) -> Self {
        Self {
            vfs: Rc::new(RefCell::new(vfs)),
        }
    }

    /// A snapshot of the filesystem, including the guest's writes.
    #[must_use]
    pub fn vfs(&self) -> Vfs {
        self.vfs.borrow().clone()
    }
}

impl HostCalls for VfsCalls {
    fn call(&self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError> {
        serve(&mut self.vfs.borrow_mut(), call, body)
    }
}

/// The resolver's view of a VFS snapshot. The VFS has no symlinks, so paths are canonical.
struct ResolverFs(Vfs);

impl FileSystem for ResolverFs {
    fn new() -> Self {
        Self(Vfs::new())
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        match self.0.read(path) {
            Ok(bytes) => Ok(bytes.to_vec()),
            Err(VfsError::NotFound(_)) => Err(io::ErrorKind::NotFound.into()),
            Err(_) => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        String::from_utf8(self.read(path)?).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    fn metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        let meta = self
            .0
            .metadata(path)
            .map_err(|_| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(FileMetadata::new(
            meta.kind == Kind::File,
            meta.kind == Kind::Dir,
            false,
        ))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.metadata(path)
    }

    fn read_link(&self, _path: &Path) -> Result<PathBuf, ResolveError> {
        Err(io::Error::from(io::ErrorKind::InvalidInput).into())
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(path.to_path_buf())
    }
}

fn resolve_options(mode: ResolveMode) -> ResolveOptions {
    let condition = match mode {
        ResolveMode::Import => "import",
        ResolveMode::Require => "require",
    };
    ResolveOptions {
        condition_names: vec!["node".into(), condition.into(), "default".into()],
        // TypeScript sources may import `./x.js` for `./x.ts`, or leave the extension off.
        extensions: [".ts", ".mts", ".cts", ".js", ".mjs", ".cjs", ".json"]
            .map(String::from)
            .to_vec(),
        extension_alias: vec![
            (".js".into(), vec![".ts".into(), ".js".into()]),
            (".mjs".into(), vec![".mts".into(), ".mjs".into()]),
            (".cjs".into(), vec![".cts".into(), ".cjs".into()]),
        ],
        main_fields: vec!["main".into()],
        builtin_modules: true,
        symlinks: false,
        ..ResolveOptions::default()
    }
}

/// Resolve `specifier` from `referrer` (a module path, or a directory ending in `/`).
fn resolve(
    vfs: &Vfs,
    specifier: &str,
    referrer: &str,
    mode: ResolveMode,
) -> Result<String, CallError> {
    let bare = specifier.strip_prefix("node:").unwrap_or(specifier);
    if BUILTINS.iter().any(|b| b == bare) {
        return Ok(format!("node:{bare}"));
    }
    if specifier.starts_with("node:") {
        return Err(CallError::new(
            ErrorCode::Module,
            format!("built-in module {specifier} isn't available in the sandbox"),
        ));
    }
    let dir = if referrer.ends_with('/') {
        referrer.trim_end_matches('/').to_owned()
    } else {
        Path::new(referrer)
            .parent()
            .and_then(Path::to_str)
            .unwrap_or("/")
            .to_owned()
    };
    let dir = if dir.is_empty() { "/".to_owned() } else { dir };
    let resolver =
        ResolverGeneric::new_with_file_system(ResolverFs(vfs.clone()), resolve_options(mode));
    match resolver.resolve(&dir, specifier) {
        Ok(resolution) => resolution
            .path()
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| CallError::new(ErrorCode::Module, "resolved path isn't UTF-8")),
        Err(ResolveError::Builtin { resolved, .. }) => Err(CallError::new(
            ErrorCode::Module,
            format!("built-in module {resolved} isn't available in the sandbox"),
        )),
        Err(e) => Err(CallError::new(
            ErrorCode::Module,
            format!("Cannot find module '{specifier}' imported from {referrer}: {e}"),
        )),
    }
}

/// The nearest `package.json` `type` field above `path`: `Some(true)` for `"module"`,
/// `Some(false)` for `"commonjs"`, `None` if it has no `type` or there is no `package.json`.
fn package_is_module(vfs: &Vfs, path: &str) -> Option<bool> {
    let mut dir = Path::new(path).parent();
    while let Some(d) = dir {
        let candidate = d.join("package.json");
        if let Some(bytes) = candidate.to_str().and_then(|p| vfs.read(p).ok()) {
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            return match json.get("type").and_then(|t| t.as_str()) {
                Some("module") => Some(true),
                Some("commonjs") => Some(false),
                _ => None,
            };
        }
        dir = d.parent();
    }
    None
}

fn load_module(vfs: &Vfs, path: &str) -> Result<(Reply, Vec<u8>), CallError> {
    let bytes = vfs.read(path).map_err(|e| vfs_error(&e))?;
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let format = match ext {
        "json" => Some(ModuleFormat::Json),
        "mjs" | "mts" => Some(ModuleFormat::Esm),
        "cjs" | "cts" => Some(ModuleFormat::CommonJs),
        _ => package_is_module(vfs, path).map(|module| {
            if module {
                ModuleFormat::Esm
            } else {
                ModuleFormat::CommonJs
            }
        }),
    };
    Ok((Reply::Module { format }, bytes.to_vec()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn vfs_with(files: &[(&str, &str)]) -> Vfs {
        let mut vfs = Vfs::new();
        for (path, text) in files {
            let dir = Path::new(path).parent().and_then(Path::to_str).unwrap();
            vfs.create_dir_all(dir).unwrap();
            vfs.write(path, text.as_bytes().to_vec()).unwrap();
        }
        vfs
    }

    fn resolved(vfs: &Vfs, spec: &str, from: &str, mode: ResolveMode) -> String {
        resolve(vfs, spec, from, mode).unwrap()
    }

    #[test]
    fn resolves_like_node() {
        let vfs = vfs_with(&[
            ("/w/main.ts", ""),
            ("/w/util.ts", ""),
            (
                "/w/node_modules/dual/package.json",
                r#"{"name":"dual","exports":{".":{"import":"./esm.mjs","require":"./cjs.cjs"}}}"#,
            ),
            ("/w/node_modules/dual/esm.mjs", ""),
            ("/w/node_modules/dual/cjs.cjs", ""),
            (
                "/w/node_modules/plain/package.json",
                r#"{"name":"plain","main":"lib/index.js"}"#,
            ),
            ("/w/node_modules/plain/lib/index.js", ""),
            ("/w/node_modules/plain/lib/fp.js", ""),
        ]);
        let m = "/w/main.ts";
        assert_eq!(
            resolved(&vfs, "./util.js", m, ResolveMode::Import),
            "/w/util.ts"
        );
        assert_eq!(
            resolved(&vfs, "./util", m, ResolveMode::Import),
            "/w/util.ts"
        );
        assert_eq!(
            resolved(&vfs, "dual", m, ResolveMode::Import),
            "/w/node_modules/dual/esm.mjs"
        );
        assert_eq!(
            resolved(&vfs, "dual", m, ResolveMode::Require),
            "/w/node_modules/dual/cjs.cjs"
        );
        assert_eq!(
            resolved(&vfs, "plain", m, ResolveMode::Require),
            "/w/node_modules/plain/lib/index.js"
        );
        assert_eq!(
            resolved(&vfs, "plain/lib/fp", m, ResolveMode::Require),
            "/w/node_modules/plain/lib/fp.js"
        );
        assert_eq!(
            resolved(&vfs, "./main.ts", "/w/", ResolveMode::Import),
            "/w/main.ts"
        );
        assert_eq!(resolved(&vfs, "node:fs", m, ResolveMode::Import), "node:fs");
        assert_eq!(resolved(&vfs, "path", m, ResolveMode::Require), "node:path");
        // Every built-in the engine serves, including the stubs for capabilities it doesn't offer.
        assert_eq!(
            resolved(&vfs, "child_process", m, ResolveMode::Require),
            "node:child_process"
        );
        assert_eq!(
            resolved(&vfs, "fs/promises", m, ResolveMode::Import),
            "node:fs/promises"
        );
        let err = resolve(&vfs, "node:sqlite", m, ResolveMode::Require).unwrap_err();
        assert_eq!(err.code, ErrorCode::Module);
        let err = resolve(&vfs, "missing", m, ResolveMode::Import).unwrap_err();
        assert!(
            err.message.contains("Cannot find module 'missing'"),
            "{}",
            err.message
        );
    }

    #[test]
    fn serves_vfs_reads() {
        let mut vfs = vfs_with(&[("/d/f.txt", "hi")]);
        let vfs = &mut vfs;
        let serve = |vfs: &mut Vfs, call| serve(vfs, call, &[]);
        let (reply, body) = serve(
            vfs,
            Call::ReadFile {
                path: "/d/f.txt".into(),
            },
        )
        .unwrap();
        assert_eq!((reply, body), (Reply::File {}, b"hi".to_vec()));
        let (reply, body) = serve(vfs, Call::ReadDir { path: "/d".into() }).unwrap();
        assert_eq!(reply, Reply::Dir {});
        assert_eq!(
            trapezium_ipc::decode_dir(&body),
            vec![(FileKind::File, "f.txt".into())]
        );
        let (reply, _) = serve(vfs, Call::Stat { path: "/d".into() }).unwrap();
        assert_eq!(
            reply,
            Reply::Stat {
                file_kind: FileKind::Dir,
                size: 0,
                mtime_ms: trapezium_vfs::DEFAULT_TIME_MS
            }
        );
        let err = serve(
            vfs,
            Call::ReadFile {
                path: "/nope".into(),
            },
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        let err = serve(vfs, Call::ReadFile { path: "/d".into() }).unwrap_err();
        assert_eq!(err.code, ErrorCode::IsADirectory);
    }

    #[test]
    fn serves_vfs_writes() {
        let calls = VfsCalls::new(vfs_with(&[("/w/a.txt", "a")]));
        let ok = |call, body: &[u8]| {
            assert_eq!(
                calls.call(call, body).unwrap(),
                (Reply::Done {}, Vec::new())
            );
        };
        let write = |path: &str, mode| Call::WriteFile {
            path: path.into(),
            mode,
        };
        ok(write("/w/a.txt", WriteMode::Append), b"b");
        ok(write("/w/n.txt", WriteMode::CreateNew), b"new");
        ok(
            Call::Mkdir {
                path: "/w/x/y".into(),
                recursive: true,
            },
            b"",
        );
        ok(
            Call::Rename {
                from: "/w/n.txt".into(),
                to: "/w/x/y/m.txt".into(),
            },
            b"",
        );
        ok(
            Call::Truncate {
                path: "/w/x/y/m.txt".into(),
                len: 1,
            },
            b"",
        );
        let vfs = calls.vfs();
        assert_eq!(&*vfs.read("/w/a.txt").unwrap(), b"ab");
        assert_eq!(&*vfs.read("/w/x/y/m.txt").unwrap(), b"n");
        let code = |call| calls.call(call, b"").unwrap_err().code;
        assert_eq!(
            code(write("/w/a.txt", WriteMode::CreateNew)),
            ErrorCode::AlreadyExists
        );
        assert_eq!(
            code(Call::Mkdir {
                path: "/w/x".into(),
                recursive: false
            }),
            ErrorCode::AlreadyExists
        );
        assert_eq!(
            code(Call::Rmdir {
                path: "/w/x".into()
            }),
            ErrorCode::NotEmpty
        );
        assert_eq!(
            code(Call::Unlink {
                path: "/w/x".into()
            }),
            ErrorCode::IsADirectory
        );
        ok(
            Call::Unlink {
                path: "/w/x/y/m.txt".into(),
            },
            b"",
        );
        ok(
            Call::Rmdir {
                path: "/w/x/y".into(),
            },
            b"",
        );
        ok(Call::RemoveAll { path: "/w".into() }, b"");
        assert!(!calls.vfs().exists("/w"));
        assert_eq!(
            code(write(&format!("/{}", "n".repeat(300)), WriteMode::Truncate)),
            ErrorCode::NameTooLong
        );
    }

    #[test]
    fn writes_respect_the_limits() {
        let mut vfs = Vfs::with_limits(trapezium_vfs::Limits {
            max_bytes: 4,
            max_files: 10,
        });
        vfs.create_dir("/w").unwrap();
        let calls = VfsCalls::new(vfs);
        let call = Call::WriteFile {
            path: "/w/big".into(),
            mode: WriteMode::Truncate,
        };
        let err = calls.call(call, b"12345").unwrap_err();
        assert_eq!(err.code, ErrorCode::NoSpace);
        assert!(!calls.vfs().exists("/w/big"));
    }
}
