//! `Sandbox::shell` end to end: bashkit in a real worker (locked down on Linux) over the sandbox's
//! files, with `python` in the worker's Pyodide. Python tests need Pyodide (`pnpm pyodide:fetch`
//! or `TRZ_PYODIDE_DIR`) and are skipped without.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use pretty_assertions::assert_eq;
use serde_json::json;
use trapezium_core::config;
use trapezium_core::sandbox::{ErrorCode, Language, RunResult, Runtime, Sandbox};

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
    if !cfg!(target_os = "linux") {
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
    let r = sh(&mut sb, "node -e 1");
    assert_eq!(r.exit_code, 127);
    // Installs from a script come later; the message says what to use instead.
    for command in ["pip install tabulate", "npm install zod"] {
        let r = sh(&mut sb, command);
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("install()"), "{}", r.stderr);
    }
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
    // The shell started Python; run_python uses the same interpreter, and its own globals.
    let r = sb
        .run(Language::Python, "import os; print(os.getcwd())")
        .unwrap();
    assert_eq!(r.stdout, "/workspace\n");
}

#[test]
fn a_script_past_the_time_limit_is_stopped_and_files_survive() {
    let Some(pyodide) = pyodide_dir() else { return };
    let mut sb = sandbox(Some(pyodide), json!({ "limits": { "timeout_s": 3 } }));
    let err = sb
        .shell("echo kept > kept.txt; python -c 'while True: pass'")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
    assert_eq!(sb.fs_read("kept.txt").unwrap(), b"kept\n");
    // A new worker, and a new session.
    let r = sh(&mut sb, "pwd && python -c 'print(2)'");
    assert_eq!(r.stdout, "/workspace\n2\n");
}
