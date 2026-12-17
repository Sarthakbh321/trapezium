# Trapezium

Give your agent a sandboxed shell and filesystem, inside your own app: Python, JavaScript and
TypeScript, with pip and npm packages. No Docker, VM or hosted service needed, and it runs in the Docker
and Kubernetes you already have.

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

The package is called `trapezium-sandbox` and the import is `trapezium`. It includes the Python and
JavaScript runtimes, so there is nothing else to install.

> **Early release.** The API can still change, and Trapezium hasn't had an external security audit.

## Use packages

Code in the sandbox can run `pip install` and `npm install` itself. From your app, `install` does the
same. Packages go into the sandbox, not your own environment. Python packages must be pure Python or
built for [Pyodide](https://pyodide.org), as numpy, pandas and matplotlib are.

```python
with Sandbox() as sb:
    sb.install(pypi=["python-docx"])
    sb.fs.write("todo.txt", "call Sam\nbook flights\n")
    sb.run_python("""
import docx
doc = docx.Document()
for line in open("todo.txt"):
    doc.add_paragraph(line.strip(), style="List Bullet")
doc.save("todo.docx")
""")
    report = sb.fs.read("todo.docx")
```

## Give it to an agent

Pass one function as a tool in whichever framework you use. Keep one sandbox per conversation, so
files and installed packages carry over between calls.

```python
sb = Sandbox()


def bash(script: str) -> str:
    """Run a bash script. python, node, pip install and npm install work. Files persist."""
    result = sb.shell(script)
    return f"exit code {result.exit_code}\n{result.stdout}{result.stderr}"
```

Or use the ready-made tools: `Tools(sb)` gives a shell, code and file tools with descriptions written
for the model ([agent tools](https://trapezium-sandbox.github.io/docs/integrations/tools)).

### MCP

`trapezium mcp` gives Claude Code, Claude Desktop, Cursor, VS Code or any MCP client a sandbox:

```sh
claude mcp add trapezium -- uvx --from trapezium-sandbox trapezium mcp
```

See [MCP server](https://trapezium-sandbox.github.io/docs/integrations/mcp) for the other clients.

## What the code can reach

Code runs in a separate process that the operating system locks down: seccomp on Linux, Seatbelt on
macOS. By default it can't reach your files, your environment variables or the network, and its time,
memory, output and storage are limited.

- Network access is off until you list the hosts to allow.
- Package installs are on. Trapezium downloads the packages itself, checks their hashes and never
  runs install scripts. Turn installs off with `Sandbox(packages={"install": False})`.

Trapezium isn't a virtual machine. If you run hostile code from many tenants, put it inside gVisor or
a microVM.

## Platforms

Python 3.10 or later, on:

- **Linux** with glibc, x64 and arm64
- **macOS** 26 or later on Apple silicon

Older macOS versions, Windows, Intel Macs and Alpine Linux aren't supported yet.

## Links

- [Documentation](https://trapezium-sandbox.github.io/docs)
- [Deploy with Docker and Kubernetes](https://trapezium-sandbox.github.io/docs/deploy)
- [Source code](https://github.com/trapezium-sandbox/trapezium)
- [Report a vulnerability](https://github.com/trapezium-sandbox/trapezium/blob/main/SECURITY.md)

Created and maintained by [Sarthak Bharadwaj](https://github.com/Sarthakbh321).

Licensed under Apache 2.0. The package also contains V8, Pyodide and other open-source software, whose
licences are in `THIRD_PARTY_LICENSES.txt`, next to the package's metadata.
