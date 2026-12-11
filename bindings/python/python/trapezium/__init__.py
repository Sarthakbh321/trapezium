"""trapezium: an embeddable sandbox for AI agents. No containers, VMs or services.

Pre-release: files, the shell, Python, JavaScript/TypeScript, package installs and network access
to allowed hosts work; child processes and snapshots are still to come (see the roadmap in the
developer docs).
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
    "__version__",
    "resolve_config",
]
