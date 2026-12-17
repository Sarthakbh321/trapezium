//! Runs the shared tool cases (`tests/conformance/cases/tools`) on the tools directly. The MCP
//! server runs the same files through MCP (`crates/mcp/tests/conformance.rs`), and so will each
//! binding and adapter: every surface must return the same results.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::{Value, json};
use trapezium_core::config;
use trapezium_core::sandbox::{Runtime, Sandbox};
use trapezium_testkit::conformance::{self, check_tool_step};
use trapezium_tools::{CallError, Content, Toolset};

/// A call as every runner reports it. Invalid arguments are a failed call, as MCP reports them.
fn call(tools: &Toolset, sb: &mut Sandbox, step: &Value) -> Value {
    let name = step["tool"].as_str().expect("tool");
    match tools.call(sb, name, step["args"].clone()) {
        Ok(out) => {
            let text: Vec<&str> = out
                .content
                .iter()
                .filter_map(|c| match c {
                    Content::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            json!({ "text": text.join("\n"), "structured": out.structured, "is_error": out.is_error })
        }
        Err(e @ CallError::InvalidArguments { .. }) => {
            json!({ "text": e.to_string(), "structured": null, "is_error": true })
        }
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn conformance_tool_cases() {
    let pyodide = conformance::pyodide_dir();
    let mut failures = Vec::new();
    for (name, case) in conformance::cases("tools") {
        if !conformance::runnable(&case, pyodide.is_some()) {
            eprintln!("skipped {name}: needs Pyodide");
            continue;
        }
        let config = config::resolve(&conformance::host_options(&case).to_string()).unwrap();
        let runtime = Runtime {
            worker: conformance::worker_binary(),
            pyodide: pyodide.clone(),
        };
        let mut sb = Sandbox::new(config, runtime).unwrap();
        let tools = Toolset::new();
        for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
            let got = call(&tools, &mut sb, step);
            if let Err(e) = check_tool_step(step, &got) {
                failures.push(format!("{name} step {i} ({}): {e}", step["tool"]));
                break;
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
