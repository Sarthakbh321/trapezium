//! Node.js binding. Deliberately thin: every function forwards JSON to `trapezium_core::envelope`
//! so Node and Python behave identically. The TypeScript API lives in `src/index.ts`.

use std::sync::Arc;

use napi::bindgen_prelude::{AsyncTask, Buffer};
use napi::{Env, Task};
use napi_derive::napi;
use trapezium_core::envelope::{self, Handle};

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

/// The result of [`NativeSandbox::call`]: the JSON envelope, and file bytes for `fs.read`.
#[napi(object)]
pub struct CallResult {
    pub json: String,
    pub data: Buffer,
}

/// A sandbox slot. Every method runs on the libuv thread pool and resolves to a JSON envelope.
#[napi]
pub struct NativeSandbox {
    handle: Arc<Handle>,
}

#[napi]
impl NativeSandbox {
    #[napi(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            handle: Arc::default(),
        }
    }

    /// Create the sandbox from options (JSON). `packageDir` is where `runtime/` is installed.
    #[napi(ts_return_type = "Promise<string>")]
    #[must_use]
    pub fn open(&self, options_json: String, package_dir: Option<String>) -> AsyncTask<Open> {
        AsyncTask::new(Open {
            handle: Arc::clone(&self.handle),
            options_json,
            package_dir,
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
}

impl Task for Open {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<String> {
        Ok(self
            .handle
            .open(&self.options_json, self.package_dir.as_deref()))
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
