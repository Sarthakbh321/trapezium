use serde::{Deserialize, Serialize};

/// Why a configuration was rejected. The same codes are surfaced in Python and TypeScript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The input wasn't valid JSON (bindings always send valid JSON; this guards the boundary).
    InvalidJson,
    /// A key that doesn't exist. Usually a typo.
    UnknownKey,
    /// A value of the wrong type.
    InvalidType,
    /// A value of the right type that isn't allowed.
    InvalidValue,
    /// Two settings that can't be combined.
    Conflict,
    /// A preset name that doesn't exist.
    UnknownPreset,
}

/// A rejected configuration, pointing at the offending key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{}: {message}", if path.is_empty() { "(root)" } else { path.as_str() })]
pub struct ConfigError {
    pub code: ErrorCode,
    /// Dotted path to the key, e.g. `limits.timeout_s` or `network.allow[0]`. Empty for the root.
    pub path: String,
    pub message: String,
}

impl ConfigError {
    pub(crate) fn new(
        code: ErrorCode,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            path: path.into(),
            message: message.into(),
        }
    }
}
