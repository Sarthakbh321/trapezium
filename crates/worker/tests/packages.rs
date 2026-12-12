//! Packages installed on the host into the VFS, then used by guest code in a worker (locked down
//! on Linux): TypeScript importing npm packages, Python importing PyPI wheels.
//!
//! The fixture tests are hermetic (local fixture registry). The `live_*` tests are spike exit
//! criterion 4 against the real npm registry and PyPI; they use the network, so they run only with
//! `TRZ_LIVE_REGISTRY=1`. Python tests need Pyodide (`pnpm pyodide:fetch` or `TRZ_PYODIDE_DIR`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use serde_json::json;
use trapezium_core::assets::Assets;
use trapezium_core::worker::{Worker, WorkerOptions};
use trapezium_pkg::{HttpFetch, npm, pypi};
use trapezium_testkit::registry::FixtureRegistry;
use trapezium_vfs::Vfs;

fn live() -> bool {
    let on = std::env::var_os("TRZ_LIVE_REGISTRY").is_some_and(|v| v == "1");
    if !on {
        eprintln!("skipped: set TRZ_LIVE_REGISTRY=1 to install from the real registries");
    }
    on
}

fn pyodide_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("TRZ_PYODIDE_DIR") {
        return Some(dir.into());
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pyodide/314.0.8");
    if dir.join("pyodide.asm.wasm").exists() {
        Some(dir)
    } else {
        eprintln!("skipped: run `pnpm pyodide:fetch` (or set TRZ_PYODIDE_DIR)");
        None
    }
}

fn spawn(assets: Assets, vfs: Vfs) -> Worker {
    let worker = Worker::spawn(WorkerOptions {
        program: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        assets,
        vfs,
        require_lockdown: cfg!(any(target_os = "linux", target_os = "macos")),
        clock: std::sync::Arc::new(trapezium_testkit::FakeClock::new()),
        memory_mb: 0,
        output_bytes: 1 << 20,
        network: trapezium_core::net::Network::default(),
    })
    .unwrap();
    eprintln!("lockdown: {:?}", worker.lockdown());
    worker
}

fn workspace() -> Vfs {
    let mut vfs = Vfs::new();
    vfs.create_dir_all("/workspace").unwrap();
    vfs
}

/// Run `/workspace/main.ts` and return its stdout.
fn run_ts(vfs: Vfs, main: &str) -> String {
    let mut vfs = vfs;
    vfs.write("/workspace/main.ts", main.as_bytes().to_vec())
        .unwrap();
    let mut worker = spawn(Assets::new(), vfs);
    let out = worker.run_module("/workspace/main.ts").unwrap();
    assert_eq!(out.result, Ok(json!(null)), "{}", out.stderr);
    out.stdout
}

/// A worker with Pyodide booted: the VFS site-packages mounted read-only, /workspace writable.
fn python_worker(dir: &Path, vfs: Vfs) -> Worker {
    let mut assets = Assets::new();
    assets.insert_dir("/assets/pyodide", dir).unwrap();
    assets.set_cwd("/assets/pyodide");
    let mut vfs = vfs;
    vfs.create_dir_all(pypi::SITE_PACKAGES).unwrap();
    let mut worker = spawn(assets, vfs);
    let site = serde_json::to_string(pypi::SITE_PACKAGES).unwrap();
    let boot = format!(
        r#"(async () => {{
            const {{ bootPyodide, mountVfs }} = globalThis[Symbol.for("trapezium.internal")];
            globalThis.pyodide = await bootPyodide();
            mountVfs(pyodide, {site}, {site}, {{ readOnly: true }});
            mountVfs(pyodide, "/workspace");
            pyodide.runPython(`import site, os; site.addsitedir({site}); os.chdir("/workspace")`);
        }})()"#
    );
    let out = worker.eval("boot.js", &boot).unwrap();
    assert_eq!(out.result, Ok(json!(null)), "{}", out.stderr);
    worker
}

/// Run Python `code` in a booted worker and return its stdout.
fn python(worker: &mut Worker, code: &str) -> String {
    let run = format!(
        "pyodide.runPythonAsync({}).then(() => null)",
        serde_json::to_string(code).unwrap()
    );
    let out = worker.eval("main.js", &run).unwrap();
    assert_eq!(out.result, Ok(json!(null)), "{}", out.stderr);
    out.stdout
}

/// Boot Pyodide, run `code`, return its stdout.
fn run_python(dir: &Path, vfs: Vfs, code: &str) -> String {
    python(&mut python_worker(dir, vfs), code)
}

#[test]
fn typescript_imports_npm_packages_from_the_vfs() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = workspace();
    npm::install(
        &mut vfs,
        &HttpFetch::trusting([registry.url()]),
        &registry.npm_url(),
        "/workspace",
        &["@fixture/greet"],
    )
    .unwrap();
    let stdout = run_ts(
        vfs,
        r#"
import greet from "@fixture/greet";
import pad from "fixture-pad";
const width: number = 4;
console.log(greet("ts"), pad.padEnd("x", width, "."));
"#,
    );
    assert_eq!(stdout, "hello,       ts x...\n");
}

#[test]
fn python_imports_pypi_wheels_from_the_vfs() {
    let Some(dir) = pyodide_dir() else { return };
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = workspace();
    vfs.write("/workspace/name.txt", b"py".to_vec()).unwrap();
    pypi::install(
        &mut vfs,
        &HttpFetch::trusting([registry.url()]),
        &registry.pypi_url(),
        pypi::SITE_PACKAGES,
        &["fixture-greet"],
        &pypi::pyodide_environment(),
    )
    .unwrap();
    let mut worker = python_worker(&dir, vfs);
    let stdout = python(
        &mut worker,
        r#"
import errno, fixture_greet
print(fixture_greet.greet(open("name.txt").read()))
print(fixture_greet.__file__)
try:
    open(fixture_greet.__file__, "a")
except OSError as e:
    print("site-packages is read-only:", errno.errorcode[e.errno])
with open("/workspace/new.txt", "w") as f:
    f.write("from python")
"#,
    );
    assert_eq!(
        stdout,
        format!(
            "hello,       py\n{}/fixture_greet/__init__.py\nsite-packages is read-only: EACCES\n",
            pypi::SITE_PACKAGES
        )
    );
    // JS in the same worker sees Python's file, and its own write reaches the host.
    let out = worker
        .eval(
            "js.js",
            r#"(async () => {
                const fs = (await import("node:fs")).default;
                fs.writeFileSync("/workspace/from-js.txt", fs.readFileSync("/workspace/new.txt", "utf8") + ", then js");
            })()"#,
        )
        .unwrap();
    assert_eq!(out.result, Ok(json!(null)), "{}", out.stderr);
    let stdout = python(&mut worker, r#"print(open("from-js.txt").read())"#);
    assert_eq!(stdout, "from python, then js\n");
    assert_eq!(
        &*worker.vfs().read("/workspace/from-js.txt").unwrap(),
        b"from python, then js"
    );
}

#[test]
fn live_typescript_with_zod_lodash_date_fns() {
    if !live() {
        return;
    }
    let mut vfs = workspace();
    let installed = npm::install(
        &mut vfs,
        &HttpFetch::new(),
        npm::NPMJS,
        "/workspace",
        &["zod", "lodash", "date-fns"],
    )
    .unwrap();
    eprintln!("installed: {installed:?}");
    let stdout = run_ts(
        vfs,
        r#"
import { z } from "zod";
import _ from "lodash";
import { addDays, formatISO } from "date-fns";

const User = z.object({ name: z.string(), age: z.number().int().min(0) });
type User = z.infer<typeof User>;
const users: User[] = [User.parse({ name: "ada", age: 36 }), User.parse({ name: "alan", age: 41 })];
const bad = User.safeParse({ name: "x", age: -1 });
const day = formatISO(addDays(new Date(Date.UTC(2024, 0, 30)), 3), { representation: "date" });
console.log(_.sumBy(users, "age"), _.map(users, "name").join(","), bad.success, day);
"#,
    );
    assert_eq!(stdout, "77 ada,alan false 2024-02-02\n");
}

#[test]
fn live_python_with_rich_tabulate_dateutil() {
    if !live() {
        return;
    }
    let Some(dir) = pyodide_dir() else { return };
    let mut vfs = workspace();
    let installed = pypi::install(
        &mut vfs,
        &HttpFetch::new(),
        pypi::PYPI,
        pypi::SITE_PACKAGES,
        &["rich", "tabulate", "python-dateutil"],
        &pypi::pyodide_environment(),
    )
    .unwrap();
    eprintln!("installed: {installed:?}");
    let stdout = run_python(
        &dir,
        vfs,
        r#"
from datetime import date
from dateutil.relativedelta import relativedelta
from tabulate import tabulate
from rich.console import Console
from rich.table import Table

print(date(2024, 1, 31) + relativedelta(months=1))
print(tabulate([["a", 1], ["b", 22]], headers=["k", "v"], tablefmt="github"))
table = Table("k", "v")
table.add_row("a", "1")
console = Console(width=40, color_system=None)
with console.capture() as capture:
    console.print(table)
print(capture.get().strip().splitlines()[1].replace(" ", ""))
"#,
    );
    assert_eq!(
        stdout,
        "2024-02-29\n| k   |   v |\n|-----|-----|\n| a   |   1 |\n| b   |  22 |\n┃k┃v┃\n"
    );
}
