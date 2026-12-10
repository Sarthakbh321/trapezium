//! Pyodide inside the engine. Needs the pinned distribution: `pnpm pyodide:fetch pandas`.
//! Set `TRZ_PYODIDE_DIR` to require it (CI does); otherwise the test is skipped when it's missing.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use serde_json::json;
use trapezium_core::assets::Assets;
use trapezium_core::calls::VfsCalls;
use trapezium_engine::Engine;

fn pyodide_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("TRZ_PYODIDE_DIR") {
        return Some(dir.into());
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pyodide/314.0.8");
    if dir.join("pyodide.asm.wasm").exists() {
        Some(dir)
    } else {
        eprintln!("skipped: run `pnpm pyodide:fetch pandas` (or set TRZ_PYODIDE_DIR)");
        None
    }
}

const BOOT: &str = r#"(async () => {
    const { bootPyodide } = globalThis[Symbol.for("trapezium.internal")];
    globalThis.pyodide = await bootPyodide();
})()"#;

#[test]
fn pyodide_boots_and_imports_pandas() {
    let Some(dir) = pyodide_dir() else { return };
    let mut assets = Assets::new();
    assets.insert_dir("/assets/pyodide", &dir).unwrap();
    assets.set_cwd("/assets/pyodide");
    let mut engine = Engine::new(assets, VfsCalls::default()).unwrap();
    engine.eval("boot.js", BOOT.into()).unwrap();

    let v = engine
        .eval(
            "v.js",
            r#"pyodide.runPython("import sys; sys.version_info[:2]").toJs()"#.into(),
        )
        .unwrap();
    assert_eq!(v, json!([3, 14]));

    let code = r#"
import pyodide_js
await pyodide_js.loadPackage("pandas")
import pandas as pd
print(pd.DataFrame({"a": [1, 2, 3]})["a"].sum())
"#;
    let run = format!(
        "pyodide.runPythonAsync({}).then(() => null)",
        serde_json::to_string(code).unwrap()
    );
    engine.eval("pandas.js", run).unwrap();
    assert!(engine.take_output().stdout.ends_with("6\n"));
}

#[test]
fn python_writes_go_to_the_vfs() {
    let Some(dir) = pyodide_dir() else { return };
    let mut assets = Assets::new();
    assets.insert_dir("/assets/pyodide", &dir).unwrap();
    assets.set_cwd("/assets/pyodide");
    let mut vfs = trapezium_vfs::Vfs::with_limits(trapezium_vfs::Limits {
        max_bytes: 1 << 20,
        max_files: 1000,
    });
    for d in ["/workspace", "/tmp", "/site"] {
        vfs.create_dir_all(d).unwrap();
    }
    vfs.write("/workspace/in.txt", b"input".to_vec()).unwrap();
    vfs.write("/site/lib.py", b"X = 1".to_vec()).unwrap();
    let calls = VfsCalls::new(vfs);
    let mut engine = Engine::new(assets, calls.clone()).unwrap();
    engine
        .eval(
            "boot.js",
            r#"(async () => {
                const { bootPyodide, mountVfs } = globalThis[Symbol.for("trapezium.internal")];
                globalThis.pyodide = await bootPyodide();
                mountVfs(pyodide, "/workspace");
                mountVfs(pyodide, "/tmp");
                mountVfs(pyodide, "/site", "/site", { readOnly: true });
                pyodide.runPython("import os; os.chdir('/workspace')");
            })()"#
                .into(),
        )
        .unwrap();
    let code = r#"
import errno, json, os, shutil, tempfile, zipfile

def err(fn):
    try:
        fn()
    except OSError as e:
        return errno.errorcode[e.errno]

def write_big():
    # Writes are buffered in the worker; a full filesystem is reported when the file is closed.
    with open("out/big.bin", "wb") as f:
        f.write(b"x" * (2 << 20))

open("in.txt", "a").write(" more")
os.makedirs("out/deep", exist_ok=True)
with open("out/data.json", "w") as f:
    json.dump({"n": 1}, f)
with open("out/data.json", "r+") as f:
    f.seek(6)
    f.write("2")
with open("out/log.txt", "w") as f:
    for i in range(3):
        f.write(f"line {i}\n")
        f.flush()
with zipfile.ZipFile("out/a.zip", "w") as z:
    z.writestr("x.txt", "zipped")
os.rename("out/deep", "out/renamed")
open("out/renamed/f.txt", "w").write("moved")
shutil.copytree("out/renamed", "out/copy")
os.remove("out/copy/f.txt")
os.rmdir("out/copy")
with tempfile.NamedTemporaryFile("w", dir="/tmp", suffix=".txt", delete=False) as t:
    t.write("temp")
os.truncate("out/log.txt", 7)
# Zip writers read each file's mtime (and refuse times before 1980).
with zipfile.ZipFile("out/from-disk.zip", "w") as z:
    z.write("in.txt")
os.utime("in.txt", (0, 1_700_000_000))
os.remove("out/from-disk.zip")
results = [
    open("in.txt").read(),
    json.load(open("out/data.json")),
    zipfile.ZipFile("out/a.zip").read("x.txt").decode(),
    sorted(os.listdir("out")),
    os.path.getsize("out/log.txt"),
    os.path.basename(t.name).endswith(".txt"),
    err(lambda: open("/site/new.py", "w")),
    err(lambda: os.rmdir("out")),
    err(write_big),
    os.path.exists("out/big.bin"),
    os.path.getmtime("in.txt"),
]
print(json.dumps(results))
"#;
    let run = format!(
        "pyodide.runPythonAsync({}).then(() => null)",
        serde_json::to_string(code).unwrap()
    );
    engine.eval("main.js", run).unwrap();
    let stdout = engine.take_output().stdout;
    let results: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(
        results,
        json!([
            "input more",
            {"n": 2},
            "zipped",
            ["a.zip", "data.json", "log.txt", "renamed"],
            7,
            true,
            "EACCES",
            "ENOTEMPTY",
            "ENOSPC",
            true,
            1_700_000_000.0
        ])
    );
    // Everything landed in the host's VFS.
    let vfs = calls.vfs();
    let read = |p: &str| String::from_utf8(vfs.read(p).unwrap().to_vec()).unwrap();
    assert_eq!(read("/workspace/out/renamed/f.txt"), "moved");
    assert_eq!(read("/workspace/out/log.txt"), "line 0\n");
    assert!(
        vfs.read_dir("/tmp")
            .unwrap()
            .iter()
            .any(|e| e.name.ends_with(".txt"))
    );
    assert!(!vfs.exists("/site/new.py"));
    // The failed write left an empty file (created by open(), before the write ran out of space).
    assert_eq!(vfs.metadata("/workspace/out/big.bin").unwrap().len, 0);
    assert_eq!(
        vfs.metadata("/workspace/in.txt").unwrap().modified_ms,
        1_700_000_000_000
    );
}
