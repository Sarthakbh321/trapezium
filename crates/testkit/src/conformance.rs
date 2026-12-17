//! Helpers for the Rust runners of the shared conformance cases (`tests/conformance`): loading
//! cases, the sandbox options every runner sets, and matching results against expectations. The
//! Node and Python runners implement the same rules.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The Pyodide version the repo pins (`scripts/fetch-pyodide.mjs`).
pub const PYODIDE_VERSION: &str = "314.0.8";

#[must_use]
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Pyodide for cases that `need` Python: `TRZ_PYODIDE_DIR`, else the pinned download in `target/`.
#[must_use]
pub fn pyodide_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("TRZ_PYODIDE_DIR") {
        return Some(dir.into());
    }
    let dir = repo_root().join("target/pyodide").join(PYODIDE_VERSION);
    dir.join("pyodide.asm.wasm").exists().then_some(dir)
}

/// The development worker binary: `TRAPEZIUM_WORKER`, else `target/debug/trapezium-worker`. Panics
/// with what to run when it's missing.
#[must_use]
pub fn worker_binary() -> PathBuf {
    let worker = std::env::var_os("TRAPEZIUM_WORKER").map_or_else(
        || repo_root().join("target/debug/trapezium-worker"),
        PathBuf::from,
    );
    assert!(
        worker.is_file(),
        "no worker at {}: run `cargo build -p trapezium-worker`",
        worker.display()
    );
    worker
}

/// The cases in `tests/conformance/cases/<kind>`, sorted by file name: `(name, case)`.
#[must_use]
pub fn cases(kind: &str) -> Vec<(String, Value)> {
    let dir = repo_root().join("tests/conformance/cases").join(kind);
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
            let case = serde_json::from_str(&std::fs::read_to_string(&p).unwrap())
                .unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            (name, case)
        })
        .collect()
}

/// Whether the case can run here: a case that needs Python is skipped without Pyodide.
#[must_use]
pub fn runnable(case: &Value, have_python: bool) -> bool {
    let needs = case["needs"].as_array().cloned().unwrap_or_default();
    have_python || !needs.iter().any(|n| n == "python")
}

/// Objects: every expected key must match. `{"$contains": s}`: a string containing `s`. Arrays
/// and scalars: equal.
#[must_use]
pub fn matches(actual: &Value, expected: &Value) -> bool {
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

/// Merge `from` into `into`, objects key by key.
pub fn merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (slot, v) => *slot = v.clone(),
    }
}

/// The sandbox options for a case: deterministic, without OS lockdown where there is none, and the
/// case's own `options` on top.
#[must_use]
pub fn host_options(case: &Value) -> Value {
    let mut options = json!({ "deterministic": true });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    if let Some(extra) = case.get("options") {
        merge(&mut options, extra);
    }
    options
}

/// Check one tool step's result against its `expect`. `got` is the call in a shape every surface
/// can produce: `{"text", "structured", "is_error"}`, where `text` joins the text parts.
///
/// # Errors
///
/// What didn't match, for the failure message.
pub fn check_tool_step(step: &Value, got: &Value) -> Result<(), String> {
    let expect = step.get("expect").cloned().unwrap_or_else(|| json!({}));
    let want_error = expect
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if got["is_error"] != want_error {
        return Err(format!("expected is_error {want_error}, got {got}"));
    }
    if let Some(text) = expect.get("text")
        && !matches(&got["text"], text)
    {
        return Err(format!("expected text {text}, got {}", got["text"]));
    }
    if let Some(structured) = expect.get("structured")
        && !matches(&got["structured"], structured)
    {
        return Err(format!(
            "expected structured {structured}, got {}",
            got["structured"]
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_is_by_subset_and_contains() {
        assert!(matches(&json!({ "a": 1, "b": 2 }), &json!({ "a": 1 })));
        assert!(!matches(&json!({ "a": 1 }), &json!({ "a": 2 })));
        assert!(matches(&json!("hello"), &json!({ "$contains": "ell" })));
        assert!(!matches(&json!([1, 2]), &json!([1])));
    }

    #[test]
    fn tool_steps_default_to_success() {
        let ok = json!({ "text": "hi", "structured": { "x": 1 }, "is_error": false });
        assert!(check_tool_step(&json!({}), &ok).is_ok());
        assert!(check_tool_step(&json!({ "expect": { "is_error": true } }), &ok).is_err());
        assert!(
            check_tool_step(&json!({ "expect": { "text": { "$contains": "h" } } }), &ok).is_ok()
        );
        assert!(check_tool_step(&json!({ "expect": { "structured": { "x": 2 } } }), &ok).is_err());
    }
}
