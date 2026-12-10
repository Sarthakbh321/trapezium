import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["test/**/*.test.ts"],
    reporters: process.env.CI ? ["dot", "github-actions"] : ["default"],
    // Deterministic order is the default; shuffled runs happen in the nightly flake hunt.
    sequence: { shuffle: false },
  },
});
