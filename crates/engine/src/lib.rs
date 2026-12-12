//! trapezium engine: a V8 isolate (via `deno_core`) with only our own ops.
//!
//! The engine never touches the host OS on behalf of a guest. Its assets (Pyodide) come from an
//! [`AssetSource`], guest files and modules from [`HostCalls`] (the host's VFS), and guest output
//! is captured into [`Output`]. See ADR 0004.

mod cjs;
mod embed;
mod fetch;
mod loader;
mod ops;
mod process;
mod source;

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use deno_core::{
    Extension, ExtensionFileSource, JsRuntime, ModuleSpecifier, PollEventLoopOptions,
    RuntimeOptions, serde_v8, v8,
};

pub use trapezium_ipc::{AssetSource, HostCalls};

/// The asset source the engine's ops and module loader share.
pub(crate) type SharedAssets = Rc<dyn AssetSource>;
/// The host calls the engine's ops and module loader share.
pub(crate) type SharedCalls = Rc<dyn HostCalls>;

/// The guest's working directory: `process.cwd()`, and where `Engine::eval` code resolves imports.
pub const GUEST_CWD: &str = "/workspace";
pub use ops::Output;
pub use process::{ProcessOutput, ProcessRequest, Processes};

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
    /// Guest code ran the JS heap up to its limit and was stopped. The engine can't be used again.
    #[error("the JavaScript heap reached the memory limit")]
    OutOfMemory,
}

/// Headroom given to V8 past the heap limit, so a stopped guest can unwind instead of V8 aborting
/// the process.
const HEAP_UNWIND_BYTES: usize = 64 << 20;

/// A single V8 isolate with the trapezium bootstrap loaded.
pub struct Engine {
    runtime: JsRuntime,
    tokio: tokio::runtime::Runtime,
    code_modules: loader::CodeModules,
    /// Set once guest code reaches the heap limit.
    out_of_memory: Rc<std::cell::Cell<bool>>,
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
static BOOTSTRAP: [ExtensionFileSource; 4] = [
    ExtensionFileSource::new(
        BOOTSTRAP_SPECIFIER,
        deno_core::ascii_str_include!("../js/bootstrap.js"),
    ),
    ExtensionFileSource::new(
        "ext:trapezium/web.js",
        deno_core::ascii_str_include!("../js/web.js"),
    ),
    // The Node API layer, bundled from packages/node-api (`pnpm gen`).
    ExtensionFileSource::new(
        "ext:trapezium/node-api.js",
        deno_core::ascii_str_include!("../js/generated/node-api.js"),
    ),
    ExtensionFileSource::new(
        "ext:trapezium/pyodide.js",
        deno_core::ascii_str_include!("../js/pyodide.js"),
    ),
];

/// Scripts Deno's extensions load from extensions we don't include.
static DENO_STANDINS: [ExtensionFileSource; 3] = [
    ExtensionFileSource::new(
        "ext:deno_net/02_tls.js",
        deno_core::ascii_str_include!("../js/deno_net_tls.js"),
    ),
    ExtensionFileSource::new(
        "ext:deno_telemetry/telemetry.ts",
        deno_core::ascii_str_include!("../js/deno_telemetry.js"),
    ),
    ExtensionFileSource::new(
        "ext:deno_telemetry/util.ts",
        deno_core::ascii_str_include!("../js/deno_telemetry.js"),
    ),
];

deno_core::extension!(
    trapezium,
    ops = [
        ops::op_trz_asset_read,
        ops::op_trz_asset_read_text,
        ops::op_trz_fs_mkdir,
        ops::op_trz_fs_read,
        ops::op_trz_fs_readdir,
        ops::op_trz_fs_remove_all,
        ops::op_trz_fs_rename,
        ops::op_trz_fs_rmdir,
        ops::op_trz_fs_stat,
        ops::op_trz_fs_truncate,
        ops::op_trz_fs_unlink,
        ops::op_trz_fs_utimes,
        ops::op_trz_fs_write,
        ops::op_trz_http,
        ops::op_trz_load,
        ops::op_trz_resolve,
        ops::op_trz_random_fill,
        ops::op_trz_write,
        process::op_trz_spawn,
    ],
    esm_entry_point = BOOTSTRAP_SPECIFIER,
    options = { assets: SharedAssets, calls: SharedCalls },
    state = |state, options| {
        state.put(options.assets);
        state.put(options.calls);
        state.put(Output::default());
    },
);

impl Engine {
    /// Create an isolate whose asset reads come from `assets` and whose file reads and module
    /// loads come from `calls`.
    ///
    /// # Errors
    ///
    /// If the host-side event loop can't start.
    pub fn new(
        assets: impl AssetSource + 'static,
        calls: impl HostCalls + 'static,
    ) -> Result<Self, EngineError> {
        Self::with_heap_limit(assets, calls, None)
    }

    /// Keep at most `bytes` of each of stdout and stderr per [`Engine::take_output`]; the rest is
    /// counted, not kept (`limits.output_bytes`).
    pub fn set_output_limit(&mut self, bytes: usize) {
        self.runtime
            .op_state()
            .borrow_mut()
            .put(ops::OutputLimit(bytes));
    }

    /// Let guest code start processes (`child_process`, Python's `subprocess`) through
    /// `processes`. Without, they fail with `not_supported`.
    pub fn set_processes(&mut self, processes: Rc<dyn Processes>) {
        self.runtime
            .op_state()
            .borrow_mut()
            .put::<process::SharedProcesses>(processes);
    }

    /// [`Engine::new`], with the JS heap capped at `heap_limit` bytes. Guest code that reaches the
    /// cap is stopped, and every later call fails with [`EngineError::OutOfMemory`]. (WebAssembly
    /// memory and `ArrayBuffer` contents live outside the heap; the host's limit on the whole
    /// process covers them.)
    ///
    /// # Errors
    ///
    /// If the host-side event loop can't start.
    pub fn with_heap_limit(
        assets: impl AssetSource + 'static,
        calls: impl HostCalls + 'static,
        heap_limit: Option<usize>,
    ) -> Result<Self, EngineError> {
        let assets: SharedAssets = Rc::new(assets);
        let calls: SharedCalls = Rc::new(calls);
        let tokio = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        // V8 posts delayed tasks (e.g. WebAssembly tier-up) through the tokio runtime it was created in.
        let _guard = tokio.enter();
        let code_modules = loader::CodeModules::default();
        let runtime = JsRuntime::new(RuntimeOptions {
            module_loader: Some(Rc::new(loader::Loader::new(
                Rc::clone(&assets),
                Rc::clone(&calls),
                Rc::clone(&code_modules),
            ))),
            extensions: vec![
                // The web platform from Deno's extensions (streams, URL, Blob, encoding, events,
                // structuredClone, MessageChannel, fetch), loaded by web.js on demand.
                // Their scripts are compiled in (embed.rs), not read from disk.
                embed::embedded(deno_webidl::deno_webidl::init()),
                embed::embedded(deno_web::deno_web::init(
                    Arc::new(deno_web::BlobStore::default()),
                    None,
                    false,
                    deno_web::InMemoryBroadcastChannel::default(),
                )),
                embed::embedded(Extension {
                    middleware_fn: Some(Box::new(fetch::replace_ops)),
                    ..deno_fetch::deno_fetch::init(deno_fetch::Options::default())
                }),
                Extension {
                    esm_files: Cow::Borrowed(&BOOTSTRAP),
                    lazy_loaded_js_files: Cow::Borrowed(&DENO_STANDINS),
                    ..trapezium::init(assets, calls)
                },
            ],
            create_params: heap_limit.map(|max| v8::CreateParams::default().heap_limits(0, max)),
            ..Default::default()
        });
        let mut engine = Self {
            runtime,
            tokio,
            code_modules,
            out_of_memory: Rc::default(),
        };
        if heap_limit.is_some() {
            let flag = Rc::clone(&engine.out_of_memory);
            let isolate = engine.runtime.v8_isolate().thread_safe_handle();
            engine
                .runtime
                .add_near_heap_limit_callback(move |current, _initial| {
                    // Stop the guest, and give V8 room to unwind rather than abort the process.
                    flag.set(true);
                    isolate.terminate_execution();
                    current + HEAP_UNWIND_BYTES
                });
        }
        Ok(engine)
    }

    /// Whether guest code reached the heap limit. The engine can't be used after that.
    #[must_use]
    pub fn out_of_memory(&self) -> bool {
        self.out_of_memory.get()
    }

    fn check_memory(&self) -> Result<(), EngineError> {
        if self.out_of_memory.get() {
            Err(EngineError::OutOfMemory)
        } else {
            Ok(())
        }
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
        self.check_memory()?;
        let _guard = self.tokio.enter();
        let value = self
            .runtime
            .execute_script(Into::<String>::into(name), code)
            .map_err(|e| self.js_error(&e))?;
        let runtime = &mut self.runtime;
        let settled = self.tokio.block_on(async {
            let fut = runtime.resolve(value);
            runtime
                .with_event_loop_promise(fut, PollEventLoopOptions::default())
                .await
        });
        let settled = settled.map_err(|e| self.js_error(&e))?;
        deno_core::scope!(scope, &mut self.runtime);
        let local = v8::Local::new(scope, settled);
        if local.is_undefined() {
            return Ok(serde_json::Value::Null);
        }
        serde_v8::from_v8(scope, local).map_err(|e| EngineError::Result(e.to_string()))
    }

    /// Run the module at `path` in the VFS (JS or TS, ESM or CommonJS) as the main module, and
    /// drive the event loop until it and everything it scheduled has finished.
    ///
    /// # Errors
    ///
    /// [`EngineError::Js`] if the module can't be resolved, loaded or compiled, or it throws.
    pub fn run_module(&mut self, path: &str) -> Result<(), EngineError> {
        self.check_memory()?;
        let _guard = self.tokio.enter();
        let specifier = ModuleSpecifier::from_file_path(path)
            .map_err(|()| EngineError::Js(format!("not an absolute path: {path}")))?;
        let runtime = &mut self.runtime;
        self.tokio
            .block_on(async {
                let id = runtime.load_main_es_module(&specifier).await?;
                let evaluated = runtime.mod_evaluate(id);
                runtime
                    .run_event_loop(PollEventLoopOptions::default())
                    .await?;
                evaluated.await
            })
            .map_err(|e| self.js_error(&e))
    }

    /// Run `code` (an ES module; TypeScript when `path` ends in `.ts`, `.mts` or `.cts`) as a module
    /// named `path`, and drive the event loop until it and
    /// everything it scheduled has finished. Its imports resolve from `path`'s directory; nothing is
    /// read from the VFS for `path` itself. Unlike [`Engine::run_module`] this can be called any
    /// number of times, each with a new `path`.
    ///
    /// # Errors
    ///
    /// [`EngineError::Js`] if the code or its imports can't be loaded or compiled, or it throws.
    pub fn run_code(&mut self, path: &str, code: String) -> Result<(), EngineError> {
        self.check_memory()?;
        let _guard = self.tokio.enter();
        let specifier = ModuleSpecifier::from_file_path(path)
            .map_err(|()| EngineError::Js(format!("not an absolute path: {path}")))?;
        let code = if source::is_typescript(path) {
            source::strip_types(path, code).map_err(EngineError::Js)?
        } else {
            code
        };
        self.code_modules.borrow_mut().insert(specifier.clone());
        let runtime = &mut self.runtime;
        self.tokio
            .block_on(async {
                let id = runtime
                    .load_side_es_module_from_code(&specifier, code)
                    .await?;
                let evaluated = runtime.mod_evaluate(id);
                runtime
                    .run_event_loop(PollEventLoopOptions::default())
                    .await?;
                evaluated.await
            })
            .map_err(|e| self.js_error(&e))
    }

    /// Drive the event loop until nothing is scheduled (timers, pending promises from ops), as
    /// Node does before a process ends.
    ///
    /// # Errors
    ///
    /// [`EngineError::Js`] if a callback throws.
    pub fn run_event_loop(&mut self) -> Result<(), EngineError> {
        self.check_memory()?;
        let _guard = self.tokio.enter();
        let runtime = &mut self.runtime;
        self.tokio
            .block_on(runtime.run_event_loop(PollEventLoopOptions::default()))
            .map_err(|e| self.js_error(&e))
    }

    /// A guest error, unless the guest was stopped at the heap limit.
    fn js_error(&self, e: &impl std::fmt::Display) -> EngineError {
        if self.out_of_memory.get() {
            EngineError::OutOfMemory
        } else {
            EngineError::Js(e.to_string())
        }
    }

    /// Take everything the guest has written to stdout and stderr so far.
    pub fn take_output(&mut self) -> Output {
        let state = self.runtime.op_state();
        let mut state = state.borrow_mut();
        std::mem::take(state.borrow_mut::<Output>())
    }
}
