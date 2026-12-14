#!/usr/bin/env node
// Prepare and check releases.
//
//   pnpm release:prepare 0.1.0-alpha.1   set the version everywhere and draft its changelog section
//   node scripts/release.mjs check       what the release workflow checks first
//
// `check` reads GitHub's environment. For a tag, everything must be in order. Otherwise it's a dry run,
// and what only matters for publishing is a warning. It writes the release notes to
// target/release-notes.md and `version` to the job's outputs.

import { execFileSync } from "node:child_process";
import { appendFileSync, globSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  assertVersion,
  changelogSection,
  DRAFT,
  draftSection,
  insertSection,
  isPrerelease,
  pythonVersion,
} from "./lib/release.mjs";
import { die, heading, note, ok, warn } from "./lib/ui.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const at = (path) => join(root, path);
const read = (path) => readFileSync(at(path), "utf8");
const git = (...args) => execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();

const WORKSPACE_VERSION = /(\[workspace\.package\]\nversion = ")([^"]+)"/;
const PATH_DEPENDENCY = /(\{ version = ")([^"]+)(", path = )/g;
const manifests = () =>
  globSync(["crates/*/Cargo.toml", "bindings/*/Cargo.toml", "xtask/Cargo.toml"], { cwd: root });

/** The version in each place that has one. */
function versions() {
  const found = new Map([
    ["Cargo.toml", WORKSPACE_VERSION.exec(read("Cargo.toml"))?.[2]],
    ["bindings/node/package.json", JSON.parse(read("bindings/node/package.json")).version],
  ]);
  for (const file of manifests())
    for (const [, , version] of read(file).matchAll(PATH_DEPENDENCY)) found.set(file, version);
  return found;
}

function prepare(version) {
  if (!version) die("which version? `pnpm release:prepare 0.1.0-alpha.1`");
  assertVersion(version);
  if (git("tag", "--list", `v${version}`)) die(`v${version} is already released`);
  if (changelogSection(read("CHANGELOG.md"), version) !== undefined)
    die(`CHANGELOG.md already has a section for ${version}`);
  heading(`Release ${version}`);

  const replace = (file, pattern, replacement) =>
    writeFileSync(at(file), read(file).replace(pattern, replacement));
  replace("Cargo.toml", WORKSPACE_VERSION, `$1${version}"`);
  for (const file of manifests()) replace(file, PATH_DEPENDENCY, `$1${version}$3`);
  replace("bindings/node/package.json", /("version": ")[^"]+"/, `$1${version}"`);
  // Only our own crates' entries change in the lock files.
  for (const manifest of ["Cargo.toml", "fuzz/Cargo.toml"])
    execFileSync("cargo", ["update", "--workspace", "--offline", "--manifest-path", manifest], {
      cwd: root,
      stdio: ["ignore", "ignore", "inherit"],
    });
  ok("version set in the crates, the Node package and the lock files");

  const [last] = git("tag", "--list", "v*", "--merged", "HEAD", "--sort=-creatordate").split("\n");
  const subjects = git("log", "--format=%s", last ? `${last}..HEAD` : "HEAD").split("\n");
  const date = new Date().toISOString().slice(0, 10);
  const section = draftSection(version, date, subjects);
  writeFileSync(at("CHANGELOG.md"), insertSection(read("CHANGELOG.md"), section));
  ok(`drafted the changelog from ${subjects.length} commits${last ? ` since ${last}` : ""}`);
  note("Next: rewrite the draft in CHANGELOG.md for users, and open a pull request.");
}

function check() {
  const { GITHUB_REF_TYPE, GITHUB_REF_NAME, GITHUB_OUTPUT, GITHUB_REPOSITORY } = process.env;
  const releasing = GITHUB_REF_TYPE === "tag";
  const problem = releasing ? die : warn;
  heading(releasing ? `Release ${GITHUB_REF_NAME}` : "Release (dry run, nothing is published)");

  const found = versions();
  const version = found.get("Cargo.toml");
  for (const [file, other] of found)
    if (other !== version) die(`${file} has version ${other}, Cargo.toml has ${version}`);
  assertVersion(version);
  ok(`version ${version} everywhere`);

  if (releasing) {
    if (GITHUB_REF_NAME !== `v${version}`)
      die(`the tag is ${GITHUB_REF_NAME}, but the version is ${version}`);
    try {
      git("merge-base", "--is-ancestor", "HEAD", "origin/main");
    } catch {
      die("the tagged commit isn't on main");
    }
    ok("the tag matches, and its commit is on main");
  }

  const notes = changelogSection(read("CHANGELOG.md"), version);
  if (!notes) problem(`CHANGELOG.md has no section for ${version}`);
  else if (notes.includes(DRAFT)) problem(`the changelog for ${version} is still a draft`);
  else ok("the changelog has this version");
  mkdirSync(at("target"), { recursive: true });
  writeFileSync(at("target/release-notes.md"), `${notes || "No changelog yet."}\n`);

  // GitHub creates a missing environment on first use, without any protection: the publish jobs would
  // then run with nobody approving them.
  if (GITHUB_REPOSITORY) {
    try {
      const path = `repos/${GITHUB_REPOSITORY}/environments/release`;
      const output = execFileSync("gh", ["api", path], {
        encoding: "utf8",
        stdio: "pipe",
        // CI forces colours on, and gh then colours its JSON too.
        env: { ...process.env, CLICOLOR_FORCE: "0" },
      });
      const rules = JSON.parse(output).protection_rules.map((rule) => rule.type);
      if (rules.includes("required_reviewers")) ok("publishing needs an approval");
      else problem("the `release` environment has no required reviewers");
    } catch (e) {
      problem(`can't read the \`release\` environment: ${(e.stderr || e.message).trim()}`);
    }
  }
  const outputs = {
    version,
    python_version: pythonVersion(version),
    prerelease: isPrerelease(version),
  };
  if (GITHUB_OUTPUT)
    for (const [name, value] of Object.entries(outputs))
      appendFileSync(GITHUB_OUTPUT, `${name}=${value}\n`);
}

const [command, argument] = process.argv.slice(2);
try {
  if (command === "prepare") prepare(argument);
  else if (command === "check") check();
  else die("usage: scripts/release.mjs prepare <version> | check");
} catch (e) {
  die(e.message);
}
