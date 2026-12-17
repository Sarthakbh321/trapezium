//! Runs the shared tool cases (`tests/conformance/cases/tools`) through the MCP server, with an
//! rmcp client: the results must match the tools called directly.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Value, json};
use trapezium_core::config;
use trapezium_core::sandbox::{Runtime, Sandbox};
use trapezium_mcp::Server;
use trapezium_testkit::conformance::{self, check_tool_step};
use trapezium_tools::Toolset;

async fn call(client: &RunningService<RoleClient, ()>, step: &Value) -> Value {
    let name = step["tool"].as_str().expect("tool").to_owned();
    let args = step["args"].as_object().cloned().unwrap_or_default();
    let result = client
        .call_tool(CallToolRequestParams::new(name).with_arguments(args))
        .await
        .unwrap();
    let result = serde_json::to_value(result).unwrap();
    let text: Vec<&str> = result["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["type"] == "text")
        .filter_map(|c| c["text"].as_str())
        .collect();
    json!({
        "text": text.join("\n"),
        "structured": result.get("structuredContent").cloned().unwrap_or(Value::Null),
        "is_error": result["isError"].as_bool().unwrap_or(false),
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn conformance_tool_cases_through_mcp() {
    let pyodide = conformance::pyodide_dir();
    let mut failures = Vec::new();
    for (name, case) in conformance::cases("tools") {
        if !conformance::runnable(&case, pyodide.is_some()) {
            eprintln!("skipped {name}: needs Pyodide");
            continue;
        }
        let options = conformance::host_options(&case).to_string();
        let pyodide = pyodide.clone();
        let sandbox = tokio::task::spawn_blocking(move || {
            let runtime = Runtime {
                worker: conformance::worker_binary(),
                pyodide,
            };
            Sandbox::new(config::resolve(&options).unwrap(), runtime).unwrap()
        })
        .await
        .unwrap();
        let (server_io, client_io) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move {
            let running = Server::new(sandbox, Toolset::new())
                .serve(server_io)
                .await
                .unwrap();
            let _ = running.waiting().await;
        });
        let client = ().serve(client_io).await.unwrap();
        for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
            let got = call(&client, step).await;
            if let Err(e) = check_tool_step(step, &got) {
                failures.push(format!("{name} step {i} ({}): {e}", step["tool"]));
                break;
            }
        }
        client.cancel().await.unwrap();
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
