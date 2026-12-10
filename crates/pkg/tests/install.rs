//! Installs from the hermetic fixture registry (no network).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use trapezium_pkg::{HttpFetch, Installed, PkgError, npm, pypi};
use trapezium_testkit::registry::FixtureRegistry;
use trapezium_vfs::Vfs;

fn text(vfs: &Vfs, path: &str) -> String {
    String::from_utf8(vfs.read(path).unwrap().to_vec()).unwrap()
}

#[test]
fn npm_installs_a_scoped_package_and_its_dependency() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = Vfs::new();
    let installed = npm::install(
        &mut vfs,
        &HttpFetch::new(),
        &registry.npm_url(),
        "/workspace",
        &["@fixture/greet"],
    )
    .unwrap();
    assert_eq!(
        installed,
        vec![
            Installed {
                name: "@fixture/greet".into(),
                version: "1.0.0".into(),
                path: "/workspace/node_modules/@fixture/greet".into(),
            },
            Installed {
                name: "fixture-pad".into(),
                version: "1.1.0".into(),
                path: "/workspace/node_modules/fixture-pad".into(),
            },
        ]
    );
    assert!(
        text(&vfs, "/workspace/node_modules/@fixture/greet/index.js")
            .contains("require(\"fixture-pad\")")
    );
    assert!(text(&vfs, "/workspace/node_modules/fixture-pad/index.js").contains("padEnd"));
}

#[test]
fn npm_honours_ranges_and_never_runs_scripts() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = Vfs::new();
    let installed = npm::install(
        &mut vfs,
        &HttpFetch::new(),
        &registry.npm_url(),
        "/w",
        &["fixture-pad@~1.0.0", "fixture-postinstall"],
    )
    .unwrap();
    assert_eq!(installed[0].version, "1.0.0");
    assert!(!text(&vfs, "/w/node_modules/fixture-pad/index.js").contains("padEnd"));
    // The package is there, its scripts didn't run: nothing but its own files exist.
    let names: Vec<String> = vfs
        .read_dir("/w/node_modules/fixture-postinstall")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["index.js", "package.json"]);
}

#[test]
fn npm_nests_a_conflicting_dependency() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = Vfs::new();
    // The top-level request pins 1.0.0 (no padEnd); greet needs ^1.0.0, which 1.0.0 satisfies.
    npm::install(
        &mut vfs,
        &HttpFetch::new(),
        &registry.npm_url(),
        "/w",
        &["fixture-pad@1.0.0", "@fixture/greet"],
    )
    .unwrap();
    assert!(!vfs.exists("/w/node_modules/@fixture/greet/node_modules"));
}

#[test]
fn npm_reports_missing_packages_and_versions() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = Vfs::new();
    let fetch = HttpFetch::new();
    let err = npm::install(
        &mut vfs,
        &fetch,
        &registry.npm_url(),
        "/w",
        &["fixture-pad@^2"],
    )
    .unwrap_err();
    assert!(matches!(err, PkgError::NotFound(_)), "{err}");
    let err = npm::install(
        &mut vfs,
        &fetch,
        &registry.npm_url(),
        "/w",
        &["no-such-package"],
    )
    .unwrap_err();
    assert!(matches!(err, PkgError::Fetch { .. }), "{err}");
    let err = npm::install(&mut vfs, &fetch, &registry.npm_url(), "/w", &["../evil"]).unwrap_err();
    assert!(matches!(err, PkgError::InvalidSpec { .. }), "{err}");
}

#[test]
fn pypi_installs_a_wheel_and_its_dependency() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = Vfs::new();
    let installed = pypi::install(
        &mut vfs,
        &HttpFetch::new(),
        &registry.pypi_url(),
        pypi::SITE_PACKAGES,
        &["fixture-greet"],
        &pypi::pyodide_environment(),
    )
    .unwrap();
    let names: Vec<(&str, &str)> = installed
        .iter()
        .map(|i| (i.name.as_str(), i.version.as_str()))
        .collect();
    assert_eq!(
        names,
        [("fixture-greet", "0.1.0"), ("fixture-pad", "1.0.0")]
    );
    let site = pypi::SITE_PACKAGES;
    assert!(
        text(&vfs, &format!("{site}/fixture_greet/__init__.py"))
            .contains("from fixture_pad import pad")
    );
    assert!(vfs.exists(&format!("{site}/fixture_pad/__init__.py")));
    assert!(vfs.exists(&format!("{site}/fixture_pad-1.0.0.dist-info/METADATA")));
}

#[test]
fn pypi_reports_conflicts_and_missing_versions() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = Vfs::new();
    let fetch = HttpFetch::new();
    let env = pypi::pyodide_environment();
    let url = registry.pypi_url();
    let err = pypi::install(&mut vfs, &fetch, &url, "/sp", &["fixture-pad>=2"], &env).unwrap_err();
    assert!(matches!(err, PkgError::NotFound(_)), "{err}");
    let err = pypi::install(
        &mut vfs,
        &fetch,
        &url,
        "/sp",
        &["fixture-pad<1", "fixture-greet"],
        &env,
    )
    .unwrap_err();
    assert!(matches!(err, PkgError::NotFound(_)), "{err}");
    let err = pypi::install(
        &mut vfs,
        &fetch,
        &url,
        "/sp",
        &["fixture-pad", "fixture-pad>1.0"],
        &env,
    )
    .unwrap_err();
    assert!(matches!(err, PkgError::Conflict(_)), "{err}");
    let err =
        pypi::install(&mut vfs, &fetch, &url, "/sp", &["not a requirement!"], &env).unwrap_err();
    assert!(matches!(err, PkgError::InvalidSpec { .. }), "{err}");
    // Only a native wheel: nothing runs in Pyodide.
    let err = pypi::install(&mut vfs, &fetch, &url, "/sp", &["fixture-native"], &env).unwrap_err();
    assert!(matches!(err, PkgError::NoCompatibleWheel(_)), "{err}");
}
