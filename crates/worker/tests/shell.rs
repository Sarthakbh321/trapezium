//! `Sandbox::shell` end to end: bashkit in a real worker (locked down) over the sandbox's
//! files, with `python` in the worker's Pyodide. Python tests need Pyodide (`pnpm pyodide:fetch`
//! or `TRZ_PYODIDE_DIR`) and are skipped without.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;

use pretty_assertions::assert_eq;
use serde_json::json;
use trapezium_core::config;
use trapezium_core::sandbox::{ErrorCode, Language, RunResult, Runtime, Sandbox};
use trapezium_pkg::HttpFetch;
use trapezium_testkit::registry::FixtureRegistry;

fn pyodide_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("TRZ_PYODIDE_DIR") {
        return Some(dir.into());
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pyodide/314.0.8");
    if dir.join("pyodide.asm.wasm").exists() {
        Some(dir)
    } else {
        eprintln!("skipped: run `pnpm pyodide:fetch` (or set TRZ_PYODIDE_DIR)");
        None
    }
}

fn sandbox(pyodide: Option<PathBuf>, extra: serde_json::Value) -> Sandbox {
    let mut options = json!({ "deterministic": true });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    if let (Some(a), Some(b)) = (options.as_object_mut(), extra.as_object()) {
        for (k, v) in b {
            a.insert(k.clone(), v.clone());
        }
    }
    let runtime = Runtime {
        worker: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        pyodide,
    };
    Sandbox::new(config::resolve(&options.to_string()).unwrap(), runtime).unwrap()
}

fn sh(sb: &mut Sandbox, script: &str) -> RunResult {
    let r = sb.shell(script).unwrap();
    eprintln!("$ {script}\n{}{}[{}]", r.stdout, r.stderr, r.exit_code);
    r
}

/// Nested scripts are parsed off the shell's own thread, on a thread started before the lockdown
/// (a locked-down worker can't start one). Run more than once: the thread must stay.
#[test]
fn nested_scripts_run_in_the_locked_down_worker() {
    let mut sb = sandbox(None, json!({}));
    for _ in 0..2 {
        let r = sh(
            &mut sb,
            "bash -c 'echo a' && sh -c 'echo b' && eval 'echo c' && echo 'echo d' > s.sh && source s.sh",
        );
        assert_eq!(r.stdout, "a\nb\nc\nd\n", "{}", r.stderr);
    }
}

#[test]
fn scripts_work_on_the_sandbox_files() {
    let mut sb = sandbox(None, json!({}));
    sb.fs_write(
        "app.log",
        b"t INFO start\nt ERROR db timeout\nt ERROR disk full\nt ERROR db timeout\n".to_vec(),
    )
    .unwrap();
    let r = sh(
        &mut sb,
        "grep ERROR app.log | cut -d' ' -f3- | sort | uniq -c | sort -rn > counts.txt; cat counts.txt",
    );
    assert_eq!(r.stdout, "      2 db timeout\n      1 disk full\n");
    assert_eq!(r.exit_code, 0);
    // What the script wrote is in the sandbox for the host and for guest code.
    assert_eq!(
        sb.fs_read("counts.txt").unwrap(),
        b"      2 db timeout\n      1 disk full\n"
    );
    let js = sb
        .run(
            Language::Javascript,
            "import { readFileSync } from 'node:fs'; console.log(readFileSync('counts.txt', 'utf8').length)",
        )
        .unwrap();
    assert_eq!(js.stdout, "37\n");

    sb.fs_write(
        "users.json",
        br#"[{"name":"ada","active":true},{"name":"bob","active":false}]"#.to_vec(),
    )
    .unwrap();
    let r = sh(&mut sb, "jq -r '.[] | select(.active) | .name' users.json");
    assert_eq!(r.stdout, "ada\n");
    let r = sh(
        &mut sb,
        "printf 'r,n\\nx,2\\ny,3\\nx,5\\n' | sed 1d | awk -F, '{ s[$1] += $2 } END { for (k in s) print k, s[k] }' | sort",
    );
    assert_eq!(r.stdout, "x 7\ny 3\n");
}

#[test]
fn the_session_carries_over_between_calls() {
    let mut sb = sandbox(None, json!({}));
    sh(
        &mut sb,
        "mkdir -p src/app && cd src/app && export STAGE=dev && greet() { echo \"hi $1\"; }",
    );
    let r = sh(&mut sb, "pwd; echo $STAGE; greet ada");
    assert_eq!(r.stdout, "/workspace/src/app\ndev\nhi ada\n");
}

#[test]
fn failures_are_exit_codes_and_limits_hold() {
    let mut sb = sandbox(None, json!({ "fs": { "max_bytes": 100_000 } }));
    let r = sh(&mut sb, "cat missing.txt");
    assert_ne!(r.exit_code, 0);
    assert!(r.stderr.contains("missing.txt"), "{}", r.stderr);
    let r = sh(&mut sb, "if then");
    assert_eq!(r.exit_code, 2);
    // The VFS's limits apply to the shell like to any guest write.
    let r = sh(
        &mut sb,
        "for i in $(seq 1 200); do printf '%01000d' 0 >> big.txt || exit 9; done",
    );
    assert_eq!(r.exit_code, 9);
    assert!(sb.fs_stat("big.txt").unwrap().size <= 100_000);
    // Nothing of the host is visible.
    let r = sh(&mut sb, "cat /etc/passwd; ls /");
    assert!(!r.stdout.contains("root:"), "{}", r.stdout);
}

#[test]
fn python_without_its_runtime_says_so() {
    let mut sb = sandbox(None, json!({}));
    let r = sh(&mut sb, "python -c 'print(1)'");
    assert_eq!(r.exit_code, 127);
    assert!(r.stderr.contains("wasn't found"), "{}", r.stderr);
    // `node` needs no Python.
    let r = sh(&mut sb, "node -p 6*7");
    assert_eq!(
        (r.exit_code, r.stdout.as_str()),
        (0, "42\n"),
        "{}",
        r.stderr
    );
    let r = sh(&mut sb, "pip list");
    assert_eq!(r.exit_code, 1);
    assert!(r.stderr.contains("only `pip install`"), "{}", r.stderr);
}

#[test]
fn python_runs_in_the_sandbox_like_a_process() {
    let Some(pyodide) = pyodide_dir() else { return };
    let mut sb = sandbox(Some(pyodide), json!({}));
    sb.fs_write(
        "src/app/main.py",
        b"import os, sys\nfrom helper import NAME\nprint(sys.argv[1:], NAME, os.getcwd(), os.environ.get('STAGE'), sys.stdin.read().strip())\nsys.exit(3)\n".to_vec(),
    )
    .unwrap();
    sb.fs_write("src/app/helper.py", b"NAME = 'one'\n".to_vec())
        .unwrap();
    let r = sh(
        &mut sb,
        "cd src/app && export STAGE=dev && echo piped | python main.py a 'b c'; echo \"exit $?\"",
    );
    assert_eq!(
        r.stdout,
        "['a', 'b c'] one /workspace/src/app dev piped\nexit 3\n"
    );
    // A new run sees edited modules, as a new process would.
    let r = sh(
        &mut sb,
        "echo \"NAME = 'two'\" > helper.py && python main.py | cut -d' ' -f2",
    );
    assert_eq!(r.stdout, "two\n");
    // -c, -m and errors.
    let r = sh(&mut sb, "python -c 'import sys; print(sys.argv)' x");
    assert_eq!(r.stdout, "['-c', 'x']\n");
    let r = sh(&mut sb, "python3 -m helper && echo ok");
    assert_eq!(r.stdout, "ok\n");
    let r = sh(&mut sb, "python -c 'raise ValueError(\"boom\")'");
    assert_eq!(r.exit_code, 1);
    assert!(r.stderr.contains("ValueError: boom"), "{}", r.stderr);
    assert!(!r.stderr.contains("runpy"), "{}", r.stderr);
    // A boolean exit status is 0 or 1, as in Python (pyflakes exits with `warnings > 0`).
    let r = sh(
        &mut sb,
        "python -c 'raise SystemExit(False)'; echo $?; python -c 'import sys; sys.exit(True)'; echo $?",
    );
    assert_eq!(r.stdout, "0\n1\n");
    // Python's own processes fail with the documented error rather than pretending to work.
    for code in [
        "from multiprocessing import Pool; Pool(2)",
        "import threading; threading.Thread(target=print).start()",
        "from concurrent.futures import ProcessPoolExecutor; ProcessPoolExecutor()",
    ] {
        let r = sh(&mut sb, &format!("python -c \"{code}\""));
        assert_eq!(r.exit_code, 1, "{code}");
        assert!(
            r.stderr.contains("(process_spawn_denied)"),
            "{code}: {}",
            r.stderr
        );
    }
    // The shell started Python; run_python uses the same interpreter, and its own globals.
    let r = sb
        .run(Language::Python, "import os; print(os.getcwd())")
        .unwrap();
    assert_eq!(r.stdout, "/workspace\n");
    let r = sb.run(Language::Python, "raise SystemExit(False)").unwrap();
    assert_eq!(r.exit_code, 0);
}

#[test]
fn a_script_past_the_time_limit_is_stopped_and_files_survive() {
    let Some(pyodide) = pyodide_dir() else { return };
    let mut sb = sandbox(Some(pyodide), json!({ "limits": { "timeout_s": 1 } }));
    let err = sb
        .shell("echo kept > kept.txt; python -c 'while True: pass'")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
    assert_eq!(sb.fs_read("kept.txt").unwrap(), b"kept\n");
    // A new worker, and a new session. Starting Python again takes longer than the limit, which
    // doesn't count it.
    let r = sh(&mut sb, "pwd && python -c 'print(2)'");
    assert_eq!(r.stdout, "/workspace\n2\n");
}

fn with_registry(
    registry: &FixtureRegistry,
    pyodide: Option<PathBuf>,
    extra: serde_json::Value,
) -> Sandbox {
    let mut options = json!({
        "deterministic": true,
        "packages": { "registries": { "npm": registry.npm_url(), "pypi": registry.pypi_url() } },
    });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    if let (Some(a), Some(b)) = (options.as_object_mut(), extra.as_object()) {
        for (k, v) in b {
            a.insert(k.clone(), v.clone());
        }
    }
    let runtime = Runtime {
        worker: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        pyodide,
    };
    Sandbox::with_fetch(
        config::resolve(&options.to_string()).unwrap(),
        runtime,
        Arc::new(HttpFetch::trusting([registry.url()])),
    )
    .unwrap()
}

#[test]
fn npm_install_in_a_script_uses_the_hosts_installer() {
    let registry = FixtureRegistry::start().unwrap();
    let mut sb = with_registry(&registry, None, json!({}));
    let r = sh(
        &mut sb,
        "npm install @fixture/greet && ls node_modules/@fixture",
    );
    assert_eq!(
        (r.exit_code, r.stdout.as_str()),
        (0, "added 2 packages\ngreet\n"),
        "{}",
        r.stderr
    );
    let out = sb
        .run(
            Language::Typescript,
            r#"import greet from "@fixture/greet"; console.log(greet("sh"));"#,
        )
        .unwrap();
    assert_eq!(out.stdout, "hello,       sh\n", "{}", out.stderr);
    // From package.json, into the script's directory.
    let r = sh(
        &mut sb,
        "mkdir app && cd app && echo '{\"dependencies\":{\"fixture-pad\":\"*\"}}' > package.json \
         && npm install && ls node_modules",
    );
    assert_eq!(r.stdout, "added 1 packages\nfixture-pad\n", "{}", r.stderr);
    let r = sh(&mut sb, "cd /workspace && npm install @fixture/greet");
    assert_eq!(r.stdout, "up to date\n", "{}", r.stderr);
    // Failures are the command's.
    let r = sh(&mut sb, "npm install fixture-missing; echo \"exit $?\"");
    assert!(r.stdout.ends_with("exit 1\n"), "{}", r.stdout);
    assert!(r.stderr.contains("ERROR:"), "{}", r.stderr);
    let r = sh(&mut sb, "npm run build");
    assert_eq!(r.exit_code, 1);
}

#[test]
fn installs_in_scripts_follow_the_config() {
    let registry = FixtureRegistry::start().unwrap();
    let mut sb = with_registry(&registry, None, json!({ "packages": { "install": false } }));
    let r = sh(&mut sb, "pip install fixture-greet");
    assert_eq!(r.exit_code, 1);
    assert!(r.stderr.contains("install_disabled"), "{}", r.stderr);
}

#[test]
fn pip_install_in_a_script_is_importable_right_away() {
    let Some(pyodide) = pyodide_dir() else { return };
    let registry = FixtureRegistry::start().unwrap();
    let mut sb = with_registry(&registry, Some(pyodide), json!({}));
    sb.fs_write(
        "requirements.txt",
        b"# for the test\nfixture-greet\n".to_vec(),
    )
    .unwrap();
    // Python runs before the install, so its import caches go stale and must be refreshed.
    let r = sh(
        &mut sb,
        "python -c 'print(1)' && pip install -q -r requirements.txt && \
         python -c 'import fixture_greet; print(fixture_greet.greet(\"sh\"))'",
    );
    assert_eq!(
        r.stdout,
        "1\nSuccessfully installed fixture-greet-0.1.0 fixture-pad-1.0.0\nhello,       sh\n",
        "{}",
        r.stderr
    );
    // What is installed is used, as pip does; -U installs again.
    let r = sh(&mut sb, "python -m pip install fixture-greet");
    assert_eq!(
        (r.exit_code, r.stdout.as_str()),
        (0, "Requirement already satisfied: fixture-greet==0.1.0\n"),
        "{}",
        r.stderr
    );
    let r = sh(&mut sb, "pip install -U fixture-greet");
    assert_eq!(
        r.stdout, "Successfully installed fixture-greet-0.1.0 fixture-pad-1.0.0\n",
        "{}",
        r.stderr
    );
    let out = sb
        .run(
            Language::Python,
            "import fixture_greet\nprint(fixture_greet.greet('py'))",
        )
        .unwrap();
    assert_eq!(out.stdout, "hello,       py\n", "{}", out.stderr);
    let r = sh(&mut sb, "pip install fixture-native");
    assert_eq!(r.exit_code, 1);
    assert!(r.stderr.contains("no_compatible_wheel"), "{}", r.stderr);
}

#[test]
fn node_runs_scripts_like_a_process() {
    let mut sb = sandbox(None, json!({}));
    sb.fs_write(
        "main.js",
        br#"const fs = require("fs");
const input = fs.readFileSync(0, "utf8").trim();
console.log(process.argv.slice(2).join(","), process.env.STAGE, process.cwd(), require.main === module, input);
console.log(fs.readFileSync("data.txt", "utf8").trim());
process.exitCode = 3;
"#
        .to_vec(),
    )
    .unwrap();
    sb.fs_write("sub/data.txt", b"relative to the cwd\n".to_vec())
        .unwrap();
    let r = sh(
        &mut sb,
        "cd sub && export STAGE=dev && echo piped | node ../main.js a 'b c'; echo \"exit $?\"",
    );
    assert_eq!(
        r.stdout, "a,b c dev /workspace/sub true piped\nrelative to the cwd\nexit 3\n",
        "{}",
        r.stderr
    );

    // ES modules, TypeScript, timers that run after the module, stdin as a stream.
    sb.fs_write(
        "tick.mts",
        b"const n: number = await Promise.resolve(1);\nsetTimeout(() => console.log('later', n), 5);\nlet s = ''; for await (const c of process.stdin) s += c; console.log('now', s.trim());\n".to_vec(),
    )
    .unwrap();
    let r = sh(&mut sb, "cd /workspace && echo in | node tick.mts");
    assert_eq!(
        (r.exit_code, r.stdout.as_str()),
        (0, "now in\nlater 1\n"),
        "{}",
        r.stderr
    );

    // -e, -p, stdin, ES module input.
    let r = sh(
        &mut sb,
        "node -e \"console.log(require('path').basename('/a/b.txt'), process.argv.length)\" x; \
         node -p '[1, 2].map((n) => n * 2)'; echo 'console.log(7)' | node; \
         node --input-type=module -e \"import os from 'node:os'; console.log(typeof os.platform())\"",
    );
    assert_eq!(r.stdout, "b.txt 2\n[ 2, 4 ]\n7\nstring\n", "{}", r.stderr);

    // readline over stdin: line events, async iteration, readline/promises' question.
    let r = sh(
        &mut sb,
        "printf 'a\\nb\\r\\nc' | node -e \"const rl = require('readline').createInterface({ input: process.stdin }); const out = []; rl.on('line', (l) => out.push(l)); rl.on('close', () => console.log(out.join('|')))\"; \
         printf 'x\\ny\\n' | node --input-type=module -e \"import { createInterface } from 'node:readline'; for await (const l of createInterface({ input: process.stdin })) console.log('got', l)\"; \
         echo sandbox | node --input-type=module -e \"import * as rlp from 'node:readline/promises'; const rl = rlp.createInterface({ input: process.stdin, output: process.stdout }); console.log('hi', await rl.question('name? ')); rl.close()\"",
    );
    assert_eq!(
        r.stdout, "a|b|c\ngot x\ngot y\nname? hi sandbox\n",
        "{}",
        r.stderr
    );

    // Exit codes: process.exit (even from a timer), an uncaught error, a missing file.
    let r = sh(
        &mut sb,
        "node -e 'setTimeout(() => { console.log(1); process.exit(5); console.log(2) })'; echo \"exit $?\"",
    );
    assert_eq!(r.stdout, "1\nexit 5\n", "{}", r.stderr);
    let r = sh(&mut sb, "node -e 'throw new Error(\"boom\")'");
    assert_eq!(r.exit_code, 1);
    assert!(r.stderr.contains("boom"), "{}", r.stderr);
    let r = sh(&mut sb, "node missing.js");
    assert_eq!(r.exit_code, 1);
    assert!(r.stderr.contains("Cannot find module"), "{}", r.stderr);
    let r = sh(&mut sb, "node --inspect main.js; node");
    assert_eq!(r.exit_code, 9);
    assert_eq!(sh(&mut sb, "node --version").stdout, "v22.0.0\n");

    // Each run is a new process: no state or module cache carries over.
    sb.fs_write(
        "count.js",
        b"globalThis.n = (globalThis.n ?? 0) + 1; console.log(n, require('./value.js'));".to_vec(),
    )
    .unwrap();
    sb.fs_write("value.js", b"module.exports = 'old';".to_vec())
        .unwrap();
    let r = sh(
        &mut sb,
        "node count.js && echo \"module.exports = 'new';\" > value.js && node count.js",
    );
    assert_eq!(r.stdout, "1 old\n1 new\n", "{}", r.stderr);
}

#[test]
fn npx_and_npm_run_use_the_packages_commands() {
    let registry = FixtureRegistry::start().unwrap();
    let mut sb = with_registry(&registry, None, json!({}));
    sb.fs_write(
        "package.json",
        br#"{"name": "app", "version": "1.2.3", "scripts": {
            "pretest": "echo pre", "test": "fcli t", "posttest": "echo post",
            "hello": "echo $npm_lifecycle_event $npm_package_name@$npm_package_version $(pwd)",
            "fail": "exit 7"
        }}"#
        .to_vec(),
    )
    .unwrap();
    let r = sh(
        &mut sb,
        "npm install fixture-cli >/dev/null && npx fixture-cli x 'y z' && node_modules/.bin/fcli direct",
    );
    assert_eq!(r.stdout, "  cli x,y z\n  cli direct\n", "{}", r.stderr);
    // Scripts run in the package's directory, with its commands on PATH.
    let r = sh(
        &mut sb,
        "mkdir -p src && cd src && npm test && npm run hello -- --extra",
    );
    assert_eq!(
        r.stdout, "pre\n  cli t\npost\nhello app@1.2.3 /workspace --extra\n",
        "{}",
        r.stderr
    );
    let r = sh(&mut sb, "npm run fail; echo \"exit $?\"; npm run nope");
    assert!(r.stdout.starts_with("exit 7\n"), "{}", r.stdout);
    assert!(
        r.stderr.contains("Missing script: \"nope\""),
        "{}",
        r.stderr
    );
    assert_eq!(r.exit_code, 1);
    let r = sh(&mut sb, "npm run");
    assert!(r.stdout.contains("hello\n"), "{}", r.stdout);

    // A command that isn't installed is installed on the side, as npx does.
    let mut sb = with_registry(&registry, None, json!({}));
    let r = sh(&mut sb, "npx --no-install fixture-cli; echo \"exit $?\"");
    assert!(r.stdout.ends_with("exit 1\n"), "{}", r.stdout);
    let r = sh(
        &mut sb,
        "npx -y fixture-cli q && npx -p fixture-cli fcli r && ls",
    );
    assert_eq!(r.stdout, "  cli q\n  cli r\n", "{}", r.stderr);
    let r = sh(&mut sb, "npx fixture-missing");
    assert_eq!(r.exit_code, 1);
}

#[test]
fn child_process_runs_commands_in_a_new_shell() {
    let mut sb = sandbox(None, json!({}));
    sb.fs_write("sub/data.txt", b"from a file\n".to_vec())
        .unwrap();
    sb.fs_write("bin/tool", b"\x7fELF\x02\x01\x01".to_vec())
        .unwrap();
    sb.fs_write(
        "spawn.js",
        br#"const cp = require("child_process");
const { promisify } = require("util");
// Sync: a shell line, a program with arguments (quoted, not split), stdin, cwd and env.
console.log(cp.execSync("echo $GREETING && cat data.txt | tr a-z A-Z", {
  cwd: "sub", env: { GREETING: "hi" }, encoding: "utf8" }).trim());
const r = cp.spawnSync("printf", ["%s|", "a b", "c"], { encoding: "utf8" });
console.log(r.status, r.stdout);
console.log(cp.execFileSync("cat", { input: "piped\n" }).toString().trim());
// Failure: exit codes, a missing program, a missing command in a shell line.
try { cp.execSync("echo oops >&2; exit 3", { stdio: "pipe" }); } catch (e) { console.log("status", e.status, e.stderr.toString().trim()); }
console.log(cp.spawnSync("no-such-program").error.code);
console.log(cp.spawnSync("no-such-program", { shell: true }).status);
try { cp.execFileSync("./bin/tool"); } catch (e) { console.log(e.code); }
// A nested node process, which can start processes in turn.
console.log(cp.execSync(`node -e "console.log(require('child_process').execSync('echo deep').toString().trim())"`).toString().trim());
// Async: spawn with stdin and events, exec with a callback, promisified execFile.
const child = cp.spawn("sort");
let out = "";
child.stdout.on("data", (c) => (out += c));
child.on("close", (code) => {
  console.log("sorted", code, JSON.stringify(out));
  cp.exec("echo $0 done; exit 2", (err, stdout) => {
    console.log("exec", err.code, stdout.trim());
    promisify(cp.execFile)("echo", ["promised"]).then(({ stdout }) => console.log(stdout.trim()));
  });
});
child.stdin.write("b\n");
child.stdin.end("a\n");
"#
        .to_vec(),
    )
    .unwrap();
    let r = sh(&mut sb, "node spawn.js");
    assert_eq!(
        r.stdout,
        "hi\nFROM A FILE\n0 a b|c|\npiped\nstatus 3 oops\nENOENT\n127\nprocess_spawn_denied\ndeep\nsorted 0 \"a\\nb\\n\"\nexec 2 bash done\npromised\n",
        "{}",
        r.stderr
    );
    assert_eq!(r.exit_code, 0, "{}", r.stderr);

    // From run_js too: the engine's code starts processes in the same shell.
    let r = sb
        .run(
            Language::Javascript,
            "import cp from 'node:child_process'; cp.execSync('mkdir -p made && echo x > made/f.txt'); console.log(cp.execSync('ls made').toString().trim())",
        )
        .unwrap();
    assert_eq!(r.stdout, "f.txt\n", "{}", r.stderr);
    assert_eq!(sb.fs_read("made/f.txt").unwrap(), b"x\n");
}

#[test]
fn python_starts_processes_in_the_shell() {
    let Some(pyodide) = pyodide_dir() else {
        return;
    };
    let mut sb = sandbox(Some(pyodide), json!({}));
    sb.fs_write("bin/tool", b"\x7fELF\x02\x01\x01".to_vec())
        .unwrap();
    let r = sb
        .run(
            Language::Python,
            r#"import os, subprocess, sys
r = subprocess.run(["echo", "hi there"], capture_output=True, text=True)
print(r.returncode, repr(r.stdout))
print(subprocess.check_output("echo $X | tr a-z A-Z", shell=True, env={"X": "abc"}).decode().strip())
print(subprocess.run(["cat"], input=b"piped", capture_output=True).stdout)
try:
    subprocess.run(["no-such-program"])
except FileNotFoundError as e:
    import errno
    print("missing", e.errno == errno.ENOENT)
try:
    subprocess.run(["./bin/tool"])
except PermissionError as e:
    print("native", "(process_spawn_denied)" in str(e))
try:
    subprocess.run("echo bad >&2; exit 3", shell=True, check=True, capture_output=True)
except subprocess.CalledProcessError as e:
    print("failed", e.returncode, e.stderr)
print("status", os.system("echo from system; exit 2") >> 8)
print(subprocess.run([sys.executable, "-c", "print(6 * 7)"], capture_output=True, text=True).stdout.strip())
p = subprocess.Popen(["node", "-e", "let s = ''; process.stdin.on('data', (d) => (s += d)); process.stdin.on('end', () => console.log(s.toUpperCase()))"],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
print(p.communicate("shout")[0].strip(), p.returncode)
with open("made.txt", "w") as f:
    subprocess.run(["echo", "to a file"], stdout=f)
print(open("made.txt").read().strip())
"#,
        )
        .unwrap();
    assert_eq!(
        r.stdout,
        "0 'hi there\\n'\nABC\nb'piped'\nmissing True\nnative True\nfailed 3 b'bad\\n'\nfrom system\nstatus 2\n42\nSHOUT 0\nto a file\n",
        "{}",
        r.stderr
    );
}
