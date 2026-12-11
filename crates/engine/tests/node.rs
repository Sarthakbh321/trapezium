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
                const { builtinModules } = await import("node:module");
                const out = {};
                for (const name of builtinModules) {
                    const ns = await import(`node:${name}`);
                    if (ns.default !== builtin(name)) out[name] = "default";
                    const missing = Object.keys(builtin(name)).filter(
                        (k) => /^[A-Za-z_$][\w$]*$/.test(k) && !(k in ns) && !k.startsWith("_"),
                    );
                    if (missing.length > 0) out[name] = missing;
                }
                return [builtinModules.length > 40, out];
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(v, json!([true, {}]), "regenerate with `pnpm gen`");
}

#[test]
fn vendored_builtins_behave_like_node() {
    let mut e = engine(&[]);
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const { EventEmitter, once } = await import("node:events");
                const { Readable, Transform, pipeline } = await import("node:stream");
                const { pipeline: pipelineP } = await import("node:stream/promises");
                const zlib = (await import("node:zlib")).default;
                const crypto = (await import("node:crypto")).default;
                const util = (await import("node:util")).default;
                const assert = (await import("node:assert")).default;
                const { StringDecoder } = await import("node:string_decoder");
                const qs = (await import("node:querystring")).default;
                const url = (await import("node:url")).default;

                const em = new EventEmitter();
                const got = once(em, "ping");
                em.emit("ping", 7);

                const upper = new Transform({
                    transform(chunk, _enc, cb) { cb(null, chunk.toString().toUpperCase()); },
                });
                const chunks = [];
                await pipelineP(Readable.from(["ab", "cd"]), upper, async function* (source) {
                    for await (const c of source) chunks.push(c.toString());
                });

                const packed = zlib.gzipSync(Buffer.from("hello hello hello"));
                const decoder = new StringDecoder("utf8");
                const euro = Buffer.from("€");
                let threw;
                try { assert.deepStrictEqual({ a: [1] }, { a: [2] }); } catch (err) { threw = err.code; }
                return [
                    await got,
                    chunks.join(""),
                    typeof pipeline,
                    packed[0] === 0x1f && packed[1] === 0x8b,
                    zlib.gunzipSync(packed).toString(),
                    zlib.inflateSync(zlib.deflateSync("x".repeat(100))).length,
                    crypto.createHash("sha256").update("abc").digest("hex"),
                    crypto.createHash("md5").update("abc").digest("base64"),
                    crypto.createHmac("sha1", "key").update("data").digest("hex"),
                    crypto.randomBytes(8).length,
                    /^[0-9a-f-]{36}$/.test(crypto.randomUUID()),
                    util.format("%s=%d %j", "n", 42, { a: 1 }, "tail", 3),
                    util.inspect({ a: [1, 2], b: "x" }),
                    util.isDeepStrictEqual([1, { b: 2 }], [1, { b: 2 }]),
                    threw,
                    decoder.write(euro.subarray(0, 2)) + decoder.write(euro.subarray(2)),
                    qs.stringify({ a: 1, b: ["x", "y"] }),
                    url.parse("https://h.example/p?q=1").pathname,
                    url.fileURLToPath("file:///workspace/a%20b.txt"),
                    (({ hostname, port, path, auth }) => [hostname, port, path, auth])(
                        url.urlToHttpOptions(new URL("http://u:p%40@[::1]:8080/a?b=1")),
                    ),
                ];
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(
        v,
        json!([
            [7],
            "ABCD",
            "function",
            true,
            "hello hello hello",
            100,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "kAFQmDzST7DWlj99KOF/cg==",
            "104152c5bfdca07bc633eebd46199f0255c9f49d",
            8,
            true,
            "n=42 {\"a\":1} tail 3",
            "{ a: [ 1, 2 ], b: 'x' }",
            true,
            "ERR_ASSERTION",
            "€",
            "a=1&b=x&b=y",
            "/p",
            "/workspace/a b.txt",
            ["::1", 8080, "/a?b=1", "u:p@"]
        ])
    );
}

#[test]
fn fs_streams_module_and_globals() {
    let (mut e, calls) = engine_with(&[("/workspace/in.txt", "line one\nline two\n")], Vfs::new());
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const fs = (await import("node:fs")).default;
                const { pipeline } = await import("node:stream/promises");
                const zlib = (await import("node:zlib")).default;
                const { createRequire, isBuiltin } = await import("node:module");
                const os = (await import("node:os")).default;
                const { setTimeout: sleep } = await import("node:timers/promises");

                await pipeline(fs.createReadStream("in.txt"), zlib.createGzip(), fs.createWriteStream("in.txt.gz"));
                const back = zlib.gunzipSync(fs.readFileSync("in.txt.gz")).toString();

                const out = fs.createWriteStream("out.txt");
                out.write("a");
                out.end("b");
                await new Promise((resolve) => out.on("finish", resolve));

                const require = createRequire("file:///workspace/main.js");
                await sleep(1);
                const immediate = await new Promise((resolve) => setImmediate(resolve, "now"));
                const ac = new AbortController();
                ac.abort();
                return [
                    back,
                    fs.readFileSync("out.txt", "utf8"),
                    require("path").basename("/x/y.z"),
                    require.resolve("fs"),
                    isBuiltin("node:zlib"),
                    isBuiltin("left-pad"),
                    os.platform(),
                    os.EOL,
                    immediate,
                    ac.signal.aborted,
                    typeof EventTarget,
                ];
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(
        v,
        json!([
            "line one\nline two\n",
            "ab",
            "y.z",
            "fs",
            true,
            false,
            "linux",
            "\n",
            "now",
            true,
            "function"
        ])
    );
    assert!(calls.vfs().exists("/workspace/in.txt.gz"));
}

/// What packages read when they load (undici, which cheerio imports, reads all of these): Node's
/// constant tables, message ports and the WHATWG streams, all real.
#[test]
fn modules_packages_read_when_they_load() {
    let mut e = engine(&[]);
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const http2 = await import("node:http2");
                const zlib = await import("node:zlib");
                const wt = await import("node:worker_threads");
                const web = await import("node:stream/web");
                const { port1, port2 } = new wt.MessageChannel();
                const got = new Promise((resolve) => (port2.onmessage = (m) => { resolve(m.data); port2.close(); }));
                port1.postMessage({ n: [1, 2] });
                wt.markAsUncloneable({});
                const chunks = [];
                await new web.ReadableStream({ start(c) { c.enqueue("a"); c.enqueue("b"); c.close(); } })
                    .pipeTo(new web.WritableStream({ write(c) { chunks.push(c); } }));
                let zstd;
                try { zlib.createZstdDecompress(); } catch (err) { zstd = err.code; }
                return [
                    http2.constants.HTTP2_HEADER_AUTHORITY,
                    typeof zlib.constants.ZSTD_d_windowLogMax,
                    zstd,
                    (await got).n,
                    chunks.join(""),
                    web.ReadableStream === ReadableStream,
                ];
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(
        v,
        json!([
            ":authority",
            "number",
            "ERR_NOT_SUPPORTED",
            [1, 2],
            "ab",
            true
        ])
    );
}

#[test]
fn unavailable_builtins_load_but_fail_when_used() {
    let mut e = engine(&[("/workspace/addon/build/addon.node", "\u{7f}ELF")]);
    let v = e
        .eval(
            "t.js",
            r#"(async () => {
                const out = [];
                for (const [name, use] of [
                    ["child_process", (m) => m.execSync("ls")],
                    // A client request is made; a refusal arrives later as its "error" event.
                    ["http", (m) => m.request("http://example.com")],
                    ["net", (m) => new m.Socket()],
                    ["worker_threads", (m) => new m.Worker("x.js")],
                    ["vm", (m) => m.runInNewContext("1")],
                    ["crypto", (m) => m.createCipheriv("aes-128-cbc", "k", "iv")],
                    ["http", (m) => m.createServer().listen(3000)],
                    ["module", (m) => m.createRequire("/workspace/x.js")("./addon/build/addon.node")],
                    ["process", (m) => m.default.dlopen({}, "/workspace/addon/build/addon.node")],
                ]) {
                    const m = await import(`node:${name}`);
                    try { use(m); out.push("ran"); } catch (e) { out.push(e.code); }
                }
                // What a denial says, for an agent reading stderr. (This engine has no processes;
                // in a worker they're new workers.) spawn reports it as an "error" event, as Node
                // reports a process that can't start.
                const cp = await import("node:child_process");
                out.push(await new Promise((resolve) => cp.spawn("ls").on("error", (e) => resolve(e.message))));
                const { isMainThread } = await import("node:worker_threads");
                const { STATUS_CODES } = await import("node:http");
                return [out, isMainThread, STATUS_CODES[404]];
            })()"#
                .into(),
        )
        .unwrap();
    assert_eq!(
        v,
        json!([
            [
                "process_spawn_denied",
                "ran",
                "network_denied",
                "process_spawn_denied",
                "ERR_NOT_SUPPORTED",
                "ERR_NOT_SUPPORTED",
                "listen_denied",
                "native_addon",
                "native_addon",
                "node:child_process spawn() is not available in the sandbox (process_spawn_denied)"
            ],
            true,
            "Not Found"
        ])
    );
}

#[test]
fn console_formats_like_node() {
    let mut e = engine(&[]);
    e.eval(
        "t.js",
        r#"console.log("n=%d", 5, { a: 1 }, [1, "x"], "s"); console.error(new Map([[1, 2]]).size)"#
            .into(),
    )
    .unwrap();
    let out = e.take_output();
    assert_eq!(out.stdout, "n=5 { a: 1 } [ 1, 'x' ] s\n");
    assert_eq!(out.stderr, "1\n");
}

#[test]
fn packages_without_a_type_are_esm_by_syntax() {
    let mut e = engine(&[
        (
            "/workspace/node_modules/dual/package.json",
            r#"{"name":"dual","main":"index.js"}"#,
        ),
        (
            "/workspace/node_modules/dual/index.js",
            "import { basename } from 'node:path';\nexport default basename('/a/b.txt');",
        ),
        (
            "/workspace/main.mjs",
            "import b from 'dual';\nconsole.log(b);",
        ),
    ]);
    e.run_module("/workspace/main.mjs").unwrap();
    assert_eq!(e.take_output().stdout, "b.txt\n");
}

#[test]
fn esm_imports_commonjs_names_like_node() {
    let mut e = engine(&[
        (
            "/workspace/node_modules/sheet/package.json",
            r#"{"name":"sheet","main":"sheet.js"}"#,
        ),
        // The patterns cjs-module-lexer finds: `exports.x =`, `module.exports = { … }`,
        // `Object.defineProperty`, string names, and re-exports through `require`.
        (
            "/workspace/node_modules/sheet/sheet.js",
            r#"
var XLSX = {};
XLSX.version = "1";
exports.utils = { book_new: () => "book" };
exports["with-dash"] = 2;
Object.defineProperty(exports, "getter", { enumerable: true, get: function () { return 3; } });
__exportStar(require("./more"), exports);
function __exportStar(m, e) { for (var k in m) e[k] = m[k]; }
exports.default = "ignored as a name";
"#,
        ),
        (
            "/workspace/node_modules/sheet/more.js",
            "module.exports = { writeFile: () => 'written', ...require('./deep') };",
        ),
        (
            "/workspace/node_modules/sheet/deep.js",
            "exports.deep = 4;\nmodule.exports.cycle = require('./more').writeFile;",
        ),
        // `module.exports = require(...)` takes the target's names; a cycle ends.
        (
            "/workspace/node_modules/alias/package.json",
            r#"{"name":"alias","main":"index.js"}"#,
        ),
        (
            "/workspace/node_modules/alias/index.js",
            "module.exports = require('sheet');",
        ),
        (
            "/workspace/node_modules/loop/package.json",
            r#"{"name":"loop","main":"a.js"}"#,
        ),
        (
            "/workspace/node_modules/loop/a.js",
            "exports.a = 1;\n__exportStar(require('./b'));\nfunction __exportStar(m) { Object.assign(exports, m); }",
        ),
        (
            "/workspace/node_modules/loop/b.js",
            "exports.b = 2;\n__exportStar(require('./a'));\nfunction __exportStar(m) { Object.assign(exports, m); }",
        ),
        // A name the analysis can't see is only on the default export.
        (
            "/workspace/node_modules/dynamic/package.json",
            r#"{"name":"dynamic","main":"index.js"}"#,
        ),
        (
            "/workspace/node_modules/dynamic/index.js",
            "const name = 'hidden';\nexports[name] = 5;\nmodule.exports.seen = 6;",
        ),
        (
            "/workspace/main.mjs",
            r#"
import sheet, { utils, getter, writeFile, deep, "with-dash" as dash } from "sheet";
import * as ns from "sheet";
import { utils as aliased } from "alias";
import { a, b } from "loop";
import dyn, * as dynNs from "dynamic";
console.log(utils.book_new(), getter, writeFile(), deep, dash, sheet.default);
console.log(Object.keys(ns).sort().join(","));
console.log(aliased === utils, a, b, dyn.hidden, "hidden" in dynNs, dynNs.seen);
"#,
        ),
    ]);
    e.run_module("/workspace/main.mjs").unwrap();
    assert_eq!(
        e.take_output().stdout,
        "book 3 written 4 2 ignored as a name\n\
         cycle,deep,default,getter,module.exports,utils,with-dash,writeFile\n\
         true 1 2 5 false 6\n"
    );
}
