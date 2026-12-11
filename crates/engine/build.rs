//! Compiles the JavaScript of Deno's extensions into the engine.
//!
//! deno_core's `extension!` records each extension file by its absolute path on the build machine
//! and reads it from disk when a runtime starts, unless the embedder boots from a snapshot. A worker
//! that runs anywhere else (or locked down, where no file can be opened) can't do that. deno_core
//! leaves embedding these "residual" sources to the embedder's build script: this one finds the
//! extension crates through `cargo metadata` and generates an `include_str!` for every script in
//! them, keyed by the path deno_core records. `src/embed.rs` swaps them in at startup. Nothing is
//! copied: the sources are always the resolved crate versions'.

// A build script reports failure by panicking.
#![allow(clippy::expect_used)]

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};
use std::{env, fs};

/// The Deno extension crates the engine includes.
const CRATES: &[&str] = &["deno_webidl", "deno_web", "deno_fetch"];

/// Directories of a crate that hold no extension sources.
const SKIP: &[&str] = &["tests", "benches", "examples", "target", "node_modules"];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let manifest = manifest.join("Cargo.toml");
    let target = env::var("TARGET").expect("TARGET");
    // Only the target's packages: a build downloads no others, and offline metadata needs them all.
    // Offline first; a build that skipped some (another member's dev-dependencies) lets cargo
    // fetch them.
    let output = metadata(&manifest, &target, true);
    let output = if output.status.success() {
        output
    } else {
        metadata(&manifest, &target, false)
    };
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("cargo metadata output");
    if let Some(root) = metadata["workspace_root"].as_str() {
        println!(
            "cargo:rerun-if-changed={}",
            Path::new(root).join("Cargo.lock").display()
        );
    }

    let mut files = Vec::new();
    for package in metadata["packages"].as_array().expect("packages") {
        let name = package["name"].as_str().unwrap_or_default();
        if !CRATES.contains(&name) {
            continue;
        }
        let path = Path::new(package["manifest_path"].as_str().expect("manifest_path"));
        let dir = path.parent().expect("crate directory");
        scripts(dir, &mut files);
    }
    files.sort();
    files.dedup();
    assert!(!files.is_empty(), "no sources found for {CRATES:?}");

    // deno_core requires extension code to be ASCII; `ascii_str_include!` checks it at compile time.
    let mut code = String::from("pub(crate) static SOURCES: &[(&str, FastStaticString)] = &[\n");
    for file in &files {
        let key = normalize(file);
        writeln!(
            code,
            "    ({key:?}, deno_core::ascii_str_include!({file:?})),"
        )
        .expect("write");
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("deno_sources.rs");
    fs::write(out, code).expect("write deno_sources.rs");
}

/// `cargo metadata` for the packages built for `target`.
fn metadata(manifest: &Path, target: &str, offline: bool) -> Output {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let mut command = Command::new(cargo);
    command.args([
        "metadata",
        "--format-version",
        "1",
        "--filter-platform",
        target,
    ]);
    if offline {
        command.arg("--offline");
    }
    command
        .arg("--manifest-path")
        .arg(manifest)
        .output()
        .expect("run cargo metadata")
}

/// Every `.js` / `.ts` file under `dir` (type declarations aside).
fn scripts(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if !SKIP.contains(&name.as_ref()) && !name.starts_with('.') {
                scripts(&path, files);
            }
        } else if (name.ends_with(".js") || name.ends_with(".ts")) && !name.ends_with(".d.ts") {
            files.push(path);
        }
    }
}

/// The path without `.` components, as `src/embed.rs` normalizes deno_core's recorded paths.
fn normalize(path: &Path) -> String {
    path.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
}
