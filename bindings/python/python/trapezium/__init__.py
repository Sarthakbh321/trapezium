"""trapezium: an embeddable sandbox for AI agents. No containers, VMs or services.

Pre-release: files, Python, JavaScript/TypeScript and package installs work; the shell, guest
network access and snapshots are still to come (see the roadmap in the developer docs).
"""

from trapezium import _native
from trapezium._config import ConfigError, ConfigErrorCode, resolve_config
from trapezium._config_types import Config, Preset, SandboxErrorCode, SandboxOptions
from trapezium._sandbox import (
    DirEntry,
    FileInfo,
    FileKind,
    Info,
    InstalledPackage,
    Language,
    Lockdown,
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
    "Info",
    "InstalledPackage",
    "Language",
    "Lockdown",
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
