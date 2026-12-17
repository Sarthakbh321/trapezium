// Runs the shared conformance cases (tests/conformance) through the Node binding.
import { existsSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { describe, expect, it } from "vitest";
import type { SandboxOptions } from "../src/index.ts";
import { ConfigError, resolveConfig, Sandbox, SandboxError, Tools } from "../src/index.ts";
import { packageDir } from "../src/native.ts";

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

/**
 * Objects: every expected key must match. `{"$contains": s}`: a string containing `s`. Arrays:
 * element-wise. Scalars: deeply equal.
 */
function contains(actual: unknown, expected: unknown): boolean {
  if (typeof actual === "string" && isObject(expected) && "$contains" in expected) {
    return actual.includes(String(expected.$contains));
  }
  if (Array.isArray(actual) && Array.isArray(expected)) {
    return actual.length === expected.length && actual.every((a, i) => contains(a, expected[i]));
  }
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

// Run cases: a real sandbox through the public API, results compared in the envelope's shape.

const runDir = join(root, "tests/conformance/cases/run");
const havePython = existsSync(join(packageDir, "runtime", "pyodide", "pyodide.asm.wasm"));

interface Step {
  op: string;
  [arg: string]: unknown;
  expect?: { ok: unknown } | { error: { code: string; path?: string } };
}

interface RunCase {
  description: string;
  options?: SandboxOptions;
  needs?: string[];
  steps: Step[];
}

const runCases = readdirSync(runDir)
  .filter((f) => f.endsWith(".json"))
  .sort()
  .map(
    (f) =>
      [
        f.replace(/\.json$/, ""),
        JSON.parse(readFileSync(join(runDir, f), "utf8")) as RunCase,
      ] as const,
  );

function merge(into: Record<string, unknown>, from: Record<string, unknown>): void {
  for (const [k, v] of Object.entries(from)) {
    const slot = into[k];
    if (isObject(slot) && isObject(v)) merge(slot, v);
    else into[k] = v;
  }
}

function hostOptions(c: { options?: SandboxOptions | undefined }): SandboxOptions {
  const options: Record<string, unknown> = { deterministic: true };
  if (!["linux", "darwin"].includes(process.platform)) options.isolation = { minimum: "process" };
  if (c.options) merge(options, c.options as Record<string, unknown>);
  return options as SandboxOptions;
}

/** One step through the public API, its result in the envelope's (snake_case) shape. */
async function perform(sb: Sandbox, step: Step): Promise<unknown> {
  const s = step as Record<string, unknown> & Step;
  const path = String(s.path ?? "");
  switch (step.op) {
    case "run":
    case "shell": {
      const r =
        step.op === "run"
          ? await sb.run(s.language as "python" | "javascript" | "typescript", String(s.code))
          : await sb.shell(String(s.script));
      return { stdout: r.stdout, stderr: r.stderr, exit_code: r.exitCode };
    }
    case "fs.write":
      return sb.fs.write(path, String(s.text)).then(() => null);
    case "fs.read":
      return sb.fs.readText(path);
    case "fs.list":
      return sb.fs.list(path);
    case "fs.stat": {
      const info = await sb.fs.stat(path);
      return { kind: info.kind, size: info.size, modified_ms: info.modifiedMs };
    }
    case "fs.exists":
      return sb.fs.exists(path);
    case "fs.mkdir":
      return sb.fs.mkdir(path).then(() => null);
    case "fs.remove":
      return sb.fs.remove(path, { recursive: Boolean(s.recursive) }).then(() => null);
    case "fs.rename":
      return sb.fs.rename(String(s.from), String(s.to)).then(() => null);
    case "install":
      return sb.install({
        ...(s.npm ? { npm: s.npm as string[] } : {}),
        ...(s.pypi ? { pypi: s.pypi as string[] } : {}),
      });
    case "info":
      return sb.info();
    case "close":
      return sb.close().then(() => null);
    default:
      throw new Error(`unknown op ${step.op}`);
  }
}

describe("conformance run cases", () => {
  it.each(runCases)(
    "%s",
    async (_name, c) => {
      if (c.needs?.includes("python") && !havePython) return;
      await using sb = await Sandbox.create(hostOptions(c));
      for (const [i, step] of c.steps.entries()) {
        const where = `step ${i} (${step.op})`;
        let got: unknown;
        let error: unknown;
        try {
          got = await perform(sb, step);
        } catch (e) {
          error = e;
        }
        const expected = step.expect;
        if (expected && "error" in expected) {
          expect(error, where).toBeInstanceOf(SandboxError);
          const e = error as SandboxError;
          expect(e.code, where).toBe(expected.error.code);
          if (expected.error.path !== undefined) expect(e.path, where).toBe(expected.error.path);
          continue;
        }
        if (error) throw new Error(`${where}: ${String(error)}`);
        if (expected) {
          expect(contains(got, expected.ok), `${where}: got ${JSON.stringify(got)}`).toBe(true);
        } else if (step.op === "run" || step.op === "shell") {
          expect((got as { exit_code: number }).exit_code, `${where}: ${JSON.stringify(got)}`).toBe(
            0,
          );
        }
      }
    },
    120_000,
  );
});

// Tool cases: the agent tools through `Tools`, and through `trapezium mcp` with the official MCP
// SDK, results compared as {text, structured, is_error}.

const toolDir = join(root, "tests/conformance/cases/tools");

interface ToolStep {
  tool: string;
  args: Record<string, unknown>;
  expect?: { is_error?: boolean; text?: unknown; structured?: unknown };
}

interface ToolCase {
  description: string;
  options?: SandboxOptions;
  needs?: string[];
  steps: ToolStep[];
}

const toolCases = readdirSync(toolDir)
  .filter((f) => f.endsWith(".json"))
  .sort()
  .map(
    (f) =>
      [
        f.replace(/\.json$/, ""),
        JSON.parse(readFileSync(join(toolDir, f), "utf8")) as ToolCase,
      ] as const,
  );

interface ToolGot {
  text: string;
  structured: unknown;
  is_error: boolean;
}

function checkToolStep(step: ToolStep, got: ToolGot, where: string): void {
  const want = step.expect ?? {};
  expect(got.is_error, `${where}: ${JSON.stringify(got)}`).toBe(want.is_error ?? false);
  if (want.text !== undefined) {
    expect(contains(got.text, want.text), `${where}: text ${JSON.stringify(got.text)}`).toBe(true);
  }
  if (want.structured !== undefined) {
    expect(contains(got.structured, want.structured), `${where}: ${JSON.stringify(got)}`).toBe(
      true,
    );
  }
}

/** The `trapezium` command from source: Node runs the TypeScript directly. */
const cli = join(import.meta.dirname, "../src/cli.ts");

describe("conformance tool cases", () => {
  it.each(toolCases)("%s", async (_name, c) => {
    if (c.needs?.includes("python") && !havePython) return;
    await using sb = await Sandbox.create(hostOptions(c));
    const tools = new Tools(sb);
    for (const [i, step] of c.steps.entries()) {
      const r = await tools.call(step.tool, step.args);
      checkToolStep(
        step,
        { text: r.text, structured: r.structured, is_error: r.isError },
        `step ${i} (${step.tool})`,
      );
    }
  });

  it.each(toolCases)("%s through MCP", async (_name, c) => {
    if (c.needs?.includes("python") && !havePython) return;
    const config = join(mkdtempSync(join(tmpdir(), "trz-mcp-")), "config.json");
    writeFileSync(config, JSON.stringify(hostOptions(c)));
    const client = new Client({ name: "conformance", version: "1" });
    await client.connect(
      new StdioClientTransport({
        command: process.execPath,
        args: [cli, "mcp", "--config", config],
      }),
    );
    try {
      for (const [i, step] of c.steps.entries()) {
        const r = await client.callTool({ name: step.tool, arguments: step.args });
        const content = r.content as { type: string; text?: string }[];
        const text = content.flatMap((p) => (p.type === "text" ? [p.text ?? ""] : [])).join("\n");
        checkToolStep(
          step,
          { text, structured: r.structuredContent ?? null, is_error: r.isError === true },
          `step ${i} (${step.tool})`,
        );
      }
    } finally {
      await client.close();
    }
  });

  it("has cases", () => {
    expect(toolCases.length).toBeGreaterThan(0);
  });
});
