// What the built npm packages contain (scripts/build-npm.mjs, scripts/test-npm.mjs).
import { readFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";

export const MAIN = "trapezium-sandbox";
export const WORKER = "trapezium-worker";
/** Pyodide's core. Packages (numpy, pandas, ...) are downloaded when a sandbox installs them. */
export const PYODIDE_FILES = [
  "pyodide.mjs",
  "pyodide.asm.mjs",
  "pyodide.asm.wasm",
  "python_stdlib.zip",
  "pyodide-lock.json",
];
/** As for the wheel (scripts/lib/wheel.py). */
export const MAX_BYTES = 80_000_000;
/** The oldest glibc the Linux packages run on, as for the wheels. */
export const GLIBC = [2, 28];

/** npm's install conditions for a platform such as `linux-x64-gnu`. */
export function conditions(platform) {
  const [os, cpu, abi] = platform.split("-");
  return { os: [os], cpu: [cpu], ...(abi === "gnu" ? { libc: ["glibc"] } : {}) };
}

/** The files in an npm tarball: `[{ path, executable, data }]`, without the `package/` prefix. */
export function readTarball(file) {
  const tar = gunzipSync(readFileSync(file));
  const text = (from, length) => tar.toString("utf8", from, from + length).replace(/\0.*$/s, "");
  const files = [];
  for (let at = 0; at + 512 <= tar.length && tar[at] !== 0; ) {
    const size = Number.parseInt(text(at + 124, 12), 8);
    const type = text(at + 156, 1);
    // npm writes plain entries for names this short. Anything else isn't a file we put there.
    if (type !== "" && type !== "0") throw new Error(`unexpected entry type ${type} in ${file}`);
    files.push({
      path: text(at, 100).replace(/^package\//, ""),
      executable: (Number.parseInt(text(at + 100, 8), 8) & 0o111) !== 0,
      data: tar.subarray(at + 512, at + 512 + size),
    });
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return files;
}

/** The newest glibc version that `binary` names in its symbol versions, as `[major, minor]`. */
export function glibcNeeded(binary) {
  let newest = [0, 0];
  for (const [, major, minor] of binary.toString("latin1").matchAll(/\0GLIBC_(\d+)\.(\d+)/g)) {
    const version = [Number(major), Number(minor)];
    if (version[0] > newest[0] || (version[0] === newest[0] && version[1] > newest[1]))
      newest = version;
  }
  return newest;
}

/** The problems with a platform package's contents. Empty when it's fine. */
export function inspectPlatform(files, platform, bytes) {
  const addon = `trapezium.${platform}.node`;
  const worker = `runtime/${WORKER}`;
  const expected = [
    "package.json",
    "README.md",
    "LICENSE",
    "THIRD_PARTY_LICENSES.txt",
    addon,
    worker,
    ...PYODIDE_FILES.map((name) => `runtime/pyodide/${name}`),
  ];
  const problems = compare(files, expected);
  if (bytes > MAX_BYTES) problems.push(`it is ${(bytes / 1e6).toFixed(1)} MB`);
  if (files.some((f) => f.path === worker && !f.executable))
    problems.push("the worker isn't executable");
  if (platform.startsWith("linux")) {
    for (const { path, data } of files.filter((f) => f.path === addon || f.path === worker)) {
      const [major, minor] = glibcNeeded(data);
      if (major !== GLIBC[0] || minor > GLIBC[1])
        problems.push(`${path} needs glibc ${major}.${minor}, over ${GLIBC.join(".")}`);
    }
  }
  return problems;
}

/** The problems with the main package's contents: our JavaScript and its types, nothing else. */
export function inspectMain(files, modules) {
  const dist = modules.flatMap((name) => [`dist/${name}.js`, `dist/${name}.d.ts`]);
  return compare(files, ["package.json", "README.md", "LICENSE", ...dist]);
}

function compare(files, expected) {
  const found = new Set(files.map((f) => f.path));
  return [
    ...expected.filter((name) => !found.has(name)).map((name) => `${name} is missing`),
    ...[...found]
      .filter((name) => !expected.includes(name))
      .map((name) => `${name} shouldn't be there`),
  ];
}
