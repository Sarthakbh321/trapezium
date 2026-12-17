//! Our tool specs and outputs in MCP's wire shapes. rmcp's model types are `non_exhaustive`, so they
//! are built from the JSON the spec defines (revision 2026-07-28) and checked by rmcp's
//! deserializers: a shape rmcp doesn't accept fails the tests, not a client.

use serde_json::{Value, json};
use trapezium_tools::{Content, ToolOutput, ToolSpec};

/// The URI scheme of sandbox files: `trapezium:///workspace/report.csv`.
pub(crate) const SCHEME: &str = "trapezium://";

/// The resource URI of a sandbox path.
pub(crate) fn uri(path: &str) -> String {
    format!("{SCHEME}{path}")
}

/// The sandbox path of a resource URI, if it is one of ours.
pub(crate) fn path_of(uri: &str) -> Option<&str> {
    uri.strip_prefix(SCHEME).filter(|p| p.starts_with('/'))
}

pub(crate) fn tool(spec: &ToolSpec) -> Value {
    json!({
        "name": spec.name,
        "title": spec.title,
        "description": spec.description,
        "inputSchema": spec.input_schema,
        "outputSchema": spec.output_schema,
        "annotations": {
            "title": spec.title,
            "readOnlyHint": spec.annotations.read_only,
            "destructiveHint": spec.annotations.destructive,
            "idempotentHint": spec.annotations.idempotent,
            "openWorldHint": spec.annotations.open_world,
        },
    })
}

pub(crate) fn content(item: &Content) -> Value {
    match item {
        Content::Text { text } => json!({ "type": "text", "text": text }),
        Content::Image { mime_type, data } => {
            json!({ "type": "image", "data": data, "mimeType": mime_type })
        }
        Content::File {
            path,
            mime_type,
            data,
        } => json!({
            "type": "resource",
            "resource": { "uri": uri(path), "mimeType": mime_type, "blob": data },
        }),
        Content::Link {
            path,
            mime_type,
            size,
        } => json!({
            "type": "resource_link",
            "uri": uri(path),
            "name": name(path),
            "mimeType": mime_type,
            "size": size,
        }),
    }
}

pub(crate) fn result(output: &ToolOutput) -> Value {
    let mut result = json!({
        "content": output.content.iter().map(content).collect::<Vec<_>>(),
        "isError": output.is_error,
    });
    if let Some(structured) = &output.structured {
        result["structuredContent"] = structured.clone();
    }
    result
}

/// A failed call the model should read (MCP puts these in the result, not in a protocol error).
pub(crate) fn error_result(message: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

/// The last component of a path: a resource's name.
pub(crate) fn name(path: &str) -> &str {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use rmcp::model::{CallToolResult, ContentBlock, Tool};
    use trapezium_core::config;
    use trapezium_tools::Toolset;

    use super::*;

    #[test]
    fn uris_round_trip() {
        assert_eq!(uri("/workspace/a b.csv"), "trapezium:///workspace/a b.csv");
        assert_eq!(path_of("trapezium:///workspace/x"), Some("/workspace/x"));
        assert_eq!(path_of("file:///workspace/x"), None);
        assert_eq!(path_of("trapezium://host/x"), None);
        assert_eq!(name("/workspace/data/a.csv"), "a.csv");
    }

    #[test]
    fn every_tool_is_a_valid_mcp_tool() {
        let config = config::resolve("{}").unwrap();
        for spec in Toolset::new().specs(&config) {
            let tool: Tool = serde_json::from_value(tool(&spec)).unwrap();
            assert_eq!(tool.name, spec.name);
            assert!(tool.output_schema.is_some());
        }
    }

    #[test]
    fn every_content_kind_is_valid_mcp_content() {
        let output = ToolOutput {
            content: vec![
                Content::Text { text: "hi".into() },
                Content::Image {
                    mime_type: "image/png".into(),
                    data: "AAAA".into(),
                },
                Content::File {
                    path: "/workspace/a.bin".into(),
                    mime_type: "application/octet-stream".into(),
                    data: "AAAA".into(),
                },
                Content::Link {
                    path: "/workspace/a.csv".into(),
                    mime_type: "text/csv".into(),
                    size: 3,
                },
            ],
            structured: Some(json!({ "ok": true })),
            is_error: false,
        };
        let parsed: CallToolResult = serde_json::from_value(result(&output)).unwrap();
        assert_eq!(parsed.content.len(), 4);
        assert!(matches!(parsed.content[1], ContentBlock::Image(_)));
        assert!(matches!(parsed.content[2], ContentBlock::Resource(_)));
        assert!(matches!(parsed.content[3], ContentBlock::ResourceLink(_)));
        assert_eq!(parsed.structured_content, Some(json!({ "ok": true })));
        assert_eq!(parsed.is_error, Some(false));
        let failed: CallToolResult = serde_json::from_value(error_result("no")).unwrap();
        assert_eq!(failed.is_error, Some(true));
    }
}
