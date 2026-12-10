//! Properties checked by the fuzz targets in `fuzz/`.
//!
//! They live here, not in the fuzz crate, so the stable test suite can replay the committed seeds
//! and regressions through exactly the same checks (`tests/fuzz_replay.rs`). Each property panics
//! on violation: a panic is what the fuzzer reports as a finding.

#![allow(clippy::expect_used, clippy::panic)]

use serde_json::Value;
use trapezium_core::config::ErrorCode;
use trapezium_core::envelope;

/// A property check: panics if `data` violates it.
pub type Property = fn(&[u8]);

/// Fuzz target names, matching `fuzz/fuzz_targets/<name>.rs` and the `fuzz/seeds/<name>/` and
/// `fuzz/regressions/<name>/` directories.
pub const TARGETS: &[(&str, Property)] = &[("resolve_config", resolve_config)];

/// `envelope::resolve_config` on arbitrary input:
///
/// - never panics;
/// - always returns a JSON object with exactly one of `ok` / `error`;
/// - errors carry a known code, a string path and a non-empty message;
/// - a resolved config is a fixed point: resolving it again returns it unchanged.
pub fn resolve_config(data: &[u8]) {
    // The bindings only ever pass strings; non-UTF-8 can't reach the core.
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    let envelope = parse(&envelope::resolve_config(input));
    let object = envelope.as_object().expect("envelope is a JSON object");
    assert_eq!(object.len(), 1, "envelope has exactly one key: {envelope}");

    if let Some(error) = object.get("error") {
        let code = error.get("code").cloned().unwrap_or(Value::Null);
        assert!(
            serde_json::from_value::<ErrorCode>(code).is_ok(),
            "unknown error code in {error}"
        );
        assert!(error["path"].is_string(), "path is a string: {error}");
        assert!(
            error["message"].as_str().is_some_and(|m| !m.is_empty()),
            "message is non-empty: {error}"
        );
        return;
    }

    let config = object.get("ok").expect("envelope is ok or error");
    let again = parse(&envelope::resolve_config(&config.to_string()));
    assert_eq!(
        again.get("ok"),
        Some(config),
        "resolving a resolved config changed it (input: {input:?})"
    );
}

fn parse(json: &str) -> Value {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("envelope is not JSON ({e}): {json}"))
}
