//! `trapezium-worker`: runs one engine in a process that owns no resources.
//!
//! Spawned by the core with the IPC channel on stdin/stdout. It starts the engine (V8 creates its
//! threads here), applies the OS lockdown, reports `Ready` and only then accepts guest code. Every
//! asset it needs is requested from the host over the channel. See ADR 0003.

use std::cell::{Cell, RefCell};
use std::io::{BufReader, BufWriter, Stdin, Stdout};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;

use trapezium_engine::{
    AssetSource, Engine, EngineError, HostCalls, Output, ProcessOutput, ProcessRequest, Processes,
};
use trapezium_ipc::{
    Call, CallError, ErrorCode, Frame, HostMsg, IpcError, LockdownReport, PROTOCOL_VERSION, Reply,
    ShellRequest, WorkerMsg, read_frame, write_frame,
};
use trapezium_shell::ShellThread;

mod inherited;
mod shell;

#[derive(Debug, thiserror::Error)]
enum WorkerError {
    #[error(transparent)]
    Ipc(#[from] IpcError),
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error("failed to start the shell thread: {0}")]
    Shell(std::io::Error),
}

struct Channel {
    rx: BufReader<Stdin>,
    tx: BufWriter<Stdout>,
}

impl Channel {
    fn recv(&mut self) -> Result<Frame<HostMsg>, IpcError> {
        read_frame(&mut self.rx)
    }

    fn send(&mut self, msg: &WorkerMsg, body: &[u8]) -> Result<(), IpcError> {
        write_frame(&mut self.tx, msg, body)
    }
}

type SharedChannel = Rc<RefCell<Channel>>;

/// Assets and host calls served by the host: each one is a request/response on the channel.
#[derive(Clone)]
struct IpcHost {
    channel: SharedChannel,
    next_id: Rc<Cell<u64>>,
}

impl IpcHost {
    /// Tell the host something that needs no answer. A broken channel shows up at the next recv.
    fn notify(&self, msg: &WorkerMsg) {
        let _ = self.channel.borrow_mut().send(msg, &[]);
    }

    fn next_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }
}

impl HostCalls for IpcHost {
    fn call(&self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError> {
        let id = self.next_id();
        let mut ch = self.channel.borrow_mut();
        let broken = |e: &dyn std::fmt::Display| {
            CallError::new(ErrorCode::Invalid, format!("host channel: {e}"))
        };
        ch.send(&WorkerMsg::Call { id, call }, body)
            .map_err(|e| broken(&e))?;
        match ch.recv() {
            Ok(Frame {
                msg: HostMsg::Reply { id: got, result },
                body,
            }) if got == id => result.map(|reply| (reply, body)),
            Ok(frame) => Err(broken(&format!("unexpected {:?}", frame.msg))),
            Err(e) => Err(broken(&e)),
        }
    }
}

/// Processes guest code starts are host calls: the host runs each in a new worker (ADR 0023).
impl Processes for IpcHost {
    fn run(&self, request: ProcessRequest, stdin: &[u8]) -> Result<ProcessOutput, String> {
        let call = Call::Spawn {
            script: request.script,
            cwd: request.cwd,
            env: request.env,
            timeout_ms: request.timeout_ms.filter(|ms| *ms > 0),
        };
        match self.call(call, stdin) {
            Ok((
                Reply::Spawned {
                    exit_code,
                    stdout_bytes,
                    timed_out,
                },
                mut body,
            )) => {
                let split = usize::try_from(stdout_bytes)
                    .unwrap_or(usize::MAX)
                    .min(body.len());
                let stderr = body.split_off(split);
                Ok(ProcessOutput {
                    stdout: body,
                    stderr,
                    exit_code,
                    timed_out,
                })
            }
            Ok((other, _)) => Err(format!("unexpected reply {other:?}")),
            Err(e) => Err(e.message),
        }
    }
}

impl AssetSource for IpcHost {
    fn read(&self, path: &str) -> Option<Arc<[u8]>> {
        let id = self.next_id();
        let mut ch = self.channel.borrow_mut();
        ch.send(
            &WorkerMsg::AssetRequest {
                id,
                path: path.to_owned(),
            },
            &[],
        )
        .ok()?;
        match ch.recv() {
            Ok(Frame {
                msg:
                    HostMsg::Asset {
                        id: got,
                        found: true,
                    },
                body,
            }) if got == id => Some(body.into()),
            Ok(Frame {
                msg:
                    HostMsg::Asset {
                        id: got,
                        found: false,
                    },
                ..
            }) if got == id => None,
            // Anything else breaks the protocol: fail this read. The next recv in the main loop
            // will see the broken channel and exit.
            _ => None,
        }
    }
}

#[cfg(target_os = "linux")]
fn lockdown(memory_mb: u64) -> LockdownReport {
    trapezium_lockdown_linux::apply(memory_mb)
}

#[cfg(target_os = "macos")]
fn lockdown(_memory_mb: u64) -> LockdownReport {
    trapezium_lockdown_macos::apply()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn lockdown(_memory_mb: u64) -> LockdownReport {
    // Windows (AppContainer) comes in a later phase. Report honestly; the host refuses to run
    // guest code when `isolation.minimum = "locked"`.
    LockdownReport {
        platform: std::env::consts::OS.into(),
        landlock: "off".into(),
        ..Default::default()
    }
}

fn run(channel: &SharedChannel) -> Result<(), WorkerError> {
    let hello = channel.borrow_mut().recv()?;
    let (memory_mb, output_bytes) = match hello.msg {
        HostMsg::Hello {
            protocol,
            memory_mb,
            output_bytes,
        } if protocol == PROTOCOL_VERSION => (memory_mb, output_bytes),
        other => return Err(IpcError::Unexpected(format!("{other:?}")).into()),
    };

    // Everything that needs the OS (V8 platform threads, the event loop) is created before lockdown.
    let host = IpcHost {
        channel: Rc::clone(channel),
        next_id: Rc::new(Cell::new(0)),
    };
    // The JS heap can't outgrow the sandbox's memory limit (the host enforces the limit on the
    // whole process, WebAssembly memory included).
    let heap_limit = (memory_mb > 0)
        .then(|| usize::try_from(memory_mb.saturating_mul(1 << 20)).unwrap_or(usize::MAX));
    let mut engine = Engine::with_heap_limit(host.clone(), host.clone(), heap_limit)?;
    engine.set_output_limit(usize::try_from(output_bytes).unwrap_or(usize::MAX));
    // Load and cache the time zone now: libc and V8 read zoneinfo files lazily, which the
    // locked-down worker can't open.
    engine.eval("trapezium:warmup", "new Date(0).toString()".to_owned())?;
    // The shell's thread: none can be created once the worker is locked down.
    let shell = ShellThread::spawn().map_err(WorkerError::Shell)?;
    // Guest code's processes run in new workers the host starts.
    engine.set_processes(Rc::new(host.clone()));
    let report = lockdown(memory_mb);
    channel.borrow_mut().send(
        &WorkerMsg::Ready {
            protocol: PROTOCOL_VERSION,
            lockdown: report,
        },
        &[],
    )?;

    loop {
        let frame = match channel.borrow_mut().recv() {
            Ok(frame) => frame,
            Err(IpcError::Closed) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        match frame.msg {
            HostMsg::Eval { id, name } => {
                let result = match String::from_utf8(frame.body) {
                    Ok(code) => engine.eval(name, code).map_err(|e| e.to_string()),
                    Err(_) => Err("code is not UTF-8".to_owned()),
                };
                let done = eval_done(id, result, engine.take_output());
                if !finish(channel, &engine, &done)? {
                    return Ok(());
                }
            }
            HostMsg::RunModule { id, path } => {
                let result = engine
                    .run_module(&path)
                    .map(|()| serde_json::Value::Null)
                    .map_err(|e| e.to_string());
                let done = eval_done(id, result, engine.take_output());
                if !finish(channel, &engine, &done)? {
                    return Ok(());
                }
            }
            HostMsg::RunCode { id, path, env } => {
                let result = match String::from_utf8(frame.body) {
                    Ok(code) => run_code(&mut engine, &path, code, &env),
                    Err(_) => Err("code is not UTF-8".to_owned()),
                };
                let done = eval_done(id, result, engine.take_output());
                if !finish(channel, &engine, &done)? {
                    return Ok(());
                }
            }
            HostMsg::Shell { id, stdin_bytes } => {
                let split = usize::try_from(stdin_bytes)
                    .ok()
                    .and_then(|n| frame.body.len().checked_sub(n))
                    .unwrap_or(0);
                let (json, stdin) = frame.body.split_at(split);
                let done = match serde_json::from_slice::<ShellRequest>(json) {
                    Ok(request) => {
                        shell::run(&shell, &request, stdin, &host, &mut engine, heap_limit, id)
                    }
                    Err(e) => eval_done(
                        id,
                        Err(format!("malformed shell request: {e}")),
                        Output::default(),
                    ),
                };
                if !finish(channel, &engine, &done)? {
                    return Ok(());
                }
            }
            HostMsg::Shutdown {} => return Ok(()),
            other => return Err(IpcError::Unexpected(format!("{other:?}")).into()),
        }
    }
}

/// Answer a request with `done`, unless guest code reached the heap limit: then the answer is
/// [`WorkerMsg::OutOfMemory`] and the worker ends (its heap is at the limit), so the host starts a
/// new one. Returns whether to keep serving.
fn finish(
    channel: &SharedChannel,
    engine: &Engine,
    (done, body): &(WorkerMsg, Vec<u8>),
) -> Result<bool, WorkerError> {
    if engine.out_of_memory() {
        channel.borrow_mut().send(&WorkerMsg::OutOfMemory {}, &[])?;
        return Ok(false);
    }
    channel.borrow_mut().send(done, body)?;
    Ok(true)
}

/// Run code from [`HostMsg::RunCode`] as a `node` command would: `process` starts with the guest
/// environment and the code's directory, and the result is the exit code (`process.exit`'s, else
/// `process.exitCode`), or the error of a run that threw without exiting.
fn run_code(
    engine: &mut Engine,
    path: &str,
    code: String,
    env: &std::collections::BTreeMap<String, String>,
) -> Result<serde_json::Value, String> {
    let internal = shell::INTERNAL;
    let dir = std::path::Path::new(path)
        .parent()
        .and_then(std::path::Path::to_str)
        .unwrap_or("/");
    let setup = serde_json::json!({
        "argv": ["/usr/local/bin/node", path],
        "env": env,
        "cwd": dir,
    });
    engine
        .eval(
            "[run-start].js",
            format!("{internal}.startProcess({{ ...{setup}, stdin: new Uint8Array() }})"),
        )
        .map_err(|e| e.to_string())?;
    let ran = engine.run_code(path, code);
    let exited = engine
        .eval("[run-exit].js", format!("{internal}.hasExited()"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    match ran {
        Err(e) if !exited => Err(e.to_string()),
        _ => engine
            .eval("[run-exit].js", format!("{internal}.exitCode(false)"))
            .map_err(|e| e.to_string()),
    }
}

/// A request's answer: the result in the header, the output (already within the limit) in the
/// body.
pub(crate) fn eval_done(
    id: u64,
    result: Result<serde_json::Value, String>,
    out: Output,
) -> (WorkerMsg, Vec<u8>) {
    let msg = WorkerMsg::EvalDone {
        id,
        result,
        stdout_bytes: out.stdout.len() as u64,
        stdout_dropped: out.stdout_dropped,
        stderr_dropped: out.stderr_dropped,
    };
    let mut body = out.stdout.into_bytes();
    body.extend_from_slice(out.stderr.as_bytes());
    (msg, body)
}

fn main() -> ExitCode {
    inherited::close_inherited();
    let channel = Rc::new(RefCell::new(Channel {
        rx: BufReader::new(std::io::stdin()),
        tx: BufWriter::new(std::io::stdout()),
    }));
    match run(&channel) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = channel.borrow_mut().send(
                &WorkerMsg::Fatal {
                    message: e.to_string(),
                },
                &[],
            );
            ExitCode::FAILURE
        }
    }
}
