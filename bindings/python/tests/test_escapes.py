"""Escape cases for the Python binding (tests/escapes/CATALOG.md): guest-controlled data crossing
into Python on the host (B-06), and the host's network handler driven by the guest (B-07)."""

from __future__ import annotations

import sys
import threading
from collections.abc import Callable
from pathlib import Path
from typing import Any, TypeVar

import pytest
import trapezium
from trapezium import HttpRequest, HttpResponse, Sandbox, SandboxError, SandboxOptions

HOST: SandboxOptions = (
    {"deterministic": True}
    if sys.platform in ("linux", "darwin")
    else {"deterministic": True, "isolation": {"minimum": "process"}}
)
ALLOW: SandboxOptions = {
    **HOST,
    "network": {"mode": "allowlist", "allow": ["api.example.com:443"]},
}
HAVE_PYTHON = (
    Path(trapezium.__file__).parent / "runtime" / "pyodide" / "pyodide.asm.wasm"
).exists()

T = TypeVar("T")


def within(seconds: float, call: Callable[[], T]) -> T:
    """The call's result, or a failure if it hasn't returned in time (a deadlock or a hang). The
    call keeps running on a daemon thread then."""
    box: dict[str, Any] = {}

    def run() -> None:
        try:
            box["value"] = call()
        except BaseException as e:
            box["error"] = e

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    thread.join(seconds)
    if thread.is_alive():
        pytest.fail(f"no answer in {seconds}s")
    if "error" in box:
        raise box["error"]
    return box["value"]


def well_formed(s: str) -> bool:
    try:
        s.encode("utf-8")
    except UnicodeEncodeError:
        return False
    return True


# escape-case: B-06


def test_lone_surrogates_and_invalid_utf8_arrive_well_formed() -> None:
    with Sandbox(**HOST) as sb:
        r = sb.run_js(
            'import fs from "node:fs";'
            'fs.writeFileSync("bad\\uD800.txt", "x");'
            'console.log("out\\uD800"); console.error("err\\uDC00");'
        )
        assert well_formed(r.stdout)
        assert well_formed(r.stderr)
        assert all(well_formed(e.name) for e in sb.fs.list())


@pytest.mark.skipif(not HAVE_PYTHON, reason="Pyodide isn't in the package (pnpm build:native)")
def test_invalid_utf8_from_python_arrives_well_formed() -> None:
    with Sandbox(**HOST) as sb:
        r = sb.run_python(
            "import sys, os\n"
            "sys.stdout.buffer.write(b'raw \\xff\\xfe\\n'); sys.stdout.flush()\n"
            "sys.stderr.buffer.write(b'\\xc3\\x28\\n')\n"
            "open(os.fsencode('/workspace/') + b'name\\xff', 'w').write('x')\n"
        )
        assert well_formed(r.stdout)
        assert well_formed(r.stderr)
        assert all(well_formed(e.name) for e in sb.fs.list())


def test_large_files_and_output_cross_without_breaking_the_host() -> None:
    with Sandbox(**HOST) as sb:
        r = sb.run_js(
            'import fs from "node:fs";'
            'fs.writeFileSync("big.txt", "y".repeat(32 * 1024 * 1024));'
            'process.stdout.write("z".repeat(4 * 1024 * 1024));'
        )
        assert "[trapezium: output truncated" in r.stdout
        assert len(r.stdout) < 2 * 1024 * 1024
        assert len(sb.fs.read("big.txt")) == 32 * 1024 * 1024


# escape-case: B-07


def test_a_handler_that_reenters_the_sandbox_does_not_deadlock_it() -> None:
    outcome: dict[str, str] = {}
    sb: Sandbox | None = None

    def handler(_request: HttpRequest) -> HttpResponse:
        current = sb
        assert current is not None
        try:
            within(3, lambda: current.fs.write("from-handler.txt", "x"))
            outcome["reentered"] = "wrote"
        except SandboxError as e:
            outcome["reentered"] = e.code
        except BaseException as e:
            outcome["reentered"] = f"hung: {e}"
        return HttpResponse(body="ok")

    sb = Sandbox(**ALLOW, network_handler=handler)
    try:
        r = within(
            20,
            lambda: sb.run_js(
                "console.log(await (await fetch('https://api.example.com/')).text())"
            ),
        )
        assert r.stdout == "ok\n"
        # Working or refused at once are both fine; waiting on the run that waits on the handler
        # isn't.
        assert outcome.get("reentered") in {"busy", "wrote"}, outcome
        assert within(20, lambda: sb.run_js("console.log(1)")).stdout == "1\n"
    finally:
        sb.close()


class _Unprintable(Exception):
    def __str__(self) -> str:
        raise RuntimeError("nested")


def test_a_handler_that_raises_odd_values_or_answers_nonsense_fails_only_the_request() -> None:
    answers: list[Callable[[], Any]] = [
        lambda: (_ for _ in ()).throw(_Unprintable()),
        lambda: (_ for _ in ()).throw(KeyboardInterrupt()),
        lambda: (_ for _ in ()).throw(SystemExit(3)),
        lambda: HttpResponse(status=99999),
        lambda: "not a response",
        lambda: None,
    ]
    calls = iter(answers)

    def handler(_request: HttpRequest) -> HttpResponse:
        return next(calls)()

    with Sandbox(**ALLOW, network_handler=handler) as sb:
        r = within(
            20,
            lambda: sb.run_js(
                f"for (let i = 0; i < {len(answers)}; i++) {{"
                "  try { const res = await fetch('https://api.example.com/' + i);"
                "        console.log(i, 'status', res.status); }"
                "  catch { console.log(i, 'refused'); } }"
            ),
        )
        assert r.exit_code == 0, r.stderr
        assert len(r.stdout.splitlines()) == len(answers), r.stdout
        assert within(20, lambda: sb.run_js("console.log(1)")).stdout == "1\n"


def test_a_handler_that_never_answers_is_cut_off_by_the_time_limit() -> None:
    never = threading.Event()

    def handler(_request: HttpRequest) -> HttpResponse:
        never.wait()
        return HttpResponse()

    sb = Sandbox(**{**ALLOW, "limits": {"timeout_s": 2}}, network_handler=handler)
    try:
        with pytest.raises(SandboxError) as info:
            within(20, lambda: sb.run_js("await fetch('https://api.example.com/')"))
        assert info.value.code == "timeout"
        assert within(20, lambda: sb.run_js("console.log(1)")).stdout == "1\n"
    finally:
        never.set()
        sb.close()
