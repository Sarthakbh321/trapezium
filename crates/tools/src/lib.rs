//! The agent tools: what an agent can do with a sandbox, defined once for every integration
//! ([ADR 0036](https://trapezium-sandbox.github.io/docs-dev/docs/decisions/0036-agent-tools-and-mcp-server)).
//!
//! A [`Toolset`] lists the tools ([`ToolSpec`]: name, description, input and output schemas) and
//! runs a call on a [`Sandbox`], returning a [`ToolOutput`]. It knows nothing about MCP or any agent
//! framework: the MCP server (`trapezium-mcp`) and the framework adapters only translate specs and
//! outputs into their own types.
//!
//! The tools work on the sandbox's files. Two of them touch the host's disk, and exist only when the
//! host allows it ([`HostAccess`]): `import_file` reads from allowed folders, `save_file` writes to
//! one output folder.

#![forbid(unsafe_code)]

mod content;
pub mod envelope;
mod host;
mod output;
mod spec;
mod tools;

use serde_json::Value;
use trapezium_core::config::Config;
use trapezium_core::sandbox::Sandbox;

pub use host::{HostAccess, HostAccessError};
pub use output::{Content, ToolOutput};
pub use spec::{Annotations, ToolSpec};

/// The MIME type for a sandbox path, by its extension (`application/octet-stream` when unknown).
#[must_use]
pub fn mime_type(path: &str) -> String {
    content::mime_type(path)
}

/// Standard base64, as tool outputs carry binary data.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    content::encode(bytes)
}

/// Why a call couldn't start. A tool that ran and failed (a missing file, a timeout) is a
/// [`ToolOutput`] with `is_error`, so the model sees what happened; these are the caller's mistakes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CallError {
    /// No tool has this name, or it isn't available with this configuration.
    #[error("there is no tool named {0:?}")]
    UnknownTool(String),
    /// The arguments don't match the tool's input schema.
    #[error("invalid arguments for {tool}: {message}")]
    InvalidArguments { tool: String, message: String },
}

/// The tools for one sandbox configuration and one host access policy.
#[derive(Debug, Clone, Default)]
pub struct Toolset {
    host: HostAccess,
}

impl Toolset {
    /// Tools that only touch the sandbox: no host folders.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Tools with access to host folders: `import_file` when `host` has folders to read from,
    /// `save_file` when it has an output folder.
    #[must_use]
    pub fn with_host_access(host: HostAccess) -> Self {
        Self { host }
    }

    /// The tools available for a sandbox with this configuration, in a stable order. Descriptions
    /// mention what the configuration changes (working directory, network, time limit).
    #[must_use]
    pub fn specs(&self, config: &Config) -> Vec<ToolSpec> {
        tools::specs(&tools::Context {
            config,
            host: &self.host,
        })
    }

    /// Run the tool `name` with `args` (a JSON object) on `sandbox`.
    ///
    /// # Errors
    ///
    /// [`CallError::UnknownTool`] or [`CallError::InvalidArguments`]. Failures of the tool itself are
    /// a [`ToolOutput`] with `is_error` set.
    pub fn call(
        &self,
        sandbox: &mut Sandbox,
        name: &str,
        args: Value,
    ) -> Result<ToolOutput, CallError> {
        let config = sandbox.config().clone();
        let ctx = tools::Context {
            config: &config,
            host: &self.host,
        };
        tools::call(&ctx, sandbox, name, args)
    }
}
