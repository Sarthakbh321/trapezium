//! The tools. Each is a [`Tool`]: typed arguments and output (their schemas are generated from the
//! types), a description written for the model, and a call on the sandbox.

mod files;
mod host_files;
mod run;

use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use trapezium_core::config::{Config, NetworkMode};
use trapezium_core::sandbox::{Sandbox, SandboxError};

use crate::spec::schema_of;
use crate::{Annotations, CallError, Content, HostAccess, ToolOutput, ToolSpec};

/// What a tool knows about where it runs.
pub(crate) struct Context<'a> {
    pub config: &'a Config,
    pub host: &'a HostAccess,
}

impl Context<'_> {
    pub fn cwd(&self) -> &str {
        &self.config.fs.cwd
    }

    /// One sentence on guest network access, for descriptions.
    pub fn network(&self) -> String {
        match self.config.network.mode {
            NetworkMode::Off => "Code in the sandbox has no network access.".to_owned(),
            NetworkMode::Allowlist => format!(
                "Code in the sandbox can reach only these hosts: {}.",
                self.config.network.allow.join(", ")
            ),
            NetworkMode::On => "Code in the sandbox can reach public hosts.".to_owned(),
        }
    }

    /// One sentence on package installs, for descriptions.
    pub fn installs(&self) -> &'static str {
        if self.config.packages.install {
            "`pip install` and `npm install` work (the sandbox installs from the package registries \
             itself, even when code has no network access)."
        } else {
            "Installing packages is turned off."
        }
    }

    pub fn open_world(&self) -> bool {
        self.config.network.mode != NetworkMode::Off
    }
}

/// A successful call: content for the model and the typed result.
pub(crate) struct Done<O> {
    pub content: Vec<Content>,
    pub output: O,
}

/// A call that ran and failed.
pub(crate) enum Failure {
    Sandbox(SandboxError),
    /// A refusal or a problem with the request, in words for the model.
    Message(String),
}

impl From<SandboxError> for Failure {
    fn from(e: SandboxError) -> Self {
        Self::Sandbox(e)
    }
}

impl Failure {
    fn into_output(self) -> ToolOutput {
        match self {
            Self::Sandbox(e) => {
                let code = serde_json::to_value(e.code)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                ToolOutput::error(format!("Error ({code}): {}", e.message))
            }
            Self::Message(m) => ToolOutput::error(format!("Error: {m}")),
        }
    }
}

pub(crate) trait Tool {
    const NAME: &'static str;
    const TITLE: &'static str;
    type Args: DeserializeOwned + JsonSchema;
    type Output: Serialize + JsonSchema;

    fn available(_ctx: &Context<'_>) -> bool {
        true
    }
    fn description(ctx: &Context<'_>) -> String;
    fn annotations(ctx: &Context<'_>) -> Annotations;
    fn call(
        ctx: &Context<'_>,
        sandbox: &mut Sandbox,
        args: Self::Args,
    ) -> Result<Done<Self::Output>, Failure>;
}

fn spec<T: Tool>(ctx: &Context<'_>) -> ToolSpec {
    ToolSpec {
        name: T::NAME,
        title: T::TITLE,
        description: T::description(ctx),
        input_schema: schema_of::<T::Args>(),
        output_schema: schema_of::<T::Output>(),
        annotations: T::annotations(ctx),
    }
}

fn run<T: Tool>(
    ctx: &Context<'_>,
    sandbox: &mut Sandbox,
    args: Value,
) -> Result<ToolOutput, CallError> {
    // A client may send no arguments for a tool whose arguments are all optional.
    let args = if args.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        args
    };
    let args: T::Args = serde_json::from_value(args).map_err(|e| CallError::InvalidArguments {
        tool: T::NAME.to_owned(),
        message: e.to_string(),
    })?;
    Ok(match T::call(ctx, sandbox, args) {
        Ok(done) => ToolOutput {
            content: done.content,
            structured: serde_json::to_value(done.output).ok(),
            is_error: false,
        },
        Err(failure) => failure.into_output(),
    })
}

/// The tools, in the order agents see them.
macro_rules! toolset {
    ($($tool:ty),* $(,)?) => {
        pub(crate) fn specs(ctx: &Context<'_>) -> Vec<ToolSpec> {
            let mut specs = Vec::new();
            $(if <$tool>::available(ctx) {
                specs.push(spec::<$tool>(ctx));
            })*
            specs
        }

        pub(crate) fn call(
            ctx: &Context<'_>,
            sandbox: &mut Sandbox,
            name: &str,
            args: Value,
        ) -> Result<ToolOutput, CallError> {
            $(if name == <$tool>::NAME && <$tool>::available(ctx) {
                return run::<$tool>(ctx, sandbox, args);
            })*
            Err(CallError::UnknownTool(name.to_owned()))
        }
    };
}

toolset!(
    run::Shell,
    run::RunCode,
    files::ReadFile,
    files::WriteFile,
    host_files::ImportFile,
    host_files::SaveFile,
);
