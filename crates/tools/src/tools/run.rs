//! `shell` and `run_code`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use trapezium_core::sandbox::{Language, RunResult, Sandbox};

use super::{Context, Done, Failure, Tool};
use crate::{Annotations, Content};

/// What a command or a piece of code printed, and how it ended.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct RunOutput {
    /// Standard output. Long output is cut, with a marker.
    pub stdout: String,
    /// Standard error: error messages and tracebacks.
    pub stderr: String,
    /// 0 for success. A failing command or an exception gives a nonzero code.
    pub exit_code: i32,
    /// How long it ran, in milliseconds.
    pub duration_ms: u64,
}

impl From<RunResult> for RunOutput {
    fn from(r: RunResult) -> Self {
        Self {
            stdout: r.stdout,
            stderr: r.stderr,
            exit_code: r.exit_code,
            duration_ms: r.duration_ms,
        }
    }
}

/// The text the model reads for a run.
fn report(output: &RunOutput) -> String {
    let mut text = format!("exit code {}", output.exit_code);
    if !output.stdout.is_empty() {
        text.push_str("\n--- stdout ---\n");
        text.push_str(output.stdout.trim_end_matches('\n'));
    }
    if !output.stderr.is_empty() {
        text.push_str("\n--- stderr ---\n");
        text.push_str(output.stderr.trim_end_matches('\n'));
    }
    if output.stdout.is_empty() && output.stderr.is_empty() {
        text.push_str(" (no output)");
    }
    text
}

fn done(result: RunResult) -> Done<RunOutput> {
    let output = RunOutput::from(result);
    Done {
        content: vec![Content::Text {
            text: report(&output),
        }],
        output,
    }
}

pub(crate) struct Shell;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShellArgs {
    /// The command or script to run, as you would type it in bash. Several lines, pipes,
    /// redirects and heredocs all work.
    pub command: String,
}

impl Tool for Shell {
    const NAME: &'static str = "shell";
    const TITLE: &'static str = "Run a shell command";
    type Args = ShellArgs;
    type Output = RunOutput;

    fn description(ctx: &Context<'_>) -> String {
        format!(
            "Run a shell command in the sandbox and get its output and exit code. The shell works \
             like bash: pipes, redirects, heredocs, variables, loops and functions, with grep, sed, \
             awk, jq, find, sort, head, tail, wc, zip, unzip and about 150 other commands. `python` \
             and `node` run in the sandbox's own runtimes. {installs} It starts in {cwd}; the \
             current directory, variables and files carry over to the next call. {network} The \
             sandbox is isolated from the user's computer: it can't see the user's files, and \
             programs built for other machines (native binaries) can't run. Each call may run for \
             {timeout} seconds.",
            installs = ctx.installs(),
            cwd = ctx.cwd(),
            network = ctx.network(),
            timeout = ctx.config.limits.timeout_s,
        )
    }

    fn annotations(ctx: &Context<'_>) -> Annotations {
        Annotations {
            read_only: false,
            destructive: true,
            idempotent: false,
            open_world: ctx.open_world(),
        }
    }

    fn call(
        _ctx: &Context<'_>,
        sandbox: &mut Sandbox,
        args: ShellArgs,
    ) -> Result<Done<RunOutput>, Failure> {
        Ok(done(sandbox.shell(&args.command)?))
    }
}

pub(crate) struct RunCode;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CodeLanguage {
    Python,
    Javascript,
    Typescript,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunCodeArgs {
    /// The language of `code`.
    pub language: CodeLanguage,
    /// The program to run. Print what you want to see: only standard output and standard error
    /// come back.
    pub code: String,
}

impl Tool for RunCode {
    const NAME: &'static str = "run_code";
    const TITLE: &'static str = "Run code";
    type Args = RunCodeArgs;
    type Output = RunOutput;

    fn description(ctx: &Context<'_>) -> String {
        let r = &ctx.config.runtimes;
        let mut langs = Vec::new();
        if r.python.enabled {
            langs.push(
                "Python (CPython on Pyodide, with top-level `await`; variables, imports and functions \
                 stay defined between calls, like a notebook)",
            );
        }
        if r.javascript.enabled {
            langs.push(
                "JavaScript or TypeScript (each call is a new ES module with Node's APIs and \
                 top-level `await`; its variables don't carry over, files do)",
            );
        }
        format!(
            "Run a program in the sandbox and get what it printed. Languages: {langs}. Code runs in \
             {cwd} and sees the same files as the shell. Packages installed with `pip install` or \
             `npm install` in the shell can be imported. {network} Each call may run for {timeout} \
             seconds; if it runs longer it is stopped: files are kept, variables defined in earlier calls are \
             lost.",
            langs = langs.join("; "),
            cwd = ctx.cwd(),
            network = ctx.network(),
            timeout = ctx.config.limits.timeout_s,
        )
    }

    fn annotations(ctx: &Context<'_>) -> Annotations {
        Annotations {
            read_only: false,
            destructive: true,
            idempotent: false,
            open_world: ctx.open_world(),
        }
    }

    fn call(
        _ctx: &Context<'_>,
        sandbox: &mut Sandbox,
        args: RunCodeArgs,
    ) -> Result<Done<RunOutput>, Failure> {
        let language = match args.language {
            CodeLanguage::Python => Language::Python,
            CodeLanguage::Javascript => Language::Javascript,
            CodeLanguage::Typescript => Language::Typescript,
        };
        Ok(done(sandbox.run(language, &args.code)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str, stderr: &str, exit_code: i32) -> RunOutput {
        RunOutput {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code,
            duration_ms: 3,
        }
    }

    #[test]
    fn reports_show_only_what_was_printed() {
        assert_eq!(report(&output("", "", 0)), "exit code 0 (no output)");
        assert_eq!(
            report(&output("hi\n", "", 0)),
            "exit code 0\n--- stdout ---\nhi"
        );
        assert_eq!(
            report(&output("", "boom\n", 1)),
            "exit code 1\n--- stderr ---\nboom"
        );
        assert_eq!(
            report(&output("a\n", "b\n", 2)),
            "exit code 2\n--- stdout ---\na\n--- stderr ---\nb"
        );
    }
}
