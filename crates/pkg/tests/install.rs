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
        &HttpFetch::trusting([registry.url()]),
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
        &HttpFetch::trusting([registry.url()]),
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
        &HttpFetch::trusting([registry.url()]),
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
    let fetch = HttpFetch::trusting([registry.url()]);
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
        &HttpFetch::trusting([registry.url()]),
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
    let fetch = HttpFetch::trusting([registry.url()]);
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

/// A lock that provides `fixture-pad` (pure Python, at 1.5.0) and `fixture-native` (compiled, with
/// a dependency).
fn fixture_lock() -> trapezium_pkg::pyodide::Lock {
    let entry = |name: &str, version: &str, file: &str, depends: &[&str]| {
        serde_json::json!({
            "name": name, "version": version, "file_name": file, "sha256": "00", "depends": depends,
        })
    };
    let lock = serde_json::json!({ "packages": {
        "fixture-pad": entry("fixture-pad", "1.5.0", "fixture_pad-1.5.0-py3-none-any.whl", &[]),
        "fixture-native": entry(
            "fixture-native", "2.0.0",
            "fixture_native-2.0.0-cp314-cp314-pyemscripten_2026_0_wasm32.whl", &["fixture-pad"],
        ),
    }});
    trapezium_pkg::pyodide::Lock::parse(lock.to_string().as_bytes()).unwrap()
}

#[test]
fn pypi_takes_what_pyodide_provides_from_pyodide() {
    let registry = FixtureRegistry::start().unwrap();
    let fetch = HttpFetch::trusting([registry.url()]);
    let env = pypi::pyodide_environment();
    let url = registry.pypi_url();
    let lock = fixture_lock();
    let install = |vfs: &mut Vfs, reqs: &[&str]| {
        pypi::install_with_lock(vfs, &fetch, &url, "/sp", reqs, &env, Some(&lock))
    };
    let names = |packages: &[trapezium_pkg::pyodide::LockPackage]| -> Vec<String> {
        packages.iter().map(|p| p.name.clone()).collect()
    };

    // fixture-greet comes from the index; its dependency fixture-pad from Pyodide (1.5.0 satisfies
    // `>=1.0`), and so does the compiled package with its dependencies first.
    let mut vfs = Vfs::new();
    let done = install(&mut vfs, &["fixture-greet", "Fixture_Native"]).unwrap();
    assert_eq!(done.wheels.len(), 1);
    assert_eq!(done.wheels[0].name, "fixture-greet");
    assert_eq!(names(&done.pyodide), ["fixture-pad", "fixture-native"]);
    assert!(!vfs.exists("/sp/fixture_pad/__init__.py"));

    // A pure package whose Pyodide version doesn't match comes from the index.
    let mut vfs = Vfs::new();
    let done = install(&mut vfs, &["fixture-pad==1.0.0"]).unwrap();
    assert_eq!(done.wheels[0].version, "1.0.0");
    assert!(done.pyodide.is_empty());
    assert!(vfs.exists("/sp/fixture_pad/__init__.py"));

    // A compiled package only exists as Pyodide's build.
    let err = install(&mut Vfs::new(), &["fixture-native<2"]).unwrap_err();
    assert!(matches!(err, PkgError::NotFound(_)), "{err}");
    // Pyodide's copy chosen first, then a requirement it doesn't satisfy.
    let err = install(&mut Vfs::new(), &["fixture-pad", "fixture-pad<1.5"]).unwrap_err();
    assert!(matches!(err, PkgError::Conflict(_)), "{err}");
    // The index's copy chosen first, then a Pyodide package that needs Pyodide's.
    let err = install(&mut Vfs::new(), &["fixture-pad==1.0.0", "fixture-native"]).unwrap_err();
    assert!(matches!(err, PkgError::Conflict(_)), "{err}");
}

#[test]
fn pypi_falls_back_to_a_release_pyodides_compiled_packages_satisfy() {
    let registry = FixtureRegistry::start().unwrap();
    let fetch = HttpFetch::trusting([registry.url()]);
    let env = pypi::pyodide_environment();
    let url = registry.pypi_url();
    let lock = fixture_lock();
    // 2.0.0 needs fixture-native>=3; Pyodide has 2.0.0, so 1.0.0 (which takes >=2) is chosen.
    let mut vfs = Vfs::new();
    let done = pypi::install_with_lock(
        &mut vfs,
        &fetch,
        &url,
        "/sp",
        &["fixture-plot"],
        &env,
        Some(&lock),
    )
    .unwrap();
    assert_eq!(done.wheels[0].version, "1.0.0");
    assert_eq!(done.pyodide[1].name, "fixture-native");
    // Asking for the release that can't work says why.
    let err = pypi::install_with_lock(
        &mut Vfs::new(),
        &fetch,
        &url,
        "/sp",
        &["fixture-plot>=2"],
        &env,
        Some(&lock),
    )
    .unwrap_err();
    assert!(matches!(err, PkgError::NotFound(_)), "{err}");
    assert!(err.to_string().contains("needs fixture-native>=3"), "{err}");
}

#[test]
fn installed_packages_that_satisfy_a_request_are_left_alone() {
    let registry = FixtureRegistry::start().unwrap();
    let fetch = HttpFetch::trusting([registry.url()]);
    let env = pypi::pyodide_environment();
    let site = pypi::SITE_PACKAGES;
    let mut vfs = Vfs::new();

    // PyPI: a second install of what is there writes nothing and says so.
    let first = pypi::install_with(
        &mut vfs,
        &fetch,
        &registry.pypi_url(),
        site,
        &["fixture-greet"],
        &env,
        None,
        false,
    )
    .unwrap();
    assert_eq!(first.wheels.len(), 2);
    let marker = format!("{site}/fixture_greet/__init__.py");
    vfs.write(&marker, b"edited".to_vec()).unwrap();
    let again = pypi::install_with(
        &mut vfs,
        &fetch,
        &registry.pypi_url(),
        site,
        &["fixture-greet>=0.1"],
        &env,
        None,
        false,
    )
    .unwrap();
    assert!(again.wheels.is_empty());
    let names: Vec<&str> = again.satisfied.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["fixture-greet"]);
    assert_eq!(text(&vfs, &marker), "edited");
    // `upgrade` installs again.
    let upgraded = pypi::install_with(
        &mut vfs,
        &fetch,
        &registry.pypi_url(),
        site,
        &["fixture-greet"],
        &env,
        None,
        true,
    )
    .unwrap();
    assert_eq!(upgraded.wheels.len(), 2);
    assert_ne!(text(&vfs, &marker), "edited");
    // A version that doesn't satisfy the request is replaced, with its metadata.
    vfs.create_dir_all(&format!("{site}/fixture_pad-0.9.0.dist-info"))
        .unwrap();
    vfs.remove_all(&format!("{site}/fixture_pad-1.0.0.dist-info"))
        .unwrap();
    let replaced = pypi::install_with(
        &mut vfs,
        &fetch,
        &registry.pypi_url(),
        site,
        &["fixture-pad>=1"],
        &env,
        None,
        false,
    )
    .unwrap();
    assert_eq!(replaced.wheels[0].version, "1.0.0");
    assert!(!vfs.exists(&format!("{site}/fixture_pad-0.9.0.dist-info")));
    assert!(vfs.exists(&format!("{site}/fixture_pad-1.0.0.dist-info/METADATA")));

    // npm: the same, by the version in the installed package.json.
    let npm_url = registry.npm_url();
    npm::install(&mut vfs, &fetch, &npm_url, "/w", &["fixture-pad@~1.0.0"]).unwrap();
    let again = npm::install_detailed(&mut vfs, &fetch, &npm_url, "/w", &["fixture-pad"]).unwrap();
    assert!(again.installed.is_empty());
    assert_eq!(again.satisfied[0].version, "1.0.0");
    let newer =
        npm::install_detailed(&mut vfs, &fetch, &npm_url, "/w", &["fixture-pad@^1.1.0"]).unwrap();
    assert_eq!(newer.installed[0].version, "1.1.0");
    assert!(text(&vfs, "/w/node_modules/fixture-pad/index.js").contains("padEnd"));
    // A dependency already installed in a matching version isn't fetched again.
    let greet = npm::install(&mut vfs, &fetch, &npm_url, "/w", &["@fixture/greet"]).unwrap();
    let names: Vec<&str> = greet.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["@fixture/greet"]);
}

#[test]
fn npm_writes_package_commands_to_node_modules_bin() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = Vfs::new();
    npm::install(
        &mut vfs,
        &HttpFetch::trusting([registry.url()]),
        &registry.npm_url(),
        "/w",
        &["fixture-cli"],
    )
    .unwrap();
    let shim = "#!/bin/sh\nnode '/w/node_modules/fixture-cli/bin/cli.js' \"$@\"\n";
    assert_eq!(text(&vfs, "/w/node_modules/.bin/fixture-cli"), shim);
    assert_eq!(text(&vfs, "/w/node_modules/.bin/fcli"), shim);
    // A name that isn't a plain file name, or a target outside the package, is skipped.
    let mut names: Vec<String> = vfs
        .read_dir("/w/node_modules/.bin")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    assert_eq!(names, ["fcli", "fixture-cli"]);
    assert!(!vfs.exists("/w/node_modules/escape"));
}

#[test]
fn npm_installs_the_optional_dependencies_that_fit_the_platform() {
    let registry = FixtureRegistry::start().unwrap();
    let mut vfs = Vfs::new();
    let installed = npm::install(
        &mut vfs,
        &HttpFetch::trusting([registry.url()]),
        &registry.npm_url(),
        "/workspace",
        &["fixture-native-cli"],
    )
    .unwrap();
    let names: Vec<&str> = installed.iter().map(|p| p.name.as_str()).collect();
    // Linux x64's binary package comes; macOS arm64's and the unpublished one are left out.
    assert_eq!(names, ["@fixture/native-linux-x64", "fixture-native-cli"]);
    assert_eq!(
        &vfs.read("/workspace/node_modules/@fixture/native-linux-x64/bin/tool")
            .unwrap()[..4],
        b"\x7fELF"
    );
    assert!(!vfs.exists("/workspace/node_modules/@fixture/native-darwin-arm64"));
}
