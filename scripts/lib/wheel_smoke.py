"""Use an installed trapezium as its README does. Run by ``scripts/test-wheel.py`` in an empty
environment, and by CI in plain Docker images, so it needs only Python and the package. Offline."""

from __future__ import annotations

import io
import re
import sys
from contextlib import redirect_stdout
from importlib.metadata import metadata, version
from pathlib import Path

import trapezium
from trapezium import Sandbox


def main() -> None:
    package = Path(trapezium.__file__).resolve().parent
    assert Path(sys.prefix).resolve() in package.parents, f"imported from {package}"
    print(f"trapezium-sandbox {version('trapezium-sandbox')} imports")

    with Sandbox() as sb:
        lockdown = sb.info()["lockdown"]
        assert lockdown["syscall_filter"], lockdown
        assert lockdown["no_new_privs"] or lockdown["seatbelt"], lockdown
        print("the worker is locked down")

        sb.fs.write("notes.txt", "buy milk\nTODO: call Sam\nTODO: book flights\n")
        shell = sb.shell("grep -c TODO notes.txt")
        assert shell.stdout == "2\n", shell
        python = sb.run_python("print(sum(range(10)), open('notes.txt').readline().strip())")
        assert python.stdout == "45 buy milk\n", python
        ts = sb.run_ts("const n: number = 6 * 7; console.log(n);")
        assert ts.stdout == "42\n", ts
        print("the shell, Python and TypeScript run")

    # The first example of the README on PyPI, with the output its comments promise.
    about = metadata("trapezium-sandbox").json
    readme = str(about["description"])
    example = re.search(r"```python\n(.*?)```", readme, re.DOTALL)
    assert example is not None, "the README has no Python example"
    promised = re.findall(r"  # (.+)$", example[1], re.MULTILINE)
    printed = io.StringIO()
    with redirect_stdout(printed):
        exec(example[1], {"__name__": "readme"})
    assert promised, "the README's example doesn't say what it prints"
    assert printed.getvalue().split() == promised, printed.getvalue()
    print("the README's first example runs")


if __name__ == "__main__":
    main()
