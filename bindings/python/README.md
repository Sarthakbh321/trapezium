# Trapezium

A sandbox for AI agents that you import, not a service you run. It gives AI-generated code its own
files, a shell, and Python and JavaScript/TypeScript with real packages, inside your own app. No
containers, no VMs, no accounts.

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

`install` adds packages to the sandbox, not to your own environment. Python packages must be pure
Python or built for [Pyodide](https://pyodide.org), as numpy, pandas and matplotlib are.

```python
with Sandbox() as sb:
    sb.install(pypi=["pandas"])
    sb.fs.write("sales.csv", "region,units\nnorth,12\nsouth,5\nnorth,3\n")
    result = sb.run_python("""
import pandas as pd
print(pd.read_csv("sales.csv").groupby("region").units.sum())
""")
    print(result.stdout)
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
- [Source code](https://github.com/trapezium-sandbox/trapezium)
- [Report a vulnerability](https://github.com/trapezium-sandbox/trapezium/blob/main/SECURITY.md)

Created and maintained by [Sarthak Bharadwaj](https://github.com/Sarthakbh321).

Licensed under Apache 2.0. The package also contains V8, Pyodide and other open-source software, whose
licences are in `THIRD_PARTY_LICENSES.txt`, next to the package's metadata.
