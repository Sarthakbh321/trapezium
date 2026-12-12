//! Pyodide + pandas inside a worker, with every asset served over IPC. On Linux the worker must be
//! locked down (seccomp allowlist): this is the real workload the allowlist is built for.
//! Needs `pnpm pyodide:fetch pandas` (or `TRZ_PYODIDE_DIR`); skipped when missing.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use serde_json::json;
use trapezium_core::assets::Assets;
use trapezium_core::worker::{Worker, WorkerOptions};

fn pyodide_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("TRZ_PYODIDE_DIR") {
        return Some(dir.into());
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pyodide/314.0.8");
    if dir.join("pyodide.asm.wasm").exists() {
        Some(dir)
    } else {
        eprintln!("skipped: run `pnpm pyodide:fetch pandas` (or set TRZ_PYODIDE_DIR)");
        None
    }
}

const BOOT: &str = r#"(async () => {
    const { bootPyodide } = globalThis[Symbol.for("trapezium.internal")];
    globalThis.pyodide = await bootPyodide();
})()"#;

#[test]
fn pandas_runs_in_a_locked_down_worker() {
    let Some(dir) = pyodide_dir() else { return };
    let mut assets = Assets::new();
    assets.insert_dir("/assets/pyodide", &dir).unwrap();
    assets.set_cwd("/assets/pyodide");
    let mut worker = Worker::spawn(WorkerOptions {
        program: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        assets,
        vfs: trapezium_vfs::Vfs::new(),
        require_lockdown: cfg!(any(target_os = "linux", target_os = "macos")),
        clock: std::sync::Arc::new(trapezium_testkit::FakeClock::new()),
        memory_mb: 0,
        output_bytes: 1 << 20,
        network: trapezium_core::net::Network::default(),
    })
    .unwrap();
    eprintln!("lockdown: {:?}", worker.lockdown());

    let boot = worker.eval("boot.js", BOOT).unwrap();
    assert_eq!(boot.result, Ok(json!(null)), "{}", boot.stderr);

    let code = r#"
import pyodide_js
await pyodide_js.loadPackage("pandas")
import pandas as pd
df = pd.DataFrame({"a": [1, 2, 3], "b": [4.0, 5.5, 6.5]})
print(df["a"].sum(), df["b"].mean())
"#;
    let run = format!(
        "pyodide.runPythonAsync({}).then(() => null)",
        serde_json::to_string(code).unwrap()
    );
    let out = worker.eval("pandas.js", &run).unwrap();
    assert_eq!(out.result, Ok(json!(null)), "{}", out.stderr);
    assert!(
        out.stdout.ends_with("6 5.333333333333333\n"),
        "{}",
        out.stdout
    );

    // Python can't reach the host either: the worker's filesystem is Pyodide's in-memory one.
    let probe = r#"pyodide.runPython("import os; str(os.path.exists('/etc/passwd'))")"#;
    assert_eq!(
        worker.eval("probe.js", probe).unwrap().result,
        Ok(json!("False"))
    );
}
