//! Each tool on a real sandbox (worker, VFS, shell). Needs the worker binary: `cargo test
//! --workspace` builds it; alone, run `cargo build -p trapezium-worker` first. The Python cases
//! need Pyodide (`pnpm pyodide:fetch`) and are skipped without it unless `TRZ_PYODIDE_DIR` is set.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use trapezium_core::config;
use trapezium_core::sandbox::{Runtime, Sandbox};
use trapezium_tools::{CallError, Content, HostAccess, ToolOutput, Toolset};

const PYODIDE_VERSION: &str = "314.0.8";
/// A 1x1 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn pyodide() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("TRZ_PYODIDE_DIR") {
        return Some(PathBuf::from(dir));
    }
    let dir = root().join("target/pyodide").join(PYODIDE_VERSION);
    dir.join("pyodide.asm.wasm").is_file().then_some(dir)
}

fn runtime() -> Runtime {
    let worker = std::env::var_os("TRAPEZIUM_WORKER").map_or_else(
        || root().join("target/debug/trapezium-worker"),
        PathBuf::from,
    );
    assert!(
        worker.is_file(),
        "no worker at {}: run `cargo build -p trapezium-worker`",
        worker.display()
    );
    Runtime {
        worker,
        pyodide: pyodide(),
    }
}

fn sandbox_with(options: &Value) -> Sandbox {
    let config = config::resolve(&options.to_string()).unwrap();
    Sandbox::new(config, runtime()).unwrap()
}

fn sandbox() -> Sandbox {
    sandbox_with(&json!({}))
}

fn call(tools: &Toolset, sb: &mut Sandbox, name: &str, args: Value) -> ToolOutput {
    tools.call(sb, name, args).unwrap()
}

fn ok(out: &ToolOutput) -> &Value {
    assert!(!out.is_error, "the call failed: {}", out.text());
    out.structured.as_ref().unwrap()
}

fn has_ref(v: &Value) -> bool {
    match v {
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k == "$ref" || k == "$defs" || has_ref(v)),
        Value::Array(items) => items.iter().any(has_ref),
        _ => false,
    }
}

#[test]
fn the_tools_depend_on_host_access_and_have_self_contained_schemas() {
    let config = config::resolve("{}").unwrap();
    let names =
        |tools: &Toolset| -> Vec<&str> { tools.specs(&config).iter().map(|s| s.name).collect() };
    assert_eq!(
        names(&Toolset::new()),
        ["shell", "run_code", "read_file", "write_file"]
    );
    let tmp = tempfile::tempdir().unwrap();
    let both = Toolset::with_host_access(HostAccess::new([tmp.path()], Some(tmp.path())).unwrap());
    assert_eq!(
        names(&both),
        [
            "shell",
            "run_code",
            "read_file",
            "write_file",
            "import_file",
            "save_file"
        ]
    );
    for spec in both.specs(&config) {
        assert_eq!(spec.input_schema["type"], "object", "{}", spec.name);
        assert_eq!(spec.output_schema["type"], "object", "{}", spec.name);
        assert!(!has_ref(&spec.input_schema), "{}", spec.name);
        assert!(!has_ref(&spec.output_schema), "{}", spec.name);
        assert!(
            !spec.output_schema.to_string().contains("uint64"),
            "{}",
            spec.name
        );
        assert!(spec.input_schema.get("$schema").is_none(), "{}", spec.name);
    }
    let shell = &both.specs(&config)[0];
    assert!(shell.description.contains("/workspace"));
    assert!(shell.description.contains("no network access"));
    assert_eq!(shell.input_schema["required"], json!(["command"]));
    assert_eq!(shell.input_schema["additionalProperties"], json!(false));
}

#[test]
fn run_code_describes_only_the_enabled_languages() {
    let js_only = json!({ "runtimes": { "python": { "enabled": false } } });
    let config = config::resolve(&js_only.to_string()).unwrap();
    let specs = Toolset::new().specs(&config);
    let run_code = specs.iter().find(|s| s.name == "run_code").unwrap();
    assert!(!run_code.description.contains("Python"));
    assert!(run_code.description.contains("JavaScript"));
}

#[test]
fn bad_calls_are_caller_errors() {
    let mut sb = sandbox();
    let tools = Toolset::new();
    assert_eq!(
        tools.call(&mut sb, "nope", json!({})),
        Err(CallError::UnknownTool("nope".into()))
    );
    // Host tools don't exist without host access.
    assert!(matches!(
        tools.call(&mut sb, "import_file", json!({ "from": "x" })),
        Err(CallError::UnknownTool(_))
    ));
    for args in [
        json!({}),
        json!({ "command": 1 }),
        json!({ "command": "ls", "extra": 1 }),
    ] {
        assert!(matches!(
            tools.call(&mut sb, "shell", args),
            Err(CallError::InvalidArguments { .. })
        ));
    }
}

#[test]
fn shell_reports_output_and_exit_codes() {
    let mut sb = sandbox();
    let tools = Toolset::new();
    let out = call(
        &tools,
        &mut sb,
        "shell",
        json!({ "command": "echo hi; echo oops >&2" }),
    );
    let s = ok(&out);
    assert_eq!(s["stdout"], "hi\n");
    assert_eq!(s["stderr"], "oops\n");
    assert_eq!(s["exit_code"], 0);
    assert_eq!(
        out.text(),
        "exit code 0\n--- stdout ---\nhi\n--- stderr ---\noops"
    );
    // A failing command is a result for the model, not a failed call.
    let out = call(&tools, &mut sb, "shell", json!({ "command": "exit 3" }));
    assert_eq!(ok(&out)["exit_code"], 3);
    // State carries over between calls.
    call(
        &tools,
        &mut sb,
        "shell",
        json!({ "command": "mkdir d && cd d && X=5" }),
    );
    let out = call(
        &tools,
        &mut sb,
        "shell",
        json!({ "command": "echo $X $(pwd)" }),
    );
    assert_eq!(ok(&out)["stdout"], "5 /workspace/d\n");
}

#[test]
fn run_code_runs_javascript_and_typescript() {
    let mut sb = sandbox();
    let tools = Toolset::new();
    let out = call(
        &tools,
        &mut sb,
        "run_code",
        json!({ "language": "javascript", "code": "console.log(6 * 7)" }),
    );
    assert_eq!(ok(&out)["stdout"], "42\n");
    let out = call(
        &tools,
        &mut sb,
        "run_code",
        json!({ "language": "typescript", "code": "const n: number = 2; console.log(n + 1)" }),
    );
    assert_eq!(ok(&out)["stdout"], "3\n");
    let out = call(
        &tools,
        &mut sb,
        "run_code",
        json!({ "language": "javascript", "code": "throw new Error('bad')" }),
    );
    let s = ok(&out);
    assert_ne!(s["exit_code"], 0);
    assert!(s["stderr"].as_str().unwrap().contains("bad"));
    assert!(matches!(
        tools.call(
            &mut sb,
            "run_code",
            json!({ "language": "ruby", "code": "" })
        ),
        Err(CallError::InvalidArguments { .. })
    ));
}

#[test]
fn run_code_keeps_python_state() {
    if pyodide().is_none() {
        eprintln!("skipped: run `pnpm pyodide:fetch` (or set TRZ_PYODIDE_DIR)");
        return;
    }
    let mut sb = sandbox();
    let tools = Toolset::new();
    call(
        &tools,
        &mut sb,
        "run_code",
        json!({ "language": "python", "code": "x = 20" }),
    );
    let out = call(
        &tools,
        &mut sb,
        "run_code",
        json!({ "language": "python", "code": "print(x + 1)" }),
    );
    assert_eq!(ok(&out)["stdout"], "21\n");
}

#[test]
fn files_are_written_and_read_back() {
    let mut sb = sandbox();
    let tools = Toolset::new();
    let out = call(
        &tools,
        &mut sb,
        "write_file",
        json!({ "path": "notes/a.txt", "content": "héllo \"quoted\" $HOME\n" }),
    );
    assert_eq!(ok(&out)["path"], "/workspace/notes/a.txt");
    assert!(
        matches!(&out.content[1], Content::Link { path, .. } if path == "/workspace/notes/a.txt")
    );

    let out = call(
        &tools,
        &mut sb,
        "read_file",
        json!({ "path": "/workspace/notes/a.txt" }),
    );
    assert_eq!(ok(&out)["kind"], "text");
    assert_eq!(ok(&out)["mime_type"], "text/plain");
    assert!(
        matches!(&out.content[0], Content::Text { text } if text == "héllo \"quoted\" $HOME\n")
    );

    // A folder is listed.
    let out = call(&tools, &mut sb, "read_file", json!({ "path": "notes" }));
    assert_eq!(ok(&out)["kind"], "directory");
    assert!(out.text().contains("a.txt (22 B)"), "{}", out.text());

    // Missing files fail visibly to the model.
    let out = call(
        &tools,
        &mut sb,
        "read_file",
        json!({ "path": "missing.txt" }),
    );
    assert!(out.is_error);
    assert!(
        out.text().starts_with("Error (not_found):"),
        "{}",
        out.text()
    );
}

#[test]
fn binary_files_and_images() {
    let mut sb = sandbox();
    let tools = Toolset::new();
    let out = call(
        &tools,
        &mut sb,
        "write_file",
        json!({ "path": "dot.png", "content": PNG, "encoding": "base64" }),
    );
    assert_eq!(ok(&out)["size"], 70);

    let out = call(&tools, &mut sb, "read_file", json!({ "path": "dot.png" }));
    assert_eq!(ok(&out)["kind"], "image");
    assert!(
        matches!(&out.content[1], Content::Image { mime_type, data } if mime_type == "image/png" && data == PNG)
    );

    let out = call(
        &tools,
        &mut sb,
        "read_file",
        json!({ "path": "dot.png", "encoding": "base64" }),
    );
    assert!(matches!(&out.content[0], Content::File { data, .. } if data == PNG));

    sb.fs_write("blob.bin", vec![0, 1, 2, 255]).unwrap();
    let out = call(&tools, &mut sb, "read_file", json!({ "path": "blob.bin" }));
    assert_eq!(ok(&out)["kind"], "binary");
    assert!(out.text().contains("binary file"));

    let out = call(
        &tools,
        &mut sb,
        "write_file",
        json!({ "path": "x", "content": "%%%", "encoding": "base64" }),
    );
    assert!(out.is_error);
    assert!(out.text().contains("base64"));
}

#[test]
fn long_text_is_cut() {
    let mut sb = sandbox();
    let tools = Toolset::new();
    sb.fs_write("big.txt", "a".repeat(200 * 1024).into_bytes())
        .unwrap();
    let out = call(&tools, &mut sb, "read_file", json!({ "path": "big.txt" }));
    assert_eq!(ok(&out)["truncated"], true);
    assert!(
        out.text()
            .contains("Showing the first 128.0 KiB of 200.0 KiB")
    );
}

#[test]
fn import_file_copies_only_from_allowed_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let allowed = tmp.path().join("allowed");
    std::fs::create_dir(&allowed).unwrap();
    std::fs::write(allowed.join("data.csv"), "a,b\n1,2\n").unwrap();
    std::fs::write(tmp.path().join("secret.txt"), "s").unwrap();
    let tools = Toolset::with_host_access(HostAccess::new([&allowed], None::<&PathBuf>).unwrap());
    let mut sb = sandbox();

    let out = call(
        &tools,
        &mut sb,
        "import_file",
        json!({ "from": "data.csv" }),
    );
    assert_eq!(ok(&out)["to"], "/workspace/data.csv");
    assert_eq!(sb.fs_read("data.csv").unwrap(), b"a,b\n1,2\n");

    // An existing file is kept unless the call asks to replace it.
    let out = call(
        &tools,
        &mut sb,
        "import_file",
        json!({ "from": "data.csv" }),
    );
    assert!(out.is_error && out.text().contains("already exists"));
    let out = call(
        &tools,
        &mut sb,
        "import_file",
        json!({ "from": allowed.join("data.csv"), "to": "in/d.csv", "overwrite": true }),
    );
    assert_eq!(ok(&out)["to"], "/workspace/in/d.csv");

    // Outside the allowed folder.
    for from in [
        "../secret.txt",
        tmp.path().join("secret.txt").to_str().unwrap(),
    ] {
        let out = call(&tools, &mut sb, "import_file", json!({ "from": from }));
        assert!(
            out.is_error && out.text().contains("outside"),
            "{}",
            out.text()
        );
    }
    assert!(!sb.fs_exists("secret.txt").unwrap());
}

#[test]
fn import_file_respects_the_sandbox_quota() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("big"), vec![b'x'; 4096]).unwrap();
    let tools = Toolset::with_host_access(HostAccess::new([tmp.path()], None).unwrap());
    let mut sb = sandbox_with(&json!({ "fs": { "max_bytes": 1024 } }));
    let out = call(&tools, &mut sb, "import_file", json!({ "from": "big" }));
    assert!(
        out.is_error && out.text().contains("free"),
        "{}",
        out.text()
    );
    assert!(!sb.fs_exists("big").unwrap());
}

#[test]
fn save_file_writes_only_into_the_output_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let out_dir = tmp.path().join("out");
    std::fs::create_dir(&out_dir).unwrap();
    let tools = Toolset::with_host_access(
        HostAccess::new(std::iter::empty::<&Path>(), Some(&out_dir)).unwrap(),
    );
    let mut sb = sandbox();
    sb.fs_write("report.txt", b"done".to_vec()).unwrap();

    let out = call(
        &tools,
        &mut sb,
        "save_file",
        json!({ "path": "report.txt" }),
    );
    ok(&out);
    assert_eq!(std::fs::read(out_dir.join("report.txt")).unwrap(), b"done");

    let out = call(
        &tools,
        &mut sb,
        "save_file",
        json!({ "path": "report.txt" }),
    );
    assert!(out.is_error && out.text().contains("already exists"));
    sb.fs_write("report.txt", b"v2".to_vec()).unwrap();
    let out = call(
        &tools,
        &mut sb,
        "save_file",
        json!({ "path": "report.txt", "overwrite": true }),
    );
    ok(&out);
    assert_eq!(std::fs::read(out_dir.join("report.txt")).unwrap(), b"v2");

    let out = call(
        &tools,
        &mut sb,
        "save_file",
        json!({ "path": "report.txt", "name": "../escaped.txt" }),
    );
    assert!(out.is_error);
    assert!(!tmp.path().join("escaped.txt").exists());

    let out = call(&tools, &mut sb, "save_file", json!({ "path": "missing" }));
    assert!(out.is_error && out.text().contains("not_found"));
}
