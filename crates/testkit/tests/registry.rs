//! The fixture registry serves what npm and pip clients expect, and refuses tampered fixtures.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};

use serde_json::Value;
use trapezium_testkit::registry::{
    Ecosystem, FixtureRegistry, LOCK_FILE, fixtures_dir, lock_json, pack_all,
};

struct Reply {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }
}

fn request(registry: &FixtureRegistry, method: &str, path: &str, accept: Option<&str>) -> Reply {
    let addr = registry.url().trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).unwrap();
    let accept = accept
        .map(|a| format!("Accept: {a}\r\n"))
        .unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{accept}\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let content_type = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Type: "))
        .unwrap_or_default()
        .to_owned();
    Reply {
        status,
        content_type,
        body: raw[split + 4..].to_vec(),
    }
}

fn get(registry: &FixtureRegistry, path: &str) -> Reply {
    request(registry, "GET", path, None)
}

/// Turn an absolute URL served by the registry into a request path.
fn path_of<'a>(registry: &FixtureRegistry, url: &'a str) -> &'a str {
    url.strip_prefix(registry.url()).unwrap()
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn packing_is_deterministic_and_matches_the_lock() {
    let dir = fixtures_dir();
    let first = pack_all(&dir).unwrap();
    let second = pack_all(&dir).unwrap();
    assert_eq!(first, second);
    let pinned = std::fs::read_to_string(dir.join(LOCK_FILE)).unwrap();
    assert_eq!(lock_json(&first), pinned, "run `cargo xtask gen`");
    assert!(first.iter().any(|a| a.ecosystem == Ecosystem::Npm));
    assert!(first.iter().any(|a| a.ecosystem == Ecosystem::Pypi));
}

#[test]
fn binds_loopback_only() {
    let registry = FixtureRegistry::start().unwrap();
    assert!(registry.url().starts_with("http://127.0.0.1:"));
    assert!(registry.npm_url().ends_with("/npm/"));
    assert!(registry.pypi_url().ends_with("/pypi/simple/"));
}

#[test]
fn npm_packument_tarball_and_integrity() {
    let registry = FixtureRegistry::start().unwrap();

    let packument = get(&registry, "/npm/fixture-pad");
    assert_eq!(packument.status, 200);
    assert_eq!(packument.content_type, "application/json");
    let doc = packument.json();
    assert_eq!(doc["dist-tags"]["latest"], "1.1.0");
    let versions = doc["versions"].as_object().unwrap();
    assert_eq!(versions.keys().collect::<Vec<_>>(), ["1.0.0", "1.1.0"]);

    let dist = &doc["versions"]["1.0.0"]["dist"];
    let tarball = get(
        &registry,
        path_of(&registry, dist["tarball"].as_str().unwrap()),
    );
    assert_eq!(tarball.status, 200);

    let artifact = registry
        .artifacts()
        .iter()
        .find(|a| a.name == "fixture-pad" && a.version == "1.0.0")
        .unwrap();
    assert_eq!(tarball.body, artifact.bytes);
    assert_eq!(dist["integrity"], artifact.integrity.as_str());

    // A real npm tarball: gzip'd tar with everything under package/.
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball.body.as_slice()));
    let mut paths: Vec<String> = archive
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
        .collect();
    paths.sort();
    assert_eq!(paths, ["package/index.js", "package/package.json"]);
}

#[test]
fn npm_scoped_names_both_encodings() {
    let registry = FixtureRegistry::start().unwrap();
    for path in [
        "/npm/@fixture%2fgreet",
        "/npm/@fixture%2Fgreet",
        "/npm/@fixture/greet",
    ] {
        let reply = get(&registry, path);
        assert_eq!(reply.status, 200, "{path}");
        let doc = reply.json();
        assert_eq!(doc["name"], "@fixture/greet");
        assert_eq!(
            doc["versions"]["1.0.0"]["dependencies"]["fixture-pad"],
            "^1.0.0"
        );
    }
}

#[test]
fn npm_install_scripts_are_published_as_is() {
    let registry = FixtureRegistry::start().unwrap();
    let doc = get(&registry, "/npm/fixture-postinstall").json();
    assert!(doc["versions"]["1.0.0"]["scripts"]["postinstall"].is_string());
}

#[test]
fn pypi_json_index_and_wheel() {
    let registry = FixtureRegistry::start().unwrap();
    let json_type = "application/vnd.pypi.simple.v1+json";

    let list = request(&registry, "GET", "/pypi/simple/", Some(json_type));
    assert_eq!(list.content_type, json_type);
    let names: Vec<String> = list.json()["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        names,
        [
            "fixture-greet",
            "fixture-native",
            "fixture-pad",
            "fixture-plot"
        ]
    );

    // Non-normalized project names resolve too (PEP 503).
    let page = request(
        &registry,
        "GET",
        "/pypi/simple/Fixture_Greet/",
        Some(json_type),
    );
    assert_eq!(page.status, 200);
    let doc = page.json();
    assert_eq!(doc["name"], "fixture-greet");
    let file = &doc["files"][0];
    assert_eq!(file["filename"], "fixture_greet-0.1.0-py3-none-any.whl");
    assert_eq!(file["requires-python"], ">=3.10");

    let wheel = get(&registry, path_of(&registry, file["url"].as_str().unwrap()));
    assert_eq!(wheel.status, 200);
    assert_eq!(file["hashes"]["sha256"], sha256_hex(&wheel.body).as_str());

    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(wheel.body)).unwrap();
    let mut metadata = String::new();
    zip.by_name("fixture_greet-0.1.0.dist-info/METADATA")
        .unwrap()
        .read_to_string(&mut metadata)
        .unwrap();
    assert!(metadata.contains("Name: fixture-greet\n"));
    assert!(metadata.contains("Requires-Dist: fixture-pad>=1.0\n"));
    assert!(zip.by_name("fixture_greet/__init__.py").is_ok());
}

#[test]
fn pypi_html_index_by_default() {
    let registry = FixtureRegistry::start().unwrap();
    let page = get(&registry, "/pypi/simple/fixture-pad/");
    assert_eq!(page.status, 200);
    assert!(page.content_type.starts_with("text/html"));
    let artifact = registry
        .artifacts()
        .iter()
        .find(|a| a.ecosystem == Ecosystem::Pypi && a.name == "fixture-pad")
        .unwrap();
    let html = page.text();
    assert!(html.contains(&format!("#sha256={}", artifact.sha256)));
    assert!(html.contains("data-requires-python=\"&gt;=3.10\""));
}

#[test]
fn unknown_paths_methods_and_bad_requests() {
    let registry = FixtureRegistry::start().unwrap();
    for path in [
        "/",
        "/npm/does-not-exist",
        "/npm/fixture-pad/-/nope.tgz",
        // A real file name requested under the wrong package must not be served.
        "/npm/@fixture/greet/-/fixture-pad-1.0.0.tgz",
        "/pypi/simple/does-not-exist/",
        "/pypi/files/../registry.lock.json",
    ] {
        assert_eq!(get(&registry, path).status, 404, "{path}");
    }
    assert_eq!(
        request(&registry, "POST", "/npm/fixture-pad", None).status,
        405
    );
    assert_eq!(get(&registry, "/npm/%zz").status, 400);

    let head = request(&registry, "HEAD", "/npm/fixture-pad", None);
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
}

#[test]
fn records_requests_in_order() {
    let registry = FixtureRegistry::start().unwrap();
    get(&registry, "/npm/fixture-pad");
    get(&registry, "/pypi/simple/");
    assert_eq!(
        registry.requests(),
        ["GET /npm/fixture-pad", "GET /pypi/simple/"]
    );
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn refuses_to_start_when_fixtures_drift_from_the_lock() {
    let dir = scratch("tampered-fixtures");
    copy_dir(&fixtures_dir(), &dir);
    std::fs::write(
        dir.join("npm/fixture-pad/1.0.0/index.js"),
        "module.exports = 'tampered';\n",
    )
    .unwrap();
    let err = FixtureRegistry::start_from(&dir).unwrap_err();
    assert!(err.to_string().contains("cargo xtask gen"), "{err}");
}

#[test]
fn rejects_a_fixture_whose_name_does_not_match_its_directory() {
    let dir = scratch("misnamed-fixture");
    copy_dir(&fixtures_dir(), &dir);
    std::fs::rename(dir.join("npm/fixture-pad"), dir.join("npm/fixture-padd")).unwrap();
    let err = pack_all(&dir).unwrap_err();
    assert!(
        err.to_string().contains("doesn't match its directory"),
        "{err}"
    );
}
