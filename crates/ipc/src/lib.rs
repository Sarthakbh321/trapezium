//! The versioned core ⇄ worker protocol.
//!
//! A frame is `[u32 LE header_len][u32 LE body_len][header: JSON][body: bytes]`. The header is one
//! [`HostMsg`] or [`WorkerMsg`]. The body carries bulk bytes (code, asset contents) so they never pass
//! through JSON. Both lengths are checked against hard limits *before* anything is allocated.
//!
//! This is security-critical: the host parses frames from a worker that may be compromised. Parsing
//! never panics, and every malformed input is an [`IpcError`].

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Bumped on any incompatible change to the messages or framing.
pub const PROTOCOL_VERSION: u32 = 15;
/// A dropped-byte count meaning "some, how many isn't known" ([`WorkerMsg::EvalDone`]).
pub const DROPPED_UNKNOWN: u64 = u64::MAX;
/// Largest accepted header (JSON).
pub const MAX_HEADER: u32 = 64 * 1024;
/// Largest accepted body.
pub const MAX_BODY: u32 = 256 * 1024 * 1024;

/// Errors reading or writing frames.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// The other side closed the channel at a frame boundary.
    #[error("channel closed")]
    Closed,
    /// I/O failed (including EOF inside a frame).
    #[error("ipc i/o: {0}")]
    Io(#[from] io::Error),
    /// A length exceeded its limit.
    #[error("frame too large: {what} is {len} bytes (limit {limit})")]
    TooLarge {
        what: &'static str,
        len: u32,
        limit: u32,
    },
    /// The header wasn't a valid message.
    #[error("malformed header: {0}")]
    Header(#[from] serde_json::Error),
    /// A valid message that isn't allowed at this point in the conversation.
    #[error("unexpected message: {0}")]
    Unexpected(String),
}

/// Messages from the host (core) to the worker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostMsg {
    /// First message. The worker refuses a different protocol version. `memory_mb` is the
    /// sandbox's memory limit (`limits.memory_mb`; 0 = none): the worker caps its JS heap and, where
    /// the OS allows, its data segment to fit it. The host enforces the limit itself as well.
    /// `output_bytes` is `limits.output_bytes`: the worker keeps at most that much of what guest
    /// code writes to each of stdout and stderr per request, and counts the rest.
    Hello {
        protocol: u32,
        memory_mb: u64,
        output_bytes: u64,
    },
    /// Evaluate the body (UTF-8 JS) as a classic script and await its result.
    Eval { id: u64, name: String },
    /// Run the module at `path` in the VFS (JS or TS, ESM or CommonJS) as the main module.
    RunModule { id: u64, path: String },
    /// Run the body (UTF-8 JavaScript, or TypeScript when `path` ends in `.ts`) as an ES module
    /// named `path`. Nothing is read from the VFS for it; `path` only places it, so relative imports
    /// and `node_modules` resolve from its directory. Each call needs a new `path` (modules are
    /// cached by name). `process` starts as for a `node` command: `env` is the sandbox's guest
    /// environment (`config.env`, never the host's). Answered by [`WorkerMsg::EvalDone`] whose
    /// result is the exit code (`process.exit`'s, else `process.exitCode`), or the error message
    /// of a run that threw.
    RunCode {
        id: u64,
        path: String,
        env: std::collections::BTreeMap<String, String>,
    },
    /// Run a [`ShellRequest`] in the worker's shell session. Body = the request as JSON, then the
    /// script's stdin (its last `stdin_bytes` bytes). Answered by [`WorkerMsg::EvalDone`] whose
    /// result is a [`ShellResult`] and whose output is the script's.
    Shell { id: u64, stdin_bytes: u64 },
    /// Reply to [`WorkerMsg::AssetRequest`]. Body = the bytes when `found`.
    Asset { id: u64, found: bool },
    /// Reply to [`WorkerMsg::Call`]. Body: see [`Reply`].
    Reply {
        id: u64,
        result: Result<Reply, CallError>,
    },
    /// Exit cleanly.
    Shutdown {},
}

/// Messages from the worker to the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerMsg {
    /// The engine is up and the lockdown has been applied (or reported as unavailable).
    Ready {
        protocol: u32,
        lockdown: LockdownReport,
    },
    /// Ask the host for an asset. Answered by [`HostMsg::Asset`] with the same `id`.
    AssetRequest { id: u64, path: String },
    /// A synchronous request to the host (VFS reads and writes, module resolution). Answered by
    /// [`HostMsg::Reply`] with the same `id`. Body: the data for [`Call::WriteFile`], else empty.
    Call { id: u64, call: Call },
    /// Result of [`HostMsg::Eval`], [`HostMsg::RunModule`] or [`HostMsg::RunCode`].
    EvalDone {
        id: u64,
        /// The settled value as JSON, or the error message.
        result: Result<serde_json::Value, String>,
        /// The body is stdout then stderr (UTF-8, at most the output limit each); stdout is its
        /// first `stdout_bytes` bytes. Output is never in the header, whose size is capped.
        stdout_bytes: u64,
        /// Bytes past the output limit, not sent; [`DROPPED_UNKNOWN`] when some were dropped but
        /// not counted (the shell cuts its own output).
        stdout_dropped: u64,
        stderr_dropped: u64,
    },
    /// The worker hit an unrecoverable error and will exit.
    Fatal { message: String },
    /// Guest code ran the JS heap up to the memory limit. The run was stopped, and the worker
    /// will exit (its heap can't be trusted to recover).
    OutOfMemory {},
    /// The run is starting an interpreter it needs (Python, mid-script): the time until the next
    /// `Untimed { on: false }` doesn't count toward the run's time limit. The host caps it, for the
    /// whole run, at what it allows for starting that interpreter on its own.
    Untimed { on: bool },
}

/// A request from the guest side to the host. Paths are absolute VFS paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Call {
    /// What is at `path`. Replies [`Reply::Stat`].
    Stat { path: String },
    /// The bytes of a file. Replies [`Reply::File`].
    ReadFile { path: String },
    /// The entries of a directory. Replies [`Reply::Dir`].
    ReadDir { path: String },
    /// Resolve a module specifier the way Node does. Replies [`Reply::Resolved`].
    Resolve {
        specifier: String,
        /// The importing module's path (or a directory ending in `/` for the entry point).
        referrer: String,
        mode: ResolveMode,
    },
    /// Read a module's source as written, with what its extension or `package.json` says about its
    /// format. The worker strips types and detects the format itself: the host never parses guest
    /// source. Replies [`Reply::Module`].
    LoadModule { path: String },
    /// Write the call's body to a file. Replies [`Reply::Done`].
    WriteFile { path: String, mode: WriteMode },
    /// Create a directory (and, if `recursive`, its missing parents). Replies [`Reply::Done`].
    Mkdir { path: String, recursive: bool },
    /// Remove a file. Replies [`Reply::Done`].
    Unlink { path: String },
    /// Remove an empty directory. Replies [`Reply::Done`].
    Rmdir { path: String },
    /// Remove a file or a directory with everything below it. Replies [`Reply::Done`].
    RemoveAll { path: String },
    /// Move a file or directory, like `rename(2)`. Replies [`Reply::Done`].
    Rename { from: String, to: String },
    /// Resize a file. Replies [`Reply::Done`].
    Truncate { path: String, len: u64 },
    /// Set a modification time (`utimes`), in ms since the Unix epoch. Replies [`Reply::Done`].
    SetTimes { path: String, mtime_ms: u64 },
    /// Install packages (`pip install`, `npm install` in a shell script): npm packages into
    /// `<cwd>/node_modules`, Python packages into site-packages. The host serves it only while it
    /// runs a [`HostMsg::Shell`] request, and only if installs are enabled. Replies
    /// [`Reply::Installed`].
    Install {
        npm: Vec<String>,
        pypi: Vec<String>,
        cwd: String,
        /// Take the newest releases even where an installed version satisfies a requirement
        /// (`pip install -U`).
        upgrade: bool,
    },
    /// An HTTP request from guest code (`fetch`, `XMLHttpRequest`, `requests`, `curl`). The host
    /// checks it against the network policy, resolves the name itself and makes the request; the
    /// call's body is the request body. Replies [`Reply::Http`], or fails with
    /// [`ErrorCode::NetworkDenied`] (the policy refused it) or [`ErrorCode::Network`] (it failed).
    Http {
        method: String,
        /// An absolute `http` or `https` URL.
        url: String,
        headers: Vec<(String, String)>,
        /// Follow redirects on the host, each hop checked against the policy, as `fetch` and
        /// `XMLHttpRequest` do. `false` returns a redirect to the guest (`curl` without `-L`).
        follow: bool,
    },
    /// A process guest code starts (`child_process`, `subprocess`): `script` run to completion by
    /// the shell of a new worker, which the host starts and stops. The call's body is its stdin.
    /// Replies [`Reply::Spawned`].
    Spawn {
        script: String,
        cwd: String,
        /// The whole environment.
        env: Vec<(String, String)>,
        /// Its time limit, if shorter than what's left of the run that started it.
        timeout_ms: Option<u64>,
    },
}

/// A script for the worker's shell ([`HostMsg::Shell`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellRequest {
    pub script: String,
    /// The session's starting directory and environment. The session (working directory,
    /// variables, functions) carries over between requests with the same settings.
    pub cwd: String,
    pub env: Vec<(String, String)>,
    /// The script's time limit (the host also kills the worker past it).
    pub timeout_ms: u64,
    /// Cap on each of stdout and stderr.
    pub output_bytes: u64,
    /// `date` sees this time (seconds since the Unix epoch) instead of the clock.
    pub fixed_epoch: Option<i64>,
    pub python: PythonSetup,
}

/// What `python` in a script needs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PythonSetup {
    /// Why `python` can't run (disabled, or no runtime); printed by the command.
    pub unavailable: Option<String>,
    /// Python isn't running yet: the options to start it with on first use.
    pub start: Option<serde_json::Value>,
    /// Pyodide packages to load before the first `python` command.
    pub load: Vec<String>,
    /// Packages were installed since Python last ran.
    pub invalidate_caches: bool,
}

/// The settled value of a [`HostMsg::Shell`] request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellResult {
    pub exit_code: i32,
    /// The script passed its time limit.
    pub timed_out: bool,
    /// Python was started by this script.
    pub python_started: bool,
    /// How many packages Python loaded, in order: first [`PythonSetup::load`], then those of
    /// installs in the script.
    pub python_loaded: u32,
    /// Python's import caches are up to date with what is installed.
    pub python_fresh: bool,
    /// The interpreter failed; the message is on stderr.
    pub failed: bool,
}

/// How [`Call::WriteFile`] treats an existing file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteMode {
    /// Create or replace.
    Truncate,
    /// Create or append.
    Append,
    /// Create; fail with [`ErrorCode::AlreadyExists`] if anything is there.
    CreateNew,
}

/// Which Node resolution conditions apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolveMode {
    /// `import` / `import()`.
    Import,
    /// `require()`.
    Require,
}

/// What kind of filesystem entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    File,
    Dir,
}

/// How a loaded module is to be evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleFormat {
    Esm,
    CommonJs,
    Json,
}

/// The host's answer to a [`Call`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Stat {
        file_kind: FileKind,
        size: u64,
        /// Last modification, in ms since the Unix epoch.
        mtime_ms: u64,
    },
    /// Body = the file's bytes.
    File {},
    /// Body = the entries, each a kind byte (`d` or `f`) followed by the name, separated by NUL.
    Dir {},
    /// `path` is an absolute VFS path, or `node:<name>` for a built-in module.
    Resolved { path: String },
    /// Body = the source as written (TypeScript not stripped). `format` is set when the extension
    /// or the nearest `package.json` `type` decides it, `None` when only the syntax can tell.
    Module { format: Option<ModuleFormat> },
    /// The change was made.
    Done {},
    /// The result of [`Call::Install`]. A failed install (no such package, a conflict...) is
    /// `error`, the message for the command to print; nothing was installed then.
    Installed {
        /// `name-version` of each package installed.
        packages: Vec<String>,
        /// `name==version` of each requested package that was already installed.
        satisfied: Vec<String>,
        /// Pyodide packages to load into Python before it next runs.
        load: Vec<String>,
        /// Python's import caches need refreshing (wheels were added to site-packages).
        refresh: bool,
        error: Option<String>,
    },
    /// The response to [`Call::Http`]: any status, redirects included when not followed. Body =
    /// the response body, already decoded if the server compressed it.
    Http {
        status: u16,
        status_text: String,
        /// The URL that answered (after redirects).
        url: String,
        headers: Vec<(String, String)>,
    },
    /// The result of [`Call::Spawn`]. Body = stdout, then stderr.
    Spawned {
        exit_code: i32,
        /// How many bytes of the body are stdout.
        stdout_bytes: u64,
        /// It ran past its time limit and was stopped.
        timed_out: bool,
    },
}

/// Why a [`Call`] failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code:?}: {message}")]
#[serde(deny_unknown_fields)]
pub struct CallError {
    pub code: ErrorCode,
    pub message: String,
}

/// Error classes a guest can act on (they map to errno values and Node error codes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    NotADirectory,
    IsADirectory,
    Invalid,
    /// A module that can't be resolved, or source that can't be compiled.
    Module,
    AlreadyExists,
    NotEmpty,
    NameTooLong,
    /// The sandbox filesystem is full (`fs.max_bytes` / `fs.max_files`).
    NoSpace,
    /// The network policy refused a request (`network.mode`, `network.allow`, private ranges).
    NetworkDenied,
    /// A permitted request failed: DNS, connection, TLS, a timeout or a response over the limit.
    Network,
}

impl CallError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Encode directory entries for a [`Reply::Dir`] body.
#[must_use]
pub fn encode_dir<'a>(entries: impl IntoIterator<Item = (FileKind, &'a str)>) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, name) in entries {
        if !out.is_empty() {
            out.push(0);
        }
        out.push(match kind {
            FileKind::Dir => b'd',
            FileKind::File => b'f',
        });
        out.extend_from_slice(name.as_bytes());
    }
    out
}

/// Decode a [`Reply::Dir`] body. Malformed entries are skipped.
#[must_use]
pub fn decode_dir(body: &[u8]) -> Vec<(FileKind, String)> {
    body.split(|b| *b == 0)
        .filter_map(|entry| {
            let (kind, name) = entry.split_first()?;
            let kind = match kind {
                b'd' => FileKind::Dir,
                b'f' => FileKind::File,
                _ => return None,
            };
            let name = std::str::from_utf8(name).ok()?;
            (!name.is_empty()).then(|| (kind, name.to_owned()))
        })
        .collect()
}

/// Serves engine assets by path: in-process, or over IPC from inside a locked-down worker.
pub trait AssetSource {
    /// The bytes of `path`, or `None` if there is no such asset.
    fn read(&self, path: &str) -> Option<std::sync::Arc<[u8]>>;
}

/// Answers [`Call`]s: in-process (tests, the host itself), or over IPC from inside a worker.
pub trait HostCalls {
    /// The reply header and body. `body` is the data for [`Call::WriteFile`], else empty.
    ///
    /// # Errors
    ///
    /// The host's [`CallError`]; transport failures are reported as [`ErrorCode::Invalid`].
    fn call(&self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError>;
}

/// What OS lockdown the worker applied to itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockdownReport {
    /// `linux`, `macos`, `windows`, ...
    pub platform: String,
    /// `PR_SET_NO_NEW_PRIVS` (Linux).
    pub no_new_privs: bool,
    /// The syscall allowlist is installed (seccomp-bpf on Linux, part of the Seatbelt profile on
    /// macOS).
    pub syscall_filter: bool,
    /// The deny-all Seatbelt profile is applied (macOS).
    pub seatbelt: bool,
    /// Landlock (Linux): `full`, `partial`, `unsupported`, or `off` elsewhere.
    pub landlock: String,
    /// Resource limits are applied.
    pub rlimits: bool,
    /// The worker exits when its parent dies.
    pub parent_death: bool,
    /// Why the worker couldn't lock itself down, when the platform says.
    pub problem: Option<String>,
}

impl LockdownReport {
    /// The minimum for `isolation.minimum = "locked"`: a syscall filter, with no new privileges
    /// (Linux) or the Seatbelt profile (macOS).
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.syscall_filter && (self.no_new_privs || self.seatbelt)
    }
}

/// A decoded frame: a message plus its body.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame<M> {
    pub msg: M,
    pub body: Vec<u8>,
}

/// Write one frame and flush.
///
/// # Errors
///
/// I/O errors, or [`IpcError::TooLarge`] if the header or body exceeds the limits.
pub fn write_frame<M: Serialize>(w: &mut impl Write, msg: &M, body: &[u8]) -> Result<(), IpcError> {
    let header = serde_json::to_vec(msg)?;
    let header_len = checked_len("header", header.len(), MAX_HEADER)?;
    let body_len = checked_len("body", body.len(), MAX_BODY)?;
    w.write_all(&header_len.to_le_bytes())?;
    w.write_all(&body_len.to_le_bytes())?;
    w.write_all(&header)?;
    w.write_all(body)?;
    w.flush()?;
    Ok(())
}

/// Read one frame. Returns [`IpcError::Closed`] on a clean EOF before the frame starts.
///
/// # Errors
///
/// I/O errors, oversized lengths, or a header that isn't a valid `M`.
pub fn read_frame<M: DeserializeOwned>(r: &mut impl Read) -> Result<Frame<M>, IpcError> {
    let mut lens = [0u8; 8];
    let mut filled = 0;
    while filled < lens.len() {
        match r.read(&mut lens[filled..]) {
            Ok(0) if filled == 0 => return Err(IpcError::Closed),
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    let [h0, h1, h2, h3, b0, b1, b2, b3] = lens;
    let header_len = u32::from_le_bytes([h0, h1, h2, h3]);
    let body_len = u32::from_le_bytes([b0, b1, b2, b3]);
    if header_len > MAX_HEADER {
        return Err(IpcError::TooLarge {
            what: "header",
            len: header_len,
            limit: MAX_HEADER,
        });
    }
    if body_len > MAX_BODY {
        return Err(IpcError::TooLarge {
            what: "body",
            len: body_len,
            limit: MAX_BODY,
        });
    }
    let mut header = vec![0u8; header_len as usize];
    r.read_exact(&mut header)?;
    let msg = serde_json::from_slice(&header)?;
    let mut body = vec![0u8; body_len as usize];
    r.read_exact(&mut body)?;
    Ok(Frame { msg, body })
}

fn checked_len(what: &'static str, len: usize, limit: u32) -> Result<u32, IpcError> {
    match u32::try_from(len) {
        Ok(n) if n <= limit => Ok(n),
        _ => Err(IpcError::TooLarge {
            what,
            len: u32::try_from(len).unwrap_or(u32::MAX),
            limit,
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn roundtrip<M: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(
        msg: M,
        body: &[u8],
    ) {
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg, body).unwrap();
        let frame: Frame<M> = read_frame(&mut buf.as_slice()).unwrap();
        assert_eq!(frame.msg, msg);
        assert_eq!(frame.body, body);
    }

    #[test]
    fn messages_roundtrip() {
        roundtrip(
            HostMsg::Hello {
                protocol: PROTOCOL_VERSION,
                memory_mb: 512,
                output_bytes: 1 << 20,
            },
            b"",
        );
        roundtrip(
            HostMsg::Eval {
                id: 7,
                name: "x.js".into(),
            },
            b"1 + 1",
        );
        roundtrip(HostMsg::Asset { id: 1, found: true }, &[0, 159, 255]);
        roundtrip(HostMsg::Shutdown {}, b"");
        let request = ShellRequest {
            script: "ls | wc -l".into(),
            cwd: "/workspace".into(),
            env: vec![("HOME".into(), "/workspace".into())],
            timeout_ms: 60_000,
            output_bytes: 1 << 20,
            fixed_epoch: None,
            python: PythonSetup {
                load: vec!["numpy".into()],
                ..PythonSetup::default()
            },
        };
        let body = serde_json::to_vec(&request).unwrap();
        roundtrip(
            HostMsg::Shell {
                id: 3,
                stdin_bytes: 0,
            },
            &body,
        );
        assert_eq!(
            serde_json::from_slice::<ShellRequest>(&body).unwrap(),
            request
        );
        roundtrip(
            HostMsg::RunModule {
                id: 4,
                path: "/w/main.ts".into(),
            },
            b"",
        );
        roundtrip(
            HostMsg::RunCode {
                id: 9,
                path: "/w/[run-1].mjs".into(),
                env: [("HOME".to_owned(), "/w".to_owned())].into(),
            },
            b"console.log(1)",
        );
        roundtrip(
            HostMsg::Reply {
                id: 5,
                result: Ok(Reply::Module {
                    format: Some(ModuleFormat::CommonJs),
                }),
            },
            b"module.exports = 1",
        );
        roundtrip(
            HostMsg::Reply {
                id: 7,
                result: Ok(Reply::Module { format: None }),
            },
            b"export const a: number = 1;",
        );
        roundtrip(
            HostMsg::Reply {
                id: 6,
                result: Err(CallError::new(ErrorCode::NotFound, "/x")),
            },
            b"",
        );
        roundtrip(
            WorkerMsg::Call {
                id: 8,
                call: Call::Resolve {
                    specifier: "zod".into(),
                    referrer: "/w/main.ts".into(),
                    mode: ResolveMode::Import,
                },
            },
            b"",
        );
        for call in [
            Call::WriteFile {
                path: "/w/a".into(),
                mode: WriteMode::Append,
            },
            Call::Mkdir {
                path: "/w/d".into(),
                recursive: true,
            },
            Call::Unlink {
                path: "/w/a".into(),
            },
            Call::Rmdir {
                path: "/w/d".into(),
            },
            Call::RemoveAll { path: "/w".into() },
            Call::Rename {
                from: "/a".into(),
                to: "/b".into(),
            },
            Call::Truncate {
                path: "/a".into(),
                len: 3,
            },
            Call::SetTimes {
                path: "/a".into(),
                mtime_ms: 1,
            },
        ] {
            roundtrip(WorkerMsg::Call { id: 9, call }, b"data");
        }
        roundtrip(
            HostMsg::Reply {
                id: 10,
                result: Ok(Reply::Done {}),
            },
            b"",
        );
        roundtrip(
            HostMsg::Reply {
                id: 11,
                result: Err(CallError::new(ErrorCode::NoSpace, "/w/big")),
            },
            b"",
        );
        roundtrip(
            WorkerMsg::Ready {
                protocol: 1,
                lockdown: LockdownReport::default(),
            },
            b"",
        );
        roundtrip(
            WorkerMsg::AssetRequest {
                id: 2,
                path: "/a".into(),
            },
            b"",
        );
        roundtrip(
            WorkerMsg::EvalDone {
                id: 3,
                result: Err("boom".into()),
                stdout_bytes: 1,
                stdout_dropped: 0,
                stderr_dropped: 9,
            },
            b"oe",
        );
        roundtrip(
            WorkerMsg::Fatal {
                message: "x".into(),
            },
            b"",
        );
        roundtrip(WorkerMsg::OutOfMemory {}, b"");
        roundtrip(WorkerMsg::Untimed { on: true }, b"");
    }

    #[test]
    fn clean_eof_is_closed_and_partial_is_io() {
        assert!(matches!(
            read_frame::<HostMsg>(&mut [].as_slice()),
            Err(IpcError::Closed)
        ));
        assert!(matches!(
            read_frame::<HostMsg>(&mut [1, 0].as_slice()),
            Err(IpcError::Io(_))
        ));
        let mut buf = Vec::new();
        write_frame(&mut buf, &HostMsg::Shutdown {}, b"abc").unwrap();
        buf.pop();
        assert!(matches!(
            read_frame::<HostMsg>(&mut buf.as_slice()),
            Err(IpcError::Io(_))
        ));
    }

    #[test]
    fn oversized_lengths_are_rejected_before_allocating() {
        let mut frame = (MAX_HEADER + 1).to_le_bytes().to_vec();
        frame.extend(0u32.to_le_bytes());
        assert!(matches!(
            read_frame::<HostMsg>(&mut frame.as_slice()),
            Err(IpcError::TooLarge { what: "header", .. })
        ));
        let mut frame = 2u32.to_le_bytes().to_vec();
        frame.extend(u32::MAX.to_le_bytes());
        assert!(matches!(
            read_frame::<HostMsg>(&mut frame.as_slice()),
            Err(IpcError::TooLarge { what: "body", .. })
        ));
    }

    #[test]
    fn malformed_and_unknown_headers_are_errors() {
        for header in [
            &b"{"[..],
            b"{\"type\":\"nope\"}",
            b"{\"type\":\"shutdown\",\"extra\":1}",
            b"\xff",
        ] {
            let mut frame = u32::try_from(header.len()).unwrap().to_le_bytes().to_vec();
            frame.extend(0u32.to_le_bytes());
            frame.extend(header);
            assert!(matches!(
                read_frame::<HostMsg>(&mut frame.as_slice()),
                Err(IpcError::Header(_))
            ));
        }
    }

    #[test]
    fn dir_bodies_roundtrip() {
        let body = encode_dir([(FileKind::Dir, "a"), (FileKind::File, "b.txt")]);
        assert_eq!(
            decode_dir(&body),
            vec![
                (FileKind::Dir, "a".into()),
                (FileKind::File, "b.txt".into())
            ]
        );
        assert!(decode_dir(b"").is_empty());
        assert!(decode_dir(b"xbad\0d").is_empty());
    }

    #[test]
    fn locked_needs_nnp_and_filter() {
        let mut r = LockdownReport {
            no_new_privs: true,
            ..Default::default()
        };
        assert!(!r.is_locked());
        r.syscall_filter = true;
        assert!(r.is_locked());
    }
}
