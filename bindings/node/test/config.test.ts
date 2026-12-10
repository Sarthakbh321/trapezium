import { describe, expect, it } from "vitest";
import { ConfigError, resolveConfig, version } from "../src/index.ts";

describe("resolveConfig", () => {
  it("returns secure defaults with no options", () => {
    const config = resolveConfig();
    expect(config.network.mode).toBe("off");
    expect(config.isolation.minimum).toBe("locked");
  });

  it("throws a typed ConfigError pointing at the key", () => {
    // @ts-expect-error: unknown keys are rejected by the types too.
    const call = () => resolveConfig({ limits: { timeout: 5 } });
    expect(call).toThrow(ConfigError);
    try {
      call();
    } catch (e) {
      expect(e).toMatchObject({ code: "unknown_key", path: "limits.timeout" });
      expect((e as Error).message).toMatch(/^limits\.timeout: unknown field/);
    }
  });
});

describe("version", () => {
  it("is a semver string", () => {
    expect(version).toMatch(/^\d+\.\d+\.\d+/);
  });
});
