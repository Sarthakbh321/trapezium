//! Engine behaviour without Pyodide: globals, ops, isolation from the host.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::json;
use trapezium_core::assets::Assets;
use trapezium_core::calls::VfsCalls;
use trapezium_engine::{Engine, EngineError};

fn engine() -> Engine {
    let mut assets = Assets::new();
    assets.insert("/assets/a.txt", b"hello".to_vec());
    assets.insert("/assets/mod.mjs", b"export const x = 41 + 1;".to_vec());
    assets.set_cwd("/assets");
    Engine::new(assets, VfsCalls::default()).unwrap()
}

fn eval(code: &str) -> Result<serde_json::Value, EngineError> {
    engine().eval("test.js", code.to_owned())
}

#[test]
fn evaluates_scripts_and_awaits_promises() {
    assert_eq!(eval("1 + 1").unwrap(), json!(2));
    assert_eq!(eval("undefined").unwrap(), json!(null));
    assert_eq!(
        eval("new Promise((r) => setTimeout(() => r('late'), 5))").unwrap(),
        json!("late")
    );
}

#[test]
fn errors_and_rejections_are_reported() {
    let err = eval("throw new TypeError('boom')").unwrap_err().to_string();
    assert!(err.contains("TypeError: boom"), "{err}");
    let err = eval("Promise.reject(new Error('nope'))")
        .unwrap_err()
        .to_string();
    assert!(err.contains("nope"), "{err}");
}

#[test]
fn console_output_is_captured_not_printed() {
    let mut e = engine();
    e.eval(
        "t.js",
        "console.log('out', 1); console.error('err'); print('p')".into(),
    )
    .unwrap();
    let out = e.take_output();
    assert_eq!(out.stdout, "out 1\np\n");
    assert_eq!(out.stderr, "err\n");
    assert_eq!(e.take_output(), Default::default());
}

#[test]
fn deno_internals_are_hidden() {
    assert_eq!(
        eval("[typeof Deno, typeof __bootstrap]").unwrap(),
        json!(["undefined", "undefined"])
    );
}

#[test]
fn assets_are_readable_relative_and_absolute() {
    assert_eq!(eval("read('/assets/a.txt')").unwrap(), json!("hello"));
    assert_eq!(eval("read('a.txt')").unwrap(), json!("hello"));
    assert_eq!(
        eval("new Uint8Array(readbuffer('a.txt')).length").unwrap(),
        json!(5)
    );
    assert_eq!(
        eval("read('a.txt', 'binary') instanceof Uint8Array").unwrap(),
        json!(true)
    );
    let err = eval("read('/etc/passwd')").unwrap_err().to_string();
    assert!(err.contains("no such asset"), "{err}");
    assert!(eval("load('a.txt')").is_err());
}

#[test]
fn modules_load_from_assets_and_the_vfs_only() {
    assert_eq!(
        eval("import('asset:///assets/mod.mjs').then((m) => m.x)").unwrap(),
        json!(42)
    );
    // `/assets/...` is a VFS path, not an asset; and the VFS here is empty.
    assert!(eval("import('/assets/mod.mjs')").is_err());
    assert!(eval("import('https://example.com/x.js')").is_err());
    assert!(eval("import('/etc/hosts')").is_err());
    assert!(eval("import('file:///etc/hosts')").is_err());
    assert!(eval("import('node:sqlite')").is_err());
    // Built-ins for capabilities the sandbox doesn't offer load, and fail when used.
    let err = eval("import('node:child_process').then((cp) => cp.spawnSync('ls'))")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("node:child_process spawnSync() is not available in the sandbox"),
        "{err}"
    );
}

#[test]
fn text_codecs() {
    assert_eq!(
        eval("new TextDecoder().decode(new TextEncoder().encode('héllo ✓'))").unwrap(),
        json!("héllo ✓")
    );
    assert_eq!(
        eval("new TextDecoder('latin1').decode(new Uint8Array([0xe9]))").unwrap(),
        json!("é")
    );
    assert_eq!(
        eval("new TextDecoder('utf-16le').decode(new Uint8Array([0x41, 0]))").unwrap(),
        json!("A")
    );
    assert_eq!(
        eval("new TextDecoder().decode(new Uint8Array([0xff]))").unwrap(),
        json!("\u{fffd}")
    );
    assert!(
        eval("new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array([0xff]))").is_err()
    );
    // As in Node: an unknown label fails when the decoder is made.
    let err = eval("new TextDecoder('no-such-encoding')")
        .unwrap_err()
        .to_string();
    assert!(err.contains("RangeError"), "{err}");
    assert_eq!(eval("btoa('hi!?')").unwrap(), json!("aGkhPw=="));
    assert_eq!(eval("atob('aGkhPw==')").unwrap(), json!("hi!?"));
    assert!(eval("btoa('✓')").is_err());
    assert!(eval("atob('a')").is_err());
}

#[test]
fn randomness_and_time() {
    assert_eq!(
        eval("crypto.getRandomValues(new Uint32Array(4)).length").unwrap(),
        json!(4)
    );
    assert!(eval("crypto.getRandomValues(new Uint8Array(65537))").is_err());
    assert!(eval("crypto.getRandomValues(new Float64Array(1))").is_err());
    assert_eq!(eval("typeof performance.now()").unwrap(), json!("number"));
}

#[test]
fn a_heap_bomb_stops_at_the_heap_limit() {
    let mut e =
        Engine::with_heap_limit(Assets::new(), VfsCalls::default(), Some(64 << 20)).unwrap();
    // Ordinary work fits.
    assert_eq!(
        e.eval("t.js", "new Array(1000).fill('x').length".into())
            .unwrap(),
        json!(1000)
    );
    let bomb = "const keep = []; for (;;) keep.push(new Array(100000).fill({ x: 1 }));";
    assert!(matches!(
        e.eval("bomb.js", bomb.into()),
        Err(EngineError::OutOfMemory)
    ));
    assert!(e.out_of_memory());
    // The engine refuses further work instead of running on a heap at its limit.
    assert!(matches!(
        e.eval("t.js", "1".into()),
        Err(EngineError::OutOfMemory)
    ));
    // Async code that grows the heap is stopped the same way.
    let mut e =
        Engine::with_heap_limit(Assets::new(), VfsCalls::default(), Some(64 << 20)).unwrap();
    let bomb = "(async () => { const keep = []; for (;;) { keep.push('x'.repeat(1 << 16) + keep.length); await null; } })()";
    assert!(matches!(
        e.eval("bomb.js", bomb.into()),
        Err(EngineError::OutOfMemory)
    ));
}
