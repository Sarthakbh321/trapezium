#!/usr/bin/env node
// Link the development runtime into both packages, the layout a published package ships:
//
//   <package>/runtime/trapezium-worker   the worker binary (target/debug)
//   <package>/runtime/pyodide/           Pyodide (target/pyodide/<version>, from `pnpm pyodide:fetch`)
//
// Run by `pnpm build:native` after the worker is built. `Sandbox` finds the runtime there (or in
// TRAPEZIUM_WORKER / TRAPEZIUM_PYODIDE_DIR).

import { existsSync, lstatSync, mkdirSync, rmSync, symlinkSync } from "node:fs";
import { join, relative } from "node:path";
import { die, green, heading, note, table, warn, yellow } from "./lib/ui.mjs";

const PYODIDE_VERSION = "314.0.8";
const root = new URL("..", import.meta.url).pathname;
const worker = join(
  root,
  "target",
  "debug",
  process.platform === "win32" ? "trapezium-worker.exe" : "trapezium-worker",
);
const pyodide = join(root, "target", "pyodide", PYODIDE_VERSION);
const packages = [
  ["node", join(root, "bindings", "node")],
  ["python", join(root, "bindings", "python", "python", "trapezium")],
];

if (!existsSync(worker))
  die(`no worker binary at ${relative(root, worker)}; run \`cargo build -p trapezium-worker\``);
const havePyodide = existsSync(join(pyodide, "pyodide.asm.wasm"));

function link(target, path) {
  if (existsSync(path) || isLink(path)) rmSync(path, { recursive: true, force: true });
  symlinkSync(target, path);
}

function isLink(path) {
  try {
    return lstatSync(path).isSymbolicLink();
  } catch {
    return false;
  }
}

heading("Runtime");
const rows = [["Package", "Worker", "Python (Pyodide)"]];
for (const [name, dir] of packages) {
  const runtime = join(dir, "runtime");
  mkdirSync(runtime, { recursive: true });
  link(worker, join(runtime, "trapezium-worker"));
  if (havePyodide) link(pyodide, join(runtime, "pyodide"));
  else rmSync(join(runtime, "pyodide"), { recursive: true, force: true });
  rows.push([
    name,
    { text: "linked", style: green },
    havePyodide ? { text: "linked", style: green } : { text: "missing", style: yellow },
  ]);
}
table(rows);
note(`worker  → ${relative(root, worker)}`);
if (havePyodide) note(`pyodide → ${relative(root, pyodide)}`);
else warn("Python runs need Pyodide: run `pnpm pyodide:fetch`, then `pnpm build:native`");
