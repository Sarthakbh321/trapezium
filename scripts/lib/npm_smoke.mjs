// Use an installed trapezium-sandbox as its README does. Copied into an empty project by
// scripts/test-npm.mjs, so it needs only Node 20 and the package. Offline.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { Sandbox, version } from "trapezium-sandbox";

const print = (line) => process.stdout.write(`${line}\n`);
print(`trapezium-sandbox ${version} imports`);

const sb = await Sandbox.create();
const { lockdown } = await sb.info();
assert(lockdown.syscall_filter && (lockdown.no_new_privs || lockdown.seatbelt), lockdown.problem);
print("the worker is locked down");

await sb.fs.write("notes.txt", "buy milk\nTODO: call Sam\nTODO: book flights\n");
assert.equal((await sb.shell("grep -c TODO notes.txt")).stdout, "2\n");
const python = await sb.runPython("print(sum(range(10)), open('notes.txt').readline().strip())");
assert.equal(python.stdout, "45 buy milk\n", python.stderr);
const ts = await sb.runTs("const n: number = 6 * 7; console.log(n);");
assert.equal(ts.stdout, "42\n", ts.stderr);
await sb.close();
print("the shell, Python and TypeScript run");

// The first example of the README on npm, with the output its comments promise.
const readme = readFileSync("node_modules/trapezium-sandbox/README.md", "utf8");
const example = readme.match(/```js\n(.*?)```/s)?.[1];
assert(example, "the README has no JavaScript example");
const promised = [...example.matchAll(/ \/\/ (.+)$/gm)].map((m) => m[1]);
assert(promised.length > 0, "the README's example doesn't say what it prints");
writeFileSync("readme.mjs", example);
const printed = execFileSync(process.execPath, ["readme.mjs"], { encoding: "utf8" });
assert.deepEqual(printed.split(/\s+/).filter(Boolean), promised);
print("the README's first example runs");

// The package's `trapezium` bin serves MCP: a raw JSON-RPC session, no SDK needed.
const server = spawn("node_modules/.bin/trapezium", ["mcp"], {
  stdio: ["pipe", "pipe", "inherit"],
});
const lines = createInterface({ input: server.stdout })[Symbol.asyncIterator]();
async function ask(id, method, params) {
  server.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
  for (;;) {
    const { value, done } = await lines.next();
    assert(!done, "trapezium mcp closed stdout");
    const reply = JSON.parse(value);
    if (reply.id === id) return reply.result;
  }
}
const client = { name: "smoke", version: "1" };
const init = await ask(1, "initialize", {
  protocolVersion: "2025-06-18",
  capabilities: {},
  clientInfo: client,
});
assert.equal(init.serverInfo.name, "trapezium");
server.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`);
const shell = await ask(2, "tools/call", { name: "shell", arguments: { command: "echo 42" } });
assert.equal(shell.structuredContent.stdout, "42\n");
server.stdin.end();
const code = await new Promise((resolve) => server.on("exit", resolve));
assert.equal(code, 0);
print("trapezium mcp answers");
