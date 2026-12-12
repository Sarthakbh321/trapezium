//! The worker's side of `Sandbox::shell`: run a script on the shell thread, serving its file
//! requests as host calls, its `python` commands with the engine's Pyodide, its `node` commands
//! each in a fresh engine, its `pip` / `npm` installs with the host's installer
//! (`Call::Install`), and `npx` / `npm run` by handing over to the package's command.

use std::rc::Rc;
use std::time::{Duration, Instant};

use trapezium_engine::{Engine, HostCalls, Output};
use trapezium_ipc::{Call, CallError, PythonSetup, Reply, ShellRequest, ShellResult, WorkerMsg};
use trapezium_shell::{
    CommandCall, CommandOutput, Host, Outcome, ShellError, ShellOptions, ShellThread,
};

use crate::IpcHost;

/// Commands the worker runs itself instead of bashkit.
const COMMANDS: &[&str] = &["python", "python3", "pip", "pip3", "npm", "node", "npx"];

/// How guest code reaches the engine's internal helpers.
pub(crate) const INTERNAL: &str = "globalThis[Symbol.for(\"trapezium.internal\")]";

/// The Node version `node --version` and `process.version` report.
const NODE_VERSION: &str = "v22.0.0";

/// Where `npx` installs a package that isn't installed, as npx uses its own cache.
const NPX_PREFIX: &str = "/tmp/npx";

/// `PATH` when the script has none.
const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// `node` options that change nothing here (prefixes).
const NODE_IGNORED: &[&str] = &[
    "--no-warnings",
    "--no-deprecation",
    "--enable-source-maps",
    "--experimental-",
    "--no-experimental-",
    "--max-old-space-size",
    "--max-semi-space-size",
    "--stack-size",
    "--trace-warnings",
    "--trace-uncaught",
    "--trace-deprecation",
    "--unhandled-rejections",
    "--disable-warning",
    "--title",
    "--preserve-symlinks",
    "--input-type=commonjs",
];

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
    stdin: &[u8],
    host: &IpcHost,
    engine: &mut Engine,
    heap_limit: Option<usize>,
    id: u64,
) -> (WorkerMsg, Vec<u8>) {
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
        heap_limit,
        python: &request.python,
        started: false,
        pending: request.python.load.clone(),
        loaded: 0,
        stale: request.python.invalidate_caches,
        untimed: Duration::ZERO,
    };
    let mut result = ShellResult::default();
    let mut cut = (false, false);
    let (stdout, stderr) = match shell.run(&request.script, stdin, &options, &mut served) {
        Ok(output) => {
            result.exit_code = output.exit_code;
            cut = (output.stdout_truncated, output.stderr_truncated);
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
    // The shell keeps output within the limit itself; this is the backstop.
    let limit = options.output_bytes;
    let mut out = Output::default();
    for (bytes, kept, dropped, shell_cut) in [
        (&stdout, &mut out.stdout, &mut out.stdout_dropped, cut.0),
        (&stderr, &mut out.stderr, &mut out.stderr_dropped, cut.1),
    ] {
        let text = String::from_utf8_lossy(bytes);
        let mut end = limit.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        kept.push_str(&text[..end]);
        *dropped = (text.len() - end) as u64;
        // bashkit drops output past the limit itself and only says that it did.
        if shell_cut && *dropped == 0 {
            *dropped = trapezium_ipc::DROPPED_UNKNOWN;
        }
    }
    crate::eval_done(
        id,
        serde_json::to_value(result).map_err(|e| e.to_string()),
        out,
    )
}

/// What the shell thread's requests are served with.
struct Served<'a> {
    host: &'a IpcHost,
    engine: &'a mut Engine,
    /// The JS heap cap for the engines `node` commands start.
    heap_limit: Option<usize>,
    python: &'a PythonSetup,
    /// Python was started during this script.
    started: bool,
    /// Pyodide packages to load before Python next runs: the setup's, then those installs bring.
    pending: Vec<String>,
    /// How many have been loaded.
    loaded: u32,
    /// Python's import caches are behind what is installed.
    stale: bool,
    /// Time spent starting Python and loading its packages, which the time limit doesn't count.
    untimed: Duration,
}

impl Host for Served<'_> {
    fn call(&mut self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError> {
        self.host.call(call, body)
    }

    fn untimed(&self) -> Duration {
        self.untimed
    }

    fn command(&mut self, call: CommandCall) -> Option<Outcome> {
        let name = call.argv.first().map_or("", String::as_str);
        Some(match name {
            "python" | "python3" => {
                if call.argv.get(1).is_some_and(|a| a == "-m")
                    && call.argv.get(2).is_some_and(|a| a == "pip")
                {
                    self.pip(&call.argv[3..], &call.cwd).into()
                } else {
                    self.python(&call).into()
                }
            }
            "pip" | "pip3" => self.pip(&call.argv[1..], &call.cwd).into(),
            "npm" => self.npm(&call),
            "npx" => self.npx(&call.argv[1..], &call),
            "node" => self.node(&call).into(),
            _ => failed(127, &format!("{name}: command not found\n")).into(),
        })
    }
}

impl Served<'_> {
    /// Run `f` (starting Python, loading its packages) off the clock: the time limit doesn't count
    /// it, as it doesn't when Python starts outside a script. The host caps that time.
    fn untimed<T>(&mut self, f: impl FnOnce(&mut Engine) -> T) -> T {
        self.host.notify(&WorkerMsg::Untimed { on: true });
        let start = Instant::now();
        let result = f(self.engine);
        self.untimed = self.untimed.saturating_add(start.elapsed());
        self.host.notify(&WorkerMsg::Untimed { on: false });
        result
    }

    fn python(&mut self, call: &CommandCall) -> CommandOutput {
        let name = &call.argv[0];
        if let Some(why) = &self.python.unavailable {
            return failed(127, &format!("{name}: {why}\n"));
        }
        if let Some(options) = self.python.start.as_ref().filter(|_| !self.started) {
            let script = format!("{INTERNAL}.startPython({options})");
            let started = self.untimed(|engine| engine.eval("[python-start].js", script));
            let _ = self.engine.take_output();
            if let Err(e) = started {
                return failed(1, &format!("{name}: Python failed to start: {e}\n"));
            }
            self.started = true;
        }
        if !self.pending.is_empty() {
            let names = serde_json::Value::from(self.pending.clone());
            let script = format!("{INTERNAL}.loadPackages({names})");
            let loaded = self.untimed(|engine| engine.eval("[python-load].js", script));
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

    /// `npm install`, `npm run` (and `test`, `start`...), `npm exec`.
    fn npm(&mut self, call: &CommandCall) -> Outcome {
        let args = &call.argv[1..];
        match args.first().map(String::as_str) {
            Some("install" | "i" | "add" | "ci") => self.npm_install(args, &call.cwd).into(),
            Some("--version" | "-v") => ok("10.0.0 (trapezium sandbox)\n".to_owned()).into(),
            Some("run" | "run-script" | "rum" | "urn") => match args.get(1) {
                Some(script) => self.npm_run(script, &args[2..], call),
                None => self.npm_list_scripts(&call.cwd).into(),
            },
            Some(script @ ("test" | "t" | "tst" | "start" | "stop" | "restart")) => {
                let script = match script {
                    "t" | "tst" => "test",
                    other => other,
                };
                self.npm_run(script, &args[1..], call)
            }
            Some("exec" | "x") => self.npx(&args[1..], call),
            Some(other) => failed(
                1,
                &format!(
                    "npm: `npm {other}` isn't supported in the sandbox (install, run, test, start, \
                     exec are)\n"
                ),
            )
            .into(),
            None => failed(1, "npm: give a command (install, run, test, exec)\n").into(),
        }
    }

    /// `npm install|i|add [package ...]`, or the dependencies in `package.json` with no names.
    fn npm_install(&mut self, args: &[String], cwd: &str) -> CommandOutput {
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

    /// `npm run <script> [-- args]`: the script from the nearest `package.json`, with its `pre` and
    /// `post` scripts, run by the shell in the package's directory with `node_modules/.bin` on
    /// `PATH`.
    fn npm_run(&mut self, script: &str, args: &[String], call: &CommandCall) -> Outcome {
        let Some((dir, json)) = self.package_json_above(&call.cwd) else {
            return failed(
                1,
                &format!(
                    "npm ERR! Could not read package.json in {} or above\n",
                    call.cwd
                ),
            )
            .into();
        };
        let scripts = json.get("scripts").and_then(serde_json::Value::as_object);
        let get = |name: &str| {
            scripts
                .and_then(|s| s.get(name))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let Some(body) = get(script) else {
            return failed(1, &format!("npm ERR! Missing script: \"{script}\"\n")).into();
        };
        let extra: Vec<&String> = args.iter().skip_while(|a| *a == "--").collect();
        let mut main = body;
        for arg in extra {
            main.push(' ');
            main.push_str(&shell_quote(arg));
        }
        let mut line = Vec::new();
        line.extend(get(&format!("pre{script}")));
        line.push(main);
        line.extend(get(&format!("post{script}")));
        let field = |key: &str| {
            json.get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Outcome::Run {
            argv: vec!["bash".into(), "-c".into(), line.join(" && ")],
            env: vec![
                ("PATH".into(), bin_path(&dir, call)),
                ("npm_lifecycle_event".into(), script.to_owned()),
                ("npm_package_name".into(), field("name")),
                ("npm_package_version".into(), field("version")),
                ("INIT_CWD".into(), call.cwd.clone()),
            ],
            cwd: Some(dir),
        }
    }

    /// `npm run` with no script: the scripts in the nearest `package.json`.
    fn npm_list_scripts(&self, cwd: &str) -> CommandOutput {
        let Some((_, json)) = self.package_json_above(cwd) else {
            return failed(1, "npm ERR! no package.json\n");
        };
        let mut out = String::new();
        if let Some(scripts) = json.get("scripts").and_then(serde_json::Value::as_object) {
            for (name, body) in scripts {
                out.push_str(&format!(
                    "  {name}\n    {}\n",
                    body.as_str().unwrap_or_default()
                ));
            }
        }
        ok(out)
    }

    /// `npx [-y] [-p pkg] <command> [args]` (and `npm exec`): the package's command from
    /// `node_modules/.bin` here or above, installing the package first (into its own prefix, as
    /// npx does) if it isn't installed.
    fn npx(&mut self, args: &[String], call: &CommandCall) -> Outcome {
        let mut packages = Vec::new();
        let mut install = true;
        let mut rest = args.iter();
        let mut command = None;
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "-y" | "--yes" | "-q" | "--quiet" | "--" => {}
                "--no" | "--no-install" => install = false,
                "-p" | "--package" => match rest.next() {
                    Some(p) => packages.push(p.clone()),
                    None => return failed(1, "npx: --package needs a package\n").into(),
                },
                "-c" | "--call" => match rest.next() {
                    Some(line) => {
                        return Outcome::Run {
                            argv: vec!["bash".into(), "-c".into(), line.clone()],
                            env: vec![("PATH".into(), bin_path(&call.cwd, call))],
                            cwd: None,
                        };
                    }
                    None => return failed(1, "npx: --call needs a command\n").into(),
                },
                a if a.starts_with("--package=") => packages.push(a[10..].to_owned()),
                a if a.starts_with('-') => {
                    return failed(1, &format!("npx: the option {a} isn't supported\n")).into();
                }
                a => {
                    command = Some(a.to_owned());
                    break;
                }
            }
        }
        let Some(spec) = command else {
            return failed(1, "npx: give a command to run\n").into();
        };
        let bin = bin_name(&spec);
        let args: Vec<String> = rest.cloned().collect();
        let run = |dir: &str| Outcome::Run {
            argv: std::iter::once(format!("{dir}/node_modules/.bin/{bin}"))
                .chain(args.iter().cloned())
                .collect(),
            env: vec![("PATH".into(), bin_path(dir, call))],
            cwd: None,
        };
        if packages.is_empty()
            && let Some(dir) =
                ancestors(&call.cwd).find(|d| self.is_file(&format!("{d}/node_modules/.bin/{bin}")))
        {
            return run(&dir);
        }
        if !install {
            return failed(1, &format!("npx: {bin}: not installed (--no-install)\n")).into();
        }
        if packages.is_empty() {
            packages.push(spec.clone());
        }
        let installed = self.install(&packages, &[], NPX_PREFIX, false, |_, _| String::new());
        if installed.exit_code != 0 {
            return installed.into();
        }
        if self.is_file(&format!("{NPX_PREFIX}/node_modules/.bin/{bin}")) {
            run(NPX_PREFIX)
        } else {
            failed(
                1,
                &format!("npx: {} has no command named {bin}\n", packages.join(", ")),
            )
            .into()
        }
    }

    /// `node [options] [script.js | -e code | -p code | -] [args]`, each run in a fresh engine
    /// (a new process, in Node's terms): its own `process.argv`, environment, working directory,
    /// stdin and module cache.
    fn node(&mut self, call: &CommandCall) -> CommandOutput {
        let args = &call.argv[1..];
        let mut eval: Option<(String, bool)> = None;
        let mut module = false;
        let mut script = None;
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            i += 1;
            match arg {
                "-v" | "--version" => return ok(format!("{NODE_VERSION}\n")),
                "-e" | "--eval" | "-p" | "--print" | "-pe" => {
                    let Some(code) = args.get(i) else {
                        return failed(9, &format!("node: {arg} requires an argument\n"));
                    };
                    i += 1;
                    eval = Some((code.clone(), !matches!(arg, "-e" | "--eval")));
                    break;
                }
                "--input-type=module" => module = true,
                "--" => {
                    script = args.get(i).cloned();
                    i += 1;
                    break;
                }
                a if NODE_IGNORED.iter().any(|p| a.starts_with(p)) => {}
                "-" => {
                    script = Some("-".to_owned());
                    break;
                }
                a if a.starts_with('-') => {
                    return failed(
                        9,
                        &format!("node: the option {a} isn't supported in the sandbox\n"),
                    );
                }
                a => {
                    script = Some(a.to_owned());
                    break;
                }
            }
        }
        let rest = &args[i.min(args.len())..];
        let mut stdin = String::from_utf8_lossy(&call.stdin).into_owned();
        // What to run: a file, or code (from -e/-p or stdin) as CommonJS or an ES module.
        let (main, code) = match (eval, script.as_deref()) {
            (Some(code), _) => (None, Some(code)),
            (None, Some("-") | None) => {
                if script.is_none() && stdin.is_empty() {
                    return failed(
                        9,
                        "node: the REPL isn't available in the sandbox; give a script, -e or stdin\n",
                    );
                }
                (None, Some((std::mem::take(&mut stdin), false)))
            }
            (None, Some(file)) => {
                let referrer = format!("{}/", call.cwd.trim_end_matches('/'));
                let path = normalize(&if file.starts_with('/') {
                    file.to_owned()
                } else {
                    format!("{referrer}{file}")
                });
                match self.host.call(
                    Call::Resolve {
                        specifier: path.clone(),
                        referrer,
                        mode: trapezium_ipc::ResolveMode::Require,
                    },
                    &[],
                ) {
                    Ok((Reply::Resolved { path }, _)) if !path.starts_with("node:") => {
                        (Some(path), None)
                    }
                    _ => {
                        return failed(
                            1,
                            &format!(
                                "node: Error: Cannot find module '{path}'\n  code: 'MODULE_NOT_FOUND'\n"
                            ),
                        );
                    }
                }
            }
        };
        let native_tsc = main.as_deref().is_some_and(|path| self.is_native_tsc(path));
        let mut argv = vec!["/usr/local/bin/node".to_owned()];
        argv.extend(main.clone());
        argv.extend(rest.iter().cloned());

        let mut engine =
            match Engine::with_heap_limit(self.host.clone(), self.host.clone(), self.heap_limit) {
                Ok(engine) => engine,
                Err(e) => return failed(1, &format!("node: failed to start: {e}\n")),
            };
        engine.set_processes(Rc::new(self.host.clone()));
        let setup = serde_json::json!({
            "argv": argv,
            "env": call.env,
            "cwd": call.cwd,
            "stdin": stdin,
        });
        let started = engine.eval(
            "[node-start].js",
            format!("{INTERNAL}.startProcess({{ ...{setup}, stdin: new TextEncoder().encode({setup}.stdin) }})"),
        );
        if let Err(e) = started {
            return failed(1, &format!("node: failed to start: {e}\n"));
        }
        let ran = match (main, code) {
            (Some(path), _) => {
                let main = serde_json::Value::from(path.clone());
                engine
                    .eval("[node-main].js", format!("{INTERNAL}.setMain({main})"))
                    .and_then(|_| engine.run_module(&path))
            }
            (None, Some((code, print))) if module && !print => engine.run_code(
                &format!("{}/[eval1].mjs", call.cwd.trim_end_matches('/')),
                code,
            ),
            (None, Some((code, print))) => {
                let code = serde_json::Value::from(code);
                let dir = serde_json::Value::from(call.cwd.clone());
                engine
                    .eval(
                        "[eval].js",
                        format!(
                            "(() => {{ const v = {INTERNAL}.evalCommonJs({code}, {dir}); if ({print}) console.log(v); }})()"
                        ),
                    )
                    .and_then(|_| engine.run_event_loop())
            }
            (None, None) => Ok(()),
        };
        let mut out = engine.take_output();
        if engine.out_of_memory() {
            out.stderr.push_str(
                "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory\n",
            );
            return CommandOutput {
                stdout: out.stdout.into_bytes(),
                stderr: out.stderr.into_bytes(),
                exit_code: 134,
            };
        }
        let failed_run = ran.is_err();
        let exited = engine
            .eval("[node-exit].js", format!("{INTERNAL}.hasExited()"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let exit_code = engine
            .eval(
                "[node-exit].js",
                format!("{INTERNAL}.exitCode({failed_run})"),
            )
            .ok()
            .and_then(|v| v.as_i64())
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or(1);
        let late = engine.take_output();
        out.stdout.push_str(&late.stdout);
        out.stderr.push_str(&late.stderr);
        if let (Err(e), false) = (&ran, exited) {
            if !out.stderr.is_empty() && !out.stderr.ends_with('\n') {
                out.stderr.push('\n');
            }
            out.stderr.push_str(&format!("{e}\n"));
        }
        if exit_code != 0 && native_tsc {
            out.stderr.push_str(
                "node: TypeScript 7's tsc runs a native binary, which can't run in the sandbox. \
                 Install TypeScript 6, the last JavaScript compiler: npm install -D typescript@6\n",
            );
        }
        CommandOutput {
            stdout: out.stdout.into_bytes(),
            stderr: out.stderr.into_bytes(),
            exit_code,
        }
    }

    /// Whether `path` is in a `typescript` package of version 7 or later, whose `tsc` only starts
    /// a native binary.
    fn is_native_tsc(&self, path: &str) -> bool {
        let Some(i) = path.rfind("/node_modules/typescript/") else {
            return false;
        };
        let dir = &path[..i + "/node_modules/typescript".len()];
        self.read_text(dir, "package.json")
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|j| {
                j.get("version")?
                    .as_str()?
                    .split('.')
                    .next()?
                    .parse::<u32>()
                    .ok()
            })
            .is_some_and(|major| major >= 7)
    }

    /// The nearest `package.json` at or above `cwd`: its directory and contents.
    fn package_json_above(&self, cwd: &str) -> Option<(String, serde_json::Value)> {
        ancestors(cwd).find_map(|dir| {
            let text = self.read_text(&dir, "package.json").ok()?;
            Some((dir, serde_json::from_str(&text).ok()?))
        })
    }

    fn is_file(&self, path: &str) -> bool {
        matches!(
            self.host.call(
                Call::Stat {
                    path: path.to_owned()
                },
                &[]
            ),
            Ok((
                Reply::Stat {
                    file_kind: trapezium_ipc::FileKind::File,
                    ..
                },
                _
            ))
        )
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

/// An absolute path with `.` and `..` resolved.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    format!("/{}", parts.join("/"))
}

/// `dir` and each directory above it.
fn ancestors(dir: &str) -> impl Iterator<Item = String> {
    let mut next = Some(dir.trim_end_matches('/').to_owned());
    std::iter::from_fn(move || {
        let dir = next.take()?;
        next = match dir.rfind('/') {
            Some(0) if dir.len() > 1 => Some("/".to_owned()),
            Some(i) if i > 0 => Some(dir[..i].to_owned()),
            _ => None,
        };
        Some(if dir.is_empty() { "/".to_owned() } else { dir })
    })
}

/// `PATH` for a package's commands: each `node_modules/.bin` from `dir` up, then the script's.
fn bin_path(dir: &str, call: &CommandCall) -> String {
    let mut path: Vec<String> = ancestors(dir)
        .map(|d| format!("{}/node_modules/.bin", d.trim_end_matches('/')))
        .collect();
    path.push(
        call.env
            .get("PATH")
            .cloned()
            .unwrap_or_else(|| DEFAULT_PATH.to_owned()),
    );
    path.join(":")
}

/// The command a package spec names: `tsc@5` is `tsc`, `@scope/tool@1` is `tool`.
fn bin_name(spec: &str) -> String {
    let name = match spec.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').map_or(scoped, |(_, n)| n),
        None => spec,
    };
    name.split('@').next().unwrap_or(name).to_owned()
}

/// `s` as one shell word.
fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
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

    #[test]
    fn package_commands_and_paths() {
        assert_eq!(bin_name("tsc"), "tsc");
        assert_eq!(bin_name("tsc@5.4"), "tsc");
        assert_eq!(bin_name("@scope/tool@1"), "tool");
        assert_eq!(
            ancestors("/w/a/b").collect::<Vec<_>>(),
            ["/w/a/b", "/w/a", "/w", "/"]
        );
        assert_eq!(ancestors("/").collect::<Vec<_>>(), ["/"]);
        assert_eq!(normalize("/w/sub/../a/./b.js"), "/w/a/b.js");
        assert_eq!(normalize("/../x"), "/x");
        assert_eq!(shell_quote("--watch=false"), "--watch=false");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
    }
}
