"""Use an installed trapezium as its README does. Run by ``scripts/test-wheel.py`` in an empty
environment, and by CI in plain Docker images, so it needs only Python and the package. Offline."""

from __future__ import annotations

import io
import json
import re
import subprocess
import sys
from contextlib import redirect_stdout
from importlib.metadata import metadata, version
from pathlib import Path
from typing import Any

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

    mcp_answers(Path(sys.prefix) / "bin" / "trapezium")
    print("trapezium mcp answers")


def mcp_answers(command: Path) -> None:
    """The installed ``trapezium`` command serves MCP: a raw JSON-RPC session, no SDK needed."""
    server = subprocess.Popen(
        [command, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    )
    stdin, stdout = server.stdin, server.stdout
    assert stdin is not None
    assert stdout is not None

    def send(message: dict[str, Any]) -> None:
        stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        stdin.flush()

    def ask(request_id: int, method: str, params: dict[str, Any]) -> Any:
        send({"id": request_id, "method": method, "params": params})
        while True:
            reply = json.loads(stdout.readline())
            if reply.get("id") == request_id:
                assert "result" in reply, reply
                return reply["result"]

    client = {"name": "smoke", "version": "1"}
    init = ask(
        1, "initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": client}
    )
    assert init["serverInfo"]["name"] == "trapezium", init
    send({"method": "notifications/initialized"})
    shell = ask(2, "tools/call", {"name": "shell", "arguments": {"command": "echo 42"}})
    assert shell["structuredContent"]["stdout"] == "42\n", shell
    stdin.close()
    assert server.wait(timeout=60) == 0


if __name__ == "__main__":
    main()
