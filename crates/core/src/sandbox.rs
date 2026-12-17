//! A sandbox: one worker process, its virtual filesystem and its Python interpreter, configured by a
//! resolved [`Config`]. This is what the public API (`Sandbox` in Python and Node) drives, through
//! [`crate::envelope`]. See ADR 0011.
//!
//! - **Files** live in the host's VFS. `fs_*` calls read and change it directly; they are host
//!   operations, so quotas apply but guest policy hooks don't.
//! - **Runs** go to the worker: JavaScript and TypeScript as ES modules placed in the working
//!   directory, Python in Pyodide's `__main__` (names persist between runs, like a notebook).
//! - **Installs** run on the host (`trapezium_pkg`) and write into the VFS: npm packages into
//!   `<cwd>/node_modules`, PyPI wheels into Pyodide's site-packages.
//!
//! A run that passes `limits.timeout_s`, or a worker that dies, costs the interpreter state but
//! not the files: the next call starts a fresh worker over the same filesystem.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use crate::net::{HttpTransport, Network, Transport};
use serde::Serialize;
use trapezium_ipc::{LockdownReport, PythonSetup, Reply, ShellRequest, ShellResult};
use trapezium_pkg::pyodide::{Lock, LockPackage};
use trapezium_pkg::{Fetch, HttpFetch, Installed, PkgError, npm, pyodide, pypi};
use trapezium_vfs::{Kind, Limits, Vfs, VfsError};

use crate::assets::Assets;
use crate::clock::{Clock, FixedClock, SystemClock};
use crate::config::{
    Backend, CacheMode, Config, IsolationLevel, IsolationMode, Packages as PackagesConfig,
};
use crate::worker::{
    EvalOutcome, InstallRequest, Services, SpawnOutcome, SpawnRequest, Worker, WorkerError,
    WorkerOptions,
};

/// The Pyodide release the engine is built for (`scripts/fetch-pyodide.mjs` fetches it).
pub const PYODIDE_VERSION: &str = "314.0.8";
/// The worker binary's file name.
pub const WORKER_BINARY: &str = if cfg!(windows) {
    "trapezium-worker.exe"
} else {
    "trapezium-worker"
};
/// Set to the worker binary to use instead of the packaged one.
pub const WORKER_ENV: &str = "TRAPEZIUM_WORKER";
/// Set to a Pyodide distribution directory to use instead of the packaged one.
pub const PYODIDE_ENV: &str = "TRAPEZIUM_PYODIDE_DIR";
/// Directories guests can always write, besides the working directory.
const SCRATCH_DIRS: &[&str] = &["/tmp"];
/// How long starting Python may take, whatever `limits.timeout_s` says.
pub(crate) const PYTHON_START_LIMIT: Duration = Duration::from_secs(120);
/// How long past `limits.timeout_s` a script's worker is killed, if the script hasn't stopped
/// itself by then.
const SHELL_GRACE: Duration = Duration::from_secs(2);

/// How many processes guest code may have started and still be waiting on, one inside another.
/// Each is a worker process with its own memory limit, so this bounds what nesting can use.
const MAX_PROCESS_DEPTH: usize = 8;

/// A process's time limit when nothing else limits it.
const PROCESS_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Why a sandbox call failed (`SandboxError.code` in Python and TypeScript).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// A configuration option that is valid but not implemented yet.
    UnsupportedOption,
    /// The host can't provide the isolation `isolation.minimum` asks for.
    IsolationUnavailable,
    /// The worker binary or the Pyodide files weren't found.
    RuntimeNotFound,
    /// The language is disabled in `runtimes`.
    RuntimeDisabled,
    /// The worker crashed or broke the protocol. Files are kept; interpreter state is lost.
    WorkerFailed,
    /// A run passed `limits.timeout_s`. Files are kept; interpreter state is lost.
    Timeout,
    /// A run took the sandbox past `limits.memory_mb`. Files are kept; interpreter state is lost.
    MemoryLimit,
    /// The sandbox was closed.
    Closed,
    /// A run is waiting for the sandbox's network handler: a handler can't call back into its
    /// own sandbox (that call would wait for the run, which waits for the handler).
    Busy,
    /// The shell interpreter failed (a bug in trapezium, not in the script).
    ShellFailed,
    /// An unknown operation or malformed arguments (a binding bug).
    InvalidRequest,
    /// No such file or directory.
    NotFound,
    /// A path component is a file.
    NotADirectory,
    /// A file operation on a directory.
    IsADirectory,
    /// A malformed path, or a move into itself.
    InvalidPath,
    /// Something already exists at the path.
    AlreadyExists,
    /// The directory isn't empty.
    NotEmpty,
    /// A name or path is too long.
    NameTooLong,
    /// The sandbox filesystem is full (`fs.max_bytes` or `fs.max_files`).
    NoSpace,
    /// `packages.install` is off.
    InstallDisabled,
    /// No such package, or no version that satisfies the request.
    PackageNotFound,
    /// The package exists but has no wheel that runs in Pyodide (pure Python).
    NoCompatibleWheel,
    /// A requirement couldn't be parsed.
    InvalidRequirement,
    /// Fetching, verifying or unpacking a package failed, or versions conflict.
    InstallFailed,
}

/// A failed sandbox call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct SandboxError {
    pub code: ErrorCode,
    /// The sandbox path or configuration key it's about, if any.
    pub path: String,
    pub message: String,
}

impl SandboxError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            path: String::new(),
            message: message.into(),
        }
    }

    fn at(code: ErrorCode, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            path: path.into(),
            message: message.into(),
        }
    }
}

impl From<VfsError> for SandboxError {
    fn from(e: VfsError) -> Self {
        let (code, path) = match &e {
            VfsError::NotFound(p) => (ErrorCode::NotFound, p),
            VfsError::NotADirectory(p) => (ErrorCode::NotADirectory, p),
            VfsError::IsADirectory(p) => (ErrorCode::IsADirectory, p),
            VfsError::InvalidPath(p) => (ErrorCode::InvalidPath, p),
            VfsError::AlreadyExists(p) => (ErrorCode::AlreadyExists, p),
            VfsError::NotEmpty(p) => (ErrorCode::NotEmpty, p),
            VfsError::NameTooLong(p) => (ErrorCode::NameTooLong, p),
            VfsError::NoSpace(p) => (ErrorCode::NoSpace, p),
        };
        Self::at(code, path.clone(), e.to_string())
    }
}

impl From<PkgError> for SandboxError {
    fn from(e: PkgError) -> Self {
        let code = match &e {
            PkgError::NotFound(_) => ErrorCode::PackageNotFound,
            PkgError::NoCompatibleWheel(_) => ErrorCode::NoCompatibleWheel,
            PkgError::InvalidSpec { .. } => ErrorCode::InvalidRequirement,
            PkgError::Vfs(v) => return v.clone().into(),
            PkgError::Fetch { .. }
            | PkgError::BadResponse { .. }
            | PkgError::Conflict(_)
            | PkgError::Integrity { .. }
            | PkgError::Archive { .. } => ErrorCode::InstallFailed,
        };
        Self::new(code, e.to_string())
    }
}

/// Where the worker binary and the Pyodide distribution are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    pub worker: PathBuf,
    /// `None` when the Pyodide files aren't installed: Python runs then fail with
    /// [`ErrorCode::RuntimeNotFound`].
    pub pyodide: Option<PathBuf>,
}

impl Runtime {
    /// Find the runtime: [`WORKER_ENV`] and [`PYODIDE_ENV`] if set, else `runtime/` inside the
    /// binding's package directory (`runtime/trapezium-worker`, `runtime/pyodide/`).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::RuntimeNotFound`] if there's no worker binary.
    pub fn locate(package_dir: Option<&Path>) -> Result<Self, SandboxError> {
        let packaged = package_dir.map(|dir| dir.join("runtime"));
        let worker = std::env::var_os(WORKER_ENV)
            .map(PathBuf::from)
            .or_else(|| packaged.as_ref().map(|dir| dir.join(WORKER_BINARY)))
            .filter(|path| path.is_file())
            .ok_or_else(|| {
                SandboxError::new(
                    ErrorCode::RuntimeNotFound,
                    format!(
                        "the trapezium worker binary wasn't found (looked in {WORKER_ENV} and {}); \
                         reinstall the package",
                        packaged.as_ref().map_or_else(
                            || "the package".to_owned(),
                            |dir| dir.display().to_string()
                        )
                    ),
                )
            })?;
        let pyodide = std::env::var_os(PYODIDE_ENV)
            .map(PathBuf::from)
            .or_else(|| packaged.map(|dir| dir.join("pyodide")))
            .filter(|dir| dir.join("pyodide.asm.wasm").is_file());
        Ok(Self { worker, pyodide })
    }
}

/// A guest language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    Python,
    Javascript,
    Typescript,
}

/// The outcome of a run. A guest error is a nonzero `exit_code` with the error on `stderr`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub duration_ms: u64,
}

/// What `fs_stat` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FileInfo {
    pub kind: FileKind,
    /// Bytes; 0 for directories.
    pub size: u64,
    /// Last modification, in milliseconds since the Unix epoch.
    pub modified_ms: u64,
}

/// One entry of `fs_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListEntry {
    pub name: String,
    pub kind: FileKind,
    pub size: u64,
}

/// File or directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    File,
    Directory,
}

impl From<Kind> for FileKind {
    fn from(k: Kind) -> Self {
        match k {
            Kind::File => Self::File,
            Kind::Dir => Self::Directory,
        }
    }
}

/// A package `install` wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledPackage {
    /// `npm`, `pypi` (a wheel from the index) or `pyodide` (one of Pyodide's own packages).
    pub ecosystem: &'static str,
    pub name: String,
    pub version: String,
}

/// A sandbox. Not thread-safe by itself: bindings keep it behind a lock.
pub struct Sandbox {
    config: Config,
    runtime: Runtime,
    clock: Arc<dyn Clock>,
    fetch: Arc<dyn Fetch + Send + Sync>,
    /// Makes guest HTTP requests once the network policy permits them.
    transport: Arc<dyn Transport>,
    /// `None` only after [`Sandbox::close`], or while a failed worker is being replaced.
    worker: Option<Worker>,
    python_started: bool,
    /// Packages were installed since Python last ran: its import caches are stale.
    python_stale: bool,
    /// Pyodide's packages installed so far (dependencies first), kept as engine assets.
    pyodide_packages: Vec<PyodidePackage>,
    /// How many of `pyodide_packages` the running Python has loaded.
    pyodide_loaded: usize,
    runs: u64,
}

/// One of Pyodide's packages, verified, with its file.
struct PyodidePackage {
    name: String,
    file_name: String,
    bytes: Arc<[u8]>,
}

impl std::fmt::Debug for Sandbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sandbox")
            .field("runtime", &self.runtime)
            .field("worker", &self.worker)
            .field("python_started", &self.python_started)
            .finish_non_exhaustive()
    }
}

impl Sandbox {
    /// Start a sandbox: check the config is supported here, start a worker, install
    /// `runtimes.python.preload` and (with `runtimes.python.load = "eager"`) start Python.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::UnsupportedOption`], [`ErrorCode::IsolationUnavailable`],
    /// [`ErrorCode::RuntimeNotFound`] or [`ErrorCode::WorkerFailed`]; with `preload`, also the
    /// errors of [`Sandbox::install`].
    pub fn new(config: Config, runtime: Runtime) -> Result<Self, SandboxError> {
        let fetch = registry_fetch(&config);
        Self::with_fetch(config, runtime, fetch)
    }

    /// [`Sandbox::new`] with the network access installs use (tests serve fixtures).
    ///
    /// # Errors
    ///
    /// As [`Sandbox::new`].
    pub fn with_fetch(
        config: Config,
        runtime: Runtime,
        fetch: Arc<dyn Fetch + Send + Sync>,
    ) -> Result<Self, SandboxError> {
        Self::with_transport(config, runtime, fetch, Arc::new(HttpTransport::new()))
    }

    /// [`Sandbox::with_fetch`] with the transport guest HTTP requests go through once the network
    /// policy permits them (tests serve responses).
    ///
    /// # Errors
    ///
    /// As [`Sandbox::new`].
    pub fn with_transport(
        config: Config,
        runtime: Runtime,
        fetch: Arc<dyn Fetch + Send + Sync>,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, SandboxError> {
        check_supported(&config)?;
        let clock: Arc<dyn Clock> = if config.deterministic {
            Arc::new(FixedClock::default())
        } else {
            Arc::new(SystemClock::new())
        };
        let mut vfs = Vfs::with_limits(Limits {
            max_bytes: config.fs.max_bytes,
            max_files: config.fs.max_files,
        });
        vfs.set_now(epoch_ms(clock.wall()));
        vfs.create_dir_all(&config.fs.cwd)?;
        for dir in SCRATCH_DIRS {
            vfs.create_dir_all(dir)?;
        }
        let mut sandbox = Self {
            config,
            runtime,
            clock,
            fetch,
            transport,
            worker: None,
            python_started: false,
            python_stale: false,
            pyodide_packages: Vec::new(),
            pyodide_loaded: 0,
            runs: 0,
        };
        sandbox.worker = Some(sandbox.spawn(vfs)?);
        sandbox.install_preloads()?;
        if sandbox.config.runtimes.python.enabled
            && sandbox.config.runtimes.python.load == crate::config::LoadMode::Eager
        {
            sandbox.start_python()?;
            sandbox.load_pyodide_packages()?;
        }
        Ok(sandbox)
    }

    /// The resolved configuration.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The OS lockdown the worker applied.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Closed`].
    pub fn lockdown(&self) -> Result<&LockdownReport, SandboxError> {
        Ok(self.worker()?.lockdown())
    }

    /// Stop the worker. Later calls fail with [`ErrorCode::Closed`]. Closing twice is fine.
    pub fn close(&mut self) {
        self.worker = None;
    }

    /// Run `code` and wait for it (and everything it scheduled) to finish.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::RuntimeDisabled`], [`ErrorCode::RuntimeNotFound`] (Python),
    /// [`ErrorCode::Timeout`], [`ErrorCode::WorkerFailed`], [`ErrorCode::Closed`]. Errors in the
    /// guest code are a nonzero [`RunResult::exit_code`], not an `Err`.
    pub fn run(&mut self, language: Language, code: &str) -> Result<RunResult, SandboxError> {
        let start = self.clock.monotonic();
        let outcome = match language {
            Language::Python => self.run_python(code)?,
            Language::Javascript | Language::Typescript => self.run_js(language, code)?,
        };
        let duration = self.clock.monotonic().saturating_sub(start);
        Ok(self.result(outcome, duration))
    }

    fn run_js(&mut self, language: Language, code: &str) -> Result<RunOutcome, SandboxError> {
        if !self.config.runtimes.javascript.enabled {
            return Err(SandboxError::new(
                ErrorCode::RuntimeDisabled,
                "JavaScript is disabled (runtimes.javascript.enabled)",
            ));
        }
        self.runs += 1;
        let cwd = self.config.fs.cwd.trim_end_matches('/');
        // TypeScript is sent as written: the worker strips its types (ADR 0027).
        let ext = if language == Language::Typescript {
            "ts"
        } else {
            "mjs"
        };
        let (path, code) = (format!("{cwd}/[run-{}].{ext}", self.runs), code.to_owned());
        // The guest environment from the config: never the host's.
        let env = self.config.env.clone();
        let timeout = self.timeout();
        let mut installed = Vec::new();
        let mut services = self.services(&mut installed);
        let outcome = self.with_worker(timeout, |w| {
            w.run_code_with(&path, &code, &env, Some(&mut services))
        });
        for done in installed {
            self.record(done);
        }
        Ok(RunOutcome::from_eval(outcome?, |v| {
            v.as_i64().and_then(|n| i32::try_from(n).ok()).unwrap_or(0)
        }))
    }

    fn run_python(&mut self, code: &str) -> Result<RunOutcome, SandboxError> {
        self.start_python()?;
        self.load_pyodide_packages()?;
        let script = format!(
            "{INTERNAL}.runPython({}, {{ invalidateCaches: {} }})",
            json_string(code),
            self.python_stale
        );
        let timeout = self.timeout();
        let mut installed = Vec::new();
        let mut services = self.services(&mut installed);
        let outcome = self.with_worker(timeout, |w| {
            w.eval_with("[python].js", &script, Some(&mut services))
        });
        self.python_stale = false;
        for done in installed {
            self.record(done);
        }
        let outcome = outcome?;
        Ok(RunOutcome::from_eval(outcome, |value| {
            value
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(1)
        }))
    }

    /// Install `runtimes.python.preload`. `packages.install` governs the guest and later installs;
    /// these packages come from whoever configures the sandbox, so they install either way.
    fn install_preloads(&mut self) -> Result<(), SandboxError> {
        let names = self.config.runtimes.python.preload.clone();
        if names.is_empty() {
            return Ok(());
        }
        if let Some(e) = self.python_unavailable() {
            return Err(e);
        }
        let mut installer = self.installer();
        installer.packages.install = true;
        let cwd = self.config.fs.cwd.clone();
        let vfs = self.worker_mut()?.vfs_mut();
        let done = installer
            .install(vfs, &cwd, &[], &names, &[], false)
            .map_err(|e| {
                SandboxError::at(
                    e.code,
                    "runtimes.python.preload",
                    format!("installing the packages to preload: {}", e.message),
                )
            })?;
        self.record(done);
        Ok(())
    }

    fn start_python(&mut self) -> Result<(), SandboxError> {
        if self.python_started {
            return Ok(());
        }
        if let Some(e) = self.python_unavailable() {
            return Err(e);
        }
        let options = self.python_start_options()?;
        let script = format!("{INTERNAL}.startPython({options})");
        let outcome = self.with_starting_python(|w| w.eval("[python-start].js", &script))?;
        if let Err(message) = outcome.result {
            return Err(SandboxError::new(
                ErrorCode::WorkerFailed,
                format!("Python failed to start: {message}\n{}", outcome.stderr),
            ));
        }
        self.python_started = true;
        self.python_stale = false;
        self.pyodide_loaded = 0;
        Ok(())
    }

    /// What `startPython` is called with. Creates site-packages, which Python mounts.
    fn python_start_options(&mut self) -> Result<serde_json::Value, SandboxError> {
        let mut writable = vec![self.config.fs.cwd.clone()];
        writable.extend(SCRATCH_DIRS.iter().map(|d| (*d).to_owned()));
        self.worker_mut()?
            .vfs_mut()
            .create_dir_all(pypi::SITE_PACKAGES)?;
        Ok(serde_json::json!({
            "sitePackages": pypi::SITE_PACKAGES,
            "writable": writable,
            "cwd": self.config.fs.cwd,
            // The guest environment from the config, replacing Pyodide's defaults: never the host's.
            "env": self.config.env,
        }))
    }

    /// Why Python can't run, if it can't.
    fn python_unavailable(&self) -> Option<SandboxError> {
        if !self.config.runtimes.python.enabled {
            return Some(SandboxError::new(
                ErrorCode::RuntimeDisabled,
                "Python is disabled (runtimes.python.enabled)",
            ));
        }
        if self.runtime.pyodide.is_none() {
            return Some(SandboxError::new(
                ErrorCode::RuntimeNotFound,
                format!(
                    "the Python runtime (Pyodide {PYODIDE_VERSION}) wasn't found (looked in \
                     {PYODIDE_ENV} and the package's runtime/pyodide); reinstall the package"
                ),
            ));
        }
        None
    }

    /// Run a bash script in the worker's shell ([ADR 0013]). The working directory, variables
    /// and functions carry over to the next call until the worker restarts. `python` runs in the
    /// sandbox's Python, in a fresh `__main__` with the script's arguments, stdin, directory and
    /// exported variables.
    ///
    /// [ADR 0013]: https://github.com/trapezium-sandbox/trapezium/blob/main/apps/docs-dev/content/docs/decisions/0013-shell-in-the-worker.mdx
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Timeout`] past `limits.timeout_s`, [`ErrorCode::WorkerFailed`],
    /// [`ErrorCode::ShellFailed`], [`ErrorCode::Closed`]. A failing command is a nonzero
    /// [`RunResult::exit_code`], not an `Err`.
    pub fn shell(&mut self, script: &str) -> Result<RunResult, SandboxError> {
        let start = self.clock.monotonic();
        let python = self.python_setup()?;
        let fixed_epoch = self
            .config
            .deterministic
            .then(|| i64::try_from(epoch_ms(self.clock.wall()) / 1000).unwrap_or(i64::MAX));
        let request = ShellRequest {
            script: script.to_owned(),
            cwd: self.config.fs.cwd.clone(),
            env: self
                .config
                .env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            timeout_ms: self.config.limits.timeout_s.saturating_mul(1000),
            output_bytes: self.config.limits.output_bytes,
            fixed_epoch,
            python,
        };
        // The worker stops the script at the limit itself; killing it is the backstop for a
        // command that doesn't return (Python in an endless loop).
        let limit = self.timeout() + SHELL_GRACE;
        let mut installed: Vec<InstallDone> = Vec::new();
        let base = if self.python_started {
            self.pyodide_loaded
        } else {
            0
        };
        let mut services = self.services(&mut installed);
        let outcome = self.with_worker(limit, |w| w.shell(&request, &mut services));
        // What the script installed stays installed, whatever happened after.
        for done in installed {
            self.record(done);
        }
        let outcome = outcome?;
        let result: ShellResult = match &outcome.result {
            Ok(value) => serde_json::from_value(value.clone()).map_err(|e| {
                SandboxError::new(ErrorCode::WorkerFailed, format!("bad shell result: {e}"))
            })?,
            Err(message) => return Err(SandboxError::new(ErrorCode::ShellFailed, message.clone())),
        };
        if result.python_started {
            self.python_started = true;
        }
        if self.python_started {
            let base = if result.python_started { 0 } else { base };
            let loaded = usize::try_from(result.python_loaded).unwrap_or(usize::MAX);
            self.pyodide_loaded = (base + loaded).min(self.pyodide_packages.len());
            self.python_stale = !result.python_fresh;
        }
        if result.timed_out {
            return Err(SandboxError::new(
                ErrorCode::Timeout,
                format!(
                    "the script took longer than {}s (limits.timeout_s) and was stopped; files \
                     are kept",
                    self.config.limits.timeout_s
                ),
            ));
        }
        if result.failed {
            return Err(SandboxError::new(
                ErrorCode::ShellFailed,
                outcome.stderr.trim_end().to_owned(),
            ));
        }
        let outcome = RunOutcome::Exit {
            code: result.exit_code,
            stdout: outcome.stdout,
            stderr: outcome.stderr,
            dropped: (outcome.stdout_dropped, outcome.stderr_dropped),
        };
        let duration = self.clock.monotonic().saturating_sub(start);
        Ok(self.result(outcome, duration))
    }

    /// What a script's `python` commands need from this side.
    fn python_setup(&mut self) -> Result<PythonSetup, SandboxError> {
        if let Some(e) = self.python_unavailable() {
            return Ok(PythonSetup {
                unavailable: Some(e.message),
                ..PythonSetup::default()
            });
        }
        let start = if self.python_started {
            None
        } else {
            Some(self.python_start_options()?)
        };
        let loaded = if self.python_started {
            self.pyodide_loaded
        } else {
            0
        };
        Ok(PythonSetup {
            unavailable: None,
            start,
            load: self.pyodide_packages[loaded..]
                .iter()
                .map(|p| p.name.clone())
                .collect(),
            invalidate_caches: self.python_stale,
        })
    }

    /// Load the Pyodide packages installed since Python started (Pyodide's `loadPackage`, which
    /// reads the verified files from the engine's assets).
    fn load_pyodide_packages(&mut self) -> Result<(), SandboxError> {
        let pending = &self.pyodide_packages[self.pyodide_loaded..];
        if pending.is_empty() {
            return Ok(());
        }
        let names: Vec<String> = pending.iter().map(|p| p.name.clone()).collect();
        let script = format!(
            "{INTERNAL}.loadPackages({})",
            serde_json::Value::from(names.clone())
        );
        let outcome = self.with_starting_python(|w| w.eval("[python-load].js", &script))?;
        if let Err(message) = outcome.result {
            return Err(SandboxError::new(
                ErrorCode::InstallFailed,
                format!("loading {} into Python failed: {message}", names.join(", ")),
            ));
        }
        self.pyodide_loaded = self.pyodide_packages.len();
        Ok(())
    }

    /// Install npm packages into `<cwd>/node_modules` and PyPI wheels into Python's site-packages,
    /// with their dependencies. Runs on the host; no install scripts run. Packages already installed
    /// in a version that satisfies the request are left alone and not returned.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InstallDisabled`], [`ErrorCode::PackageNotFound`],
    /// [`ErrorCode::NoCompatibleWheel`], [`ErrorCode::InvalidRequirement`],
    /// [`ErrorCode::InstallFailed`], [`ErrorCode::NoSpace`], [`ErrorCode::Closed`].
    pub fn install(
        &mut self,
        npm_specs: &[String],
        pypi_specs: &[String],
    ) -> Result<Vec<InstalledPackage>, SandboxError> {
        let installer = self.installer();
        let have: Vec<String> = self
            .pyodide_packages
            .iter()
            .map(|p| p.name.clone())
            .collect();
        let cwd = self.config.fs.cwd.clone();
        let vfs = self.worker_mut()?.vfs_mut();
        let done = installer.install(vfs, &cwd, npm_specs, pypi_specs, &have, false)?;
        Ok(self.record(done))
    }

    fn installer(&self) -> Installer {
        Installer {
            packages: self.config.packages.clone(),
            fetch: Arc::clone(&self.fetch),
            pyodide: self.runtime.pyodide.clone(),
            now: epoch_ms(self.clock.wall()),
        }
    }

    /// Installs and processes for one request. Installs are collected in `installed`, for
    /// [`Sandbox::record`] once the request is done.
    fn services<'a>(&self, installed: &'a mut Vec<InstallDone>) -> RequestServices<'a> {
        let python_unavailable = self.python_unavailable().map(|e| e.message);
        RequestServices {
            installer: self.installer(),
            have: self
                .pyodide_packages
                .iter()
                .map(|p| p.name.clone())
                .collect(),
            installed,
            depth: 0,
            options: WorkerOptions {
                program: self.runtime.worker.clone(),
                assets: Assets::new(),
                vfs: Vfs::default(),
                require_lockdown: self.config.isolation.minimum == IsolationLevel::Locked,
                clock: Arc::clone(&self.clock),
                memory_mb: self.config.limits.memory_mb,
                output_bytes: self.config.limits.output_bytes,
                network: Network::with_transport(&self.config.network, Arc::clone(&self.transport)),
            },
            python_unavailable,
            writable: std::iter::once(self.config.fs.cwd.clone())
                .chain(SCRATCH_DIRS.iter().map(|d| (*d).to_owned()))
                .collect(),
            output_bytes: self.config.limits.output_bytes,
            fixed_epoch: self
                .config
                .deterministic
                .then(|| i64::try_from(epoch_ms(self.clock.wall()) / 1000).unwrap_or(i64::MAX)),
        }
    }

    /// Keep what an install brought: Pyodide's packages as worker assets (for this worker and the
    /// next), and a note that Python's import caches are stale.
    fn record(&mut self, done: InstallDone) -> Vec<InstalledPackage> {
        if done.python_changed {
            self.python_stale = true;
        }
        for package in done.pyodide {
            if let Some(worker) = self.worker.as_mut() {
                worker.add_asset(
                    format!("{PYODIDE_ASSETS}/{}", package.file_name),
                    Arc::clone(&package.bytes),
                );
            }
            self.pyodide_packages.push(package);
        }
        done.installed
    }

    /// The bytes of a file.
    ///
    /// # Errors
    ///
    /// Filesystem errors ([`ErrorCode::NotFound`], [`ErrorCode::IsADirectory`]…), [`ErrorCode::Closed`].
    pub fn fs_read(&self, path: &str) -> Result<Vec<u8>, SandboxError> {
        let path = self.absolute(path);
        Ok(self.worker()?.vfs().read(&path)?.to_vec())
    }

    /// Write a file, replacing it if it exists and creating missing parent directories.
    ///
    /// # Errors
    ///
    /// Filesystem errors ([`ErrorCode::NoSpace`], [`ErrorCode::IsADirectory`]…), [`ErrorCode::Closed`].
    pub fn fs_write(&mut self, path: &str, bytes: Vec<u8>) -> Result<(), SandboxError> {
        let path = self.absolute(path);
        let vfs = self.vfs_now()?;
        if let Some((parent, _)) = path.rsplit_once('/')
            && !parent.is_empty()
        {
            vfs.create_dir_all(parent)?;
        }
        Ok(vfs.write(&path, bytes)?)
    }

    /// The entries of a directory, sorted by name.
    ///
    /// # Errors
    ///
    /// Filesystem errors ([`ErrorCode::NotFound`], [`ErrorCode::NotADirectory`]…), [`ErrorCode::Closed`].
    pub fn fs_list(&self, path: &str) -> Result<Vec<ListEntry>, SandboxError> {
        let path = self.absolute(path);
        let vfs = self.worker()?.vfs();
        let mut entries = Vec::new();
        for entry in vfs.read_dir(&path)? {
            let child = format!("{}/{}", path.trim_end_matches('/'), entry.name);
            let size = vfs.metadata(&child)?.len;
            entries.push(ListEntry {
                name: entry.name,
                kind: entry.kind.into(),
                size,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    /// What is at `path`.
    ///
    /// # Errors
    ///
    /// Filesystem errors ([`ErrorCode::NotFound`]…), [`ErrorCode::Closed`].
    pub fn fs_stat(&self, path: &str) -> Result<FileInfo, SandboxError> {
        let path = self.absolute(path);
        let meta = self.worker()?.vfs().metadata(&path)?;
        Ok(FileInfo {
            kind: meta.kind.into(),
            size: meta.len,
            modified_ms: meta.modified_ms,
        })
    }

    /// Whether anything is at `path`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Closed`].
    pub fn fs_exists(&self, path: &str) -> Result<bool, SandboxError> {
        let path = self.absolute(path);
        Ok(self.worker()?.vfs().exists(&path))
    }

    /// Create a directory and any missing parents. An existing directory is fine.
    ///
    /// # Errors
    ///
    /// Filesystem errors ([`ErrorCode::NotADirectory`], [`ErrorCode::NoSpace`]…), [`ErrorCode::Closed`].
    pub fn fs_mkdir(&mut self, path: &str) -> Result<(), SandboxError> {
        let path = self.absolute(path);
        Ok(self.vfs_now()?.create_dir_all(&path)?)
    }

    /// Remove a file or an empty directory; with `recursive`, a directory and everything in it.
    ///
    /// # Errors
    ///
    /// Filesystem errors ([`ErrorCode::NotFound`], [`ErrorCode::NotEmpty`]…), [`ErrorCode::Closed`].
    pub fn fs_remove(&mut self, path: &str, recursive: bool) -> Result<(), SandboxError> {
        let path = self.absolute(path);
        let vfs = self.vfs_now()?;
        if recursive {
            return Ok(vfs.remove_all(&path)?);
        }
        match vfs.metadata(&path)?.kind {
            Kind::File => Ok(vfs.remove_file(&path)?),
            Kind::Dir => Ok(vfs.remove_dir(&path)?),
        }
    }

    /// Move a file or directory, replacing a file at `to`.
    ///
    /// # Errors
    ///
    /// Filesystem errors ([`ErrorCode::NotFound`], [`ErrorCode::InvalidPath`]…), [`ErrorCode::Closed`].
    pub fn fs_rename(&mut self, from: &str, to: &str) -> Result<(), SandboxError> {
        let (from, to) = (self.absolute(from), self.absolute(to));
        Ok(self.vfs_now()?.rename(&from, &to)?)
    }

    /// Bytes that can still be written before `fs.max_bytes`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Closed`].
    pub fn fs_free_bytes(&self) -> Result<u64, SandboxError> {
        Ok(self.worker()?.vfs().free_bytes())
    }

    /// The absolute sandbox path for `path`. A relative path is relative to the working directory,
    /// as it is for guest code; an empty path is the working directory.
    #[must_use]
    pub fn absolute(&self, path: &str) -> String {
        let cwd = self.config.fs.cwd.trim_end_matches('/');
        match path {
            "" | "." => self.config.fs.cwd.clone(),
            p if p.starts_with('/') => p.to_owned(),
            p => format!("{cwd}/{p}"),
        }
    }

    fn worker(&self) -> Result<&Worker, SandboxError> {
        self.worker.as_ref().ok_or_else(closed)
    }

    fn worker_mut(&mut self) -> Result<&mut Worker, SandboxError> {
        self.worker.as_mut().ok_or_else(closed)
    }

    /// The VFS, with its clock set for the change about to be made.
    fn vfs_now(&mut self) -> Result<&mut Vfs, SandboxError> {
        let now = epoch_ms(self.clock.wall());
        let vfs = self.worker_mut()?.vfs_mut();
        vfs.set_now(now);
        Ok(vfs)
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.config.limits.timeout_s)
    }

    fn spawn(&self, vfs: Vfs) -> Result<Worker, SandboxError> {
        let mut assets = Assets::new();
        if let Some(dir) = &self.runtime.pyodide {
            assets = pyodide_assets(dir)?;
        }
        for package in &self.pyodide_packages {
            assets.insert(
                format!("{PYODIDE_ASSETS}/{}", package.file_name),
                Arc::clone(&package.bytes),
            );
        }
        let worker = Worker::spawn(WorkerOptions {
            program: self.runtime.worker.clone(),
            assets,
            vfs,
            require_lockdown: self.config.isolation.minimum == IsolationLevel::Locked,
            clock: Arc::clone(&self.clock),
            memory_mb: self.config.limits.memory_mb,
            output_bytes: self.config.limits.output_bytes,
            network: Network::with_transport(&self.config.network, Arc::clone(&self.transport)),
        });
        match worker {
            Ok(worker) => Ok(worker),
            Err(WorkerError::NotLocked(report)) => Err(SandboxError::at(
                ErrorCode::IsolationUnavailable,
                "isolation.minimum",
                format!(
                    "this host can't lock the worker down ({}); set isolation.minimum to \
                     \"process\" to run without OS lockdown",
                    describe_lockdown(&report)
                ),
            )),
            Err(e @ WorkerError::Spawn { .. }) => {
                Err(SandboxError::new(ErrorCode::RuntimeNotFound, e.to_string()))
            }
            Err(e) => Err(SandboxError::new(ErrorCode::WorkerFailed, e.to_string())),
        }
    }

    /// Run guest code on the worker, killing it after `limit`: `limits.timeout_s`, plus a grace
    /// period where the worker stops the code itself.
    fn with_worker<T>(
        &mut self,
        limit: Duration,
        f: impl FnOnce(&mut Worker) -> Result<T, WorkerError>,
    ) -> Result<T, SandboxError> {
        let timeout = self.config.limits.timeout_s;
        self.with_limited_worker(
            limit,
            &format!("the run took longer than {timeout}s (limits.timeout_s)"),
            f,
        )
    }

    /// Start Python or load packages into it: the sandbox's own work, with its own time limit.
    fn with_starting_python<T>(
        &mut self,
        f: impl FnOnce(&mut Worker) -> Result<T, WorkerError>,
    ) -> Result<T, SandboxError> {
        let limit = PYTHON_START_LIMIT;
        self.with_limited_worker(
            limit,
            &format!("starting Python took longer than {}s", limit.as_secs()),
            f,
        )
    }

    /// Run `f` on the worker with a time limit. If the worker times out or fails, replace it with
    /// a fresh one over the same filesystem (Python starts again on its next run).
    fn with_limited_worker<T>(
        &mut self,
        limit: Duration,
        too_slow: &str,
        f: impl FnOnce(&mut Worker) -> Result<T, WorkerError>,
    ) -> Result<T, SandboxError> {
        let worker = self.worker_mut()?;
        worker.set_timeout(Some(limit));
        let e = match f(worker) {
            Ok(value) => return Ok(value),
            Err(e) => e,
        };
        let error = match e {
            WorkerError::Timeout(_) => SandboxError::new(
                ErrorCode::Timeout,
                format!("{too_slow} and was stopped; files are kept, interpreter state is lost"),
            ),
            WorkerError::MemoryLimit(mb) => SandboxError::new(
                ErrorCode::MemoryLimit,
                format!(
                    "the run used more than {mb} MiB of memory (limits.memory_mb) and was \
                     stopped; files are kept, interpreter state is lost"
                ),
            ),
            e => SandboxError::new(
                ErrorCode::WorkerFailed,
                format!("the worker failed ({e}); files are kept, interpreter state is lost"),
            ),
        };
        if let Some(dead) = self.worker.take() {
            self.python_started = false;
            self.worker = Some(self.spawn(dead.into_vfs())?);
        }
        Err(error)
    }

    fn result(&self, outcome: RunOutcome, duration: Duration) -> RunResult {
        let RunOutcome::Exit {
            code,
            stdout,
            stderr,
            dropped,
        } = outcome;
        let limit = usize::try_from(self.config.limits.output_bytes).unwrap_or(usize::MAX);
        RunResult {
            stdout: truncate(stdout, limit, dropped.0),
            stderr: truncate(stderr, limit, dropped.1),
            exit_code: code,
            duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
        }
    }
}

/// How guest code reaches the engine's internal helpers.
const INTERNAL: &str = "globalThis[Symbol.for(\"trapezium.internal\")]";

enum RunOutcome {
    Exit {
        code: i32,
        stdout: String,
        stderr: String,
        /// Bytes the worker dropped past the output limit.
        dropped: (u64, u64),
    },
}

impl RunOutcome {
    /// A settled run is exit code `code(value)`; a thrown error is exit 1 with the error on stderr.
    fn from_eval(outcome: EvalOutcome, code: impl FnOnce(&serde_json::Value) -> i32) -> Self {
        let EvalOutcome {
            result,
            stdout,
            mut stderr,
            stdout_dropped,
            stderr_dropped,
        } = outcome;
        let code = match result {
            Ok(value) => code(&value),
            Err(message) => {
                if !stderr.is_empty() && !stderr.ends_with('\n') {
                    stderr.push('\n');
                }
                stderr.push_str(&message);
                stderr.push('\n');
                1
            }
        };
        Self::Exit {
            code,
            stdout,
            stderr,
            dropped: (stdout_dropped, stderr_dropped),
        }
    }
}

/// What an install needs, apart from the filesystem: it runs while the worker is borrowed (for a
/// shell script's `pip install`), so it can't hold the sandbox.
struct Installer {
    packages: PackagesConfig,
    fetch: Arc<dyn Fetch + Send + Sync>,
    pyodide: Option<PathBuf>,
    now: u64,
}

/// What one request's guest code gets beyond its files: installs from scripts, and processes,
/// each a new worker running the process's script in its shell over the same files (ADR 0023).
struct RequestServices<'a> {
    installer: Installer,
    /// Pyodide's packages installed so far, by name: what a process's Python loads.
    have: Vec<String>,
    installed: &'a mut Vec<InstallDone>,
    /// Processes started and not yet finished, one inside another.
    depth: usize,
    /// How to start a process's worker (its files and assets are the caller's at the time).
    options: WorkerOptions,
    python_unavailable: Option<String>,
    /// Python's writable mounts.
    writable: Vec<String>,
    output_bytes: u64,
    fixed_epoch: Option<i64>,
}

impl Services for RequestServices<'_> {
    fn install(&mut self, vfs: &mut Vfs, assets: &mut Assets, call: &InstallRequest<'_>) -> Reply {
        match self
            .installer
            .install(vfs, call.cwd, call.npm, call.pypi, &self.have, call.upgrade)
        {
            Ok(done) => {
                for p in &done.pyodide {
                    assets.insert(
                        format!("{PYODIDE_ASSETS}/{}", p.file_name),
                        Arc::clone(&p.bytes),
                    );
                    self.have.push(p.name.clone());
                }
                let reply = Reply::Installed {
                    packages: done
                        .installed
                        .iter()
                        .map(|p| format!("{}-{}", p.name, p.version))
                        .collect(),
                    satisfied: done
                        .satisfied
                        .iter()
                        .map(|p| format!("{}=={}", p.name, p.version))
                        .collect(),
                    load: done.pyodide.iter().map(|p| p.name.clone()).collect(),
                    refresh: done.python_changed,
                    error: None,
                };
                self.installed.push(done);
                reply
            }
            Err(e) => Reply::Installed {
                packages: Vec::new(),
                satisfied: Vec::new(),
                load: Vec::new(),
                refresh: false,
                error: Some(format!("{} ({})", e.message, code_name(e.code))),
            },
        }
    }

    fn spawn(
        &mut self,
        vfs: &mut Vfs,
        assets: &mut Assets,
        request: SpawnRequest,
    ) -> Result<SpawnOutcome, String> {
        if self.depth >= MAX_PROCESS_DEPTH {
            return Err(format!(
                "too many processes inside one another (at most {MAX_PROCESS_DEPTH})"
            ));
        }
        let python = match &self.python_unavailable {
            Some(why) => PythonSetup {
                unavailable: Some(why.clone()),
                ..PythonSetup::default()
            },
            None => {
                vfs.create_dir_all(pypi::SITE_PACKAGES)
                    .map_err(|e| e.to_string())?;
                PythonSetup {
                    unavailable: None,
                    start: Some(serde_json::json!({
                        "sitePackages": pypi::SITE_PACKAGES,
                        "writable": self.writable,
                        "cwd": request.cwd,
                    })),
                    load: self.have.clone(),
                    invalidate_caches: false,
                }
            }
        };
        let timeout = request.timeout.unwrap_or(PROCESS_TIMEOUT);
        let shell = ShellRequest {
            script: request.script,
            cwd: request.cwd,
            env: request.env,
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            output_bytes: self.output_bytes,
            fixed_epoch: self.fixed_epoch,
            python,
        };
        let mut child = Worker::spawn(WorkerOptions {
            vfs: vfs.clone(),
            assets: assets.clone(),
            ..self.options.clone()
        })
        .map_err(|e| format!("the process couldn't start: {e}"))?;
        // The child's shell stops the script at its limit; killing it is the backstop.
        child.set_timeout(Some(timeout + SHELL_GRACE));
        self.depth += 1;
        let ran = child.shell_with_stdin(&shell, &request.stdin, self);
        self.depth -= 1;
        // What it changed stays changed, however it ended.
        let (child_vfs, child_assets) = child.into_parts();
        *vfs = child_vfs;
        *assets = child_assets;
        match ran {
            Ok(outcome) => {
                let result: ShellResult = match &outcome.result {
                    Ok(value) => serde_json::from_value(value.clone())
                        .map_err(|e| format!("bad shell result: {e}"))?,
                    Err(message) => return Err(message.clone()),
                };
                Ok(SpawnOutcome {
                    exit_code: result.exit_code,
                    stdout: outcome.stdout.into_bytes(),
                    stderr: outcome.stderr.into_bytes(),
                    timed_out: result.timed_out,
                })
            }
            Err(WorkerError::Timeout(_)) => Ok(SpawnOutcome {
                exit_code: 124,
                timed_out: true,
                ..SpawnOutcome::default()
            }),
            Err(WorkerError::MemoryLimit(mb)) => Ok(SpawnOutcome {
                exit_code: 137,
                stderr: format!(
                    "the process used more than {mb} MiB of memory (limits.memory_mb) and was \
                     stopped\n"
                )
                .into_bytes(),
                ..SpawnOutcome::default()
            }),
            Err(e) => Err(format!("the process failed: {e}")),
        }
    }
}

/// What an install did.
struct InstallDone {
    installed: Vec<InstalledPackage>,
    /// Requested packages already installed in a version that satisfies the request.
    satisfied: Vec<InstalledPackage>,
    /// Pyodide's packages it brought, verified, dependencies first.
    pyodide: Vec<PyodidePackage>,
    /// Wheels or Pyodide packages were added for Python.
    python_changed: bool,
}

impl Installer {
    /// Install into `vfs`: npm packages into `<cwd>/node_modules`, Python packages into
    /// site-packages, Pyodide's packages (except those in `have`) fetched and verified.
    fn install(
        &self,
        vfs: &mut Vfs,
        cwd: &str,
        npm_specs: &[String],
        pypi_specs: &[String],
        have: &[String],
        upgrade: bool,
    ) -> Result<InstallDone, SandboxError> {
        let PackagesConfig {
            install,
            registries,
            ..
        } = &self.packages;
        if !install {
            return Err(SandboxError::new(
                ErrorCode::InstallDisabled,
                "installing packages is disabled (packages.install)",
            ));
        }
        let (assets, lock) = match (&self.pyodide, pypi_specs.is_empty()) {
            (Some(dir), false) => (Some(pyodide_assets(dir)?), Some(pyodide_lock(dir)?)),
            _ => (None, None),
        };
        vfs.set_now(self.now);
        let mut done = InstallDone {
            installed: Vec::new(),
            satisfied: Vec::new(),
            pyodide: Vec::new(),
            python_changed: false,
        };
        let tag = |ecosystem, list: Vec<Installed>| {
            list.into_iter().map(move |p| InstalledPackage {
                ecosystem,
                name: p.name,
                version: p.version,
            })
        };
        if !npm_specs.is_empty() {
            let specs: Vec<&str> = npm_specs.iter().map(String::as_str).collect();
            let npm =
                npm::install_detailed(vfs, self.fetch.as_ref(), &registries.npm, cwd, &specs)?;
            done.installed.extend(tag("npm", npm.installed));
            done.satisfied.extend(tag("npm", npm.satisfied));
        }
        if !pypi_specs.is_empty() {
            let specs: Vec<&str> = pypi_specs.iter().map(String::as_str).collect();
            let python = pypi::install_with(
                vfs,
                self.fetch.as_ref(),
                &registries.pypi,
                pypi::SITE_PACKAGES,
                &specs,
                &pypi::pyodide_environment(),
                lock.as_deref(),
                upgrade,
            )?;
            done.python_changed = !python.wheels.is_empty() || !python.pyodide.is_empty();
            done.installed.extend(tag("pypi", python.wheels));
            done.satisfied.extend(tag("pypi", python.satisfied));
            // Every file is fetched and verified before any is recorded.
            for package in python.pyodide {
                if have.contains(&package.name) {
                    done.satisfied.push(InstalledPackage {
                        ecosystem: "pyodide",
                        name: package.name.clone(),
                        version: package.version.clone(),
                    });
                    continue;
                }
                let bytes = pyodide_file(
                    self.fetch.as_ref(),
                    &registries.pyodide,
                    assets.as_ref(),
                    &package,
                )?;
                done.installed.push(InstalledPackage {
                    ecosystem: "pyodide",
                    name: package.name.clone(),
                    version: package.version.clone(),
                });
                done.pyodide.push(PyodidePackage {
                    name: package.name,
                    file_name: package.file_name,
                    bytes,
                });
            }
        }
        Ok(done)
    }
}

/// An error code's name as the bindings see it (`package_not_found`).
fn code_name(code: ErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn closed() -> SandboxError {
    SandboxError::new(ErrorCode::Closed, "the sandbox is closed")
}

/// How [`Sandbox::new`] downloads packages: over HTTP(S), reaching private and other special
/// addresses only at the configured registries (`packages.registries`), never at a URL a
/// registry's metadata names.
#[must_use]
pub fn registry_fetch(config: &Config) -> Arc<dyn Fetch + Send + Sync> {
    let r = &config.packages.registries;
    Arc::new(HttpFetch::trusting([
        r.npm.as_str(),
        r.pypi.as_str(),
        r.pyodide.as_str(),
    ]))
}

/// Options that are valid configuration but not implemented yet. Failing loudly beats silently
/// ignoring a security-relevant setting.
fn check_supported(config: &Config) -> Result<(), SandboxError> {
    let unsupported = |path: &str, what: &str| {
        Err(SandboxError::at(
            ErrorCode::UnsupportedOption,
            path,
            format!("{what} isn't supported yet"),
        ))
    };
    if !config.fs.mounts.is_empty() {
        return unsupported("fs.mounts", "mounting host directories");
    }
    if config.packages.cache == CacheMode::Disk {
        return unsupported("packages.cache", "caching packages on disk");
    }
    if config.limits.max_concurrent_execs > 1 {
        return unsupported(
            "limits.max_concurrent_execs",
            "running more than one execution at once in a sandbox",
        );
    }
    if config.pool.size > 0 {
        return unsupported("pool.size", "a pool of pre-warmed workers");
    }
    if config.isolation.mode == IsolationMode::InProcess {
        return unsupported("isolation.mode", "running guest code in the host process");
    }
    if config.isolation.backend == Backend::Native {
        return unsupported("isolation.backend", "the native backend");
    }
    Ok(())
}

fn describe_lockdown(report: &LockdownReport) -> String {
    if let Some(problem) = &report.problem {
        return problem.clone();
    }
    let on = |b: bool| if b { "on" } else { "off" };
    format!(
        "no_new_privs {}, syscall filter {}",
        on(report.no_new_privs),
        on(report.syscall_filter)
    )
}

/// The Pyodide files as engine assets, read once per process and directory.
fn pyodide_assets(dir: &Path) -> Result<Assets, SandboxError> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Assets>>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(assets) = cache.get(dir) {
        return Ok(assets.clone());
    }
    let mut assets = Assets::new();
    assets.insert_dir(PYODIDE_ASSETS, dir).map_err(|e| {
        SandboxError::new(
            ErrorCode::RuntimeNotFound,
            format!("reading the Python runtime in {}: {e}", dir.display()),
        )
    })?;
    assets.set_cwd(PYODIDE_ASSETS);
    cache.insert(dir.to_owned(), assets.clone());
    Ok(assets)
}

/// Where the Pyodide files are in the engine's assets.
const PYODIDE_ASSETS: &str = "/assets/pyodide";

/// The runtime's `pyodide-lock.json`, parsed once per process and directory.
fn pyodide_lock(dir: &Path) -> Result<Arc<Lock>, SandboxError> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Lock>>>> = OnceLock::new();
    if let Some(lock) = CACHE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(dir)
    {
        return Ok(Arc::clone(lock));
    }
    let assets = pyodide_assets(dir)?;
    let bytes = assets
        .get(&format!("{PYODIDE_ASSETS}/pyodide-lock.json"))
        .ok_or_else(|| {
            SandboxError::new(
                ErrorCode::RuntimeNotFound,
                format!(
                    "the Python runtime in {} has no pyodide-lock.json; reinstall the package",
                    dir.display()
                ),
            )
        })?;
    let lock = Arc::new(Lock::parse(bytes)?);
    CACHE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(dir.to_owned(), Arc::clone(&lock));
    Ok(lock)
}

/// A Pyodide package's file, checked against the lock: from the runtime directory if it ships
/// there, else downloaded from `index_url` (once per process).
fn pyodide_file(
    fetch: &dyn Fetch,
    index_url: &str,
    assets: Option<&Assets>,
    package: &LockPackage,
) -> Result<Arc<[u8]>, SandboxError> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<[u8]>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let key = package.sha256.to_ascii_lowercase();
    if let Some(bytes) = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return Ok(Arc::clone(bytes));
    }
    let local = assets
        .and_then(|a| a.get(&format!("{PYODIDE_ASSETS}/{}", package.file_name)))
        .filter(|bytes| pyodide::verify(package, bytes));
    let bytes = match local {
        Some(bytes) => Arc::clone(bytes),
        None => pyodide::download(fetch, index_url, package)?.into(),
    };
    cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, Arc::clone(&bytes));
    Ok(bytes)
}

/// Cut `text` to at most `limit` bytes (on a character boundary) and say how much was dropped,
/// counting the `already` bytes the worker dropped before sending it.
fn truncate(mut text: String, limit: usize, already: u64) -> String {
    if text.len() <= limit && already == 0 {
        return text;
    }
    let mut end = limit.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = (text.len() - end) as u64;
    text.truncate(end);
    if already == trapezium_ipc::DROPPED_UNKNOWN {
        text.push_str("\n[trapezium: output truncated]\n");
    } else {
        let dropped = cut.saturating_add(already);
        text.push_str(&format!(
            "\n[trapezium: output truncated, {dropped} more bytes]\n"
        ));
    }
    text
}

fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned())
}

fn epoch_ms(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn truncates_on_a_char_boundary() {
        assert_eq!(truncate("abc".into(), 3, 0), "abc");
        // 12 bytes; byte 2 is inside the first `é`, so the cut falls back to byte 1.
        let text = "aé".repeat(4);
        assert_eq!(
            truncate(text.clone(), 4, 0),
            "aéa\n[trapezium: output truncated, 8 more bytes]\n"
        );
        assert_eq!(
            truncate(text, 2, 0),
            "a\n[trapezium: output truncated, 11 more bytes]\n"
        );
    }

    #[test]
    fn marks_output_cut_by_an_unknown_amount() {
        assert_eq!(
            truncate("abc".into(), 3, trapezium_ipc::DROPPED_UNKNOWN),
            "abc\n[trapezium: output truncated]\n"
        );
        assert_eq!(
            truncate("abc".into(), 3, 5),
            "abc\n[trapezium: output truncated, 5 more bytes]\n"
        );
    }

    #[test]
    fn unsupported_options_fail_loudly() {
        for (options, path) in [
            (
                r#"{"fs": {"mounts": [{"host_path": "/data", "sandbox_path": "/data"}]}}"#,
                "fs.mounts",
            ),
            (r#"{"packages": {"cache": "disk"}}"#, "packages.cache"),
            (
                r#"{"limits": {"max_concurrent_execs": 2}}"#,
                "limits.max_concurrent_execs",
            ),
            (r#"{"pool": {"size": 1}}"#, "pool.size"),
            (
                r#"{"isolation": {"mode": "in_process", "minimum": "in_process"}}"#,
                "isolation.mode",
            ),
            (
                r#"{"isolation": {"backend": "native"}}"#,
                "isolation.backend",
            ),
        ] {
            let err = check_supported(&crate::config::resolve(options).unwrap()).unwrap_err();
            assert_eq!(
                (err.code, err.path.as_str()),
                (ErrorCode::UnsupportedOption, path)
            );
        }
    }

    /// The defaults, every preset and spelling a default out all describe what really happens.
    #[test]
    fn defaults_and_presets_are_supported() {
        assert!(check_supported(&Config::default()).is_ok());
        for preset in crate::config::Preset::ALL {
            let options = serde_json::json!({ "preset": preset.name() }).to_string();
            let config = crate::config::resolve(&options).unwrap();
            assert!(check_supported(&config).is_ok(), "{}", preset.name());
        }
        let explicit = r#"{"pool": {"size": 0}, "limits": {"max_concurrent_execs": 1}, "packages": {"cache": "memory"}}"#;
        assert!(check_supported(&crate::config::resolve(explicit).unwrap()).is_ok());
    }

    #[test]
    fn maps_filesystem_and_package_errors() {
        let e: SandboxError = VfsError::NoSpace("/w/a".into()).into();
        assert_eq!((e.code, e.path.as_str()), (ErrorCode::NoSpace, "/w/a"));
        let e: SandboxError = PkgError::NoCompatibleWheel("torch".into()).into();
        assert_eq!(e.code, ErrorCode::NoCompatibleWheel);
        let e: SandboxError = PkgError::Vfs(VfsError::NotFound("/x".into())).into();
        assert_eq!(e.code, ErrorCode::NotFound);
    }

    #[test]
    fn locates_the_runtime_in_the_package() {
        let dir = std::env::temp_dir().join(format!("trz-runtime-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("runtime/pyodide")).unwrap();
        // Without the worker binary there's nothing to run.
        if std::env::var_os(WORKER_ENV).is_none() {
            let err = Runtime::locate(Some(&dir)).unwrap_err();
            assert_eq!(err.code, ErrorCode::RuntimeNotFound);
        }
        std::fs::write(dir.join("runtime").join(WORKER_BINARY), b"").unwrap();
        let runtime = Runtime::locate(Some(&dir)).unwrap();
        if std::env::var_os(WORKER_ENV).is_none() {
            assert_eq!(runtime.worker, dir.join("runtime").join(WORKER_BINARY));
        }
        if std::env::var_os(PYODIDE_ENV).is_none() {
            // An empty pyodide directory isn't a runtime.
            assert_eq!(runtime.pyodide, None);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
