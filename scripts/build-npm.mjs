#!/usr/bin/env node
// Build the npm packages: `trapezium-sandbox` (our JavaScript) and the one with this platform's
// binaries, which it depends on.
//
//   pnpm npm:build                    needs `pnpm pyodide:fetch`; writes target/npm/*.tgz
//   pnpm npm:build --bin-dir <dir>    package the release binaries in <dir> instead of building them
//
// On Linux, `scripts/linux-packages.sh build` compiles in a container with an old glibc and then runs
// this with --bin-dir. The packages are assembled in target/npm-stage, so nothing from a development
// checkout (debug builds, links, extra Pyodide packages) can get in.

import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  globSync,
  mkdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { addonFile, PLATFORMS, platformPackage } from "../bindings/node/src/platform.ts";
import {
  conditions,
  inspectMain,
  inspectPlatform,
  PYODIDE_FILES,
  readTarball,
  WORKER,
} from "./lib/npm.mjs";
import { die, error, heading, ok } from "./lib/ui.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const source = join(root, "bindings", "node");
const stage = join(root, "target", "npm-stage");
const out = join(root, "target", "npm");
const { values } = parseArgs({ options: { "bin-dir": { type: "string" } } });

const platform = `${process.platform}-${process.arch}${process.platform === "linux" ? "-gnu" : ""}`;
if (!PLATFORMS.includes(platform)) die(`there is no package for ${platform}`);
const library = process.platform === "darwin" ? "libtrapezium_node.dylib" : "libtrapezium_node.so";

function run(command, args, options = {}) {
  const done = spawnSync(command, args, { cwd: root, stdio: "inherit", ...options });
  if (done.error) die(`can't run ${command}: ${done.error.message}`);
  if (done.status !== 0) die(`\`${command} ${args.join(" ")}\` failed (${done.status})`);
  return done.stdout;
}

/** The Pyodide release the host library expects, as `pnpm pyodide:fetch` wrote it. */
function pyodideDir() {
  const rust = readFileSync(join(root, "crates", "core", "src", "sandbox.rs"), "utf8");
  const version = rust.match(/PYODIDE_VERSION: &str = "([^"]+)"/)?.[1];
  if (!version) die("no PYODIDE_VERSION in crates/core/src/sandbox.rs");
  const dir = join(root, "target", "pyodide", version);
  const missing = PYODIDE_FILES.find((name) => !existsSync(join(dir, name)));
  if (missing) die(`Pyodide ${version} isn't complete (no ${missing}): run \`pnpm pyodide:fetch\``);
  return dir;
}

function binaries() {
  if (values["bin-dir"]) return resolve(values["bin-dir"]);
  // One at a time, as for the wheel: together, Cargo would give the worker the addon's features.
  for (const crate of ["trapezium-worker", "trapezium-node"])
    run("cargo", ["build", "--release", "--locked", "-p", crate]);
  return join(process.env.CARGO_TARGET_DIR ?? join(root, "target"), "release");
}

const writeJson = (path, value) => writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`);

/** Pack `dir` into target/npm and check what's inside. */
function pack(dir, inspect) {
  const args = ["pack", "--json", "--ignore-scripts", "--pack-destination", out];
  const output = run("npm", args, { cwd: dir, stdio: ["ignore", "pipe", "inherit"] });
  const parsed = JSON.parse(String(output));
  const [{ filename }] = Array.isArray(parsed) ? parsed : Object.values(parsed);
  const file = join(out, filename);
  const bytes = statSync(file).size;
  const problems = inspect(readTarball(file), bytes);
  for (const problem of problems) error(`${filename}: ${problem}`);
  if (problems.length > 0) process.exit(1);
  ok(`target/npm/${filename} (${(bytes / 1e6).toFixed(bytes < 1e6 ? 2 : 1)} MB)`);
}

heading("npm packages");
const pyodide = pyodideDir();
const bin = binaries();
for (const dir of [stage, out]) {
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
}
const {
  scripts: _,
  devDependencies: __,
  napi: ___,
  ...manifest
} = JSON.parse(readFileSync(join(source, "package.json"), "utf8"));

// The platform package.
const native = join(stage, platform);
const name = platformPackage(platform);
mkdirSync(join(native, "runtime", "pyodide"), { recursive: true });
copyFileSync(join(bin, library), join(native, addonFile(platform)));
copyFileSync(join(bin, WORKER), join(native, "runtime", WORKER));
chmodSync(join(native, "runtime", WORKER), 0o755);
for (const file of PYODIDE_FILES)
  copyFileSync(join(pyodide, file), join(native, "runtime", "pyodide", file));
for (const file of ["LICENSE", "THIRD_PARTY_LICENSES.txt"])
  copyFileSync(join(root, file), join(native, file));
writeFileSync(
  join(native, "README.md"),
  `# ${name}\n\nThe ${platform} files of [trapezium-sandbox](https://www.npmjs.com/package/trapezium-sandbox).\n` +
    "Install that package instead: it depends on this one.\n",
);
writeJson(join(native, "package.json"), {
  name,
  version: manifest.version,
  description: `The ${platform} files of trapezium-sandbox.`,
  homepage: manifest.homepage,
  bugs: manifest.bugs,
  license: manifest.license,
  author: manifest.author,
  repository: manifest.repository,
  files: [addonFile(platform), "runtime", "THIRD_PARTY_LICENSES.txt"],
  engines: manifest.engines,
  ...conditions(platform),
});
pack(native, (files, bytes) => inspectPlatform(files, platform, bytes));

// The main package. Its platform packages are exactly its own version.
const main = join(stage, "main");
mkdirSync(main);
run("pnpm", ["exec", "tsc", "-p", "tsconfig.build.json", "--outDir", join(main, "dist")], {
  cwd: source,
});
copyFileSync(join(root, "LICENSE"), join(main, "LICENSE"));
copyFileSync(join(source, "README.md"), join(main, "README.md"));
writeJson(join(main, "package.json"), {
  ...manifest,
  optionalDependencies: Object.fromEntries(
    PLATFORMS.map((p) => [platformPackage(p), manifest.version]),
  ),
});
const modules = globSync("**/*.ts", { cwd: join(source, "src") }).map((f) => f.slice(0, -3));
pack(main, (files) => inspectMain(files, modules));

// The types, in a project with an older `lib` and without @types/node.
const app = join(stage, "app");
mkdirSync(join(app, "node_modules"), { recursive: true });
symlinkSync(main, join(app, "node_modules", "trapezium-sandbox"));
writeFileSync(
  join(app, "app.mts"),
  'import { Sandbox } from "trapezium-sandbox";\n' +
    "const sb = await Sandbox.create();\n" +
    'export const code: number = (await sb.shell("ls")).exitCode;\n',
);
const options = ["--noEmit", "--strict", "--target", "es2022", "--lib", "es2022", "--types", ""];
run("pnpm", [
  "exec",
  "tsc",
  "--ignoreConfig",
  ...options,
  "--module",
  "nodenext",
  join(app, "app.mts"),
]);
ok("the types work in a strict TypeScript project");
