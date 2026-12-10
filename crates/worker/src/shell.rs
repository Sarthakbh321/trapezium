//! The worker's side of `Sandbox::shell`: run a script on the shell thread, serving its file
//! requests as host calls and its `python` commands with the engine's Pyodide.

use std::time::Duration;

use trapezium_engine::{Engine, HostCalls};
use trapezium_ipc::{Call, CallError, PythonSetup, Reply, ShellRequest, ShellResult, WorkerMsg};
use trapezium_shell::{CommandCall, CommandOutput, Host, ShellError, ShellOptions, ShellThread};

use crate::IpcHost;

/// Commands the worker runs itself instead of bashkit.
const COMMANDS: &[&str] = &["python", "python3", "pip", "pip3", "npm", "node", "npx"];

/// How guest code reaches the engine's internal helpers.
const INTERNAL: &str = "globalThis[Symbol.for(\"trapezium.internal\")]";

/// Run one [`ShellRequest`]; the reply for the host.
pub(crate) fn run(
    shell: &ShellThread,
    request: &ShellRequest,
    host: &IpcHost,
    engine: &mut Engine,
    id: u64,
) -> WorkerMsg {
    let options = ShellOptions {
        cwd: request.cwd.clone(),
        env: request.env.clone(),
        commands: COMMANDS.iter().map(|c| (*c).to_owned()).collect(),
        timeout: Duration::from_millis(request.timeout_ms),
        output_bytes: usize::try_from(request.output_bytes).unwrap_or(usize::MAX),
        fixed_epoch: request.fixed_epoch,
    };
    let mut served = Served {
        host,
        engine,
        python: &request.python,
        started: false,
        ready: false,
    };
    let mut result = ShellResult::default();
    let (stdout, stderr) = match shell.run(&request.script, &options, &mut served) {
        Ok(output) => {
            result.exit_code = output.exit_code;
            (output.stdout, output.stderr)
        }
        Err(ShellError::Timeout(_)) => {
            result.timed_out = true;
            result.exit_code = 124;
            (Vec::new(), Vec::new())
        }
        Err(e @ (ShellError::Stopped | ShellError::Internal(_))) => {
            result.failed = true;
            result.exit_code = 1;
            (Vec::new(), format!("{e}\n").into_bytes())
        }
    };
    result.python_started = served.started;
    result.python_ready = served.ready;
    WorkerMsg::EvalDone {
        id,
        result: serde_json::to_value(result).map_err(|e| e.to_string()),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}

/// What the shell thread's requests are served with.
struct Served<'a> {
    host: &'a IpcHost,
    engine: &'a mut Engine,
    python: &'a PythonSetup,
    /// Python was started during this script.
    started: bool,
    /// The setup's packages are loaded and the import caches fresh.
    ready: bool,
}

impl Host for Served<'_> {
    fn call(&mut self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError> {
        self.host.call(call, body)
    }

    fn command(&mut self, call: CommandCall) -> Option<CommandOutput> {
        let name = call.argv.first().map_or("", String::as_str);
        Some(match name {
            "python" | "python3" => self.python(&call),
            "pip" | "pip3" | "npm" => failed(
                1,
                &format!(
                    "{name}: installing from the shell isn't supported yet; use the sandbox's \
                     install()\n"
                ),
            ),
            _ => failed(
                127,
                &format!(
                    "{name}: running JavaScript from the shell isn't supported yet; use run_js / \
                     runJs\n"
                ),
            ),
        })
    }
}

impl Served<'_> {
    fn python(&mut self, call: &CommandCall) -> CommandOutput {
        if let Some(why) = &self.python.unavailable {
            return failed(127, &format!("{}: {why}\n", call.argv[0]));
        }
        if let Some(options) = self.python.start.as_ref().filter(|_| !self.started) {
            let script = format!("{INTERNAL}.startPython({options})");
            let started = self.engine.eval("[python-start].js", script);
            let _ = self.engine.take_output();
            if let Err(e) = started {
                return failed(
                    1,
                    &format!("{}: Python failed to start: {e}\n", call.argv[0]),
                );
            }
            self.started = true;
        }
        let mut invalidate = false;
        if !self.ready {
            if !self.python.load.is_empty() {
                let names = serde_json::Value::from(self.python.load.clone());
                let loaded = self.engine.eval(
                    "[python-load].js",
                    format!("{INTERNAL}.loadPackages({names})"),
                );
                let _ = self.engine.take_output();
                if let Err(e) = loaded {
                    return failed(
                        1,
                        &format!("{}: loading packages failed: {e}\n", call.argv[0]),
                    );
                }
            }
            invalidate = self.python.invalidate_caches;
            self.ready = true;
        }
        let request = serde_json::json!({
            "argv": call.argv,
            "stdin": String::from_utf8_lossy(&call.stdin),
            "cwd": call.cwd,
            "env": call.env,
        });
        let script =
            format!("{INTERNAL}.runPythonCommand({request}, {{ invalidateCaches: {invalidate} }})");
        let result = self.engine.eval("[python-command].js", script);
        let out = self.engine.take_output();
        let (exit_code, stderr) = match result {
            Ok(value) => (
                value
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .unwrap_or(1),
                out.stderr,
            ),
            Err(e) => {
                let mut stderr = out.stderr;
                if !stderr.is_empty() && !stderr.ends_with('\n') {
                    stderr.push('\n');
                }
                stderr.push_str(&format!("{e}\n"));
                (1, stderr)
            }
        };
        CommandOutput {
            stdout: out.stdout.into_bytes(),
            stderr: stderr.into_bytes(),
            exit_code,
        }
    }
}

fn failed(exit_code: i32, stderr: &str) -> CommandOutput {
    CommandOutput {
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
        exit_code,
    }
}
