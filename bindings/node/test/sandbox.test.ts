import { existsSync } from "node:fs";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { ConfigError, Sandbox, SandboxError, type SandboxOptions } from "../src/index.ts";
import { packageDir } from "../src/native.ts";

// OS lockdown is required where it exists (Linux); elsewhere the tests accept a plain process.
const host: SandboxOptions =
  process.platform === "linux"
    ? { deterministic: true }
    : { deterministic: true, isolation: { minimum: "process" } };
const havePython = existsSync(join(packageDir, "runtime", "pyodide", "pyodide.asm.wasm"));

describe("Sandbox", () => {
  let sb: Sandbox;
  beforeAll(async () => {
    sb = await Sandbox.create(host);
  });
  afterAll(async () => {
    await sb.close();
  });

  it("moves files in and out", async () => {
    await sb.fs.write("data/in.txt", "hello");
    await sb.fs.write("/workspace/data/raw.bin", new Uint8Array([0, 255]));
    expect(await sb.fs.readText("/workspace/data/in.txt")).toBe("hello");
    expect([...(await sb.fs.read("data/raw.bin"))]).toEqual([0, 255]);
    expect(await sb.fs.list("data")).toEqual([
      { name: "in.txt", kind: "file", size: 5 },
      { name: "raw.bin", kind: "file", size: 2 },
    ]);
    expect(await sb.fs.stat("data/in.txt")).toEqual({
      kind: "file",
      size: 5,
      modifiedMs: 946_684_800_000,
    });
    await sb.fs.mkdir("out/deep");
    await sb.fs.rename("data/in.txt", "out/deep/in.txt");
    expect(await sb.fs.exists("data/in.txt")).toBe(false);
    await sb.fs.remove("out", { recursive: true });
    expect((await sb.fs.list()).map((e) => e.name)).toEqual(["data"]);
  });

  it("throws typed errors with a code and path", async () => {
    const err = await sb.fs.read("missing.txt").catch((e: unknown) => e);
    expect(err).toBeInstanceOf(SandboxError);
    expect(err).toMatchObject({ code: "not_found", path: "/workspace/missing.txt" });
  });

  it("runs JavaScript and TypeScript as modules that share the files", async () => {
    await sb.fs.write("lib.mjs", "export const n = 41;");
    const js = await sb.runJs(
      'import { n } from "./lib.mjs";\nimport { writeFileSync } from "node:fs";\nwriteFileSync("n.txt", String(n + 1));\nconsole.log("ok");',
    );
    expect(js).toMatchObject({ stdout: "ok\n", exitCode: 0 });
    expect(await sb.fs.readText("n.txt")).toBe("42");
    const ts = await sb.runTs("const xs: number[] = [1, 2, 3];\nconsole.log(xs.length);");
    expect(ts).toMatchObject({ stdout: "3\n", stderr: "", exitCode: 0 });
    expect(ts.durationMs).toBeGreaterThanOrEqual(0);
  });

  it("reports guest errors as an exit code", async () => {
    const r = await sb.runJs("throw new Error('boom')");
    expect(r.exitCode).toBe(1);
    expect(r.stderr).toContain("boom");
  });

  it("runs shell scripts over the same files, keeping the session", async () => {
    await sb.fs.write("logs/app.log", "x ERROR a\nx INFO b\nx ERROR c\n");
    const r = await sb.shell(
      "mkdir -p out && grep -c ERROR logs/app.log > out/n.txt && cd out && export N=1",
    );
    expect(r).toMatchObject({ stdout: "", stderr: "", exitCode: 0 });
    expect(await sb.fs.readText("out/n.txt")).toBe("2\n");
    expect(await sb.shell("pwd; echo $N; cat n.txt; false")).toMatchObject({
      stdout: "/workspace/out\n1\n2\n",
      exitCode: 1,
    });
    await sb.shell("cd /workspace");
  });

  it.runIf(havePython)("runs Python with state between runs", async () => {
    await sb.fs.write("nums.txt", "1\n2\n3\n");
    expect((await sb.runPython("total = sum(int(x) for x in open('nums.txt'))")).exitCode).toBe(0);
    const r = await sb.runPython("print(total)\nopen('total.txt', 'w').write(str(total))");
    expect(r).toMatchObject({ stdout: "6\n", exitCode: 0 });
    expect(await sb.fs.readText("total.txt")).toBe("6");
    const bad = await sb.runPython("import sys\nsys.exit(4)");
    expect(bad.exitCode).toBe(4);
  });

  it("reports what it is running under", async () => {
    const { config, lockdown } = await sb.info();
    expect(config.deterministic).toBe(true);
    expect(typeof lockdown.platform).toBe("string");
  });
});

describe("Sandbox.create", () => {
  it("rejects bad options with a ConfigError", async () => {
    // @ts-expect-error: unknown keys are rejected by the types too.
    const err = await Sandbox.create({ ...host, limits: { timeout: 1 } }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ConfigError);
    expect(err).toMatchObject({ code: "unknown_key", path: "limits.timeout" });
  });

  it("refuses options it can't honour yet", async () => {
    const err = await Sandbox.create({
      ...host,
      runtimes: { python: { preload: ["numpy"] } },
    }).catch((e: unknown) => e);
    expect(err).toMatchObject({
      name: "SandboxError",
      code: "unsupported_option",
      path: "runtimes.python.preload",
    });
  });

  it("refuses requests off the allowlist", async () => {
    // Refused by the host's policy before anything is sent, so this needs no network.
    await using sb = await Sandbox.create({
      ...host,
      network: { mode: "allowlist", allow: ["api.example.com:443"] },
    });
    const r = await sb.runJs(
      "try { await fetch('https://evil.example.net/') } catch (e) { console.log(e.message, e.cause.message) }",
    );
    expect(r.stdout).toMatch(/^fetch failed evil\.example\.net:443 isn't in network\.allow/);
    expect(r.stdout).toContain("(network_denied)");
  });

  it("answers the guest with a network handler in place of the network", async () => {
    const seen: string[] = [];
    await using sb = await Sandbox.create({
      ...host,
      network: { mode: "allowlist", allow: ["api.example.com:443"] },
      networkHandler: async (request) => {
        seen.push(request.url);
        if (request.url === "https://api.example.com/v1/orders?status=open") {
          return { headers: [["content-type", "application/json"]], body: '{"n": 2}' };
        }
        if (request.url === "https://api.example.com/echo") {
          return { status: 201, statusText: "Created", body: request.body };
        }
        throw new Error(`no recorded response for ${request.url}`);
      },
    });
    const r = await sb.runJs(`
      const r = await fetch("https://api.example.com/v1/orders?status=open");
      console.log(r.status, r.headers.get("content-type"), (await r.json()).n);
      const p = await fetch("https://api.example.com/echo", { method: "POST", body: "hi" });
      console.log(p.status, p.statusText, await p.text());
      for (const u of ["https://api.example.com/none", "https://evil.example.net/"]) {
        try { await fetch(u) } catch (e) { console.log(e.cause.message) }
      }`);
    expect(r.stdout.split("\n").filter(Boolean)).toEqual([
      "200 application/json 2",
      "201 Created hi",
      "the network handler threw Error: no recorded response for https://api.example.com/none",
      "evil.example.net:443 isn't in network.allow (network_denied)",
    ]);
    expect((await sb.shell("curl -s 'https://api.example.com/v1/orders?status=open'")).stdout).toBe(
      '{"n": 2}',
    );
    expect(seen.some((u) => u.includes("evil"))).toBe(false);
  });

  it("refuses installs when they are off, and calls after close", async () => {
    await using sb = await Sandbox.create({ ...host, packages: { install: false } });
    await expect(sb.install({ npm: ["zod"] })).rejects.toMatchObject({ code: "install_disabled" });
    await sb.close();
    await expect(sb.fs.exists("x")).rejects.toMatchObject({ code: "closed" });
  });

  it("stops a run past the memory limit with a memory_limit error", async () => {
    await using small = await Sandbox.create({ ...host, limits: { memory_mb: 256 } });
    await small.fs.write("kept.txt", "still here");
    const err = await small
      .runJs("const keep = []; for (;;) keep.push(new Array(100000).fill({ x: 1 }));")
      .catch((e: unknown) => e);
    expect(err).toBeInstanceOf(SandboxError);
    expect(err).toMatchObject({ code: "memory_limit" });
    const out = await small.runJs(
      'import { readFileSync } from "node:fs"; console.log(readFileSync("kept.txt", "utf8"));',
    );
    expect(out.stdout).toBe("still here\n");
  });
});
