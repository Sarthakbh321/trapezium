/**
 * Conventional Commits: `type(scope): subject`. Enforced by the commit-msg hook.
 * Scopes are workspace package names (e.g. docs, docs-dev, docs-kit) plus repo-wide ones.
 *
 * @type {import("@commitlint/types").UserConfig}
 */
export default {
  extends: ["@commitlint/config-conventional", "@commitlint/config-pnpm-scopes"],
  rules: {
    "scope-enum": async (ctx) => {
      const { default: pnpmScopes } = await import("@commitlint/config-pnpm-scopes");
      const [level, when, scopes] = await pnpmScopes.rules["scope-enum"](ctx);
      return [
        level,
        when,
        [
          ...scopes,
          "repo",
          "deps",
          "ci",
          "release",
          "core",
          "engine",
          "worker",
          "vfs",
          "pkg",
          "bindings",
          "tools",
          "mcp",
        ],
      ];
    },
    "subject-case": [2, "never", ["sentence-case", "start-case", "pascal-case", "upper-case"]],
    "body-max-line-length": [1, "always", 100],
  },
};
