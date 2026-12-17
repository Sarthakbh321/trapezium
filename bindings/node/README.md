# Trapezium

Give your agent a sandboxed shell and filesystem, inside your own app: Python, JavaScript and
TypeScript, with pip and npm packages. No Docker, VM or hosted service needed, and it runs in the Docker
and Kubernetes you already have.

```sh
npm install trapezium-sandbox
```

```js
import { Sandbox } from "trapezium-sandbox";

const sb = await Sandbox.create();
await sb.fs.write("notes.txt", "buy milk\nTODO: call Sam\nTODO: book flights\n");
console.log((await sb.shell("grep -c TODO notes.txt")).stdout); // 2
console.log((await sb.runPython("print(sum(range(10)))")).stdout); // 45
await sb.close();
```

It includes the Python and JavaScript runtimes, so there is nothing else to install. In TypeScript
and in Node 24 or later, `await using sb = await Sandbox.create()` closes the sandbox for you.

> **Early release.** The API can still change, and Trapezium hasn't had an external security audit.

## Use packages

Code in the sandbox can run `npm install` and `pip install` itself. From your app, `install` does the
same. Packages go into the sandbox, not your own `node_modules`. Python packages must be pure Python or
built for [Pyodide](https://pyodide.org), as numpy, pandas and matplotlib are.

```js
await sb.install({ npm: ["date-fns"] });
const result = await sb.runJs(`
import { differenceInDays } from "date-fns";
console.log(differenceInDays(new Date("2026-12-20"), new Date("2026-12-15")));
`);
console.log(result.stdout); // 5
```

## Give it to an agent

Pass one function as a tool in whichever framework you use. Keep one sandbox per conversation, so
files and installed packages carry over between calls.

```js
const sb = await Sandbox.create();

/** Run a bash script. python, node, pip install and npm install work. Files persist. */
async function bash(script) {
  const result = await sb.shell(script);
  return `exit code ${result.exitCode}\n${result.stdout}${result.stderr}`;
}
```

Or use the ready-made tools: `new Tools(sb)` gives a shell, code and file tools with descriptions
written for the model ([agent tools](https://trapezium-sandbox.github.io/docs/integrations/tools)).

### MCP

`trapezium mcp` gives Claude Code, Claude Desktop, Cursor, VS Code or any MCP client a sandbox:

```sh
claude mcp add trapezium -- npx -y trapezium-sandbox mcp
```

See [MCP server](https://trapezium-sandbox.github.io/docs/integrations/mcp) for the other clients.

## What the code can reach

Code runs in a separate process that the operating system locks down: seccomp on Linux, Seatbelt on
macOS. By default it can't reach your files, your environment variables or the network, and its time,
memory, output and storage are limited.

- Network access is off until you list the hosts to allow.
- Package installs are on. Trapezium downloads the packages itself, checks their hashes and never
  runs install scripts. Turn installs off with `Sandbox.create({ packages: { install: false } })`.

Trapezium isn't a virtual machine. If you run hostile code from many tenants, put it inside gVisor or
a microVM.

## Platforms

Node 20 or later, on:

- **Linux** with glibc, x64 and arm64
- **macOS** 26 or later on Apple silicon

Older macOS versions, Windows, Intel Macs and Alpine Linux aren't supported yet.

npm installs the files for your system as an optional dependency, so don't use `--omit=optional`.

## Links

- [Documentation](https://trapezium-sandbox.github.io/docs)
- [Deploy with Docker and Kubernetes](https://trapezium-sandbox.github.io/docs/deploy)
- [Source code](https://github.com/trapezium-sandbox/trapezium)
- [Report a vulnerability](https://github.com/trapezium-sandbox/trapezium/blob/main/SECURITY.md)

Created and maintained by [Sarthak Bharadwaj](https://github.com/Sarthakbh321).

Licensed under Apache 2.0. The package for your system (`@trapezium-sandbox/...`) also contains V8,
Pyodide and other open-source software, whose licences are in its `THIRD_PARTY_LICENSES.txt`.
