// The agent tools through `Tools`, and `trapezium mcp` through the official MCP TypeScript SDK. The
// shared tool cases run in conformance.test.ts; these cover what they can't: host folders, images,
// resources and the command line.

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { describe, expect, it } from "vitest";
import { ConfigError, Sandbox, SandboxError, Tools, version } from "../src/index.ts";

const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const cli = join(import.meta.dirname, "../src/cli.ts");

function temp(): string {
  return mkdtempSync(join(tmpdir(), "trz-tools-"));
}

describe("Tools", () => {
  it("lists the tools the host access allows", async () => {
    await using sb = await Sandbox.create();
    const names = (await new Tools(sb).specs()).map((s) => s.name);
    expect(names).toEqual(["shell", "run_code", "read_file", "write_file"]);
    const dir = temp();
    const both = await new Tools(sb, { allowRead: [dir], output: dir }).specs();
    expect(both.map((s) => s.name).slice(-2)).toEqual(["import_file", "save_file"]);
    expect(both[0]?.input_schema.required).toEqual(["command"]);
    expect(both[2]?.annotations.read_only).toBe(true);
    await expect(new Tools(sb, { allowRead: [join(dir, "missing")] }).specs()).rejects.toThrow(
      ConfigError,
    );
  });

  it("returns images, links and errors", async () => {
    await using sb = await Sandbox.create();
    const tools = new Tools(sb);
    const wrote = await tools.call("write_file", {
      path: "a.png",
      content: PNG,
      encoding: "base64",
    });
    expect(wrote.content[1]).toEqual({
      type: "link",
      path: "/workspace/a.png",
      mime_type: "image/png",
      size: 70,
    });
    const read = await tools.call("read_file", { path: "a.png" });
    expect(read.content[1]).toEqual({ type: "image", mime_type: "image/png", data: PNG });
    const missing = await tools.call("read_file", { path: "nope" });
    expect(missing.isError).toBe(true);
    expect(missing.structured).toBeNull();
    await expect(tools.call("nope")).rejects.toThrow(SandboxError);
  });

  it("copies files only between the allowed folders and the sandbox", async () => {
    const dir = temp();
    mkdirSync(join(dir, "in"));
    mkdirSync(join(dir, "out"));
    writeFileSync(join(dir, "in", "data.csv"), "a,b\n1,2\n");
    writeFileSync(join(dir, "secret.txt"), "s");
    await using sb = await Sandbox.create();
    const tools = new Tools(sb, { allowRead: [join(dir, "in")], output: join(dir, "out") });
    expect((await tools.call("import_file", { from: "data.csv" })).isError).toBe(false);
    expect(await sb.fs.readText("data.csv")).toBe("a,b\n1,2\n");
    expect((await tools.call("import_file", { from: join(dir, "secret.txt") })).isError).toBe(true);
    const saved = await tools.call("save_file", { path: "data.csv", name: "copy.csv" });
    expect(saved.isError).toBe(false);
    expect(readFileSync(join(dir, "out", "copy.csv"), "utf8")).toBe("a,b\n1,2\n");
    expect((await tools.call("save_file", { path: "data.csv", name: "../x" })).isError).toBe(true);
  });
});

describe("trapezium command", () => {
  function run(...args: string[]) {
    return spawnSync(process.execPath, [cli, ...args], { encoding: "utf8", timeout: 60_000 });
  }

  it("prints help and the version, and refuses bad options", () => {
    expect(run("--version").stdout).toBe(`trapezium ${version}\n`);
    expect(run("--help").stdout).toContain("Usage: trapezium mcp");
    const bad = run("mcp", "--nope");
    expect(bad.status).toBe(2);
    expect(bad.stderr).toContain("unknown option");
    expect(bad.stdout).toBe("");
  });

  it("serves MCP to the official SDK: images, links, resources and host folders", async () => {
    const dir = temp();
    writeFileSync(join(dir, "in.txt"), "from the host");
    mkdirSync(join(dir, "out"));
    const client = new Client({ name: "test", version: "1" });
    await client.connect(
      new StdioClientTransport({
        command: process.execPath,
        args: [cli, "mcp", "--allow-read", dir, "--output", join(dir, "out")],
      }),
    );
    try {
      expect(client.getServerVersion()?.name).toBe("trapezium");
      const { tools } = await client.listTools();
      expect(tools.map((t) => t.name).slice(-2)).toEqual(["import_file", "save_file"]);

      const wrote = await client.callTool({
        name: "write_file",
        arguments: { path: "dot.png", content: PNG, encoding: "base64" },
      });
      expect((wrote.content as { type: string; uri?: string }[])[1]).toMatchObject({
        type: "resource_link",
        uri: "trapezium:///workspace/dot.png",
      });
      const read = await client.callTool({ name: "read_file", arguments: { path: "dot.png" } });
      expect((read.content as unknown[])[1]).toEqual({
        type: "image",
        data: PNG,
        mimeType: "image/png",
      });

      const imported = await client.callTool({
        name: "import_file",
        arguments: { from: "in.txt" },
      });
      expect(imported.isError).toBe(false);
      const resource = await client.readResource({ uri: "trapezium:///workspace/in.txt" });
      expect(resource.contents[0]).toMatchObject({ text: "from the host" });

      const saved = await client.callTool({ name: "save_file", arguments: { path: "dot.png" } });
      expect(saved.isError).toBe(false);
      expect(statSync(join(dir, "out", "dot.png")).size).toBe(70);
    } finally {
      await client.close();
    }
  });
});
