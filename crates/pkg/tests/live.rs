//! The spike's install criterion against the real npm registry and PyPI. Uses the network, so it
//! isn't a gating test: it runs only with `TRZ_LIVE_REGISTRY=1`.

#![allow(clippy::unwrap_used)]

use trapezium_pkg::{HttpFetch, npm, pypi};
use trapezium_vfs::Vfs;

fn enabled() -> bool {
    let on = std::env::var_os("TRZ_LIVE_REGISTRY").is_some_and(|v| v == "1");
    if !on {
        eprintln!("skipped: set TRZ_LIVE_REGISTRY=1 to install from the real registries");
    }
    on
}

#[test]
fn installs_zod_lodash_date_fns_from_npm() {
    if !enabled() {
        return;
    }
    let mut vfs = Vfs::new();
    let installed = npm::install(
        &mut vfs,
        &HttpFetch::new(),
        npm::NPMJS,
        "/workspace",
        &["zod", "lodash", "date-fns"],
    )
    .unwrap();
    for i in &installed {
        eprintln!("{} {} -> {}", i.name, i.version, i.path);
    }
    for name in ["zod", "lodash", "date-fns"] {
        assert!(vfs.exists(&format!("/workspace/node_modules/{name}/package.json")));
    }
    eprintln!("total {} bytes", vfs.total_bytes());
}

#[test]
fn installs_rich_tabulate_dateutil_from_pypi() {
    if !enabled() {
        return;
    }
    let mut vfs = Vfs::new();
    let installed = pypi::install(
        &mut vfs,
        &HttpFetch::new(),
        pypi::PYPI,
        pypi::SITE_PACKAGES,
        &["rich", "tabulate", "python-dateutil"],
        &pypi::pyodide_environment(),
    )
    .unwrap();
    for i in &installed {
        eprintln!("{} {}", i.name, i.version);
    }
    for module in [
        "rich",
        "tabulate",
        "dateutil",
        "pygments",
        "markdown_it",
        "mdurl",
    ] {
        assert!(
            vfs.exists(&format!("{}/{module}", pypi::SITE_PACKAGES)),
            "{module}"
        );
    }
    eprintln!("total {} bytes", vfs.total_bytes());
}
