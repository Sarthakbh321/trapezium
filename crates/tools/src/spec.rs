//! What a tool looks like to an agent: name, description, schemas and hints.

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::Serialize;
use serde_json::Value;

/// One tool, as an agent framework or MCP client sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSpec {
    /// The name the model calls it by: `snake_case`, stable across releases.
    pub name: &'static str,
    /// A short human-readable name, for client UIs.
    pub title: &'static str,
    /// What the tool does and when to use it, written for the model.
    pub description: String,
    /// JSON Schema (draft 2020-12) of the arguments: an object, with no `$ref`s.
    pub input_schema: Value,
    /// JSON Schema of the structured result of a successful call.
    pub output_schema: Value,
    pub annotations: Annotations,
}

/// Hints about a tool's effects, for clients deciding what to ask the user to approve. They describe
/// effects on the sandbox, except where a tool touches the host (`import_file`, `save_file`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Annotations {
    /// The tool changes nothing.
    pub read_only: bool,
    /// The tool may delete or overwrite existing data.
    pub destructive: bool,
    /// Calling it again with the same arguments has no further effect.
    pub idempotent: bool,
    /// The tool may reach outside the sandbox (the network, the host's files).
    pub open_world: bool,
}

/// The JSON Schema of `T`, inlined (some clients don't follow `$ref`), without the `$schema` and
/// `title` keys that tool schemas don't need.
pub(crate) fn schema_of<T: JsonSchema>() -> Value {
    let generator = SchemaSettings::draft2020_12()
        .with(|s| s.inline_subschemas = true)
        .into_generator();
    let mut schema = generator.into_root_schema_for::<T>().to_value();
    if let Some(object) = schema.as_object_mut() {
        object.remove("$schema");
        object.remove("title");
    }
    drop_number_formats(&mut schema);
    schema
}

/// schemars marks integers with Rust's types (`"format": "uint64"`). Those aren't JSON Schema
/// formats, and validators in MCP clients warn about them; `minimum` already says what matters.
fn drop_number_formats(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            let rust_number = map.get("format").and_then(Value::as_str).is_some_and(|f| {
                matches!(
                    f,
                    "int8"
                        | "int16"
                        | "int32"
                        | "int64"
                        | "uint8"
                        | "uint16"
                        | "uint32"
                        | "uint64"
                        | "uint"
                        | "int"
                        | "float"
                        | "double"
                )
            });
            if rust_number {
                map.remove("format");
            }
            map.values_mut().for_each(drop_number_formats);
        }
        Value::Array(items) => items.iter_mut().for_each(drop_number_formats),
        _ => {}
    }
}
