//! The MCP server: the agent tools of `trapezium-tools` over the Model Context Protocol, on rmcp,
//! the official Rust SDK ([ADR 0036](https://trapezium-sandbox.github.io/docs-dev/docs/decisions/0036-agent-tools-and-mcp-server)).
//!
//! One server serves one connection and owns one sandbox. Sandbox files are also resources
//! (`trapezium:///workspace/...`), and the files a tool reads or writes come back as resource links.
//! Both packages start it as `trapezium mcp` through [`cli::main`].

#![forbid(unsafe_code)]

pub mod cli;
mod convert;

use std::sync::{Arc, Mutex, PoisonError};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation,
    ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use trapezium_core::sandbox::{FileKind, Sandbox};
use trapezium_tools::{CallError, ToolSpec, Toolset};

/// Resources larger than this aren't returned whole.
const RESOURCE_LIMIT: u64 = 16 * 1024 * 1024;
/// At most this many files are listed as resources.
const RESOURCE_LIST_LIMIT: usize = 200;

/// The MCP server for one sandbox.
#[derive(Clone)]
pub struct Server {
    sandbox: Arc<Mutex<Sandbox>>,
    tools: Arc<Toolset>,
    specs: Arc<Vec<ToolSpec>>,
    cwd: String,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("cwd", &self.cwd)
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Serve `sandbox` with `tools`.
    #[must_use]
    pub fn new(sandbox: Sandbox, tools: Toolset) -> Self {
        let specs = tools.specs(sandbox.config());
        let cwd = sandbox.config().fs.cwd.clone();
        Self {
            sandbox: Arc::new(Mutex::new(sandbox)),
            tools: Arc::new(tools),
            specs: Arc::new(specs),
            cwd,
        }
    }

    /// Run `f` on the sandbox on a blocking thread: sandbox calls wait for the worker. Calls are
    /// serialized, one at a time, in the order they arrive.
    async fn with_sandbox<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Sandbox) -> T + Send + 'static,
    ) -> Result<T, McpError> {
        let sandbox = Arc::clone(&self.sandbox);
        tokio::task::spawn_blocking(move || {
            let mut sandbox = sandbox.lock().unwrap_or_else(PoisonError::into_inner);
            f(&mut sandbox)
        })
        .await
        .map_err(|e| McpError::internal_error(format!("the sandbox call failed: {e}"), None))
    }

    fn instructions(&self) -> String {
        format!(
            "A sandbox for running code: a shell, Python and JavaScript/TypeScript, with its own \
             files in {cwd}. It is isolated from the user's computer. Files and installed packages \
             stay for this whole session. Use `shell` for commands and `pip install` / `npm \
             install`, `run_code` for programs, and `read_file` / `write_file` for files. Read \
             images you create (charts, diagrams) with `read_file` to look at them.",
            cwd = self.cwd
        )
    }
}

/// Build one of rmcp's types from its MCP JSON: they are `non_exhaustive`, and the JSON is what the
/// spec defines.
fn wire<T: DeserializeOwned>(value: Value) -> Result<T, McpError> {
    serde_json::from_value(value)
        .map_err(|e| McpError::internal_error(format!("invalid MCP message: {e}"), None))
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut implementation = Implementation::new("trapezium", trapezium_core::VERSION);
        implementation.title = Some("Trapezium sandbox".to_owned());
        implementation.website_url = Some("https://trapezium-sandbox.github.io".to_owned());
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(implementation)
        .with_instructions(self.instructions())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tools: Vec<Value> = self.specs.iter().map(convert::tool).collect();
        wire(json!({ "tools": tools }))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.to_string();
        let args = request.arguments.map_or(Value::Null, Value::Object);
        let tools = Arc::clone(&self.tools);
        let outcome = self
            .with_sandbox(move |sb| tools.call(sb, &name, args))
            .await?;
        let result = match outcome {
            Ok(output) => convert::result(&output),
            // Unknown tools are protocol errors; bad arguments go back to the model to fix.
            Err(CallError::UnknownTool(name)) => {
                return Err(McpError::invalid_params(
                    format!("there is no tool named {name:?}"),
                    None,
                ));
            }
            Err(e @ CallError::InvalidArguments { .. }) => convert::error_result(&e.to_string()),
        };
        Ok(wire::<CallToolResult>(result)?.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let cwd = self.cwd.clone();
        let files = self.with_sandbox(move |sb| top_files(sb, &cwd)).await?;
        wire(json!({ "resources": files }))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        wire(json!({
            "resourceTemplates": [{
                "uriTemplate": format!("{}{{+path}}", convert::SCHEME),
                "name": "Sandbox files",
                "title": "Sandbox files",
                "description": "Any file in the sandbox, by absolute path, such as \
                    trapezium:///workspace/report.csv",
            }],
        }))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let uri = request.uri;
        let Some(path) = convert::path_of(&uri).map(str::to_owned) else {
            return Err(McpError::invalid_params(
                format!("{uri} isn't a sandbox file URI (trapezium:///path)"),
                None,
            ));
        };
        let contents = self
            .with_sandbox(move |sb| read_contents(sb, &path))
            .await?
            .map_err(|message| McpError::resource_not_found(message, None))?;
        Ok(wire::<ReadResourceResult>(json!({ "contents": [contents] }))?.into())
    }
}

/// The files directly in the working directory, as resources.
fn top_files(sb: &Sandbox, cwd: &str) -> Vec<Value> {
    let Ok(entries) = sb.fs_list(cwd) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter(|e| e.kind == FileKind::File)
        .take(RESOURCE_LIST_LIMIT)
        .map(|e| {
            let path = format!("{}/{}", cwd.trim_end_matches('/'), e.name);
            json!({
                "uri": convert::uri(&path),
                "name": e.name,
                "mimeType": mime(&path),
                "size": e.size,
            })
        })
        .collect()
}

/// One sandbox file as resource contents: text if it is UTF-8, else base64.
fn read_contents(sb: &Sandbox, path: &str) -> Result<Value, String> {
    let stat = sb.fs_stat(path).map_err(|e| e.message)?;
    if stat.kind == FileKind::Directory {
        return Err(format!("{path} is a folder"));
    }
    if stat.size > RESOURCE_LIMIT {
        return Err(format!(
            "{path} is {} bytes; resources over {RESOURCE_LIMIT} bytes aren't returned",
            stat.size
        ));
    }
    let bytes = sb.fs_read(path).map_err(|e| e.message)?;
    let uri = convert::uri(path);
    let mime = mime(path);
    Ok(match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => json!({ "uri": uri, "mimeType": mime, "text": text }),
        Ok(text) => json!({ "uri": uri, "mimeType": mime, "blob": encode(text.as_bytes()) }),
        Err(e) => json!({ "uri": uri, "mimeType": mime, "blob": encode(e.as_bytes()) }),
    })
}

fn mime(path: &str) -> String {
    trapezium_tools::mime_type(path)
}

fn encode(bytes: &[u8]) -> String {
    trapezium_tools::base64_encode(bytes)
}
