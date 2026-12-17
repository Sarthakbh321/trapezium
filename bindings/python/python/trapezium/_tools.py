from __future__ import annotations

import json
import os
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Literal, TypedDict

from trapezium._sandbox import _unwrap  # pyright: ignore[reportPrivateUsage]

if TYPE_CHECKING:
    from trapezium._sandbox import Sandbox


class ToolAnnotations(TypedDict):
    """Hints about a tool's effects, for deciding what to ask the user to approve."""

    read_only: bool
    destructive: bool
    idempotent: bool
    #: The tool may reach outside the sandbox (the network, the host's files).
    open_world: bool


class ToolSpec(TypedDict):
    """One tool, as an agent framework or MCP client sees it."""

    name: str
    title: str
    #: What the tool does and when to use it, written for the model.
    description: str
    #: JSON Schema of the arguments (an object, with no ``$ref``).
    input_schema: dict[str, Any]
    #: JSON Schema of :attr:`ToolResult.structured` for a successful call.
    output_schema: dict[str, Any]
    annotations: ToolAnnotations


class ToolContent(TypedDict, total=False):
    """One piece of a tool result. ``type`` says which keys are present:
    ``text`` (``text``), ``image`` (``mime_type``, ``data`` in base64), ``file`` (``path``,
    ``mime_type``, ``data`` in base64) or ``link`` (``path``, ``mime_type``, ``size``)."""

    type: Literal["text", "image", "file", "link"]
    text: str
    mime_type: str
    data: str
    path: str
    size: int


@dataclass(frozen=True)
class ToolResult:
    """The result of :meth:`Tools.call`."""

    #: What the model reads, in order.
    content: list[ToolContent]
    #: The same result as JSON, matching the tool's output schema. ``None`` when ``is_error``.
    structured: dict[str, Any] | None
    #: The tool ran but failed (a missing file, a timeout, a refused path, bad arguments).
    is_error: bool

    @property
    def text(self) -> str:
        """The text parts, joined with newlines."""
        return "\n".join(c.get("text", "") for c in self.content if c.get("type") == "text")


class Tools:
    """The agent tools for a sandbox: what an agent framework hands a model.

    The same tools, descriptions and results as the MCP server (``trapezium mcp``). Framework
    adapters wrap them. ::

        tools = Tools(sb)
        for spec in tools.specs():
            print(spec["name"], spec["description"])
        print(tools.call("shell", {"command": "ls"}).text)

    ``allow_read`` adds ``import_file``, which copies files from those host folders into the
    sandbox; ``output`` adds ``save_file``, which copies files from the sandbox into that folder.
    Without them the tools can't touch the host's disk.
    """

    def __init__(
        self,
        sandbox: Sandbox,
        *,
        allow_read: Sequence[str | os.PathLike[str]] = (),
        output: str | os.PathLike[str] | None = None,
    ) -> None:
        self._native = sandbox._handle._native  # pyright: ignore[reportPrivateUsage]
        self._host = json.dumps(
            {
                "allow_read": [os.fspath(p) for p in allow_read],
                "output": None if output is None else os.fspath(output),
            }
        )

    def specs(self) -> list[ToolSpec]:
        """The tools, in the order agents see them. Raises :class:`ConfigError` for a host folder
        that doesn't exist."""
        return _unwrap(self._native.tool_specs(self._host))

    def call(self, name: str, args: Mapping[str, Any] | None = None) -> ToolResult:
        """Call the tool ``name``. A tool that fails returns a result with ``is_error``, for the
        model to read; an unknown tool raises :class:`SandboxError` (``invalid_request``)."""
        out = _unwrap(self._native.call_tool(name, json.dumps(dict(args or {})), self._host))
        return ToolResult(
            content=out["content"], structured=out["structured"], is_error=out["is_error"]
        )
