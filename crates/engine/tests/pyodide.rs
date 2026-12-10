//! Pyodide inside the engine. Needs the pinned distribution: `pnpm pyodide:fetch pandas`.
//! Set `TRZ_PYODIDE_DIR` to require it (CI does); otherwise the test is skipped when it's missing.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use serde_json::json;
use trapezium_engine::{Assets, Engine};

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
    const { loadPyodide } = await import("/assets/pyodide/pyodide.mjs");
    globalThis.WorkerGlobalScope = class WorkerGlobalScope {};
    try {
        globalThis.pyodide = await loadPyodide({ indexURL: "/assets/pyodide/" });
    } finally {
        delete globalThis.WorkerGlobalScope;
    }
})()"#;

#[test]
fn pyodide_boots_and_imports_pandas() {
    let Some(dir) = pyodide_dir() else { return };
    let mut assets = Assets::new();
    assets.insert_dir("/assets/pyodide", &dir).unwrap();
    assets.set_cwd("/assets/pyodide");
    let mut engine = Engine::new(assets).unwrap();
    engine.eval("boot.js", BOOT.into()).unwrap();

    let v = engine
        .eval(
            "v.js",
            r#"pyodide.runPython("import sys; sys.version_info[:2]").toJs()"#.into(),
        )
        .unwrap();
    assert_eq!(v, json!([3, 14]));

    let code = r#"
import pyodide_js
await pyodide_js.loadPackage("pandas")
import pandas as pd
print(pd.DataFrame({"a": [1, 2, 3]})["a"].sum())
"#;
    let run = format!(
        "pyodide.runPythonAsync({}).then(() => null)",
        serde_json::to_string(code).unwrap()
    );
    engine.eval("pandas.js", run).unwrap();
    assert!(engine.take_output().stdout.ends_with("6\n"));
}
