import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { locate } from "../src/platform.ts";

describe("locate", () => {
  let root: string;
  beforeEach(() => {
    root = mkdtempSync(join(tmpdir(), "trapezium-platform-"));
  });
  afterEach(() => rmSync(root, { recursive: true, force: true }));

  const missing = (id: string): string => {
    throw new Error(`Cannot find module '${id}'`);
  };

  it("uses the platform package", () => {
    const resolve = (id: string) => join("/app/node_modules", id);
    const dir = "/app/node_modules/@trapezium-sandbox/linux-x64-gnu";
    expect(locate({ platform: "linux", arch: "x64", root, resolve })).toEqual({
      addon: `${dir}/trapezium.linux-x64-gnu.node`,
      packageDir: dir,
    });
  });

  it("prefers the checkout's own build", () => {
    const addon = join(root, "native", "trapezium.darwin-arm64.node");
    mkdirSync(join(root, "native"));
    writeFileSync(addon, "");
    const found = locate({ platform: "darwin", arch: "arm64", root, resolve: missing });
    expect(found).toEqual({ addon, packageDir: root });
  });

  it.each([
    ["win32", "x64"],
    ["darwin", "x64"],
    ["linux", "ia32"],
  ])("says that %s on %s isn't supported", (platform, arch) => {
    expect(() => locate({ platform, arch, root, resolve: missing })).toThrow(
      `doesn't support ${platform} on ${arch}`,
    );
  });

  it("says what to do when the platform package is missing", () => {
    const find = (platform: string) => () =>
      locate({ platform, arch: "arm64", root, resolve: missing });
    expect(find("darwin")).toThrow(/@trapezium-sandbox\/darwin-arm64 isn't installed.*lockfile/);
    expect(find("darwin")).not.toThrow(/Alpine/);
    expect(find("linux")).toThrow(/linux-arm64-gnu isn't installed.*Alpine/);
  });
});
