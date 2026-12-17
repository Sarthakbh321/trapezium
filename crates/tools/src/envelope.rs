//! The tools in JSON, for the bindings: like `trapezium_core::envelope`, every function takes and
//! returns JSON strings, so the Python and Node tools APIs are thin wrappers and can't drift apart.
//!
//! `host_json` is the host access: `{"allow_read": ["dir", ...], "output": "dir" | null}`, both
//! optional. Results are `{"ok": ...}` or the error envelope.

use serde::Deserialize;
use serde_json::{Value, json};
use trapezium_core::envelope::{Handle, sandbox_error};
use trapezium_core::sandbox::{ErrorCode, SandboxError};

use crate::{CallError, HostAccess, Toolset};

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    #[serde(default)]
    allow_read: Vec<String>,
    #[serde(default)]
    output: Option<String>,
}

fn toolset(host_json: &str) -> Result<Toolset, String> {
    let host: Host = if host_json.trim().is_empty() {
        Host::default()
    } else {
        serde_json::from_str(host_json).map_err(|e| invalid(&format!("bad host access: {e}")))?
    };
    let access = HostAccess::new(&host.allow_read, host.output.as_ref()).map_err(|e| {
        json!({ "error": { "kind": "config", "code": "invalid_value", "path": "", "message": e.to_string() } })
            .to_string()
    })?;
    Ok(Toolset::with_host_access(access))
}

fn invalid(message: &str) -> String {
    sandbox_error(&SandboxError::new(ErrorCode::InvalidRequest, message))
}

/// The tools for the sandbox in `handle`: `{"ok": [ToolSpec, ...]}`.
#[must_use]
pub fn specs(handle: &Handle, host_json: &str) -> String {
    let tools = match toolset(host_json) {
        Ok(tools) => tools,
        Err(json) => return json,
    };
    handle
        .with_sandbox(|sb| json!({ "ok": tools.specs(sb.config()) }).to_string())
        .unwrap_or_else(|json| json)
}

/// Call the tool `name` with `args_json` (an object) on the sandbox in `handle`:
/// `{"ok": ToolOutput}`. Arguments that don't match the tool's schema are an output with
/// `is_error`, as in MCP, so a model can fix them; an unknown tool is `invalid_request`.
#[must_use]
pub fn call(handle: &Handle, name: &str, args_json: &str, host_json: &str) -> String {
    let tools = match toolset(host_json) {
        Ok(tools) => tools,
        Err(json) => return json,
    };
    let args: Value = match serde_json::from_str(args_json) {
        Ok(args) => args,
        Err(e) => return invalid(&format!("tool arguments must be JSON: {e}")),
    };
    handle
        .with_sandbox(|sb| match tools.call(sb, name, args) {
            Ok(output) => json!({ "ok": output }).to_string(),
            Err(e @ CallError::InvalidArguments { .. }) => {
                json!({ "ok": crate::ToolOutput::error(e.to_string()) }).to_string()
            }
            Err(e @ CallError::UnknownTool(_)) => invalid(&e.to_string()),
        })
        .unwrap_or_else(|json| json)
}
