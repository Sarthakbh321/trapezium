#!/usr/bin/env node
// Install the built npm packages the way a user does, and use them.
//
//   pnpm npm:test            with npm and pnpm
//   node scripts/test-npm.mjs npm
//
// Serves target/npm from a small registry on this machine, with the packages of the other platforms
// listed but not downloadable, so the package manager has to pick the right one. Then installs
// `trapezium-sandbox` in an empty project and runs scripts/lib/npm_smoke.mjs there with an empty
// environment. It needs no network, and no packages itself: it also runs in plain Node images.

import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { conditions, MAIN, readTarball, WORKER } from "./lib/npm.mjs";
import { die, heading, ok } from "./lib/ui.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const INSTALL = {
  npm: ["install", "--no-audit", "--no-fund", MAIN],
  pnpm: ["add", MAIN],
};

/** The registry's documents by package name, and its tarballs by path. */
function packages(origin) {
  const docs = new Map();
  const tarballs = new Map();
  const add = (manifest, dist) =>
    docs.set(manifest.name, {
      name: manifest.name,
      "dist-tags": { latest: manifest.version },
      // Package managers can hold back new releases.
      time: { [manifest.version]: "2020-01-01T00:00:00.000Z" },
      versions: { [manifest.version]: { ...manifest, dist } },
    });
  const built = readdirSync(join(root, "target", "npm")).filter((file) => file.endsWith(".tgz"));
  for (const file of built) {
    const path = join(root, "target", "npm", file);
    const entry = readTarball(path).find((f) => f.path === "package.json");
    const data = readFileSync(path);
    tarballs.set(`/files/${file}`, data);
    const integrity = `sha512-${createHash("sha512").update(data).digest("base64")}`;
    add(JSON.parse(entry.data.toString()), { tarball: `${origin}/files/${file}`, integrity });
  }
  const main = docs.get(MAIN);
  if (!main || docs.size !== 2) die("expected two packages in target/npm: run `pnpm npm:build`");
  const version = main["dist-tags"].latest;
  for (const name of Object.keys(main.versions[version].optionalDependencies)) {
    if (docs.has(name)) continue;
    const platform = name.slice(name.indexOf("/") + 1);
    const integrity = `sha512-${createHash("sha512").update(name).digest("base64")}`;
    const dist = { tarball: `${origin}/files/${platform}`, integrity };
    add({ name, version, ...conditions(platform) }, dist);
  }
  return { docs, tarballs };
}

/** Run a command in `cwd` and return its output. `quiet`: anything on stderr is a failure too. */
function run(command, args, cwd, quiet = false) {
  const env = { HOME: cwd, PATH: process.env.PATH, TMPDIR: cwd, CI: "1" };
  return new Promise((done) => {
    const child = spawn(command, args, { cwd, env, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (data) => {
      stdout += data;
    });
    child.stderr.on("data", (data) => {
      stderr += data;
    });
    child.on("error", (e) => die(`can't run ${command}: ${e.message}`));
    child.on("close", (status) => {
      if (status !== 0 || (quiet && stderr !== "")) {
        console.error(stdout + stderr);
        die(`\`${command} ${args[0]}\` ${status ? `failed (${status})` : "printed to stderr"}`);
      }
      done(stdout.trim());
    });
  });
}

const managers = process.argv.length > 2 ? process.argv.slice(2) : Object.keys(INSTALL);
const unknown = managers.find((m) => !(m in INSTALL));
if (unknown) die(`don't know how to install with ${unknown}`);

let registry;
const refused = [];
const server = createServer((request, response) => {
  const path = decodeURIComponent(request.url.split("?")[0]);
  const tarball = registry.tarballs.get(path);
  const doc = registry.docs.get(path.slice(1));
  if (tarball) response.end(tarball);
  else if (doc) response.setHeader("content-type", "application/json").end(JSON.stringify(doc));
  else {
    refused.push(path);
    response.writeHead(404).end("{}");
  }
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
const origin = `http://127.0.0.1:${server.address().port}`;
registry = packages(origin);

for (const manager of managers) {
  const project = mkdtempSync(join(tmpdir(), "trapezium-npm-"));
  try {
    heading(`npm packages · ${manager} ${await run(manager, ["--version"], project)}`);
    writeFileSync(join(project, "package.json"), '{ "name": "app", "private": true }\n');
    writeFileSync(join(project, ".npmrc"), `registry=${origin}/\n`);
    await run(manager, INSTALL[manager], project);
    const wrong = refused.filter((path) => path.startsWith("/files/"));
    if (wrong.length > 0) die(`${manager} tried to download ${wrong.join(", ")}`);
    ok(`installs with ${manager} (Node ${process.versions.node})`);
    if (process.platform === "darwin") {
      // Apple silicon kills a program without a valid signature (ours is ad-hoc).
      // pnpm keeps packages in a hidden directory, which globs skip.
      const binaries = readdirSync(join(project, "node_modules"), { recursive: true }).filter(
        (file) => basename(file) === WORKER || file.endsWith(".node"),
      );
      if (binaries.length < 2) die("the binaries aren't installed");
      for (const file of binaries)
        await run(
          "/usr/bin/codesign",
          ["--verify", "--strict", join("node_modules", file)],
          project,
        );
      ok("signatures are valid");
    }
    copyFileSync(join(root, "scripts", "lib", "npm_smoke.mjs"), join(project, "smoke.mjs"));
    const output = await run(process.execPath, ["smoke.mjs"], project, true);
    for (const line of output.split("\n")) ok(line);
  } finally {
    rmSync(project, { recursive: true, force: true });
  }
}
server.close();
