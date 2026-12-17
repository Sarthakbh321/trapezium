"""The agent tools through `Tools`, and `trapezium mcp` through the official MCP Python SDK. The
shared tool cases run in test_conformance.py; these cover what they can't: host folders, images,
resources and the command line."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path
from typing import Any

import anyio
import pytest
from mcp import ClientSession, StdioServerParameters, types
from mcp.client.stdio import stdio_client
from trapezium import ConfigError, Sandbox, SandboxError, Tools

#: A 1x1 PNG.
PNG = (
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5E"
    "rkJggg=="
)


def test_specs_follow_host_access(tmp_path: Path) -> None:
    with Sandbox() as sb:
        names = [s["name"] for s in Tools(sb).specs()]
        assert names == ["shell", "run_code", "read_file", "write_file"]
        both = Tools(sb, allow_read=[tmp_path], output=tmp_path).specs()
        assert [s["name"] for s in both][-2:] == ["import_file", "save_file"]
        assert both[0]["input_schema"]["required"] == ["command"]
        assert both[2]["annotations"]["read_only"] is True
        with pytest.raises(ConfigError):
            Tools(sb, allow_read=[tmp_path / "missing"]).specs()


def test_results_carry_images_links_and_errors() -> None:
    with Sandbox() as sb:
        tools = Tools(sb)
        wrote = tools.call("write_file", {"path": "a.png", "content": PNG, "encoding": "base64"})
        assert wrote.content[1] == {
            "type": "link",
            "path": "/workspace/a.png",
            "mime_type": "image/png",
            "size": 70,
        }
        read = tools.call("read_file", {"path": "a.png"})
        assert read.content[1] == {"type": "image", "mime_type": "image/png", "data": PNG}
        missing = tools.call("read_file", {"path": "nope"})
        assert missing.is_error
        assert missing.structured is None
        with pytest.raises(SandboxError) as info:
            tools.call("nope")
        assert info.value.code == "invalid_request"


def test_host_folders(tmp_path: Path) -> None:
    (tmp_path / "in").mkdir()
    (tmp_path / "in" / "data.csv").write_text("a,b\n1,2\n")
    (tmp_path / "secret.txt").write_text("s")
    out = tmp_path / "out"
    out.mkdir()
    with Sandbox() as sb:
        tools = Tools(sb, allow_read=[tmp_path / "in"], output=out)
        assert not tools.call("import_file", {"from": "data.csv"}).is_error
        assert sb.fs.read_text("data.csv") == "a,b\n1,2\n"
        assert tools.call("import_file", {"from": str(tmp_path / "secret.txt")}).is_error
        assert not tools.call("save_file", {"path": "data.csv", "name": "copy.csv"}).is_error
        assert (out / "copy.csv").read_text() == "a,b\n1,2\n"
        assert tools.call("save_file", {"path": "data.csv", "name": "../x"}).is_error
        assert not (tmp_path / "x").exists()


def cli(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-m", "trapezium._cli", *args],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )


def test_cli_help_version_and_errors(tmp_path: Path) -> None:
    import trapezium

    version = cli("--version")
    assert version.returncode == 0
    assert version.stdout == f"trapezium {trapezium.__version__}\n"
    assert "Usage: trapezium mcp" in cli("--help").stdout
    bad = cli("mcp", "--nope")
    assert bad.returncode == 2
    assert "unknown option" in bad.stderr
    config = tmp_path / "c.json"
    config.write_text(json.dumps({"limits": {"timeout": 5}}))
    invalid = cli("mcp", "--config", str(config))
    assert invalid.returncode == 1
    assert "the config is invalid at limits.timeout" in invalid.stderr
    # A server's stdout is the protocol: errors never go there.
    assert bad.stdout == invalid.stdout == ""


def mcp_session(*args: str) -> Any:
    return stdio_client(
        StdioServerParameters(command=sys.executable, args=["-m", "trapezium._cli", "mcp", *args])
    )


def test_official_sdk_sees_images_links_and_resources(tmp_path: Path) -> None:
    (tmp_path / "in.txt").write_text("from the host")
    out = tmp_path / "out"
    out.mkdir()

    async def run() -> None:
        async with (
            mcp_session("--allow-read", str(tmp_path), "--output", str(out)) as (read, write),
            ClientSession(read, write) as session,
        ):
            init = await session.initialize()
            assert init.server_info.name == "trapezium"
            tools = await session.list_tools()
            assert [t.name for t in tools.tools][-2:] == ["import_file", "save_file"]

            r = await session.call_tool(
                "write_file", {"path": "dot.png", "content": PNG, "encoding": "base64"}
            )
            link = r.content[1]
            assert isinstance(link, types.ResourceLink)
            assert str(link.uri) == "trapezium:///workspace/dot.png"

            r = await session.call_tool("read_file", {"path": "dot.png"})
            image = r.content[1]
            assert isinstance(image, types.ImageContent)
            assert image.data == PNG
            assert image.mime_type == "image/png"

            r = await session.call_tool("import_file", {"from": "in.txt"})
            assert not r.is_error
            resource = await session.read_resource("trapezium:///workspace/in.txt")
            contents = resource.contents[0]
            assert isinstance(contents, types.TextResourceContents)
            assert contents.text == "from the host"

            r = await session.call_tool("save_file", {"path": "dot.png"})
            assert not r.is_error

    anyio.run(run)
    assert (out / "dot.png").stat().st_size == 70


def test_cli_main_in_process(monkeypatch: pytest.MonkeyPatch) -> None:
    from trapezium import _cli

    monkeypatch.setattr(sys, "argv", ["trapezium", "--version"])
    with pytest.raises(SystemExit) as info:
        _cli.main()
    assert info.value.code == 0
