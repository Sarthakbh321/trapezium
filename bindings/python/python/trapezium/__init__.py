"""trapezium: a sandbox for AI agents that runs inside your app. No containers, VMs or services.

Start with ``Sandbox()``. Early release: the API can still change.
"""

from trapezium import _native
from trapezium._config import ConfigError, ConfigErrorCode, resolve_config
from trapezium._config_types import Config, Preset, SandboxErrorCode, SandboxOptions
from trapezium._sandbox import (
    DirEntry,
    FileInfo,
    FileKind,
    HttpRequest,
    HttpResponse,
    Info,
    InstalledPackage,
    Language,
    Lockdown,
    NetworkHandler,
    RunResult,
    Sandbox,
    SandboxError,
    SandboxFs,
)
from trapezium._tools import ToolAnnotations, ToolContent, ToolResult, Tools, ToolSpec

__version__: str = _native.version()

__all__ = [
    "Config",
    "ConfigError",
    "ConfigErrorCode",
    "DirEntry",
    "FileInfo",
    "FileKind",
    "HttpRequest",
    "HttpResponse",
    "Info",
    "InstalledPackage",
    "Language",
    "Lockdown",
    "NetworkHandler",
    "Preset",
    "RunResult",
    "Sandbox",
    "SandboxError",
    "SandboxErrorCode",
    "SandboxFs",
    "SandboxOptions",
    "ToolAnnotations",
    "ToolContent",
    "ToolResult",
    "ToolSpec",
    "Tools",
    "__version__",
    "resolve_config",
]
