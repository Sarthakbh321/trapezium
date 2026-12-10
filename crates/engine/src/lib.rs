//! trapezium engine: a V8 isolate (via `deno_core`) with only our own ops.
//!
//! The engine never touches the host OS on behalf of a guest. Its assets (Pyodide, guest modules) come
//! from an [`AssetSource`] the host provides, and guest output is captured into
//! [`Output`]. See ADR 0004.

mod loader;
mod ops;

use std::rc::Rc;

use std::borrow::Cow;

use deno_core::{
    Extension, ExtensionFileSource, JsRuntime, PollEventLoopOptions, RuntimeOptions, serde_v8, v8,
};

pub use trapezium_core::assets::{AssetSource, Assets};

/// The asset source the engine's ops and module loader share.
pub(crate) type SharedAssets = Rc<dyn AssetSource>;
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

const BOOTSTRAP_SPECIFIER: &str = "ext:trapezium/bootstrap.js";

/// The bootstrap, compiled into the binary. deno_core's `esm = [...]` records extension files by
/// absolute path and reads them from disk at startup (unless a snapshot is used), which breaks once
/// the worker runs anywhere but the build machine.
static BOOTSTRAP: [ExtensionFileSource; 1] = [ExtensionFileSource::new(
    BOOTSTRAP_SPECIFIER,
    deno_core::ascii_str_include!("../js/bootstrap.js"),
)];

deno_core::extension!(
    trapezium,
    ops = [
        ops::op_trz_asset_read,
        ops::op_trz_asset_read_text,
        ops::op_trz_decode,
        ops::op_trz_random_fill,
        ops::op_trz_write,
    ],
    esm_entry_point = BOOTSTRAP_SPECIFIER,
    options = { assets: SharedAssets },
    state = |state, options| {
        state.put(options.assets);
        state.put(Output::default());
    },
);

impl Engine {
    /// Create an isolate whose asset reads and module loads are served from `assets`.
    ///
    /// # Errors
    ///
    /// If the host-side event loop can't start.
    pub fn new(assets: impl AssetSource + 'static) -> Result<Self, EngineError> {
        let assets: SharedAssets = Rc::new(assets);
        let tokio = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        // V8 posts delayed tasks (e.g. WebAssembly tier-up) through the tokio runtime it was created in.
        let _guard = tokio.enter();
        let runtime = JsRuntime::new(RuntimeOptions {
            module_loader: Some(Rc::new(loader::AssetLoader::new(Rc::clone(&assets)))),
            extensions: vec![Extension {
                esm_files: Cow::Borrowed(&BOOTSTRAP),
                ..trapezium::init(assets)
            }],
            ..Default::default()
        });
        Ok(Self { runtime, tokio })
    }

    /// Evaluate a classic script. If it returns a promise, drive the event loop until it settles.
    /// The settled value is returned as JSON (`null` for `undefined`).
    ///
    /// # Errors
    ///
    /// [`EngineError::Js`] if the script throws or its promise rejects, [`EngineError::Result`] if the
    /// value can't be represented as JSON.
    pub fn eval(
        &mut self,
        name: impl Into<String>,
        code: String,
    ) -> Result<serde_json::Value, EngineError> {
        let _guard = self.tokio.enter();
        let value = self
            .runtime
            .execute_script(Into::<String>::into(name), code)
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
