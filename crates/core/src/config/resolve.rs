use serde_json::Value;

use super::{Config, ConfigError, ErrorCode, Preset, validate};

/// Resolve user options given as a JSON string. See [`resolve_value`].
///
/// # Errors
/// [`ErrorCode::InvalidJson`] if `json` doesn't parse, otherwise as [`resolve_value`].
pub fn resolve(json: &str) -> Result<Config, ConfigError> {
    let value: Value = serde_json::from_str(json)
        .map_err(|e| ConfigError::new(ErrorCode::InvalidJson, "", e.to_string()))?;
    resolve_value(value)
}

/// Resolve user options into a complete, validated [`Config`].
///
/// `options` is a JSON object with any subset of the config keys, plus an optional `preset`.
///
/// # Errors
/// A [`ConfigError`] naming the offending key: unknown keys, wrong types, disallowed values,
/// conflicting settings or an unknown preset.
pub fn resolve_value(options: Value) -> Result<Config, ConfigError> {
    let Value::Object(mut options) = options else {
        return Err(ConfigError::new(
            ErrorCode::InvalidType,
            "",
            "options must be an object",
        ));
    };

    let preset = match options.remove("preset") {
        None | Some(Value::Null) => Preset::Default,
        Some(Value::String(name)) => Preset::from_name(&name).ok_or_else(|| {
            let known: Vec<_> = Preset::ALL.iter().map(|p| p.name()).collect();
            ConfigError::new(
                ErrorCode::UnknownPreset,
                "preset",
                format!(
                    "unknown preset `{name}`, expected one of: {}",
                    known.join(", ")
                ),
            )
        })?,
        Some(_) => {
            return Err(ConfigError::new(
                ErrorCode::InvalidType,
                "preset",
                "preset must be a string",
            ));
        }
    };

    let mut merged = defaults_value();
    deep_merge(&mut merged, preset.overlay());
    deep_merge(&mut merged, Value::Object(options));

    let config = parse(merged)?;
    validate::validate(&config)?;
    Ok(config)
}

fn defaults_value() -> Value {
    // Serializing plain structs of strings, numbers and maps cannot fail.
    #[allow(clippy::expect_used)]
    serde_json::to_value(Config::default()).expect("Config serializes")
}

/// Objects merge key by key; every other value (arrays included) replaces.
fn deep_merge(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (key, value) in overlay {
                match base.get_mut(&key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

fn parse(value: Value) -> Result<Config, ConfigError> {
    serde_path_to_error::deserialize::<_, Config>(value).map_err(|err| {
        // serde_path_to_error's path already ends at the offending key (unknown keys included).
        let path = normalize_path(&err.path().to_string());
        let message = err.inner().to_string();
        let code = if message.starts_with("unknown field") {
            ErrorCode::UnknownKey
        } else if message.starts_with("invalid type") {
            ErrorCode::InvalidType
        } else {
            ErrorCode::InvalidValue
        };
        ConfigError::new(code, path, message)
    })
}

fn normalize_path(path: &str) -> String {
    if path == "." {
        String::new()
    } else {
        path.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn err(options: Value) -> ConfigError {
        resolve_value(options).expect_err("should be rejected")
    }

    #[test]
    fn empty_options_give_defaults() {
        assert_eq!(resolve_value(json!({})).unwrap(), Config::default());
    }

    #[test]
    fn deep_merge_keeps_siblings() {
        let config = resolve_value(json!({ "limits": { "timeout_s": 5 } })).unwrap();
        assert_eq!(config.limits.timeout_s, 5);
        assert_eq!(config.limits.memory_mb, Config::default().limits.memory_mb);
    }

    #[test]
    fn arrays_replace() {
        let config = resolve_value(json!({
            "preset": "dev_agent",
            "network": { "allow": ["example.com:443"] }
        }))
        .unwrap();
        assert_eq!(config.network.allow, vec!["example.com:443"]);
    }

    #[test]
    fn user_options_override_preset() {
        let config =
            resolve_value(json!({ "preset": "strict", "limits": { "timeout_s": 30 } })).unwrap();
        assert_eq!(config.limits.timeout_s, 30);
        assert_eq!(config.limits.memory_mb, 256);
    }

    #[test]
    fn unknown_keys_point_at_the_key() {
        let e = err(json!({ "limits": { "timeout": 5 } }));
        assert_eq!(
            (e.code, e.path.as_str()),
            (ErrorCode::UnknownKey, "limits.timeout")
        );
        let e = err(json!({ "netwrok": {} }));
        assert_eq!(
            (e.code, e.path.as_str()),
            (ErrorCode::UnknownKey, "netwrok")
        );
    }

    #[test]
    fn wrong_types_and_values() {
        let e = err(json!({ "limits": { "timeout_s": "60" } }));
        assert_eq!(
            (e.code, e.path.as_str()),
            (ErrorCode::InvalidType, "limits.timeout_s")
        );
        let e = err(json!({ "network": { "mode": "open" } }));
        assert_eq!(
            (e.code, e.path.as_str()),
            (ErrorCode::InvalidValue, "network.mode")
        );
        let e = err(
            json!({ "fs": { "mounts": [{ "host_path": "/a", "sandbox_path": "/b", "mode": "x" }] } }),
        );
        assert_eq!(
            (e.code, e.path.as_str()),
            (ErrorCode::InvalidValue, "fs.mounts[0].mode")
        );
    }

    #[test]
    fn root_and_preset_errors() {
        assert_eq!(err(json!([])).code, ErrorCode::InvalidType);
        assert_eq!(err(json!({ "preset": 1 })).code, ErrorCode::InvalidType);
        let e = err(json!({ "preset": "nope" }));
        assert_eq!(
            (e.code, e.path.as_str()),
            (ErrorCode::UnknownPreset, "preset")
        );
    }

    #[test]
    fn invalid_json_is_reported() {
        assert_eq!(resolve("{").unwrap_err().code, ErrorCode::InvalidJson);
    }

    #[test]
    fn every_preset_resolves() {
        for preset in Preset::ALL {
            resolve_value(json!({ "preset": preset.name() })).unwrap();
        }
    }

    #[test]
    fn error_display_names_the_path() {
        let e = err(json!([]));
        assert_eq!(e.to_string(), "(root): options must be an object");
    }
}
