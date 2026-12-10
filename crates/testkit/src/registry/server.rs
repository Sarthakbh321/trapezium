//! A minimal HTTP/1.1 server for the fixture artifacts. Loopback only, one thread per connection,
//! `Connection: close`. No clock or randomness reaches a response, so responses are deterministic.

use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{
    Artifact, Ecosystem, LOCK_FILE, fixtures_dir, lock_json, normalize_pypi_name, pack_all,
};

const MAX_REQUEST_HEAD: usize = 16 * 1024;
/// Safety net so a stuck client can't hang a test forever. Nothing asserts on it.
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const PEP691_JSON: &str = "application/vnd.pypi.simple.v1+json";

/// A local npm registry and PyPI simple index serving the fixture packages.
///
/// Stops when dropped.
///
/// ```no_run
/// let registry = trapezium_testkit::registry::FixtureRegistry::start()?;
/// let npm = registry.npm_url();   // http://127.0.0.1:<port>/npm/
/// let pypi = registry.pypi_url(); // http://127.0.0.1:<port>/pypi/simple/
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug)]
pub struct FixtureRegistry {
    addr: SocketAddr,
    state: Arc<State>,
    accept: Option<JoinHandle<()>>,
}

#[derive(Debug)]
struct State {
    artifacts: Vec<Artifact>,
    base: String,
    log: Mutex<Vec<String>>,
    stop: AtomicBool,
}

impl FixtureRegistry {
    /// Pack `tests/fixtures/registry`, verify it against `registry.lock.json` and start serving.
    ///
    /// # Errors
    ///
    /// Fails if a fixture is malformed, the artifacts don't match the lock file (run
    /// `cargo xtask gen`), or the port can't be bound.
    pub fn start() -> io::Result<Self> {
        Self::start_from(&fixtures_dir())
    }

    /// Like [`Self::start`], for a fixtures directory elsewhere (tests of the registry itself).
    ///
    /// # Errors
    ///
    /// See [`Self::start`].
    pub fn start_from(dir: &Path) -> io::Result<Self> {
        let artifacts = pack_all(dir)?;
        let pinned = std::fs::read_to_string(dir.join(LOCK_FILE))?;
        if lock_json(&artifacts) != pinned {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "fixture artifacts in {} don't match {LOCK_FILE}; run `cargo xtask gen`",
                    dir.display()
                ),
            ));
        }

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        let state = Arc::new(State {
            artifacts,
            base: format!("http://{addr}"),
            log: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
        });
        let accept_state = Arc::clone(&state);
        let accept = std::thread::Builder::new()
            .name("fixture-registry".into())
            .spawn(move || accept_loop(&listener, &accept_state))?;
        Ok(Self {
            addr,
            state,
            accept: Some(accept),
        })
    }

    /// `http://127.0.0.1:<port>`
    #[must_use]
    pub fn url(&self) -> &str {
        &self.state.base
    }

    /// The npm registry URL, for `packages.registries.npm`.
    #[must_use]
    pub fn npm_url(&self) -> String {
        format!("{}/npm/", self.state.base)
    }

    /// The PyPI simple index URL, for `packages.registries.pypi`.
    #[must_use]
    pub fn pypi_url(&self) -> String {
        format!("{}/pypi/simple/", self.state.base)
    }

    /// Every request served so far, as `"<METHOD> <target>"`, in arrival order.
    #[must_use]
    pub fn requests(&self) -> Vec<String> {
        self.state
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The artifacts being served.
    #[must_use]
    pub fn artifacts(&self) -> &[Artifact] {
        &self.state.artifacts
    }
}

impl Drop for FixtureRegistry {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept() so the thread sees the flag.
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

fn accept_loop(listener: &TcpListener, state: &Arc<State>) {
    for stream in listener.incoming() {
        if state.stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let state = Arc::clone(state);
        let _ = std::thread::Builder::new()
            .name("fixture-registry-conn".into())
            .spawn(move || {
                let _ = serve(stream, &state);
            });
    }
}

struct Response {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Response {
    fn new(status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            content_type,
            body: body.into(),
        }
    }

    fn text(status: u16, body: &str) -> Self {
        Self::new(status, "text/plain; charset=utf-8", body)
    }

    fn json(content_type: &'static str, value: &Value) -> Self {
        Self::new(200, content_type, value.to_string())
    }
}

fn serve(mut stream: TcpStream, state: &State) -> io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;

    let head = read_head(&mut stream)?;
    let (method, response) = match parse_head(&head) {
        Some((method, target, accept)) => {
            state
                .log
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(format!("{method} {target}"));
            let response = if method == "GET" || method == "HEAD" {
                route(state, &target, &accept)
            } else {
                Response::text(405, "method not allowed")
            };
            (method, response)
        }
        None => (String::new(), Response::text(400, "bad request")),
    };

    let mut out = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.status,
        reason(response.status),
        response.content_type,
        response.body.len()
    )
    .into_bytes();
    if method != "HEAD" {
        out.extend_from_slice(&response.body);
    }
    stream.write_all(&out)?;
    stream.flush()
}

fn read_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    let mut buf = [0_u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > MAX_REQUEST_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request head too large",
            ));
        }
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    Ok(head)
}

/// Returns (method, target, accept header).
fn parse_head(head: &[u8]) -> Option<(String, String, String)> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?.to_owned();
    let target = request_line.next()?.to_owned();
    if !request_line.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let accept = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("accept"))
        .map(|(_, value)| value.trim().to_owned())
        .unwrap_or_default();
    Some((method, target, accept))
}

fn route(state: &State, target: &str, accept: &str) -> Response {
    let path = target.split(['?', '#']).next().unwrap_or_default();
    let Some(path) = percent_decode(path) else {
        return Response::text(400, "bad percent-encoding");
    };

    if let Some(rest) = path.strip_prefix("/npm/") {
        return match rest.split_once("/-/") {
            Some((name, file)) => file_response(state, Ecosystem::Npm, Some(name), file),
            None => packument(state, rest),
        };
    }
    if let Some(file) = path.strip_prefix("/pypi/files/") {
        return file_response(state, Ecosystem::Pypi, None, file);
    }
    if let Some(rest) = path.strip_prefix("/pypi/simple/") {
        let wants_json = accept.contains(PEP691_JSON);
        let project = rest.trim_end_matches('/');
        return if project.is_empty() {
            project_list(state, wants_json)
        } else {
            project_page(state, project, wants_json)
        };
    }
    Response::text(404, "not found")
}

fn packument(state: &State, name: &str) -> Response {
    let versions: Vec<&Artifact> = state
        .artifacts
        .iter()
        .filter(|a| a.ecosystem == Ecosystem::Npm && a.name == name)
        .collect();
    let Some(latest) = versions.iter().max_by_key(|a| version_key(&a.version)) else {
        return Response::text(404, "not found");
    };

    let mut by_version = Map::new();
    for a in &versions {
        let mut manifest = a.metadata.clone();
        manifest["dist"] = json!({
            "tarball": format!("{}/npm/{}/-/{}", state.base, a.name, a.filename),
            "integrity": a.integrity,
        });
        by_version.insert(a.version.clone(), manifest);
    }
    Response::json(
        "application/json",
        &json!({
            "name": name,
            "dist-tags": { "latest": latest.version },
            "versions": by_version,
        }),
    )
}

fn file_response(state: &State, ecosystem: Ecosystem, name: Option<&str>, file: &str) -> Response {
    state
        .artifacts
        .iter()
        .find(|a| {
            a.ecosystem == ecosystem && a.filename == file && name.is_none_or(|n| a.name == n)
        })
        .map_or_else(
            || Response::text(404, "not found"),
            |a| Response::new(200, "application/octet-stream", a.bytes.clone()),
        )
}

fn pypi_projects(state: &State) -> Vec<String> {
    let mut names: Vec<String> = state
        .artifacts
        .iter()
        .filter(|a| a.ecosystem == Ecosystem::Pypi)
        .map(|a| normalize_pypi_name(&a.name))
        .collect();
    names.dedup();
    names
}

fn project_list(state: &State, wants_json: bool) -> Response {
    let projects = pypi_projects(state);
    if wants_json {
        let list: Vec<Value> = projects.iter().map(|n| json!({ "name": n })).collect();
        return Response::json(
            PEP691_JSON,
            &json!({ "meta": { "api-version": "1.0" }, "projects": list }),
        );
    }
    let mut html = String::from(
        "<!DOCTYPE html>\n<html><head><meta name=\"pypi:repository-version\" content=\"1.0\"><title>Simple index</title></head><body>\n",
    );
    for name in &projects {
        let _ = writeln!(html, "<a href=\"{name}/\">{name}</a><br/>");
    }
    html.push_str("</body></html>\n");
    Response::new(200, "text/html; charset=utf-8", html)
}

fn project_page(state: &State, project: &str, wants_json: bool) -> Response {
    let normalized = normalize_pypi_name(project);
    let files: Vec<&Artifact> = state
        .artifacts
        .iter()
        .filter(|a| a.ecosystem == Ecosystem::Pypi && normalize_pypi_name(&a.name) == normalized)
        .collect();
    if files.is_empty() {
        return Response::text(404, "not found");
    }
    let url = |a: &Artifact| format!("{}/pypi/files/{}", state.base, a.filename);
    let requires_python = |a: &Artifact| {
        a.metadata
            .get("requires_python")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };

    if wants_json {
        let list: Vec<Value> = files
            .iter()
            .map(|a| {
                let mut entry = json!({
                    "filename": a.filename,
                    "url": url(a),
                    "hashes": { "sha256": a.sha256 },
                });
                if let Some(rp) = requires_python(a) {
                    entry["requires-python"] = json!(rp);
                }
                entry
            })
            .collect();
        return Response::json(
            PEP691_JSON,
            &json!({ "meta": { "api-version": "1.0" }, "name": normalized, "files": list }),
        );
    }

    let mut html = format!(
        "<!DOCTYPE html>\n<html><head><meta name=\"pypi:repository-version\" content=\"1.0\"><title>Links for {normalized}</title></head><body>\n"
    );
    for a in &files {
        let rp = requires_python(a)
            .map(|rp| format!(" data-requires-python=\"{}\"", escape_html(&rp)))
            .unwrap_or_default();
        let _ = writeln!(
            html,
            "<a href=\"{}#sha256={}\"{rp}>{}</a><br/>",
            url(a),
            a.sha256,
            a.filename
        );
    }
    html.push_str("</body></html>\n");
    Response::new(200, "text/html; charset=utf-8", html)
}

/// Numeric `x.y.z` ordering, good enough for fixture versions.
fn version_key(version: &str) -> Vec<u64> {
    version
        .split(['.', '-', '+'])
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_scoped_names() {
        assert_eq!(
            percent_decode("/npm/@fixture%2fgreet").as_deref(),
            Some("/npm/@fixture/greet")
        );
        assert_eq!(percent_decode("/bad%2").as_deref(), None);
        assert_eq!(percent_decode("/bad%zz").as_deref(), None);
    }

    #[test]
    fn orders_versions_numerically() {
        assert!(version_key("1.10.0") > version_key("1.9.0"));
    }

    #[test]
    fn parses_request_head() {
        let head = b"GET /x HTTP/1.1\r\nHost: a\r\nACCEPT: text/html\r\n\r\n";
        assert_eq!(
            parse_head(head),
            Some(("GET".into(), "/x".into(), "text/html".into()))
        );
        assert_eq!(parse_head(b"GET /x\r\n\r\n"), None);
    }
}
