//! `fetch` and `node:http` in the engine: each request is one host call, answered here by a canned
//! host (the network policy itself is tested in trapezium-core and the worker's network tests).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;
use trapezium_core::assets::Assets;
use trapezium_core::calls::VfsCalls;
use trapezium_engine::{Engine, HostCalls};
use trapezium_ipc::{Call, CallError, ErrorCode, Reply};

/// Answers `Call::Http` by path; everything else goes to an empty VFS.
#[derive(Default)]
struct Host {
    vfs: VfsCalls,
    requests: Rc<RefCell<Vec<(String, String, bool)>>>,
}

impl HostCalls for Host {
    fn call(&self, call: Call, body: &[u8]) -> Result<(Reply, Vec<u8>), CallError> {
        let Call::Http {
            method,
            url,
            headers,
            follow,
        } = call
        else {
            return self.vfs.call(call, body);
        };
        self.requests
            .borrow_mut()
            .push((method.clone(), url.clone(), follow));
        let path = url.split_once(".test").map_or("", |(_, path)| path);
        let reply = |status: u16, headers: Vec<(&str, &str)>, body: &[u8]| {
            Ok((
                Reply::Http {
                    status,
                    status_text: if status == 200 { "OK" } else { "Found" }.to_owned(),
                    url: url.clone(),
                    headers: headers
                        .into_iter()
                        .map(|(n, v)| (n.to_owned(), v.to_owned()))
                        .collect(),
                },
                body.to_vec(),
            ))
        };
        match path {
            "/denied" => Err(CallError {
                code: ErrorCode::NetworkDenied,
                message: "denied.test is not in the allowlist".to_owned(),
            }),
            "/down" => Err(CallError {
                code: ErrorCode::Network,
                message: "connection refused".to_owned(),
            }),
            "/redirect" => reply(302, vec![("location", "/json")], b""),
            "/json" => reply(
                200,
                vec![("content-type", "application/json")],
                br#"{"ok":true}"#,
            ),
            _ => {
                // Echo the request: method, the `x-token` header and the body.
                let token = headers
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case("x-token"))
                    .map_or("", |(_, v)| v.as_str());
                let echo = format!("{method} {token} {}", String::from_utf8_lossy(body));
                reply(
                    200,
                    vec![("content-type", "text/plain"), ("x-echo", "1")],
                    echo.as_bytes(),
                )
            }
        }
    }
}

fn run(code: &str) -> (serde_json::Value, Vec<(String, String, bool)>) {
    let host = Host::default();
    let requests = Rc::clone(&host.requests);
    let mut engine = Engine::new(Assets::new(), host).unwrap();
    let value = engine.eval("test.mjs", code.to_owned()).unwrap();
    let requests = requests.borrow().clone();
    (value, requests)
}

#[test]
fn fetch_sends_requests_as_host_calls() {
    let (value, requests) = run(r#"
        (async () => {
            const get = await fetch("https://api.test/echo", { headers: { "x-token": "t1" } });
            const post = await fetch("https://api.test/echo", { method: "POST", body: "hi" });
            const stream = new ReadableStream({
                start(c) { c.enqueue(new TextEncoder().encode("streamed")); c.close(); },
            });
            const piped = await fetch("https://api.test/echo", {
                method: "PUT", body: stream, duplex: "half",
            });
            return [
                get.status, get.ok, get.headers.get("x-echo"), await get.text(),
                await post.text(), await piped.text(),
            ];
        })()
    "#);
    assert_eq!(
        value,
        json!([200, true, "1", "GET t1 ", "POST  hi", "PUT  streamed"])
    );
    assert!(requests.iter().all(|(_, _, follow)| !follow));
    assert_eq!(requests.len(), 3);
}

#[test]
fn fetch_follows_redirects_one_hop_at_a_time() {
    let (value, requests) = run(r#"
        (async () => {
            const res = await fetch("https://api.test/redirect");
            return [res.status, res.redirected, res.url, await res.json()];
        })()
    "#);
    assert_eq!(
        value,
        json!([200, true, "https://api.test/json", { "ok": true }])
    );
    let urls: Vec<&str> = requests.iter().map(|(_, url, _)| url.as_str()).collect();
    assert_eq!(urls, ["https://api.test/redirect", "https://api.test/json"]);
}

#[test]
fn refused_and_failed_requests_reject_with_their_cause() {
    let (value, _) = run(r#"
        (async () => {
            const reasons = [];
            for (const url of ["https://denied.test/denied", "https://api.test/down"]) {
                try {
                    await fetch(url);
                } catch (e) {
                    reasons.push([e.name, String(e.cause ?? e.message)]);
                }
            }
            return reasons;
        })()
    "#);
    let reasons = value.as_array().unwrap();
    assert_eq!(reasons.len(), 2);
    let denied = reasons[0][1].as_str().unwrap();
    assert_eq!(reasons[0][0], "TypeError");
    assert!(denied.contains("network_denied"), "{denied}");
    let down = reasons[1][1].as_str().unwrap();
    assert!(down.contains("connection refused"), "{down}");
    assert!(!down.contains("network_denied"), "{down}");
}

#[test]
fn node_http_uses_the_same_host_call() {
    let (value, requests) = run(r#"
        (async () => {
            const http = await import("node:http");
            return await new Promise((resolve, reject) => {
                const req = http.request(
                    "http://api.test/echo",
                    { method: "POST", headers: { "x-token": "n1" } },
                    (res) => {
                        let body = "";
                        res.setEncoding("utf8");
                        res.on("data", (c) => (body += c));
                        res.on("end", () => resolve([res.statusCode, res.headers["x-echo"], body]));
                    },
                );
                req.on("error", reject);
                req.end("payload");
            });
        })()
    "#);
    assert_eq!(value, json!([200, "1", "POST n1 payload"]));
    assert_eq!(requests.len(), 1);
}
