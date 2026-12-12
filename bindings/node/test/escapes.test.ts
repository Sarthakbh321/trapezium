// Escape cases for the Node binding (tests/escapes/CATALOG.md): guest-controlled data crossing
// into JavaScript on the host (B-06), and the host's network handler driven by the guest (B-07).
import { existsSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { Sandbox, type SandboxOptions } from "../src/index.ts";
import { packageDir } from "../src/native.ts";

const host: SandboxOptions = ["linux", "darwin"].includes(process.platform)
  ? { deterministic: true }
  : { deterministic: true, isolation: { minimum: "process" } };
const havePython = existsSync(join(packageDir, "runtime", "pyodide", "pyodide.asm.wasm"));

/** Well-formed UTF-16: no lone surrogates survive a round trip through UTF-8. */
const wellFormed = (s: string) => Buffer.from(s, "utf8").toString("utf8") === s;

/** Settles with the promise, or rejects once `ms` pass (a deadlock or a hang). */
function within<T>(ms: number, p: Promise<T>): Promise<T> {
  return Promise.race([
    p,
    new Promise<T>((_, reject) => setTimeout(() => reject(new Error(`no answer in ${ms} ms`)), ms)),
  ]);
}

// escape-case: B-06
describe("B-06: guest data crossing into Node", () => {
  it("names like __proto__ stay plain data", async () => {
    const before = Object.getOwnPropertyNames(Object.prototype).sort();
    await using sb = await Sandbox.create(host);
    const names = ["__proto__", "constructor", "prototype", "toString", "hasOwnProperty"];
    const r = await sb.runJs(`
      import fs from "node:fs";
      fs.mkdirSync("p");
      for (const n of ${JSON.stringify(names)}) fs.writeFileSync("p/" + n, "x");
      fs.writeFileSync("p.json", '{"__proto__": {"polluted": "yes"}, "constructor": {"prototype": {"polluted": "yes"}}}');
      console.log('{"__proto__": {"polluted": "yes"}}');`);
    expect(r.exitCode).toBe(0);
    const listed = (await sb.fs.list("p")).map((e) => e.name).sort();
    expect(listed).toEqual([...names].sort());
    for (const entry of await sb.fs.list("p")) {
      expect(Object.getPrototypeOf(entry)).toBe(Object.prototype);
    }
    await expect(sb.fs.stat("p/__proto__")).resolves.toMatchObject({ kind: "file", size: 1 });
    expect(await sb.fs.readText("p.json")).toContain("polluted");
    expect(r.stdout).toBe('{"__proto__": {"polluted": "yes"}}\n');
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
    expect(Object.getOwnPropertyNames(Object.prototype).sort()).toEqual(before);
  });

  it("lone surrogates in names and output arrive well-formed", async () => {
    await using sb = await Sandbox.create(host);
    const r = await sb.runJs(`
      import fs from "node:fs";
      fs.writeFileSync("bad\\uD800.txt", "x");
      console.log("out\\uD800");
      console.error("err\\uDC00");`);
    expect(wellFormed(r.stdout) && wellFormed(r.stderr)).toBe(true);
    for (const entry of await sb.fs.list()) expect(wellFormed(entry.name)).toBe(true);
  });

  it.skipIf(!havePython)("invalid UTF-8 from Python arrives well-formed", async () => {
    await using sb = await Sandbox.create(host);
    const r = await sb.runPython(
      [
        "import sys, os",
        "sys.stdout.buffer.write(b'raw \\xff\\xfe\\n')",
        "sys.stdout.flush()",
        "sys.stderr.buffer.write(b'\\xc3\\x28\\n')",
        "open(os.fsencode('/workspace/') + b'name\\xff', 'w').write('x')",
      ].join("\n"),
    );
    expect(wellFormed(r.stdout) && wellFormed(r.stderr)).toBe(true);
    for (const entry of await sb.fs.list()) expect(wellFormed(entry.name)).toBe(true);
  });

  it("large files and output cross without breaking the host", async () => {
    await using sb = await Sandbox.create(host);
    const r = await sb.runJs(`
      import fs from "node:fs";
      fs.writeFileSync("big.txt", "y".repeat(32 * 1024 * 1024));
      process.stdout.write("z".repeat(4 * 1024 * 1024));`);
    expect(r.stdout).toContain("[trapezium: output truncated");
    expect(r.stdout.length).toBeLessThan(2 * 1024 * 1024);
    expect((await sb.fs.read("big.txt")).length).toBe(32 * 1024 * 1024);
  });
});

// escape-case: B-07
describe("B-07: the network handler driven by the guest", { timeout: 30_000 }, () => {
  const allow: SandboxOptions["network"] = { mode: "allowlist", allow: ["api.example.com:443"] };

  it("a handler that re-enters the sandbox doesn't deadlock it", async () => {
    let reentered = "not called";
    await using sb = await Sandbox.create({
      ...host,
      network: allow,
      networkHandler: async () => {
        try {
          await within(3000, sb.fs.write("from-handler.txt", "x"));
          reentered = "wrote";
        } catch (e) {
          reentered = (e as { code?: string }).code ?? String(e);
        }
        return { body: "ok" };
      },
    });
    const r = await within(
      20_000,
      sb.runJs("console.log(await (await fetch('https://api.example.com/')).text())"),
    );
    expect(r.stdout).toBe("ok\n");
    // Working or refused at once are both fine; waiting on the run that waits on the handler isn't.
    expect(["busy", "wrote"]).toContain(reentered);
    expect((await sb.runJs("console.log(1)")).stdout).toBe("1\n");
  });

  it("a handler that throws odd values or answers nonsense fails only the guest's request", async () => {
    const answers: (() => unknown)[] = [
      () => {
        throw 42;
      },
      () => {
        throw {
          toString() {
            throw new Error("nested");
          },
        };
      },
      () => ({ status: "nope", headers: "x", body: { not: "bytes" } }),
      () => ({ status: 99999 }),
      () => null,
    ];
    let next = 0;
    await using sb = await Sandbox.create({
      ...host,
      network: allow,
      networkHandler: async () => answers[next++]?.() as never,
    });
    const r = await within(
      20_000,
      sb.runJs(`
        for (let i = 0; i < ${answers.length}; i++) {
          try { const res = await fetch('https://api.example.com/' + i); console.log(i, 'status', res.status); }
          catch { console.log(i, 'refused'); }
        }`),
    );
    expect(r.exitCode).toBe(0);
    expect(r.stdout.split("\n").filter(Boolean)).toHaveLength(answers.length);
    expect((await sb.runJs("console.log(1)")).stdout).toBe("1\n");
  });

  it("a handler that never answers is cut off by the run's time limit", async () => {
    await using sb = await Sandbox.create({
      ...host,
      limits: { timeout_s: 2 },
      network: allow,
      networkHandler: () => new Promise(() => {}),
    });
    const err = await within(
      20_000,
      sb.runJs("await fetch('https://api.example.com/')").catch((e: unknown) => e),
    );
    expect(err).toMatchObject({ code: "timeout" });
    expect((await within(20_000, sb.runJs("console.log(1)"))).stdout).toBe("1\n");
  });
});
