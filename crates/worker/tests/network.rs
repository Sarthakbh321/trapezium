//! Guest network access end to end: `curl` in scripts, `fetch` in JS and `requests` in Python, all
//! as host calls checked against the network policy. A canned transport stands in for the network,
//! so nothing leaves the machine; the policy in front of it is the real one. Python tests need
//! Pyodide and its `requests` (`pnpm pyodide:fetch requests`) and are skipped without.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::json;
use trapezium_core::config;
use trapezium_core::net::{HttpRequest, HttpResponse, Policy, Transport};
use trapezium_core::sandbox::{Language, RunResult, Runtime, Sandbox};
use trapezium_ipc::{CallError, ErrorCode};
use trapezium_pkg::HttpFetch;

/// Serves fixed responses by URL and records every request it gets.
#[derive(Debug, Default)]
struct Canned {
    pages: Vec<(&'static str, u16, &'static str, &'static str)>,
    seen: Mutex<Vec<HttpRequest>>,
}

impl Transport for Canned {
    fn send(
        &self,
        request: &HttpRequest,
        _: &Arc<Policy>,
        _: Option<Duration>,
    ) -> Result<HttpResponse, CallError> {
        self.seen.lock().unwrap().push(request.clone());
        let Some((_, status, content_type, body)) =
            self.pages.iter().find(|(url, ..)| *url == request.url)
        else {
            return Err(CallError::new(
                ErrorCode::Network,
                format!("{}: no route", request.url),
            ));
        };
        let mut headers = vec![("content-type".to_owned(), (*content_type).to_owned())];
        if *status / 100 == 3 {
            headers.push(("location".to_owned(), (*body).to_owned()));
        }
        Ok(HttpResponse {
            status: *status,
            status_text: if *status == 200 { "OK" } else { "" }.to_owned(),
            url: request.url.clone(),
            headers,
            body: body.as_bytes().to_vec(),
        })
    }
}

fn pages() -> Arc<Canned> {
    Arc::new(Canned {
        pages: vec![
            (
                "https://api.example.com/v1/orders?status=open",
                200,
                "application/json",
                r#"{"orders":[{"id":1,"total":20},{"id":2,"total":22.5}]}"#,
            ),
            ("https://api.example.com/echo", 200, "text/plain", "posted"),
            (
                "https://api.example.com/missing",
                404,
                "text/plain",
                "not here",
            ),
            (
                "https://api.example.com/old",
                301,
                "text/plain",
                "/v1/orders?status=open",
            ),
            (
                "https://api.example.com/leave",
                302,
                "text/plain",
                "https://evil.example.net/",
            ),
        ],
        ..Canned::default()
    })
}

fn pyodide_dir() -> Option<PathBuf> {
    let dir = std::env::var("TRZ_PYODIDE_DIR").map_or_else(
        |_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/pyodide/314.0.8"),
        PathBuf::from,
    );
    let have = dir.join("pyodide.asm.wasm").exists()
        && std::fs::read_dir(&dir).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("requests-")
        });
    if !have {
        eprintln!("skipped: run `pnpm pyodide:fetch requests` (or set TRZ_PYODIDE_DIR)");
    }
    have.then_some(dir)
}

fn sandbox(network: serde_json::Value, canned: &Arc<Canned>, pyodide: Option<PathBuf>) -> Sandbox {
    let mut options = json!({ "deterministic": true, "network": network });
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        options["isolation"] = json!({ "minimum": "process" });
    }
    let runtime = Runtime {
        worker: env!("CARGO_BIN_EXE_trapezium-worker").into(),
        pyodide,
    };
    Sandbox::with_transport(
        config::resolve(&options.to_string()).unwrap(),
        runtime,
        Arc::new(HttpFetch::new()),
        canned.clone(),
    )
    .unwrap()
}

fn allowlisted(canned: &Arc<Canned>, pyodide: Option<PathBuf>) -> Sandbox {
    sandbox(
        json!({ "mode": "allowlist", "allow": ["api.example.com:443"] }),
        canned,
        pyodide,
    )
}

fn show(what: &str, r: RunResult) -> RunResult {
    eprintln!("{what}\n{}{}[{}]", r.stdout, r.stderr, r.exit_code);
    r
}

#[test]
fn curl_in_scripts_goes_through_the_policy() {
    let canned = pages();
    let mut sb = allowlisted(&canned, None);
    let r = show("curl", sb.shell(
        "curl -s 'https://api.example.com/v1/orders?status=open' | jq '.orders | length'; \
         curl -s -o out.txt -X POST -H 'Content-Type: text/plain' -d hello https://api.example.com/echo && cat out.txt; echo; \
         curl -s -o /dev/null -w '%{http_code}\\n' https://api.example.com/missing; \
         curl -s -L https://api.example.com/old | jq '.orders[1].total'",
    ).unwrap());
    assert_eq!(r.stdout, "2\nposted\n404\n22.5\n", "{}", r.stderr);
    let seen = canned.seen.lock().unwrap().clone();
    let post = seen.iter().find(|q| q.url.ends_with("/echo")).unwrap();
    assert_eq!(
        (post.method.as_str(), post.body.as_slice()),
        ("POST", b"hello".as_slice())
    );

    // Off the allowlist, directly or by a redirect: refused before anything is sent.
    let before = canned.seen.lock().unwrap().len();
    let r = show("denied", sb.shell("curl -s https://evil.example.net/x; echo \"exit $?\"; curl -s -L https://api.example.com/leave; echo \"exit $?\"").unwrap());
    assert!(r.stderr.contains("network_denied"), "{}", r.stderr);
    assert!(!r.stdout.contains("exit 0"), "{}", r.stdout);
    let after: Vec<String> = canned.seen.lock().unwrap()[before..]
        .iter()
        .map(|q| q.url.clone())
        .collect();
    assert_eq!(after, ["https://api.example.com/leave"]);
}

#[test]
fn network_off_refuses_every_request() {
    let canned = pages();
    let mut sb = sandbox(json!({ "mode": "off" }), &canned, None);
    let r = show(
        "off",
        sb.shell("curl -s https://api.example.com/echo").unwrap(),
    );
    assert_ne!(r.exit_code, 0);
    assert!(r.stderr.contains("network_denied"), "{}", r.stderr);
    let r = show(
        "fetch",
        sb.run(Language::Javascript, "try { await fetch('https://api.example.com/echo') } catch (e) { console.log(e.name, e.message, '|', e.cause.message) }").unwrap(),
    );
    assert!(
        r.stdout
            .starts_with("TypeError fetch failed | network access is off")
            && r.stdout.contains("(network_denied)"),
        "{}{}",
        r.stdout,
        r.stderr
    );
    assert!(canned.seen.lock().unwrap().is_empty());
}

#[test]
fn requests_in_python_goes_through_the_policy() {
    let Some(pyodide) = pyodide_dir() else { return };
    let canned = pages();
    let mut sb = allowlisted(&canned, Some(pyodide));
    sb.install(&[], &["requests".into()]).unwrap();
    let r = show(
        "requests",
        sb.run(
            Language::Python,
            r#"
import requests
r = requests.get("https://api.example.com/v1/orders", params={"status": "open"}, timeout=10)
r.raise_for_status()
print(r.status_code, r.headers["content-type"], sum(o["total"] for o in r.json()["orders"]))
p = requests.post("https://api.example.com/echo", json={"a": 1})
print(p.status_code, p.text)
print(requests.get("https://api.example.com/missing").status_code)
print(requests.get("https://api.example.com/old").json()["orders"][0]["id"])
for url in ["https://evil.example.net/x", "https://api.example.com/leave"]:
    try:
        requests.get(url)
    except requests.exceptions.ConnectionError as e:
        print("refused", "network_denied" in str(e))
"#,
        )
        .unwrap(),
    );
    assert_eq!(
        r.stdout, "200 application/json 42.5\n200 posted\n404\n1\nrefused True\nrefused True\n",
        "{}",
        r.stderr
    );
    let seen = canned.seen.lock().unwrap().clone();
    let post = seen.iter().find(|q| q.url.ends_with("/echo")).unwrap();
    assert_eq!(post.body, br#"{"a": 1}"#);
    assert!(
        post.headers
            .iter()
            .any(|(n, v)| n.eq_ignore_ascii_case("content-type") && v == "application/json")
    );
}

#[test]
fn fetch_and_node_http_in_javascript_go_through_the_policy() {
    let canned = pages();
    let mut sb = allowlisted(&canned, None);
    let r = show(
        "fetch",
        sb.run(
            Language::Javascript,
            r#"
const r = await fetch("https://api.example.com/v1/orders?status=open");
const { orders } = await r.json();
console.log(r.status, r.headers.get("content-type"), orders.length);
const p = await fetch("https://api.example.com/echo", { method: "POST", body: new Blob(["hello"]) });
console.log(p.status, await p.text());
const m = await fetch("https://api.example.com/missing");
console.log(m.status, m.ok);
const o = await fetch("https://api.example.com/old");
console.log(o.redirected, o.url, (await o.json()).orders[1].total);
const manual = await fetch("https://api.example.com/old", { redirect: "manual" });
console.log(manual.status, manual.headers.get("location"));
for (const url of ["https://evil.example.net/x", "https://api.example.com/leave"]) {
  try { await fetch(url); } catch (e) { console.log(e.message, e.cause.message.includes("network_denied")); }
}
const res = await fetch("https://api.example.com/echo", { method: "PUT", body: "streamed" });
const reader = res.body.getReader();
let text = "";
for (let c = await reader.read(); !c.done; c = await reader.read()) text += new TextDecoder().decode(c.value);
console.log(text);

import https from "node:https";
await new Promise((resolve) => {
  const req = https.request("https://api.example.com/echo", { method: "POST", headers: { "x-n": "1" } }, (res) => {
    let body = "";
    res.setEncoding("utf8");
    res.on("data", (c) => (body += c));
    res.on("end", () => { console.log("http", res.statusCode, res.headers["content-type"], body); resolve(); });
  });
  req.end("from node");
});
await new Promise((resolve) => {
  https.get("https://evil.example.net/", () => {}).on("error", (e) => { console.log("http error", e.code); resolve(); });
});
"#,
        )
        .unwrap(),
    );
    assert_eq!(
        r.stdout,
        "200 application/json 2\n\
         200 posted\n\
         404 false\n\
         true https://api.example.com/v1/orders?status=open 22.5\n\
         301 /v1/orders?status=open\n\
         fetch failed true\n\
         fetch failed true\n\
         posted\n\
         http 200 text/plain posted\n\
         http error network_denied\n",
        "{}",
        r.stderr
    );
    let seen = canned.seen.lock().unwrap().clone();
    let bodies: Vec<&[u8]> = seen
        .iter()
        .filter(|q| q.url.ends_with("/echo"))
        .map(|q| q.body.as_slice())
        .collect();
    assert_eq!(bodies, [b"hello".as_slice(), b"streamed", b"from node"]);
    let node = seen.iter().rfind(|q| q.url.ends_with("/echo")).unwrap();
    assert!(node.headers.iter().any(|(n, v)| n == "x-n" && v == "1"));
}
