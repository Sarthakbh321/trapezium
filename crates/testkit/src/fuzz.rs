//! Properties checked by the fuzz targets in `fuzz/`.
//!
//! They live here, not in the fuzz crate, so the stable test suite can replay the committed seeds
//! and regressions through exactly the same checks (`tests/fuzz_replay.rs`). Each property panics
//! on violation: a panic is what the fuzzer reports as a finding.

#![allow(clippy::expect_used, clippy::panic)]

use serde_json::Value;
use trapezium_core::calls;
use trapezium_core::config::ErrorCode;
use trapezium_core::envelope;
use trapezium_ipc::{Call, Reply, WriteMode};
use trapezium_vfs::{Kind, Limits, Vfs};

/// A property check: panics if `data` violates it.
pub type Property = fn(&[u8]);

/// Fuzz target names, matching `fuzz/fuzz_targets/<name>.rs` and the `fuzz/seeds/<name>/` and
/// `fuzz/regressions/<name>/` directories.
pub const TARGETS: &[(&str, Property)] = &[
    ("resolve_config", resolve_config),
    ("host_calls", host_calls),
];

/// `envelope::resolve_config` on arbitrary input:
///
/// - never panics;
/// - always returns a JSON object with exactly one of `ok` / `error`;
/// - errors carry a known code, a string path and a non-empty message;
/// - a resolved config is a fixed point: resolving it again returns it unchanged.
pub fn resolve_config(data: &[u8]) {
    // The bindings only ever pass strings; non-UTF-8 can't reach the core.
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    let envelope = parse(&envelope::resolve_config(input));
    let object = envelope.as_object().expect("envelope is a JSON object");
    assert_eq!(object.len(), 1, "envelope has exactly one key: {envelope}");

    if let Some(error) = object.get("error") {
        let code = error.get("code").cloned().unwrap_or(Value::Null);
        assert!(
            serde_json::from_value::<ErrorCode>(code).is_ok(),
            "unknown error code in {error}"
        );
        assert!(error["path"].is_string(), "path is a string: {error}");
        assert!(
            error["message"].as_str().is_some_and(|m| !m.is_empty()),
            "message is non-empty: {error}"
        );
        return;
    }

    let config = object.get("ok").expect("envelope is ok or error");
    let again = parse(&envelope::resolve_config(&config.to_string()));
    assert_eq!(
        again.get("ok"),
        Some(config),
        "resolving a resolved config changed it (input: {input:?})"
    );
}

fn parse(json: &str) -> Value {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("envelope is not JSON ({e}): {json}"))
}

/// Limits for [`host_calls`]: small, so inputs hit them often.
const HOST_CALL_LIMITS: Limits = Limits {
    max_bytes: 4096,
    max_files: 24,
};

/// Reads ops, paths and bodies from fuzz input. Paths come from a tiny alphabet so they collide.
struct Ops<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Ops<'_> {
    fn byte(&mut self) -> Option<u8> {
        let b = self.data.get(self.pos).copied();
        self.pos += 1;
        b
    }

    fn path(&mut self) -> String {
        const NAMES: [&str; 8] = ["a", "b", "c", "x.txt", "..", ".", "", "a"];
        let spec = self.byte().unwrap_or(0);
        match spec {
            // Rare odd paths: relative, NUL, overlong.
            250 => "relative".to_owned(),
            251 => "/a\0b".to_owned(),
            252 => format!("/{}", "n".repeat(300)),
            _ => {
                let mut path = String::new();
                for i in 0..=(spec % 4) {
                    path.push('/');
                    path.push_str(NAMES[usize::from((spec >> 2).wrapping_add(i * 3) % 8)]);
                }
                path
            }
        }
    }

    fn body(&mut self) -> Vec<u8> {
        let len = usize::from(self.byte().unwrap_or(0)) * 24;
        vec![self.byte().unwrap_or(b'x'); len]
    }
}

/// A sequence of guest host calls (as a compromised worker could send them) against a small,
/// limited VFS:
///
/// - never panics;
/// - never exceeds the limits;
/// - a successful write reads back as written;
/// - the VFS's byte and entry counters always match a full walk of the tree.
pub fn host_calls(data: &[u8]) {
    let mut vfs = Vfs::with_limits(HOST_CALL_LIMITS);
    let mut ops = Ops { data, pos: 0 };
    while let Some(op) = ops.byte() {
        let path = ops.path();
        let (call, body) = match op % 12 {
            0 => (Call::ReadFile { path }, Vec::new()),
            1 => (Call::Stat { path }, Vec::new()),
            2 => (Call::ReadDir { path }, Vec::new()),
            3..=5 => {
                let mode = [WriteMode::Truncate, WriteMode::Append, WriteMode::CreateNew]
                    [usize::from(op % 12 - 3)];
                (Call::WriteFile { path, mode }, ops.body())
            }
            6 => (
                Call::Mkdir {
                    path,
                    recursive: op & 0x80 != 0,
                },
                Vec::new(),
            ),
            7 => (Call::Unlink { path }, Vec::new()),
            8 => (Call::Rmdir { path }, Vec::new()),
            9 => (Call::RemoveAll { path }, Vec::new()),
            10 => (
                Call::Rename {
                    from: path,
                    to: ops.path(),
                },
                Vec::new(),
            ),
            _ => (
                Call::Truncate {
                    path,
                    len: u64::from(ops.byte().unwrap_or(0)) * 40,
                },
                Vec::new(),
            ),
        };
        let before = vfs.read(path_of(&call)).ok();
        let result = calls::serve(&mut vfs, call.clone(), &body);
        if let (Ok((Reply::Done {}, _)), Call::WriteFile { path, mode }) = (&result, &call) {
            let now = vfs.read(path).expect("a written file exists");
            match mode {
                WriteMode::Truncate | WriteMode::CreateNew => assert_eq!(&*now, &body[..]),
                WriteMode::Append => {
                    let mut want = before.map(|b| b.to_vec()).unwrap_or_default();
                    want.extend_from_slice(&body);
                    assert_eq!(&*now, &want[..]);
                }
            }
        }
        assert!(vfs.total_bytes() <= HOST_CALL_LIMITS.max_bytes, "{call:?}");
        assert!(vfs.node_count() <= HOST_CALL_LIMITS.max_files, "{call:?}");
        let (bytes, nodes) = walk(&vfs, "/");
        assert_eq!(
            (vfs.total_bytes(), vfs.node_count()),
            (bytes, nodes),
            "counters drifted after {call:?}"
        );
    }
}

fn path_of(call: &Call) -> &str {
    match call {
        Call::WriteFile { path, .. } => path,
        _ => "",
    }
}

/// Total file bytes and entries below `dir`, by walking the tree.
fn walk(vfs: &Vfs, dir: &str) -> (u64, u64) {
    let mut totals = (0, 0);
    for entry in vfs.read_dir(dir).expect("a listed directory can be read") {
        let path = if dir == "/" {
            format!("/{}", entry.name)
        } else {
            format!("{dir}/{}", entry.name)
        };
        totals.1 += 1;
        match entry.kind {
            Kind::File => totals.0 += vfs.metadata(&path).expect("listed entries exist").len,
            Kind::Dir => {
                let (b, n) = walk(vfs, &path);
                totals.0 += b;
                totals.1 += n;
            }
        }
    }
    totals
}
