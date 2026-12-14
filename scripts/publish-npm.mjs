#!/usr/bin/env node
// Publish the npm packages in a directory, the platform packages before the one that depends on them.
//
//   node scripts/publish-npm.mjs <dir> --dry-run
//   node scripts/publish-npm.mjs <dir>              in the release workflow, after an approval
//
// A version that npm already has is skipped if it's the same file, so a failed release can be run
// again. npm signs in through the workflow's identity (trusted publishing), so there is no token.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { parseArgs } from "node:util";
import { PLATFORMS, platformPackage } from "../bindings/node/src/platform.ts";
import { MAIN, readTarball } from "./lib/npm.mjs";
import { distTag } from "./lib/release.mjs";
import { die, heading, ok } from "./lib/ui.mjs";

const REGISTRY = "https://registry.npmjs.org";
const { values, positionals } = parseArgs({
  options: { "dry-run": { type: "boolean", default: false } },
  allowPositionals: true,
});
const [dir] = positionals;
if (!dir) die("usage: scripts/publish-npm.mjs <dir> [--dry-run]");

const packages = new Map();
for (const name of readdirSync(dir).filter((f) => f.endsWith(".tgz"))) {
  const file = resolve(dir, name);
  const manifest = JSON.parse(
    readTarball(file)
      .find((f) => f.path === "package.json")
      .data.toString(),
  );
  const integrity = `sha512-${createHash("sha512").update(readFileSync(file)).digest("base64")}`;
  packages.set(manifest.name, { file, integrity, version: manifest.version });
}
const order = [...PLATFORMS.map(platformPackage), MAIN];
const missing = order.filter((name) => !packages.has(name));
if (missing.length > 0) die(`${missing.join(", ")} isn't in ${dir}`);
if (packages.size !== order.length) die(`unexpected packages in ${dir}`);
const { version } = packages.get(MAIN);
if ([...packages.values()].some((p) => p.version !== version)) die("the versions differ");

/** The versions npm has, with their hashes. Empty for a package it doesn't know. */
async function published(name) {
  const response = await fetch(`${REGISTRY}/${name.replace("/", "%2f")}`, { cache: "no-store" });
  if (response.status === 404) return {};
  if (!response.ok) die(`npm answered ${response.status} for ${name}`);
  return (await response.json()).versions ?? {};
}

const dryRun = values["dry-run"];
const tag = distTag(version, Object.keys(await published(MAIN)));
heading(`npm ${version}, tag ${tag}${dryRun ? " (dry run, nothing is published)" : ""}`);
for (const name of order) {
  const { file, integrity } = packages.get(name);
  const existing = (await published(name))[version];
  if (existing) {
    if (existing.dist.integrity !== integrity)
      die(`npm already has a different ${name} ${version}. Release a new version`);
    ok(`${name} is already published`);
    continue;
  }
  const args = ["publish", file, "--access", "public", "--tag", tag, "--registry", REGISTRY];
  if (dryRun) args.push("--dry-run");
  const done = spawnSync("npm", args, { stdio: "inherit" });
  if (done.status !== 0) die(`npm publish failed for ${name}`);
  ok(`${name} ${dryRun ? "would be published" : "is published"}`);
}
