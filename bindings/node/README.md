# Trapezium

A sandbox for AI agents that you import, not a service you run. It gives AI-generated code its own
files, a shell, and Python and JavaScript/TypeScript with real packages, inside your own app. No
containers, no VMs, no accounts.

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

`install` adds packages to the sandbox, not to your own `node_modules`. Python packages must be pure
Python or built for [Pyodide](https://pyodide.org), as numpy, pandas and matplotlib are.

```js
await sb.install({ pypi: ["pandas"] });
await sb.fs.write("sales.csv", "region,units\nnorth,12\nsouth,5\nnorth,3\n");
const result = await sb.runPython(`
import pandas as pd
print(pd.read_csv("sales.csv").groupby("region").units.sum())
`);
console.log(result.stdout);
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
- [Source code](https://github.com/trapezium-sandbox/trapezium)
- [Report a vulnerability](https://github.com/trapezium-sandbox/trapezium/blob/main/SECURITY.md)

Created and maintained by [Sarthak Bharadwaj](https://github.com/Sarthakbh321).

Licensed under Apache 2.0. The package for your system (`@trapezium-sandbox/...`) also contains V8,
Pyodide and other open-source software, whose licences are in its `THIRD_PARTY_LICENSES.txt`.
