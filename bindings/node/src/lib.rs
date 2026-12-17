//! Node.js binding. Deliberately thin: every function forwards JSON to `trapezium_core::envelope`
//! so Node and Python behave identically. The TypeScript API lives in `src/index.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use napi::bindgen_prelude::{AsyncTask, Buffer, Unknown};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::{Env, Status, Task};
use napi_derive::napi;
use trapezium_core::envelope::{self, Handle, NetworkHandler};

/// The library version.
#[napi]
#[must_use]
pub fn version() -> &'static str {
    trapezium_core::VERSION
}

/// Resolve sandbox options (JSON) into the effective config, as a `{ok}` / `{error}` JSON envelope.
#[napi]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // napi passes owned strings across the boundary.
pub fn resolve_config(options_json: String) -> String {
    envelope::resolve_config(&options_json)
}

/// Run the `trapezium` command line (`args` without the program name) and return its exit code.
/// `trapezium mcp` serves MCP on stdin and stdout until the client disconnects; it blocks the
/// thread, which is what the `trapezium` bin wants.
#[napi]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // napi passes owned values across the boundary.
pub fn cli_main(args: Vec<String>, package_dir: Option<String>) -> i32 {
    trapezium_mcp::cli::main(args, package_dir.as_deref().map(std::path::Path::new))
}

/// The result of [`NativeSandbox::call`]: the JSON envelope, and file bytes for `fs.read`.
#[napi(object)]
pub struct CallResult {
    pub json: String,
    pub data: Buffer,
}

/// A guest request for the network handler. JavaScript answers it with
/// [`NativeSandbox::respond`] and the same `id`.
#[napi(object)]
pub struct HandlerCall {
    pub id: u32,
    /// `{"method", "url", "headers": [[name, value], ...]}`
    pub request: String,
    pub body: Buffer,
}

type Reply = Result<(String, Vec<u8>), String>;

/// Requests waiting for JavaScript's answer, by id.
#[derive(Default)]
struct Pending {
    next: AtomicU32,
    waiting: Mutex<HashMap<u32, SyncSender<Reply>>>,
}

/// Weak: a sandbox with a handler doesn't keep Node running (a pending run does).
type HandlerFn =
    ThreadsafeFunction<HandlerCall, Unknown<'static>, HandlerCall, Status, false, true>;

/// Hand each request to JavaScript on its thread and wait for `respond`, at most for what's left
/// of the run's time limit.
fn js_handler(handler: HandlerFn, pending: Arc<Pending>) -> NetworkHandler {
    Arc::new(move |head: &str, body: &[u8], timeout: Option<Duration>| {
        let id = pending.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::sync_channel(1);
        pending
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        let call = HandlerCall {
            id,
            request: head.to_owned(),
            body: body.to_vec().into(),
        };
        let status = handler.call(call, ThreadsafeFunctionCallMode::Blocking);
        let reply = if status == Status::Ok {
            match timeout {
                Some(t) => rx
                    .recv_timeout(t)
                    .map_err(|_| "the network handler timed out".to_owned()),
                None => rx
                    .recv()
                    .map_err(|_| "the network handler went away".to_owned()),
            }
        } else {
            Err(format!("the network handler couldn't be called ({status})"))
        };
        pending
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        reply?
    })
}

/// A sandbox slot. Every method runs on the libuv thread pool and resolves to a JSON envelope.
#[napi]
pub struct NativeSandbox {
    handle: Arc<Handle>,
    pending: Arc<Pending>,
}

#[napi]
impl NativeSandbox {
    #[napi(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            handle: Arc::default(),
            pending: Arc::default(),
        }
    }

    /// Create the sandbox from options (JSON). `packageDir` is where `runtime/` is installed.
    /// `handler` gets each guest request the policy permits, in place of the network, and answers
    /// it with [`NativeSandbox::respond`].
    #[napi(ts_return_type = "Promise<string>")]
    #[must_use]
    pub fn open(
        &self,
        options_json: String,
        package_dir: Option<String>,
        #[napi(ts_arg_type = "((call: HandlerCall) => void) | undefined | null")] handler: Option<
            HandlerFn,
        >,
    ) -> AsyncTask<Open> {
        AsyncTask::new(Open {
            handle: Arc::clone(&self.handle),
            options_json,
            package_dir,
            handler: handler.map(|h| js_handler(h, Arc::clone(&self.pending))),
        })
    }

    /// Answer a [`HandlerCall`]: the response (`{"status", "status_text"?, "headers"?}`) and its
    /// body, or the error message the guest sees. An unknown or late `id` is ignored.
    #[napi]
    #[allow(clippy::needless_pass_by_value)] // napi passes owned values across the boundary.
    pub fn respond(
        &self,
        id: u32,
        response_json: Option<String>,
        body: Option<Buffer>,
        error: Option<String>,
    ) {
        let reply = match (response_json, error) {
            (Some(json), None) => Ok((json, body.map(|b| b.to_vec()).unwrap_or_default())),
            (_, Some(message)) => Err(message),
            (None, None) => Err("the network handler gave no response".to_owned()),
        };
        let sender = self
            .pending
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        if let Some(sender) = sender {
            let _ = sender.try_send(reply);
        }
    }

    /// The agent tools for this sandbox, as a JSON envelope. `hostJson` is the host access
    /// (`{"allow_read": [...], "output": ...}`).
    #[napi(ts_return_type = "Promise<string>")]
    #[must_use]
    pub fn tool_specs(&self, host_json: String) -> AsyncTask<Tool> {
        AsyncTask::new(Tool {
            handle: Arc::clone(&self.handle),
            call: None,
            host_json,
        })
    }

    /// Call an agent tool with JSON arguments. Resolves to the JSON envelope of its output.
    #[napi(ts_return_type = "Promise<string>")]
    #[must_use]
    pub fn call_tool(&self, name: String, args_json: String, host_json: String) -> AsyncTask<Tool> {
        AsyncTask::new(Tool {
            handle: Arc::clone(&self.handle),
            call: Some((name, args_json)),
            host_json,
        })
    }

    /// Run one operation (`run`, `install`, `fs.*`, `info`, `close`) with JSON arguments.
    #[napi(ts_return_type = "Promise<CallResult>")]
    #[must_use]
    pub fn call(&self, op: String, args_json: String, data: Option<Buffer>) -> AsyncTask<Call> {
        AsyncTask::new(Call {
            handle: Arc::clone(&self.handle),
            op,
            args_json,
            data: data.map(|d| d.to_vec()).unwrap_or_default(),
        })
    }
}

impl Default for NativeSandbox {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Open {
    handle: Arc<Handle>,
    options_json: String,
    package_dir: Option<String>,
    handler: Option<NetworkHandler>,
}

impl Task for Open {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<String> {
        Ok(self.handle.open_with(
            &self.options_json,
            self.package_dir.as_deref(),
            self.handler.take(),
        ))
    }

    fn resolve(&mut self, _env: Env, output: String) -> napi::Result<String> {
        Ok(output)
    }
}

pub struct Call {
    handle: Arc<Handle>,
    op: String,
    args_json: String,
    data: Vec<u8>,
}

impl Task for Call {
    type Output = envelope::CallOutput;
    type JsValue = CallResult;

    fn compute(&mut self) -> napi::Result<envelope::CallOutput> {
        Ok(self
            .handle
            .call(&self.op, &self.args_json, std::mem::take(&mut self.data)))
    }

    fn resolve(&mut self, _env: Env, output: envelope::CallOutput) -> napi::Result<CallResult> {
        Ok(CallResult {
            json: output.json,
            data: output.data.into(),
        })
    }
}

/// [`NativeSandbox::tool_specs`] (no `call`) or [`NativeSandbox::call_tool`].
pub struct Tool {
    handle: Arc<Handle>,
    call: Option<(String, String)>,
    host_json: String,
}

impl Task for Tool {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<String> {
        Ok(match &self.call {
            None => trapezium_tools::envelope::specs(&self.handle, &self.host_json),
            Some((name, args)) => {
                trapezium_tools::envelope::call(&self.handle, name, args, &self.host_json)
            }
        })
    }

    fn resolve(&mut self, _env: Env, output: String) -> napi::Result<String> {
        Ok(output)
    }
}
