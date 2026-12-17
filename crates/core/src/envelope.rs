//! The JSON boundary shared by every binding.
//!
//! Each function takes and returns JSON strings (plus raw bytes for file contents), so the Python
//! and Node bindings are one-line wrappers and can't drift apart. Results are `{"ok": …}` or
//! `{"error": {"kind", "code", "path", "message"}}`, where `kind` is `config` (a rejected option;
//! the code is a [`config::ErrorCode`]) or `sandbox` (a [`crate::sandbox::ErrorCode`]).

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config;
use crate::net::{HandlerTransport, HttpRequest, HttpResponse};
use crate::sandbox::{ErrorCode, Language, Runtime, Sandbox, SandboxError, registry_fetch};

/// Resolve sandbox options (a JSON object) into the effective config.
#[must_use]
pub fn resolve_config(options_json: &str) -> String {
    match config::resolve(options_json) {
        Ok(config) => ok(&config),
        Err(err) => to_json(&json!({ "error": err })),
    }
}

/// A binding's network handler, in JSON: called with a request (`{"method", "url", "headers":
/// [[name, value], ...]}`), its body and what's left of the run's time limit; returns a response
/// (`{"status", "status_text"?, "headers"?}`) and its body, or an error message for the guest. It
/// answers guest requests in place of the network, and only those the network policy permits
/// ([`HandlerTransport`]).
pub type NetworkHandler =
    Arc<dyn Fn(&str, &[u8], Option<Duration>) -> Result<(String, Vec<u8>), String> + Send + Sync>;

#[derive(Serialize)]
struct HandlerRequest<'a> {
    method: &'a str,
    url: &'a str,
    headers: &'a [(String, String)],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandlerResponse {
    status: u16,
    #[serde(default)]
    status_text: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
}

/// Counts the network handler calls in progress, until dropped.
struct Answering(Arc<AtomicUsize>);

impl Answering {
    fn start(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `answering` counts the handler's calls in progress, so the sandbox's [`Handle`] can refuse
/// calls from the handler instead of deadlocking on them.
fn handler_transport(handler: NetworkHandler, answering: Arc<AtomicUsize>) -> HandlerTransport {
    HandlerTransport::new(Arc::new(move |request: &HttpRequest, timeout| {
        let head = serde_json::to_string(&HandlerRequest {
            method: &request.method,
            url: &request.url,
            headers: &request.headers,
        })
        .map_err(|e| e.to_string())?;
        let (json, body) = {
            let _answering = Answering::start(&answering);
            handler(&head, &request.body, timeout)?
        };
        let response: HandlerResponse = serde_json::from_str(&json)
            .map_err(|e| format!("the network handler's response is invalid: {e}"))?;
        Ok(HttpResponse {
            status: response.status,
            status_text: response.status_text,
            url: request.url.clone(),
            headers: response.headers,
            body,
        })
    }))
}

/// Create a sandbox from options (a JSON object). `package_dir` is the binding's installed package
/// directory, where the runtime (worker binary, Pyodide) is found ([`Runtime::locate`]).
///
/// # Errors
///
/// The error envelope, as JSON: a rejected option (`kind: "config"`) or a sandbox error.
pub fn sandbox_create(options_json: &str, package_dir: Option<&str>) -> Result<Sandbox, String> {
    sandbox_create_with(options_json, package_dir, None)
}

/// [`sandbox_create`], with a [`NetworkHandler`] answering guest requests in place of the network.
///
/// # Errors
///
/// As [`sandbox_create`].
pub fn sandbox_create_with(
    options_json: &str,
    package_dir: Option<&str>,
    handler: Option<NetworkHandler>,
) -> Result<Sandbox, String> {
    create(options_json, package_dir, handler, &Arc::default())
}

fn create(
    options_json: &str,
    package_dir: Option<&str>,
    handler: Option<NetworkHandler>,
    answering: &Arc<AtomicUsize>,
) -> Result<Sandbox, String> {
    let config = config::resolve(options_json)
        .map_err(|err| to_json(&json!({ "error": { "kind": "config", "code": err.code, "path": err.path, "message": err.message } })))?;
    Runtime::locate(package_dir.map(Path::new))
        .and_then(|runtime| match handler {
            None => Sandbox::new(config, runtime),
            Some(handler) => {
                let fetch = registry_fetch(&config);
                Sandbox::with_transport(
                    config,
                    runtime,
                    fetch,
                    Arc::new(handler_transport(handler, Arc::clone(answering))),
                )
            }
        })
        .map_err(|e| sandbox_error(&e))
}

/// A sandbox slot a binding owns: [`Handle::open`] once, then [`Handle::call`] from any thread.
/// Calls are serialized; a run holds the sandbox until it finishes. While a run waits for the
/// network handler, calls fail at once with `busy`: they would wait for the run, and if they come
/// from the handler, the run waits for them.
#[derive(Debug, Default)]
pub struct Handle {
    sandbox: Mutex<Option<Sandbox>>,
    /// Network handler calls in progress.
    answering: Arc<AtomicUsize>,
}

impl Handle {
    /// Create the sandbox ([`sandbox_create`]). Returns `{"ok": null}` or the error envelope.
    pub fn open(&self, options_json: &str, package_dir: Option<&str>) -> String {
        self.open_with(options_json, package_dir, None)
    }

    /// [`Handle::open`], with a [`NetworkHandler`] answering guest requests in place of the network.
    pub fn open_with(
        &self,
        options_json: &str,
        package_dir: Option<&str>,
        handler: Option<NetworkHandler>,
    ) -> String {
        match create(options_json, package_dir, handler, &self.answering) {
            Ok(sb) => {
                *self.sandbox.lock().unwrap_or_else(PoisonError::into_inner) = Some(sb);
                ok(&())
            }
            Err(json) => json,
        }
    }

    /// Run one operation ([`sandbox_call`]). Before `open` succeeds, every call fails as `closed`.
    pub fn call(&self, op: &str, args_json: &str, data: Vec<u8>) -> CallOutput {
        self.with_sandbox(|sb| sandbox_call(sb, op, args_json, data))
            .unwrap_or_else(|json| CallOutput {
                json,
                data: Vec::new(),
            })
    }

    /// Run `f` on the sandbox, serialized with every other call, for layers over the core (the
    /// agent tools).
    ///
    /// # Errors
    ///
    /// The error envelope, as JSON: `busy` while a run waits for the network handler, `closed`
    /// before `open` succeeds or after `close`.
    pub fn with_sandbox<T>(&self, f: impl FnOnce(&mut Sandbox) -> T) -> Result<T, String> {
        if self.answering.load(Ordering::SeqCst) > 0 {
            return Err(sandbox_error(&SandboxError::new(
                ErrorCode::Busy,
                "the sandbox is waiting for its network handler; a handler can't call back \
                 into its own sandbox",
            )));
        }
        let mut slot = self.sandbox.lock().unwrap_or_else(PoisonError::into_inner);
        match slot.as_mut() {
            Some(sb) => Ok(f(sb)),
            None => Err(sandbox_error(&SandboxError::new(
                ErrorCode::Closed,
                "the sandbox is closed",
            ))),
        }
    }
}

/// What [`sandbox_call`] returns: the JSON envelope, and the bytes of a file for `fs.read`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CallOutput {
    pub json: String,
    pub data: Vec<u8>,
}

/// Run one sandbox operation. `args_json` is a JSON object; `data` is the file contents for
/// `fs.write`.
///
/// | `op` | args | `ok` |
/// |---|---|---|
/// | `run` | `language` (`python`, `javascript`, `typescript`), `code` | `{stdout, stderr, exit_code, duration_ms}` |
/// | `install` | `npm?`, `pypi?` (lists of specs) | `[{ecosystem, name, version}]` |
/// | `fs.read` | `path` | `null`, bytes in [`CallOutput::data`] |
/// | `fs.write` | `path`, bytes in `data` | `null` |
/// | `fs.list` | `path` | `[{name, kind, size}]` |
/// | `fs.stat` | `path` | `{kind, size, modified_ms}` |
/// | `fs.exists` | `path` | `bool` |
/// | `fs.mkdir` | `path` | `null` |
/// | `fs.remove` | `path`, `recursive?` | `null` |
/// | `fs.rename` | `from`, `to` | `null` |
/// | `info` | | `{config, lockdown}` |
/// | `close` | | `null` |
#[must_use]
pub fn sandbox_call(sb: &mut Sandbox, op: &str, args_json: &str, data: Vec<u8>) -> CallOutput {
    match dispatch(sb, op, args_json, data) {
        Ok((value, data)) => CallOutput {
            json: to_json(&json!({ "ok": value })),
            data,
        },
        Err(e) => CallOutput {
            json: sandbox_error(&e),
            data: Vec::new(),
        },
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    language: Language,
    code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShellArgs {
    script: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallArgs {
    #[serde(default)]
    npm: Vec<String>,
    #[serde(default)]
    pypi: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveArgs {
    path: String,
    #[serde(default)]
    recursive: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameArgs {
    from: String,
    to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

type Done = (serde_json::Value, Vec<u8>);

fn dispatch(sb: &mut Sandbox, op: &str, args: &str, data: Vec<u8>) -> Result<Done, SandboxError> {
    fn value<T: Serialize>(v: T) -> Result<Done, SandboxError> {
        serde_json::to_value(v)
            .map(|v| (v, Vec::new()))
            .map_err(|e| SandboxError::new(ErrorCode::InvalidRequest, e.to_string()))
    }
    match op {
        "run" => {
            let a: RunArgs = parse(op, args)?;
            value(sb.run(a.language, &a.code)?)
        }
        "shell" => value(sb.shell(&parse::<ShellArgs>(op, args)?.script)?),
        "install" => {
            let a: InstallArgs = parse(op, args)?;
            value(sb.install(&a.npm, &a.pypi)?)
        }
        "fs.read" => {
            let a: PathArgs = parse(op, args)?;
            Ok((serde_json::Value::Null, sb.fs_read(&a.path)?))
        }
        "fs.write" => {
            let a: PathArgs = parse(op, args)?;
            value(sb.fs_write(&a.path, data)?)
        }
        "fs.list" => value(sb.fs_list(&parse::<PathArgs>(op, args)?.path)?),
        "fs.stat" => value(sb.fs_stat(&parse::<PathArgs>(op, args)?.path)?),
        "fs.exists" => value(sb.fs_exists(&parse::<PathArgs>(op, args)?.path)?),
        "fs.mkdir" => value(sb.fs_mkdir(&parse::<PathArgs>(op, args)?.path)?),
        "fs.remove" => {
            let a: RemoveArgs = parse(op, args)?;
            value(sb.fs_remove(&a.path, a.recursive)?)
        }
        "fs.rename" => {
            let a: RenameArgs = parse(op, args)?;
            value(sb.fs_rename(&a.from, &a.to)?)
        }
        "info" => {
            parse::<NoArgs>(op, args)?;
            let lockdown = sb.lockdown()?.clone();
            value(json!({ "config": sb.config(), "lockdown": lockdown }))
        }
        "close" => {
            parse::<NoArgs>(op, args)?;
            sb.close();
            value(())
        }
        _ => Err(SandboxError::new(
            ErrorCode::InvalidRequest,
            format!("unknown operation {op:?}"),
        )),
    }
}

fn parse<T: DeserializeOwned>(op: &str, args: &str) -> Result<T, SandboxError> {
    serde_json::from_str(args).map_err(|e| {
        SandboxError::new(
            ErrorCode::InvalidRequest,
            format!("bad arguments for {op}: {e}"),
        )
    })
}

/// A sandbox error as the error envelope (`kind: "sandbox"`), in JSON.
#[must_use]
pub fn sandbox_error(e: &SandboxError) -> String {
    to_json(
        &json!({ "error": { "kind": "sandbox", "code": e.code, "path": e.path, "message": e.message } }),
    )
}

fn ok<T: Serialize>(value: &T) -> String {
    to_json(&json!({ "ok": value }))
}

fn to_json(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|e| {
        format!(r#"{{"error":{{"kind":"sandbox","code":"internal","path":"","message":"{e}"}}}}"#)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ok_envelope() {
        let out: serde_json::Value = serde_json::from_str(&resolve_config("{}")).unwrap();
        assert_eq!(out["ok"]["limits"]["timeout_s"], 60);
    }

    #[test]
    fn error_envelope() {
        let out: serde_json::Value =
            serde_json::from_str(&resolve_config(r#"{"limits":{"timeout":1}}"#)).unwrap();
        assert_eq!(out["error"]["code"], "unknown_key");
        assert_eq!(out["error"]["path"], "limits.timeout");
    }
}
