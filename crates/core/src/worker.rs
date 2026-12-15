//! Host side of a worker process: spawn, handshake, run guest code, serve assets.
//!
//! The worker is a child process with an empty environment (except `TZ=UTC`), `/` as its working directory and the IPC
//! channel on stdin/stdout. Guest code is sent only after the worker reports `Ready` with a lockdown
//! that satisfies the configured minimum. See ADR 0003.

use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use trapezium_ipc::{
    Call, Frame, HostMsg, IpcError, LockdownReport, PROTOCOL_VERSION, Reply, ShellRequest,
    WorkerMsg, read_frame, write_frame,
};
use trapezium_vfs::Vfs;

use crate::assets::{AssetSource, Assets};
use crate::calls;
use crate::clock::Clock;
use crate::net::{HttpRequest, Network};
use crate::sandbox::PYTHON_START_LIMIT;

/// How long a worker gets to exit after `Shutdown` before it's killed.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(100);
/// How long to wait for a worker's exit status after its channel fails: a worker that dies closes
/// the channel a moment before the kernel reports how it ended.
const EXIT_WAIT: Duration = Duration::from_millis(500);

/// How to start a worker.
#[derive(Clone, Debug)]
pub struct WorkerOptions {
    /// Path to the `trapezium-worker` binary.
    pub program: PathBuf,
    /// Assets the worker may request.
    pub assets: Assets,
    /// The guest's filesystem, with its limits. The worker reads and writes it through host calls;
    /// it never holds it.
    pub vfs: Vfs,
    /// Refuse to run guest code unless the worker is locked down (`isolation.minimum = "locked"`).
    pub require_lockdown: bool,
    /// Stamps the modification times of guest writes ([`SystemClock`](crate::clock::SystemClock),
    /// or a fixed clock in deterministic mode and tests).
    pub clock: Arc<dyn Clock>,
    /// The most memory the worker process may use, in MiB (`limits.memory_mb`; 0 = no limit).
    /// The worker caps its JS heap to fit, and the host kills a worker that goes over during a
    /// request ([`WorkerError::MemoryLimit`]).
    pub memory_mb: u64,
    /// The most bytes of each of stdout and stderr a request keeps (`limits.output_bytes`); the
    /// worker counts the rest instead of sending it.
    pub output_bytes: u64,
    /// Answers guest HTTP requests ([`Call::Http`]) under the network policy. The default
    /// refuses them all.
    pub network: Network,
}

/// Errors from a worker.
#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    /// The worker couldn't be started.
    #[error("failed to start worker {program}: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
    /// The channel failed or the worker broke the protocol.
    #[error("worker channel: {0}")]
    Ipc(#[from] IpcError),
    /// The channel failed because the worker ended: how it ended (an exit code or a signal).
    #[error("{how}; worker channel: {source}")]
    Ended { how: String, source: IpcError },
    /// The worker reported a fatal error and exited.
    #[error("worker failed: {0}")]
    Fatal(String),
    /// The worker couldn't apply the lockdown that `require_lockdown` demands.
    #[error("worker isn't locked down on this host ({0:?}); refusing to run guest code")]
    NotLocked(LockdownReport),
    /// A request ran past its time limit and the worker was killed.
    #[error("timed out after {0:?}; the worker was stopped")]
    Timeout(Duration),
    /// A request took the worker past its memory limit (MiB) and the worker was stopped.
    #[error("used more than {0} MiB of memory; the worker was stopped")]
    MemoryLimit(u64),
}

/// A shell script's [`Call::Install`].
#[derive(Clone, Copy, Debug)]
pub struct InstallRequest<'a> {
    pub npm: &'a [String],
    pub pypi: &'a [String],
    /// The script's working directory (npm installs into its `node_modules`).
    pub cwd: &'a str,
    pub upgrade: bool,
}

/// A process guest code starts ([`Call::Spawn`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnRequest {
    pub script: String,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub stdin: Vec<u8>,
    /// Its time limit: the request's own, or what's left of the run that started it, whichever
    /// is shorter (`None` when neither limits it).
    pub timeout: Option<Duration>,
}

/// What a process did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnOutcome {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// It ran past its time limit and was stopped.
    pub timed_out: bool,
}

/// What a worker's requests get from the sandbox beyond its files: installs and processes. Given
/// the VFS and the assets (where Pyodide's packages go), which either may change.
pub trait Services {
    /// Answer a script's [`Call::Install`] with [`Reply::Installed`].
    fn install(
        &mut self,
        vfs: &mut Vfs,
        assets: &mut Assets,
        request: &InstallRequest<'_>,
    ) -> Reply;

    /// Run a process guest code started ([`Call::Spawn`]) to completion.
    ///
    /// # Errors
    ///
    /// Why it couldn't run at all.
    fn spawn(
        &mut self,
        vfs: &mut Vfs,
        assets: &mut Assets,
        request: SpawnRequest,
    ) -> Result<SpawnOutcome, String>;
}

/// The result of running guest code.
#[derive(Clone, Debug, PartialEq)]
pub struct EvalOutcome {
    /// The settled value as JSON, or the guest's error message.
    pub result: Result<serde_json::Value, String>,
    pub stdout: String,
    pub stderr: String,
    /// Bytes past the output limit, dropped by the worker.
    pub stdout_dropped: u64,
    pub stderr_dropped: u64,
}

/// A running worker process.
#[derive(Debug)]
pub struct Worker {
    /// Shared with the watchdog thread of a request that has a time limit.
    child: Arc<Mutex<Child>>,
    tx: BufWriter<ChildStdin>,
    rx: BufReader<ChildStdout>,
    assets: Assets,
    vfs: Vfs,
    clock: Arc<dyn Clock>,
    lockdown: LockdownReport,
    next_id: u64,
    timeout: Option<Duration>,
    memory_mb: u64,
    network: Network,
}

/// A spawn request for [`spawn_from_a_lasting_thread`]: the command, and where to send the child.
type ChildRequest = (Command, mpsc::Sender<std::io::Result<Child>>);

/// Spawn `command` from a thread that lives as long as the process. On Linux the worker asks to
/// be killed when its parent dies (`PR_SET_PDEATHSIG`), and the kernel's "parent" is the thread
/// that spawned it: spawned from a caller's short-lived thread (a Python thread per request, say),
/// the worker would be killed as soon as that thread exits.
fn spawn_from_a_lasting_thread(command: Command) -> std::io::Result<Child> {
    static SPAWNER: OnceLock<Option<Mutex<mpsc::Sender<ChildRequest>>>> = OnceLock::new();
    let spawner = SPAWNER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<ChildRequest>();
        std::thread::Builder::new()
            .name("trapezium-spawner".into())
            .spawn(move || {
                for (mut command, reply) in rx {
                    let _ = reply.send(command.spawn());
                }
            })
            .ok()
            .map(|_| Mutex::new(tx))
    });
    let Some(spawner) = spawner else {
        return Err(std::io::Error::other(
            "couldn't start the worker spawner thread",
        ));
    };
    let (reply, child) = mpsc::channel();
    spawner
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .send((command, reply))
        .map_err(|_| std::io::Error::other("the worker spawner thread is gone"))?;
    child
        .recv()
        .map_err(|_| std::io::Error::other("the worker spawner thread is gone"))?
}

impl Worker {
    /// Start a worker and wait until it's ready.
    ///
    /// # Errors
    ///
    /// [`WorkerError::NotLocked`] if `require_lockdown` is set and the worker couldn't lock itself
    /// down; otherwise spawn, protocol or worker errors.
    pub fn spawn(options: WorkerOptions) -> Result<Self, WorkerError> {
        let mut command = Command::new(&options.program);
        command
            .env_clear()
            // A fixed zone: guests get deterministic local time, and libc never opens
            // /etc/localtime (which the locked-down worker couldn't).
            .env("TZ", "UTC")
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        // Coverage builds only: let the worker write its profile (cargo-llvm-cov sets `cfg(coverage)`).
        #[cfg(coverage)]
        if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
            command.env("LLVM_PROFILE_FILE", profile);
        }
        let mut child =
            spawn_from_a_lasting_thread(command).map_err(|source| WorkerError::Spawn {
                program: options.program.display().to_string(),
                source,
            })?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(IpcError::Unexpected("worker stdio missing".into()).into());
        };
        let mut worker = Self {
            child: Arc::new(Mutex::new(child)),
            tx: BufWriter::new(stdin),
            rx: BufReader::new(stdout),
            assets: options.assets,
            vfs: options.vfs,
            clock: options.clock,
            lockdown: LockdownReport::default(),
            next_id: 0,
            timeout: None,
            memory_mb: options.memory_mb,
            network: options.network,
        };
        let hello = write_frame(
            &mut worker.tx,
            &HostMsg::Hello {
                protocol: PROTOCOL_VERSION,
                memory_mb: options.memory_mb,
                output_bytes: options.output_bytes,
            },
            &[],
        );
        if let Err(e) = hello {
            return Err(worker.explain(e.into()));
        }
        let ready = worker.recv().map_err(|e| worker.explain(e))?;
        match ready.msg {
            WorkerMsg::Ready { protocol, lockdown } if protocol == PROTOCOL_VERSION => {
                worker.lockdown = lockdown
            }
            other => return Err(IpcError::Unexpected(format!("{other:?}")).into()),
        }
        if options.require_lockdown && !worker.lockdown.is_locked() {
            return Err(WorkerError::NotLocked(worker.lockdown.clone()));
        }
        Ok(worker)
    }

    /// What lockdown the worker applied.
    #[must_use]
    pub fn lockdown(&self) -> &LockdownReport {
        &self.lockdown
    }

    /// The guest's filesystem, including what guest code wrote.
    #[must_use]
    pub fn vfs(&self) -> &Vfs {
        &self.vfs
    }

    /// The guest's filesystem, to change between runs (install packages, add files).
    pub fn vfs_mut(&mut self) -> &mut Vfs {
        &mut self.vfs
    }

    /// Add (or replace) a read-only asset the engine may read from now on.
    pub fn add_asset(&mut self, path: impl Into<String>, bytes: impl Into<Arc<[u8]>>) {
        self.assets.insert(path, bytes);
    }

    /// Stop the worker and keep its filesystem (to start a new worker over it).
    #[must_use]
    pub fn into_vfs(mut self) -> Vfs {
        std::mem::take(&mut self.vfs)
    }

    /// Limit each later request ([`Worker::eval`], [`Worker::run_module`], [`Worker::run_code`])
    /// to `limit`. A request that runs longer kills the worker and fails with
    /// [`WorkerError::Timeout`]; the worker can't be used after that.
    pub fn set_timeout(&mut self, limit: Option<Duration>) {
        self.timeout = limit;
    }

    /// Evaluate JS in the worker (a classic script; a returned promise is awaited).
    ///
    /// # Errors
    ///
    /// Channel and protocol errors. Guest errors are in [`EvalOutcome::result`].
    pub fn eval(&mut self, name: &str, code: &str) -> Result<EvalOutcome, WorkerError> {
        self.eval_with(name, code, None)
    }

    /// [`Worker::eval`], with installs and processes served by `services`.
    ///
    /// # Errors
    ///
    /// As for [`Worker::eval`].
    pub fn eval_with(
        &mut self,
        name: &str,
        code: &str,
        services: Option<&mut dyn Services>,
    ) -> Result<EvalOutcome, WorkerError> {
        let id = self.next_id();
        let msg = HostMsg::Eval {
            id,
            name: name.to_owned(),
        };
        self.run_with(id, &msg, code.as_bytes(), services)
    }

    /// Run the module at `path` in the VFS (JS or TS, ESM or CommonJS) as the main module.
    /// [`EvalOutcome::result`] is `null` on success.
    ///
    /// # Errors
    ///
    /// Channel and protocol errors. Guest errors are in [`EvalOutcome::result`].
    pub fn run_module(&mut self, path: &str) -> Result<EvalOutcome, WorkerError> {
        let id = self.next_id();
        let msg = HostMsg::RunModule {
            id,
            path: path.to_owned(),
        };
        self.run(id, &msg, &[])
    }

    /// Run `code` (JavaScript, ESM; TypeScript when `path` ends in `.ts`) as a module named `path`:
    /// imports resolve from its directory, but nothing is read from the VFS for `path` itself. Use a
    /// new `path` for every call. The guest's `process.env` is empty. [`EvalOutcome::result`] is
    /// the exit code on success.
    ///
    /// # Errors
    ///
    /// Channel and protocol errors. Guest errors are in [`EvalOutcome::result`].
    pub fn run_code(&mut self, path: &str, code: &str) -> Result<EvalOutcome, WorkerError> {
        self.run_code_with(path, code, &BTreeMap::new(), None)
    }

    /// [`Worker::run_code`], with `env` as the guest's `process.env` (the sandbox's `config.env`,
    /// never the host's environment) and installs and processes served by `services`.
    ///
    /// # Errors
    ///
    /// As for [`Worker::run_code`].
    pub fn run_code_with(
        &mut self,
        path: &str,
        code: &str,
        env: &BTreeMap<String, String>,
        services: Option<&mut dyn Services>,
    ) -> Result<EvalOutcome, WorkerError> {
        let id = self.next_id();
        let msg = HostMsg::RunCode {
            id,
            path: path.to_owned(),
            env: env.clone(),
        };
        self.run_with(id, &msg, code.as_bytes(), services)
    }

    /// Run a script in the worker's shell session. [`EvalOutcome::result`] is a
    /// [`trapezium_ipc::ShellResult`]; the output is the script's.
    ///
    /// # Errors
    ///
    /// Channel and protocol errors.
    ///
    /// The script's installs and processes are served by `services`.
    pub fn shell(
        &mut self,
        request: &ShellRequest,
        services: &mut dyn Services,
    ) -> Result<EvalOutcome, WorkerError> {
        self.shell_with_stdin(request, &[], services)
    }

    /// [`Worker::shell`], with `stdin` for the script's commands to read.
    ///
    /// # Errors
    ///
    /// As for [`Worker::shell`].
    pub fn shell_with_stdin(
        &mut self,
        request: &ShellRequest,
        stdin: &[u8],
        services: &mut dyn Services,
    ) -> Result<EvalOutcome, WorkerError> {
        let id = self.next_id();
        let mut body = serde_json::to_vec(request).map_err(IpcError::Header)?;
        body.extend_from_slice(stdin);
        let msg = HostMsg::Shell {
            id,
            stdin_bytes: stdin.len() as u64,
        };
        self.run_with(id, &msg, &body, Some(services))
    }

    /// The assets the worker may read (Pyodide's packages included).
    #[must_use]
    pub fn assets(&self) -> &Assets {
        &self.assets
    }

    /// Stop the worker and keep its filesystem and assets.
    #[must_use]
    pub fn into_parts(mut self) -> (Vfs, Assets) {
        (
            std::mem::take(&mut self.vfs),
            std::mem::take(&mut self.assets),
        )
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Send a request and serve the worker's asset and host-call requests until it's done, killing
    /// the worker if that takes longer than the time limit or more memory than the memory limit.
    fn run(&mut self, id: u64, msg: &HostMsg, body: &[u8]) -> Result<EvalOutcome, WorkerError> {
        self.run_with(id, msg, body, None)
    }

    fn run_with(
        &mut self,
        id: u64,
        msg: &HostMsg,
        body: &[u8],
        services: Option<&mut dyn Services>,
    ) -> Result<EvalOutcome, WorkerError> {
        let memory = (self.memory_mb > 0).then(|| self.memory_mb.saturating_mul(1 << 20));
        let watchdog = (self.timeout.is_some() || memory.is_some())
            .then(|| Watchdog::start(Arc::clone(&self.child), self.timeout, memory));
        let result = self
            .serve(id, msg, body, services, watchdog.as_ref())
            .map_err(|e| self.explain(e));
        match watchdog.map(Watchdog::stop) {
            Some(Some(Stopped::Timeout(limit))) => Err(WorkerError::Timeout(limit)),
            Some(Some(Stopped::Memory)) => Err(WorkerError::MemoryLimit(self.memory_mb)),
            _ => result,
        }
    }

    fn serve(
        &mut self,
        id: u64,
        msg: &HostMsg,
        body: &[u8],
        mut services: Option<&mut dyn Services>,
        watchdog: Option<&Watchdog>,
    ) -> Result<EvalOutcome, WorkerError> {
        write_frame(&mut self.tx, msg, body)?;
        let started = Instant::now();
        let mut untimed = UntimedClock::default();
        loop {
            let frame = self.recv()?;
            match frame.msg {
                WorkerMsg::Untimed { on } => {
                    untimed.set(on, Instant::now());
                    if let Some(w) = watchdog {
                        w.untimed(on);
                    }
                }
                WorkerMsg::Call {
                    id: req,
                    call:
                        Call::Http {
                            method,
                            url,
                            headers,
                            follow,
                        },
                } => {
                    // What's left of the run's time limit bounds the request, so the host is
                    // back to serve the worker (or see it stopped) by the deadline.
                    let now = Instant::now();
                    let left = self.timeout.map(|limit| {
                        (limit + untimed.at(now).min(PYTHON_START_LIMIT))
                            .saturating_sub(now.saturating_duration_since(started))
                            .max(Duration::from_millis(1))
                    });
                    let request = HttpRequest {
                        method,
                        url,
                        headers,
                        body: frame.body,
                    };
                    let (result, body) = match self.network.request(request, follow, left) {
                        Ok(r) => (
                            Ok(Reply::Http {
                                status: r.status,
                                status_text: r.status_text,
                                url: r.url,
                                headers: r.headers,
                            }),
                            r.body,
                        ),
                        Err(e) => (Err(e), Vec::new()),
                    };
                    write_frame(&mut self.tx, &HostMsg::Reply { id: req, result }, &body)?;
                }
                WorkerMsg::Call {
                    id: req,
                    call:
                        Call::Spawn {
                            script,
                            cwd,
                            env,
                            timeout_ms,
                        },
                } => {
                    let now = Instant::now();
                    let left = self.timeout.map(|limit| {
                        (limit + untimed.at(now).min(PYTHON_START_LIMIT))
                            .saturating_sub(now.saturating_duration_since(started))
                            .max(Duration::from_millis(1))
                    });
                    let own = timeout_ms.map(Duration::from_millis);
                    let request = SpawnRequest {
                        script,
                        cwd,
                        env,
                        stdin: frame.body,
                        timeout: match (own, left) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (a, b) => a.or(b),
                        },
                    };
                    self.vfs.set_now(epoch_ms(self.clock.wall()));
                    // The child's time counts against this run, as a real child's would.
                    let outcome = match services.as_mut() {
                        Some(s) => s.spawn(&mut self.vfs, &mut self.assets, request),
                        None => Err("processes can't be started here".to_owned()),
                    };
                    let (result, body) = match outcome {
                        Ok(out) => {
                            let stdout_bytes = out.stdout.len() as u64;
                            let mut body = out.stdout;
                            body.extend_from_slice(&out.stderr);
                            (
                                Ok(Reply::Spawned {
                                    exit_code: out.exit_code,
                                    stdout_bytes,
                                    timed_out: out.timed_out,
                                }),
                                body,
                            )
                        }
                        Err(message) => (
                            Err(trapezium_ipc::CallError {
                                code: trapezium_ipc::ErrorCode::Invalid,
                                message,
                            }),
                            Vec::new(),
                        ),
                    };
                    write_frame(&mut self.tx, &HostMsg::Reply { id: req, result }, &body)?;
                }
                WorkerMsg::AssetRequest { id: req, path } => {
                    let found = self.assets.read(&path);
                    let reply = HostMsg::Asset {
                        id: req,
                        found: found.is_some(),
                    };
                    write_frame(&mut self.tx, &reply, found.as_deref().unwrap_or_default())?;
                }
                WorkerMsg::Call {
                    id: req,
                    call:
                        Call::Install {
                            npm,
                            pypi,
                            cwd,
                            upgrade,
                        },
                } if services.is_some() => {
                    self.vfs.set_now(epoch_ms(self.clock.wall()));
                    let request = InstallRequest {
                        npm: &npm,
                        pypi: &pypi,
                        cwd: &cwd,
                        upgrade,
                    };
                    let reply = match services.as_mut() {
                        Some(s) => s.install(&mut self.vfs, &mut self.assets, &request),
                        None => continue,
                    };
                    let reply = HostMsg::Reply {
                        id: req,
                        result: Ok(reply),
                    };
                    write_frame(&mut self.tx, &reply, &[])?;
                }
                WorkerMsg::Call { id: req, call } => {
                    self.vfs.set_now(epoch_ms(self.clock.wall()));
                    let (result, body) = match calls::serve(&mut self.vfs, call, &frame.body) {
                        Ok((reply, body)) => (Ok(reply), body),
                        Err(e) => (Err(e), Vec::new()),
                    };
                    write_frame(&mut self.tx, &HostMsg::Reply { id: req, result }, &body)?;
                }
                WorkerMsg::EvalDone {
                    id: done,
                    result,
                    stdout_bytes,
                    stdout_dropped,
                    stderr_dropped,
                } if done == id => {
                    let split = usize::try_from(stdout_bytes)
                        .unwrap_or(usize::MAX)
                        .min(frame.body.len());
                    let (stdout, stderr) = frame.body.split_at(split);
                    return Ok(EvalOutcome {
                        result,
                        stdout: String::from_utf8_lossy(stdout).into_owned(),
                        stderr: String::from_utf8_lossy(stderr).into_owned(),
                        stdout_dropped,
                        stderr_dropped,
                    });
                }
                other => return Err(IpcError::Unexpected(format!("{other:?}")).into()),
            }
        }
    }

    /// If the channel closed or broke because the worker ended, say how it ended
    /// ([`WorkerError::Ended`]). Other errors, such as a worker breaking the protocol, and a worker
    /// that's still running, are unchanged.
    fn explain(&self, error: WorkerError) -> WorkerError {
        let WorkerError::Ipc(source @ (IpcError::Closed | IpcError::Io(_))) = error else {
            return error;
        };
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        let deadline = Instant::now() + EXIT_WAIT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return WorkerError::Ended {
                        how: describe_exit(status),
                        source,
                    };
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => return WorkerError::Ipc(source),
            }
        }
    }

    fn recv(&mut self) -> Result<Frame<WorkerMsg>, WorkerError> {
        match read_frame(&mut self.rx)? {
            Frame {
                msg: WorkerMsg::Fatal { message },
                ..
            } => Err(WorkerError::Fatal(message)),
            Frame {
                msg: WorkerMsg::OutOfMemory {},
                ..
            } => Err(WorkerError::MemoryLimit(self.memory_mb)),
            frame => Ok(frame),
        }
    }
}

/// How a worker ended, for [`WorkerError::Ended`]: its exit code, or the signal that killed it and
/// what that signal usually means here.
fn describe_exit(status: std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return match signal_meaning(signal) {
                Some((name, meaning)) => {
                    format!("the worker was killed by {name} (signal {signal}): {meaning}")
                }
                None => format!("the worker was killed by signal {signal}"),
            };
        }
    }
    match status.code() {
        Some(code) => format!("the worker exited with code {code}"),
        None => format!("the worker ended ({status})"),
    }
}

/// The signals a worker is likely to die of, with what each means for a worker.
#[cfg(unix)]
fn signal_meaning(signal: i32) -> Option<(&'static str, &'static str)> {
    #[cfg(target_os = "macos")]
    const SIGBUS: i32 = 10;
    #[cfg(not(target_os = "macos"))]
    const SIGBUS: i32 = 7;
    #[cfg(target_os = "macos")]
    const SIGSYS: i32 = 12;
    #[cfg(not(target_os = "macos"))]
    const SIGSYS: i32 = 31;
    Some(match signal {
        SIGSYS => ("SIGSYS", "a system call the lockdown doesn't allow"),
        11 => ("SIGSEGV", "a memory fault in the worker"),
        SIGBUS => ("SIGBUS", "a memory fault in the worker"),
        6 => ("SIGABRT", "the worker aborted"),
        9 => (
            "SIGKILL",
            "stopped from outside, for example by the system when memory runs out",
        ),
        _ => return None,
    })
}

/// A wall-clock time in ms since the Unix epoch (0 before it), for VFS modification times.
fn epoch_ms(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// How often the watchdog samples the worker's memory. A fast allocator can overshoot the limit by
/// what it allocates in this time; on Linux the worker's data-segment limit catches bursts first.
const MEMORY_POLL: Duration = Duration::from_millis(5);

/// What the request's thread tells its watchdog.
enum Watch {
    /// The request is done.
    Done,
    /// [`WorkerMsg::Untimed`].
    Untimed(bool),
}

/// Why the watchdog stopped a worker.
#[derive(Clone, Copy, Debug)]
enum Stopped {
    Timeout(Duration),
    Memory,
}

/// Kills a worker whose request runs past its time limit or memory limit (in bytes). Runs on its own thread for one request.
///
/// Time the worker marks as untimed ([`WorkerMsg::Untimed`]) extends the time limit, up to
/// [`PYTHON_START_LIMIT`] for the whole request: a worker can't buy itself more than that.
struct Watchdog {
    done: mpsc::Sender<Watch>,
    stopped: Arc<Mutex<Option<Stopped>>>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    fn start(child: Arc<Mutex<Child>>, timeout: Option<Duration>, memory: Option<u64>) -> Self {
        let (done, finished) = mpsc::channel::<Watch>();
        let stopped = Arc::new(Mutex::new(None));
        let reason = Arc::clone(&stopped);
        let pid = child.lock().unwrap_or_else(PoisonError::into_inner).id();
        let thread = std::thread::spawn(move || {
            let sampler = MemorySampler::new(pid);
            let start = Instant::now();
            let mut clock = UntimedClock::default();
            loop {
                let now = Instant::now();
                let deadline = timeout.map(|t| start + t + clock.at(now));
                let wait = match deadline {
                    // While untimed time runs the deadline moves with it: look again when the
                    // allowance would run out.
                    Some(_) if clock.running(now) => clock.left(now),
                    Some(d) => d.saturating_duration_since(now),
                    None => MEMORY_POLL,
                };
                let wait = if memory.is_some() {
                    wait.min(MEMORY_POLL)
                } else {
                    wait
                };
                match finished.recv_timeout(wait) {
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(Watch::Untimed(on)) => {
                        clock.set(on, Instant::now());
                        continue;
                    }
                    Ok(Watch::Done) | Err(RecvTimeoutError::Disconnected) => return,
                }
                let now = Instant::now();
                let why = if let Some(t) = timeout
                    && now >= start + t + clock.at(now)
                {
                    Some(Stopped::Timeout(t))
                } else if let Some(limit) = memory
                    && sampler.used().is_some_and(|used| used > limit)
                {
                    Some(Stopped::Memory)
                } else {
                    None
                };
                if let Some(why) = why {
                    *reason.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
                    let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
                    return;
                }
            }
        });
        Self {
            done,
            stopped,
            thread: Some(thread),
        }
    }

    /// End the watch. Returns why the worker was killed, if it was.
    fn stop(mut self) -> Option<Stopped> {
        self.join();
        *self.stopped.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The worker started or ended untimed time.
    fn untimed(&self, on: bool) {
        let _ = self.done.send(Watch::Untimed(on));
    }

    fn join(&mut self) {
        let _ = self.done.send(Watch::Done);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watchdog {
    /// The thread ends as soon as it sees `done`; joining keeps it from outliving the request.
    fn drop(&mut self) {
        self.join();
    }
}

/// The untimed time of one request: what has passed, and when the current stretch started.
#[derive(Default)]
struct UntimedClock {
    passed: Duration,
    since: Option<Instant>,
}

impl UntimedClock {
    fn set(&mut self, on: bool, now: Instant) {
        match (on, self.since) {
            (true, None) => self.since = Some(now),
            (false, Some(since)) => {
                self.passed = self
                    .passed
                    .saturating_add(now.saturating_duration_since(since));
                self.since = None;
            }
            _ => {}
        }
    }

    /// The untimed time as of `now`, capped at [`PYTHON_START_LIMIT`].
    fn at(&self, now: Instant) -> Duration {
        let current = self
            .since
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        self.passed.saturating_add(current).min(PYTHON_START_LIMIT)
    }

    /// Untimed time is running and the cap isn't reached.
    fn running(&self, now: Instant) -> bool {
        self.since.is_some() && self.at(now) < PYTHON_START_LIMIT
    }

    /// How long until the cap is reached.
    fn left(&self, now: Instant) -> Duration {
        PYTHON_START_LIMIT.saturating_sub(self.at(now))
    }
}

/// Reads how much memory a process uses, in bytes (`None` if it can't be read, e.g. the process has
/// exited, or on a platform where it isn't measured yet). Memory the OS compressed or swapped out
/// counts: it's still the process's, and a guest could hide from the limit behind it.
struct MemorySampler {
    pid: u32,
}

impl MemorySampler {
    fn new(pid: u32) -> Self {
        Self { pid }
    }

    /// Resident memory plus what is swapped out.
    #[cfg(target_os = "linux")]
    fn used(&self) -> Option<u64> {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.pid)).ok()?;
        let kib = |field: &str| -> Option<u64> {
            let line = status.lines().find(|l| l.starts_with(field))?;
            line.split_whitespace().nth(1)?.parse().ok()
        };
        // No `VmSwap` line on kernels without swap support.
        let kib = kib("VmRSS:")?.saturating_add(kib("VmSwap:").unwrap_or(0));
        Some(kib.saturating_mul(1024))
    }

    /// The physical footprint (what Activity Monitor shows). Resident memory leaves out compressed
    /// pages, and macOS compresses early.
    #[cfg(target_os = "macos")]
    fn used(&self) -> Option<u64> {
        use libproc::pid_rusage::{RUsageInfoV2, pidrusage};
        let pid = i32::try_from(self.pid).ok()?;
        pidrusage::<RUsageInfoV2>(pid)
            .ok()
            .map(|usage| usage.ri_phys_footprint)
    }

    /// Not measured here yet (Windows: a job object's memory limit, phase 4). The worker's heap
    /// cap still applies.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn used(&self) -> Option<u64> {
        let _ = self.pid;
        None
    }
}

impl Drop for Worker {
    /// Ask the worker to exit, give it a moment to do so cleanly, then kill it. A worker stuck in
    /// guest code never reads `Shutdown`, so the kill is what actually guarantees it's gone.
    fn drop(&mut self) {
        let _ = write_frame(&mut self.tx, &HostMsg::Shutdown {}, &[]);
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untimed_time_is_capped_for_the_whole_request() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut clock = UntimedClock::default();
        assert_eq!(clock.at(at(5)), Duration::ZERO);
        assert!(!clock.running(at(5)));
        clock.set(true, at(10));
        clock.set(true, at(20)); // Already on: the stretch still started at 10.
        assert_eq!(clock.at(at(30)), Duration::from_secs(20));
        assert!(clock.running(at(30)));
        assert_eq!(
            clock.left(at(30)),
            PYTHON_START_LIMIT - Duration::from_secs(20)
        );
        clock.set(false, at(40));
        clock.set(false, at(50));
        assert_eq!(clock.at(at(1000)), Duration::from_secs(30));
        // Stretch after stretch adds up to the cap and no further.
        let limit = PYTHON_START_LIMIT.as_secs();
        clock.set(true, at(1000));
        assert_eq!(clock.at(at(1000 + limit)), PYTHON_START_LIMIT);
        assert!(!clock.running(at(1000 + limit)));
        clock.set(false, at(1000 + limit));
        clock.set(true, at(5000));
        assert_eq!(clock.at(at(6000)), PYTHON_START_LIMIT);
    }
}
