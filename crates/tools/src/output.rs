//! What a tool call returns: content for the model, a structured result for code.

use serde::Serialize;
use serde_json::Value;

/// The result of a tool call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolOutput {
    /// What the model reads, in order.
    pub content: Vec<Content>,
    /// The same result as JSON, matching the tool's output schema. `None` when `is_error`.
    pub structured: Option<Value>,
    /// The tool ran but failed (a missing file, a timeout, a refused path). The content says why.
    pub is_error: bool,
}

impl ToolOutput {
    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text {
                text: message.into(),
            }],
            structured: None,
            is_error: true,
        }
    }

    /// The text parts, joined: what a text-only framework shows the model.
    #[must_use]
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        for item in &self.content {
            match item {
                Content::Text { text } => parts.push(text.clone()),
                Content::Image { mime_type, .. } => parts.push(format!("[{mime_type} image]")),
                Content::File { path, .. } => parts.push(format!("[file {path}]")),
                Content::Link { .. } => {}
            }
        }
        parts.join("\n")
    }
}

/// One piece of a tool result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    /// Text for the model.
    Text { text: String },
    /// An image the model can look at. `data` is base64.
    Image { mime_type: String, data: String },
    /// A sandbox file's bytes, base64, for callers that asked for them.
    File {
        path: String,
        mime_type: String,
        data: String,
    },
    /// A sandbox file the call wrote or read, by absolute path, for clients that can open it.
    Link {
        path: String,
        mime_type: String,
        size: u64,
    },
}
