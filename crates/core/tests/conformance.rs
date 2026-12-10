//! Runs the shared conformance cases (`tests/conformance/cases`) against the core.
//! The Node and Python bindings run the same files; see `tests/conformance/README.md`.

// Test-only helpers: a panic is the right failure mode for unreadable fixtures.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn cases() -> Vec<(String, Value)> {
    let dir = repo_root().join("tests/conformance/cases/config");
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

/// Objects: every expected key must match. Arrays and scalars: equal.
fn contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(a), Value::Object(e)) => e
            .iter()
            .all(|(k, ev)| a.get(k).is_some_and(|av| contains(av, ev))),
        _ => actual == expected,
    }
}

fn run(input: &Value) -> Value {
    let out = trapezium_core::envelope::resolve_config(&input.to_string());
    serde_json::from_str(&out).unwrap()
}

#[test]
fn conformance_cases() {
    let mut failures = Vec::new();
    for (name, case) in cases() {
        let out = run(&case["input"]);
        let expect = &case["expect"];
        let passed = if let Some(subset) = expect.get("ok") {
            out.get("ok").is_some_and(|ok| contains(ok, subset))
        } else {
            let e = &expect["error"];
            out.get("error")
                .is_some_and(|got| got["code"] == e["code"] && got["path"] == e["path"])
        };
        if !passed {
            failures.push(format!("{name}: expected {expect}, got {out}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn empty_options_match_committed_defaults() {
    let defaults: Value = serde_json::from_str(
        &std::fs::read_to_string(repo_root().join("schema/defaults.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run(&Value::Object(serde_json::Map::new()))["ok"], defaults);
}
