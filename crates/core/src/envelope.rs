//! The JSON boundary shared by every binding.
//!
//! Each function takes and returns JSON strings, so the Python and Node bindings are one-line
//! wrappers and can't drift apart. Results are `{"ok": …}` or
//! `{"error": {"code", "path", "message"}}`.

use serde::Serialize;
use serde_json::json;

use crate::config;

/// Resolve sandbox options (a JSON object) into the effective config.
#[must_use]
pub fn resolve_config(options_json: &str) -> String {
    match config::resolve(options_json) {
        Ok(config) => ok(&config),
        Err(err) => to_json(&json!({ "error": err })),
    }
}

fn ok<T: Serialize>(value: &T) -> String {
    to_json(&json!({ "ok": value }))
}

fn to_json(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|e| {
        format!(r#"{{"error":{{"code":"internal","path":"","message":"{e}"}}}}"#)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ok_envelope() {
        let out: serde_json::Value = serde_json::from_str(&resolve_config("{}")).unwrap();
        assert_eq!(out["ok"]["limits"]["timeout_s"], 60);
    }

    #[test]
    fn error_envelope() {
        let out: serde_json::Value =
            serde_json::from_str(&resolve_config(r#"{"limits":{"timeout":1}}"#)).unwrap();
        assert_eq!(out["error"]["code"], "unknown_key");
        assert_eq!(out["error"]["path"], "limits.timeout");
    }
}
