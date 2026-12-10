//! trapezium engine: a V8 isolate (via `deno_core`) with only our own ops.
//!
//! The engine never touches the host OS on behalf of a guest. Its assets (Pyodide, guest modules) come
//! from an in-memory [`Assets`] store that the host fills, and guest output is captured into
//! [`Output`]. See ADR 0004.

mod assets;
mod loader;
mod ops;

use std::rc::Rc;

use deno_core::{JsRuntime, PollEventLoopOptions, RuntimeOptions, serde_v8, v8};

pub use assets::Assets;
pub use ops::Output;

/// Errors from running guest code.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The guest threw, or a promise it returned rejected.
    #[error("{0}")]
    Js(String),
    /// The result couldn't be converted to JSON.
    #[error("result is not JSON-serialisable: {0}")]
    Result(String),
    /// The host-side async runtime failed to start.
    #[error("failed to start the event loop: {0}")]
    Runtime(#[from] std::io::Error),
}

/// A single V8 isolate with the trapezium bootstrap loaded.
pub struct Engine {
    runtime: JsRuntime,
    tokio: tokio::runtime::Runtime,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

deno_core::extension!(
    trapezium,
    ops = [
        ops::op_trz_asset_read,
        ops::op_trz_asset_read_text,
        ops::op_trz_decode,
        ops::op_trz_random_fill,
        ops::op_trz_write,
    ],
    esm_entry_point = "ext:trapezium/bootstrap.js",
    esm = [dir "js", "bootstrap.js"],
    options = { assets: Assets },
    state = |state, options| {
        state.put(options.assets);
        state.put(Output::default());
    },
);

impl Engine {
    /// Create an isolate whose asset reads and module loads are served from `assets`.
    pub fn new(assets: Assets) -> Result<Self, EngineError> {
        let tokio = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        // V8 posts delayed tasks (e.g. WebAssembly tier-up) through the tokio runtime it was created in.
        let _guard = tokio.enter();
        let runtime = JsRuntime::new(RuntimeOptions {
            module_loader: Some(Rc::new(loader::AssetLoader::new(assets.clone()))),
            extensions: vec![trapezium::init(assets)],
            ..Default::default()
        });
        Ok(Self { runtime, tokio })
    }

    /// Evaluate a classic script. If it returns a promise, drive the event loop until it settles.
    /// The settled value is returned as JSON (`null` for `undefined`).
    pub fn eval(
        &mut self,
        name: &'static str,
        code: String,
    ) -> Result<serde_json::Value, EngineError> {
        let _guard = self.tokio.enter();
        let value = self
            .runtime
            .execute_script(name, code)
            .map_err(|e| EngineError::Js(e.to_string()))?;
        let runtime = &mut self.runtime;
        let settled = self.tokio.block_on(async {
            let fut = runtime.resolve(value);
            runtime
                .with_event_loop_promise(fut, PollEventLoopOptions::default())
                .await
        });
        let settled = settled.map_err(|e| EngineError::Js(e.to_string()))?;
        deno_core::scope!(scope, &mut self.runtime);
        let local = v8::Local::new(scope, settled);
        if local.is_undefined() {
            return Ok(serde_json::Value::Null);
        }
        serde_v8::from_v8(scope, local).map_err(|e| EngineError::Result(e.to_string()))
    }

    /// Take everything the guest has written to stdout and stderr so far.
    pub fn take_output(&mut self) -> Output {
        let state = self.runtime.op_state();
        let mut state = state.borrow_mut();
        std::mem::take(state.borrow_mut::<Output>())
    }
}
