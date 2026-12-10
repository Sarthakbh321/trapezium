//! Repo tasks. Run from anywhere in the repo:
//!
//! - `cargo xtask gen`: regenerate the config schema, defaults, presets and the TypeScript and
//!   Python config types from the Rust config types (the single source of truth), and the
//!   fixture registry lock (`tests/fixtures/registry/registry.lock.json`).
//! - `cargo xtask gen --check`: fail if any generated file is out of date (used by CI).
//! - `cargo xtask workloads`: validate the workload corpus (`tests/workloads`) and print the
//!   support summary. `cargo test` runs the same validation.

mod codegen;
mod workloads;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["gen"] => generate(false),
        ["gen", "--check"] => generate(true),
        ["workloads"] => {
            let entries = workloads::load(&repo_root().join("tests/workloads"))?;
            print!("{}", workloads::summary(&entries));
            Ok(())
        }
        _ => bail!("usage: cargo xtask gen [--check] | cargo xtask workloads"),
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn generate(check: bool) -> Result<()> {
    let root = repo_root();
    let files = codegen::all()?;
    let mut stale = Vec::new();
    for (rel, contents) in &files {
        let path = root.join(rel);
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if current == *contents {
            continue;
        }
        if check {
            stale.push(rel.clone());
        } else {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
            }
            std::fs::write(&path, contents)
                .with_context(|| format!("writing {}", path.display()))?;
            println!("wrote {rel}");
        }
    }
    if !stale.is_empty() {
        bail!(
            "generated files are out of date (run `cargo xtask gen`):\n  {}",
            stale.join("\n  ")
        );
    }
    Ok(())
}
