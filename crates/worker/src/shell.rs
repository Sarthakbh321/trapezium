//! The worker's side of `Sandbox::shell`: run a script on the shell thread, serving its file
//! requests as host calls, its `python` commands with the engine's Pyodide, and its `pip` /
//! `npm` installs with the host's installer (`Call::Install`).

use std::time::Duration;

use trapezium_engine::{Engine, HostCalls};
use trapezium_ipc::{Call, CallError, PythonSetup, Reply, ShellRequest, ShellResult, WorkerMsg};
use trapezium_shell::{CommandCall, CommandOutput, Host, ShellError, ShellOptions, ShellThread};

use crate::IpcHost;

/// Commands the worker runs itself instead of bashkit.
const COMMANDS: &[&str] = &["python", "python3", "pip", "pip3", "npm", "node", "npx"];

/// How guest code reaches the engine's internal helpers.
const INTERNAL: &str = "globalThis[Symbol.for(\"trapezium.internal\")]";

/// `pip install` options that change nothing here.
const PIP_IGNORED: &[&str] = &[
    "-q",
    "--quiet",
    "--user",
    "--no-cache-dir",
    "--break-system-packages",
    "--disable-pip-version-check",
    "--no-input",
    "--no-warn-script-location",
];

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
        pending: request.python.load.clone(),
        loaded: 0,
        stale: request.python.invalidate_caches,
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
    result.python_loaded = served.loaded;
    result.python_fresh = !served.stale;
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
    /// Pyodide packages to load before Python next runs: the setup's, then those installs bring.
    pending: Vec<String>,
    /// How many have been loaded.
    loaded: u32,
    /// Python's import caches are behind what is installed.
    stale: bool,
}

impl Host for Served<'_> {
    fn call(&mut self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError> {
        self.host.call(call, body)
    }

    fn command(&mut self, call: CommandCall) -> Option<CommandOutput> {
        let name = call.argv.first().map_or("", String::as_str);
        Some(match name {
            "python" | "python3" => {
                if call.argv.get(1).is_some_and(|a| a == "-m")
                    && call.argv.get(2).is_some_and(|a| a == "pip")
                {
                    self.pip(&call.argv[3..], &call.cwd)
                } else {
                    self.python(&call)
                }
            }
            "pip" | "pip3" => self.pip(&call.argv[1..], &call.cwd),
            "npm" => self.npm(&call.argv[1..], &call.cwd),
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
        let name = &call.argv[0];
        if let Some(why) = &self.python.unavailable {
            return failed(127, &format!("{name}: {why}\n"));
        }
        if let Some(options) = self.python.start.as_ref().filter(|_| !self.started) {
            let script = format!("{INTERNAL}.startPython({options})");
            let started = self.engine.eval("[python-start].js", script);
            let _ = self.engine.take_output();
            if let Err(e) = started {
                return failed(1, &format!("{name}: Python failed to start: {e}\n"));
            }
            self.started = true;
        }
        if !self.pending.is_empty() {
            let names = serde_json::Value::from(self.pending.clone());
            let loaded = self.engine.eval(
                "[python-load].js",
                format!("{INTERNAL}.loadPackages({names})"),
            );
            let _ = self.engine.take_output();
            if let Err(e) = loaded {
                return failed(1, &format!("{name}: loading packages failed: {e}\n"));
            }
            self.loaded += u32::try_from(self.pending.len()).unwrap_or(u32::MAX);
            self.pending.clear();
        }
        let request = serde_json::json!({
            "argv": call.argv,
            "stdin": String::from_utf8_lossy(&call.stdin),
            "cwd": call.cwd,
            "env": call.env,
        });
        let script = format!(
            "{INTERNAL}.runPythonCommand({request}, {{ invalidateCaches: {} }})",
            self.stale
        );
        self.stale = false;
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

    /// `pip install [-r file] [requirement ...]`.
    fn pip(&mut self, args: &[String], cwd: &str) -> CommandOutput {
        match args.first().map(String::as_str) {
            Some("install") => {}
            Some("--version" | "-V") => return ok("pip (trapezium sandbox)\n".to_owned()),
            _ => return failed(1, "pip: only `pip install` is supported in the sandbox\n"),
        }
        let mut specs = Vec::new();
        let mut upgrade = false;
        let mut rest = args[1..].iter();
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "-U" | "--upgrade" => upgrade = true,
                "-r" | "--requirement" => {
                    let Some(file) = rest.next() else {
                        return failed(2, "pip: -r needs a file\n");
                    };
                    match self.read_text(cwd, file) {
                        Ok(text) => specs.extend(requirements(&text)),
                        Err(e) => {
                            return failed(
                                1,
                                &format!("ERROR: Could not open requirements file {file}: {e}\n"),
                            );
                        }
                    }
                }
                a if PIP_IGNORED.contains(&a) => {}
                a if a.starts_with('-') => {
                    return failed(2, &format!("pip: the option {a} isn't supported\n"));
                }
                spec => specs.push(spec.to_owned()),
            }
        }
        if specs.is_empty() {
            return failed(
                1,
                "ERROR: You must give at least one requirement to install\n",
            );
        }
        self.install(&[], &specs, cwd, upgrade, |packages, satisfied| {
            let mut out: String = satisfied
                .iter()
                .map(|s| format!("Requirement already satisfied: {s}\n"))
                .collect();
            if !packages.is_empty() {
                out.push_str(&format!("Successfully installed {}\n", packages.join(" ")));
            }
            out
        })
    }

    /// `npm install|i|add [package ...]`, or the dependencies in `package.json` with no names.
    fn npm(&mut self, args: &[String], cwd: &str) -> CommandOutput {
        match args.first().map(String::as_str) {
            Some("install" | "i" | "add" | "ci") => {}
            Some("--version" | "-v") => return ok("10.0.0 (trapezium sandbox)\n".to_owned()),
            _ => {
                return failed(
                    1,
                    "npm: only `npm install` is supported in the sandbox (no scripts or `npm run`)\n",
                );
            }
        }
        let mut specs: Vec<String> = args[1..]
            .iter()
            .filter(|a| !a.starts_with('-'))
            .cloned()
            .collect();
        if specs.is_empty() {
            match self
                .read_text(cwd, "package.json")
                .map(|t| package_json(&t))
            {
                Ok(Ok(deps)) => specs = deps,
                Ok(Err(e)) => return failed(1, &format!("npm ERR! package.json: {e}\n")),
                Err(e) => return failed(1, &format!("npm ERR! no package.json: {e}\n")),
            }
            if specs.is_empty() {
                return ok("up to date, no dependencies\n".to_owned());
            }
        }
        self.install(&specs, &[], cwd, false, |packages, _| {
            if packages.is_empty() {
                "up to date\n".to_owned()
            } else {
                format!("added {} packages\n", packages.len())
            }
        })
    }

    fn install(
        &mut self,
        npm: &[String],
        pypi: &[String],
        cwd: &str,
        upgrade: bool,
        summary: impl FnOnce(&[String], &[String]) -> String,
    ) -> CommandOutput {
        let call = Call::Install {
            npm: npm.to_vec(),
            pypi: pypi.to_vec(),
            cwd: cwd.to_owned(),
            upgrade,
        };
        match self.host.call(call, &[]) {
            Ok((
                Reply::Installed {
                    packages,
                    satisfied,
                    load,
                    refresh,
                    error: None,
                },
                _,
            )) => {
                self.pending.extend(load);
                self.stale |= refresh;
                ok(summary(&packages, &satisfied))
            }
            Ok((Reply::Installed { error: Some(e), .. }, _)) => failed(1, &format!("ERROR: {e}\n")),
            Ok((other, _)) => failed(1, &format!("install: unexpected reply {other:?}\n")),
            Err(e) => failed(1, &format!("install: {}\n", e.message)),
        }
    }

    fn read_text(&self, cwd: &str, file: &str) -> Result<String, String> {
        let path = if file.starts_with('/') {
            file.to_owned()
        } else {
            format!("{}/{file}", cwd.trim_end_matches('/'))
        };
        match self.host.call(Call::ReadFile { path }, &[]) {
            Ok((Reply::File {}, bytes)) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Ok((other, _)) => Err(format!("unexpected reply {other:?}")),
            Err(e) => Err(e.message),
        }
    }
}

/// The requirements in a requirements file: comments, blank lines and options dropped.
fn requirements(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split(" #").next().unwrap_or("").trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('-'))
        .map(str::to_owned)
        .collect()
}

/// `name@range` for each of `dependencies` and `devDependencies`.
fn package_json(text: &str) -> Result<Vec<String>, String> {
    let json: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut specs = Vec::new();
    for key in ["dependencies", "devDependencies"] {
        if let Some(deps) = json.get(key).and_then(serde_json::Value::as_object) {
            for (name, range) in deps {
                match range.as_str() {
                    Some(range) => specs.push(format!("{name}@{range}")),
                    None => return Err(format!("{key}.{name} isn't a version range")),
                }
            }
        }
    }
    Ok(specs)
}

fn ok(stdout: String) -> CommandOutput {
    CommandOutput {
        stdout: stdout.into_bytes(),
        stderr: Vec::new(),
        exit_code: 0,
    }
}

fn failed(exit_code: i32, stderr: &str) -> CommandOutput {
    CommandOutput {
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
        exit_code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements_files_and_package_json_give_specs() {
        assert_eq!(
            requirements("# deps\nrich>=13  # pretty\n\n-r other.txt\ntabulate\n"),
            ["rich>=13", "tabulate"]
        );
        assert_eq!(
            package_json(r#"{"dependencies":{"zod":"^3"},"devDependencies":{"vitest":"1"}}"#),
            Ok(vec!["zod@^3".to_owned(), "vitest@1".to_owned()])
        );
        assert!(package_json(r#"{"dependencies":{"x":1}}"#).is_err());
        assert!(package_json("nope").is_err());
    }
}
