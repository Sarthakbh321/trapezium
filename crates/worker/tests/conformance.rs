//! Runs the shared conformance run cases (`tests/conformance/cases/run`) through the core's
//! envelope, the layer both bindings forward to, on a real worker (locked down). The Node
//! and Python bindings run the same files through their public APIs; see
//! `tests/conformance/README.md`. Cases that need Python are skipped without Pyodide.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use serde_json::{Map, Value};
use trapezium_core::config;
use trapezium_core::envelope;
use trapezium_core::sandbox::{Runtime, Sandbox};
use trapezium_testkit::conformance::{cases, host_options, matches, pyodide_dir, runnable};

/// One step through the envelope, as `{"ok": value}` or `{"error": {...}}`. `fs.read`'s bytes
/// become its `ok` text, as the runners compare text.
fn step(sb: &mut Sandbox, step: &Value) -> Value {
    let op = step["op"].as_str().expect("op");
    let mut args: Map<String, Value> = step.as_object().unwrap().clone();
    args.remove("op");
    args.remove("expect");
    let data = args
        .remove("text")
        .and_then(|t| t.as_str().map(|s| s.as_bytes().to_vec()))
        .unwrap_or_default();
    let out = envelope::sandbox_call(sb, op, &Value::Object(args).to_string(), data);
    let mut result: Value = serde_json::from_str(&out.json).unwrap();
    if op == "fs.read" && result.get("ok").is_some() {
        result["ok"] = Value::String(String::from_utf8_lossy(&out.data).into_owned());
    }
    result
}

fn run_case(case: &Value, pyodide: Option<&PathBuf>) -> Result<(), String> {
    let config = config::resolve(&host_options(case).to_string())
        .map_err(|e| format!("options: {}", e.message))?;
    let runtime = Runtime {
        worker: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        pyodide: pyodide.cloned(),
    };
    let mut sb = Sandbox::new(config, runtime).map_err(|e| format!("create: {}", e.message))?;
    for (i, s) in case["steps"].as_array().unwrap().iter().enumerate() {
        let got = step(&mut sb, s);
        let op = s["op"].as_str().unwrap_or_default();
        let ok = match s.get("expect") {
            // A run or script without an expectation must also exit 0.
            None if matches!(op, "run" | "shell") => got["ok"]["exit_code"] == 0,
            None => got.get("ok").is_some(),
            Some(expect) if expect.get("ok").is_some() => {
                got.get("ok").is_some_and(|v| matches(v, &expect["ok"]))
            }
            Some(expect) => got.get("error").is_some_and(|e| {
                let want = &expect["error"];
                e["code"] == want["code"] && want.get("path").is_none_or(|p| &e["path"] == p)
            }),
        };
        if !ok {
            return Err(format!(
                "step {i} ({}): expected {}, got {got}",
                s["op"],
                s.get("expect")
                    .map_or_else(|| "success".into(), Value::to_string)
            ));
        }
    }
    Ok(())
}

#[test]
fn conformance_run_cases() {
    let pyodide = pyodide_dir();
    let mut failures = Vec::new();
    for (name, case) in cases("run") {
        if !runnable(&case, pyodide.is_some()) {
            eprintln!("skipped {name}: run `pnpm pyodide:fetch` (or set TRZ_PYODIDE_DIR)");
            continue;
        }
        if let Err(e) = run_case(&case, pyodide.as_ref()) {
            failures.push(format!("{name}: {e}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
