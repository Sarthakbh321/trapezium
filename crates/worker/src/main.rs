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

use trapezium_engine::{AssetSource, Engine, EngineError};
use trapezium_ipc::{
    Frame, HostMsg, IpcError, LockdownReport, PROTOCOL_VERSION, WorkerMsg, read_frame, write_frame,
};

#[derive(Debug, thiserror::Error)]
enum WorkerError {
    #[error(transparent)]
    Ipc(#[from] IpcError),
    #[error(transparent)]
    Engine(#[from] EngineError),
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

/// Assets served by the host: each read is a request/response on the channel.
struct IpcAssets {
    channel: SharedChannel,
    next_id: Cell<u64>,
}

impl AssetSource for IpcAssets {
    fn read(&self, path: &str) -> Option<Arc<[u8]>> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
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
fn lockdown() -> LockdownReport {
    trapezium_lockdown_linux::apply()
}

#[cfg(not(target_os = "linux"))]
fn lockdown() -> LockdownReport {
    // macOS (Seatbelt) and Windows (AppContainer) come in later phases. Report honestly; the host
    // refuses to run guest code when `isolation.minimum = "locked"`.
    LockdownReport {
        platform: std::env::consts::OS.into(),
        landlock: "off".into(),
        ..Default::default()
    }
}

fn run(channel: &SharedChannel) -> Result<(), WorkerError> {
    let hello = channel.borrow_mut().recv()?;
    match hello.msg {
        HostMsg::Hello { protocol } if protocol == PROTOCOL_VERSION => {}
        other => return Err(IpcError::Unexpected(format!("{other:?}")).into()),
    }

    // Everything that needs the OS (V8 platform threads, the event loop) is created before lockdown.
    let mut engine = Engine::new(IpcAssets {
        channel: Rc::clone(channel),
        next_id: Cell::new(0),
    })?;
    // Load and cache the time zone now: libc and V8 read zoneinfo files lazily, which the
    // locked-down worker can't open.
    engine.eval("trapezium:warmup", "new Date(0).toString()".to_owned())?;
    let report = lockdown();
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
                let out = engine.take_output();
                let done = WorkerMsg::EvalDone {
                    id,
                    result,
                    stdout: out.stdout,
                    stderr: out.stderr,
                };
                channel.borrow_mut().send(&done, &[])?;
            }
            HostMsg::Shutdown {} => return Ok(()),
            other => return Err(IpcError::Unexpected(format!("{other:?}")).into()),
        }
    }
}

fn main() -> ExitCode {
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
