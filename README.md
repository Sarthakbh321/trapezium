<div align="center">

<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo-light.svg" alt="Trapezium" height="64">
  </picture>
</h1>

**A sandbox for AI agents that you import, not a service you run.**

Files, a shell, and Python + JavaScript/TypeScript with real packages, inside your own app.<br />
No containers, no VMs, no accounts.

[![CI](https://github.com/Sarthakbh321/trapezium/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Sarthakbh321/trapezium/actions/workflows/ci.yml)
![Status: pre-alpha](https://img.shields.io/badge/status-pre--alpha-orange)
![Python 3.10+](https://img.shields.io/badge/python-3.10%2B-3776AB?logo=python&logoColor=white)
![Node 20+](https://img.shields.io/badge/node-20%2B-5FA04E?logo=nodedotjs&logoColor=white)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

**[Website](https://trapezium.dev)** · **[Documentation](https://trapezium.dev/docs)**

[Get started](#get-started) · [What works](#what-works) · [Platforms](#platforms) · [Security](#security) · [Configuration](#configuration)

</div>

> [!WARNING]
> **Pre-alpha: the packages aren't published yet.** `trapezium-sandbox` will be on PyPI and
> npm from the first release. Don't install `trapezium` from npm: it's an unrelated package.

```python
from trapezium import Sandbox

with Sandbox() as sb:
    sb.fs.write("sales.csv", "region,units\nnorth,12\nsouth,5\nnorth,3\n")
    sb.install(pypi=["pandas"])

    result = sb.run_python("""
import pandas as pd
print(pd.read_csv("sales.csv").groupby("region").units.sum())
""")
    print(result.stdout)
```

- **Real packages.** numpy, pandas, matplotlib and pure-Python packages from PyPI, plus npm packages.
- **One filesystem.** The shell, Python and JavaScript all see the same files, kept in memory.
- **Closed by default.** Guest code gets no host files, no network and none of your environment variables.
- **Bounded.** Time, memory, output and storage all have limits.

## Get started

Install the package and you're ready. It includes the Python and JavaScript runtimes.

### Python

```sh
pip install trapezium-sandbox
```

```python
from trapezium import Sandbox

with Sandbox() as sb:
    sb.fs.write("notes.txt", "buy milk\nTODO: call Sam\nTODO: book flights\n")
    print(sb.shell("grep -c TODO notes.txt").stdout)  # 2
    print(sb.run_python("print(sum(range(10)))").stdout)  # 45
```

### TypeScript

```sh
npm install trapezium-sandbox
```

```ts
import { Sandbox } from "trapezium-sandbox";

const sb = await Sandbox.create();
await sb.install({ npm: ["zod"] });

const result = await sb.runTs(`
  import { z } from "zod";
  console.log(z.number().parse(42));
`);
console.log(result.stdout); // 42

await sb.close();
```

> [!IMPORTANT]
> **On a Mac, `Sandbox()` raises an error by default**, because the full lockdown only exists on Linux
> so far. For development, accept the weaker isolation with
> `Sandbox(isolation={"minimum": "process"})` in Python, or
> `Sandbox.create({ isolation: { minimum: "process" } })` in TypeScript. Don't run untrusted code this
> way. See [Platforms](#platforms).

### Give it to an agent

Expose one function as a tool in whichever framework you use. Keep one sandbox per conversation, so
files and installed packages carry over between calls:

```python
sb = Sandbox()


def bash(script: str) -> str:
    """Run a bash script. python, node, pip install and npm install work. Files persist."""
    result = sb.shell(script)
    return f"exit code {result.exit_code}\n{result.stdout}{result.stderr}"
```

Errors in guest code come back as a nonzero exit code with the message on `stderr`, so the agent can
read them and try again. Problems with the sandbox itself, such as a timeout, raise `SandboxError`
with a stable `code`.

The [documentation](https://trapezium.dev/docs) covers files, packages, network access and
configuration in more detail.

---

## What works

We track support with [92 realistic agent tasks](tests/workloads). 11 of them can't work by design.
Of the other 81, **70 are marked supported**:

| Use case            | Supported | Examples                                                         |
| ------------------- | --------- | ---------------------------------------------------------------- |
| Data analysis       | 13 of 15  | pandas, scikit-learn, matplotlib charts, SQL                     |
| Document generation | 22 of 22  | PDF, Excel, Word, PowerPoint, HTML reports                       |
| File processing     | 10 of 11  | Reading PDFs and spreadsheets, images, zip, JSON and YAML        |
| Shell               | 5 of 5    | Pipelines with `grep`, `sed`, `awk`, `jq` and `find`             |
| Web and APIs        | 7 of 7    | `fetch`, `requests` and `curl` to hosts you allow, HTML scraping |
| Coding agent        | 9 of 16   | Edit, test and fix loops with pytest, TypeScript 6               |
| Multi-step sessions | 4 of 5    | Files and packages that persist across calls                     |

<details>
<summary><b>What doesn't work</b></summary>

<br />

**Not yet:**

- `git`, the `sqlite3` command, and commands installed by Python packages
- vitest, TypeScript 7's `tsc`, and npm commands beyond installing and running
- Reading Parquet with polars
- Mounting host directories, and saving or restoring a sandbox

**Not planned for this engine:**

- Native programs and compilers: `apt`, `gcc`, Docker, LibreOffice, headless browsers
- Packages that need native binaries: PyTorch, TensorFlow, sharp, esbuild. Compiled Python packages
  work only if [Pyodide](https://pyodide.org) builds them
- Servers listening on a port, raw sockets and WebSockets
- Python threads and `multiprocessing`
- GPUs

If you need a full Linux machine, use a container or a hosted sandbox instead.

</details>

## Platforms

| Platform                         | Status                                                                                                 | Use it for       |
| -------------------------------- | ------------------------------------------------------------------------------------------------------ | ---------------- |
| **Linux** (glibc, x64 and arm64) | Full lockdown. Tested in CI under Docker's default settings, and on x64 in a restricted Kubernetes pod | Untrusted code   |
| **macOS**                        | Runs, but **without the operating system lockdown**                                                    | Development only |
| **Windows**                      | Not supported yet                                                                                      | –                |
| **Alpine Linux** (musl)          | Not tested yet                                                                                         | –                |

On macOS, guest code still sees only the sandbox's files. But an attacker who exploits a bug in the
JavaScript engine could reach your user's files, because the second layer of protection is missing.

## Security

Guest code runs in a separate worker process with an empty environment. The worker can't open files
or sockets or start programs: on Linux, the kernel enforces that with seccomp, and with Landlock
where it's available. Everything the guest does outside the worker, such as reading a sandbox file,
is a request that the host checks.

- **Network:** off until you list the hosts guest code may reach. Private and cloud metadata
  addresses are blocked by default, even then.
- **Package installs:** done by the host from npm, PyPI and Pyodide, and **on by default**. Every file
  is checked against its published hash, and install scripts never run. Turn installs off with
  `packages={"install": False}`.
- **Attack tests:** CI runs a [suite of escape attempts](tests/escapes) on every push.

> [!CAUTION]
> Trapezium hasn't had an external security audit. It also isn't a virtual machine: an attacker who
> breaks both the JavaScript engine and the Linux kernel reaches the host. If you run hostile code
> from many tenants, put Trapezium inside gVisor or a microVM.

Anything you pass in, including `env` values and files, is visible to guest code, so never pass
secrets. The [security model](apps/docs-dev/content/docs/architecture/security.mdx) has the details.
Please report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md).

---

## Configuration

Options have the same names in Python and TypeScript. Unknown ones are errors.

```python
sb = Sandbox(
    network={"mode": "allowlist", "allow": ["api.github.com:443"]},
    limits={"timeout_s": 120, "memory_mb": 2048},
    env={"REPORT_MONTH": "2026-01"},
)
```

<details>
<summary><b>Common options and defaults</b></summary>

<br />

| Option                    | Default            | What it does                                                                       |
| ------------------------- | ------------------ | ---------------------------------------------------------------------------------- |
| `network.mode`            | `"off"`            | `"allowlist"` permits the hosts in `network.allow`; `"on"` permits any public host |
| `network.allow`           | `[]`               | `host:port` entries. `*.example.com:443` matches subdomains                        |
| `limits.timeout_s`        | `60`               | Time limit for each run                                                            |
| `limits.memory_mb`        | `1024`             | Memory limit for the worker. Files count separately                                |
| `limits.output_bytes`     | 1 MiB              | Output kept per stream. The rest is cut, with a marker                             |
| `fs.max_bytes`            | 1 GiB              | Total size of the sandbox's files, which are held in memory                        |
| `packages.install`        | `true`             | Whether `pip install` and `npm install` work                                       |
| `runtimes.python.preload` | `[]`               | Python packages installed when the sandbox is created                              |
| `packages.registries`     | npm, PyPI, Pyodide | Where packages come from                                                           |
| `env`                     | `{}`               | Extra environment variables for guest code                                         |
| `isolation.minimum`       | `"locked"`         | The weakest isolation to accept. `"process"` runs without the lockdown             |

**Presets** set several options at once, for example `Sandbox(preset="strict")`:

- `offline`: no package installs
- `strict`: no package installs, 256 MB of memory, 15 seconds per run
- `datascience`: Python ready with numpy, pandas and matplotlib, 2 GiB of memory
- `dev_agent`: network access to GitHub, npm and PyPI, 5 minutes per run, 4 GiB of files

**Not implemented yet:** `fs.mounts`, `pool.size`, `limits.max_concurrent_execs` above 1 and
`packages.cache = "disk"` raise an `unsupported_option` error.

</details>

<details>
<summary><b>API at a glance</b></summary>

<br />

| Python                                     | TypeScript                                | What it does                                      |
| ------------------------------------------ | ----------------------------------------- | ------------------------------------------------- |
| `Sandbox(...)`                             | `Sandbox.create({...})`                   | Start a sandbox                                   |
| `sb.shell(script)`                         | `sb.shell(script)`                        | Run a bash script                                 |
| `sb.run_python(code)`                      | `sb.runPython(code)`                      | Run Python. Variables persist between runs        |
| `sb.run_js(code)`, `sb.run_ts(code)`       | `sb.runJs(code)`, `sb.runTs(code)`        | Run an ES module                                  |
| `sb.install(pypi=[...], npm=[...])`        | `sb.install({ pypi: [...], npm: [...] })` | Install packages                                  |
| `sb.fs.read`, `write`, `list`, `stat`, ... | The same                                  | Move files in and out                             |
| `sb.info()`                                | `sb.info()`                               | Show the configuration and the lockdown in effect |
| `sb.close()`                               | `sb.close()`                              | Stop the sandbox                                  |

Runs return `stdout`, `stderr`, an exit code and a duration. The TypeScript API is asynchronous. The
Python API blocks, so call it from a thread in async code.

</details>

<details>
<summary><b>Answer network requests yourself</b></summary>

<br />

A network handler answers guest requests in place of the network. Use it for mocks, for your own
proxy, or to add credentials that guest code never sees:

```python
from trapezium import HttpRequest, HttpResponse, Sandbox


def handler(request: HttpRequest) -> HttpResponse:
    return HttpResponse(body='{"ok": true}')


sb = Sandbox(
    network={"mode": "allowlist", "allow": ["api.example.com:443"]},
    network_handler=handler,
)
```

The allowlist still applies: the handler gets only the requests it permits.

</details>

## Project

- **What's next:** published packages, then an MCP server and adapters for agent frameworks, then the
  macOS and Windows lockdowns. See the [roadmap](apps/docs-dev/content/docs/roadmap.mdx).
- **Documentation:** [trapezium.dev/docs](https://trapezium.dev/docs)
- **Contributing, or building from source:** see [CONTRIBUTING.md](CONTRIBUTING.md).

Licensed under [Apache 2.0](LICENSE).
