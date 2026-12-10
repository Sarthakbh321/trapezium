//! Spike: boot Pyodide inside the engine from a local Pyodide distribution directory.
//!
//! `cargo run -p trapezium-engine --example pyodide_smoke -- <pyodide-dir> [python code]`

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Instant;

use trapezium_core::assets::Assets;
use trapezium_core::calls::VfsCalls;
use trapezium_engine::Engine;

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .expect("usage: pyodide_smoke <pyodide-dir> [code]");
    let code = args
        .next()
        .unwrap_or_else(|| "import sys; sys.version".into());

    let t = Instant::now();
    let mut assets = Assets::new();
    assets
        .insert_dir("/assets/pyodide", dir.as_ref())
        .expect("read pyodide dir");
    assets.set_cwd("/assets/pyodide");
    eprintln!(
        "assets: {} MB in {:?}",
        assets.total_bytes() / 1_000_000,
        t.elapsed()
    );

    let t = Instant::now();
    let mut engine = Engine::new(assets, VfsCalls::default()).expect("engine");
    eprintln!("isolate: {:?}", t.elapsed());

    let t = Instant::now();
    let boot = r#"(async () => {
        const { bootPyodide } = globalThis[Symbol.for("trapezium.internal")];
        globalThis.pyodide = await bootPyodide();
    })()"#;
    if let Err(e) = engine.eval("boot.js", boot.into()) {
        eprintln!("boot failed: {e}\n{:?}", engine.take_output());
        std::process::exit(1);
    }
    eprintln!("pyodide boot: {:?}", t.elapsed());

    let t = Instant::now();
    // `js:<body>` runs JS (as an async function body) instead of Python.
    let run = match code.strip_prefix("js:") {
        Some(js) => format!("(async () => {{ {js} }})()"),
        None => format!(
            "(async () => String(await pyodide.runPythonAsync({})))()",
            serde_json::to_string(&code).unwrap()
        ),
    };
    let result = engine.eval("run.js", run);
    eprintln!("run: {:?}", t.elapsed());
    let out = engine.take_output();
    print!("{}", out.stdout);
    eprint!("{}", out.stderr);
    match result {
        Ok(v) => println!("=> {v}"),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
