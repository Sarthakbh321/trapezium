//! Deterministic fuzz replay on the stable toolchain: every committed seed and regression input,
//! plus every conformance case input, goes through the same property checks as the fuzz targets.
//!
//! Adding a crash: minimize it (`cargo fuzz tmin`), copy it to `fuzz/regressions/<target>/`, fix
//! the bug, and this test keeps it fixed.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use trapezium_testkit::fuzz::TARGETS;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

fn inputs(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<(PathBuf, Vec<u8>)> = entries
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file() && p.file_name().is_some_and(|n| n != ".gitkeep"))
        .map(|p| {
            let data = std::fs::read(&p).unwrap();
            (p, data)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn every_target_has_a_fuzz_binary_and_seeds() {
    let root = repo_root();
    for (name, _) in TARGETS {
        assert!(
            root.join(format!("fuzz/fuzz_targets/{name}.rs")).is_file(),
            "missing fuzz/fuzz_targets/{name}.rs"
        );
        assert!(
            !inputs(&root.join(format!("fuzz/seeds/{name}"))).is_empty(),
            "fuzz/seeds/{name}/ is empty"
        );
        assert!(
            root.join(format!("fuzz/regressions/{name}")).is_dir(),
            "missing fuzz/regressions/{name}/"
        );
    }
}

#[test]
fn replay_seeds_and_regressions() {
    let root = repo_root();
    for (name, check) in TARGETS {
        for kind in ["seeds", "regressions"] {
            for (path, data) in inputs(&root.join(format!("fuzz/{kind}/{name}"))) {
                // Report which file failed; the panic message says why.
                eprintln!("replaying {}", path.display());
                check(&data);
            }
        }
    }
}

#[test]
fn conformance_inputs_satisfy_the_resolve_config_properties() {
    let cases = repo_root().join("tests/conformance/cases/config");
    let all = inputs(&cases);
    assert!(!all.is_empty());
    for (path, data) in all {
        let case: serde_json::Value = serde_json::from_slice(&data).unwrap();
        eprintln!("replaying {}", path.display());
        trapezium_testkit::fuzz::resolve_config(case["input"].to_string().as_bytes());
    }
}
