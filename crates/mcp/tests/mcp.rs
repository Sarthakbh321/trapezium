//! The MCP server end to end: an rmcp client talks to it over an in-memory pipe, and the server
//! drives a real sandbox. Needs the worker binary (`cargo build -p trapezium-worker`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ReadResourceRequestParams};
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Value, json};
use trapezium_core::config;
use trapezium_core::sandbox::{Runtime, Sandbox};
use trapezium_mcp::Server;
use trapezium_tools::{HostAccess, Toolset};

/// A 1x1 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

fn runtime() -> Runtime {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let worker = std::env::var_os("TRAPEZIUM_WORKER")
        .map_or_else(|| root.join("target/debug/trapezium-worker"), PathBuf::from);
    assert!(
        worker.is_file(),
        "no worker at {}: run `cargo build -p trapezium-worker`",
        worker.display()
    );
    Runtime {
        worker,
        pyodide: None,
    }
}

async fn connect(tools: Toolset) -> RunningService<RoleClient, ()> {
    let sandbox = tokio::task::spawn_blocking(|| {
        Sandbox::new(config::resolve("{}").unwrap(), runtime()).unwrap()
    })
    .await
    .unwrap();
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = Server::new(sandbox, tools).serve(server_io).await.unwrap();
        running.waiting().await.unwrap();
    });
    ().serve(client_io).await.unwrap()
}

async fn call(client: &RunningService<RoleClient, ()>, name: &'static str, args: Value) -> Value {
    let Value::Object(args) = args else {
        panic!("arguments must be an object")
    };
    let result = client
        .call_tool(CallToolRequestParams::new(name).with_arguments(args))
        .await
        .unwrap();
    serde_json::to_value(result).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_introduces_itself_and_lists_the_tools() {
    let client = connect(Toolset::new()).await;
    let info = client.peer_info().unwrap();
    let server = info.server_info.as_ref().unwrap();
    assert_eq!(server.name, "trapezium");
    assert_eq!(server.version, trapezium_core::VERSION);
    assert!(info.instructions.as_deref().unwrap().contains("/workspace"));
    assert!(info.capabilities.tools.is_some() && info.capabilities.resources.is_some());

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    assert_eq!(names, ["shell", "run_code", "read_file", "write_file"]);
    let read = serde_json::to_value(&tools[2]).unwrap();
    assert_eq!(read["annotations"]["readOnlyHint"], true);
    assert_eq!(read["inputSchema"]["required"], json!(["path"]));
    assert_eq!(read["outputSchema"]["type"], "object");
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_return_text_structured_results_images_and_links() {
    let client = connect(Toolset::new()).await;

    let r = call(&client, "shell", json!({ "command": "echo hello" })).await;
    assert_eq!(
        r["content"][0]["text"],
        "exit code 0\n--- stdout ---\nhello"
    );
    assert_eq!(r["structuredContent"]["stdout"], "hello\n");
    assert_eq!(r["isError"], false);

    let r = call(
        &client,
        "write_file",
        json!({ "path": "chart.png", "content": PNG, "encoding": "base64" }),
    )
    .await;
    assert_eq!(r["content"][1]["type"], "resource_link");
    assert_eq!(r["content"][1]["uri"], "trapezium:///workspace/chart.png");
    assert_eq!(r["content"][1]["name"], "chart.png");

    let r = call(&client, "read_file", json!({ "path": "chart.png" })).await;
    assert_eq!(r["content"][1]["type"], "image");
    assert_eq!(r["content"][1]["mimeType"], "image/png");
    assert_eq!(r["content"][1]["data"], PNG);

    let r = call(
        &client,
        "read_file",
        json!({ "path": "chart.png", "encoding": "base64" }),
    )
    .await;
    assert_eq!(r["content"][0]["type"], "resource");
    assert_eq!(r["content"][0]["resource"]["blob"], PNG);

    // A tool that failed is a result the model reads, not a protocol error.
    let r = call(&client, "read_file", json!({ "path": "missing" })).await;
    assert_eq!(r["isError"], true);
    assert!(r.get("structuredContent").is_none());
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Error (not_found)")
    );

    // So are bad arguments: the model can fix them.
    let r = call(&client, "shell", json!({ "cmd": "ls" })).await;
    assert_eq!(r["isError"], true);
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("command")
    );

    // An unknown tool is the client's mistake: a protocol error.
    let err = client
        .call_tool(CallToolRequestParams::new("nope"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("nope"), "{err}");
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sandbox_files_are_resources() {
    let client = connect(Toolset::new()).await;
    call(
        &client,
        "write_file",
        json!({ "path": "data.csv", "content": "a,b\n1,2\n" }),
    )
    .await;
    call(&client, "shell", json!({ "command": "mkdir sub" })).await;

    let templates =
        serde_json::to_value(client.list_resource_templates(None).await.unwrap()).unwrap();
    assert_eq!(
        templates["resourceTemplates"][0]["uriTemplate"],
        "trapezium://{+path}"
    );

    let listed = serde_json::to_value(client.list_resources(None).await.unwrap()).unwrap();
    assert_eq!(
        listed["resources"],
        json!([{ "uri": "trapezium:///workspace/data.csv", "name": "data.csv", "mimeType": "text/csv", "size": 8 }])
    );

    let read = client
        .read_resource(ReadResourceRequestParams::new(
            "trapezium:///workspace/data.csv",
        ))
        .await
        .unwrap();
    let read = serde_json::to_value(read).unwrap();
    assert_eq!(read["contents"][0]["text"], "a,b\n1,2\n");
    assert_eq!(read["contents"][0]["mimeType"], "text/csv");

    for bad in [
        "trapezium:///workspace/missing",
        "trapezium:///workspace/sub",
        "file:///etc/passwd",
    ] {
        assert!(
            client
                .read_resource(ReadResourceRequestParams::new(bad))
                .await
                .is_err(),
            "{bad}"
        );
    }
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn host_tools_appear_only_with_folders() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("in.txt"), "from the host").unwrap();
    let out = tmp.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let host = HostAccess::new([tmp.path()], Some(out.as_path())).unwrap();
    let client = connect(Toolset::with_host_access(host)).await;

    let names: Vec<_> = client
        .list_all_tools()
        .await
        .unwrap()
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(names.ends_with(&["import_file".to_owned(), "save_file".to_owned()]));

    let r = call(&client, "import_file", json!({ "from": "in.txt" })).await;
    assert_eq!(r["structuredContent"]["to"], "/workspace/in.txt");
    let r = call(
        &client,
        "shell",
        json!({ "command": "tr a-z A-Z < in.txt > up.txt" }),
    )
    .await;
    assert_eq!(r["isError"], false);
    let r = call(&client, "save_file", json!({ "path": "up.txt" })).await;
    assert_eq!(r["isError"], false);
    assert_eq!(
        std::fs::read_to_string(out.join("up.txt")).unwrap(),
        "FROM THE HOST"
    );
    client.cancel().await.unwrap();
}
