//! trapezium's shell: [bashkit](https://github.com/everruns/bashkit)'s bash interpreter and
//! commands, run inside the locked-down worker ([ADR 0013]).
//!
//! bashkit is async and runs on its own thread, a [`ShellThread`] started before the worker locks
//! itself down (no threads can be created after). The worker's main thread owns the engine and the
//! channel to the host, so it serves the shell: every filesystem operation and every command the
//! worker provides (`python`...) is a closure the shell thread sends to the thread that called
//! [`ShellThread::run`], which runs it against the [`Host`] and sends the result back. Filesystem
//! operations become the same host calls guest code makes, so the shell sees exactly the files
//! guests see and the host checks every access.
//!
//! [ADR 0013]: ../../apps/docs-dev/content/docs/decisions/0013-shell-in-the-worker.mdx

#![forbid(unsafe_code)]

mod archive;
mod fs;
mod net;

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bashkit::{
    Bash, Builtin, BuiltinContext, BuiltinRegistry, Error, ExecOptions, ExecResult,
    ExecutionLimits, ExecutionPlan, LimitExceeded, NetworkAllowlist, SessionLimits, SubCommand,
    async_trait,
};
use trapezium_ipc::{Call, CallError, Reply};

/// Stack for the shell thread.
const STACK_BYTES: usize = 16 << 20;
/// bashkit's own time limit, which is off: runs are timed here, less [`Host::untimed`]. (What
/// bashkit itself uses for "no limit".)
const NO_LIMIT: Duration = Duration::from_secs(u64::MAX / 2);

/// What a script can reach.
pub trait Host {
    /// A filesystem request, answered like a guest's.
    ///
    /// # Errors
    ///
    /// The host's [`CallError`].
    fn call(&mut self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError>;

    /// Run one of the [`ShellOptions::commands`] (`python`...), or say what the shell should run
    /// in its place. `None` stops the whole script: the host keeps the reason.
    fn command(&mut self, call: CommandCall) -> Option<Outcome>;

    /// Time spent so far in this run that [`ShellOptions::timeout`] doesn't count: starting an
    /// interpreter a command needs (Python), which a run outside the shell isn't timed for either.
    fn untimed(&self) -> Duration {
        Duration::ZERO
    }
}

/// What a host command did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It ran: its output.
    Done(CommandOutput),
    /// The shell runs this command in its place, as a script would (`PATH` lookup, `#!` lines,
    /// functions), with the command's stdin. `npx tsc` hands over to `node_modules/.bin/tsc` this
    /// way, and `npm test` to `bash -c "<the test script>"`.
    Run {
        /// The command name, then its arguments.
        argv: Vec<String>,
        /// Variables set for that command only (`PATH`...).
        env: Vec<(String, String)>,
        /// The directory it runs in, if not the script's (`npm run` runs in the package's).
        cwd: Option<String>,
    },
}

impl From<CommandOutput> for Outcome {
    fn from(output: CommandOutput) -> Self {
        Self::Done(output)
    }
}

/// A host command as the script called it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandCall {
    /// The command name, then its arguments.
    pub argv: Vec<String>,
    pub stdin: Vec<u8>,
    /// The script's working directory.
    pub cwd: String,
    /// The exported variables.
    pub env: HashMap<String, String>,
}

/// What a host command printed and returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

/// How the shell session starts. Used by the first [`ShellThread::run`]; the session (working
/// directory, variables, functions) then carries over between runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellOptions {
    pub cwd: String,
    /// The initial (exported) environment.
    pub env: Vec<(String, String)>,
    /// Commands the host runs ([`Host::command`]) in place of bashkit's own.
    pub commands: Vec<String>,
    /// How long one run may take.
    pub timeout: Duration,
    /// Cap on each of stdout and stderr.
    pub output_bytes: usize,
    /// `date` sees this time (seconds since the Unix epoch) instead of the clock.
    pub fixed_epoch: Option<i64>,
}

/// The result of a script.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
    /// Output past [`ShellOptions::output_bytes`] was dropped (how much isn't known).
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

/// Why a run stopped without a result.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ShellError {
    /// The script passed [`ShellOptions::timeout`].
    #[error("the script took longer than {0:?}")]
    Timeout(Duration),
    /// [`Host::command`] returned `None`; the host knows why.
    #[error("the host stopped the script")]
    Stopped,
    /// The interpreter failed (a bug in it, not in the script).
    #[error("the shell failed: {0}")]
    Internal(String),
}

/// Work for the serving thread, sent from the shell thread.
type Job = Box<dyn FnOnce(&mut dyn Host) + Send>;

/// The shell thread's way back to the serving thread. Set only while a run is in progress.
#[derive(Clone, Default)]
struct Link {
    sender: Arc<Mutex<Option<Sender<Job>>>>,
}

impl Link {
    /// Run `f` against the host on the serving thread and wait for its result. `None` outside a
    /// run, or if the serving side is gone.
    fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut dyn Host) -> T + Send + 'static,
    ) -> Option<T> {
        let sender = self.sender.lock().ok()?.clone()?;
        let (tx, rx) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |host| {
            let _ = tx.send(f(host));
        });
        sender.send(job).ok()?;
        rx.recv().ok()
    }

    fn set(&self, sender: Option<Sender<Job>>) {
        if let Ok(mut slot) = self.sender.lock() {
            *slot = sender;
        }
    }
}

struct Request {
    script: String,
    /// What the script's commands read from stdin when nothing else feeds them.
    stdin: Vec<u8>,
    options: ShellOptions,
    jobs: Sender<Job>,
    done: SyncSender<Result<Output, ShellError>>,
}

/// The thread a shell session runs on. Start it before the process locks itself down.
#[derive(Debug)]
pub struct ShellThread {
    requests: Option<Sender<Request>>,
    thread: Option<JoinHandle<()>>,
}

impl ShellThread {
    /// Start the thread (and its async runtime). The session itself starts on the first run.
    ///
    /// Returns once the thread is running: a thread's start-up makes syscalls (naming it, its
    /// signal stack) that a locked-down process doesn't allow, so the lockdown must come after.
    ///
    /// # Errors
    ///
    /// If the thread or the runtime can't be created.
    pub fn spawn() -> std::io::Result<Self> {
        // bashkit parses nested scripts (`bash -c`, `eval`, `source`) on tokio's blocking pool.
        // A locked-down process can't start that pool's thread, so start its one thread now and
        // keep it for good.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .thread_keep_alive(std::time::Duration::MAX)
            .build()?;
        runtime
            .block_on(runtime.spawn_blocking(|| ()))
            .map_err(|_| std::io::Error::other("the shell's blocking thread didn't start"))?;
        let (requests, incoming) = mpsc::channel::<Request>();
        let (started, running) = mpsc::sync_channel::<()>(1);
        let thread = std::thread::Builder::new()
            .name("trapezium-shell".into())
            .stack_size(STACK_BYTES)
            .spawn(move || {
                let _ = started.send(());
                serve_requests(&runtime, &incoming);
            })?;
        running
            .recv()
            .map_err(|_| std::io::Error::other("the shell thread didn't start"))?;
        Ok(Self {
            requests: Some(requests),
            thread: Some(thread),
        })
    }

    /// Run `script` on the shell thread, serving its requests against `host` on this thread until
    /// it's done. A syntax error, a failing command or a shell limit (loop iterations, output
    /// size...) is a nonzero exit code with the message on stderr, as in bash.
    ///
    /// # Errors
    ///
    /// [`ShellError::Timeout`], [`ShellError::Stopped`] or [`ShellError::Internal`].
    pub fn run(
        &self,
        script: &str,
        stdin: &[u8],
        options: &ShellOptions,
        host: &mut dyn Host,
    ) -> Result<Output, ShellError> {
        let gone = || ShellError::Internal("the shell thread is gone".into());
        let (jobs, incoming_jobs) = mpsc::channel::<Job>();
        let (done, result) = mpsc::sync_channel(1);
        self.requests
            .as_ref()
            .ok_or_else(gone)?
            .send(Request {
                script: script.to_owned(),
                stdin: stdin.to_vec(),
                options: options.clone(),
                jobs,
                done,
            })
            .map_err(|_| gone())?;
        // Ends when the shell thread hangs up at the end of the run.
        for job in incoming_jobs {
            job(host);
        }
        result.recv().map_err(|_| gone())?
    }
}

impl Drop for ShellThread {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A session on the shell thread.
struct Session {
    bash: Bash,
    options: ShellOptions,
    link: Link,
    /// Set when a host command stopped the script.
    stopped: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    /// [`Host::untimed`] as of the last host command of this run.
    untimed: Arc<Mutex<Duration>>,
}

fn serve_requests(runtime: &tokio::runtime::Runtime, incoming: &Receiver<Request>) {
    let mut session: Option<Session> = None;
    for request in incoming {
        if session
            .as_ref()
            .is_none_or(|s| s.options != request.options)
        {
            session = Some(Session::new(request.options.clone()));
        }
        let Some(s) = session.as_mut() else {
            continue;
        };
        s.stopped.store(false, Ordering::SeqCst);
        s.cancel.store(false, Ordering::SeqCst);
        s.set_untimed(Duration::ZERO);
        s.link.set(Some(request.jobs));
        let untimed = Arc::clone(&s.untimed);
        let limit = s.options.timeout;
        let run = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let options = ExecOptions::new().stdin(request.stdin);
            runtime.block_on(timed(
                limit,
                &untimed,
                s.bash.exec_with_options(&request.script, options),
            ))
        }));
        // Hang up: the serving loop ends once no request can arrive.
        s.link.set(None);
        let result = match run {
            Ok(Some(result)) => s.outcome(result),
            Ok(None) => {
                // The run was dropped where it stood, so the interpreter may be mid-command: the
                // next run starts a new session (a timed-out run costs the interpreter state).
                session = None;
                Err(ShellError::Timeout(limit))
            }
            Err(_) => {
                // The interpreter may be in any state: start the next run with a new session.
                session = None;
                Err(ShellError::Internal("the interpreter panicked".into()))
            }
        };
        let _ = request.done.send(result);
    }
}

/// Run `run` for at most `limit`, not counting the time the host reports as [`Host::untimed`].
/// `None` if it ran out of time (and was dropped). As with bashkit's own timeout, the limit is
/// checked whenever the script waits (`sleep`, a pipe) or a host command returns.
async fn timed<F: Future>(limit: Duration, untimed: &Mutex<Duration>, run: F) -> Option<F::Output> {
    let start = tokio::time::Instant::now();
    let mut run = std::pin::pin!(run);
    let mut remaining = limit;
    loop {
        if let Ok(output) = tokio::time::timeout(remaining, run.as_mut()).await {
            return Some(output);
        }
        let untimed = untimed.lock().map_or(Duration::ZERO, |u| *u);
        remaining = limit
            .saturating_add(untimed)
            .saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return None;
        }
    }
}

impl Session {
    fn new(options: ShellOptions) -> Self {
        let link = Link::default();
        let stopped = Arc::new(AtomicBool::new(false));
        let registry = BuiltinRegistry::new();
        let untimed = Arc::new(Mutex::new(Duration::ZERO));
        let limits = ExecutionLimits::new()
            .timeout(NO_LIMIT)
            .max_stdout_bytes(options.output_bytes)
            .max_stderr_bytes(options.output_bytes);
        let mut builder = Bash::builder()
            .fs(Arc::new(fs::HostFs::new(link.clone())))
            .cwd(&options.cwd)
            .limits(limits)
            // Each run has its own limits; a long session isn't capped as a whole.
            .session_limits(SessionLimits::unlimited())
            .username("user")
            .hostname("sandbox")
            .builtin_registry(registry.clone())
            // curl and wget: requests go to the host, which applies the network policy.
            .network(NetworkAllowlist::allow_all().block_private_ips(false))
            .http_transport(Arc::new(net::HostTransport::new(link.clone())));
        for (key, value) in &options.env {
            builder = builder.env(key, value);
        }
        if let Some(epoch) = options.fixed_epoch {
            builder = builder.fixed_epoch(epoch);
        }
        let bash = builder.build();
        let cancel = bash.cancellation_token();
        // Real zip archives in place of bashkit's own format.
        registry.insert("zip".to_owned(), Arc::new(archive::Zip));
        registry.insert("unzip".to_owned(), Arc::new(archive::Unzip));
        for name in &options.commands {
            registry.insert(
                name.clone(),
                Arc::new(HostCommand {
                    name: name.clone(),
                    link: link.clone(),
                    output: Mutex::default(),
                    stopped: Arc::clone(&stopped),
                    cancel: Arc::clone(&cancel),
                    untimed: Arc::clone(&untimed),
                }),
            );
        }
        Self {
            bash,
            options,
            link,
            stopped,
            cancel,
            untimed,
        }
    }

    fn set_untimed(&self, time: Duration) {
        if let Ok(mut slot) = self.untimed.lock() {
            *slot = time;
        }
    }

    fn outcome(&self, result: bashkit::Result<ExecResult>) -> Result<Output, ShellError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err(ShellError::Stopped);
        }
        match result {
            Ok(r) => Ok(Output {
                stdout: r.stdout.into_bytes(),
                stderr: r.stderr.into_bytes(),
                exit_code: r.exit_code,
                stdout_truncated: r.stdout_truncated,
                stderr_truncated: r.stderr_truncated,
            }),
            Err(Error::ResourceLimit(LimitExceeded::Timeout(_)) | Error::Cancelled) => {
                Err(ShellError::Timeout(self.options.timeout))
            }
            Err(Error::Parse {
                message,
                line,
                column,
            }) => Ok(failed(
                2,
                if line > 0 {
                    format!("sh: line {line}, column {column}: syntax error: {message}\n")
                } else {
                    format!("sh: syntax error: {message}\n")
                },
            )),
            Err(e @ (Error::ResourceLimit(_) | Error::Execution(_) | Error::CommandFailure(_))) => {
                Ok(failed(1, format!("sh: {e}\n")))
            }
            Err(e) => Err(ShellError::Internal(e.to_string())),
        }
    }
}

fn failed(exit_code: i32, stderr: String) -> Output {
    Output {
        stdout: Vec::new(),
        stderr: stderr.into_bytes(),
        exit_code,
        ..Output::default()
    }
}

/// A command the host runs (`python`...).
struct HostCommand {
    name: String,
    link: Link,
    /// The output of the run `execution_plan` just made, for `execute`.
    output: Mutex<Option<CommandOutput>>,
    stopped: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    untimed: Arc<Mutex<Duration>>,
}

impl HostCommand {
    /// Ask the host to run the command; what the shell then does.
    fn outcome(&self, ctx: &BuiltinContext<'_>) -> bashkit::Result<Option<Outcome>> {
        let mut argv = vec![self.name.clone()];
        argv.extend(ctx.args.iter().cloned());
        let call = CommandCall {
            argv,
            stdin: ctx.stdin.map(|s| s.as_bytes().to_vec()).unwrap_or_default(),
            cwd: ctx.cwd.to_string_lossy().into_owned(),
            env: ctx.env.clone(),
        };
        match self
            .link
            .call(move |host| (host.command(call), host.untimed()))
        {
            Some((Some(outcome), untimed)) => {
                if let Ok(mut slot) = self.untimed.lock() {
                    *slot = untimed;
                }
                Ok(Some(outcome))
            }
            _ => {
                self.stopped.store(true, Ordering::SeqCst);
                self.cancel.store(true, Ordering::SeqCst);
                Err(Error::Cancelled)
            }
        }
    }
}

#[async_trait]
impl Builtin for HostCommand {
    // The host runs the command now. Its output is kept for `execute`, which bashkit calls next;
    // a hand-over becomes a plan for bashkit to run instead.
    async fn execution_plan(
        &self,
        ctx: &BuiltinContext<'_>,
    ) -> bashkit::Result<Option<ExecutionPlan>> {
        match self.outcome(ctx)? {
            Some(Outcome::Done(out)) => {
                if let Ok(mut slot) = self.output.lock() {
                    *slot = Some(out);
                }
                Ok(None)
            }
            Some(Outcome::Run { argv, env, cwd }) => {
                let mut argv = argv.into_iter();
                let Some(name) = argv.next() else {
                    return Ok(None);
                };
                Ok(Some(ExecutionPlan::Env {
                    command: SubCommand {
                        name,
                        args: argv.collect(),
                        stdin: ctx.stdin.cloned(),
                        assignments: Vec::new(),
                    },
                    clear: false,
                    unset: Vec::new(),
                    set: env,
                    chdir: cwd,
                }))
            }
            None => Err(Error::Cancelled),
        }
    }

    async fn execute(&self, _ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        let out = self
            .output
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .unwrap_or_else(|| CommandOutput {
                stdout: Vec::new(),
                stderr: format!("{}: nothing to run\n", self.name).into_bytes(),
                exit_code: 1,
            });
        Ok(ExecResult {
            stdout: out.stdout.into(),
            stderr: out.stderr.into(),
            exit_code: out.exit_code,
            ..ExecResult::default()
        })
    }
}
