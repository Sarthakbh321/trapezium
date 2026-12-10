// Runs the shared conformance cases (tests/conformance) through the Node binding.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { describe, expect, it } from "vitest";
import type { SandboxOptions } from "../src/index.ts";
import { ConfigError, resolveConfig } from "../src/index.ts";

const root = join(import.meta.dirname, "../../..");
const dir = join(root, "tests/conformance/cases/config");

interface Case {
  description: string;
  input: unknown;
  expect: { ok: unknown } | { error: { code: string; path: string } };
}

const cases = readdirSync(dir)
  .filter((f) => f.endsWith(".json"))
  .sort()
  .map(
    (f) =>
      [f.replace(/\.json$/, ""), JSON.parse(readFileSync(join(dir, f), "utf8")) as Case] as const,
  );

/** Objects: every expected key must match. Arrays and scalars: deeply equal. */
function contains(actual: unknown, expected: unknown): boolean {
  if (isObject(actual) && isObject(expected)) {
    return Object.entries(expected).every(([k, v]) => k in actual && contains(actual[k], v));
  }
  return isDeepStrictEqual(actual, expected);
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

describe("conformance", () => {
  it.each(cases)("%s", (_name, c) => {
    const run = () => resolveConfig(c.input as SandboxOptions);
    if ("ok" in c.expect) {
      expect(contains(run(), c.expect.ok)).toBe(true);
    } else {
      let error: unknown;
      try {
        run();
      } catch (e) {
        error = e;
      }
      expect(error).toBeInstanceOf(ConfigError);
      expect(error).toMatchObject(c.expect.error);
    }
  });

  it("empty options match schema/defaults.json", () => {
    const defaults: unknown = JSON.parse(readFileSync(join(root, "schema/defaults.json"), "utf8"));
    expect(resolveConfig()).toEqual(defaults);
  });
});
