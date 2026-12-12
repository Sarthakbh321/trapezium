//! The public API's core (`trapezium_core::sandbox`) end to end: a real worker (locked down on
//! Linux), host-side files, runs in every language, installs from the fixture registry, limits.
//! Python tests need Pyodide (`pnpm pyodide:fetch` or `TRZ_PYODIDE_DIR`) and are skipped without.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;
use trapezium_core::config;
use trapezium_core::envelope;
use trapezium_core::sandbox::{ErrorCode, FileKind, Language, Runtime, Sandbox};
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

fn runtime(pyodide: Option<PathBuf>) -> Runtime {
    Runtime {
        worker: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        pyodide,
    }
}

/// Options for this host: OS lockdown is required on Linux and macOS, where it exists.
fn options(extra: serde_json::Value) -> config::Config {
    let mut options = json!({ "deterministic": true });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    merge(&mut options, extra);
    config::resolve(&options.to_string()).unwrap()
}

fn merge(into: &mut serde_json::Value, from: serde_json::Value) {
    match (into, from) {
        (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k).or_insert(serde_json::Value::Null), v);
            }
        }
        (slot, v) => *slot = v,
    }
}

fn sandbox(extra: serde_json::Value) -> Sandbox {
    Sandbox::new(options(extra), runtime(pyodide_dir())).unwrap()
}

#[test]
fn files_go_in_and_out_through_the_host() {
    let mut sb = sandbox(json!({}));
    sb.fs_write("data/in.txt", b"hello".to_vec()).unwrap();
    assert_eq!(sb.fs_read("/workspace/data/in.txt").unwrap(), b"hello");
    assert!(sb.fs_exists("data").unwrap());
    let info = sb.fs_stat("data/in.txt").unwrap();
    assert_eq!((info.kind, info.size), (FileKind::File, 5));
    // Deterministic sandboxes stamp a fixed time.
    assert_eq!(info.modified_ms, 946_684_800_000);

    sb.fs_mkdir("out/deep").unwrap();
    sb.fs_rename("data/in.txt", "out/deep/moved.txt").unwrap();
    let list = sb.fs_list("out/deep").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].name.as_str(), list[0].size), ("moved.txt", 5));

    let err = sb.fs_remove("out", false).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotEmpty);
    sb.fs_remove("out", true).unwrap();
    assert!(!sb.fs_exists("out").unwrap());
    let err = sb.fs_read("nope.txt").unwrap_err();
    assert_eq!(
        (err.code, err.path.as_str()),
        (ErrorCode::NotFound, "/workspace/nope.txt")
    );
}

#[test]
fn javascript_and_typescript_run_as_modules_in_the_workspace() {
    let mut sb = sandbox(json!({}));
    sb.fs_write("lib.mjs", b"export const n = 41;".to_vec())
        .unwrap();
    let out = sb
        .run(
            Language::Javascript,
            r#"import { n } from "./lib.mjs";
import { writeFileSync } from "node:fs";
writeFileSync("out.txt", String(n + 1));
await Promise.resolve();
console.log("done", process.cwd());"#,
        )
        .unwrap();
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (0, "done /workspace\n"),
        "{}",
        out.stderr
    );
    assert_eq!(sb.fs_read("out.txt").unwrap(), b"42");

    let out = sb
        .run(
            Language::Typescript,
            "const xs: number[] = [1, 2];\nconsole.log(xs.length as number);",
        )
        .unwrap();
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (0, "2\n"),
        "{}",
        out.stderr
    );

    // Guest errors are exit codes with the error on stderr, not API errors.
    let out = sb
        .run(Language::Javascript, "throw new Error('boom')")
        .unwrap();
    assert_eq!(out.exit_code, 1);
    assert!(out.stderr.contains("boom"), "{}", out.stderr);
    let out = sb.run(Language::Typescript, "const = ;").unwrap();
    assert_eq!(out.exit_code, 1);
    assert!(!out.stderr.is_empty());
}

#[test]
fn installs_npm_packages_from_the_registry() {
    let registry = FixtureRegistry::start().unwrap();
    let config = options(json!({ "packages": { "registries": {
        "npm": registry.npm_url(), "pypi": registry.pypi_url() } } }));
    let mut sb = Sandbox::with_fetch(
        config,
        runtime(None),
        Arc::new(HttpFetch::trusting([registry.url()])),
    )
    .unwrap();
    let installed = sb.install(&["@fixture/greet".into()], &[]).unwrap();
    assert!(
        installed
            .iter()
            .any(|p| p.ecosystem == "npm" && p.name == "@fixture/greet")
    );
    let out = sb
        .run(
            Language::Typescript,
            r#"import greet from "@fixture/greet"; console.log(greet("ts"));"#,
        )
        .unwrap();
    assert_eq!(out.stdout, "hello,       ts\n", "{}", out.stderr);

    let err = sb.install(&[], &["fixture-native".into()]).unwrap_err();
    assert_eq!(err.code, ErrorCode::NoCompatibleWheel);
    let err = sb.install(&["fixture-missing".into()], &[]).unwrap_err();
    assert_eq!(err.code, ErrorCode::InstallFailed, "{err}");
}

#[test]
fn installs_can_be_turned_off() {
    let mut sb = sandbox(json!({ "packages": { "install": false } }));
    let err = sb.install(&["zod".into()], &[]).unwrap_err();
    assert_eq!(err.code, ErrorCode::InstallDisabled);
}

#[test]
fn a_run_past_the_time_limit_is_stopped_and_files_survive() {
    let mut sb = sandbox(json!({ "limits": { "timeout_s": 1 } }));
    sb.fs_write("kept.txt", b"still here".to_vec()).unwrap();
    let err = sb.run(Language::Javascript, "for (;;) {}").unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
    // A command the shell can't interrupt is killed a little later, but reported at its limit.
    let err = sb.shell("node -e 'for (;;) {}'").unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
    assert!(
        err.message.contains("longer than 1s (limits.timeout_s)"),
        "{err}"
    );
    // A fresh worker over the same files.
    let out = sb
        .run(
            Language::Javascript,
            r#"import { readFileSync } from "node:fs"; console.log(readFileSync("kept.txt", "utf8"));"#,
        )
        .unwrap();
    assert_eq!(out.stdout, "still here\n", "{}", out.stderr);
}

#[test]
fn memory_past_the_limit_stops_the_run_and_files_survive() {
    let mut sb = sandbox(json!({ "limits": { "memory_mb": 256, "timeout_s": 60 } }));
    sb.fs_write("kept.txt", b"still here".to_vec()).unwrap();
    // The JS heap: the worker's heap cap stops it.
    let heap = "const keep = []; for (;;) keep.push(new Array(100000).fill({ x: 1 }));";
    let err = sb.run(Language::Javascript, heap).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "{err}");
    assert!(err.message.contains("256 MiB"), "{err}");
    // Off the heap (ArrayBuffer contents): the host's watch on the whole process stops it, or on
    // Linux the data-segment limit makes the allocation fail first.
    let buffers = "const keep = []; for (;;) { const b = new Uint8Array(32 << 20); b.fill(1); keep.push(b); }";
    match sb.run(Language::Javascript, buffers) {
        Err(err) => assert_eq!(err.code, ErrorCode::MemoryLimit, "{err}"),
        Ok(out) => assert!(
            out.exit_code != 0 && out.stderr.contains("RangeError"),
            "{out:?}"
        ),
    }
    // Every byte the same, so macOS compresses the pages almost as fast as they're written and
    // they leave the resident set: they still count.
    let compressible = "const keep = []; for (;;) keep.push(new Uint8Array(50_000_000).fill(1));";
    let mut roomy = sandbox(json!({ "limits": { "memory_mb": 1024, "timeout_s": 60 } }));
    match roomy.run(Language::Javascript, compressible) {
        Err(err) => assert_eq!(err.code, ErrorCode::MemoryLimit, "{err}"),
        Ok(out) => assert!(
            out.exit_code != 0 && out.stderr.contains("RangeError"),
            "{out:?}"
        ),
    }
    // A fresh worker over the same files, and ordinary work fits.
    let out = sb
        .run(
            Language::Javascript,
            r#"import { readFileSync } from "node:fs"; console.log(readFileSync("kept.txt", "utf8"), new Uint8Array(8 << 20).length);"#,
        )
        .unwrap();
    assert_eq!(out.stdout, "still here 8388608\n", "{}", out.stderr);
}

/// Pyodide's own filesystem grows a file by doubling it, not in 12.5% steps that each leave a copy
/// behind: unpacking a large library took several times its size.
#[test]
fn large_files_in_pythons_own_filesystem_grow_by_doubling() {
    let Some(pyodide) = pyodide_dir() else {
        return;
    };
    let mut sb = Sandbox::new(options(json!({})), runtime(Some(pyodide))).unwrap();
    let code = "import pyodide_js\n\
        chunk = bytes(range(256)) * 256\n\
        with open('/home/big.bin', 'wb') as f:\n\
        \x20   for _ in range(40): f.write(chunk)\n\
        with open('/home/big.bin', 'rb') as f: print(f.read() == chunk * 40)\n\
        print(pyodide_js.FS.lookupPath('/home/big.bin').node.contents.length)";
    let out = sb.run(Language::Python, code).unwrap();
    // 2.5 MiB written in 64 KiB chunks.
    assert_eq!(out.stdout, "True\n4194304\n", "{}", out.stderr);
}

#[test]
fn python_and_shell_memory_bombs_stop_at_the_limit() {
    let Some(pyodide) = pyodide_dir() else {
        return;
    };
    let mut sb = Sandbox::new(
        options(json!({ "limits": { "memory_mb": 512, "timeout_s": 60 } })),
        runtime(Some(pyodide)),
    )
    .unwrap();
    let bomb = "keep = []\nwhile True:\n    keep.append(bytearray(32 << 20))";
    // Python's memory is WebAssembly memory, outside the JS heap: the host's watch stops it, or
    // the allocation fails inside Python first (MemoryError).
    let stopped = |result: Result<
        trapezium_core::sandbox::RunResult,
        trapezium_core::sandbox::SandboxError,
    >| match result {
        Err(err) => assert_eq!(err.code, ErrorCode::MemoryLimit, "{err}"),
        Ok(out) => assert!(out.stderr.contains("MemoryError"), "{out:?}"),
    };
    stopped(sb.run(Language::Python, bomb));
    sb.fs_write("bomb.py", bomb.as_bytes().to_vec()).unwrap();
    stopped(sb.shell("python bomb.py"));
    // Python works again afterwards.
    let out = sb.run(Language::Python, "print(sum(range(10)))").unwrap();
    assert_eq!(out.stdout, "45\n", "{}", out.stderr);
}

#[test]
fn output_is_capped() {
    let mut sb = sandbox(json!({ "limits": { "output_bytes": 10 } }));
    let out = sb
        .run(Language::Javascript, "console.log('x'.repeat(100))")
        .unwrap();
    assert!(
        out.stdout
            .starts_with("xxxxxxxxxx\n[trapezium: output truncated, 91 more bytes]"),
        "{}",
        out.stdout
    );
}

#[test]
fn closed_sandboxes_refuse_calls() {
    let mut sb = sandbox(json!({}));
    sb.close();
    sb.close();
    assert_eq!(sb.fs_read("x").unwrap_err().code, ErrorCode::Closed);
    assert_eq!(
        sb.run(Language::Javascript, "1").unwrap_err().code,
        ErrorCode::Closed
    );
}

#[test]
fn disabled_runtimes_and_unsupported_options_are_errors() {
    let mut sb = sandbox(json!({ "runtimes": { "javascript": { "enabled": false } } }));
    let err = sb.run(Language::Typescript, "1").unwrap_err();
    assert_eq!(err.code, ErrorCode::RuntimeDisabled);

    let err = Sandbox::new(
        options(json!({ "packages": { "cache": "disk" } })),
        runtime(None),
    )
    .unwrap_err();
    assert_eq!(
        (err.code, err.path.as_str()),
        (ErrorCode::UnsupportedOption, "packages.cache")
    );
}

#[test]
fn python_without_its_runtime_is_a_clear_error() {
    let mut sb = Sandbox::new(options(json!({})), runtime(None)).unwrap();
    let err = sb.run(Language::Python, "print(1)").unwrap_err();
    assert_eq!(err.code, ErrorCode::RuntimeNotFound);
}

#[test]
fn python_keeps_state_and_shares_files_with_javascript() {
    if pyodide_dir().is_none() {
        return;
    }
    let mut sb = sandbox(json!({}));
    sb.fs_write("in.csv", b"a,b\n1,2\n".to_vec()).unwrap();
    let out = sb
        .run(
            Language::Python,
            "import csv\nrows = list(csv.DictReader(open('in.csv')))\ntotal = int(rows[0]['a']) + int(rows[0]['b'])",
        )
        .unwrap();
    assert_eq!(out.exit_code, 0, "{}", out.stderr);
    let out = sb
        .run(
            Language::Python,
            "import os\nprint(total, os.getcwd())\nopen('/tmp/t.txt', 'w').write(str(total))\nopen('py.txt', 'w').write('from python')",
        )
        .unwrap();
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (0, "3 /workspace\n"),
        "{}",
        out.stderr
    );
    assert_eq!(sb.fs_read("/tmp/t.txt").unwrap(), b"3");
    let out = sb
        .run(
            Language::Javascript,
            r#"import { readFileSync } from "node:fs"; console.log(readFileSync("py.txt", "utf8"));"#,
        )
        .unwrap();
    assert_eq!(out.stdout, "from python\n", "{}", out.stderr);

    // Exceptions are tracebacks on stderr without the sandbox's own frames; sys.exit sets the code.
    let out = sb
        .run(
            Language::Python,
            "def f():\n    raise ValueError('bad')\nf()",
        )
        .unwrap();
    assert_eq!(out.exit_code, 1);
    assert!(out.stderr.starts_with("Traceback"), "{}", out.stderr);
    assert!(out.stderr.contains("ValueError: bad"), "{}", out.stderr);
    assert!(!out.stderr.contains("_trapezium"), "{}", out.stderr);
    let out = sb.run(Language::Python, "import sys\nsys.exit(3)").unwrap();
    assert_eq!(out.exit_code, 3);
    let out = sb
        .run(
            Language::Python,
            "import asyncio\nawait asyncio.sleep(0)\nprint('awaited')",
        )
        .unwrap();
    assert_eq!(out.stdout, "awaited\n", "{}", out.stderr);
}

#[test]
fn python_imports_wheels_installed_after_it_started() {
    if pyodide_dir().is_none() {
        return;
    }
    let registry = FixtureRegistry::start().unwrap();
    let config = options(json!({ "packages": { "registries": {
        "npm": registry.npm_url(), "pypi": registry.pypi_url() } } }));
    let mut sb = Sandbox::with_fetch(
        config,
        runtime(pyodide_dir()),
        Arc::new(HttpFetch::trusting([registry.url()])),
    )
    .unwrap();
    let out = sb.run(Language::Python, "print('started')").unwrap();
    assert_eq!(out.exit_code, 0, "{}", out.stderr);
    sb.install(&[], &["fixture-greet".into()]).unwrap();
    let out = sb
        .run(
            Language::Python,
            "import fixture_greet\nprint(fixture_greet.greet('py'))",
        )
        .unwrap();
    assert_eq!(out.stdout, "hello,       py\n", "{}", out.stderr);
}

#[test]
fn the_envelope_drives_a_sandbox_with_json() {
    let mut options = json!({ "deterministic": true });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    let err = envelope::sandbox_create(r#"{"limits": {"timeout": 1}}"#, None).unwrap_err();
    let err: serde_json::Value = serde_json::from_str(&err).unwrap();
    assert_eq!(err["error"]["kind"], "config");
    assert_eq!(err["error"]["code"], "unknown_key");

    let mut sb = Sandbox::new(
        config::resolve(&options.to_string()).unwrap(),
        runtime(None),
    )
    .unwrap();
    let call = |sb: &mut Sandbox, op: &str, args: serde_json::Value, data: &[u8]| {
        let out = envelope::sandbox_call(sb, op, &args.to_string(), data.to_vec());
        (
            serde_json::from_str::<serde_json::Value>(&out.json).unwrap(),
            out.data,
        )
    };
    let (ok, _) = call(&mut sb, "fs.write", json!({ "path": "a.txt" }), b"hi");
    assert_eq!(ok, json!({ "ok": null }));
    let (ok, data) = call(&mut sb, "fs.read", json!({ "path": "a.txt" }), b"");
    assert_eq!((ok, data.as_slice()), (json!({ "ok": null }), &b"hi"[..]));
    let (ok, _) = call(&mut sb, "fs.list", json!({ "path": "/workspace" }), b"");
    assert_eq!(
        ok["ok"],
        json!([{ "name": "a.txt", "kind": "file", "size": 2 }])
    );
    let (ok, _) = call(
        &mut sb,
        "run",
        json!({ "language": "javascript", "code": "console.log(1)" }),
        b"",
    );
    assert_eq!(ok["ok"]["stdout"], "1\n");
    assert_eq!(ok["ok"]["exit_code"], 0);
    let (ok, _) = call(&mut sb, "info", json!({}), b"");
    assert_eq!(ok["ok"]["config"]["deterministic"], true);
    assert!(ok["ok"]["lockdown"].is_object());

    let (err, _) = call(&mut sb, "fs.stat", json!({ "path": "missing" }), b"");
    assert_eq!(err["error"]["kind"], "sandbox");
    assert_eq!(err["error"]["code"], "not_found");
    let (err, _) = call(&mut sb, "fs.stat", json!({ "file": "x" }), b"");
    assert_eq!(err["error"]["code"], "invalid_request");
    let (err, _) = call(&mut sb, "explode", json!({}), b"");
    assert_eq!(err["error"]["code"], "invalid_request");
    let (ok, _) = call(&mut sb, "close", json!({}), b"");
    assert_eq!(ok, json!({ "ok": null }));
    let (err, _) = call(&mut sb, "fs.exists", json!({ "path": "a.txt" }), b"");
    assert_eq!(err["error"]["code"], "closed");
}

#[test]
fn a_handle_finds_the_runtime_in_its_package_and_runs_every_operation() {
    // A package directory laid out as a published one: runtime/trapezium-worker.
    let package = std::env::temp_dir().join(format!("trz-package-{}", std::process::id()));
    std::fs::create_dir_all(package.join("runtime")).unwrap();
    let worker = package
        .join("runtime")
        .join(trapezium_core::sandbox::WORKER_BINARY);
    std::fs::copy(env!("CARGO_BIN_EXE_trapezium-worker"), &worker).unwrap();

    let handle = envelope::Handle::default();
    let call = |op: &str, args: serde_json::Value, data: &[u8]| {
        let out = handle.call(op, &args.to_string(), data.to_vec());
        serde_json::from_str::<serde_json::Value>(&out.json).unwrap()
    };
    // Calls before a successful open are refused.
    assert_eq!(
        call("fs.exists", json!({ "path": "x" }), b"")["error"]["code"],
        "closed"
    );
    let bad = handle.open(r#"{"pool": {"size": 1}}"#, package.to_str());
    assert!(bad.contains("unsupported_option"), "{bad}");

    let mut options = json!({ "deterministic": true, "packages": { "install": false } });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    assert_eq!(
        handle.open(&options.to_string(), package.to_str()),
        r#"{"ok":null}"#
    );
    assert_eq!(
        call("fs.mkdir", json!({ "path": "d/e" }), b""),
        json!({ "ok": null })
    );
    assert_eq!(
        call("fs.write", json!({ "path": "d/e/f.txt" }), b"abc"),
        json!({ "ok": null })
    );
    assert_eq!(
        call("fs.stat", json!({ "path": "d/e/f.txt" }), b"")["ok"],
        json!({ "kind": "file", "size": 3, "modified_ms": 946_684_800_000_u64 })
    );
    assert_eq!(
        call(
            "fs.rename",
            json!({ "from": "d/e/f.txt", "to": "g.txt" }),
            b""
        ),
        json!({ "ok": null })
    );
    assert_eq!(
        call("fs.exists", json!({ "path": "g.txt" }), b"")["ok"],
        true
    );
    assert_eq!(
        call("fs.remove", json!({ "path": "d", "recursive": true }), b""),
        json!({ "ok": null })
    );
    assert_eq!(
        call(
            "run",
            json!({ "language": "typescript", "code": "const n: number = 1; console.log(n)" }),
            b""
        )["ok"]["stdout"],
        "1\n"
    );
    assert_eq!(
        call("install", json!({ "npm": ["zod"] }), b"")["error"]["code"],
        "install_disabled"
    );
    assert_eq!(
        call("run", json!({ "language": "cobol", "code": "" }), b"")["error"]["code"],
        "invalid_request"
    );
    assert_eq!(call("close", json!({}), b""), json!({ "ok": null }));
    std::fs::remove_dir_all(&package).unwrap();
}

/// Serves `https://pyodide.test/full/<file>` from a directory: a stand-in for the Pyodide CDN.
struct DirIndex(PathBuf);

const PYODIDE_INDEX: &str = "https://pyodide.test/full/";

impl trapezium_pkg::Fetch for DirIndex {
    fn get(&self, url: &str, _: &str) -> Result<Vec<u8>, trapezium_pkg::PkgError> {
        let file = url.strip_prefix(PYODIDE_INDEX).unwrap();
        std::fs::read(self.0.join(file)).map_err(|e| trapezium_pkg::PkgError::Fetch {
            url: url.into(),
            message: e.to_string(),
        })
    }
}

/// Serves the same bytes for every URL.
struct Garbage;

impl trapezium_pkg::Fetch for Garbage {
    fn get(&self, _: &str, _: &str) -> Result<Vec<u8>, trapezium_pkg::PkgError> {
        Ok(b"not a wheel".to_vec())
    }
}

/// A runtime directory with only Pyodide's core files (no packages), so installs must download.
fn core_only_pyodide(from: &std::path::Path, name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trz-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for file in [
        "pyodide.mjs",
        "pyodide.asm.mjs",
        "pyodide.asm.wasm",
        "python_stdlib.zip",
        "pyodide-lock.json",
    ] {
        std::fs::copy(from.join(file), dir.join(file)).unwrap();
    }
    dir
}

/// No registry answers.
struct Offline;

impl trapezium_pkg::Fetch for Offline {
    fn get(&self, url: &str, _: &str) -> Result<Vec<u8>, trapezium_pkg::PkgError> {
        Err(trapezium_pkg::PkgError::Fetch {
            url: url.to_owned(),
            message: "offline".to_owned(),
        })
    }
}

/// `runtimes.python.preload`: installed at creation (even where the guest can't install), and with
/// `load = "eager"` loaded too.
#[test]
fn preloads_packages_when_the_sandbox_is_created() {
    let Some(full) = pyodide_dir() else { return };
    if !full
        .join("numpy-2.4.6-cp314-cp314-pyemscripten_2026_0_wasm32.whl")
        .exists()
    {
        eprintln!("skipped: run `pnpm pyodide:fetch pandas`");
        return;
    }
    let core = core_only_pyodide(&full, "pyodide-preload");
    let create = |python: serde_json::Value| {
        let config = options(json!({
            "runtimes": { "python": python },
            "packages": { "install": false, "registries": { "pyodide": PYODIDE_INDEX } },
        }));
        Sandbox::with_fetch(
            config,
            runtime(Some(core.clone())),
            Arc::new(DirIndex(full.clone())),
        )
        .unwrap()
    };
    let code = "import numpy as np\nprint(np.arange(4).sum())";
    for load in ["lazy", "eager"] {
        let mut sb = create(json!({ "load": load, "preload": ["NumPy"] }));
        let out = sb.run(Language::Python, code).unwrap();
        assert_eq!(out.stdout, "6\n", "{load}: {}", out.stderr);
        // Scripts see it too, and the guest still can't install anything itself.
        sb.fs_write("sum.py", code.as_bytes().to_vec()).unwrap();
        assert_eq!(sb.shell("python sum.py").unwrap().stdout, "6\n");
        let err = sb.install(&[], &["six".into()]).unwrap_err();
        assert_eq!(err.code, ErrorCode::InstallDisabled);
    }
    // A package that can't be installed fails the creation, and says which option is at fault.
    let config = options(json!({ "runtimes": { "python": { "preload": ["not-in-pyodide"] } } }));
    let err = Sandbox::with_fetch(config, runtime(Some(core)), Arc::new(Offline)).unwrap_err();
    assert_eq!(
        (err.code, err.path.as_str()),
        (ErrorCode::InstallFailed, "runtimes.python.preload"),
        "{err}"
    );
    // So does a missing Python.
    let config = options(json!({ "preset": "datascience" }));
    let err = Sandbox::new(config, runtime(None)).unwrap_err();
    assert_eq!(err.code, ErrorCode::RuntimeNotFound);
}

#[test]
fn installs_pyodide_packages_and_reloads_them_after_a_restart() {
    let Some(full) = pyodide_dir() else { return };
    if !full
        .join("numpy-2.4.6-cp314-cp314-pyemscripten_2026_0_wasm32.whl")
        .exists()
    {
        eprintln!("skipped: run `pnpm pyodide:fetch pandas`");
        return;
    }
    // Room for importing pandas in a debug build on a busy CI runner (about 5 s on a laptop); the
    // limit is only reached on purpose below, to force a new worker.
    let config = options(json!({
        "limits": { "timeout_s": 30 },
        "packages": { "registries": { "pyodide": PYODIDE_INDEX } },
    }));
    let core = core_only_pyodide(&full, "pyodide-install");
    let mut sb = Sandbox::with_fetch(
        config,
        runtime(Some(core.clone())),
        Arc::new(DirIndex(full)),
    )
    .unwrap();

    let installed = sb.install(&[], &["Pandas".into()]).unwrap();
    let names: Vec<(&str, &str)> = installed
        .iter()
        .map(|p| (p.ecosystem, p.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("pyodide", "numpy"),
            ("pyodide", "six"),
            ("pyodide", "python-dateutil"),
            ("pyodide", "pytz"),
            ("pyodide", "pandas"),
        ]
    );
    // Already installed: nothing new.
    assert!(sb.install(&[], &["numpy".into()]).unwrap().is_empty());

    let code = "import pandas as pd\nprint(pd.DataFrame({'a': [1, 2, 3]})['a'].sum())";
    let out = sb.run(Language::Python, code).unwrap();
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (0, "6\n"),
        "{}",
        out.stderr
    );

    // A new worker (after a timeout) gets the packages again. Here `python` in a script starts
    // the new interpreter and loads them; run_python then uses that interpreter as it is.
    let err = sb.run(Language::Javascript, "for (;;) {}").unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
    sb.fs_write("sum.py", code.as_bytes().to_vec()).unwrap();
    let out = sb.shell("python sum.py").unwrap();
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (0, "6\n"),
        "{}",
        out.stderr
    );
    let out = sb.run(Language::Python, code).unwrap();
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (0, "6\n"),
        "{}",
        out.stderr
    );
    let _ = std::fs::remove_dir_all(core);
}

#[test]
fn pyodide_packages_that_fail_their_hash_are_refused() {
    let Some(full) = pyodide_dir() else { return };
    let config = options(json!({
        "packages": { "registries": { "pyodide": PYODIDE_INDEX } },
    }));
    let core = core_only_pyodide(&full, "pyodide-garbage");
    let mut sb =
        Sandbox::with_fetch(config, runtime(Some(core.clone())), Arc::new(Garbage)).unwrap();
    // attrs is pure Python, so it's Pyodide's copy only because the lock has it.
    let err = sb.install(&[], &["attrs".into()]).unwrap_err();
    assert_eq!(err.code, ErrorCode::InstallFailed);
    assert!(err.message.contains("integrity"), "{}", err.message);
    let _ = std::fs::remove_dir_all(core);
}

#[test]
fn python_can_map_workspace_files() {
    if pyodide_dir().is_none() {
        return;
    }
    let mut sb = sandbox(json!({}));
    sb.fs_write("data.bin", b"hello world".to_vec()).unwrap();
    let code = "\
import mmap
with open('data.bin', 'r+b') as f:
    m = mmap.mmap(f.fileno(), 0)
    print(m[:5].decode())
    m[:5] = b'HELLO'
    m.flush()
    m.close()
with open('data.bin', 'rb') as f:
    m = mmap.mmap(f.fileno(), 5, access=mmap.ACCESS_READ, offset=0)
    print(m[:].decode())
";
    let out = sb.run(Language::Python, code).unwrap();
    assert_eq!(out.exit_code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, "hello\nHELLO\n");
    assert_eq!(sb.fs_read("data.bin").unwrap(), b"HELLO world");
}

#[test]
fn pyodide_packages_installed_by_a_script_load_before_its_next_python() {
    let Some(full) = pyodide_dir() else { return };
    if !full.join("six-1.17.0-py2.py3-none-any.whl").exists() {
        eprintln!("skipped: run `pnpm pyodide:fetch pandas`");
        return;
    }
    let config = options(json!({
        "packages": { "registries": { "pyodide": PYODIDE_INDEX } },
    }));
    let core = core_only_pyodide(&full, "pyodide-shell");
    let mut sb = Sandbox::with_fetch(
        config,
        runtime(Some(core.clone())),
        Arc::new(DirIndex(full)),
    )
    .unwrap();
    let out = sb
        .shell("python -c 'print(1)' && pip install six && python -c 'import six; print(six.__name__)'")
        .unwrap();
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (0, "1\nSuccessfully installed six-1.17.0\nsix\n"),
        "{}",
        out.stderr
    );
    // The sandbox knows: run_python neither loads it again nor misses it, and a new worker gets it.
    let out = sb
        .run(Language::Python, "import six\nprint(six.PY3)")
        .unwrap();
    assert_eq!(out.stdout, "True\n", "{}", out.stderr);
    assert_eq!(sb.install(&[], &["six".into()]).unwrap(), []);
    let _ = std::fs::remove_dir_all(core);
}

/// On Linux a worker dies with the thread that spawned it (`PR_SET_PDEATHSIG` follows the thread),
/// so workers must not be spawned from a caller's short-lived thread: a sandbox created, or given
/// a new worker after a timeout, on a thread that then exits keeps working.
#[test]
fn workers_outlive_the_threads_that_start_them() {
    let mut sb = std::thread::spawn(|| {
        let mut sb = sandbox(json!({ "limits": { "timeout_s": 1 } }));
        // A timeout replaces the worker, still on this thread.
        let err = sb.run(Language::Javascript, "for (;;) {}").unwrap_err();
        assert_eq!(err.code, ErrorCode::Timeout);
        sb
    })
    .join()
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let out = sb
        .run(Language::Javascript, "console.log('still here')")
        .unwrap();
    assert_eq!(out.stdout, "still here\n");
}

/// The worker's own stderr is the host's, so anything the engine prints there reaches our users. A
/// worker that crashes while it exits has already sent its results, so only this output shows it:
/// V8 on arm64 aborted on every exit when the lockdown refused to let it label memory.
#[test]
fn workers_exit_without_a_word() {
    const CHILD: &str = "TRZ_QUIET_EXIT";
    if std::env::var_os(CHILD).is_some() {
        let mut sb = sandbox(json!({}));
        let js = "const a = []; for (let i = 0; i < 1e5; i++) a.push({ i }); console.log('js')";
        assert_eq!(sb.run(Language::Javascript, js).unwrap().stdout, "js\n");
        assert_eq!(sb.shell("node -e 'console.log(1)'").unwrap().stdout, "1\n");
        if pyodide_dir().is_some() {
            let out = sb.run(Language::Python, "print('py')").unwrap();
            assert_eq!(out.stdout, "py\n", "{}", out.stderr);
        }
        sb.close();
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "workers_exit_without_a_word", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(child.status.success(), "{stderr}");
    let stderr: Vec<&str> = stderr
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("skipped: "))
        .collect();
    assert!(
        stderr.is_empty(),
        "the worker printed:\n{}",
        stderr.join("\n")
    );
}
