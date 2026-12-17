<div align="center">

<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo-light.svg" alt="Trapezium" height="64">
  </picture>
</h1>

**Give your agent a sandboxed shell and filesystem, inside your own app.**

Python, JavaScript and TypeScript, with pip and npm packages, in a library for Python and Node.<br />
No Docker, VM or hosted service needed. It also runs in the Docker and Kubernetes you already have.

[![CI](https://github.com/trapezium-sandbox/trapezium/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/trapezium-sandbox/trapezium/actions/workflows/ci.yml)
![Status: alpha](https://img.shields.io/badge/status-alpha-orange)
![Python 3.10+](https://img.shields.io/badge/python-3.10%2B-3776AB?logo=python&logoColor=white)
![Node 20+](https://img.shields.io/badge/node-20%2B-5FA04E?logo=nodedotjs&logoColor=white)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

**[Website](https://trapezium-sandbox.github.io)** · **[Documentation](https://trapezium-sandbox.github.io/docs)**

[Get started](#get-started) · [What works](#what-works) · [Platforms](#platforms) · [Deploy](https://trapezium-sandbox.github.io/docs/deploy) · [Security](#security) · [Configuration](#configuration)

</div>

> [!WARNING]
> **Alpha: the API can still change** ([changelog](CHANGELOG.md)). Install `trapezium-sandbox`, not
> `trapezium`: that one is an unrelated npm package.

```python
from trapezium import Sandbox

with Sandbox() as sb:
    sb.fs.write("notes.txt", "buy milk\nTODO: call Sam\nTODO: book flights\n")

    # What an agent might run: shell commands, a package install and a script.
    result = sb.shell("""
grep TODO notes.txt > todo.txt
pip install python-docx
python -c "
import docx
doc = docx.Document()
for line in open('todo.txt'):
    doc.add_paragraph(line.strip(), style='List Bullet')
doc.save('todo.docx')
"
""")
    report = sb.fs.read("todo.docx")  # a Word file, ready for your user
```

- **A shell and files.** bash with `grep`, `sed`, `awk`, `jq` and about 150 other commands, plus Python
  and JavaScript. They all see the same files, kept in memory.
- **Real packages.** The agent can `pip install` and `npm install` what it needs: pure-Python packages,
  compiled ones that Pyodide builds such as numpy, and JavaScript packages from npm.
- **Closed by default.** Guest code gets no host files, no network and none of your environment variables.
- **Runs where your app runs.** No privileged mode or extra capabilities, so it works in ordinary
  Docker and Kubernetes. See [Deploy](https://trapezium-sandbox.github.io/docs/deploy).
- **Bounded.** Time, memory, output and storage all have limits.

**Why a shell?** In a [2026 study](https://arxiv.org/abs/2609.11999) by Microsoft and Carnegie Mellon,
agents with only bash beat agents with specialized tools on two workplace benchmarks, using fewer
tokens. The authors recommend it where the code can be isolated. Trapezium is that isolation.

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

Or use the ready-made tools: `Tools(sb)` gives a shell, code and file tools with descriptions written
for the model ([agent tools](https://trapezium-sandbox.github.io/docs/integrations/tools)).

### Use it from Claude Code, Cursor or any MCP client

`trapezium mcp` is an MCP server that comes with both packages:

```sh
claude mcp add trapezium -- npx -y trapezium-sandbox mcp
```

See [MCP server](https://trapezium-sandbox.github.io/docs/integrations/mcp) for Claude Desktop, Cursor
and VS Code, and for letting the agent copy files in and out of folders you choose.

Errors in guest code come back as a nonzero exit code with the message on `stderr`, so the agent can
read them and try again. Problems with the sandbox itself, such as a timeout, raise `SandboxError`
with a stable `code`.

The [documentation](https://trapezium-sandbox.github.io/docs) covers files, packages, network access and
configuration in more detail.

---

## What works

We track support with [92 realistic agent tasks](tests/workloads). 11 of them can't work by design.
Of the other 81, **71 are marked supported**:

| Use case            | Supported | Examples                                                         |
| ------------------- | --------- | ---------------------------------------------------------------- |
| Shell               | 5 of 5    | Pipelines with `grep`, `sed`, `awk`, `jq` and `find`             |
| Coding agent        | 10 of 16  | Edit, test and fix loops with pytest, TypeScript 6               |
| Document generation | 22 of 22  | PDF, Excel, Word, PowerPoint, HTML reports                       |
| File processing     | 10 of 11  | Reading PDFs and spreadsheets, images, zip, JSON and YAML        |
| Web and APIs        | 7 of 7    | `fetch`, `requests` and `curl` to hosts you allow, HTML scraping |
| Data analysis       | 13 of 15  | pandas, scikit-learn, matplotlib charts, SQL                     |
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

| Platform                         | Status                                                                                                 | Use it for     |
| -------------------------------- | ------------------------------------------------------------------------------------------------------ | -------------- |
| **Linux** (glibc, x64 and arm64) | Full lockdown. Tested in CI under Docker's default settings, and on x64 in a restricted Kubernetes pod | Untrusted code |
| **macOS** (Apple silicon)        | Full lockdown. Needs macOS 26 or later. Intel Macs aren't supported                                    | Untrusted code |
| **Windows**                      | Not supported yet                                                                                      | –              |
| **Alpine Linux** (musl)          | Not tested yet                                                                                         | –              |

Docker and Kubernetes need no special settings: no privileged mode, no extra capabilities and no seccomp
changes. It also works as a non-root user with a read-only root filesystem. See
[Deploy](https://trapezium-sandbox.github.io/docs/deploy) for a Dockerfile and a Kubernetes manifest.

On macOS, an app that already runs in a sandbox (a Mac App Store app, or a command started by a tool that
sandboxes commands) can't create a locked-down `Sandbox()`: macOS allows only one. You get an
`isolation_unavailable` error that says so.

## Security

Guest code runs in a separate worker process with an empty environment. The worker can't open files
or sockets or start programs. The kernel enforces that: with seccomp on Linux, plus Landlock where it's
available, and with a Seatbelt profile on macOS. Everything the guest does outside the worker, such as
reading a sandbox file, is a request that the host checks.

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

- **What's next:** adapters for agent frameworks such as LangChain and the Vercel AI SDK, then the
  Windows lockdown. See the [roadmap](apps/docs-dev/content/docs/roadmap.mdx).
- **Documentation:** [trapezium-sandbox.github.io/docs](https://trapezium-sandbox.github.io/docs)
- **Questions and ideas:** [GitHub Discussions](https://github.com/trapezium-sandbox/trapezium/discussions).
  Bugs go in [issues](https://github.com/trapezium-sandbox/trapezium/issues).
- **Contributing, or building from source:** see [CONTRIBUTING.md](CONTRIBUTING.md).

Created and maintained by [Sarthak Bharadwaj](https://github.com/Sarthakbh321). Licensed under [Apache 2.0](LICENSE).
