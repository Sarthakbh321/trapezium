//! Runs the shared conformance run cases (`tests/conformance/cases/run`) through the core's
//! envelope, the layer both bindings forward to, on a real worker (locked down). The Node
//! and Python bindings run the same files through their public APIs; see
//! `tests/conformance/README.md`. Cases that need Python are skipped without Pyodide.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use trapezium_core::config;
use trapezium_core::envelope;
use trapezium_core::sandbox::{Runtime, Sandbox};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn pyodide_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("TRZ_PYODIDE_DIR") {
        return Some(dir.into());
    }
    let dir = repo_root().join("target/pyodide/314.0.8");
    dir.join("pyodide.asm.wasm").exists().then_some(dir)
}

fn cases() -> Vec<(String, Value)> {
    let dir = repo_root().join("tests/conformance/cases/run");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no cases in {}", dir.display());
    files
        .into_iter()
        .map(|p| {
            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
            let case = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
            (name, case)
        })
        .collect()
}

/// Objects: every expected key must match. `{"$contains": s}`: a string containing `s`. Arrays
/// and scalars: equal.
fn matches(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::String(a), Value::Object(e)) if e.len() == 1 && e.contains_key("$contains") => {
            e["$contains"].as_str().is_some_and(|s| a.contains(s))
        }
        (Value::Object(a), Value::Object(e)) => e
            .iter()
            .all(|(k, ev)| a.get(k).is_some_and(|av| matches(av, ev))),
        (Value::Array(a), Value::Array(e)) => {
            a.len() == e.len() && a.iter().zip(e).all(|(av, ev)| matches(av, ev))
        }
        _ => actual == expected,
    }
}

fn merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (slot, v) => *slot = v.clone(),
    }
}

fn host_options(case: &Value) -> Value {
    let mut options = json!({ "deterministic": true });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    if let Some(extra) = case.get("options") {
        merge(&mut options, extra);
    }
    options
}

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
    for (name, case) in cases() {
        let needs_python = case["needs"]
            .as_array()
            .is_some_and(|n| n.iter().any(|v| v == "python"));
        if needs_python && pyodide.is_none() {
            eprintln!("skipped {name}: run `pnpm pyodide:fetch` (or set TRZ_PYODIDE_DIR)");
            continue;
        }
        if let Err(e) = run_case(&case, pyodide.as_ref()) {
            failures.push(format!("{name}: {e}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
