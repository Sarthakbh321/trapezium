import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["test/**/*.test.ts"],
    reporters: process.env.CI ? ["dot", "github-actions"] : ["default"],
    // Deterministic order is the default; shuffled runs happen in the nightly flake hunt.
    sequence: { shuffle: false },
    // Most tests start a real sandbox, and starting Python takes seconds on a busy CI runner with
    // coverage on. Runs have their own limits (`limits.timeout_s`); this only catches a hang.
    testTimeout: 60_000,
    hookTimeout: 60_000,
    // Only collected with `--coverage` (`pnpm coverage:js`).
    coverage: {
      provider: "v8",
      include: ["src/**/*.ts"],
      reporter: ["text-summary", ["lcov", { file: "node.lcov" }]],
      reportsDirectory: "../../target/coverage/node",
      thresholds: { lines: 90, branches: 90, functions: 90, statements: 90 },
    },
  },
});
