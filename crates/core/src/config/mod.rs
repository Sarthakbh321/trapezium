//! Sandbox configuration: one schema, generated into TypeScript, Python and the docs.
//!
//! Resolution order: defaults → preset → user options (deep merge: objects merge, everything else
//! replaces). The merged value is then parsed strictly (unknown keys are errors) and validated.
//! See dev docs → Architecture → Configuration & defaults.

mod error;
mod presets;
mod resolve;
mod validate;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use error::{ConfigError, ErrorCode};
pub use presets::Preset;
pub use resolve::{resolve, resolve_value};

/// The fully resolved sandbox configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Guest languages available inside the sandbox.
    pub runtimes: Runtimes,
    /// The sandbox filesystem.
    pub fs: Fs,
    /// Network access for guest code.
    pub network: Network,
    /// Package installation (`pip install`, `npm install`).
    pub packages: Packages,
    /// Resource limits.
    pub limits: Limits,
    /// How the sandbox is isolated from the host.
    pub isolation: Isolation,
    /// Environment variables visible to guest code. Merged over the defaults.
    pub env: BTreeMap<String, String>,
    /// Fixed clock and seeded randomness for reproducible runs (tests, evals).
    pub deterministic: bool,
    /// Pre-warmed worker pool.
    pub pool: Pool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            runtimes: Runtimes::default(),
            fs: Fs::default(),
            network: Network::default(),
            packages: Packages::default(),
            limits: Limits::default(),
            isolation: Isolation::default(),
            env: BTreeMap::from([
                ("HOME".into(), "/workspace".into()),
                ("LANG".into(), "C.UTF-8".into()),
                ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
                ("TZ".into(), "UTC".into()),
            ]),
            deterministic: false,
            pool: Pool::default(),
        }
    }
}

/// Guest languages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Runtimes {
    /// Python (CPython via Pyodide).
    pub python: PythonRuntime,
    /// JavaScript and TypeScript (V8).
    pub javascript: JavaScriptRuntime,
}

/// Python guest settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PythonRuntime {
    /// Whether Python is available.
    pub enabled: bool,
    /// When the interpreter starts.
    pub load: LoadMode,
    /// Python packages installed when the sandbox is created, e.g. `["numpy", "pandas"]`. They're
    /// your choice, not the guest's, so they install even when `packages.install` is off. With
    /// `load = "eager"` they're also loaded into the interpreter.
    pub preload: Vec<String>,
}

impl Default for PythonRuntime {
    fn default() -> Self {
        Self {
            enabled: true,
            load: LoadMode::Lazy,
            preload: Vec::new(),
        }
    }
}

/// JavaScript/TypeScript guest settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct JavaScriptRuntime {
    /// Whether JavaScript/TypeScript is available.
    pub enabled: bool,
}

impl Default for JavaScriptRuntime {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// When a runtime starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoadMode {
    /// On first use. Keeps sandboxes that never run Python fast.
    Lazy,
    /// When the sandbox is created.
    Eager,
}

/// The sandbox filesystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Fs {
    /// Storage backend.
    pub backend: FsBackend,
    /// Maximum total bytes stored.
    pub max_bytes: u64,
    /// Maximum number of files and directories.
    pub max_files: u64,
    /// Working directory for commands. Must be absolute.
    pub cwd: String,
    /// Host directories made visible inside the sandbox. None by default.
    pub mounts: Vec<Mount>,
}

impl Default for Fs {
    fn default() -> Self {
        Self {
            backend: FsBackend::Memory,
            max_bytes: 1 << 30,
            max_files: 200_000,
            cwd: "/workspace".into(),
            mounts: Vec::new(),
        }
    }
}

/// Filesystem storage backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FsBackend {
    /// Everything lives in memory; nothing touches the host.
    Memory,
}

/// A host directory visible inside the sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    /// Absolute path on the host.
    pub host_path: String,
    /// Absolute path inside the sandbox.
    pub sandbox_path: String,
    /// Access mode.
    #[serde(default)]
    pub mode: MountMode,
}

/// Access mode for a mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum MountMode {
    /// Read-only.
    #[default]
    Ro,
    /// Copy-on-write: writes stay in the sandbox, the host is never modified.
    Cow,
    /// Read-write: writes reach the host.
    Rw,
}

/// Network access for guest code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    /// Network mode.
    pub mode: NetworkMode,
    /// `host:port` entries allowed when `mode` is `allowlist`. `*.example.com:443` matches subdomains.
    pub allow: Vec<String>,
    /// Block private, loopback, link-local and cloud-metadata addresses even if allowed.
    pub block_private_ranges: bool,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            mode: NetworkMode::Off,
            allow: Vec::new(),
            block_private_ranges: true,
        }
    }
}

/// Network mode for guest code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMode {
    /// No network.
    Off,
    /// Only the hosts in `network.allow`.
    Allowlist,
    /// Any public host.
    On,
}

/// Package installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Packages {
    /// Allow `pip install` / `npm install` through the host-side installer.
    pub install: bool,
    /// Package registries.
    pub registries: Registries,
    /// Install scripts (`postinstall`, `setup.py`). Never run.
    pub scripts: ScriptsPolicy,
    /// Where downloaded packages are cached. Only `auto` and `memory` work so far.
    pub cache: CacheMode,
    /// Cache directory when `cache` is `disk`. `null` picks the user cache directory.
    pub cache_dir: Option<String>,
}

impl Default for Packages {
    fn default() -> Self {
        Self {
            install: true,
            registries: Registries::default(),
            scripts: ScriptsPolicy::Never,
            cache: CacheMode::Auto,
            cache_dir: None,
        }
    }
}

/// Package registry URLs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Registries {
    /// npm registry.
    pub npm: String,
    /// PyPI simple index.
    pub pypi: String,
    /// Where Pyodide's own packages (numpy, pandas...) are downloaded from: a directory of the files
    /// the runtime's `pyodide-lock.json` lists, each checked against the lock's sha256.
    pub pyodide: String,
}

impl Default for Registries {
    fn default() -> Self {
        Self {
            npm: "https://registry.npmjs.org".into(),
            pypi: "https://pypi.org/simple".into(),
            pyodide: "https://cdn.jsdelivr.net/pyodide/v314.0.8/full/".into(),
        }
    }
}

/// Install-script policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScriptsPolicy {
    /// Install scripts never run; only prebuilt wheels and tarballs are used.
    Never,
}

/// Package cache location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CacheMode {
    /// The best place available. For now that's memory.
    Auto,
    /// In the host process's memory, until it ends. Holds the packages Pyodide builds (numpy,
    /// pandas...); others are downloaded for each sandbox.
    Memory,
    /// On disk at `cache_dir`. Not supported yet.
    Disk,
}

/// Resource limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Wall-clock limit per execution, in seconds.
    pub timeout_s: u64,
    /// Memory limit per sandbox, in MiB: everything the worker process uses (JavaScript heap,
    /// Python's WebAssembly memory, buffers). A run that goes over is stopped with
    /// `memory_limit`; files are kept. The filesystem counts separately (`fs.max_bytes`).
    pub memory_mb: u64,
    /// Maximum bytes captured per output stream; the rest is truncated with a marker.
    pub output_bytes: u64,
    /// Maximum executions running at once in one sandbox. Only `1` is supported so far: calls on one
    /// sandbox wait for each other. Use a sandbox each to run code in parallel.
    pub max_concurrent_execs: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout_s: 60,
            memory_mb: 1024,
            output_bytes: 1 << 20,
            max_concurrent_execs: 1,
        }
    }
}

/// Isolation from the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Isolation {
    /// How guest code is isolated.
    pub mode: IsolationMode,
    /// The weakest isolation accepted. Creating a sandbox fails if it can't be met.
    pub minimum: IsolationLevel,
    /// Execution backend.
    pub backend: Backend,
}

impl Default for Isolation {
    fn default() -> Self {
        Self {
            mode: IsolationMode::Auto,
            minimum: IsolationLevel::Locked,
            backend: Backend::Engine,
        }
    }
}

/// How guest code is isolated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IsolationMode {
    /// A worker process with the strongest OS lockdown the host supports.
    Auto,
    /// A worker process without OS lockdown (debugging only).
    Process,
    /// Inside the host process (for edge runtimes that can't spawn processes).
    InProcess,
}

/// Isolation strength, strongest first.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum IsolationLevel {
    /// Worker process with OS lockdown (seccomp/Landlock, Seatbelt, AppContainer).
    Locked,
    /// Worker process without OS lockdown.
    Process,
    /// Same process as the host.
    InProcess,
}

/// Execution backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    /// V8 + Pyodide over the virtual filesystem. Works everywhere.
    Engine,
    /// Real binaries in OS namespaces. Only where the host allows it.
    Native,
}

/// Pre-warmed worker pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Pool {
    /// Number of idle workers kept ready, process-wide. Only `0` (none) is supported so far.
    pub size: u32,
}
