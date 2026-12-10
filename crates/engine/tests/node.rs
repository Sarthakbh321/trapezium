//! The Node API layer over a VFS: module resolution and loading, CommonJS, TypeScript, built-ins.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::json;
use trapezium_core::assets::Assets;
use trapezium_core::calls::VfsCalls;
use trapezium_engine::Engine;
use trapezium_vfs::Vfs;

fn engine(files: &[(&str, &str)]) -> Engine {
    let mut vfs = Vfs::new();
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
    Engine::new(Assets::new(), VfsCalls { vfs }).unwrap()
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
                try { fs.readFileSync("/etc/passwd"); } catch (e) { err = e.code; }
                let rofs;
                try { fs.writeFileSync("x", "y"); } catch (e) { rofs = e.code; }
                const st = fs.statSync("a/b.txt");
                return [
                    fs.readFileSync("/workspace/a/b.txt", "utf8"),
                    fs.readdirSync("a"),
                    fs.readdirSync("/workspace", { withFileTypes: true }).map((d) => [d.name, d.isDirectory()]),
                    fs.existsSync("a"), fs.existsSync("/etc"),
                    st.isFile(), st.size, err, rofs,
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
            "ENOENT",
            "EROFS",
            null,
            "hello"
        ])
    );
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
