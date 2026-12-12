//! The worker process end to end: spawn, handshake, eval, assets over IPC, lockdown policy.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::json;
use trapezium_core::assets::Assets;
use trapezium_core::worker::{Worker, WorkerError, WorkerOptions};

fn options(assets: Assets) -> WorkerOptions {
    WorkerOptions {
        program: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        assets,
        vfs: trapezium_vfs::Vfs::new(),
        // Lockdown is checked by `lockdown_*` tests; these run everywhere.
        require_lockdown: false,
        clock: std::sync::Arc::new(trapezium_testkit::FakeClock::new()),
        memory_mb: 0,
        output_bytes: 1 << 20,
        network: trapezium_core::net::Network::default(),
    }
}

#[test]
fn evaluates_js_and_captures_output() {
    let mut w = Worker::spawn(options(Assets::new())).unwrap();
    let out = w
        .eval("a.js", "console.log('hi'); console.error('e'); 6 * 7")
        .unwrap();
    assert_eq!(out.result, Ok(json!(42)));
    assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("hi\n", "e\n"));
    // State persists between evals in the same worker.
    w.eval("b.js", "globalThis.x = 1").unwrap();
    assert_eq!(w.eval("c.js", "x + 1").unwrap().result, Ok(json!(2)));
}

#[test]
fn guest_errors_are_results_not_failures() {
    let mut w = Worker::spawn(options(Assets::new())).unwrap();
    let out = w.eval("a.js", "throw new Error('nope')").unwrap();
    assert!(out.result.unwrap_err().contains("nope"));
    assert_eq!(w.eval("b.js", "1").unwrap().result, Ok(json!(1)));
}

#[test]
fn assets_and_modules_are_served_by_the_host() {
    let mut assets = Assets::new();
    assets.insert("/assets/m.mjs", b"export default 'from host';".to_vec());
    assets.insert("/assets/t.txt", b"text".to_vec());
    let mut w = Worker::spawn(options(assets)).unwrap();
    assert_eq!(
        w.eval("a.js", "read('/assets/t.txt')").unwrap().result,
        Ok(json!("text"))
    );
    let out = w
        .eval(
            "b.js",
            "import('asset:///assets/m.mjs').then((m) => m.default)",
        )
        .unwrap();
    assert_eq!(out.result, Ok(json!("from host")));
    assert!(w.eval("c.js", "read('/nope')").unwrap().result.is_err());
}

#[test]
fn worker_environment_is_empty() {
    let mut w = Worker::spawn(options(Assets::new())).unwrap();
    // `process` is the Node layer's: nothing from the host's env, argv or cwd reaches the guest.
    // No `Deno`, and no global `require` (as in a Node ES module).
    let out = w
        .eval(
            "a.js",
            "[Object.keys(process.env), process.argv, process.cwd(), typeof Deno, typeof require]",
        )
        .unwrap();
    assert_eq!(
        out.result,
        Ok(json!([
            [],
            ["/usr/local/bin/node"],
            "/workspace",
            "undefined",
            "undefined"
        ]))
    );
}

#[test]
fn missing_binary_is_a_spawn_error() {
    let mut o = options(Assets::new());
    o.program = "/nonexistent/trapezium-worker".into();
    assert!(matches!(Worker::spawn(o), Err(WorkerError::Spawn { .. })));
}

#[test]
fn lockdown_required_fails_closed_when_unavailable() {
    let mut o = options(Assets::new());
    o.require_lockdown = true;
    match Worker::spawn(o) {
        Ok(w) => assert!(
            w.lockdown().is_locked(),
            "spawned without lockdown: {:?}",
            w.lockdown()
        ),
        Err(WorkerError::NotLocked(report)) => {
            assert!(!report.is_locked());
            // Linux and macOS must always manage it (no privileges needed).
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            panic!("worker not locked: {report:?}");
        }
        Err(e) => panic!("unexpected: {e}"),
    }
}

#[test]
fn guest_writes_reach_the_host_vfs_stamped_by_its_clock() {
    let mut vfs = trapezium_vfs::Vfs::new();
    vfs.create_dir_all("/workspace").unwrap();
    let mut w = Worker::spawn(WorkerOptions {
        vfs,
        ..options(Assets::new())
    })
    .unwrap();
    let out = w
        .eval(
            "w.js",
            r#"(async () => {
                const fs = (await import("node:fs")).default;
                fs.mkdirSync("/workspace/out");
                fs.writeFileSync("/workspace/out/r.txt", "report");
                return fs.statSync("/workspace/out/r.txt").mtime.toISOString();
            })()"#,
        )
        .unwrap();
    // FakeClock starts at 2026-01-01T00:00:00Z.
    assert_eq!(
        out.result,
        Ok(json!("2026-01-01T00:00:00.000Z")),
        "{}",
        out.stderr
    );
    assert_eq!(&*w.vfs().read("/workspace/out/r.txt").unwrap(), b"report");
}
