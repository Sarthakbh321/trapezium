//! Repo tasks. Run from anywhere in the repo:
//!
//! - `cargo xtask gen`: regenerate the config schema, defaults, presets and the TypeScript and
//!   Python config types from the Rust config types (the single source of truth), and the
//!   fixture registry lock (`tests/fixtures/registry/registry.lock.json`).
//! - `cargo xtask gen --check`: fail if any generated file is out of date (used by CI).
//! - `cargo xtask workloads [--markdown | --json]`: validate the workload corpus (`tests/workloads`)
//!   and print the support summary, or the corpus as JSON for the runner. `cargo test` runs the
//!   same validation.
//!
//! Output is coloured on a terminal (see `ui`).

mod codegen;
mod ui;
mod workloads;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            ui::error(&format!("{err:#}"));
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
            workloads::print_summary(&entries);
            Ok(())
        }
        ["workloads", "--markdown"] => {
            let entries = workloads::load(&repo_root().join("tests/workloads"))?;
            print!("{}", workloads::summary(&entries));
            Ok(())
        }
        ["workloads", "--json"] => {
            let entries = workloads::load(&repo_root().join("tests/workloads"))?;
            println!("{}", workloads::to_json(&entries)?);
            Ok(())
        }
        _ => {
            bail!("usage: cargo xtask gen [--check] | cargo xtask workloads [--markdown | --json]")
        }
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn generate(check: bool) -> Result<()> {
    use comfy_table::Color;

    let root = repo_root();
    let files = codegen::all()?;
    let mut stale = Vec::new();
    let mut written = 0;
    let mut table = ui::table(&["Generated file", "Status"], &[]);
    for (rel, contents) in &files {
        let path = root.join(rel);
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        let status = if current == *contents {
            ui::cell("up to date", Color::Green)
        } else if check {
            stale.push(rel.clone());
            ui::cell("out of date", Color::Red)
        } else {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
            }
            std::fs::write(&path, contents)
                .with_context(|| format!("writing {}", path.display()))?;
            written += 1;
            ui::cell("written", Color::Cyan)
        };
        table.add_row(vec![comfy_table::Cell::new(rel), status]);
    }
    ui::heading(if check {
        "Checking generated files"
    } else {
        "Generating files"
    });
    println!("{table}");
    if !stale.is_empty() {
        bail!(
            "{} generated file(s) out of date: run `pnpm gen` and commit the result",
            stale.len()
        );
    }
    match (check, written) {
        (true, _) => ui::ok(&format!(
            "all {} generated files are up to date",
            files.len()
        )),
        (false, 0) => ui::ok("nothing to do: every generated file was already up to date"),
        (false, n) => ui::ok(&format!("wrote {n} of {} generated files", files.len())),
    }
    Ok(())
}
