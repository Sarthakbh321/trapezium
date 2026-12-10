//! The Node API layer over a VFS: module resolution and loading, CommonJS, TypeScript, built-ins.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::json;
use trapezium_core::assets::Assets;
use trapezium_core::calls::VfsCalls;
use trapezium_engine::Engine;
use trapezium_vfs::Vfs;

fn engine(files: &[(&str, &str)]) -> Engine {
    engine_with(files, Vfs::new()).0
}

/// An engine over `files`, plus a handle that sees the guest's writes.
fn engine_with(files: &[(&str, &str)], mut vfs: Vfs) -> (Engine, VfsCalls) {
    vfs.create_dir_all("/workspace").unwrap();
    for (path, text) in files {
        let dir = std::path::Path::new(path)
            .parent()
            .unwrap()
            .to_str()
            .unwrap();
        vfs.create_dir_all(dir).unwrap();
        vfs.write(path, text.as_bytes().to_vec()).unwrap();
    }
    let calls = VfsCalls::new(vfs);
    (Engine::new(Assets::new(), calls.clone()).unwrap(), calls)
}

const PKGS: &[(&str, &str)] = &[
    (
        "/workspace/node_modules/cjs-lib/package.json",
        r#"{"name":"cjs-lib","main":"lib/index.js"}"#,
    ),
    (
        "/workspace/node_modules/cjs-lib/lib/index.js",
        "const helper = require('./helper');\nconst path = require('path');\nmodule.exports = { twice: (x) => helper(x) * 2, base: path.basename('/a/b.txt') };",
    ),
    (
        "/workspace/node_modules/cjs-lib/lib/helper.js",
        "module.exports = (x) => x + 1;",
    ),
    (
        "/workspace/node_modules/esm-lib/package.json",
        r#"{"name":"esm-lib","type":"module","exports":{".":{"import":"./index.js","require":"./index.cjs"}}}"#,
    ),
    (
        "/workspace/node_modules/esm-lib/index.js",
        "export const kind = 'esm';\nexport default 7;",
    ),
    (
        "/workspace/node_modules/esm-lib/index.cjs",
        "exports.kind = 'cjs';",
    ),
    ("/workspace/data.json", r#"{"n": 5}"#),
];

#[test]
fn runs_a_typescript_main_module_importing_esm_and_cjs() {
    let main = r#"
import lib from "cjs-lib";
import esm, { kind } from "esm-lib";
import { readFileSync } from "node:fs";
import { createRequire } from "./local.ts";
enum Color { Red, Green }
interface Point { x: number }
const p: Point = { x: lib.twice(3) };
const data = JSON.parse(readFileSync("data.json", "utf8")) as { n: number };
console.log(p.x, lib.base, esm, kind, Color.Green, data.n, createRequire());
"#;
    let mut files = PKGS.to_vec();
    files.push(("/workspace/main.ts", main));
    files.push((
        "/workspace/local.ts",
        "export function createRequire(): string { return require.length >= 0 ? 'no' : 'x'; }",
    ));
    let mut e = engine(&files);
    // `require` isn't a global in ES modules (as in Node), so local.ts throws when called.
    let err = e.run_module("/workspace/main.ts").unwrap_err().to_string();
    assert!(err.contains("require is not defined"), "{err}");

    files.pop();
    files.push((
        "/workspace/local.ts",
        "export const createRequire = (): string => 'ok';",
    ));
    let mut e = engine(&files);
    e.run_module("/workspace/main.ts").unwrap();
    assert_eq!(e.take_output().stdout, "8 b.txt 7 esm 1 5 ok\n");
}

#[test]
fn require_uses_conditions_caches_and_reports_missing_modules() {
    let mut files = PKGS.to_vec();
    files.push((
        "/workspace/main.cjs",
        r#"
const a = require("cjs-lib");
const b = require("cjs-lib");
const esm = require("esm-lib");
let missing;
try { require("nope"); } catch (e) { missing = e.code; }
let esmErr;
try { require("./esm.mjs"); } catch (e) { esmErr = e.code; }
console.log(a === b, esm.kind, missing, esmErr, require("./data.json").n, typeof module, __filename);
"#,
    ));
    files.push(("/workspace/esm.mjs", "export default 1;"));
    let mut e = engine(&files);
    e.run_module("/workspace/main.cjs").unwrap();
    assert_eq!(
        e.take_output().stdout,
        "true cjs MODULE_NOT_FOUND ERR_REQUIRE_ESM 5 object /workspace/main.cjs\n"
    );
}

#[test]
fn fs_reads_the_vfs_only() {
    let mut e = engine(&[("/workspace/a/b.txt", "hello")]);
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const fs = (await import("node:fs")).default;
                let err;
                try { fs.readFileSync("/etc/passwd"); } catch (e) { err = [e.code, e.errno, e.syscall]; }
                const st = fs.statSync("a/b.txt");
                return [
                    fs.readFileSync("/workspace/a/b.txt", "utf8"),
                    fs.readdirSync("a"),
                    fs.readdirSync("/workspace", { withFileTypes: true }).map((d) => [d.name, d.isDirectory()]),
                    fs.existsSync("a"), fs.existsSync("/etc"),
                    st.isFile(), st.size, err,
                    fs.statSync("missing", { throwIfNoEntry: false }) ?? null,
                    await fs.promises.readFile("a/b.txt", "utf8"),
                ];
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(
        v,
        json!([
            "hello",
            ["b.txt"],
            [["a", true]],
            true,
            false,
            true,
            5,
            ["ENOENT", -2, "open"],
            null,
            "hello"
        ])
    );
}

#[test]
fn fs_writes_reach_the_host_vfs() {
    let (mut e, calls) = engine_with(&[("/workspace/keep.txt", "k")], Vfs::new());
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const fs = (await import("node:fs")).default;
                const code = (fn) => { try { fn(); return null; } catch (e) { return e.code; } };
                fs.mkdirSync("out");
                fs.writeFileSync("out/a.txt", "x");
                const missingParent = code(() => fs.writeFileSync("nope/a.txt", "x"));
                const first = fs.mkdirSync("out/deep/er", { recursive: true });
                fs.writeFileSync("out/a.txt", "one\n");
                fs.appendFileSync("out/a.txt", Buffer.from("two\n"));
                fs.writeFileSync("out/hex.bin", "cafe", "hex");
                const exists = code(() => fs.writeFileSync("out/a.txt", "x", { flag: "wx" }));
                const notEmpty = code(() => fs.rmdirSync("out"));
                const isDir = code(() => fs.rmSync("out"));
                fs.copyFileSync("out/a.txt", "out/deep/copy.txt");
                fs.renameSync("out/deep", "out/moved");
                fs.cpSync("out/moved", "out/cp", { recursive: true });
                fs.truncateSync("out/hex.bin", 1);
                fs.unlinkSync("out/moved/copy.txt");
                fs.rmdirSync("out/moved/er");
                const tmp = fs.mkdtempSync("out/tmp-");

                // File descriptors: buffered, written back on close.
                const fd = fs.openSync("out/fd.txt", "w+");
                fs.writeSync(fd, "hello ");
                fs.writeSync(fd, Buffer.from("world"));
                fs.writeSync(fd, "H", 0);
                const buf = Buffer.alloc(5);
                const n = fs.readSync(fd, buf, 0, 5, 6);
                const beforeClose = fs.readFileSync("out/fd.txt", "utf8");
                fs.closeSync(fd);
                const badFd = code(() => fs.closeSync(fd));
                const afd = fs.openSync("out/fd.txt", "a");
                fs.writeSync(afd, "!", 0);
                fs.closeSync(afd);

                // Streams, promises and callbacks.
                const ws = fs.createWriteStream("out/stream.txt");
                ws.write("a");
                await new Promise((resolve) => ws.end("b", resolve));
                await fs.promises.writeFile("out/p.txt", "p");
                await fs.promises.rm("out/p.txt");
                const fh = await fs.promises.open("out/fh.txt", "w");
                await fh.writeFile("handle");
                await fh.close();
                await new Promise((resolve, reject) =>
                    fs.mkdir("out/cb", (err) => (err ? reject(err) : resolve())));
                fs.utimesSync("out/a.txt", 0, new Date(1_700_000_000_000));
                const mtime = fs.statSync("out/a.txt").mtimeMs;

                return [
                    missingParent, first, exists, notEmpty, isDir,
                    n, buf.toString(), beforeClose, badFd, mtime,
                    tmp.startsWith("out/tmp-") && tmp.length === 14,
                    fs.readdirSync("out", { recursive: true }).filter((p) => !p.startsWith("tmp-")).sort(),
                ];
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(
        v,
        json!([
            "ENOENT",
            "/workspace/out/deep",
            "EEXIST",
            "ENOTEMPTY",
            "ERR_FS_EISDIR",
            5,
            "world",
            "",
            "EBADF",
            1_700_000_000_000.0,
            true,
            [
                "a.txt",
                "cb",
                "cp",
                "cp/copy.txt",
                "cp/er",
                "fd.txt",
                "fh.txt",
                "hex.bin",
                "moved",
                "stream.txt"
            ]
        ])
    );
    let vfs = calls.vfs();
    let read = |p: &str| String::from_utf8(vfs.read(p).unwrap().to_vec()).unwrap();
    assert_eq!(read("/workspace/out/a.txt"), "one\ntwo\n");
    assert_eq!(read("/workspace/out/cp/copy.txt"), "one\ntwo\n");
    assert_eq!(read("/workspace/out/fd.txt"), "Hello world!");
    assert_eq!(read("/workspace/out/stream.txt"), "ab");
    assert_eq!(read("/workspace/out/fh.txt"), "handle");
    assert_eq!(&*vfs.read("/workspace/out/hex.bin").unwrap(), &[0xca]);
    assert_eq!(read("/workspace/keep.txt"), "k");
}

#[test]
fn a_full_filesystem_is_enospc() {
    let vfs = Vfs::with_limits(trapezium_vfs::Limits {
        max_bytes: 16,
        max_files: 100,
    });
    let (mut e, calls) = engine_with(&[], vfs);
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const fs = (await import("node:fs")).default;
                fs.writeFileSync("small.txt", "0123456789");
                try { fs.writeFileSync("big.txt", "0123456789"); } catch (e) { return [e.code, e.message]; }
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(v[0], "ENOSPC");
    assert!(
        v[1].as_str().unwrap().contains("no space left on device"),
        "{v}"
    );
    assert!(!calls.vfs().exists("/workspace/big.txt"));
}

#[test]
fn path_buffer_and_process_behave_like_node() {
    let mut e = engine(&[]);
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const path = (await import("node:path")).default;
                const { Buffer } = await import("node:buffer");
                const b = Buffer.from("héllo");
                return [
                    path.join("/a/b", "../c", "./d.txt"), path.resolve("x/y"), path.relative("/a/b/c", "/a/d"),
                    path.dirname("/a/b/"), path.basename("/a/b.txt", ".txt"), path.extname("x.tar.gz"),
                    path.normalize("a//b/../c/"), path.parse("/home/u/f.txt"),
                    b.length, b.toString("hex"), b.toString("base64"), Buffer.from("aGk=", "base64").toString(),
                    Buffer.concat([Buffer.from("a"), Buffer.from("b")]).toString(), Buffer.byteLength("✓"),
                    Buffer.isBuffer(b.subarray(1)), Buffer.alloc(3, "ab").toString(),
                    process.cwd(), process.platform, typeof process.nextTick, global === globalThis,
                ];
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(
        v,
        json!([
            "/a/c/d.txt",
            "/workspace/x/y",
            "../../d",
            "/a",
            "b",
            ".gz",
            "a/c/",
            {"root": "/", "dir": "/home/u", "base": "f.txt", "ext": ".txt", "name": "f"},
            6,
            "68c3a96c6c6f",
            "aMOpbGxv",
            "hi",
            "ab",
            3,
            true,
            "aba",
            "/workspace",
            "linux",
            "function",
            true
        ])
    );
}

#[test]
fn typescript_errors_are_reported() {
    let mut e = engine(&[("/workspace/bad.ts", "const x: = 1;")]);
    let err = e.run_module("/workspace/bad.ts").unwrap_err().to_string();
    assert!(
        err.contains("TypeScript error in /workspace/bad.ts"),
        "{err}"
    );
    let mut e = engine(&[("/workspace/main.ts", "import 'missing-pkg';")]);
    let err = e.run_module("/workspace/main.ts").unwrap_err().to_string();
    assert!(err.contains("Cannot find module 'missing-pkg'"), "{err}");
}

#[test]
fn builtin_modules_export_every_property() {
    let mut e = engine(&[]);
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const { builtin } = globalThis[Symbol.for("trapezium.internal")];
                const out = {};
                for (const name of ["buffer", "fs", "path", "process", "url", "util"]) {
                    const ns = await import(`node:${name}`);
                    const missing = Object.keys(builtin(name)).filter((k) => !(k in ns));
                    if (missing.length > 0 && name !== "process") out[name] = missing;
                }
                return out;
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(v, json!({}), "add these to builtin_exports in loader.rs");
}
