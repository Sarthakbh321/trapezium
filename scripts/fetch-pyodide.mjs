#!/usr/bin/env node
// Fetch the pinned Pyodide distribution (and optionally prebuilt packages) into target/pyodide/<version>/.
//
//   node scripts/fetch-pyodide.mjs [package ...]      e.g. `pnpm pyodide:fetch pandas`
//
// The core files come from the npm tarball, checked against a pinned sha512. Packages come from the
// Pyodide CDN and are checked against the sha256 in that tarball's pyodide-lock.json. Nothing runs;
// files are only downloaded, verified and written. Re-running skips files that already verify.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { die, dim, green, heading, note, ok, table, warn } from "./lib/ui.mjs";

const VERSION = "314.0.8";
const TARBALL = `https://registry.npmjs.org/pyodide/-/pyodide-${VERSION}.tgz`;
const TARBALL_SHA512 =
  "74Wq1kXOC+CCEzAfxuRAO701nAcCMLjf8NrwvWpu8S41dVMXwXmLQ05dYB+F4e46AdnGo0oq7YHSVUpHsoarLQ==";
const CDN = `https://cdn.jsdelivr.net/pyodide/v${VERSION}/full/`;
const CORE_FILES = [
  "pyodide.mjs",
  "pyodide.asm.mjs",
  "pyodide.asm.wasm",
  "python_stdlib.zip",
  "pyodide-lock.json",
];

const root = new URL("..", import.meta.url).pathname;
const size = (bytes) =>
  bytes < 1e6 ? `${Math.max(1, Math.round(bytes / 1e3))} kB` : `${(bytes / 1e6).toFixed(1)} MB`;
const dest = join(root, "target", "pyodide", VERSION);

/** Try up to four times: one dropped connection shouldn't fail a CI job. Hashes are checked later. */
async function download(url) {
  for (let attempt = 1; ; attempt++) {
    let retry = true;
    try {
      const res = await fetch(url);
      if (res.ok) return Buffer.from(await res.arrayBuffer());
      retry = res.status >= 500 || res.status === 429;
      throw new Error(`${res.status}`);
    } catch (e) {
      const reason = e.cause?.message ?? e.message;
      if (!retry || attempt === 4) throw new Error(`GET ${url}: ${reason}`);
      warn(`GET ${url}: ${reason}. Trying again (${attempt} of 3)`);
      await new Promise((done) => setTimeout(done, 1000 * 2 ** attempt));
    }
  }
}

function digest(algo, bytes, encoding) {
  return createHash(algo).update(bytes).digest(encoding);
}

async function fetchCore() {
  if (CORE_FILES.every((f) => existsSync(join(dest, f)))) {
    ok(`core files already present ${dim(`(${dest})`)}`);
    return;
  }
  note(`downloading ${TARBALL}`);
  const tgz = await download(TARBALL);
  if (digest("sha512", tgz, "base64") !== TARBALL_SHA512)
    throw new Error(`integrity mismatch: ${TARBALL}`);
  const tmp = mkdtempSync(join(tmpdir(), "trz-pyodide-"));
  try {
    writeFileSync(join(tmp, "p.tgz"), tgz);
    execFileSync("tar", ["-xzf", join(tmp, "p.tgz"), "-C", tmp]);
    mkdirSync(dest, { recursive: true });
    for (const f of CORE_FILES) writeFileSync(join(dest, f), readFileSync(join(tmp, "package", f)));
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
  ok(`core files verified (sha512) and written ${dim(`(${dest})`)}`);
}

async function fetchPackages(names) {
  const lock = JSON.parse(readFileSync(join(dest, "pyodide-lock.json"), "utf8"));
  const wanted = new Set();
  const visit = (name) => {
    const key = name.toLowerCase();
    const pkg = lock.packages[key];
    if (!pkg) throw new Error(`not in pyodide-lock.json: ${name}`);
    if (wanted.has(key)) return;
    wanted.add(key);
    for (const dep of pkg.depends) visit(dep);
  };
  for (const n of names) visit(n);
  if (wanted.size === 0) return;
  const rows = [["Package", "Version", "Size", "Status"]];
  let fetched = 0;
  for (const key of [...wanted].sort()) {
    const { name, version, file_name: file, sha256 } = lock.packages[key];
    const path = join(dest, file);
    let status = { text: "already present", style: dim };
    let bytes = existsSync(path) ? readFileSync(path) : null;
    if (bytes === null || digest("sha256", bytes, "hex") !== sha256) {
      bytes = await download(CDN + file);
      if (digest("sha256", bytes, "hex") !== sha256) throw new Error(`sha256 mismatch: ${file}`);
      writeFileSync(path, bytes);
      status = { text: "downloaded", style: green };
      fetched++;
    }
    rows.push([name, version, size(bytes.length), status]);
  }
  heading(`Packages · ${wanted.size} including dependencies`);
  table(rows, { right: [2] });
  ok(`${fetched} downloaded, ${wanted.size - fetched} already present; all sha256-verified`);
}

try {
  heading(`Pyodide ${VERSION}`);
  await fetchCore();
  await fetchPackages(process.argv.slice(2));
} catch (e) {
  die(e.message);
}
