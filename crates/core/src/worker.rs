//! Host side of a worker process: spawn, handshake, run guest code, serve assets.
//!
//! The worker is a child process with an empty environment (except `TZ=UTC`), `/` as its working directory and the IPC
//! channel on stdin/stdout. Guest code is sent only after the worker reports `Ready` with a lockdown
//! that satisfies the configured minimum. See ADR 0003.

use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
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

/// How long a worker gets to exit after `Shutdown` before it's killed.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(100);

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
    /// The worker reported a fatal error and exited.
    #[error("worker failed: {0}")]
    Fatal(String),
    /// The worker couldn't apply the lockdown that `require_lockdown` demands.
    #[error("worker isn't locked down on this host ({0:?}); refusing to run guest code")]
    NotLocked(LockdownReport),
    /// A request ran past its time limit and the worker was killed.
    #[error("timed out after {0:?}; the worker was stopped")]
    Timeout(Duration),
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

/// Answers a shell script's [`Call::Install`] with [`Reply::Installed`], given the VFS and the
/// assets (where Pyodide's packages go).
pub type Installer<'a> = dyn FnMut(&mut Vfs, &mut Assets, &InstallRequest<'_>) -> Reply + 'a;

/// The result of running guest code.
#[derive(Clone, Debug, PartialEq)]
pub struct EvalOutcome {
    /// The settled value as JSON, or the guest's error message.
    pub result: Result<serde_json::Value, String>,
    pub stdout: String,
    pub stderr: String,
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
        let mut child = command.spawn().map_err(|source| WorkerError::Spawn {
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
        };
        write_frame(
            &mut worker.tx,
            &HostMsg::Hello {
                protocol: PROTOCOL_VERSION,
            },
            &[],
        )?;
        match worker.recv()?.msg {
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
        let id = self.next_id();
        let msg = HostMsg::Eval {
            id,
            name: name.to_owned(),
        };
        self.run(id, &msg, code.as_bytes())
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

    /// Run `code` (JavaScript, ESM, already type-stripped) as a module named `path`: imports resolve
    /// from its directory, but nothing is read from the VFS for `path` itself. Use a new `path` for
    /// every call. [`EvalOutcome::result`] is `null` on success.
    ///
    /// # Errors
    ///
    /// Channel and protocol errors. Guest errors are in [`EvalOutcome::result`].
    pub fn run_code(&mut self, path: &str, code: &str) -> Result<EvalOutcome, WorkerError> {
        let id = self.next_id();
        let msg = HostMsg::RunCode {
            id,
            path: path.to_owned(),
        };
        self.run(id, &msg, code.as_bytes())
    }

    /// Run a script in the worker's shell session. [`EvalOutcome::result`] is a
    /// [`trapezium_ipc::ShellResult`]; the output is the script's.
    ///
    /// # Errors
    ///
    /// Channel and protocol errors.
    ///
    /// The script's installs ([`Call::Install`]) are answered by `install`.
    pub fn shell(
        &mut self,
        request: &ShellRequest,
        install: &mut Installer<'_>,
    ) -> Result<EvalOutcome, WorkerError> {
        let id = self.next_id();
        let body = serde_json::to_vec(request).map_err(IpcError::Header)?;
        self.run_with(id, &HostMsg::Shell { id }, &body, Some(install))
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Send a request and serve the worker's asset and host-call requests until it's done, killing
    /// the worker if that takes longer than the time limit.
    fn run(&mut self, id: u64, msg: &HostMsg, body: &[u8]) -> Result<EvalOutcome, WorkerError> {
        self.run_with(id, msg, body, None)
    }

    fn run_with(
        &mut self,
        id: u64,
        msg: &HostMsg,
        body: &[u8],
        install: Option<&mut Installer<'_>>,
    ) -> Result<EvalOutcome, WorkerError> {
        let watchdog = self
            .timeout
            .map(|limit| Watchdog::start(Arc::clone(&self.child), limit));
        let result = self.serve(id, msg, body, install);
        match watchdog {
            Some(watchdog) => {
                let limit = watchdog.limit;
                if watchdog.stop() {
                    Err(WorkerError::Timeout(limit))
                } else {
                    result
                }
            }
            None => result,
        }
    }

    fn serve(
        &mut self,
        id: u64,
        msg: &HostMsg,
        body: &[u8],
        mut install: Option<&mut Installer<'_>>,
    ) -> Result<EvalOutcome, WorkerError> {
        write_frame(&mut self.tx, msg, body)?;
        loop {
            let frame = self.recv()?;
            match frame.msg {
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
                } if install.is_some() => {
                    self.vfs.set_now(epoch_ms(self.clock.wall()));
                    let request = InstallRequest {
                        npm: &npm,
                        pypi: &pypi,
                        cwd: &cwd,
                        upgrade,
                    };
                    let reply = match install.as_mut() {
                        Some(f) => f(&mut self.vfs, &mut self.assets, &request),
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
                    stdout,
                    stderr,
                } if done == id => {
                    return Ok(EvalOutcome {
                        result,
                        stdout,
                        stderr,
                    });
                }
                other => return Err(IpcError::Unexpected(format!("{other:?}")).into()),
            }
        }
    }

    fn recv(&mut self) -> Result<Frame<WorkerMsg>, WorkerError> {
        match read_frame(&mut self.rx)? {
            Frame {
                msg: WorkerMsg::Fatal { message },
                ..
            } => Err(WorkerError::Fatal(message)),
            frame => Ok(frame),
        }
    }
}

/// A wall-clock time in ms since the Unix epoch (0 before it), for VFS modification times.
fn epoch_ms(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Kills a worker whose request runs past its limit. Runs on its own thread for one request.
struct Watchdog {
    limit: Duration,
    done: mpsc::Sender<()>,
    fired: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    fn start(child: Arc<Mutex<Child>>, limit: Duration) -> Self {
        let (done, finished) = mpsc::channel::<()>();
        let fired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&fired);
        let thread = std::thread::spawn(move || {
            if let Err(RecvTimeoutError::Timeout) = finished.recv_timeout(limit) {
                flag.store(true, Ordering::SeqCst);
                let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
            }
        });
        Self {
            limit,
            done,
            fired,
            thread: Some(thread),
        }
    }

    /// End the watch. Returns whether the limit was hit (and the worker killed).
    fn stop(mut self) -> bool {
        self.join();
        self.fired.load(Ordering::SeqCst)
    }

    fn join(&mut self) {
        let _ = self.done.send(());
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
