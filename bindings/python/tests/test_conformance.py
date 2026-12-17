"""Runs the shared conformance cases (tests/conformance) through the Python binding."""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any, cast

import pytest
import trapezium
from trapezium import ConfigError, Sandbox, SandboxError, SandboxOptions, resolve_config

ROOT = Path(__file__).resolve().parents[3]
CASES = sorted((ROOT / "tests/conformance/cases/config").glob("*.json"))


def contains(actual: Any, expected: Any) -> bool:
    """Objects: every expected key must match. ``{"$contains": s}``: a string containing ``s``.
    Arrays: element-wise. Scalars: equal."""
    if isinstance(actual, str) and isinstance(expected, dict) and "$contains" in expected:
        return str(cast("dict[str, Any]", expected)["$contains"]) in actual
    if isinstance(actual, list) and isinstance(expected, list):
        a_list = cast("list[Any]", actual)
        e_list = cast("list[Any]", expected)
        return len(a_list) == len(e_list) and all(
            contains(a, e) for a, e in zip(a_list, e_list, strict=True)
        )
    if isinstance(actual, dict) and isinstance(expected, dict):
        a = cast("dict[str, Any]", actual)
        return all(
            k in a and contains(a[k], v) for k, v in cast("dict[str, Any]", expected).items()
        )
    return bool(actual == expected)


@pytest.mark.parametrize("path", CASES, ids=[p.stem for p in CASES])
def test_case(path: Path) -> None:
    case = json.loads(path.read_text())
    options = cast("SandboxOptions", case["input"])
    expect = case["expect"]
    if "ok" in expect:
        assert contains(resolve_config(options), expect["ok"])
    else:
        with pytest.raises(ConfigError) as info:
            resolve_config(options)
        assert (info.value.code, info.value.path) == (
            expect["error"]["code"],
            expect["error"]["path"],
        )


def test_empty_options_match_committed_defaults() -> None:
    defaults = json.loads((ROOT / "schema/defaults.json").read_text())
    assert resolve_config() == defaults


def test_cases_exist() -> None:
    assert len(CASES) > 0


# Run cases: a real sandbox through the public API, results compared in the envelope's shape.

RUN_CASES = sorted((ROOT / "tests/conformance/cases/run").glob("*.json"))
HAVE_PYTHON = (
    Path(trapezium.__file__).parent / "runtime" / "pyodide" / "pyodide.asm.wasm"
).exists()


def merge(into: dict[str, Any], src: dict[str, Any]) -> None:
    for k, v in src.items():
        slot = into.get(k)
        if isinstance(slot, dict) and isinstance(v, dict):
            merge(cast("dict[str, Any]", slot), cast("dict[str, Any]", v))
        else:
            into[k] = v


def host_options(case: dict[str, Any]) -> dict[str, Any]:
    options: dict[str, Any] = {"deterministic": True}
    if sys.platform not in ("linux", "darwin"):
        options["isolation"] = {"minimum": "process"}
    merge(options, case.get("options", {}))
    return options


def perform(sb: Sandbox, step: dict[str, Any]) -> Any:
    """One step through the public API, its result in the envelope's shape."""
    op = step["op"]
    path = step.get("path", "")
    if op in ("run", "shell"):
        r = sb.run(step["language"], step["code"]) if op == "run" else sb.shell(step["script"])
        return {"stdout": r.stdout, "stderr": r.stderr, "exit_code": r.exit_code}
    if op == "fs.write":
        return sb.fs.write(path, step["text"])
    if op == "fs.read":
        return sb.fs.read_text(path)
    if op == "fs.list":
        return [{"name": e.name, "kind": e.kind, "size": e.size} for e in sb.fs.list(path)]
    if op == "fs.stat":
        info = sb.fs.stat(path)
        return {"kind": info.kind, "size": info.size, "modified_ms": info.modified_ms}
    if op == "fs.exists":
        return sb.fs.exists(path)
    if op == "fs.mkdir":
        return sb.fs.mkdir(path)
    if op == "fs.remove":
        return sb.fs.remove(path, recursive=bool(step.get("recursive", False)))
    if op == "fs.rename":
        return sb.fs.rename(step["from"], step["to"])
    if op == "install":
        return sb.install(npm=step.get("npm", []), pypi=step.get("pypi", []))
    if op == "info":
        return sb.info()
    if op == "close":
        return sb.close()
    raise AssertionError(f"unknown op {op}")


@pytest.mark.parametrize("path", RUN_CASES, ids=[p.stem for p in RUN_CASES])
def test_run_case(path: Path) -> None:
    case = json.loads(path.read_text())
    if "python" in case.get("needs", []) and not HAVE_PYTHON:
        pytest.skip("Pyodide isn't in the package (pnpm build:native)")
    options = cast("SandboxOptions", host_options(case))
    with Sandbox(**options) as sb:
        for i, step in enumerate(case["steps"]):
            where = f"step {i} ({step['op']})"
            expected = step.get("expect")
            if expected is not None and "error" in expected:
                with pytest.raises(SandboxError) as info:
                    perform(sb, step)
                assert info.value.code == expected["error"]["code"], where
                if "path" in expected["error"]:
                    assert info.value.path == expected["error"]["path"], where
                continue
            got = perform(sb, step)
            if expected is not None:
                assert contains(got, expected["ok"]), f"{where}: got {got!r}"
            elif step["op"] in ("run", "shell"):
                assert got["exit_code"] == 0, f"{where}: {got!r}"


def test_run_cases_exist() -> None:
    assert len(RUN_CASES) > 0


# Tool cases: the agent tools through `Tools`, and through `trapezium mcp` with the official MCP
# SDK, results compared as {text, structured, is_error}.

TOOL_CASES = sorted((ROOT / "tests/conformance/cases/tools").glob("*.json"))


def check_tool_step(step: dict[str, Any], got: dict[str, Any], where: str) -> None:
    expect: dict[str, Any] = step.get("expect", {})
    assert got["is_error"] == expect.get("is_error", False), f"{where}: {got!r}"
    if "text" in expect:
        assert contains(got["text"], expect["text"]), f"{where}: text {got['text']!r}"
    if "structured" in expect:
        assert contains(got["structured"], expect["structured"]), f"{where}: {got!r}"


def skip_without_python(case: dict[str, Any]) -> None:
    if "python" in case.get("needs", []) and not HAVE_PYTHON:
        pytest.skip("Pyodide isn't in the package (pnpm build:native)")


@pytest.mark.parametrize("path", TOOL_CASES, ids=[p.stem for p in TOOL_CASES])
def test_tool_case(path: Path) -> None:
    case = json.loads(path.read_text())
    skip_without_python(case)
    with Sandbox(**cast("SandboxOptions", host_options(case))) as sb:
        tools = trapezium.Tools(sb)
        for i, step in enumerate(case["steps"]):
            r = tools.call(step["tool"], step["args"])
            got = {"text": r.text, "structured": r.structured, "is_error": r.is_error}
            check_tool_step(step, got, f"step {i} ({step['tool']})")


@pytest.mark.parametrize("path", TOOL_CASES, ids=[p.stem for p in TOOL_CASES])
def test_tool_case_through_mcp(path: Path, tmp_path: Path) -> None:
    import anyio
    from mcp import ClientSession, StdioServerParameters, types
    from mcp.client.stdio import stdio_client

    case = json.loads(path.read_text())
    skip_without_python(case)
    config = tmp_path / "config.json"
    config.write_text(json.dumps(host_options(case)))
    server = StdioServerParameters(
        command=sys.executable, args=["-m", "trapezium._cli", "mcp", "--config", str(config)]
    )

    async def run() -> None:
        async with (
            stdio_client(server) as (read, write),
            ClientSession(read, write) as session,
        ):
            await session.initialize()
            for i, step in enumerate(case["steps"]):
                r = await session.call_tool(step["tool"], step["args"])
                text = "\n".join(c.text for c in r.content if isinstance(c, types.TextContent))
                got = {"text": text, "structured": r.structured_content, "is_error": r.is_error}
                check_tool_step(step, got, f"step {i} ({step['tool']})")

    anyio.run(run)


def test_tool_cases_exist() -> None:
    assert len(TOOL_CASES) > 0
