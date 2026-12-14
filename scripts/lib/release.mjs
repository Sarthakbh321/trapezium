// The rules of a release: versions, tags and the changelog (scripts/release.mjs, scripts/publish-npm.mjs).

const VERSION = /^\d+\.\d+\.\d+(?:-(alpha|beta|rc)\.\d+)?$/;

/** Throws unless `version` is one we release: `1.2.3`, or `1.2.3-alpha.1` (also beta and rc). */
export function assertVersion(version) {
  if (!VERSION.test(version))
    throw new Error(`"${version}" isn't a release version such as 1.2.3 or 1.2.3-alpha.1`);
}

export const isPrerelease = (version) => version.includes("-");

/** The same version as PyPI writes it: `0.1.0-alpha.1` is `0.1.0a1`. */
export const pythonVersion = (version) =>
  version.replace(
    /-(alpha|beta|rc)\.(\d+)$/,
    (_, kind, n) => `${kind === "rc" ? kind : kind[0]}${n}`,
  );

/**
 * The npm dist-tag to publish under. `npm install` gives people `latest`, so a pre-release gets a tag of
 * its own once there is a stable version. Before that it has to be `latest`: nothing else would move it
 * on from the first version ever published.
 */
export function distTag(version, published) {
  if (!isPrerelease(version) || published.every(isPrerelease)) return "latest";
  return VERSION.exec(version)[1];
}

/** The text under `## [version]` in a changelog, or undefined. */
export function changelogSection(changelog, version) {
  const lines = changelog.split("\n");
  const start = lines.findIndex((line) => line.startsWith(`## [${version}]`));
  if (start < 0) return undefined;
  const length = lines.slice(start + 1).findIndex((line) => line.startsWith("## "));
  const end = length < 0 ? lines.length : start + 1 + length;
  return lines
    .slice(start + 1, end)
    .join("\n")
    .trim();
}

/** A first draft of a changelog section from commit subjects: what users can notice, by kind. */
export function draftSection(version, date, subjects) {
  const groups = { Added: [], Changed: [], Fixed: [] };
  for (const subject of subjects) {
    const [, type, breaking, text] = /^(\w+)(?:\([^)]*\))?(!)?: (.+)$/.exec(subject) ?? [];
    const group = breaking || type === "perf" ? "Changed" : { feat: "Added", fix: "Fixed" }[type];
    if (group) groups[group].push(`- ${text[0].toUpperCase()}${text.slice(1)}`);
  }
  const parts = Object.entries(groups)
    .filter(([, items]) => items.length > 0)
    .map(([name, items]) => `### ${name}\n\n${items.join("\n")}`);
  return [`## [${version}] - ${date}`, DRAFT, ...parts].join("\n\n");
}

/** Marks a section nobody has edited yet. A release refuses it. */
export const DRAFT = "<!-- draft: rewrite this for users, then delete this line -->";

/** `changelog` with `section` as its newest version. */
export function insertSection(changelog, section) {
  const at = changelog.search(/^## /m);
  if (at < 0) return `${changelog.trimEnd()}\n\n${section}\n`;
  return `${changelog.slice(0, at)}${section}\n\n${changelog.slice(at)}`;
}
