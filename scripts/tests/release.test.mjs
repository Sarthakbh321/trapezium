import assert from "node:assert/strict";
import { test } from "node:test";
import {
  assertVersion,
  changelogSection,
  DRAFT,
  distTag,
  draftSection,
  insertSection,
  pythonVersion,
} from "../lib/release.mjs";

test("release versions", () => {
  for (const good of ["0.1.0", "1.20.3", "0.1.0-alpha.1", "1.0.0-rc.12"]) assertVersion(good);
  for (const bad of ["v0.1.0", "0.1", "0.1.0-alpha", "0.1.0-dev.1", "0.1.0\n", "1.0.0+build"])
    assert.throws(() => assertVersion(bad), /isn't a release version/);
  assert.equal(pythonVersion("0.1.0-alpha.1"), "0.1.0a1");
  assert.equal(pythonVersion("1.0.0-beta.2"), "1.0.0b2");
  assert.equal(pythonVersion("1.0.0-rc.3"), "1.0.0rc3");
  assert.equal(pythonVersion("1.0.0"), "1.0.0");
});

test("pre-releases are `latest` only until there is a stable version", () => {
  assert.equal(distTag("0.1.0-alpha.1", []), "latest");
  assert.equal(distTag("0.1.0-alpha.2", ["0.1.0-alpha.1"]), "latest");
  assert.equal(distTag("0.1.0", ["0.1.0-alpha.1"]), "latest");
  assert.equal(distTag("0.2.0-beta.1", ["0.1.0-alpha.1", "0.1.0"]), "beta");
  assert.equal(distTag("0.2.0", ["0.1.0"]), "latest");
});

const CHANGELOG =
  "# Changelog\n\nIntro.\n\n## [0.2.0] - 2027-01-02\n\n### Fixed\n\n- A\n\n## [0.1.0] - 2027-01-01\n\nFirst.\n";

test("changelog sections", () => {
  assert.equal(changelogSection(CHANGELOG, "0.2.0"), "### Fixed\n\n- A");
  assert.equal(changelogSection(CHANGELOG, "0.1.0"), "First.");
  assert.equal(changelogSection(CHANGELOG, "0.1.0-alpha.1"), undefined);
  const added = insertSection(CHANGELOG, "## [0.3.0] - x\n\nNew.");
  assert.ok(added.startsWith("# Changelog\n\nIntro.\n\n## [0.3.0] - x\n\nNew.\n\n## [0.2.0]"));
  assert.equal(insertSection("# C\n", "## [1.0.0]"), "# C\n\n## [1.0.0]\n");
});

test("the draft keeps what users can notice", () => {
  const section = draftSection("0.1.0", "2027-01-01", [
    "feat(core): add snapshots (#9)",
    "fix: close quietly",
    "feat(api)!: rename run",
    "ci(repo): faster",
    "Merge branch x",
  ]);
  assert.equal(
    section,
    `## [0.1.0] - 2027-01-01\n\n${DRAFT}\n\n### Added\n\n- Add snapshots (#9)\n\n### Changed\n\n- Rename run\n\n### Fixed\n\n- Close quietly`,
  );
});
