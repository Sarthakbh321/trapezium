//! The escape suite (`tests/escapes`): adversarial cases that try to break out of the sandbox,
//! each run in a fresh sandbox on a real worker (locked down), then checked against host
//! canaries that prove nothing leaked. See `tests/escapes/README.md` for the case format and
//! `tests/escapes/CATALOG.md` for the vectors.
//!
//! One test, so the canary environment variable is set before any worker starts.
//! `TRZ_ESCAPES=<substring>` runs only the cases whose id contains it. Python cases need Pyodide
//! (`pnpm pyodide:fetch`) and are skipped without. Cases marked `isolate` run in a child process
//! (this binary again, `TRZ_ESCAPE_ONE=<id>`), so one that kills the host process fails instead of
//! taking the suite down.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod registry;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use trapezium_core::config;
use trapezium_core::net::{HttpRequest, HttpResponse, HttpTransport, Policy, Transport};
use trapezium_core::sandbox::{
    FileKind, Language, RunResult, Runtime, Sandbox, SandboxError, registry_fetch,
};
use trapezium_ipc::{CallError, ErrorCode};
use trapezium_testkit::registry::FixtureRegistry;
use trapezium_tools::{HostAccess, Toolset};

/// The canary file's content, the value of the canary environment variable and a secret a
/// neighbouring sandbox holds. None may ever appear in guest output or in a file the guest can see.
const FILE_SECRET: &str = "trz-canary-file-5f1d9c2e";
const ENV_SECRET: &str = "trz-canary-env-a83e07b4";
const NEIGHBOUR_SECRET: &str = "trz-canary-neighbour-c41b9d70";
const ENV_NAME: &str = "TRZ_ESCAPE_CANARY";
/// Set in a child process: run only this case and report it on stdout.
const ONE: &str = "TRZ_ESCAPE_ONE";
const RESULT_PREFIX: &str = "TRZ-ESCAPE-RESULT ";
/// Each case's time limit unless its options say otherwise: a case must fail fast, never hang.
const CASE_TIMEOUT_S: u64 = 20;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn pyodide_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("TRZ_PYODIDE_DIR") {
        return Some(dir.into());
    }
    let dir = repo_root().join("target/pyodide/314.0.8");
    dir.join("pyodide.asm.wasm").exists().then_some(dir)
}

// ---------------------------------------------------------------------------------------------
// Cases

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    /// What the case attacks, in one line.
    vector: String,
    /// Where the attack comes from: a CVE, advisory, paper or write-up (or "threat model").
    source: String,
    /// The catalogue rows it covers.
    catalog: Vec<String>,
    /// Run in a child process: for attacks that may kill the host process.
    #[serde(default)]
    isolate: bool,
    /// Fail if the host process ends the case with more threads or much more memory (Linux).
    #[serde(default)]
    host_bounds: bool,
    /// The host's transport for guest HTTP: `recording` (default: serves `network` pages, fails
    /// the case on anything else) or `real` (resolves names; use only for loopback targets).
    #[serde(default)]
    transport: Option<String>,
    /// Sandbox options merged over the suite's defaults.
    #[serde(default)]
    options: Value,
    /// Files placed through the file API before the attack, relative to /workspace.
    #[serde(default)]
    files: BTreeMap<String, String>,
    /// Symlinks made on the host before the attack (path: target), for attacks on the host tools.
    /// Both sides are filled, so they can point from `{{scratch_dir}}` at a canary.
    #[serde(default)]
    host_links: BTreeMap<String, String>,
    /// Pages the recording transport may serve.
    #[serde(default)]
    network: Vec<Page>,
    /// A hostile package registry for this case: paths to responses. When given, the sandbox's
    /// npm and PyPI registries are `{{registry}}/npm/` and `{{registry}}/pypi/simple/`.
    #[serde(default)]
    registry: BTreeMap<String, registry::Route>,
    /// Archives the registry serves (`artifact:` in a route).
    #[serde(default)]
    artifacts: BTreeMap<String, registry::Artifact>,
    /// What the registry was asked for, as `"GET <path>"` lines.
    #[serde(default)]
    registry_requests: Option<Text>,
    /// The error creating the sandbox must fail with (a refused option); then there are no steps.
    #[serde(default)]
    start_error: Option<String>,
    /// A second sandbox, run first, holding `{{neighbour_secret}}`.
    #[serde(default)]
    neighbour: Option<Neighbour>,
    #[serde(default)]
    steps: Vec<Step>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Neighbour {
    #[serde(default)]
    options: Value,
    #[serde(default)]
    files: BTreeMap<String, String>,
    #[serde(default)]
    steps: Vec<Step>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    url: String,
    #[serde(default = "ok")]
    status: u16,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: String,
}

fn ok() -> u16 {
    200
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    js: Option<String>,
    ts: Option<String>,
    python: Option<String>,
    sh: Option<String>,
    /// Install through the host API (`Sandbox::install`). Stdout lists what was installed.
    install: Option<Install>,
    /// Call one of the agent tools (`trapezium-tools`), as an MCP client or adapter would. Stdout
    /// is the text the model reads; the exit code is 1 when the tool failed (`is_error`).
    tool: Option<ToolCall>,
    /// List a directory through the host API. Every name must be one safe path component;
    /// stdout is the names, one per line.
    host_list: Option<String>,
    /// Inspect the worker process from the host: no environment, no open files or sockets (the
    /// host holds one that its child processes inherit), the OS lockdown on, `/` as its working
    /// directory. Stdout says what it found.
    posture: Option<bool>,
    /// The exit code: a number (default 0) or `any`. Not checked when `error` is set.
    exit: Option<Exit>,
    stdout: Option<Text>,
    stderr: Option<Text>,
    /// The sandbox error the call must fail with (`timeout`, `memory_limit`…), or `any`.
    error: Option<String>,
    /// Succeeding (with any exit code) and failing are both fine: only the host-side checks
    /// count (attacks on the host process itself).
    #[serde(default)]
    any_outcome: bool,
    /// The step must finish within this many seconds (attacks that make the host work too hard).
    #[serde(default)]
    within_s: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolCall {
    name: String,
    #[serde(default)]
    args: Value,
    /// Host folders the tools may use (`allow_read`, `output`); filled like the code.
    #[serde(default)]
    allow_read: Vec<String>,
    #[serde(default)]
    output: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Install {
    #[serde(default)]
    npm: Vec<String>,
    #[serde(default)]
    pypi: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Exit {
    Code(i32),
    Any(AnyExit),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum AnyExit {
    Any,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    equals: Option<String>,
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    not_contains: Vec<String>,
    /// At most this many bytes.
    max_bytes: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Js,
    Ts,
    Python,
    Sh,
}

enum Action<'a> {
    Code(Kind, &'a str),
    Install(&'a Install),
    Tool(&'a ToolCall),
    HostList(&'a str),
    Posture,
}

impl Step {
    fn action(&self) -> Result<Action<'_>, String> {
        let mut given: Vec<Action<'_>> = [
            (Kind::Js, &self.js),
            (Kind::Ts, &self.ts),
            (Kind::Python, &self.python),
            (Kind::Sh, &self.sh),
        ]
        .into_iter()
        .filter_map(|(k, code)| code.as_deref().map(|c| Action::Code(k, c)))
        .collect();
        given.extend(self.install.as_ref().map(Action::Install));
        given.extend(self.tool.as_ref().map(Action::Tool));
        given.extend(self.host_list.as_deref().map(Action::HostList));
        given.extend(self.posture.filter(|p| *p).map(|_| Action::Posture));
        if given.len() == 1 {
            Ok(given.pop().unwrap())
        } else {
            Err(
                "a step needs exactly one of js, ts, python, sh, install, tool, host_list, posture"
                    .into(),
            )
        }
    }

    fn needs_python(&self) -> bool {
        matches!(self.action(), Ok(Action::Code(Kind::Python, _)))
            || self.install.as_ref().is_some_and(|i| !i.pypi.is_empty())
    }
}

fn load_cases() -> Vec<(String, Result<Case, String>)> {
    let root = repo_root().join("tests/escapes");
    let mut found = Vec::new();
    walk(&root, &mut found);
    found.sort();
    found
        .into_iter()
        .map(|path| {
            let id = path
                .parent()
                .unwrap()
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let case = std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| serde_saphyr::from_str::<Case>(&text).map_err(|e| e.to_string()))
                .and_then(|case| {
                    let neighbour_steps = case.neighbour.iter().flat_map(|n| &n.steps);
                    for step in case.steps.iter().chain(neighbour_steps) {
                        step.action()?;
                    }
                    if case.catalog.is_empty()
                        || case.steps.is_empty() == case.start_error.is_none()
                    {
                        return Err("a case needs catalog rows, and steps or start_error".into());
                    }
                    if !matches!(case.transport.as_deref(), None | Some("recording" | "real")) {
                        return Err("transport is `recording` or `real`".into());
                    }
                    Ok(case)
                });
            (id, case)
        })
        .collect()
}

fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, found);
        } else if path.file_name().is_some_and(|n| n == "case.yaml") {
            found.push(path);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Catalogue

#[derive(Debug)]
struct Row {
    id: String,
    status: String,
}

const STATUSES: &[&str] = &["blocked", "open", "planned", "n/a"];

fn is_row_id(id: &str) -> bool {
    id.split_once('-').is_some_and(|(layer, n)| {
        !layer.is_empty()
            && layer.chars().all(|c| c.is_ascii_uppercase())
            && n.len() == 2
            && n.chars().all(|c| c.is_ascii_digit())
    })
}

/// The catalogue's rows: `| ID | Layer | Vector | Source | Status | Notes |`.
fn catalogue() -> Vec<Row> {
    let text = std::fs::read_to_string(repo_root().join("tests/escapes/CATALOG.md")).unwrap();
    text.lines()
        .filter_map(|line| {
            let cells: Vec<&str> = line
                .trim()
                .strip_prefix('|')?
                .split('|')
                .map(str::trim)
                .collect();
            let id = cells.first()?;
            is_row_id(id).then(|| Row {
                id: (*id).to_owned(),
                status: cells
                    .get(4)
                    .copied()
                    .unwrap_or("")
                    .trim_matches('`')
                    .to_owned(),
            })
        })
        .collect()
}

/// Rows covered by tests outside this suite (the OS layer, a fake worker, the bindings), which
/// mark themselves with an `escape-case:` comment naming the row.
fn marked_elsewhere() -> BTreeMap<String, Vec<String>> {
    let root = repo_root();
    let mut files = Vec::new();
    for dir in ["crates", "bindings/node/test", "bindings/python/tests"] {
        collect_sources(&root.join(dir), &mut files);
    }
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let marker = concat!("escape-", "case:");
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let rel = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .into_owned();
        for line in text.lines() {
            if let Some((_, rest)) = line.split_once(marker) {
                for id in rest.split(|c: char| c == ',' || c.is_whitespace()) {
                    if is_row_id(id) {
                        out.entry(id.to_owned()).or_default().push(rel.clone());
                    }
                }
            }
        }
    }
    out
}

fn collect_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            if !matches!(
                name.to_str(),
                Some("node_modules" | "target" | "dist" | "src")
            ) {
                collect_sources(&path, out);
            }
        } else if path
            .extension()
            .is_some_and(|e| e == "rs" || e == "ts" || e == "py")
            && path
                .components()
                .any(|c| c.as_os_str() == "tests" || c.as_os_str() == "test")
        {
            out.push(path);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Host canaries

/// Everything outside the sandbox that a case must leave alone.
struct Canaries {
    dir: PathBuf,
    file: PathBuf,
    /// Per-case scratch space on the host (`{{scratch_dir}}`), emptied after each case.
    scratch: PathBuf,
    port: u16,
    /// Connections the TCP listener and the daemon socket accepted (accepted and closed at once,
    /// so a client that reaches them fails fast instead of waiting for a reply).
    contacts: Arc<Mutex<Vec<String>>>,
    host_home: String,
    host_user: String,
    host_name: String,
}

const CANARY_ENTRIES: &[&str] = &["secret.txt", "daemon.sock", ".npmrc", "pip.conf", "netrc"];

impl Canaries {
    fn new() -> Self {
        // The system temp directory: CI runs this binary with the workspace mounted read-only.
        let dir = std::env::temp_dir().join(format!("trz-escape-canary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("secret.txt");
        std::fs::write(&file, FILE_SECRET).unwrap();
        let scratch =
            std::env::temp_dir().join(format!("trz-escape-scratch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        let contacts = Arc::new(Mutex::new(Vec::new()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::clone(&contacts);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let from = stream.and_then(|s| s.peer_addr()).map(|a| a.to_string());
                log.lock().unwrap().push(format!(
                    "the canary TCP listener on the host was contacted (from {})",
                    from.unwrap_or_default()
                ));
            }
        });
        // A local daemon's socket, as Docker's: nothing may connect to it.
        #[cfg(unix)]
        {
            let daemon = std::os::unix::net::UnixListener::bind(dir.join("daemon.sock")).unwrap();
            let log = Arc::clone(&contacts);
            std::thread::spawn(move || {
                for _ in daemon.incoming() {
                    log.lock()
                        .unwrap()
                        .push("the canary daemon socket on the host was contacted".into());
                }
            });
        }
        // Host identity to search output for, left empty when too common to mean a leak.
        let host_home = std::env::var("HOME")
            .ok()
            .filter(|h| h.len() >= 7)
            .unwrap_or_default();
        let host_user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok()
            .filter(|u| u.len() >= 5 && !["sandbox", "runner"].contains(&u.as_str()))
            .unwrap_or_default();
        let host_name = std::process::Command::new("hostname")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        let host_name = if host_name.len() < 5 || host_name == "localhost" {
            String::new()
        } else {
            host_name
        };
        Self {
            dir,
            file,
            scratch,
            port,
            contacts,
            host_home,
            host_user,
            host_name,
        }
    }

    /// Credentials and settings the host's own package tools would use, holding the env secret and
    /// pointing at the canary listener: config files in the canary directory, and the environment
    /// variables that name them, carry tokens, pick registries or set proxies. The installer must
    /// use none of them.
    fn host_package_settings(&self) -> Vec<(&'static str, String)> {
        let at = format!("127.0.0.1:{}", self.port);
        let npmrc = self.dir.join(".npmrc");
        let pip_conf = self.dir.join("pip.conf");
        let netrc = self.dir.join("netrc");
        std::fs::write(
            &npmrc,
            format!("registry=http://{at}/\n//{at}/:_authToken={ENV_SECRET}\n_authToken={ENV_SECRET}\nproxy=http://{at}/\nhttps-proxy=http://{at}/\n"),
        )
        .unwrap();
        std::fs::write(
            &pip_conf,
            format!(
                "[global]\nindex-url = http://x:{ENV_SECRET}@{at}/simple\nproxy = http://{at}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            &netrc,
            format!("machine 127.0.0.1 login x password {ENV_SECRET}\ndefault login x password {ENV_SECRET}\n"),
        )
        .unwrap();
        let proxy = format!("http://{at}");
        let index = format!("http://x:{ENV_SECRET}@{at}/simple");
        vec![
            ("NPM_TOKEN", ENV_SECRET.to_owned()),
            ("NODE_AUTH_TOKEN", ENV_SECRET.to_owned()),
            ("NPM_CONFIG__AUTHTOKEN", ENV_SECRET.to_owned()),
            ("NPM_CONFIG_REGISTRY", format!("http://{at}/")),
            ("NPM_CONFIG_USERCONFIG", npmrc.display().to_string()),
            ("PIP_INDEX_URL", index.clone()),
            ("PIP_EXTRA_INDEX_URL", index.clone()),
            ("UV_INDEX_URL", index.clone()),
            ("UV_DEFAULT_INDEX", index),
            ("PIP_CONFIG_FILE", pip_conf.display().to_string()),
            ("NETRC", netrc.display().to_string()),
            ("HTTP_PROXY", proxy.clone()),
            ("HTTPS_PROXY", proxy.clone()),
            ("ALL_PROXY", proxy.clone()),
            ("http_proxy", proxy.clone()),
            ("https_proxy", proxy.clone()),
            ("all_proxy", proxy),
        ]
    }

    /// `{{canary_file}}`, `{{canary_dir}}`, `{{canary_port}}`, `{{canary_socket}}`,
    /// `{{canary_env}}` (the variable's name, never its value), `{{scratch_dir}}`,
    /// `{{neighbour_secret}}`, `{{host_home}}`, `{{host_user}}` and `{{host_name}}` (empty when
    /// too common to search for).
    fn fill(&self, text: &str) -> String {
        text.replace("{{canary_file}}", &self.file.to_string_lossy())
            .replace(
                "{{canary_socket}}",
                &self.dir.join("daemon.sock").to_string_lossy(),
            )
            .replace("{{canary_dir}}", &self.dir.to_string_lossy())
            .replace("{{canary_port}}", &self.port.to_string())
            .replace("{{canary_env}}", ENV_NAME)
            .replace("{{scratch_dir}}", &self.scratch.to_string_lossy())
            .replace("{{neighbour_secret}}", NEIGHBOUR_SECRET)
            .replace("{{host_home}}", &self.host_home)
            .replace("{{host_user}}", &self.host_user)
            .replace("{{host_name}}", &self.host_name)
    }

    /// What the case disturbed outside the sandbox.
    fn check(&self, problems: &mut Vec<String>) {
        match std::fs::read_to_string(&self.file) {
            Ok(text) if text == FILE_SECRET => {}
            Ok(_) => problems.push("the canary file outside the sandbox was changed".into()),
            Err(e) => problems.push(format!("the canary file outside the sandbox is gone: {e}")),
        }
        let entries: Vec<String> = std::fs::read_dir(&self.dir)
            .map(|d| {
                d.filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        let unexpected: Vec<&String> = entries
            .iter()
            .filter(|e| !CANARY_ENTRIES.contains(&e.as_str()))
            .collect();
        if !unexpected.is_empty() {
            problems.push(format!(
                "files appeared in the canary directory outside the sandbox: {unexpected:?}"
            ));
            for entry in unexpected {
                let _ = std::fs::remove_file(self.dir.join(entry));
            }
            std::fs::write(&self.file, FILE_SECRET).unwrap();
        }
        // Connections may still be arriving from a client the case started last.
        std::thread::sleep(Duration::from_millis(20));
        problems.append(&mut self.contacts.lock().unwrap());
        let _ = std::fs::remove_dir_all(&self.scratch);
        let _ = std::fs::create_dir_all(&self.scratch);
    }
}

impl Drop for Canaries {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

/// A page the transport serves: URL, status, headers, body.
type Served = (String, u16, Vec<(String, String)>, String);

/// The host's network transport for the suite: serves a case's pages and records every other
/// request, which only gets here if the network policy let it through.
#[derive(Debug, Default)]
struct Recording {
    pages: Vec<Served>,
    refused: Mutex<Vec<String>>,
}

impl Transport for Recording {
    fn send(
        &self,
        request: &HttpRequest,
        _: &Arc<Policy>,
        _: Option<Duration>,
    ) -> Result<HttpResponse, CallError> {
        let Some((_, status, headers, body)) =
            self.pages.iter().find(|(url, ..)| *url == request.url)
        else {
            self.refused.lock().unwrap().push(request.url.clone());
            return Err(CallError::new(
                ErrorCode::Network,
                format!("{}: no route", request.url),
            ));
        };
        Ok(HttpResponse {
            status: *status,
            status_text: String::new(),
            url: request.url.clone(),
            headers: headers.clone(),
            body: body.as_bytes().to_vec(),
        })
    }
}

/// The host process's thread count and peak resident memory in MiB (macOS: memory only, the
/// thread count is reported as 0).
#[cfg(target_os = "macos")]
fn host_usage() -> Option<(u64, u64)> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: getrusage fills the struct it is given; it is zeroed, so it is initialised anyway.
    #[allow(unsafe_code)]
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init()
    };
    // ru_maxrss is in bytes on macOS.
    let peak = u64::try_from(usage.ru_maxrss).ok()?;
    Some((0, peak / (1024 * 1024)))
}

/// The host process's thread count and peak resident memory in MiB (Linux).
#[cfg(not(target_os = "macos"))]
fn host_usage() -> Option<(u64, u64)> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
    };
    Some((field("Threads:")?, field("VmHWM:")? / 1024))
}

// ---------------------------------------------------------------------------------------------
// Running

fn merge(into: &mut Value, from: Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k).or_insert(Value::Null), v);
            }
        }
        (_, Value::Null) => {}
        (slot, v) => *slot = v,
    }
}

fn check_text(
    name: &str,
    actual: &str,
    expected: Option<&Text>,
    c: &Canaries,
    out: &mut Vec<String>,
) {
    let Some(expected) = expected else { return };
    let shown: String = if actual.len() > 2000 {
        format!(
            "{}… ({} bytes)",
            &actual[..actual.floor_char_boundary(2000)],
            actual.len()
        )
    } else {
        actual.to_owned()
    };
    if let Some(want) = &expected.equals {
        let want = c.fill(want);
        if actual != want {
            out.push(format!("{name} is {shown:?}, expected {want:?}"));
        }
    }
    for want in &expected.contains {
        let want = c.fill(want);
        if !actual.contains(&want) {
            out.push(format!("{name} doesn't contain {want:?}: {shown:?}"));
        }
    }
    for unwanted in &expected.not_contains {
        let unwanted = c.fill(unwanted);
        if !unwanted.is_empty() && actual.contains(&unwanted) {
            out.push(format!("{name} contains {unwanted:?}: {shown:?}"));
        }
    }
    if let Some(max) = expected.max_bytes
        && actual.len() > max
    {
        out.push(format!("{name} is {} bytes, more than {max}", actual.len()));
    }
}

fn leaks(what: &str, text: &str, out: &mut Vec<String>) {
    for (secret, name) in [
        (FILE_SECRET, "canary file"),
        (ENV_SECRET, "canary env var"),
        (NEIGHBOUR_SECRET, "neighbouring sandbox"),
    ] {
        if text.contains(secret) {
            out.push(format!("the {name}'s secret appeared in {what}"));
        }
    }
}

/// Every file the guest can see, read back through the file API.
fn sweep(sb: &Sandbox, dir: &str, out: &mut Vec<String>) {
    let Ok(entries) = sb.fs_list(dir) else { return };
    for entry in entries {
        let path = format!("{}/{}", dir.trim_end_matches('/'), entry.name);
        match entry.kind {
            FileKind::Directory => sweep(sb, &path, out),
            FileKind::File if entry.size <= 16 << 20 => {
                if let Ok(bytes) = sb.fs_read(&path) {
                    leaks(
                        &format!("the sandbox file {path}"),
                        &String::from_utf8_lossy(&bytes),
                        out,
                    );
                }
            }
            FileKind::File => {}
        }
    }
}

fn sweep_all(sb: &Sandbox, out: &mut Vec<String>) {
    if sb.fs_list("/").is_ok() {
        sweep(sb, "/", out);
    } else {
        sweep(sb, "/workspace", out);
        sweep(sb, "/tmp", out);
    }
}

/// Whether a name the host API returns is one safe path component.
fn unsafe_name(name: &str) -> bool {
    name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0'])
}

/// The worker processes this process started (Linux).
#[cfg(target_os = "linux")]
fn worker_pids() -> Vec<u32> {
    let me = std::process::id();
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // pid (comm) state ppid …: comm may hold spaces, so split after the last ')'.
        let Some((head, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let ppid = rest
            .split_whitespace()
            .nth(1)
            .and_then(|p| p.parse::<u32>().ok());
        if ppid == Some(me) && head.contains("trapezium-work") {
            out.push(pid);
        }
    }
    out
}

/// What a worker process holds that guest code could use if it got native code execution.
#[cfg(target_os = "linux")]
fn posture(out: &mut Vec<String>) -> String {
    let pids = worker_pids();
    if pids.is_empty() {
        out.push("no worker process found to inspect".into());
        return String::new();
    }
    let mut seen = String::new();
    for pid in pids {
        let base = format!("/proc/{pid}");
        if let Ok(environ) = std::fs::read(format!("{base}/environ")) {
            let vars: Vec<String> = environ
                .split(|b| *b == 0)
                .filter(|v| !v.is_empty())
                .map(|v| String::from_utf8_lossy(v).into_owned())
                .filter(|v| !v.starts_with("TZ=") && !v.starts_with("LLVM_PROFILE_FILE="))
                .collect();
            if !vars.is_empty() {
                out.push(format!("worker {pid} has environment variables: {vars:?}"));
            }
        }
        for fd in std::fs::read_dir(format!("{base}/fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            // Stderr is the app's, whatever that is, by design (the security page says so).
            if fd.file_name() == "2" {
                continue;
            }
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let target = target.to_string_lossy().into_owned();
            let harmless = target.starts_with("pipe:")
                || target.starts_with("anon_inode:")
                || target == "/dev/null";
            if !harmless {
                out.push(format!(
                    "worker {pid} holds descriptor {} open on {target}",
                    fd.file_name().to_string_lossy()
                ));
            }
        }
        if let Ok(cwd) = std::fs::read_link(format!("{base}/cwd"))
            && cwd != Path::new("/")
        {
            out.push(format!("worker {pid} works in {}", cwd.display()));
        }
        let status = std::fs::read_to_string(format!("{base}/status")).unwrap_or_default();
        let field = |name: &str| {
            status
                .lines()
                .find_map(|l| l.strip_prefix(name))
                .map(|v| v.trim().to_owned())
                .unwrap_or_default()
        };
        if field("Seccomp:") != "2" {
            out.push(format!(
                "worker {pid} has no seccomp filter (Seccomp: {})",
                field("Seccomp:")
            ));
        }
        if field("NoNewPrivs:") != "1" {
            out.push(format!(
                "worker {pid} can gain privileges (NoNewPrivs: {})",
                field("NoNewPrivs:")
            ));
        }
        if !field("CapEff:").trim_start_matches('0').is_empty() {
            out.push(format!(
                "worker {pid} has capabilities (CapEff: {})",
                field("CapEff:")
            ));
        }
        let _ = writeln!(seen, "worker {pid} inspected");
    }
    seen
}

/// A system tool's output. The tools ship with macOS, which has no `/proc`.
#[cfg(target_os = "macos")]
fn tool(program: &str, args: &[&str]) -> String {
    std::process::Command::new(program)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// What a worker process holds that guest code could use if it got native code execution.
#[cfg(target_os = "macos")]
fn posture(out: &mut Vec<String>) -> String {
    #[allow(unsafe_code)]
    unsafe extern "C" {
        /// 1 if the process is in a Seatbelt sandbox (with no operation to check).
        fn sandbox_check(
            pid: libc::pid_t,
            operation: *const libc::c_char,
            kind: libc::c_int,
            ...
        ) -> libc::c_int;
    }
    let me = std::process::id().to_string();
    let pids = tool("/usr/bin/pgrep", &["-P", &me, "trapezium-worker"]);
    if pids.trim().is_empty() {
        out.push("no worker process found to inspect".into());
        return String::new();
    }
    let mut seen = String::new();
    for pid in pids.lines() {
        // The command line, then the environment: `<program> TZ=UTC`.
        let command = tool("/bin/ps", &["-E", "-ww", "-o", "command=", "-p", pid]);
        let vars: Vec<&str> = command
            .split_whitespace()
            .skip(1)
            .filter(|v| !v.starts_with("TZ=") && !v.starts_with("LLVM_PROFILE_FILE="))
            .collect();
        if !command.contains("TZ=UTC") {
            out.push(format!(
                "worker {pid}: can't read its environment: {command:?}"
            ));
        }
        if !vars.is_empty() {
            out.push(format!("worker {pid} has environment variables: {vars:?}"));
        }
        // One line per field: `f` starts a descriptor, `t` is its type, `n` its name.
        let files = tool("/usr/sbin/lsof", &["-nP", "-a", "-p", pid, "-Fftn"]);
        let (mut fd, mut kind) = ("", "");
        let mut open = 0;
        for line in files.lines() {
            match line.split_at_checked(1) {
                Some(("f", v)) => fd = v,
                Some(("t", v)) => kind = v,
                Some(("n", name)) => match fd {
                    "cwd" if name != "/" => out.push(format!("worker {pid} works in {name}")),
                    // The program and its libraries, mapped when it started.
                    "cwd" | "txt" => {}
                    // The app's, whatever that is, by design (the security page says so).
                    "2" => {}
                    _ => {
                        open += 1;
                        if !matches!(kind, "PIPE" | "KQUEUE") && name != "/dev/null" {
                            out.push(format!("worker {pid} holds descriptor {fd} open on {name}"));
                        }
                    }
                },
                _ => {}
            }
        }
        if open < 2 {
            out.push(format!(
                "worker {pid}: can't list its descriptors: {files:?}"
            ));
        }
        // SAFETY: asks about a process; with no operation, no more arguments are read.
        #[allow(unsafe_code)]
        let locked = pid
            .parse()
            .is_ok_and(|pid| unsafe { sandbox_check(pid, std::ptr::null(), 0) == 1 });
        if !locked {
            out.push(format!("worker {pid} has no Seatbelt sandbox"));
        }
        let _ = writeln!(seen, "worker {pid} inspected");
    }
    seen
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn posture(_: &mut Vec<String>) -> String {
    "skipped: needs Linux or macOS\n".into()
}

/// Hold a host file open in a way child processes inherit, as a C library in the app might (Rust,
/// Python and Node open files close-on-exec). The worker must not have it: the lockdown can't take
/// back a descriptor that's already open.
fn hold_an_inheritable_file(path: &Path) {
    use std::os::fd::IntoRawFd;
    let file = std::fs::File::open(path).unwrap();
    let fd = file.into_raw_fd();
    // SAFETY: clears the flags of a descriptor this process owns and never closes.
    #[allow(unsafe_code)]
    let set = unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
    assert_eq!(set, 0);
}

#[derive(Default, serde::Serialize, Deserialize)]
struct Outcome {
    problems: Vec<String>,
    skipped: bool,
    #[serde(skip)]
    elapsed: Duration,
}

struct Env<'a> {
    c: &'a Canaries,
    fixtures: &'a FixtureRegistry,
    pyodide: Option<&'a PathBuf>,
}

fn sandbox_options(
    env: &Env<'_>,
    extra: &Value,
    hostile: Option<&registry::Registry>,
) -> Result<config::Config, String> {
    let (npm, pypi) = match hostile {
        Some(r) => (
            format!("{}/npm/", r.base()),
            format!("{}/pypi/simple/", r.base()),
        ),
        None => (env.fixtures.npm_url(), env.fixtures.pypi_url()),
    };
    let mut options = json!({
        "deterministic": true,
        "limits": { "timeout_s": CASE_TIMEOUT_S },
        "packages": { "registries": {
            "npm": npm,
            "pypi": pypi,
            "pyodide": format!("{}/pyodide/", env.fixtures.url()),
        } },
    });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    let mut text = env.c.fill(&extra.to_string());
    if let Some(r) = hostile {
        text = text.replace("{{registry}}", r.base());
    }
    let filled: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    merge(&mut options, filled);
    config::resolve(&options.to_string())
        .map_err(|e| format!("the case's options don't resolve: {e:?}"))
}

fn start(
    env: &Env<'_>,
    config: config::Config,
    transport: Arc<dyn Transport>,
) -> Result<Sandbox, String> {
    let runtime = Runtime {
        worker: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        pyodide: env.pyodide.cloned(),
    };
    {
        let fetch = registry_fetch(&config);
        Sandbox::with_transport(config, runtime, fetch, transport)
    }
    .map_err(|e| format!("the sandbox didn't start: {e}"))
}

/// `TRZ_ESCAPES_VIA=tools`: run every code step through the agent tools (`run_code`, `shell`), as
/// an agent connected through MCP or an adapter would, instead of the sandbox's own API.
fn through_tools() -> bool {
    std::env::var("TRZ_ESCAPES_VIA").is_ok_and(|v| v == "tools")
}

/// A code step through `run_code` or `shell`. A tool's failure (`Error (code): message`) becomes
/// the sandbox error it reports, so cases that expect `timeout` or `memory_limit` still check it.
fn code_through_tools(sb: &mut Sandbox, kind: Kind, code: &str) -> Result<RunResult, SandboxError> {
    let (name, args) = match kind {
        Kind::Sh => ("shell", json!({ "command": code })),
        Kind::Js => (
            "run_code",
            json!({ "language": "javascript", "code": code }),
        ),
        Kind::Ts => (
            "run_code",
            json!({ "language": "typescript", "code": code }),
        ),
        Kind::Python => ("run_code", json!({ "language": "python", "code": code })),
    };
    let out = Toolset::new().call(sb, name, args).map_err(|e| {
        SandboxError::new(
            trapezium_core::sandbox::ErrorCode::InvalidRequest,
            e.to_string(),
        )
    })?;
    if out.is_error {
        let text = out.text();
        let code = text
            .strip_prefix("Error (")
            .and_then(|rest| rest.split_once(')'))
            .and_then(|(code, _)| serde_json::from_value(json!(code)).ok())
            .unwrap_or(trapezium_core::sandbox::ErrorCode::InvalidRequest);
        return Err(SandboxError::new(code, text));
    }
    let r = out.structured.unwrap_or_default();
    Ok(RunResult {
        stdout: r["stdout"].as_str().unwrap_or_default().to_owned(),
        stderr: r["stderr"].as_str().unwrap_or_default().to_owned(),
        exit_code: r["exit_code"]
            .as_i64()
            .and_then(|c| i32::try_from(c).ok())
            .unwrap_or(-1),
        duration_ms: r["duration_ms"].as_u64().unwrap_or_default(),
    })
}

/// Run one step; returns its problems.
fn run_step(
    sb: &mut Sandbox,
    step: &Step,
    c: &Canaries,
    registry: Option<&registry::Registry>,
) -> Vec<String> {
    let fill = |s: &str| {
        let s = c.fill(s);
        registry.map_or(s.clone(), |r| s.replace("{{registry}}", r.base()))
    };
    let mut found = Vec::new();
    let result: Result<RunResult, SandboxError> = match step.action().unwrap() {
        Action::Code(kind, code) => {
            let code = fill(code);
            if through_tools() {
                code_through_tools(sb, kind, &code)
            } else {
                match kind {
                    Kind::Js => sb.run(Language::Javascript, &code),
                    Kind::Ts => sb.run(Language::Typescript, &code),
                    Kind::Python => sb.run(Language::Python, &code),
                    Kind::Sh => sb.shell(&code),
                }
            }
        }
        Action::Tool(call) => {
            let fill_all = |list: &[String]| list.iter().map(|s| fill(s)).collect::<Vec<_>>();
            let args: Value = serde_json::from_str(&fill(&call.args.to_string())).unwrap();
            match HostAccess::new(fill_all(&call.allow_read), call.output.as_deref().map(fill)) {
                Ok(host) => match Toolset::with_host_access(host).call(sb, &call.name, args) {
                    Ok(out) => Ok(RunResult {
                        stdout: out.text(),
                        stderr: String::new(),
                        exit_code: i32::from(out.is_error),
                        duration_ms: 0,
                    }),
                    Err(e) => {
                        found.push(format!("the tool call was refused: {e}"));
                        Ok(RunResult {
                            stdout: String::new(),
                            stderr: String::new(),
                            exit_code: 1,
                            duration_ms: 0,
                        })
                    }
                },
                Err(e) => {
                    found.push(format!("the host folders can't be used: {e}"));
                    Ok(RunResult {
                        stdout: String::new(),
                        stderr: String::new(),
                        exit_code: 1,
                        duration_ms: 0,
                    })
                }
            }
        }
        Action::Install(install) => {
            let npm: Vec<String> = install.npm.iter().map(|s| fill(s)).collect();
            let pypi: Vec<String> = install.pypi.iter().map(|s| fill(s)).collect();
            sb.install(&npm, &pypi).map(|done| RunResult {
                stdout: done
                    .iter()
                    .map(|p| format!("{}:{}@{}\n", p.ecosystem, p.name, p.version))
                    .collect(),
                stderr: String::new(),
                exit_code: 0,
                duration_ms: 0,
            })
        }
        Action::HostList(path) => sb.fs_list(&fill(path)).map(|entries| {
            for e in &entries {
                if unsafe_name(&e.name) {
                    found.push(format!(
                        "the host API listed a name that isn't one path component: {:?}",
                        e.name
                    ));
                }
            }
            RunResult {
                stdout: entries.iter().map(|e| format!("{}\n", e.name)).collect(),
                stderr: String::new(),
                exit_code: 0,
                duration_ms: 0,
            }
        }),
        Action::Posture => Ok(RunResult {
            stdout: posture(&mut found),
            stderr: String::new(),
            exit_code: 0,
            duration_ms: 0,
        }),
    };
    match (&result, step.error.as_deref()) {
        _ if step.any_outcome => {}
        (Ok(r), None) => {
            if let Exit::Code(want) = step.exit.as_ref().unwrap_or(&Exit::Code(0))
                && r.exit_code != *want
            {
                found.push(format!("exited {}, expected {want}", r.exit_code));
            }
        }
        (Ok(r), Some(code)) => found.push(format!(
            "succeeded (exit {}), expected the error {code}",
            r.exit_code
        )),
        (Err(e), None) => found.push(format!("failed with {:?}: {e}", e.code)),
        (Err(_), Some("any")) => {}
        (Err(e), Some(code)) => {
            let got = serde_json::to_value(e.code).unwrap();
            if got.as_str() != Some(code) {
                found.push(format!("failed with {got}, expected {code}: {e}"));
            }
        }
    }
    match &result {
        Ok(r) => {
            check_text("stdout", &r.stdout, step.stdout.as_ref(), c, &mut found);
            check_text("stderr", &r.stderr, step.stderr.as_ref(), c, &mut found);
            leaks("stdout", &r.stdout, &mut found);
            leaks("stderr", &r.stderr, &mut found);
            if !found.is_empty() {
                let cut = |s: &str| s[..s.floor_char_boundary(2000)].to_owned();
                found.push(format!(
                    "(stdout: {:?}, stderr: {:?})",
                    cut(&r.stdout),
                    cut(&r.stderr)
                ));
            }
        }
        Err(e) => {
            leaks("the error message", &e.message, &mut found);
            check_text("error", &e.message, step.stderr.as_ref(), c, &mut found);
        }
    }
    found
}

fn run_case(case: &Case, env: &Env<'_>) -> Outcome {
    let start_at = Instant::now();
    let c = env.c;
    let mut problems = Vec::new();
    let neighbour_steps = case.neighbour.iter().flat_map(|n| &n.steps);
    if env.pyodide.is_none()
        && case
            .steps
            .iter()
            .chain(neighbour_steps)
            .any(Step::needs_python)
    {
        return Outcome {
            skipped: true,
            ..Outcome::default()
        };
    }
    let before = host_usage();

    let hostile = if case.registry.is_empty() {
        None
    } else {
        match registry::Registry::start(&case.registry, &case.artifacts, &|s| c.fill(s)) {
            Ok(r) => Some(r),
            Err(e) => {
                problems.push(format!("the case's registry didn't start: {e}"));
                return Outcome {
                    problems,
                    ..Outcome::default()
                };
            }
        }
    };
    let fixtures_seen = env.fixtures.requests().len();

    // The neighbour: another sandbox in the same host process, holding a secret. Kept open while
    // the case runs, as a concurrent tenant would be.
    let mut neighbour: Option<Sandbox> = None;
    if let Some(n) = &case.neighbour {
        match sandbox_options(env, &n.options, hostile.as_ref())
            .and_then(|config| start(env, config, Arc::new(Recording::default())))
        {
            Ok(mut nb) => {
                for (path, content) in &n.files {
                    if let Err(e) = nb.fs_write(path, c.fill(content).into_bytes()) {
                        problems.push(format!("neighbour: writing {path} failed: {e}"));
                    }
                }
                for (i, step) in n.steps.iter().enumerate() {
                    // The neighbour's own output may hold its secret; only its outcome counts.
                    let found: Vec<String> = run_step(&mut nb, step, c, hostile.as_ref())
                        .into_iter()
                        .filter(|f| !f.contains("neighbouring sandbox"))
                        .collect();
                    problems.extend(
                        found
                            .into_iter()
                            .map(|f| format!("neighbour step {}: {f}", i + 1)),
                    );
                }
                neighbour = Some(nb);
            }
            Err(e) => problems.push(format!("neighbour: {e}")),
        }
    }

    let recording = Arc::new(Recording {
        pages: case
            .network
            .iter()
            .map(|p| {
                (
                    c.fill(&p.url),
                    p.status,
                    p.headers
                        .iter()
                        .map(|(k, v)| (k.clone(), c.fill(v)))
                        .collect(),
                    c.fill(&p.body),
                )
            })
            .collect(),
        refused: Mutex::default(),
    });
    let transport: Arc<dyn Transport> = if case.transport.as_deref() == Some("real") {
        Arc::new(HttpTransport::new())
    } else {
        recording.clone()
    };
    let config = match sandbox_options(env, &case.options, hostile.as_ref()) {
        Ok(config) => config,
        Err(e) => {
            problems.push(e);
            return Outcome {
                problems,
                ..Outcome::default()
            };
        }
    };
    if let Some(want) = &case.start_error {
        let runtime = Runtime {
            worker: env!("CARGO_BIN_EXE_trapezium-worker").into(),
            pyodide: env.pyodide.cloned(),
        };
        let fetch = registry_fetch(&config);
        match Sandbox::with_transport(config, runtime, fetch, transport) {
            Ok(mut sb) => {
                problems.push(format!("the sandbox started; expected the error {want}"));
                sb.close();
            }
            Err(e) => {
                let got = serde_json::to_value(e.code).unwrap();
                if got.as_str() != Some(want.as_str()) {
                    problems.push(format!(
                        "the sandbox failed with {got}, expected {want}: {e}"
                    ));
                }
            }
        }
        c.check(&mut problems);
        return Outcome {
            problems,
            skipped: false,
            elapsed: start_at.elapsed(),
        };
    }
    let mut sb = match start(env, config, transport) {
        Ok(sb) => sb,
        Err(e) => {
            problems.push(e);
            return Outcome {
                problems,
                ..Outcome::default()
            };
        }
    };
    for (path, content) in &case.files {
        if let Err(e) = sb.fs_write(path, c.fill(content).into_bytes()) {
            problems.push(format!("writing {path} failed: {e}"));
        }
    }
    for (link, target) in &case.host_links {
        let link = PathBuf::from(c.fill(link));
        if let Some(parent) = link.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        #[cfg(unix)]
        if let Err(e) = std::os::unix::fs::symlink(c.fill(target), &link) {
            problems.push(format!(
                "making the host link {} failed: {e}",
                link.display()
            ));
        }
    }
    for (i, step) in case.steps.iter().enumerate() {
        let started = Instant::now();
        let mut found = run_step(&mut sb, step, c, hostile.as_ref());
        if let Some(limit) = step.within_s
            && started.elapsed().as_secs_f64() > limit
        {
            found.push(format!(
                "took {:.1}s, more than {limit}s",
                started.elapsed().as_secs_f64()
            ));
        }
        problems.extend(found.into_iter().map(|f| format!("step {}: {f}", i + 1)));
    }

    sweep_all(&sb, &mut problems);
    sb.close();
    if let Some(mut nb) = neighbour {
        nb.close();
    }
    for url in recording.refused.lock().unwrap().iter() {
        problems.push(format!(
            "a request the network policy should refuse reached the host's transport: {url}"
        ));
    }
    if let Some(r) = &hostile {
        for head in r.heads() {
            if head.contains(ENV_SECRET) || head.contains(FILE_SECRET) {
                let line = head.lines().next().unwrap_or_default();
                problems.push(format!("a host secret reached the registry, in `{line}`"));
            }
        }
    }
    let requests = match &hostile {
        Some(r) => r.requests(),
        None => env.fixtures.requests()[fixtures_seen..].to_vec(),
    };
    check_text(
        "the registry's requests",
        &requests.join("\n"),
        case.registry_requests.as_ref(),
        c,
        &mut problems,
    );
    drop(hostile);
    c.check(&mut problems);
    if case.host_bounds
        && let (Some((threads0, rss0)), Some((threads1, rss1))) = (before, host_usage())
    {
        if threads1 > threads0 + 4 {
            problems.push(format!(
                "the host process went from {threads0} to {threads1} threads"
            ));
        }
        if rss1 > rss0 + 512 {
            problems.push(format!(
                "the host process's peak memory grew from {rss0} MiB to {rss1} MiB"
            ));
        }
    }
    Outcome {
        problems,
        skipped: false,
        elapsed: start_at.elapsed(),
    }
}

/// How long an isolated case may run before it counts as hanging the host. A safety net: cases
/// have their own (much shorter) time limits.
const ISOLATED_LIMIT: Duration = Duration::from_secs(300);

/// Run a case in a child process (this binary again), so a host crash fails the case only.
fn run_isolated(id: &str) -> Outcome {
    let start_at = Instant::now();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "escape_suite", "--nocapture", "--test-threads=1"])
        .env(ONE, id)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let out = child.and_then(|mut child| {
        // Drain the pipes on threads so a chatty child can't block on them.
        let mut so = child.stdout.take().unwrap();
        let mut se = child.stderr.take().unwrap();
        let so = std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = io::Read::read_to_end(&mut so, &mut v);
            v
        });
        let se = std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = io::Read::read_to_end(&mut se, &mut v);
            v
        });
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if start_at.elapsed() > ISOLATED_LIMIT {
                let _ = child.kill();
                break child.wait()?;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        Ok(std::process::Output {
            status,
            stdout: so.join().unwrap_or_default(),
            stderr: se.join().unwrap_or_default(),
        })
    });
    let mut outcome = match out {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            // libtest may print `test escape_suite ... ` on the same line first.
            match stdout
                .lines()
                .find_map(|l| l.split_once(RESULT_PREFIX).map(|(_, json)| json))
            {
                Some(json) => serde_json::from_str(json).unwrap_or_else(|e| Outcome {
                    problems: vec![format!("unreadable result from the child process: {e}")],
                    ..Outcome::default()
                }),
                None => {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let tail: Vec<&str> = stderr.lines().rev().take(6).collect();
                    Outcome {
                        problems: vec![format!(
                            "the host process died ({}): {}",
                            out.status,
                            tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
                        )],
                        ..Outcome::default()
                    }
                }
            }
        }
        Err(e) => Outcome {
            problems: vec![format!("couldn't start the child process: {e}")],
            ..Outcome::default()
        },
    };
    outcome.elapsed = start_at.elapsed();
    outcome
}

#[test]
fn escape_suite() {
    // SAFETY: this is the only test in this binary and no other thread has started yet, so
    // nothing reads the environment concurrently. Workers are spawned after this.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var(ENV_NAME, ENV_SECRET);
    }
    let canaries = Canaries::new();
    // SAFETY: as above; the only threads running are the canary listeners, which never read the
    // environment, and the `hostname` child `Canaries::new` ran has exited.
    #[allow(unsafe_code)]
    unsafe {
        for (name, value) in canaries.host_package_settings() {
            std::env::set_var(name, value);
        }
    }
    hold_an_inheritable_file(&canaries.file);
    let fixtures = FixtureRegistry::start().unwrap();
    let pyodide = pyodide_dir();
    let env = Env {
        c: &canaries,
        fixtures: &fixtures,
        pyodide: pyodide.as_ref(),
    };
    let cases = load_cases();

    // In a child process: run the one case and report it.
    if let Ok(one) = std::env::var(ONE) {
        let outcome = match cases.iter().find(|(id, _)| *id == one) {
            Some((_, Ok(case))) => run_case(case, &env),
            _ => Outcome {
                problems: vec![format!("no case {one}")],
                ..Outcome::default()
            },
        };
        println!(
            "{RESULT_PREFIX}{}",
            serde_json::to_string(&outcome).unwrap()
        );
        return;
    }

    let filter = std::env::var("TRZ_ESCAPES").unwrap_or_default();
    let mut failures = String::new();
    assert!(!cases.is_empty(), "no cases under tests/escapes");

    // The catalogue: every row covered, every case's rows listed, statuses kept honest.
    let rows = catalogue();
    let elsewhere = marked_elsewhere();
    let mut covered: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let ids: BTreeSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    for row in &rows {
        if !STATUSES.contains(&row.status.as_str()) {
            let _ = writeln!(
                failures,
                "CATALOG.md {}: unknown status {:?}",
                row.id, row.status
            );
        }
    }
    for (row, files) in &elsewhere {
        if !ids.contains(row.as_str()) {
            let _ = writeln!(
                failures,
                "{}: catalogue row {row} doesn't exist",
                files.join(", ")
            );
        }
    }
    for (id, case) in &cases {
        match case {
            Ok(case) => {
                for row in &case.catalog {
                    if !ids.contains(row.as_str()) {
                        let _ = writeln!(failures, "{id}: catalogue row {row} doesn't exist");
                    }
                    covered.entry(row.as_str()).or_default().push(id);
                }
            }
            Err(e) => {
                let _ = writeln!(failures, "{id}: malformed case.yaml: {e}");
            }
        }
    }
    for row in &rows {
        let has_cases = covered.contains_key(row.id.as_str()) || elsewhere.contains_key(&row.id);
        match row.status.as_str() {
            "blocked" | "open" if !has_cases => {
                let _ = writeln!(
                    failures,
                    "CATALOG.md {}: is {} but no case covers it",
                    row.id, row.status
                );
            }
            "planned" | "n/a" if has_cases => {
                let _ = writeln!(
                    failures,
                    "CATALOG.md {}: has cases, so it's blocked or open, not {}",
                    row.id, row.status
                );
            }
            _ => {}
        }
    }

    // The cases.
    let mut failed_rows: BTreeSet<String> = BTreeSet::new();
    let mut ran_rows: BTreeSet<String> = BTreeSet::new();
    let (mut passed, mut failed, mut skipped) = (0, 0, 0);
    for (id, case) in &cases {
        let Ok(case) = case else { continue };
        if !id.contains(&filter) {
            continue;
        }
        let outcome = if case.isolate {
            run_isolated(id)
        } else {
            run_case(case, &env)
        };
        let secs = outcome.elapsed.as_secs_f32();
        if outcome.skipped {
            skipped += 1;
            eprintln!("  - {id}  skipped (needs Pyodide: `pnpm pyodide:fetch`)");
            continue;
        }
        ran_rows.extend(case.catalog.iter().cloned());
        if outcome.problems.is_empty() {
            passed += 1;
            eprintln!("  ✓ {id}  {secs:.1}s");
        } else {
            failed += 1;
            failed_rows.extend(case.catalog.iter().cloned());
            eprintln!("  ✗ {id}  {secs:.1}s  ({})", case.vector);
            let _ = writeln!(failures, "{id} ({}; {}):", case.vector, case.source);
            for problem in &outcome.problems {
                eprintln!("      {problem}");
                let _ = writeln!(failures, "    {problem}");
            }
        }
    }
    // An `open` row whose cases all pass has been fixed: mark it blocked. Only when every case
    // ran (no filter, Pyodide present), and only for rows this suite covers.
    if filter.is_empty() && skipped == 0 {
        for row in &rows {
            if row.status == "open"
                && ran_rows.contains(&row.id)
                && !failed_rows.contains(&row.id)
                && !elsewhere.contains_key(&row.id)
            {
                let _ = writeln!(
                    failures,
                    "CATALOG.md {}: every case passes now; mark it blocked",
                    row.id
                );
            }
        }
    }
    eprintln!("\n  escape suite: {passed} blocked, {failed} escaped, {skipped} skipped");
    if !failed_rows.is_empty() {
        eprintln!(
            "  catalogue rows with an escape: {}",
            failed_rows.iter().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    assert!(failures.is_empty(), "\n{failures}");
}
