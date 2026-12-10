"""trapezium: an embeddable sandbox for AI agents. No containers, VMs or services.

Pre-release: only configuration resolution is implemented so far. ``Sandbox`` arrives with the
engine (see the roadmap in the developer docs).
"""

from trapezium import _native
from trapezium._config import ConfigError, ConfigErrorCode, resolve_config
from trapezium._config_types import Config, Preset, SandboxOptions

__version__: str = _native.version()

__all__ = [
    "Config",
    "ConfigError",
    "ConfigErrorCode",
    "Preset",
    "SandboxOptions",
    "__version__",
    "resolve_config",
]
